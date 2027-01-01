//! G287. An agent hears when no executor is live.
//!
//! When the repository has operations queued and no fresh executor presence, the rule of
//! `bay status`'s `no_live_executor` warning (G67), the agent hook tells the session one line at
//! `session.start` and `turn.start`: no executor is running, queued changes wait, and
//! `bay runner run` or `bay runner install` starts one. It is said at most once per session
//! for each change of that state: the session's notice cursor keeps that it was told, and an
//! executor that comes (or a queue that empties) arms it again. The session's line records it
//! (`no_executor_notice`).
//!
//! The guards to mutate: in `src/notice.rs`, `no_executor` returns early with
//! `if waiting == cursor.no_executor` (drop it, and the second prompt is told again) and stores
//! `cursor.no_executor = waiting` (drop it, and the cleared state never arms the line again);
//! `src/presence.rs` `unserved_queue` returns `false` when `any_fresh(&rows)` (drop it, and a
//! live executor is reported missing) and (G1126) when `crate::flow::copy_too_old(&rows)` (drop
//! it, and a runner live in the record is reported missing); `src/session.rs` `notices` calls
//! `no_executor` at `SessionStart` and at `UserPromptSubmit` (drop either, and that hook says
//! nothing); `src/hook_poll.rs` `fleet_due` is true for a record older than the window (make it
//! false, and a prompt never fetches an old record again).

// Each case runs shell scripts (the git wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::Value;
use support::{TestBox, result_json, unchecked_files};

const LINE: &str = "bay: no runner is running for this repository; queued changes wait. Start one with `bay runner run`, or install it with `bay runner install`.";

fn fixture(name: &str, session: &str, cwd: &Path) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude-code-2.1.302")
        .join(name);
    let mut payload: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    payload["session_id"] = Value::from(session);
    payload["cwd"] = Value::from(cwd.display().to_string());
    payload
}

/// `bay hook <event>` for `session` in `cwd`, with the reader's presence clock `skew_s`
/// seconds on: its stdout and stderr together.
fn hook(test_box: &TestBox, cwd: &Path, session: &str, event: &str, skew_s: u64) -> String {
    let name = if event == "session.start" {
        "01-SessionStart.json"
    } else {
        "02-UserPromptSubmit.json"
    };
    let payload = fixture(name, session, cwd);
    let mut child = test_box
        .bay_process(cwd)
        .env("BAY_TEST_PRESENCE_CLOCK_SKEW_S", skew_s.to_string())
        .args(["hook", event])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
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
    format!(
        "{}{}",
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap()
    )
}

fn prompt(test_box: &TestBox, repo: &Path, session: &str, skew_s: u64) -> String {
    hook(test_box, repo, session, "turn.start", skew_s)
}

fn last_line(repo: &Path, session: &str) -> Value {
    let text =
        std::fs::read_to_string(repo.join(format!(".git/bay/sessions/{session}.jsonl"))).unwrap();
    serde_json::from_str(text.lines().last().unwrap()).unwrap()
}

/// A repository set up for bay with no checks, its remote, and a clone an executor runs in, with
/// `.bay/config.toml` set to `config` (the seed keeps a lease the config
/// names, and gives every other one two seconds).
fn seeded_with(config: Option<&str>) -> (TestBox, PathBuf, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = unchecked_files();
    if let Some(config) = config {
        files.push((".bay/config.toml".to_owned(), config.to_owned()));
    }
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let executor = test_box.clone_of(&remote, "executor");
    (test_box, repo, executor)
}

/// Starts a change, edits it, and submits it: one operation queued.
fn queue_one(test_box: &TestBox, repo: &Path) {
    let (_, view) = test_box.start_and_edit(repo);
    let (code, queued) = result_json(
        test_box
            .bay(&view)
            .env("BAY_TEST_LEAVE_TO_RUNNER", "1")
            .arg("merge"),
    );
    assert_eq!(code, 0, "{queued}");
    assert_eq!(queued["decision"], "queued", "{queued}");
}

#[test]
fn queued_work_with_no_executor_is_told_once_per_state() {
    // A takeover window of a minute: the line is said only while the last fetch of presence is
    // younger than it, and a loaded box takes more than the seed's few seconds between the
    // fetch and the second session's start. An hour's skew still ages presence past it.
    let (test_box, repo, executor) = seeded_with(Some("[runner]\nlease_s = 30\n"));
    // Nothing queued: nothing to tell.
    let started = hook(&test_box, &repo, "s-1", "session.start", 0);
    assert!(!started.contains(LINE), "{started}");
    assert!(!prompt(&test_box, &repo, "s-1", 0).contains(LINE));

    // Queued, and no executor ever seen: the next prompt is told, once.
    queue_one(&test_box, &repo);
    let told = prompt(&test_box, &repo, "s-1", 0);
    assert!(told.contains(LINE), "{told}");
    assert_eq!(last_line(&repo, "s-1")["no_executor_notice"], true);
    let again = prompt(&test_box, &repo, "s-1", 0);
    assert!(!again.contains(LINE), "told twice: {again}");
    assert!(last_line(&repo, "s-1").get("no_executor_notice").is_none());

    // A session that starts now hears it at its start.
    let other = hook(&test_box, &repo, "s-2", "session.start", 0);
    assert!(other.contains(LINE), "{other}");
    assert!(!prompt(&test_box, &repo, "s-2", 0).contains(LINE));

    // An executor runs and lands the work; a fetching command brings its presence and the
    // landed chain. Nothing waits, so nothing is told, and the cursor is armed again.
    let (code, ran) = result_json(test_box.bay(&executor).args(["runner", "run", "--once"]));
    assert_eq!(code, 0, "{ran}");
    let (code, status) = result_json(test_box.bay(&repo).arg("status"));
    assert_eq!(code, 0, "{status}");
    assert!(!prompt(&test_box, &repo, "s-1", 0).contains(LINE));

    // Work queues again while the executor's presence is fresh: it is live, nothing is told.
    queue_one(&test_box, &repo);
    let live = prompt(&test_box, &repo, "s-1", 0);
    assert!(
        !live.contains(LINE),
        "a live executor was reported missing: {live}"
    );
    // An hour on, the same presence is stale: the session is told again, once.
    let stale = prompt(&test_box, &repo, "s-1", 3600);
    assert!(stale.contains(LINE), "{stale}");
    assert!(!prompt(&test_box, &repo, "s-1", 3600).contains(LINE));
}

