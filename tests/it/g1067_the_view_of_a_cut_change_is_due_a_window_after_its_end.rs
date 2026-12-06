//! G1067 (a fleet finding, 2026-12-06: after 0.7.82, 8 of the 11 views of ended changes left in
//! one store were of landed changes, each kept until a retention window after its chain's
//! retention cut). A runner cuts a chain a retention window after its change ended, and a start
//! took the cut's own time as the end, so a view that holds work was saved and freed two windows
//! after its change ended. The end is now the cut's second link: a landed change's published
//! commit, an abandoned change's abandon request. A verdict kept under the old dating is not
//! read. Each test dates the cut, the draft and the land request a month on; only the published
//! commit or the abandon request is dated now. A runner's pass reads the chains again after it
//! lands a change, so with no window it cuts the chain it landed at once, dated now: the landed
//! test's window is a few seconds, waited out in real time before the cut dated a month on.
//!
//! Guards to mutate: in `src/start.rs`, `ended_with` answering the head (both views stay), the
//! cut's first link (both views stay) or its last (both views stay).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use support::{EXECUTOR, TestBox, TestKeys, check_files, passing_result, result_json};

/// A month from now, as Git reads a date.
fn month_on() -> String {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 30 * 86_400;
    format!("{at} +0000")
}

/// The landed test's retention window: longer than the pass that lands a change, so that pass
/// does not cut it.
const LANDED_WINDOW_S: u64 = 20;

/// A host whose retention window is `window_s`, an agent's clone of it with enrolled keys, and
/// a runner's clone.
fn host(test_box: &TestBox, window_s: u64) -> (PathBuf, PathBuf, PathBuf, TestKeys) {
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        format!("[retention]\nwindow_s = {window_s}\n"),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let keys = test_box.keys();
    test_box.enroll(&repo, &keys);
    test_box.use_keys(&repo, &keys);
    let runner = test_box.clone_of(&host, "runner");
    test_box.use_keys(&runner, &keys);
    (host, repo, runner, keys)
}

/// A change started as `name` on `src/` with a new file, submitted with its draft and its land
/// request dated a month on: its id, its view and the operation.
fn submitted(test_box: &TestBox, repo: &Path, name: &str) -> (String, PathBuf, String) {
    let started = test_box.bay_ok(repo, &["start", name, "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(format!("src/{id}.rs")), "fn x() {}\n").unwrap();
    let date = month_on();
    let (code, submitted) = result_json(
        test_box
            .bay(&view)
            .arg("merge")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date),
    );
    assert_eq!(code, 0, "{submitted}");
    let op_id = submitted["op_id"].as_str().unwrap().to_owned();
    (id, view, op_id)
}

/// The host's record of change `id`.
fn host_record(test_box: &TestBox, host: &Path, id: &str) -> serde_json::Value {
    let text = test_box.git_bare(
        host,
        &["show", &format!("refs/bay/changes/{id}:change.json")],
    );
    serde_json::from_str(&text).unwrap()
}

/// Change `id`'s operation `op_id` joined as an executor joins it, and runner passes in `runner`,
/// dated now, until the host's record of `id` says it landed, its chain not cut.
fn landed(
    test_box: &TestBox,
    (host, repo, runner): (&Path, &Path, &Path),
    keys: &TestKeys,
    (id, op_id): (&str, &str),
) {
    let signer = bay::signing::Signer {
        key: keys.executor.clone(),
        name: EXECUTOR.to_owned(),
    };
    let opened = bay::repo::Repo::open(repo).unwrap();
    bay::queue::join(&opened, Some(&signer), op_id, id).unwrap();
    for _ in 0..10 {
        let ran = test_box.bay_ok(runner, &["runner", "run", "--once"]);
        for entry in ran["detail"]["ran"].as_array().into_iter().flatten() {
            assert!(entry.get("error").is_none(), "{ran}");
        }
        let record = host_record(test_box, host, id);
        if record["state"] == "landed" {
            assert_eq!(record["retention_cut"], false, "{record}");
            return;
        }
    }
    panic!("{id} never landed: {}", host_record(test_box, host, id));
}

/// One runner pass in `runner` with every commit it writes dated a month on, which must cut the
/// chain of `id`: then the agent's store in `repo` reads the cut and holds its head, dated a
/// month on.
fn cut_a_month_on(test_box: &TestBox, (host, repo, runner): (&Path, &Path, &Path), id: &str) {
    let date = month_on();
    let (code, ran) = result_json(
        test_box
            .bay(runner)
            .args(["runner", "run", "--once"])
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date),
    );
    assert_eq!(code, 0, "{ran}");
    let head = ran["detail"]["ran"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["change"] == id)
        .and_then(|entry| entry["retention_cut"].as_str())
        .unwrap_or_else(|| panic!("the pass cut no chain of {id}: {ran}"))
        .to_owned();
    let _ = test_box.bay_ok(repo, &["status"]);
    test_box.git_ok(repo, &["fetch", "-q", host.to_str().unwrap(), &head]);
    let dated: u64 = test_box
        .git_ok(repo, &["log", "-1", "--format=%ct", &head])
        .trim()
        .parse()
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(
        dated > now + 29 * 86_400,
        "the cut {head} of {id} is dated {dated}"
    );
}

