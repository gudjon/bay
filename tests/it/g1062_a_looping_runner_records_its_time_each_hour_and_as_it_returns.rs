//! G1062 (BACKLOG 491; a reading of a day of timing lines, 2026-12-05: every runner's store held
//! no line, since a command writes its timing line when it ends and a looping runner does not
//! end, so where a runner's network time went could not be read). A looping runner writes one
//! line an hour to its store's `bay/spent`, command `runner`: its Git and network time since its
//! last line, by command and ref families, and `parts` naming its passes, the rows they ran and
//! what ended the line (`hour`). As it returns, it writes one more (`end`). The test's hour is
//! one second (`BAY_TEST_SPENT_EVERY_S`).
//!
//! Guards to mutate: in `src/executor.rs`, drop the call of `roll.pass` (no `hour` line); in
//! `src/executor/roll.rs`, drop the `Drop` impl (no `end` line), or the call of
//! `restart_process_counts` in `Roll::write` (each line counts the runner's whole life, so no line
//! counts fewer Git calls than the line before it).

#![cfg(unix)]

use crate::support;

use std::path::Path;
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
fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// The runner's lines in the store at `common` that `until` ended, oldest first.
fn runner_lines(common: &Path, until: &str) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(common.join("bay").join("spent")) else {
        return Vec::new();
    };
    let mut days: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    days.sort();
    days.iter()
        .flat_map(|day| {
            std::fs::read_to_string(day)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .collect::<Vec<Value>>()
        })
        .filter(|line| line["command"] == "runner" && line["parts"]["until"] == until)
        .collect()
}

/// Whether `line` names a fetch by the refs it read.
fn names_a_fetch(line: &Value) -> bool {
    line["network_by_refs"].as_array().is_some_and(|calls| {
        calls.iter().any(|call| {
            call[0]
                .as_str()
                .is_some_and(|named| named.starts_with("fetch "))
        })
    })
}

#[test]
fn a_looping_runner_records_its_time_each_hour_and_as_it_returns() {
    let test_box = TestBox::new();
    // GIVEN a repository with one check and one change in line
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let check = check_files("", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &check);
    let (one, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");

    // WHEN a runner loop, whose hour is one second, lands it and then waits on an empty line
    let executor = test_box.clone_of(&remote, "executor");
    let common = executor.join(".git");
    let log = test_box.path().join("runner.log");
    let mut child = Reaped(
        test_box
            .bay_process(&executor)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .env("BAY_TEST_SPENT_EVERY_S", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let said = || std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        within(Duration::from_secs(90), || test_box
            .trunk_change_ids(&remote)
            .contains(&one)),
        "the runner never lands the change: {}",
        said()
    );
    let at_landing = runner_lines(&common, "hour").len();
    assert!(
        within(Duration::from_secs(60), || runner_lines(&common, "hour")
            .len()
            >= at_landing + 3),
        "no hour lines after the landing: {:#?} {}",
        runner_lines(&common, "hour"),
        said()
    );

    // THEN each line names its passes, the rows they ran, and its Git and network time
    let hours = runner_lines(&common, "hour");
    for line in &hours {
        assert_eq!(line["decision"], "ok", "{line}");
        assert!(line["parts"]["passes"].as_u64() >= Some(1), "{line}");
        assert!(line["parts"]["ran"].is_u64(), "{line}");
        assert!(line["ms"].is_u64() && line["git_ms"].is_u64(), "{line}");
        assert!(line["network_ms"].is_u64(), "{line}");
        assert!(line["network_by_refs"].is_array(), "{line}");
    }
    // AND the landing's rows and the passes' fetches are on the lines
    assert!(
        hours
            .iter()
            .any(|line| line["parts"]["ran"].as_u64() > Some(0)),
        "{hours:#?}"
    );
    assert!(hours.iter().any(names_a_fetch), "{hours:#?}");
    // AND each line counts only its own time: a line after the landing's counts fewer Git calls
    let calls: Vec<u64> = hours
        .iter()
        .map(|line| line["git_calls"].as_u64().unwrap())
        .collect();
    assert!(
        calls.windows(2).any(|pair| pair[1] < pair[0]),
        "each line counts the runner's whole life: {calls:?}"
    );

    // WHEN the runner is drained
    let asked = test_box.bay_ok(&executor, &["runner", "drain"]);
    assert_eq!(asked["decision"], "ok", "{asked}");
    assert!(
        within(Duration::from_secs(60), || child
            .0
            .try_wait()
            .unwrap()
            .is_some()),
        "the runner never stops: {}",
        said()
    );

    // THEN it wrote one more line as it returned
    let ended = runner_lines(&common, "end");
    assert_eq!(ended.len(), 1, "{ended:#?}");
    assert!(ended[0]["git_calls"].is_u64(), "{ended:#?}");
}
