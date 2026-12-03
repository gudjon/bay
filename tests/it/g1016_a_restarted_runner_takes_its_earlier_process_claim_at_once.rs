//! G1016 (BACKLOG 437, a fleet finding, 2026-12-02: a runner restarted while it checked the
//! line's head; its new process honoured the lease its dead one had left, as every other runner
//! did, and the head stood 7.5 minutes on a dead holder until the 450 s lease lapsed). A lease
//! names its holder's process; a runner that meets a claim in its own name whose lease names an
//! earlier process takes it over at once, not after the lease. The change lands once.
//!
//! The guard to mutate: `earlier_process` in `src/lease.rs` answering `false` (the restarted
//! runner then waits the 120 s lease, past the bound here).
//!
//! G1024 (the 0.7.76 gate: 33 tests whose runners share one name went red): the earlier process
//! must have ended. A second process under the same name, while the first lives and beats its
//! lease, takes nothing from it; before, each newer process took the live holder's claim and ran
//! its check again. The guard to mutate: `ended` in `src/lease.rs` answering `true` for a
//! process the kernel still lists.

#![cfg(unix)]

use crate::support;

use std::path::Path;
use std::process::{Command as StdCommand, Stdio};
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

/// Waits until the host `remote`'s lease of `change` names `holder`, for at most 60 s.
fn wait_held_by(remote: &Path, change: &str, holder: &str) {
    let name = format!(
        "{}:{}",
        bay::lease::lease_ref(change),
        bay::lease::LEASE_FILE
    );
    let start = Instant::now();
    loop {
        let shown = StdCommand::new("git")
            .arg("--git-dir")
            .arg(remote)
            .args(["show", &name])
            .output()
            .unwrap();
        if shown.status.success() {
            let lease: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
            if lease["holder"] == holder {
                return;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "no lease of {change} named {holder}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_live_process_under_the_same_runner_name_keeps_its_claim() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    // A check long enough for a second pass to meet its holder's claim.
    let mut files = check_files("sleep 15", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\nlease_s = 120\nheartbeat_s = 1\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let named = |clone: &str| {
        let clone = test_box.clone_of(&remote, clone);
        test_box.git_ok(&clone, &["config", "bay.runnerName", "runner-1"]);
        test_box.git_ok(&clone, &["config", "bay.producerName", "runner-1"]);
        clone
    };
    let first = named("first");
    let second = named("second");
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, submitted) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{submitted}");

    // GIVEN a runner process that holds the change's check under its lease
    let holder = test_box
        .bay_process(&first)
        .args(["--json", "runner", "run", "--once"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    wait_held_by(&remote, &id, "runner-1");

    // WHEN a second process under the same runner name runs a pass while the first lives
    let (code, ran) = result_json(test_box.bay(&second).args(["runner", "run", "--once"]));
    assert_eq!(code, 0, "{ran}");

    // THEN it takes no claim from the first, and the first lands the change once
    let held = holder.wait_with_output().unwrap();
    assert!(held.status.success(), "{held:?}");
    assert_eq!(
        test_box.trunk_change_ids(&remote),
        vec![id.clone()],
        "{ran}"
    );
    let claims = test_box.git_bare(
        &remote,
        &["log", "--format=%s", &format!("refs/bay/changes/{id}")],
    );
    assert!(!claims.contains("after its earlier process"), "{claims}");
}
