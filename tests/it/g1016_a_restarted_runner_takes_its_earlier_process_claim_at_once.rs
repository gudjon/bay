//! G1016 (BACKLOG 437, a fleet finding, 2026-12-02: a runner restarted while it checked the
//! line's head; its new process honoured the lease its dead one had left, as every other runner
//! did, and the head stood 7.5 minutes on a dead holder until the 450 s lease lapsed). A lease
//! names its holder's process; a runner that meets a claim in its own name whose lease names an
//! earlier process takes it over at once, not after the lease. The change lands once.
//!
//! The guard to mutate: `earlier_process` in `src/lease.rs` answering `false` (the restarted
//! runner then waits the 120 s lease, past the bound here).

#![cfg(unix)]

use crate::support;

use std::time::{Duration, Instant};

use support::{TestBox, check_files, passing_result, result_json};

#[test]
fn a_restarted_runner_takes_its_earlier_process_claim_at_once() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    // A check long enough for its holder to beat its lease (one heartbeat a second).
    let mut files = check_files("sleep 3", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\nlease_s = 120\nheartbeat_s = 1\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let runner = test_box.clone_of(&remote, "runner");
    test_box.git_ok(&runner, &["config", "bay.runnerName", "runner-1"]);
    test_box.git_ok(&runner, &["config", "bay.producerName", "runner-1"]);
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, submitted) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{submitted}");

    // GIVEN a runner that claimed the change, checked it under a lease it beat, and died before
    // the landing push.
    let killed = test_box
        .bay(&runner)
        .env("BAY_TEST_KILL_AT", "before-publish")
        .args(["runner", "run", "--once"])
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), Some(137), "{killed:?}");
    let lease = test_box.git_bare(
        &remote,
        &["show", &format!("refs/bay/lease/{id}:lease.json")],
    );
    assert!(lease.contains("\"holder\": \"runner-1\""), "{lease}");
    assert!(lease.contains("\"process\""), "{lease}");

    // WHEN the same runner starts again THEN its new process takes the claim over at once, not
    // after the 120 s lease, and the change lands once.
    let began = Instant::now();
    let (code, ran) = result_json(test_box.bay(&runner).args(["runner", "run", "--once"]));
    let took = began.elapsed();
    assert_eq!(code, 0, "{ran}");
    assert!(
        took < Duration::from_secs(60),
        "the takeover took {took:?}: {ran}"
    );
    assert_eq!(
        test_box.trunk_change_ids(&remote),
        vec![id.clone()],
        "{ran}"
    );
    let claims = test_box.git_bare(
        &remote,
        &["log", "--format=%s", &format!("refs/bay/changes/{id}")],
    );
    let taken_over = |claim: &str| {
        claim.contains(" epoch 2 by runner-1 ") && claim.contains("after its earlier process")
    };
    assert!(claims.lines().any(taken_over), "{claims}");
}
