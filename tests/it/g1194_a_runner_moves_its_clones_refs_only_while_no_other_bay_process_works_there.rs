//! G1194 (GATE132, 2026-12-16: g1176 lost the ref of the change `bay start` had just made, as
//! its owner's runner moved the same clone's refs to reftable; the push said "src refspec ... does
//! not match any"). `git refs migrate` blocks no write while it copies a store, so every bay
//! process holds its store's ref-move lock shared, and a runner moves its clone's refs only while
//! it holds that lock alone. These cases hold the lock from the test, as another bay process or a
//! moving runner would.
//!
//! Guards to mutate: in `src/executor/reftable.rs`, the `alone` answer taken as `Some` whatever
//! it is (the runner moves the store under another process); in `src/repo.rs`, the
//! `ref_move::share` call in `open_reading` dropped (`bay start` runs on through a move).

// Each case runs a bay process beside a lock the test holds, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{TestBox, check_files, passing_result};

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Whether `done` holds within `limit`.
fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// The ref-move lock file of the store whose work tree is `dir`.
fn lock_file(dir: &Path) -> std::fs::File {
    let path = dir.join(".git").join("bay").join("ref-move.lock");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap()
}

/// The ref format of the store at `dir`.
fn ref_format(test_box: &TestBox, dir: &Path) -> String {
    test_box
        .git_ok(dir, &["rev-parse", "--show-ref-format"])
        .trim()
        .to_owned()
}

#[test]
fn a_runner_leaves_its_clone_on_files_while_another_bay_process_works_there() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    // GIVEN a runner's clone on files, and another bay process that holds the clone
    let executor = test_box.path().join("executor");
    test_box.git_ok(
        test_box.path(),
        &[
            "clone",
            "-q",
            "--no-local",
            "--ref-format=files",
            remote.to_str().unwrap(),
            executor.to_str().unwrap(),
        ],
    );
    assert_eq!(ref_format(&test_box, &executor), "files");
    let other = lock_file(&executor);
    other.lock_shared().unwrap();

    // WHEN a looping runner starts there
    let log = test_box.path().join("runner.log");
    let mut child = Reaped(
        test_box
            .bay_process(&executor)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let said = || std::fs::read_to_string(&log).unwrap_or_default();

    // THEN it says why the clone stays on files, and the clone does
    let stays = "this clone's refs stay on files: another bay process works in this clone";
    assert!(
        within(Duration::from_secs(60), || said().contains(stays)),
        "the runner never says another process holds the clone: {}",
        said()
    );
    assert_eq!(ref_format(&test_box, &executor), "files", "{}", said());
    // AND it goes on and stops as asked
    test_box.bay_ok(&executor, &["runner", "drain"]);
    let mut line = String::new();
    let _ = std::io::BufReader::new(child.0.stdout.take().unwrap()).read_line(&mut line);
    let result: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(result["decision"], "ok", "{result}");
    assert_eq!(child.0.wait().unwrap().code(), Some(0), "{}", said());
    assert_eq!(ref_format(&test_box, &executor), "files", "{}", said());
    drop(other);
}

#[test]
fn a_bay_command_waits_while_a_runner_moves_its_stores_refs() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    // GIVEN a store whose refs a runner moves now
    let moving = lock_file(&repo);
    moving.lock().unwrap();

    // WHEN a change starts there
    let mut start = Reaped(
        test_box
            .bay_process(&repo)
            .args(["--json", "start", "CARD-1", "--paths", "src/"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    // THEN it waits while the move runs
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        start.0.try_wait().unwrap().is_none(),
        "bay start ran on while the store's refs moved"
    );
    // AND it starts the change once the move ends
    drop(moving);
    let mut ended = None;
    assert!(
        within(Duration::from_secs(120), || {
            ended = start.0.try_wait().unwrap();
            ended.is_some()
        }),
        "bay start never ends after the move"
    );
    let mut out = String::new();
    std::io::Read::read_to_string(&mut start.0.stdout.take().unwrap(), &mut out).unwrap();
    assert_eq!(ended.unwrap().code(), Some(0), "{out}");
    let started: Value = serde_json::from_str(out.lines().last().unwrap_or_default()).unwrap();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    assert!(view.join("src/a.rs").exists(), "{started}");
}
