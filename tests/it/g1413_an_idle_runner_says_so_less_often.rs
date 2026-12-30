//! G1413 (a measurement of one server, 2026-12-30: 50 Git processes started a second, about 5 of
//! them for the pushes of idle runners' presences). A runner with nothing to do writes its presence
//! each heartbeat and a half, not each heartbeat; it reads live as long after its last one as before.
//!
//! Guards to mutate, in `src/presence.rs`: `calm_after` always a heartbeat (this test and the unit
//! test); in `due_with`, `self.calm`, `reached` or `calm(…)` left out (the unit test); in
//! `calm_after`, the window left out (the unit test).

#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use support::{TestBox, check_files, passing_result};

struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn an_idle_runner_says_so_each_heartbeat_and_a_half() {
    // GIVEN a runner with nothing to do that looks once a second, with a heartbeat of 4 s
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let mut files = check_files("", &passing_result(1), 1, 60);
    let config = "[runner]\nlease_s = 60\nheartbeat_s = 4\n";
    files.push((".bay/config.toml".to_owned(), config.to_owned()));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let remote = test_box.path().join("repo-remote.git");
    let executor = test_box.clone_of(&remote, "executor");
    let _runner = Reaped(
        test_box
            .bay_process(&executor)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    // WHEN it wrote its presence five times
    let list = [
        "for-each-ref",
        "--format=%(committerdate:unix)",
        "refs/bay/executor/",
    ];
    let mut written = BTreeSet::new();
    let start = Instant::now();
    while written.len() < 5 {
        assert!(start.elapsed() < Duration::from_secs(120), "{written:?}");
        if let Ok(at) = test_box.git_bare(&remote, &list).trim().parse::<u64>() {
            written.insert(at);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // THEN six seconds or more lie between each two, less the second a commit's time rounds away
    let written: Vec<u64> = written.into_iter().collect();
    let gaps: Vec<u64> = written.windows(2).map(|two| two[1] - two[0]).collect();
    assert!(gaps.iter().all(|gap| *gap >= 5), "{gaps:?}");
    assert!(gaps.iter().sum::<u64>() >= 23, "{gaps:?}");
}
