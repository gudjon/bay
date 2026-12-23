//! G1298 (a fleet ask, 2026-12-23: an agent that keeps many agents working had to put
//! `status --all`, the red checks and each change's refusal together to find what nobody acted on).
//! `bay status --stuck` lists it, each with the command that moves it, and its exit code says
//! whether there is any.
//!
//! Guards to mutate, in `src/stuck.rs`: `changes` listing whatever its age (the refused change of
//! today is listed); `run` answering `ok` with rows (the exit code); `Kind`'s order.

// Each case runs a shell script (the check's adapter), so these run on Unix only.
#![cfg(unix)]

use std::path::PathBuf;

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

#[test]
fn a_change_nobody_acts_on_is_listed_with_its_command_and_a_fresh_one_is_not() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let failure = passing_result(1).replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    let files = check_files(&failure, "exit 0", 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);

    // GIVEN nothing open
    let read = test_box.bay_ok(&repo, &["status", "--stuck"]);
    assert_eq!(read["detail"]["stopped"], 0, "{read}");

    let ago = |seconds: u64| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        format!("@{} +0000", now - seconds)
    };
    let start = |intent: &str, seconds: u64| -> (String, PathBuf) {
        let date = ago(seconds);
        let (code, started) = result_json(
            test_box
                .bay(&repo)
                .env("GIT_COMMITTER_DATE", &date)
                .env("GIT_AUTHOR_DATE", &date)
                .args(["start", intent, "--paths", "src/"]),
        );
        assert_eq!(code, 0, "{started}");
        (
            started["change"].as_str().unwrap().to_owned(),
            PathBuf::from(started["detail"]["view"].as_str().unwrap()),
        )
    };
    // GIVEN a change left two days ago, one opened now, and one started two hours ago and
    // refused now
    let (left, _) = start("CARD-LEFT", 2 * 86_400);
    let _fresh = start("CARD-FRESH", 0);
    let (refused, view) = start("CARD-REFUSED", 7200);
    std::fs::write(view.join("src/b.rs"), "fn b() {}\n").unwrap();
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait=120"]));
    assert_ne!(code, 0, "{merged}");

    // WHEN the repository is read
    let (code, read) = result_json(test_box.bay(&repo).args(["status", "--stuck"]));

    // THEN only the one left is listed, with its command, and the exit code says so
    assert_eq!(code, 10, "{read}");
    assert_eq!(read["reason"], "WORK_STOPPED", "{read}");
    let rows = read["detail"]["stuck"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{read}");
    assert_eq!(rows[0]["kind"], "idle", "{read}");
    assert_eq!(rows[0]["name"], left.as_str(), "{read}");
    assert_eq!(rows[0]["actor"], "agent", "{read}");
    assert_eq!(rows[0]["next"], format!("bay start {left}"), "{read}");
    assert!(rows[0]["age_s"].as_u64().unwrap() >= 2 * 86_400, "{read}");
    assert_ne!(rows[0]["name"], refused.as_str(), "{read}");

    // AND once it is given up, nothing stands still
    test_box.bay_ok(&repo, &["abandon", &left, "--why", "nobody needs it"]);
    let read = test_box.bay_ok(&repo, &["status", "--stuck"]);
    assert_eq!(read["detail"]["stopped"], 0, "{read}");
}
