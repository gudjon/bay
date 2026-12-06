//! G1075 (BACKLOG 507; seen 2026-12-06: a runner's store kept the view of a change that ended
//! seven weeks before, and Git migrates no store that has a work tree). Only `bay start` freed
//! the views of ended changes (G97, G640), and no change starts in a runner's clone. A runner's
//! idle pass now frees them there too, a day after their change ended, at most once an hour.
//!
//! Guards to mutate, in `src/executor.rs`: the `free_views` call dropped (the day-old view
//! stays); `FREE_VIEWS_AFTER` as zero (the view of the change that just landed goes).

// Each case runs a shell script (the check's adapter), so these run on Unix only.
#![cfg(unix)]

use std::path::PathBuf;

use crate::support;

use serde_json::json;
use support::{TestBox, check_files, passing_result, result_json};

/// The views' clock skew a test build reads (`bay::view::release_clock`).
const SKEW: &str = "BAY_TEST_VIEW_CLOCK_SKEW_S";

#[test]
fn a_runners_idle_pass_frees_the_view_of_a_change_that_ended_a_day_ago() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let started = test_box.bay_ok(&repo, &["start", "CARD-1", "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/b.rs"), "fn b() {}\n").unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    assert_eq!(landed["decision"], "merged", "{landed}");

    // WHEN the runner passes on today's clock THEN the view of the change that just landed stays
    for _ in 0..2 {
        let ran = test_box.bay_ok(&repo, &["runner", "run", "--once"]);
        assert!(view.exists(), "the view went as its change landed: {ran}");
    }

    // WHEN it passes a day and an hour on
    let (code, ran) = result_json(
        test_box
            .bay(&repo)
            .args(["runner", "run", "--once"])
            .env(SKEW, "90000"),
    );
    assert_eq!(code, 0, "{ran}");

    // THEN it freed the view, and the clone's only work tree is its own
    assert!(!view.exists(), "the day-old view stayed: {ran}");
    let freed: Vec<&serde_json::Value> = ran["detail"]["ran"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| step.get("views_freed"))
        .collect();
    assert_eq!(freed, [&json!([id])], "{ran}");
    let listed = test_box.git_ok(&repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(
        listed
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1,
        "{listed}"
    );
}
