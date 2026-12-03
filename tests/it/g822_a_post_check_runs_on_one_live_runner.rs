//! G822 (a fleet finding, 2026-11-19: three runners served one environment, and each ran every
//! post check on each tip it found unanswered; 23.0 of 49.1 post runner-hours in a day were second
//! and third runs of one check on one tip, started before the first run had answered). Of the live
//! runners that serve a post check's environment (and that the check's producers name, where it
//! names any), one owns the check: the one with the highest weight from the check, its environment
//! and the runner's name. Another runner runs the check only when its newest answer on main's
//! newest landings is as old as its timeout (with no answer there, a landing that wakes it: G1019),
//! or when the owner's presence reads stale.
//!
//! Guards to mutate: the `left_to` call in `bisect::tips` (`src/bisect.rs`); drop it and the
//! runner that does not own the check runs it beside its live owner. The timeout test in
//! `bisect::left_to`; drop it and a check whose owner gave no answer within its timeout waits on
//! that owner. The liveness filter in `presence::live` (`src/presence.rs`); drop it and a check
//! waits on an owner whose presence reads stale.
//!
//! G940 (a fleet measurement, 2026-11-27: an origin took the other boxes' presences from its
//! hosted remote once a minute, so a peer's presence reached a runner 36 to 100 s old and read
//! stale by the strict live minute; a runner then ran a 700 s post check on tips its owner ran
//! it on): the owner stays the owner for its lease. Guard to mutate: `presence::members` in
//! `bisect::Fresh` (`src/bisect.rs`); read `presence::live` there again and the third case runs
//! the check beside its owner.

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use support::{EXECUTOR, TestBox, check_files, passing_result, result_json};

/// A runner's weight for the post check `suite` in the environment `local`: the first eight
/// bytes of the SHA-256 of the check, its environment and the runner's name.
pub(crate) fn weight(runner: &str) -> u64 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("suite\0local\0{runner}"));
    u64::from_be_bytes(digest[..8].try_into().unwrap())
}

/// Two runner clones of one remote that serve one environment, and the post check `suite` with
/// `timeout_s`. Each runner writes its presence with its 10 s cadence, so it reads live for a
/// minute: three cadences and half a minute.
/// Returns the clone that owns `suite`, the clone that does not, and the file each run of
/// `suite` writes a line to.
pub(crate) fn two_runners(test_box: &TestBox, timeout_s: u64) -> (PathBuf, PathBuf, PathBuf) {
    two_runners_with(test_box, timeout_s, "", "")
}

/// [`two_runners`], with `runner` added to the `[runner]` table and `check` to the check's.
pub(crate) fn two_runners_with(
    test_box: &TestBox,
    timeout_s: u64,
    runner: &str,
    check: &str,
) -> (PathBuf, PathBuf, PathBuf) {
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let runs = test_box.path().join("runs");
    let log = test_box.relay(&format!("echo suite >> '{}'", runs.display()));
    let mut files = check_files(
        &format!("[ \"$1\" = suite ] && {log}"),
        &passing_result(1),
        1,
        60,
    );
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            let _ = write!(
                text,
                "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = {timeout_s}\n{check}"
            );
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        format!("[runner]\npost = true\nbisect_post = false\n{runner}"),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    test_box.git_ok(&repo, &["config", "bay.runnerName", EXECUTOR]);
    let other = test_box.clone_of(&remote, "other");
    test_box.git_ok(&other, &["config", "bay.runnerName", "other"]);
    test_box.git_ok(&other, &["config", "bay.producerName", "other-checks"]);
    if weight(EXECUTOR) > weight("other") {
        (repo, other, runs)
    } else {
        (other, repo, runs)
    }
}

/// Lands a change that writes `path` in `dir`.
pub(crate) fn land(test_box: &TestBox, repo: &Path, dir: &str, path: &str) {
    let started = test_box.bay_ok(repo, &["start", path, "--paths", dir]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(path), format!("{path}\n")).unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
}

/// One runner pass with the reader's clock `skew_s` ahead: the post check it ran, or `""`.
pub(crate) fn ran_post(test_box: &TestBox, repo: &Path, skew_s: u64) -> String {
    let (code, ran) = result_json(
        test_box
            .bay(repo)
            .args(["runner", "run", "--once"])
            .env("BAY_TEST_PRESENCE_CLOCK_SKEW_S", skew_s.to_string()),
    );
    assert_eq!(code, 0, "{ran}");
    ran["detail"]["ran"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|row| row.get("post"))
        .and_then(|post| post[0]["check"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub(crate) fn runs_of(runs: &Path) -> usize {
    std::fs::read_to_string(runs)
        .unwrap_or_default()
        .lines()
        .count()
}

#[test]
fn a_post_check_runs_on_its_owner_alone_while_the_owner_is_live() {
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners(&test_box, 600);

    land(&test_box, &owner, "src", "src/s0.rs");
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    land(&test_box, &owner, "src", "src/s1.rs");
    assert_eq!(
        ran_post(&test_box, &other, 0),
        "",
        "a runner ran a post check its live owner answers"
    );
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    assert_eq!(runs_of(&runs), 2, "two tips, one run each");

    // The owner stops: 300 s on, its presence reads stale, and the other runner runs the check.
    land(&test_box, &owner, "src", "src/s2.rs");
    assert_eq!(
        ran_post(&test_box, &other, 300),
        "suite",
        "a post check waited on an owner whose presence reads stale"
    );
    assert_eq!(runs_of(&runs), 3);
}

#[test]
fn a_post_check_its_owner_has_not_answered_within_its_timeout_runs_on_another() {
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners(&test_box, 5);

    land(&test_box, &owner, "src", "src/s0.rs");
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    land(&test_box, &owner, "src", "src/s1.rs");
    // 5 s on, the owner still reads live but has given no answer within the check's 5 s.
    assert_eq!(
        ran_post(&test_box, &other, 5),
        "suite",
        "a post check waited past its timeout on an owner that gave no answer"
    );
    assert_eq!(runs_of(&runs), 2);
}

#[test]
fn a_post_check_stays_with_its_owner_for_the_owners_lease() {
    // GIVEN two runners with a 450 s lease, and the owner's answer on the first tip
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners_with(&test_box, 600, "lease_s = 450\n", "");
    land(&test_box, &owner, "src", "src/s0.rs");
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    land(&test_box, &owner, "src", "src/s1.rs");

    // WHEN the other runner reads the owner's presence 90 s old: past its live minute, inside
    // its lease
    // THEN it leaves the check to the owner
    assert_eq!(
        ran_post(&test_box, &other, 90),
        "",
        "a runner ran a post check its owner holds for its lease"
    );
    // AND past the lease it runs the check
    assert_eq!(
        ran_post(&test_box, &other, 500),
        "suite",
        "a post check waited on an owner past its lease"
    );
    assert_eq!(runs_of(&runs), 2);
}
