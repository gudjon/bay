//! G1236 (bay-audit, 2026-12-17: 49 of 1,207 reports named runners that disagreed on the depth;
//! the runner that held the head named the depth it read as it took it, for the whole
//! operation). A runner that holds an operation names the depth of the line as the remote holds
//! it at each beat.
//!
//! Guard to mutate: in `src/presence.rs` `Beat::depth`, the remote read (give `last`).

// Each case runs shell scripts (the check adapter, the relay), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::time::{Duration, Instant};

use serde_json::Value;
use support::queued::{Check, Held, Trust, finished, host_under};
use support::{PRODUCER, wait_lease_names};

/// The presence record the remote holds for runner `name`, `None` before the runner wrote one.
fn presence(held: &Held, name: &str) -> Option<Value> {
    let commit = held.test_box.git_bare(
        &held.remote,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/bay/executor/{name}"),
        ],
    );
    if commit.is_empty() {
        return None;
    }
    let text = held.test_box.git_bare(
        &held.remote,
        &["cat-file", "blob", &format!("{commit}:presence.json")],
    );
    Some(serde_json::from_str(&text).unwrap())
}

/// Waits up to 60 s for runner `name` to name `op_id` with a depth `until` takes; the record.
fn wait_presence(held: &Held, name: &str, op_id: &str, until: &dyn Fn(u64) -> bool) -> Value {
    let start = Instant::now();
    loop {
        let record = presence(held, name);
        if let Some(record) = record.as_ref()
            && record["holding"] == op_id
            && record["queue_depth"].as_u64().is_some_and(until)
        {
            return record.clone();
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "runner {name} never named the depth asked while it held {op_id}: {record:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_runner_that_holds_the_head_names_the_depth_of_the_line_now() {
    // GIVEN a head whose check runner A holds, with a heartbeat of one second
    let held = host_under(
        &Check {
            config: "[runner]\nlease_s = 30\nheartbeat_s = 1\n",
            policy: None,
            seed: &[("src/a.rs", "fn a() {}\n")],
            hold_first: true,
            fails: "false",
        },
        Trust::Unsigned,
    );
    let a = held.executor("exec-a", PRODUCER);
    held.test_box
        .git_ok(&a, &["config", "bay.runnerName", "exec-a"]);
    let change = held.queue("head", "src");
    let op_id = format!("{change}.1");
    let runner_a = held.spawn(&a);
    held.wait_held();
    wait_lease_names(&held.remote, &change, std::slice::from_ref(&op_id));
    let first = wait_presence(&held, "exec-a", &op_id, &|_| true);
    let depth = first["queue_depth"].as_u64().unwrap();

    // WHEN two more changes join the line while A's check runs
    let _ = held.queue("second", "lib");
    let _ = held.queue("third", "doc");

    // THEN A's presence names a line two places longer, while A still holds the head
    let _ = wait_presence(&held, "exec-a", &op_id, &|now| now >= depth + 2);
    held.go();
    let _ = finished(runner_a);
}
