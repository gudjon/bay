//! G971 (BACKLOG 388, a measurement, 2026-11-28: a listing status built its listing twice at once,
//! in the read and in the sweep it started, about 40 of its 95 Git calls, and the read's save never
//! held, as it was stamped before the sweep recorded itself). A listing that took its sweep's
//! answer saves its own listing, stamped after the sweep, and the sweep builds none. A sweep whose
//! read left at its deadline builds and saves the listing, and keeps its ref reads as a read does.
//!
//! Guards to mutate: in `src/status.rs` `run`, the read telling its sweep it saves the listing
//! (`crate::sweeper::listing_saved_here`) with `false`, and the listing's scan of the trunk runs
//! twice; the read's stamp taken before its sweep, and the next listing is not the saved answer;
//! in `save_listing`, no ref reads kept, and the sweep reads the change's chain twice.

#![cfg(unix)]

use crate::support;

use std::path::Path;

use serde_json::Value;
use support::{TestBox, result_json, unchecked_files};

use crate::g617_a_listings_sweep_serves_the_reads_in_its_window::{OPEN, store};

/// `bay status` in `dir` as the actor `reader` with a sweep window of `window` seconds: the
/// result, once its sweep has ended, and the trace of its Git calls.
fn listing(test_box: &TestBox, dir: &Path, window: &str, name: &str) -> (Value, String) {
    let trace = test_box.path().join(format!("{name}-trace.jsonl"));
    let mut cmd = test_box.bay(dir);
    cmd.arg("status")
        .env("BAY_ACTOR", "reader")
        .env("BAY_TEST_SWEPT_S", window)
        .env("BAY_TEST_GIT_TRACE", &trace);
    let (code, result) = result_json(&mut cmd);
    assert_eq!(code, 0, "{result}");
    // The sweep runs on after its answer (G714): its calls are this status's.
    support::sweeps_ended(dir);
    (result, std::fs::read_to_string(&trace).unwrap_or_default())
}

#[test]
fn a_listing_status_builds_its_listing_once() {
    // GIVEN a checkout of a store with a live change
    let (test_box, _, _, reader, _) = store();
    // WHEN a listing sweeps
    let (first, trace) = listing(&test_box, &reader, "0", "first");
    // THEN the scan of the trunk that only a listing makes (`unattributed::scan`: the commit
    // that added the config) ran once, in the read or in its sweep
    let scans = trace
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|call| {
            let args = call["args"].as_array().cloned().unwrap_or_default();
            ["--diff-filter=A", "-n"]
                .iter()
                .all(|arg| args.iter().any(|seen| seen == arg))
        })
        .count();
    assert_eq!(scans, 1, "{trace}");
    // AND the next listing in the sweep's window is the answer the read saved, with no Git
    let (again, trace) = listing(&test_box, &reader, OPEN, "again");
    assert!(again["detail"]["saved_s"].is_u64(), "{again}");
    assert_eq!(trace.lines().count(), 0, "{trace}");
    assert_eq!(again["detail"]["changes"], first["detail"]["changes"]);
}

#[test]
fn a_sweep_whose_read_left_lists_with_its_ref_reads_kept() {
    // GIVEN a store with one live change, and a sweep slower than a read's deadline
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let (id, _) = test_box.start_and_edit(&repo);
    let trace = test_box.path().join("trace.jsonl");
    // WHEN a status reads it and leaves at its deadline
    let (code, status) = result_json(
        test_box
            .bay(&repo)
            .arg("status")
            .env("BAY_TEST_STATUS_DEADLINE_S", "1")
            .env("BAY_TEST_SWEEP_DELAY_MS", "2000")
            .env("BAY_TEST_GIT_TRACE", &trace),
    );
    assert_eq!(code, 0, "{status}");
    support::sweeps_ended(&repo);
    let swept: Vec<String> = std::fs::read_to_string(&trace)
        .expect("the trace was written")
        .lines()
        .map(|line| {
            serde_json::from_str::<Value>(line).unwrap_or_else(|error| panic!("{error}: {line}"))
        })
        .filter(|call| call["process"] != call["pid"])
        .map(|call| call["args"].to_string())
        .collect();
    // THEN its sweep built the listing: it read the change's view for files Git does not track
    assert!(
        swept
            .iter()
            .any(|args| args.contains("\"ls-files\"") && args.contains("\"--others\"")),
        "the sweep built no listing: {swept:?}"
    );
    // AND it read the change's chain at most once: none, when a listing of the change refs it
    // kept named the chain first (G739), as its threads may run in either order
    let chain = format!("\"refs/bay/changes/{id}^{{object}}\"");
    let reads = swept.iter().filter(|args| args.contains(&chain)).count();
    assert!(reads <= 1, "{reads} reads: {swept:?}");
}
