//! G561 (BACKLOG #129; a fleet finding, 2026-10-29: a runner wrote nothing for the 27
//! minutes one post check ran, so its silence read the same as a stall). A check that runs
//! longer than the still interval says so in the runner's journal, once each interval, naming
//! the check and the commit; a check that ends sooner writes nothing.
//!
//! Guard to mutate, in `src/check.rs`: `run_once` calls `within_budget` without `saying_still`
//! (the long check writes no still line).
//!
//! G1043 (BACKLOG 431 part c; a fleet reading, 2026-12-02: a runner's log said `still running (Ns)`
//! for 70 minutes with no time on any line, so a reader could not tell a live search from a
//! stall). A runner whose stderr is a file, as the log its service appends to is, starts each
//! line it writes there with its UTC time; through a pipe its lines are unchanged, as the two
//! tests above read them.
//!
//! Guards to mutate: drop the call of `for_a_log` in `executor_run` (`src/main.rs`), and the
//! log test fails; make `stderr_is_a_file` (`src/logline.rs`) answer `true`, and the two pipe
//! tests fail.

// The check is a shell script, so this runs on Unix only.
#![cfg(unix)]

use crate::support;

use support::{TestBox, check_files, is_utc, passing_result, result_json};

/// The runner's journal for one `--once` pass over one change whose check runs `before` first.
fn journal(before: &str) -> String {
    pass(before, false)
}

/// The journal of [`journal`], through a pipe, or, when `to_a_file`, from the file the runner's
/// stderr is.
fn pass(before: &str, to_a_file: bool) -> String {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files(before, &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\nheartbeat_s = 1\nlease_s = 30\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");
    let runner = test_box.clone_of(&remote, "runner");
    let log = test_box.path().join("runner.log");
    let mut process = test_box.bay_process(&runner);
    process
        .args(["runner", "run", "--once"])
        .env("BAY_TEST_STILL_EVERY_S", "1");
    if to_a_file {
        process.stderr(std::fs::File::create(&log).unwrap());
    }
    let output = process.output().unwrap();
    let journal = if to_a_file {
        std::fs::read_to_string(&log).unwrap()
    } else {
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    assert!(output.status.success(), "{journal}");
    journal
}

#[test]
fn a_check_longer_than_the_interval_names_itself_each_interval() {
    let journal = journal("sleep 3");
    let still: Vec<&str> = journal
        .lines()
        .filter(|line| {
            line.starts_with("bay: check tests on ") && line.contains(" still running (")
        })
        .collect();
    assert!(
        still.len() >= 2,
        "a check of 3 s under a 1 s interval said it still ran {} times: {journal}",
        still.len()
    );
}

#[test]
fn a_check_shorter_than_the_interval_writes_no_still_line() {
    let journal = journal("true");
    assert!(
        !journal.contains("still running"),
        "a check that ended within the interval said it still ran: {journal}"
    );
}

#[test]
fn a_runner_whose_log_is_a_file_starts_each_line_with_its_utc_time() {
    // GIVEN a runner whose stderr is a file, as the log its service appends to is
    // WHEN it runs one pass over a check longer than the still interval
    let log = pass("sleep 3", true);
    // THEN none of its own lines starts bare, each starts with a UTC time,
    // and its still lines are among them
    assert!(
        !log.lines().any(|line| line.starts_with("bay")),
        "a runner line in a log with no time: {log}"
    );
    let stamped: Vec<&str> = log
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(time, rest)| is_utc(time) && rest.starts_with("bay"))
        .map(|(_, rest)| rest)
        .collect();
    assert!(
        stamped
            .iter()
            .any(|line| line.starts_with("bay: check tests on ")
                && line.contains(" still running (")),
        "no still line after a UTC time in the log: {log}"
    );
}
