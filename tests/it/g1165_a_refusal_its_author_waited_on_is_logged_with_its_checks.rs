//! G1165 (a fleet finding, 2026-12-12: 84 of a month's refusals on one box named no check, since
//! `bay merge --wait` wrote no event and the next runner pass wrote it with no detail): a refusal
//! its author's own `bay merge --wait` reaches is logged at once, with the check that refused it,
//! and wakes no one. `bay status --checks` counts it for that check, and a runner pass after it
//! writes no second event.
//!
//! Guard to mutate, in `src/publish.rs` `submit_land`: drop the `logged_in_session` call after
//! the `wait && online` run, and the log holds no event until a runner pass, which names no check.

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;

use support::{TestBox, check_files, passing_result, result_json};

/// `tests` fails while `src/worse.rs` is in the tree.
const BEFORE: &str =
    r#"fail=no; case "$req" in *'"plan":{"id":"tests"'*) [ -f src/worse.rs ] && fail=yes ;; esac"#;

/// Every refusal event in the remote's runner logs, oldest first.
fn refusals(test_box: &TestBox, remote: &Path) -> Vec<Value> {
    let logs = test_box.git_bare(
        remote,
        &["for-each-ref", "--format=%(refname)", "refs/bay/log/"],
    );
    let mut events = Vec::new();
    for log in logs.lines() {
        for commit in test_box
            .git_bare(remote, &["rev-list", "--reverse", log])
            .lines()
        {
            let text = test_box.git_bare(remote, &["show", &format!("{commit}:record.json")]);
            let record: Value = serde_json::from_str(&text).unwrap();
            if record["schema"] == "bay.event/1" && record["kind"] == "check_failed" {
                events.push(record);
            }
        }
    }
    events
}

#[test]
fn a_refusal_its_author_waited_on_is_logged_with_its_checks() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let pass = passing_result(1);
    let fail = pass.replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    assert_ne!(pass, fail, "the failing result must differ: {fail}");
    let result = format!("if [ \"$fail\" = yes ]; then {fail}; else {pass}; fi");
    let files = check_files(BEFORE, &result, 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let executor = test_box.clone_of(&remote, "executor");

    // GIVEN a change whose tree fails tests
    let started = test_box.bay_ok(&repo, &["start", "worse", "--paths", "src"]);
    let change = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/worse.rs"), "x\n").unwrap();

    // WHEN its author's own `bay merge --wait` reaches the refusal
    let (code, refused) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");

    // THEN the log holds its event before any runner pass, naming tests failing, with no wake
    let events = refusals(&test_box, &remote);
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    assert_eq!(event["change"], change.as_str(), "{event}");
    assert_eq!(event["reason"], "CHECK_FAILED", "{event}");
    let failing = event["detail"]["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|row| row["check"] == "tests" && row["verdict"] == "product_failure");
    assert!(failing, "{event}");
    assert!(event.get("wake").is_none(), "{event}");
    // AND the checks read counts it for tests, with none unnamed
    let read = test_box.bay_ok(&repo, &["status", "--checks"]);
    let tests = read["detail"]["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["check"] == "tests")
        .unwrap_or_else(|| panic!("no row for tests: {read}"));
    assert_eq!(tests["refused"], 1, "{read}");
    assert_eq!(tests["last"]["change"], change.as_str(), "{read}");
    assert_eq!(read["detail"]["unnamed"], 0, "{read}");

    // WHEN a runner pass follows
    test_box.bay_ok(&executor, &["runner", "run", "--once"]);
    // THEN it writes no second event
    assert_eq!(refusals(&test_box, &remote).len(), 1);
}
