//! G982 (BACKLOG 401, a fleet finding, 2026-11-29: to move a post check to a new runner, its
//! owners wanted one pass from that runner first; the election gave the check to the old runner
//! on every tip while it was live, and G625 left a tip one producer answered to it). `bay runner
//! run --once --check <id> [--tip <rev>]` runs that post check on that landing of main, once,
//! as this runner's producer, outside the election and G625. It changes no runner's claims.
//!
//! Guards to mutate: in `bisect::named` (`src/bisect.rs`), the `on_main_line` test (a commit
//! off main runs) and the `served.serves` find (a check of an environment this runner does not
//! serve is run).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::g822_a_post_check_runs_on_one_live_runner::{land, ran_post, two_runners};
use crate::support;

use std::path::Path;

use support::{TestBox, result_json};

/// `bay runner run --once --check <check>` in `repo`, with `--tip <tip>` when one is given.
fn run_check(
    test_box: &TestBox,
    repo: &Path,
    check: &str,
    tip: Option<&str>,
) -> (i32, serde_json::Value) {
    let mut args = vec!["runner", "run", "--once", "--check", check];
    if let Some(tip) = tip {
        args.extend(["--tip", tip]);
    }
    result_json(test_box.bay(repo).args(&args))
}

/// How many runs of `suite` the file `runs` names.
fn runs_of(runs: &Path) -> usize {
    std::fs::read_to_string(runs)
        .unwrap_or_default()
        .lines()
        .count()
}

#[test]
fn a_named_post_check_runs_once_on_a_runner_the_election_does_not_name() {
    // GIVEN two runners, and the owner's answer to `suite` on main's tip
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners(&test_box, 600);
    land(&test_box, &owner, "src", "src/s0.rs");
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    let first = test_box.git_ok(&owner, &["rev-parse", "refs/remotes/origin/main"]);
    // AND the other runner leaves it to its live owner
    assert_eq!(ran_post(&test_box, &other, 0), "");

    // WHEN the other runner is asked to run it
    let (code, ran) = run_check(&test_box, &other, "suite", None);

    // THEN it runs it on main's tip, as its producer, and passes
    assert_eq!(code, 0, "{ran}");
    let row = &ran["detail"]["ran"][0]["post"][0];
    assert_eq!(row["check"], "suite", "{ran}");
    assert_eq!(row["tip"], first.as_str(), "{ran}");
    assert_eq!(row["verdict"], "pass", "{ran}");
    assert_eq!(
        runs_of(&runs),
        2,
        "one run of the owner, one asked of the other runner"
    );
    // AND the election is as it was: the other runner's own pass leaves the next tip to the owner
    land(&test_box, &owner, "src", "src/s1.rs");
    assert_eq!(
        ran_post(&test_box, &other, 0),
        "",
        "the named run moved the owner's claim"
    );

    // WHEN it is asked to run it on the earlier landing
    let (code, ran) = run_check(&test_box, &other, "suite", Some(&first));
    // THEN it runs there
    assert_eq!(code, 0, "{ran}");
    assert_eq!(
        ran["detail"]["ran"][0]["post"][0]["tip"],
        first.as_str(),
        "{ran}"
    );
    assert_eq!(runs_of(&runs), 3);
}

#[test]
fn a_named_post_check_that_cannot_run_here_is_refused_with_its_reason() {
    // GIVEN a runner of a policy with the post check `suite` in `local` and the pre check `tests`
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners(&test_box, 600);
    land(&test_box, &owner, "src", "src/s0.rs");
    let said = |(code, ran): (i32, serde_json::Value)| {
        assert_ne!(code, 0, "{ran}");
        assert_eq!(ran["decision"], "failed", "{ran}");
        ran["detail"].as_str().unwrap_or_default().to_owned()
    };

    // WHEN it is asked a check the policy does not name as a post check, THEN it says so
    for check in ["nope", "tests"] {
        let why = said(run_check(&test_box, &other, check, None));
        assert!(
            why.contains(&format!("names no post check {check}")),
            "{why}"
        );
    }
    // AND a commit off main's first-parent line is refused
    test_box.git_ok(&other, &["commit", "-q", "--allow-empty", "-m", "off main"]);
    let off = test_box.git_ok(&other, &["rev-parse", "HEAD"]);
    let why = said(run_check(&test_box, &other, "suite", Some(&off)));
    assert!(why.contains("is not on main's first-parent line"), "{why}");
    // AND a runner that serves none of the check's environments is refused
    test_box.git_ok(&other, &["config", "bay.checkEnvironment", "elsewhere"]);
    let why = said(run_check(&test_box, &other, "suite", None));
    assert!(
        why.contains("this runner serves no environment of suite"),
        "{why}"
    );
    assert_eq!(runs_of(&runs), 0, "a refused run ran the check");
}
