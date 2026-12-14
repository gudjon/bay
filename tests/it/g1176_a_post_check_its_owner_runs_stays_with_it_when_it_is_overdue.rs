//! G1176 (a fleet finding, 2026-12-14: 64 landings after a periodic post check's last answer, a
//! second runner of its environment ran it on a new tip while its owner had run it 2,228 s on an
//! older one; the second run found the first run's tree held and answered nothing). With no
//! answer on main's newest landings, G1019 handed a check whose waking landing was as old as its
//! timeout to any runner, even while its owner ran it. An owner whose presence says it runs the
//! check now keeps it until that run ends.
//!
//! Guard to mutate: in `bisect::left_to` (`src/bisect.rs`), drop the `runs_within` return, and
//! the other runner runs `suite` beside the owner that runs it.

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::g822_a_post_check_runs_on_one_live_runner::land;
use crate::support;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{EXECUTOR, TestBox, check_files, passing_result, result_json};

/// The check's timeout. The runner cuts a run at it, so the owner's run is younger than it.
const TIMEOUT_S: u64 = 40;

/// How far the other runner's clock runs ahead. A test box's runner beats every second, so its
/// presence reads live for 33 s (three cadences and half a minute): a reader 20 s ahead still
/// reads the owner live, and reads a landing 20 s old as old as the check's timeout.
const SKEW_S: u64 = 20;

/// A runner's weight for the post check `suite` in the environment `local` (G822).
fn weight(runner: &str) -> u64 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("suite\0local\0{runner}"));
    u64::from_be_bytes(digest[..8].try_into().unwrap())
}

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Lets the held run go when it is dropped, so a failed assertion never leaves it waiting.
struct Release(PathBuf);

impl Drop for Release {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.0, "");
    }
}

/// Whether `done` holds within `limit`.
fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    true
}

/// How many runs of `suite` the file `runs` names.
fn runs_of(runs: &Path) -> usize {
    std::fs::read_to_string(runs)
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == "suite")
        .count()
}

/// Whether the presence the remote holds for runner `name` says it runs `suite`.
fn says_it_runs(test_box: &TestBox, remote: &Path, name: &str) -> bool {
    let reference = format!("refs/bay/executor/{name}");
    let commit = test_box.git_bare(
        remote,
        &["for-each-ref", "--format=%(objectname)", &reference],
    );
    if commit.is_empty() {
        return false;
    }
    let text = test_box.git_bare(
        remote,
        &["cat-file", "blob", &format!("{commit}:presence.json")],
    );
    let presence: Value = serde_json::from_str(&text).unwrap();
    presence["posting"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|piece| {
            piece["checks"]
                .as_array()
                .is_some_and(|checks| checks.iter().any(|id| id == "suite"))
        })
}

/// One pass of runner `repo` with the reader's clock `skew_s` ahead: the post check it ran, or
/// `""`, and, for a failure to show, the pass's result and each presence that store held after it.
fn ran_post_said(test_box: &TestBox, repo: &Path, skew_s: u64) -> (String, String) {
    let (code, ran) = result_json(
        test_box
            .bay(repo)
            .args(["runner", "run", "--once"])
            .env("BAY_TEST_PRESENCE_CLOCK_SKEW_S", skew_s.to_string()),
    );
    assert_eq!(code, 0, "{ran}");
    let check = ran["detail"]["ran"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|row| row.get("post"))
        .and_then(|post| post[0]["check"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let mut said = format!("the pass: {ran}\n");
    let listed = test_box.git_ok(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/bay/executor/",
        ],
    );
    for (name, commit) in listed.lines().filter_map(|line| line.split_once(' ')) {
        let text = test_box.git_ok(
            repo,
            &["cat-file", "blob", &format!("{commit}:presence.json")],
        );
        let _ = writeln!(said, "{name}: {text}");
    }
    (check, said)
}

#[test]
fn a_post_check_its_owner_runs_stays_with_it_when_it_is_overdue() {
    // GIVEN two runners of one environment and a post check there that wakes on `src/` alone,
    // which no landing answered
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let runs = test_box.path().join("runs");
    let hold = test_box.path().join("hold");
    let go = test_box.path().join("go");
    let log = test_box.relay(&format!(
        "echo suite >> '{runs}'; if [ -e '{hold}' ]; then i=0; until [ -e '{go}' ] || \
         [ ! -e '{runs}' ] || [ $i -ge 6000 ]; do sleep 0.05; i=$((i+1)); done; fi",
        runs = runs.display(),
        hold = hold.display(),
        go = go.display()
    ));
    // A relay call ends in its here-document, so the `fi` starts a line of its own.
    let mut files = check_files(
        &format!("if [ \"$1\" = suite ]; then\n{log}fi"),
        &passing_result(1),
        1,
        60,
    );
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            let _ = write!(
                text,
                "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = {TIMEOUT_S}\nwhen_paths = [\"src/**\"]\n"
            );
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\npost = true\nbisect_post = false\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    test_box.git_ok(&repo, &["config", "bay.runnerName", EXECUTOR]);
    let peer = test_box.clone_of(&remote, "other");
    test_box.git_ok(&peer, &["config", "bay.runnerName", "other"]);
    test_box.git_ok(&peer, &["config", "bay.producerName", "other-checks"]);
    let (owner, owner_name, other) = if weight(EXECUTOR) > weight("other") {
        (repo, EXECUTOR, peer)
    } else {
        (peer, "other", repo)
    };

    // WHEN the owner's loop runs the check on a landing that wakes it, holds there, and its
    // presence says so
    std::fs::write(&hold, "").unwrap();
    let said_path = test_box.path().join("runner.log");
    let _child = Reaped(
        test_box
            .bay_process(&owner)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&said_path).unwrap())
            .spawn()
            .unwrap(),
    );
    let release = Release(go);
    let said = || std::fs::read_to_string(&said_path).unwrap_or_default();
    land(&test_box, &owner, "src", "src/s0.rs");
    let landed = Instant::now();
    assert!(
        within(Duration::from_secs(90), || runs_of(&runs) >= 1),
        "the owner never ran suite: {}",
        said()
    );
    assert!(
        within(Duration::from_secs(30), || says_it_runs(
            &test_box, &remote, owner_name
        )),
        "the owner's presence never named suite: {}",
        said()
    );

    // AND the runner that does not own it comes once that landing is as old as the check's
    // timeout by its clock, while the owner still reads live and its run is younger than that
    // timeout
    let wait = Duration::from_secs(TIMEOUT_S - SKEW_S + 1);
    if let Some(left) = wait.checked_sub(landed.elapsed()) {
        std::thread::sleep(left);
    }
    // THEN it leaves the check to the owner that runs it
    let (ran, pass) = ran_post_said(&test_box, &other, SKEW_S);
    assert_eq!(
        ran,
        "",
        "a runner ran an overdue post check beside the owner that runs it: {}\n{pass}",
        said()
    );
    assert_eq!(runs_of(&runs), 1, "one tip, one run: {}", said());
    drop(release);
}
