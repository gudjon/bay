//! G1148 (BACKLOG 425; card AC 2, "every bay store runs reftable"; a fleet census, 2026-12-12:
//! fourteen runner clones held their refs as files). Git moves a store's refs with `git refs
//! migrate` but blocks no write while it runs, so a looping runner moves its own clone's refs to
//! reftable as it starts, while no other bay process works in the clone (G1194), and lands on it.
//! A clone that holds a view stays on files, since Git migrates no store with a work tree of its
//! own, and the runner says so.
//!
//! Guards to mutate: in `src/executor.rs`, the `reftable::migrate` call dropped (the clone stays
//! on files); in `src/executor/reftable.rs`, `views` as zero (Git refuses the move, and the line
//! names Git's error, not the view).

// Each case runs a looping runner and a shell check, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Whether `done` holds within `limit`.
fn within(limit: Duration, done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// The first line `out` writes, within two minutes.
fn first_line(out: impl std::io::Read + Send + 'static) -> String {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::BufReader::new(out).read_line(&mut line);
        let _ = send.send(line);
    });
    receive
        .recv_timeout(Duration::from_secs(120))
        .expect("the runner never stopped")
}

/// A clone of `bare` at `<root>/executor` whose refs are files, whatever the test's formats.
fn files_clone(test_box: &TestBox, bare: &Path) -> PathBuf {
    let dir = test_box.path().join("executor");
    test_box.git_ok(
        test_box.path(),
        &[
            "clone",
            "-q",
            "--no-local",
            "--ref-format=files",
            bare.to_str().unwrap(),
            dir.to_str().unwrap(),
        ],
    );
    assert_eq!(ref_format(test_box, &dir), "files");
    dir
}

/// The ref format of the store at `dir`.
fn ref_format(test_box: &TestBox, dir: &Path) -> String {
    test_box
        .git_ok(dir, &["rev-parse", "--show-ref-format"])
        .trim()
        .to_owned()
}

/// A looping runner in `executor` whose stderr goes to `log`.
fn runner(test_box: &TestBox, executor: &Path, log: &Path) -> Reaped {
    Reaped(
        test_box
            .bay_process(executor)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(log).unwrap())
            .spawn()
            .unwrap(),
    )
}

/// Asks the runner in `executor` to stop, and reads its result and exit.
fn drained(test_box: &TestBox, executor: &Path, child: &mut Reaped) -> (Value, Option<i32>) {
    test_box.bay_ok(executor, &["runner", "drain"]);
    let line = first_line(child.0.stdout.take().unwrap());
    let result: Value = serde_json::from_str(&line).unwrap();
    let code = child.0.wait().unwrap().code();
    (result, code)
}

#[test]
fn a_looping_runner_moves_its_clones_refs_to_reftable_as_it_starts_and_lands_on_it() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    // GIVEN a runner's clone on files, whose only work tree is its own, and a queued change
    let executor = files_clone(&test_box, &remote);
    let started = test_box.bay_ok(&repo, &["start", "CARD-1", "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/b.rs"), "fn b() {}\n").unwrap();
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");

    // WHEN a looping runner starts there
    let log = test_box.path().join("runner.log");
    let mut child = runner(&test_box, &executor, &log);
    let said = || std::fs::read_to_string(&log).unwrap_or_default();

    // THEN it lands the change, and its clone's refs are a reftable
    assert!(
        within(Duration::from_secs(90), || test_box
            .trunk_change_ids(&remote)
            .contains(&id)),
        "the change never lands: {}",
        said()
    );
    // AND the moved clone takes the trunk its landing made
    let trunk = test_box.git_ok(&remote, &["rev-parse", "refs/heads/main"]);
    assert!(
        within(Duration::from_secs(60), || test_box
            .git_ok(&executor, &["rev-parse", "refs/remotes/origin/main"])
            == trunk),
        "the clone's trunk never moves to the landing: {}",
        said()
    );
    let (result, code) = drained(&test_box, &executor, &mut child);
    assert_eq!(result["decision"], "ok", "{result}");
    assert_eq!(code, Some(0), "{}", said());
    assert_eq!(ref_format(&test_box, &executor), "reftable", "{}", said());
    assert!(
        said().contains("moved this clone's refs from files to reftable"),
        "the runner never says it moved them: {}",
        said()
    );
}

#[test]
fn a_clone_that_holds_a_view_stays_on_files_and_the_runner_says_why() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    // GIVEN a runner's clone on files that holds a work tree besides its own
    let executor = files_clone(&test_box, &remote);
    let other = test_box.path().join("other-tree");
    test_box.git_ok(
        &executor,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            other.to_str().unwrap(),
            "HEAD",
        ],
    );

    // WHEN a looping runner starts there
    let log = test_box.path().join("runner.log");
    let mut child = runner(&test_box, &executor, &log);
    let said = || std::fs::read_to_string(&log).unwrap_or_default();
    let stays = "this clone's refs stay on files: it holds 1 view(s)";
    assert!(
        within(Duration::from_secs(60), || said().contains(stays)),
        "the runner never says why the clone stays on files: {}",
        said()
    );

    // THEN the clone stays on files, and the runner goes on and stops as asked
    let (result, code) = drained(&test_box, &executor, &mut child);
    assert_eq!(result["decision"], "ok", "{result}");
    assert_eq!(code, Some(0), "{}", said());
    assert_eq!(ref_format(&test_box, &executor), "files", "{}", said());
}
