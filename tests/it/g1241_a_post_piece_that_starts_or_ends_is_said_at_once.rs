//! G1241 (a fleet measurement, 2026-12-18: in 7 days, 374 post checks ran on one tip on two
//! runners, 228 of them at once, 156 of those starting within 15 s of each other): a runner's
//! presence said a post piece that started or ended only at its next beat, up to a heartbeat and
//! a pass later, so a peer that planned meanwhile took the same check. A runner now says a piece
//! that starts where a peer plans post work too in the pass that starts it, and one it said that
//! ends in the wait between passes; a `--once` run says it before it returns.
//!
//! Guards to mutate: in `Beat::due` (`src/presence.rs`), drop the test of a started piece, and
//! the presence names the piece only a heartbeat later; in `wait_for_line` (`src/executor.rs`),
//! drop the `owes_an_end` return, and the presence says the end only at the next pass; in
//! `post_started`, give `Beat::watched` no environment, and the presence names the piece only a
//! heartbeat later; in `post_pass`, drop the write after the wait, and a `--once` run whose check
//! ends while the push that names it is held returns with its presence naming the piece (the third
//! case: the beat thread ends with that push and says no end). G860's round trips guard the other
//! way: a piece no peer plans beside makes no write.

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::g807_a_runner_under_a_live_runners_producer_is_refused_before_it_claims::presence_of;
use crate::g822_a_post_check_runs_on_one_live_runner::{land, runs_of, weight};
use crate::support;

use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{EXECUTOR, TestBox, check_files, passing_result};

/// A runner that beats every four minutes, with two minutes between its passes: either says a
/// piece minutes late.
const CONFIG: &str =
    "[runner]\npost = true\nbisect_post = false\nlease_s = 450\nheartbeat_s = 240\n";

/// The runner's wait between passes, in seconds.
const INTERVAL_S: &str = "120";

/// A live peer that serves every environment and weighs less with `suite` than the runner
/// (`weight`): it plans post work beside the runner and leaves `suite` to it.
const PEER: &str = "peer";

/// How soon the remote holds what the runner says: well inside its wait between passes.
const SAID_WITHIN: Duration = Duration::from_secs(25);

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

/// The post pieces that the presence the remote holds for runner `name` says, or `None` before
/// the remote holds one.
fn posting(test_box: &TestBox, remote: &Path, name: &str) -> Option<Vec<Value>> {
    let reference = format!("refs/bay/executor/{name}");
    let commit = test_box.git_bare(
        remote,
        &["for-each-ref", "--format=%(objectname)", &reference],
    );
    if commit.is_empty() {
        return None;
    }
    let text = test_box.git_bare(
        remote,
        &["cat-file", "blob", &format!("{commit}:presence.json")],
    );
    let presence: Value = serde_json::from_str(&text).ok()?;
    Some(presence["posting"].as_array().cloned().unwrap_or_default())
}

/// Whether `pieces` names the post check `suite`.
fn names_suite(pieces: &[Value]) -> bool {
    pieces.iter().any(|piece| {
        piece["checks"]
            .as_array()
            .is_some_and(|checks| checks.iter().any(|id| id == "suite"))
    })
}

/// A runner clone that beats every four minutes, a post check `suite` that wakes on `src/` and
/// holds each run until the `go` file exists, and a live peer that plans post work in the
/// check's environment too. Returns the clone, its remote, the file each run of `suite` writes a
/// line to, and the `go` file.
fn seeded(test_box: &TestBox) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let runs = test_box.path().join("runs");
    let go = test_box.path().join("go");
    let log = test_box.relay(&format!(
        "echo suite >> '{runs}'; i=0; until [ -e '{go}' ] || [ ! -e '{runs}' ] || \
         [ $i -ge 6000 ]; do sleep 0.05; i=$((i+1)); done",
        runs = runs.display(),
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
                "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 300\nwhen_paths = [\"src/**\"]\n"
            );
        }
    }
    files.push((".bay/config.toml".to_owned(), CONFIG.to_owned()));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    test_box.git_ok(&repo, &["config", "bay.runnerName", EXECUTOR]);
    assert!(weight(PEER) < weight(EXECUTOR), "the peer would own suite");
    presence_of(test_box, &remote, &repo, PEER, "peer-checks");
    (repo, remote, runs, go)
}

