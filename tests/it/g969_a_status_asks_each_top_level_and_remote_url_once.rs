//! G969 (BACKLOG 387, a measurement, 2026-11-28: one `bay status` in a fresh store ran 78 Git calls,
//! of them 7 `rev-parse --show-toplevel`, 3 `remote get-url origin` and 10 of one ref read: each URL
//! read dropped the ref reads the status kept, and threads that asked for a read another thread was
//! making asked Git again). Each process of a status, the reader and its sweep, asks the top level
//! of each directory and the URL of each remote once, and a URL read keeps the ref reads kept
//! before it.
//!
//! Guards to mutate: in `src/git.rs`, `Git::run_bytes_for` asking Git each top level, and a
//! process asks one more than once. Since G971 no process of this status asks a URL twice, so
//! `ref_read` taking a `remote get-url` is guarded by the unit test
//! `a_remote_url_read_is_kept_as_a_ref_read`.

#![cfg(unix)]

use crate::support;

use std::collections::BTreeMap;

use serde_json::Value;
use support::{TestBox, result_json, unchecked_files};

/// Each call a process of the status made, as the process and the call's arguments, with how
/// many times it made it.
fn own_calls(trace: &str) -> BTreeMap<(u64, String), usize> {
    let mut calls = BTreeMap::new();
    for line in trace.lines() {
        let call: Value =
            serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}"));
        let process = call["process"]
            .as_u64()
            .expect("the trace names each process");
        *calls
            .entry((process, call["args"].to_string()))
            .or_insert(0) += 1;
    }
    calls
}

#[test]
fn a_status_asks_each_top_level_and_remote_url_once() {
    // GIVEN a store with one live change
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let (id, _) = test_box.start_and_edit(&repo);
    // WHEN a status reads it
    let trace = test_box.path().join("trace.jsonl");
    let (code, status) = result_json(
        test_box
            .bay(&repo)
            .arg("status")
            .env("BAY_TEST_GIT_TRACE", &trace),
    );
    assert_eq!(code, 0, "{status}");
    // The sweep runs on to save the listing it built (G714).
    support::sweeps_ended(&repo);
    assert!(
        status["detail"]["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["change"] == id.as_str()),
        "the status lost the live change: {status}"
    );
    // THEN each of its processes asked each top level and each remote's URL once
    let calls = own_calls(&std::fs::read_to_string(&trace).expect("the trace was written"));
    let total: usize = calls.values().sum();
    eprintln!("G969: {total} calls of the status");
    for ((process, args), count) in &calls {
        eprintln!("G969: {process} {count} {args}");
    }
    let asked: Vec<(&(u64, String), &usize)> = calls
        .iter()
        .filter(|((_, args), count)| {
            **count > 1 && (args.contains("--show-toplevel") || args.contains("\"get-url\""))
        })
        .collect();
    assert!(asked.is_empty(), "asked again: {asked:?}");
}