/// G427 (seen 2026-10-28): the line judges presence from the last recorded fetch of
/// the fleet refs, which only `bay status` makes. A record older than the presence window is
/// fetched again first, so a live runner whose newer presence the record lacks is never
/// reported missing, which sent seats to start runners of their own.
#[test]
fn a_live_runner_is_never_reported_missing_from_an_old_record() {
    // A takeover window of twenty seconds: twice this lease. The runner's presence must still read
    // fresh from its second pass through the queued change to the prompt, and on a loaded box
    // (the release gate, 2026-11-27) that took more than ten seconds.
    let (test_box, repo, executor) = seeded_with(Some("[runner]\nlease_s = 10\nheartbeat_s = 1\n"));
    // A session with a cursor, which is what the line is told to.
    let started = hook(&test_box, &repo, "s-1", "session.start", 0);
    assert!(!started.contains(LINE), "{started}");
    let pass = || {
        let (code, ran) = result_json(test_box.bay(&executor).args([
            "runner",
            "run",
            "--once",
            "--interval-s",
            "1",
        ]));
        assert_eq!(code, 0, "{ran}");
    };
    pass();
    let (code, status) = result_json(test_box.bay(&repo).arg("status"));
    assert_eq!(code, 0, "{status}");
    // The record ages past the window while the runner writes a newer presence it lacks.
    std::thread::sleep(std::time::Duration::from_secs(22));
    pass();
    let passed = std::time::Instant::now();
    // G1429: the merge itself reads the presences again when they are old. Put the old record back:
    // this case is the prompt's own fetch.
    let record = repo.join(".git/bay/fleet/fetched.json");
    let aged = std::fs::read(&record).unwrap();
    queue_one(&test_box, &repo);
    std::fs::write(&record, aged).unwrap();
    let old = fetched_at(&repo);
    let told = prompt(&test_box, &repo, "s-1", 0);
    assert!(
        !told.contains(LINE),
        "a live runner was reported missing from an old record, {:?} after its pass (window 20 s): {told}",
        passed.elapsed()
    );
    // An old record also tells nothing, so the line alone cannot show the refetch.
    // The prompt's poll fetches the fleet refs again, in the background when the hook's wait
    // ends first.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while fetched_at(&repo) == old && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert_ne!(
        fetched_at(&repo),
        old,
        "the prompt did not fetch an old record again"
    );
}

/// G1126 (seen in use of 2026-12-08; G1125): a runner that was live when the
/// record was fetched, read past its stale window now, is unknown, since a pass after the fetch is
/// not in the record; an unknown runner is never reported missing. Once it was stale in the record
/// too, it is.
#[test]
fn a_runner_live_in_the_record_is_never_reported_missing() {
    // A takeover window of four minutes: the line is judged only while the record is younger.
    let (test_box, repo, executor) = seeded_with(Some("[runner]\nlease_s = 120\n"));
    let started = hook(&test_box, &repo, "s-1", "session.start", 0);
    assert!(!started.contains(LINE), "{started}");
    let (code, ran) = result_json(test_box.bay(&executor).args(["runner", "run", "--once"]));
    assert_eq!(code, 0, "{ran}");
    queue_one(&test_box, &repo);
    let (code, status) = result_json(test_box.bay(&repo).arg("status"));
    assert_eq!(code, 0, "{status}");
    support::sweeps_ended(&repo);
    let (code, fleet) = result_json(test_box.bay(&repo).args(["status", "--all"]));
    assert_eq!(code, 0, "{fleet}");
    let after = fleet["detail"]["runners"][0]["stale_after_s"]
        .as_u64()
        .unwrap_or_else(|| panic!("no runner row: {fleet}"));

    // GIVEN the record of the runner's presence fetched two minutes ago, inside the window
    let path = repo.join(".git/bay/fleet/fetched.json");
    let mut record: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let at = bay::clock::unix_of(record["at"].as_str().unwrap()).unwrap() - 120;
    record["at"] = Value::from(bay::clock::rfc3339_of(at));
    std::fs::write(&path, record.to_string()).unwrap();

    // WHEN a prompt reads it a whole stale window after the runner's pass
    let unknown = prompt(&test_box, &repo, "s-1", after);
    // THEN the runner, live in the record, is not reported missing
    assert!(!unknown.contains(LINE), "{unknown}");

    // WHEN a prompt reads it long enough on that the runner was stale in the record too
    let stale = prompt(&test_box, &repo, "s-1", after + 180);
    // THEN it is
    assert!(stale.contains(LINE), "{stale}");
}

/// When the clone at `repo` last recorded a fetch of the fleet refs.
fn fetched_at(repo: &Path) -> Option<String> {
    let text = std::fs::read_to_string(repo.join(".git/bay/fleet/fetched.json")).ok()?;
    let record: Value = serde_json::from_str(&text).ok()?;
    record["at"].as_str().map(str::to_owned)
}
