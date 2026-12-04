//! G1029 (BACKLOG 463; a fleet finding, 2026-12-03: a runner's presence named the first
//! operation of the line that waited, one another runner held, so a reader counted a runner busy
//! on the head while it ran nothing). A runner's presence names an operation only while the
//! runner holds its lease.
//!
//! Guards to mutate: in `src/executor.rs`, the pass's own write, which names none (name the
//! first operation that waits, as before); in `src/presence.rs` `named`, the
//! `crate::lease::holds` test (name the visit's operation always).

// Each case runs shell scripts (the check adapter, the relay), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::time::{Duration, Instant};

use serde_json::Value;
use support::queued::{Check, Held, OTHER_PRODUCER, Trust, finished, host_under};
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

#[test]
fn a_runner_names_only_the_operation_whose_lease_it_holds() {
    // GIVEN a head whose check runner A holds, a heartbeat of one second, and runner B, each
    // runner under a name of its own, so each writes its own presence. The host is unsigned: a
    // signed one takes a runner's records under the one name its registry enrolls.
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
    let b = held.executor("exec-b", OTHER_PRODUCER);
    for (clone, name) in [(&a, "exec-a"), (&b, "exec-b")] {
        held.test_box
            .git_ok(clone, &["config", "bay.runnerName", name]);
    }
    let change = held.queue("head", "src");
    let op_id = format!("{change}.1");
    let runner_a = held.spawn(&a);
    held.wait_held();
    wait_lease_names(&held.remote, &change, std::slice::from_ref(&op_id));

    // WHEN runner A's check runs past a heartbeat
    // THEN A's presence names the head, whose lease it holds
    let start = Instant::now();
    loop {
        // A's presence may come only with its first heartbeat after it took the lease.
        let record = presence(&held, "exec-a");
        if record
            .as_ref()
            .is_some_and(|record| record["holding"] == op_id.as_str())
        {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "runner A never named the head it holds: {record:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // WHEN runner B makes a pass while the head waits for A
    let pass = held.pass(&b);

    // THEN B's presence names no operation: B holds no lease (post work, if a heartbeat passed
    // in it, is named `post`)
    let record = presence(&held, "exec-b").expect("runner B's pass writes its presence");
    assert!(
        record["holding"].is_null() || record["holding"] == "post",
        "runner B named an operation it does not hold: {record} {pass}"
    );
    held.go();
    let _ = finished(runner_a);
}
