//! G1031 (a fleet reading, 2026-12-03). A head's batch of 11 ran four rounds of about 16 min,
//! each check `unknown` at its time limit on a machine that could not finish it, and each round
//! halved the batch as if a member had failed; the head then landed alone in 7 s. A batch prefix
//! that gives no answer on its machine names no member: the search ends there and the head goes
//! on alone, where a gap of its own goes to another machine (G915, G950).
//!
//! The check gives no answer for a request that names no change (a batch's or a bisection
//! prefix's) and passes a lone change's.
//!
//! G1032: the head's terminal record keeps the batch round, which no attempt records, with its
//! time: before, a head that searched a batch for an hour and landed alone read as a 7 s check.
//!
//! Guards to mutate, in `src/publish.rs`: in `bisect_batch`, the `machine_gaps` stop (drop it
//! and the search halves the batch to its head before the head runs alone: two more runs); in
//! `terminal_record`, the `other_checks` field.

#![cfg(unix)]

use crate::support;

use support::PRODUCER;
use support::queued::{Check, host, ran_for};

#[test]
fn a_batch_that_gives_no_answer_on_its_machine_lets_the_head_go_on_alone() {
    let held = host(&Check {
        config: "[runner]\nlease_s = 30\nheartbeat_s = 1\nbatch = { min = 2, max = 8 }\n",
        policy: None,
        seed: &[("src/a.rs", "fn a() {}\n")],
        hold_first: false,
        fails: "{ printf '%s' \"$req\" | grep -q '\"change\":{' || exit 0; false; }",
    });
    // GIVEN three changes in line
    let ids = [
        held.queue("one", "src"),
        held.queue("two", "src"),
        held.queue("three", "src"),
    ];
    let executor = held.executor("exec", PRODUCER);

    // WHEN a runner's pass takes them and every batch's check gives no answer
    let pass = held.pass(&executor);

    // THEN each lands, checked alone
    for id in &ids {
        assert_eq!(ran_for(&pass, id)["decision"], "merged", "{pass}");
    }
    // AND each batch ran once: no prefix ran after one gave no answer
    let requests = held.requests();
    let named: Vec<Option<&str>> = requests
        .iter()
        .map(|request| request["change"]["id"].as_str())
        .collect();
    assert_eq!(
        named,
        vec![
            None,
            Some(ids[0].as_str()),
            None,
            Some(ids[1].as_str()),
            Some(ids[2].as_str()),
        ],
        "{requests:#?}"
    );
    // AND the head's terminal record keeps its batch round and its time
    let status = held.test_box.bay_ok(&held.repo, &["status", &ids[0]]);
    let record = status["detail"]["changes"][0]["terminal"]
        .as_array()
        .unwrap_or_else(|| panic!("{status}"))
        .iter()
        .find(|record| record["outcome"] == "merged")
        .unwrap_or_else(|| panic!("{status}"))
        .clone();
    let rounds = record["other_checks"]
        .as_array()
        .unwrap_or_else(|| panic!("{record}"));
    assert_eq!(rounds.len(), 1, "{record}");
    assert_eq!(rounds[0]["kind"], "batch", "{record}");
    assert_eq!(rounds[0]["members"], 3, "{record}");
    assert_eq!(rounds[0]["ended"], "no_answer", "{record}");
    assert!(record["other_check_s"].as_u64().is_some(), "{record}");
}
