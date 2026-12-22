//! G1270 (a fleet finding, 2026-12-22: the runners' names gave a post check to a machine that
//! reached its 300 s timeout on 16 runs in a row, while another machine passed it in 76 s). A
//! runner whose newest run of a post check reached the timeout leaves the check to another live
//! runner, though that one has no run to compare, and runs it when no other runner is live.
//!
//! Guard to mutate: in `src/bisect.rs`, `slower`'s `.filter(|(_, (_, cut))| *cut)` (make it
//! `false`: the owner by name runs the second tip too).

#![cfg(unix)]

use crate::g822_a_post_check_runs_on_one_live_runner::{land, ran_post, runs_of};
use crate::support;

use std::fmt::Write as _;

use support::{EXECUTOR, TestBox, check_files, passing_result};

#[test]
fn a_runner_whose_newest_run_reached_the_timeout_leaves_the_check_to_another() {
    // GIVEN two runners of one environment, and a post check with a 20 s timeout that takes
    // longer on a tree with three files in `src`
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let runs = test_box.path().join("runs");
    let log = test_box.relay(&format!("echo suite >> '{}'", runs.display()));
    let mut files = check_files(
        &format!(
            "[ \"$1\" = suite ] && {{ {log}\ncase $(ls src | wc -l) in 3) sleep 60 ;; esac; }}"
        ),
        &passing_result(1),
        1,
        60,
    );
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            let _ = write!(
                text,
                "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 20\n"
            );
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\npost = true\nbisect_post = false\n".to_owned(),
    ));
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n"), ("src/b.rs", "")],
        &files,
    );
    test_box.git_ok(&repo, &["config", "bay.runnerName", EXECUTOR]);
    test_box.git_ok(&repo, &["config", "bay.producerName", "repo-checks"]);
    let other = test_box.clone_of(&remote, "other");
    test_box.git_ok(&other, &["config", "bay.runnerName", "other"]);
    test_box.git_ok(&other, &["config", "bay.producerName", "other-checks"]);
    let weight = crate::g822_a_post_check_runs_on_one_live_runner::weight;
    let (owner, other) = if weight(EXECUTOR) > weight("other") {
        (repo, other)
    } else {
        (other, repo)
    };

    // AND both runners are live, and the owner by name ran it to its timeout on the third file
    ran_post(&test_box, &owner, 0);
    ran_post(&test_box, &other, 0);
    let before = runs_of(&runs);
    land(&test_box, &owner, "src", "src/s0.rs");
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    assert_eq!(runs_of(&runs), before + 1);

    // WHEN a new tip lands
    land(&test_box, &owner, "src", "src/z0.rs");

    // THEN the owner leaves the check to the other runner, which runs it
    assert_eq!(
        ran_post(&test_box, &owner, 0),
        "",
        "a runner that reached the timeout ran the check again, with another runner free"
    );
    assert_eq!(ran_post(&test_box, &other, 0), "suite");

    // AND once the other reads stale, the owner runs it
    land(&test_box, &owner, "src", "src/z1.rs");
    assert_eq!(ran_post(&test_box, &owner, 900), "suite");
    assert_eq!(runs_of(&runs), before + 3);
}
