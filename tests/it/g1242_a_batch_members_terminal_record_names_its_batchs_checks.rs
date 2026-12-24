//! G1242 (a fleet measurement, 2026-12-17: of 1868 landings in a week, the terminal records of
//! the 163 that landed in a batch named no check run and no time their check ended): a batch's
//! checks ran on a candidate of the batch's tree that no member's chain names, and each member's
//! candidate is linked into its chain as checked in its batch. Each member's terminal record now
//! names its batch, the time its batch's check ended and its batch's check records; the flow
//! counts a batch's checks once.
//!
//! Guards to mutate (each makes the case fail):
//! - `src/timing.rs` `answering`: `None => record.subject.commit == attempt.commit,` for the
//!   batch arm too (the member's own commit names no record: no runs);
//! - `src/timing.rs` `checks`: `(started_at, finished_at) = (Some(started), Some(ended));` (drop
//!   it: only the time to record the candidate, under a second);
//! - `src/timing.rs` `last_runs`: `.is_none_or(|batch| batches.insert(batch))` (make it
//!   `true`: each run counts three times);
//! - `src/flow.rs` `check_time`: `.filter(|(batch, _)| batch.is_none_or(...))` (drop it:
//!   three runs).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use serde_json::Value;

use support::PRODUCER;
use support::queued::{Check, Held, host, ran_for};

const CONFIG: &str = "[runner]\nlease_s = 450\nheartbeat_s = 120\nbatch = { min = 2, max = 8, max_failure_rate = 1.0 }\n";

/// The published terminal record of change `id`, as `bay status <id>` shows it.
fn terminal(held: &Held, id: &str) -> Value {
    let status = held.test_box.bay_ok(&held.repo, &["status", id]);
    status["detail"]["changes"][0]["terminal"]
        .as_array()
        .unwrap_or_else(|| panic!("no terminal records: {status}"))
        .iter()
        .find(|record| record["outcome"] == "merged")
        .unwrap_or_else(|| panic!("no published terminal record: {status}"))
        .clone()
}

#[test]
fn a_batch_members_terminal_record_names_its_batchs_checks_and_the_flow_counts_them_once() {
    let held = host(&Check {
        config: CONFIG,
        policy: None,
        seed: &[("src/a.rs", "fn a() {}\n")],
        hold_first: false,
        fails: "sleep 3; false",
    });
    let exec = held.executor("exec", PRODUCER);
    let ids: Vec<String> = ["b1", "b2", "b3"]
        .into_iter()
        .map(|name| held.queue(name, "src"))
        .collect();

    // WHEN a pass lands the three in one batch
    let pass = held.pass(&exec);
    for id in &ids {
        let landed = ran_for(&pass, id);
        assert_eq!(landed["decision"], "merged", "{pass}");
        assert!(
            !landed["detail"]["batch"].is_null(),
            "not in a batch: {pass}"
        );
    }

    // THEN each member's terminal record names its batch, when its batch's check ended, and its
    // batch's check records, the same for each
    let records: Vec<Value> = ids.iter().map(|id| terminal(&held, id)).collect();
    let batch = records[0]["batch"]["id"].clone();
    assert!(batch.is_string(), "{}", records[0]);
    let mut runs = Vec::new();
    for record in &records {
        assert_eq!(record["batch"]["id"], batch, "{record}");
        assert_eq!(record["batch"]["size"], 3, "{record}");
        let last = record["checks"]
            .as_array()
            .and_then(|rows| rows.last())
            .unwrap_or_else(|| panic!("no check rows: {record}"));
        assert_eq!(last["batch"], batch, "{record}");
        assert!(last["finished_at"].is_u64(), "{record}");
        // The batch's candidate is built after its checks: the time is the checks' own.
        assert!(last["seconds"].as_u64() >= Some(3), "{record}");
        assert!(record["check_s"].as_u64() >= Some(3), "{record}");
        let named: Vec<Value> = last["runs"].as_array().cloned().unwrap_or_default();
        assert!(!named.is_empty(), "no runs: {record}");
        runs.push(named);
    }
    assert!(runs.iter().all(|named| *named == runs[0]), "{records:#?}");

    // AND the flow counts the batch's check once
    let status = held.test_box.bay_ok(&held.repo, &["status"]);
    let flow = &status["detail"]["flow"];
    assert_eq!(flow["check_time_s"]["runs"], 1, "{status}");
    assert_eq!(flow["carried"]["runs"], runs[0].len(), "{status}");
}
