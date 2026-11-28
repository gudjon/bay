//! G976 (BACKLOG 397, a fleet finding, 2026-11-28: 357 compaction pushes in 3 h on two runners
//! moved 574 names, 1.6 a push, as one landing's names fall in as many shards and a push moved
//! one shard). A store whose last compaction push ended less than its hold before pushes only once
//! the names of the shards it owns fill a batch; once the hold ends it moves what it may, its
//! shards in one push. Under no ref budget the listing of the remote serves only the compaction,
//! so a store that holds by what it holds itself lists nothing.
//!
//! Guards to mutate, in `src/compact.rs`: `lifted` answering true (the store pushes inside its
//! hold); `waits` answering false (a holding store lists the remote).

#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;
use support::shards::{
    TwoRunners, index, movable, moved, record_push, remaining, two_runners, two_runners_under,
};
use support::{TestBox, result_json};

/// A hold of ten minutes.
const HOLD: (&str, &str) = ("BAY_TEST_COMPACTION_HOLD_S", "600");

/// One pass of the runner in `clone` under the hold, its git spawns traced to `trace`.
fn pass_holding(test_box: &TestBox, clone: &Path, trace: &Path) -> Value {
    let (code, ran) = result_json(
        test_box
            .bay(clone)
            .env(HOLD.0, HOLD.1)
            .env("BAY_TEST_GIT_TRACE", trace)
            .args(["runner", "run", "--once", "--interval-s", "300"]),
    );
    assert_eq!(code, 0, "{ran}");
    ran
}

/// The shard indexes a pass's compaction appended.
fn indexes_of(ran: &Value) -> BTreeSet<String> {
    ran["detail"]["ran"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("indexes").and_then(Value::as_array))
        .flatten()
        .filter_map(|index| index.as_str().map(str::to_owned))
        .collect()
}

/// How many `ls-remote` calls of every bay ref, the compaction's listing, `trace` holds.
fn listings(trace: &Path) -> usize {
    std::fs::read_to_string(trace)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| {
            line["sub"] == "ls-remote"
                && line["args"]
                    .as_array()
                    .is_some_and(|args| args.iter().any(|arg| arg == "refs/bay/*"))
        })
        .count()
}

#[test]
fn a_store_holds_a_batch_its_own_shards_do_not_fill_until_its_hold_ends() {
    let test_box = TestBox::new();
    let TwoRunners {
        host,
        runners: [first, _],
        changes,
        ..
    } = two_runners(&test_box, 3, 0);
    let trace = test_box.path().join("trace.jsonl");
    // GIVEN a pass that cuts the chains, and a last push of 16 names in 1 s that ended now, so the
    // next batch is 32 names, more than the runner may move
    let (_, errors) = moved(&support::shards::pass(&test_box, &first));
    assert!(errors.is_empty(), "{errors:?}");
    let before: BTreeSet<String> = movable(&changes, &remaining(&test_box, &host, &changes))
        .into_iter()
        .collect();
    assert!(!before.is_empty() && before.len() < 32, "{before:?}");
    record_push(&first, 16, 1000, 0);

    // WHEN the runner passes inside its hold
    let ran = pass_holding(&test_box, &first, &trace);
    // THEN it moves nothing
    let (taken, errors) = moved(&ran);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(taken.is_empty(), "{ran}");

    // WHEN its last push ended before its hold
    record_push(&first, 16, 1000, 700);
    let ran = pass_holding(&test_box, &first, &trace);
    // THEN it moves every name it may move, each shard of them appended in its one push
    let (taken, errors) = moved(&ran);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(taken, before, "{ran}");
    let shards: BTreeSet<String> = taken.iter().map(|name| index(name)).collect();
    assert!(shards.len() > 1, "{shards:?}");
    assert_eq!(indexes_of(&ran), shards, "{ran}");
}

#[test]
fn under_no_budget_a_holding_store_lists_no_refs() {
    let test_box = TestBox::new();
    let TwoRunners {
        host,
        runners: [first, _],
        changes,
        ..
    } = two_runners_under(&test_box, 3, 0, 0);
    // GIVEN a pass that cuts the chains, and a last push that ended now and sizes the next batch
    // past the names the store's cut changes leave
    let (_, errors) = moved(&support::shards::pass(&test_box, &first));
    assert!(errors.is_empty(), "{errors:?}");
    let left = remaining(&test_box, &host, &changes);
    assert!(!left.is_empty(), "the first pass moved every name");
    record_push(&first, 16, 1000, 0);

    // WHEN the runner passes inside its hold
    let held = test_box.path().join("held.jsonl");
    let ran = pass_holding(&test_box, &first, &held);
    // THEN it moves nothing and lists no ref of the remote
    let (taken, errors) = moved(&ran);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(taken.is_empty(), "{ran}");
    assert!(std::fs::metadata(&held).is_ok(), "the trace was written");
    assert_eq!(listings(&held), 0);

    // WHEN its hold ended
    record_push(&first, 16, 1000, 700);
    let lifted = test_box.path().join("lifted.jsonl");
    let ran = pass_holding(&test_box, &first, &lifted);
    // THEN it lists the remote and moves what it may
    let (taken, errors) = moved(&ran);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!taken.is_empty(), "{ran}");
    assert!(listings(&lifted) > 0, "the lifted pass listed no bay ref");
}
