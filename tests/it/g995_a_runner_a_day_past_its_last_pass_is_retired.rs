//! G995 (BACKLOG 416, a fleet finding, 2026-11-30: a runner drained and disabled the day before
//! kept its presence on the remote, and with it 28 of its store's 256 compaction shards, which the
//! live runners took last). A day after its runner's last pass a presence is retired (and a week
//! after it, dropped: G1193). `bay status --all` lists it in `retired_runners`, not `runners`,
//! and compaction gives it no shard: inside its hold, a runner moves the names of the shards a
//! retired runner owned, which it leaves to their owner while that runner reads as a runner.
//!
//! Guard to mutate, in `src/compact.rs`: `retired_presences` answering none.

#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;
use support::shards::{
    TwoRunners, listed_runners, movable, moved, owner, record_push, remaining, shard, two_runners,
};
use support::{EXECUTOR, TestBox, result_json};

/// The reader's clock a day on: every presence the runners left reads as retired.
const A_DAY_ON: (&str, &str) = ("BAY_TEST_PRESENCE_CLOCK_SKEW_S", "86400");
/// A hold of an hour: a runner whose last push ended inside it moves only its own shards.
const HOLD: (&str, &str) = ("BAY_TEST_COMPACTION_HOLD_S", "3600");

/// One pass of the runner in `clone` inside its hold, its clock moved on by `skew_s`.
fn holding(test_box: &TestBox, clone: &Path, skew_s: &str) -> Value {
    let (code, ran) = result_json(
        test_box
            .bay(clone)
            .env(HOLD.0, HOLD.1)
            .env(A_DAY_ON.0, skew_s)
            .args(["runner", "run", "--once", "--interval-s", "300"]),
    );
    assert_eq!(code, 0, "{ran}");
    ran
}

/// `bay status --all` in `dir`, its clock moved on by `skew_s`: the runners and the retired.
fn fleet(test_box: &TestBox, dir: &Path, skew_s: &str) -> (Vec<String>, Vec<String>) {
    let (code, all) = result_json(
        test_box
            .bay(dir)
            .env(A_DAY_ON.0, skew_s)
            .args(["status", "--all"]),
    );
    assert_eq!(code, 0, "{all}");
    let names = |key: &str| -> Vec<String> {
        let rows = all["detail"][key]
            .as_array()
            .unwrap_or_else(|| panic!("no {key}: {all}"));
        assert!(
            rows.iter()
                .all(|row| row["retired"] == (key == "retired_runners")),
            "{all}"
        );
        let mut names: Vec<String> = rows
            .iter()
            .map(|row| row["runner"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    };
    (names("runners"), names("retired_runners"))
}

#[test]
fn a_runner_a_day_past_its_last_pass_is_retired_and_owns_no_shard() {
    let test_box = TestBox::new();
    let TwoRunners {
        host,
        repo,
        runners: [first, second],
        changes,
        ..
    } = two_runners(&test_box, 3, 1);
    // GIVEN a pass of each runner inside its hold, its batch past every name, so it moves none
    for clone in [&first, &second] {
        record_push(clone, 2 * 4096, 60_000, 0);
        let (taken, errors) = moved(&holding(&test_box, clone, "0"));
        assert!(
            errors.is_empty() && taken.is_empty(),
            "{taken:?} {errors:?}"
        );
    }
    let listed = listed_runners(&test_box, &host);
    let runners: Vec<&str> = listed.iter().map(String::as_str).collect();
    assert_eq!(runners.len(), 2, "{runners:?}");
    // AND names left in shards each runner owns
    let names = movable(&changes, &remaining(&test_box, &host, &changes));
    let theirs: BTreeSet<String> = names
        .iter()
        .filter(|name| owner(&runners, shard(name)) == "exec-2")
        .cloned()
        .collect();
    assert!(
        !theirs.is_empty() && theirs.len() < names.len(),
        "{names:?}"
    );

    // WHEN the first runner passes inside its hold, its batch as big as every name
    record_push(&first, 2 * names.len(), 60_000, 0);
    let (taken, errors) = moved(&holding(&test_box, &first, "0"));
    // THEN, while the second reads as a runner, its shards are its own: their names do not fill
    // the batch, and none moves
    assert!(
        errors.is_empty() && taken.is_empty(),
        "{taken:?} {errors:?}"
    );
    let mut both = vec![EXECUTOR.to_owned(), "exec-2".to_owned()];
    both.sort();
    // (a plain `bay status` fetches the presences `--all` reads)
    let (code, status) = result_json(test_box.bay(&repo).arg("status"));
    assert_eq!(code, 0, "{status}");
    assert_eq!(fleet(&test_box, &repo, "0"), (both.clone(), Vec::new()));

    // AND a day on, the second runner is retired: the first owns every shard and moves every name
    let (taken, errors) = moved(&holding(&test_box, &first, A_DAY_ON.1));
    assert!(errors.is_empty(), "{errors:?}");
    let every: BTreeSet<String> = names.iter().cloned().collect();
    assert_eq!(
        taken, every,
        "the first moved {taken:?}; the second owned {theirs:?}"
    );
    // AND `bay status --all` lists both presences, a day old to its reader, as retired
    assert_eq!(fleet(&test_box, &repo, A_DAY_ON.1), (Vec::new(), both));
}
