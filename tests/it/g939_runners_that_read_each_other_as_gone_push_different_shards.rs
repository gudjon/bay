//! G939 (BACKLOG 353, a fleet finding, 2026-11-27: over its ref budget for 35 minutes, a store's
//! runners lost 17 compaction pushes to each other's lease. Each took the shard of its rank among
//! the runners it read live, and a runner whose pass outlasted its presence read as gone to the
//! other, so both counted one rank). BACKLOG 397: a runner owns the shards where its weight is the
//! highest among the runners whose presence the remote lists, live or not, and a runner whose last
//! push ended inside its hold moves only its own shards, so which runners it reads live never
//! sends two runners to one shard: two runners that each read the other as gone pass at once while
//! each holds, each moves names of its own shards, and neither loses its lease.
//!
//! G1113 (g939 on a dev run: a runner pushed 14 names of its own shards inside its hold, its batch
//! 15, as the listing counted an abandoned change's chain that waits on its claim): the hold is
//! decided again on the names a runner's reads let it take.
//!
//! Guards to mutate, in `src/compact.rs`: `owned` answering every shard, as for a runner that
//! reads no other, and `run` pushing what it took inside its hold however few: a runner whose own
//! names do not fill its batch pushes inside its hold.

#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;
use support::shards::{
    TwoRunners, listed_runners, movable, moved, owner, pass, record_push, remaining, shard,
    two_runners,
};
use support::{EXECUTOR, TestBox, result_json};

/// An hour on, every presence reads as stale: a runner reads no other runner live.
const GONE: (&str, &str) = ("BAY_TEST_PRESENCE_CLOCK_SKEW_S", "3600");
/// A hold of an hour: a runner whose last push ended inside it moves only its own shards.
const HOLD: (&str, &str) = ("BAY_TEST_COMPACTION_HOLD_S", "3600");

/// The names the passes of the runners in `clones`, run at once, moved, each reading the other as
/// gone and holding; neither reported an error.
fn at_once_holding(test_box: &TestBox, clones: [&Path; 2]) -> [BTreeSet<String>; 2] {
    let children = clones.map(|clone| {
        test_box
            .bay_process(clone)
            .env(GONE.0, GONE.1)
            .env(HOLD.0, HOLD.1)
            .args(["runner", "run", "--once", "--interval-s", "300"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    });
    children.map(|child| {
        let out = child.wait_with_output().unwrap();
        let ran: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        let (names, errors) = moved(&ran);
        assert!(
            errors.is_empty(),
            "a pass lost its lease: {errors:?}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        names
    })
}

/// One pass of the runner in `clone` inside its hold.
fn holding(test_box: &TestBox, clone: &Path) -> Value {
    let (code, ran) = result_json(test_box.bay(clone).env(HOLD.0, HOLD.1).args([
        "runner",
        "run",
        "--once",
        "--interval-s",
        "300",
    ]));
    assert_eq!(code, 0, "{ran}");
    ran
}

#[test]
fn runners_that_read_each_other_as_gone_push_different_shards() {
    let test_box = TestBox::new();
    let TwoRunners {
        host,
        runners: [first, second],
        changes,
        ..
    } = two_runners(&test_box, 6, 1);
    // GIVEN a pass of each runner, which cuts every chain and leaves each one's presence. Each
    // moves four names, its own shards' first, so a runner that owned four or fewer of all the
    // names owned none left, and no round below passed both at once: with three landed changes,
    // 16 names, that is about one run in 13 (0.7.71's gate: 1 in 16). Six make it rare.
    for runner in [&first, &second] {
        let (_, errors) = moved(&pass(&test_box, runner));
        assert!(errors.is_empty(), "{errors:?}");
    }
    let listed = listed_runners(&test_box, &host);
    let runners: Vec<&str> = listed.iter().map(String::as_str).collect();
    assert_eq!(runners.len(), 2, "{runners:?}");

    // WHEN the two runners pass at once, each reading the other as gone, each holding after a
    // push that ended now, and each owning a name it may move
    let mut together = 0;
    let mut held = false;
    for round in 0..40 {
        let left = remaining(&test_box, &host, &changes);
        if left.is_empty() {
            break;
        }
        let now = movable(&changes, &left);
        let owns = |runner: &str| {
            now.iter()
                .filter(|name| owner(&runners, shard(name)) == runner)
                .count()
        };
        if owns(EXECUTOR) == 0 || owns("exec-2") == 0 {
            let (_, errors) = moved(&pass(
                &test_box,
                if round % 2 == 0 { &first } else { &second },
            ));
            assert!(errors.is_empty(), "{errors:?}");
            continue;
        }
        if !held {
            // AND a runner whose own names do not fill its batch moves nothing inside its hold:
            // one push of twice one more than they in 60 s, past twice the target, halves it.
            for (clone, runner) in [(&first, EXECUTOR), (&second, "exec-2")] {
                record_push(clone, 2 * (owns(runner) + 1), 60_000, 0);
                let ran = holding(&test_box, clone);
                let (taken, errors) = moved(&ran);
                assert!(errors.is_empty(), "{errors:?}");
                assert!(
                    taken.is_empty(),
                    "{runner} moved {taken:?} inside its hold: {ran}"
                );
            }
            held = true;
        }
        for clone in [&first, &second] {
            // One push of 2 names in 60 s, past twice the target: the next moves one name.
            record_push(clone, 2, 60_000, 0);
        }
        let both = at_once_holding(&test_box, [&first, &second]);
        // THEN each moves one name of a shard it owns, and neither loses its lease to the other
        for (taken, runner) in both.iter().zip([EXECUTOR, "exec-2"]) {
            assert_eq!(
                taken.len(),
                1,
                "{runner} moved {taken:?}; the round's names {now:?}"
            );
            let name = taken.first().unwrap();
            assert_eq!(
                owner(&runners, shard(name)),
                runner,
                "{runner} moved {name} of a shard it does not own"
            );
        }
        together += 1;
    }
    assert!(together > 0, "the runners never passed at once");

    // AND, holding no more, together they move every ref the cut changes left
    for round in 0..40 {
        if remaining(&test_box, &host, &changes).is_empty() {
            break;
        }
        let (_, errors) = moved(&pass(
            &test_box,
            if round % 2 == 0 { &first } else { &second },
        ));
        assert!(errors.is_empty(), "{errors:?}");
    }
    assert_eq!(remaining(&test_box, &host, &changes), BTreeSet::new());
}
