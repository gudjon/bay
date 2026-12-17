//! G1224 (BACKLOG 2026-12-17: a fleet ran with `[runner] footprint_lanes` off for throughput,
//! and its ten `footprint = true` checks never carried; each move of main stopped them, one of
//! them at about 1200 s). A check whose policy entry declares `footprint = true` says its
//! verdict depends only on its read set. When main moves while it runs and the move changes none
//! of that read set, the check goes on, and its record carries onto the candidate built on the new
//! main: the head lands on one run. `footprint_lanes` only schedules work and is not needed.
//!
//! Guards to mutate, in `src/publish.rs`: `carried_across` reading a declared footprint only
//! with lanes on (the check stops and runs again: two runs), `finished_checks` carrying a
//! declared footprint only with lanes on (the check goes on, then runs again: two runs), and
//! `after_trunk_moved` leaving out a move every check carried across (the head waits for a
//! later pass, and this visit does not land it).

#![cfg(unix)]

use crate::support;

use std::time::{Duration, Instant};

use support::PRODUCER;
use support::queued::{Check, OTHER_PRODUCER, finished, host, ran_for};
use support::{check_files, passing_result};

#[test]
fn a_declared_check_main_moved_apart_from_goes_on_and_its_record_carries() {
    // One pre-merge check on src/ that declares its footprint; a document needs none.
    let policy = check_files("x", &passing_result(1), 1, 120)
        .into_iter()
        .find(|(path, _)| path == ".bay/policy.toml")
        .map(|(_, text)| {
            text.replacen(
                "timeout_s",
                "when_paths = [\"src/**\"]\nfootprint = true\ntimeout_s",
                1,
            )
        })
        .unwrap();
    let held = host(&Check {
        config: "[runner]\nlease_s = 30\nheartbeat_s = 1\nahead = 4\n",
        policy: Some(&policy),
        seed: &[("src/a.rs", "fn a() {}\n"), ("docs/a.md", "a\n")],
        hold_first: true,
        fails: "false",
    });
    let slow = held.queue("slow", "src");
    let doc = held.queue_with("doc", &["docs"], &[("docs/doc.md", "doc\n")]);
    let a = held.executor("exec-a", PRODUCER);
    let b = held.executor("exec-b", OTHER_PRODUCER);
    held.test_box
        .git_ok(&b, &["config", "bay.testPasserHoldS", "3600"]);

    // GIVEN the head's check runs and holds, and a document lands past it: main moves, and the
    // move changes nothing under src/
    let mut runner_a = held.spawn(&a);
    held.wait_held();
    let pass = held.pass(&b);
    assert!(
        held.test_box.trunk_change_ids(&held.remote).contains(&doc),
        "the document did not pass the head: {pass}"
    );

    // WHEN the head's runner has seen the move (it looks once a heartbeat)
    let began = Instant::now();
    let mut ended = false;
    while began.elapsed() < Duration::from_secs(6) {
        if runner_a.try_wait().unwrap().is_some() {
            ended = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    held.go();
    let ran = finished(runner_a);

    // THEN the check went on, and the head landed on the new main with no second run
    assert!(
        !ended,
        "main's move stopped a check it changed nothing of: {ran}"
    );
    assert_eq!(
        ran_for(&ran, &slow)["decision"],
        "merged",
        "the head did not land: {ran}"
    );
    let requests = held.requests();
    assert_eq!(
        requests.len(),
        1,
        "the check ran again on the new main: {requests:?}"
    );
}
