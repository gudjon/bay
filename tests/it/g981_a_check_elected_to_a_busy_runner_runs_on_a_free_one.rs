//! G981 (seen 2026-11-29: a runner ran a post check for 2,683 s, and a
//! sibling check of its environment, elected to it, wrote no record for 110 min while the other
//! runner of the environment ran nothing there). A runner's presence names the post pieces it
//! runs. A runner busy in a check's environment does not stand in that check's election, so the
//! check goes to a runner free there; the runner that runs a check keeps it. G1122: a runner
//! stands while its piece is younger than its live window, so the check waits that long first.
//!
//! Guards to mutate: in `bisect::owner_among` (`src/bisect.rs`), the `busy_for` filter (the other
//! runner leaves `suite` to its busy owner) and the `keeps` return (the other runner runs `slow`
//! beside the owner that runs it); in `bisect::busy_for`, the live-window test (the other runner
//! takes `suite` from an owner a few seconds into its piece).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::g822_a_post_check_runs_on_one_live_runner::{land, ran_post};
use crate::support;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use support::{EXECUTOR, TestBox, check_files, passing_result};

/// A runner's weight for the post check `check` in the environment `local` (G822).
fn weight(check: &str, runner: &str) -> u64 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{check}\0local\0{runner}"));
    u64::from_be_bytes(digest[..8].try_into().unwrap())
}

/// Of the two runners, the one `check` weighs most with.
pub(crate) fn owner_of(check: &str) -> &'static str {
    if weight(check, EXECUTOR) > weight(check, "other") {
        EXECUTOR
    } else {
        "other"
    }
}

/// A child killed when the test ends, so a failed assertion never leaves it running.
pub(crate) struct Reaped(pub(crate) std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Lets `slow` go when it is dropped, so a failed assertion never leaves it waiting.
pub(crate) struct Release(pub(crate) PathBuf);

impl Drop for Release {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.0, "");
    }
}

/// Whether `done` holds within `limit`.
pub(crate) fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    true
}

/// How many runs of `check` the file `runs` names.
pub(crate) fn runs_of(runs: &Path, check: &str) -> usize {
    std::fs::read_to_string(runs)
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == check)
        .count()
}

/// `files` with a post check of the environment `local` for each of `ids`, and the runner's post
/// loop on.
fn with_post_checks(mut files: Vec<(String, String)>, ids: &[&str]) -> Vec<(String, String)> {
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            for id in ids {
                let _ = write!(
                    text,
                    "\n[[check]]\nid = \"{id}\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check {id}\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 300\n"
                );
            }
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\npost = true\nbisect_post = false\n".to_owned(),
    ));
    files
}

#[test]
fn a_check_elected_to_a_runner_busy_in_its_environment_runs_on_a_free_one() {
    // GIVEN two runners of one environment and two post checks there, `suite` and a slow one,
    // both elected to the same runner
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let owner_name = owner_of("suite");
    let slow = (0..64)
        .map(|n| format!("slow-{n}"))
        .find(|id| owner_of(id) == owner_name)
        .unwrap();
    let runs = test_box.path().join("runs");
    let hold = test_box.path().join("hold");
    let go = test_box.path().join("go");
    let suite_log = test_box.relay(&format!("echo suite >> '{}'", runs.display()));
    let slow_log = test_box.relay(&format!(
        "echo {slow} >> '{runs}'; if [ -e '{hold}' ]; then i=0; until [ -e '{go}' ] || \
         [ ! -e '{runs}' ] || [ $i -ge 6000 ]; do sleep 0.05; i=$((i+1)); done; fi",
        runs = runs.display(),
        hold = hold.display(),
        go = go.display()
    ));
    let files = with_post_checks(
        check_files(
            // A relay call ends in its here-document, so each `fi` starts a line of its own.
            &format!(
                "if [ \"$1\" = suite ]; then\n{suite_log}fi\nif [ \"$1\" = {slow} ]; then\n{slow_log}fi"
            ),
            &passing_result(1),
            1,
            60,
        ),
        &["suite", slow.as_str()],
    );
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    test_box.git_ok(&repo, &["config", "bay.runnerName", EXECUTOR]);
    let peer = test_box.clone_of(&remote, "other");
    test_box.git_ok(&peer, &["config", "bay.runnerName", "other"]);
    test_box.git_ok(&peer, &["config", "bay.producerName", "other-checks"]);
    let (owner, other) = if owner_name == EXECUTOR {
        (repo, peer)
    } else {
        (peer, repo)
    };

    // AND the owner's answers to both on one tip, so the election holds them
    land(&test_box, &owner, "src", "src/s0.rs");
    let mut first = [
        ran_post(&test_box, &owner, 0),
        ran_post(&test_box, &owner, 0),
    ];
    first.sort();
    let mut both = ["suite".to_owned(), slow.clone()];
    both.sort();
    assert_eq!(first, both);

    // WHEN the owner's loop runs the slow check on a new tip, and holds there
    std::fs::write(&hold, "").unwrap();
    let log = test_box.path().join("runner.log");
    let _child = Reaped(
        test_box
            .bay_process(&owner)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let release = Release(go);
    let said = || std::fs::read_to_string(&log).unwrap_or_default();
    land(&test_box, &owner, "src", "src/s1.rs");
    assert!(
        within(Duration::from_secs(90), || runs_of(&runs, &slow) >= 2),
        "the owner never ran {slow} on the new tip: {}",
        said()
    );
    let started = Instant::now();
    land(&test_box, &owner, "src", "src/s2.rs");

    // THEN, G1122: while the owner's piece is younger than its live window, the other runner
    // leaves `suite` to it, as a piece that young may have ended already
    let young = ran_post(&test_box, &other, 0);
    let took = started.elapsed().as_secs();
    if took < 30 {
        assert_eq!(
            young,
            "",
            "suite left an owner {took}s into its piece: {}",
            said()
        );
    }
    // AND once that piece is older than the window, the other runner runs `suite` there, which
    // the busy owner cannot
    assert!(
        young == "suite"
            || within(Duration::from_secs(180), || ran_post(&test_box, &other, 0)
                == "suite"),
        "suite waited on an owner busy in its environment: {}",
        said()
    );
    // AND it leaves the slow check to the runner that runs it
    assert_eq!(ran_post(&test_box, &other, 0), "", "{}", said());
    assert_eq!(runs_of(&runs, &slow), 2, "{}", said());
    drop(release);
}
