//! G1265 (a fleet measurement, 2026-12-22: the runners' names gave a 14 min post check to a loaded
//! machine on 42 of 45 runs in a day, while a machine that ran it in 7 min stood idle). A runner
//! whose runs of a post check on main's newest landings take clearly longer than another live
//! runner's leaves the check to that runner, and runs it when no other runner is live.
//!
//! Guards to mutate: in `src/bisect.rs`, `slower`'s `least * 1.5` (make it `least * 1e9`: the owner
//! by name runs the last tip) and `owner_among`'s `.or_else(|| heaviest(entry, free()))` with its
//! `.unwrap_or(me)` hold the last case.

#![cfg(unix)]

use crate::g822_a_post_check_runs_on_one_live_runner::{land, ran_post, runs_of};
use crate::support;

use std::fmt::Write as _;

use support::{EXECUTOR, TestBox, check_files, passing_result};

#[test]
fn a_runner_that_runs_a_post_check_slower_leaves_it_to_the_faster_one() {
    // GIVEN two runners of one environment, and a post check that takes 4 s on a tree with an odd
    // count of files in `src`
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let runs = test_box.path().join("runs");
    let log = test_box.relay(&format!("echo suite >> '{}'", runs.display()));
    let mut files = check_files(
        &format!(
            "[ \"$1\" = suite ] && {{ {log}\ncase $(ls src | wc -l) in *[13579]) sleep 4 ;; esac; }}"
        ),
        &passing_result(1),
        1,
        60,
    );
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            let _ = write!(
                text,
                "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 600\n"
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

    // AND the owner by name ran it on three slow trees, the other on three quick ones, each time
    // reading the owner's presence stale
    for round in 0..3 {
        land(&test_box, &owner, "src", &format!("src/s{round}.rs"));
        assert_eq!(ran_post(&test_box, &owner, 0), "suite", "round {round}");
        land(&test_box, &owner, "src", &format!("src/q{round}.rs"));
        assert_eq!(ran_post(&test_box, &other, 900), "suite", "round {round}");
    }
    assert_eq!(runs_of(&runs), 6);

    // WHEN a new tip lands
    land(&test_box, &owner, "src", "src/z0.rs");

    // THEN the slower runner leaves the check to the faster one, which runs it
    assert_eq!(
        ran_post(&test_box, &owner, 0),
        "",
        "a slower runner ran a post check a faster live runner would run"
    );
    assert_eq!(ran_post(&test_box, &other, 0), "suite");

    // AND once the faster one reads stale, the slower one runs it
    land(&test_box, &owner, "src", "src/z1.rs");
    assert_eq!(ran_post(&test_box, &owner, 900), "suite");
    assert_eq!(runs_of(&runs), 8);
}