/// The paths of the work saved for change `id` under bay's local ref in `repo` (G784).
fn saved(test_box: &TestBox, repo: &Path, id: &str) -> Vec<String> {
    let saved = test_box.git_ok(
        repo,
        &[
            "ls-tree",
            "-r",
            "--name-only",
            &format!("refs/bay/view-kept/{id}"),
        ],
    );
    saved.lines().map(str::to_owned).collect()
}

/// Whether `view` or its journal is still on disk.
fn on_disk(view: &Path) -> (bool, bool) {
    (view.exists(), view.with_extension("journal").exists())
}

#[test]
fn a_cut_landed_views_work_is_saved_and_freed_a_window_after_its_landing() {
    let test_box = TestBox::new();
    // GIVEN a retention window the landing pass does not reach, so a view of an ended change that
    // holds work is due that window after its end
    let (host, repo, runner, keys) = host(&test_box, LANDED_WINDOW_S);
    let at = (host.as_path(), repo.as_path(), runner.as_path());
    // AND a change submitted with its draft and land request dated a month on, landed now
    let (done, view, op_id) = submitted(&test_box, &repo, "CUT-1");
    landed(&test_box, at, &keys, (done.as_str(), op_id.as_str()));
    // AND, after its landing, work no draft holds in its view
    std::fs::write(view.join("src/notes.txt"), "mine\n").unwrap();
    // AND, the window past, its chain cut by a runner whose commits are dated a month on, the
    // cut held here
    std::thread::sleep(Duration::from_secs(LANDED_WINDOW_S + 1));
    cut_a_month_on(&test_box, at, &done);
    assert_eq!(on_disk(&view), (true, true));

    // WHEN the next change starts
    let next = test_box.bay_ok(&repo, &["start", "CUT-NEXT", "--paths", "src/"]);

    // THEN the view's work is saved under bay's local ref, and the view goes: its change ended
    // when it landed, whatever the date of its cut, its draft or its land request
    assert_eq!(on_disk(&view), (false, false), "{next}");
    let kept = saved(&test_box, &repo, &done);
    assert!(kept.iter().any(|path| path == "src/notes.txt"), "{kept:?}");
}

#[test]
fn a_cut_abandoned_views_work_is_saved_and_freed_a_window_after_its_abandon() {
    let test_box = TestBox::new();
    let (host, repo, runner, _keys) = host(&test_box, 0);
    let at = (host.as_path(), repo.as_path(), runner.as_path());
    // GIVEN no retention window, so a view of an ended change that holds work is due at its end
    // AND a change submitted with its draft and land request dated a month on, abandoned now
    let (gone, view, _) = submitted(&test_box, &repo, "GONE-1");
    test_box.bay_ok(&repo, &["abandon", &gone, "--why", "not needed"]);
    // AND work no draft holds in its view
    std::fs::write(view.join("src/notes.txt"), "mine\n").unwrap();
    // AND its chain cut by a runner whose commits are dated a month on, the cut held here
    cut_a_month_on(&test_box, at, &gone);
    assert_eq!(on_disk(&view), (true, true));

    // WHEN the next change starts
    let next = test_box.bay_ok(&repo, &["start", "GONE-NEXT", "--paths", "src/"]);

    // THEN the view's work is saved under bay's local ref, and the view goes
    assert_eq!(on_disk(&view), (false, false), "{next}");
    let kept = saved(&test_box, &repo, &gone);
    assert!(kept.iter().any(|path| path == "src/notes.txt"), "{kept:?}");
}
