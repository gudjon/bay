//! G1013 (a measurement, 2026-12-02): the stores of one repository on one machine keep each
//! other's live rows.
//!
//! Four clones of one repository on one machine (the agents' clone, two runners' clones and a
//! job's clone) each wrote the machine's one live ref with their own rows alone: a runner's
//! `bay doctor` pushed a summary of no sessions over ten agent sessions, the agents' pusher
//! pushed them back, and pushes met each other as `stale info` refusals about 130 times a day.
//! Every row now names its store. A store's write replaces only its own rows, by
//! compare-and-swap on the summary it built on, and reads the remote's summary when another
//! store wrote since. The verdict of a store with no sessions never replaces the verdict of a
//! store with them.
//!
//! Guards to mutate (each makes the case fail):
//! - `src/live.rs` `merged_rows`: drop `.chain(others)` (a write drops the other store's rows).
//! - `src/live.rs` `publish`: push `+{commit}:{name}` with no `--force-with-lease` (a write on
//!   the summary this store last pushed drops a row another store pushed since).
//! - `src/live.rs` `doctor_for`: `let outranked = !records` to `let outranked = false` (a
//!   runner's verdict replaces the agents' one).

use crate::support;

use std::io::Write as _;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{TestBox, UNCHECKED_POLICY};

/// The one machine every clone of this case is on.
const MACHINE: &str = "box-a";

/// `bay hook <event>` of the recorded Claude Code payload `name`, for `session` in `repo`.
fn hook(test_box: &TestBox, repo: &Path, event: &str, name: &str, session: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude-code-2.1.302")
        .join(name);
    let mut payload: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    payload["session_id"] = json!(session);
    payload["cwd"] = json!(repo);
    let mut child = test_box
        .bay_process(repo)
        .args(["hook", event])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
}

/// Waits until the pusher the hook started in `repo` has pushed another commit than `before`
/// (an outcome it kept, or `Null`) and ended, then returns the outcome it kept.
fn pushed(repo: &Path, before: &Value) -> Value {
    let lock = repo.join(".git/bay/live-push.lock");
    let kept = repo.join(".git/bay/live-push.json");
    let asked = Instant::now();
    loop {
        let outcome = std::fs::read_to_string(&kept)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        if let Some(outcome) = outcome
            && outcome["detail"]["commit"] != before["detail"]["commit"]
            && !lock.exists()
        {
            assert_eq!(outcome["ok"], true, "{outcome}");
            return outcome;
        }
        assert!(
            asked.elapsed() < Duration::from_secs(60),
            "the live pusher of {} pushed nothing new; it kept {:?}",
            repo.display(),
            std::fs::read_to_string(&kept).ok(),
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The remote's live ref of the machine: its tip and its summary.
fn out(test_box: &TestBox, remote: &Path) -> (String, Value) {
    let name = format!("refs/bay/live/{MACHINE}");
    let tip = test_box.git_bare(remote, &["rev-parse", &name]);
    let text = test_box.git_bare(remote, &["cat-file", "blob", &format!("{name}:live.json")]);
    (tip, serde_json::from_str(&text).unwrap())
}

/// Each row of `summary`: its session and the store that wrote it.
fn rows(summary: &Value) -> Vec<(String, String)> {
    summary["sessions"]
        .as_array()
        .unwrap_or_else(|| panic!("no sessions: {summary}"))
        .iter()
        .map(|row| {
            (
                row["session"].as_str().unwrap_or_default().to_owned(),
                row["store"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

/// The sessions of `summary`'s rows, in its order.
fn sessions(summary: &Value) -> Vec<String> {
    rows(summary)
        .into_iter()
        .map(|(session, _)| session)
        .collect()
}

/// Runs `bay doctor` in `dir`; its verdict may be red, which this case does not judge.
fn doctor(test_box: &TestBox, dir: &Path) {
    let out = test_box.bay(dir).arg("doctor").output().unwrap();
    assert!(
        matches!(out.status.code(), Some(0 | 10)),
        "bay doctor in {}: {out:?}",
        dir.display()
    );
}

#[test]
fn two_stores_keep_each_others_rows_and_a_runners_verdict_never_replaces_the_agents() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &[
            (".bay/policy.toml".to_owned(), UNCHECKED_POLICY.to_owned()),
            (
                ".bay/config.toml".to_owned(),
                "[runner]\nlease_s = 2\nheartbeat_s = 1\ntakeover_s = 60\n".to_owned(),
            ),
        ],
    );
    let other = test_box.clone_of(&remote, "other");
    let runner = test_box.clone_of(&remote, "runner");
    for dir in [&repo, &other, &runner] {
        test_box.git_ok(dir, &["config", "bay.machine", MACHINE]);
    }

    // GIVEN a session in each of two stores of the machine, each pushed by its own pusher
    hook(
        &test_box,
        &repo,
        "session.start",
        "01-SessionStart.json",
        "s-a",
    );
    let first = pushed(&repo, &Value::Null);
    hook(
        &test_box,
        &other,
        "session.start",
        "01-SessionStart.json",
        "s-b",
    );
    pushed(&other, &Value::Null);
    // The other store's first write read the remote's summary and kept the first store's row.
    let (_, summary) = out(&test_box, &remote);
    assert_eq!(sessions(&summary), ["s-a", "s-b"], "{summary}");

    // WHEN the first store writes again on the summary it last pushed, which the other store
    // has replaced since
    hook(
        &test_box,
        &repo,
        "session.start",
        "01-SessionStart.json",
        "s-c",
    );
    pushed(&repo, &first);

    // THEN its push was refused, it read the remote's summary, and every row of both is out
    let (_, summary) = out(&test_box, &remote);
    let both = rows(&summary);
    assert_eq!(sessions(&summary), ["s-a", "s-b", "s-c"], "{summary}");
    assert_eq!(both[0].1, both[2].1, "{summary}");
    assert_ne!(both[0].1, both[1].1, "{summary}");
    assert!(both.iter().all(|(_, store)| store.len() == 16), "{summary}");

    // WHEN a runner's clone of the machine, which records no sessions, runs doctor
    doctor(&test_box, &runner);
    // THEN every row stays out, and its verdict is out, for want of a verdict of a store with
    // sessions
    let (by_runner, summary) = out(&test_box, &remote);
    assert_eq!(sessions(&summary), ["s-a", "s-b", "s-c"], "{summary}");
    assert_eq!(summary["doctor_of"]["sessions"], false, "{summary}");

    // WHEN the agents' store runs doctor
    doctor(&test_box, &repo);
    // THEN its verdict replaces the runner's
    let (by_agents, summary) = out(&test_box, &remote);
    assert_ne!(by_agents, by_runner, "{summary}");
    assert_eq!(summary["doctor_of"]["sessions"], true, "{summary}");
    assert_eq!(
        summary["doctor_of"]["store"],
        both[0].1.as_str(),
        "{summary}"
    );
    assert_eq!(sessions(&summary), ["s-a", "s-b", "s-c"], "{summary}");

    // WHEN the runner's clone runs doctor again, its last verdict forgotten
    std::fs::remove_file(runner.join(".git/bay/live-doctor.json")).unwrap();
    doctor(&test_box, &runner);
    // THEN it pushes nothing: the agents' verdict stands
    let (last, summary) = out(&test_box, &remote);
    assert_eq!(last, by_agents, "{summary}");
    assert_eq!(summary["doctor_of"]["sessions"], true, "{summary}");
}
