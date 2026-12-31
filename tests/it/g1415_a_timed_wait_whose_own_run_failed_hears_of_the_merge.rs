//! G1415 (seen 2026-12-31: a `bay merge --wait=1800` answered 7 minutes and 40 seconds after a runner
//! merged its change). The wait's own run failed under its own claim, so the chain in this clone
//! still named the clone as the holder, and the wait read only that chain. A timed wait whose own
//! run has ended reads the chain from the remote once a heartbeat, whoever the chain names.
//!
//! Guard to mutate: `src/publish.rs` `watch_until_done`, set `alone` to `false`: the wait ends
//! `queued` at its limit.

#![cfg(unix)]

use crate::support;

use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{TestBox, check_files, passing_result};

#[test]
fn a_timed_wait_whose_own_run_failed_hears_of_the_merge() {
    let test_box = TestBox::new();
    // GIVEN a repository with one check, and a runner's clone on another machine
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let check = check_files("", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &check);
    test_box.git_ok(&repo, &["config", "bay.machine", "dev-box"]);
    let runner = test_box.clone_of(&remote, "runner");
    test_box.git_ok(&runner, &["config", "bay.machine", "runner-box"]);
    test_box.git_ok(&runner, &["config", "bay.runnerName", "exec-r"]);
    let (id, view) = test_box.start_and_edit(&repo);

    // WHEN a timed wait's own run ends right after it claimed the change
    let waiting = test_box
        .bay_process(&view)
        .args(["--json", "merge", "--wait=60"])
        .env("BAY_TEST_KILL_AT", "after-claim")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let chain = format!("refs/bay/changes/{id}");
    let began = Instant::now();
    while !test_box
        .git_ok(&repo, &["show", &format!("{chain}:change.json")])
        .contains("\"owner\"")
    {
        assert!(
            began.elapsed() < Duration::from_secs(40),
            "the own run never claimed the change"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // AND a runner takes the claim over once its lease ends, and merges in its own clone
    while !test_box.trunk_change_ids(&remote).contains(&id) {
        assert!(
            began.elapsed() < Duration::from_secs(45),
            "the runner did not merge the change"
        );
        test_box.bay_ok(&runner, &["runner", "run", "--once"]);
        std::thread::sleep(Duration::from_millis(300));
    }

    // THEN the wait answers merged, not queued at its limit
    let out = waiting.wait_with_output().unwrap();
    let result: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stdout)));
    assert_eq!(result["decision"], "merged", "{result}");
}