#[test]
fn a_post_piece_that_starts_or_ends_is_said_at_once() {
    // GIVEN a runner that waits two minutes between passes, a post check that holds its run, and
    // a live peer in its environment
    let test_box = TestBox::new();
    let (repo, remote, runs, go) = seeded(&test_box);

    // WHEN the runner's loop runs the check on a landing that wakes it
    let said_path = test_box.path().join("runner.log");
    let _child = Reaped(
        test_box
            .bay_process(&repo)
            .args(["--json", "runner", "run", "--interval-s", INTERVAL_S])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&said_path).unwrap())
            .spawn()
            .unwrap(),
    );
    let release = Release(go);
    let said = || std::fs::read_to_string(&said_path).unwrap_or_default();
    land(&test_box, &repo, "src", "src/s0.rs");
    assert!(
        within(Duration::from_secs(240), || runs_of(&runs) >= 1),
        "the runner never ran suite: {}",
        said()
    );

    // THEN its presence on the remote names the piece within moments, not at its next beat
    let began = Instant::now();
    assert!(
        within(SAID_WITHIN, || posting(&test_box, &remote, EXECUTOR)
            .is_some_and(|pieces| names_suite(&pieces))),
        "{} s after suite began, the presence did not name it: {:?}\n{}",
        began.elapsed().as_secs(),
        posting(&test_box, &remote, EXECUTOR),
        said()
    );

    // AND once the run ends, its presence names no piece within moments, not at its next pass
    drop(release);
    let ended = Instant::now();
    assert!(
        within(SAID_WITHIN, || posting(&test_box, &remote, EXECUTOR)
            .is_some_and(|pieces| pieces.is_empty())),
        "{} s after suite ended, the presence still named a piece: {:?}\n{}",
        ended.elapsed().as_secs(),
        posting(&test_box, &remote, EXECUTOR),
        said()
    );
    assert_eq!(runs_of(&runs), 1, "one tip, one run: {}", said());
}

#[test]
fn a_once_run_says_its_piece_while_it_runs_and_no_piece_when_it_returns() {
    // GIVEN a post check that holds its run, a live peer in its environment, and a landing that
    // wakes the check
    let test_box = TestBox::new();
    let (repo, remote, runs, go) = seeded(&test_box);
    land(&test_box, &repo, "src", "src/s0.rs");

    // WHEN one pass runs the check and waits for it (`--once`)
    let said_path = test_box.path().join("once.log");
    let mut child = Reaped(
        test_box
            .bay_process(&repo)
            .args(["--json", "runner", "run", "--once"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&said_path).unwrap())
            .spawn()
            .unwrap(),
    );
    let release = Release(go);
    let said = || std::fs::read_to_string(&said_path).unwrap_or_default();
    assert!(
        within(Duration::from_secs(240), || runs_of(&runs) >= 1),
        "the pass never ran suite: {}",
        said()
    );

    // THEN its presence on the remote names the piece while it runs
    assert!(
        within(SAID_WITHIN, || posting(&test_box, &remote, EXECUTOR)
            .is_some_and(|pieces| names_suite(&pieces))),
        "the presence did not name suite while it ran: {:?}\n{}",
        posting(&test_box, &remote, EXECUTOR),
        said()
    );

    // AND once the run is let go, the pass returns with its presence naming no piece, so no peer
    // leaves a check to a runner that is gone
    drop(release);
    let status = child.0.wait().unwrap();
    assert!(status.success(), "the pass failed: {}", said());
    assert_eq!(
        posting(&test_box, &remote, EXECUTOR),
        Some(Vec::new()),
        "the pass returned while its presence named a piece: {}",
        said()
    );
    assert_eq!(runs_of(&runs), 1, "one tip, one run: {}", said());
}

/// Gives `remote` a `pre-receive` hook that holds the first push of the runner's presence that
/// names `suite`: it writes `held`, waits for `go`, then five seconds more, so the run ends
/// while that push is held.
fn hold_the_start(remote: &Path, held: &Path, go: &Path) {
    let script = format!(
        "#!/bin/sh\nwhile read old new name; do\n  [ \"$name\" = refs/bay/executor/{EXECUTOR} ] || continue\n  \
         [ -e '{held}' ] && continue\n  git cat-file blob \"$new:presence.json\" 2>/dev/null | \
         grep -q '\"suite\"' || continue\n  : > '{held}'\n  i=0; until [ -e '{go}' ] || [ $i -ge 4800 ]; \
         do sleep 0.05; i=$((i+1)); done\n  sleep 5\ndone\n",
        held = held.display(),
        go = go.display()
    );
    let hook = remote.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_once_run_whose_check_ends_while_its_start_is_pushed_says_its_end_before_it_returns() {
    // GIVEN a post check that holds its run, a live peer in its environment, a landing that wakes
    // the check, and a remote that holds the push of the runner's first presence naming the check
    let test_box = TestBox::new();
    let (repo, remote, runs, go) = seeded(&test_box);
    let held = test_box.path().join("held");
    hold_the_start(&remote, &held, &go);
    land(&test_box, &repo, "src", "src/s0.rs");

    // WHEN one pass runs the check (`--once`), and the run is let go while that push is held
    let said_path = test_box.path().join("once.log");
    let mut child = Reaped(
        test_box
            .bay_process(&repo)
            .args(["--json", "runner", "run", "--once"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&said_path).unwrap())
            .spawn()
            .unwrap(),
    );
    let release = Release(go);
    let said = || std::fs::read_to_string(&said_path).unwrap_or_default();
    assert!(
        within(Duration::from_secs(240), || held.exists()),
        "the pass never pushed a presence naming suite: {}",
        said()
    );
    drop(release);

    // THEN the pass returns with its presence naming no piece: the beat thread ended with the held
    // push, so the pass says the end itself after its wait
    let status = child.0.wait().unwrap();
    assert!(status.success(), "the pass failed: {}", said());
    assert_eq!(
        posting(&test_box, &remote, EXECUTOR),
        Some(Vec::new()),
        "the pass returned while its presence named a piece: {}",
        said()
    );
    assert_eq!(runs_of(&runs), 1, "one tip, one run: {}", said());
}
