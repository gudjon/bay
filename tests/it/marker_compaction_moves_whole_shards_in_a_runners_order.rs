//! BACKLOG 332 (a fleet finding, 2026-11-26: every runner's compaction push named the same
//! markers, and a push costs its git client about 2 µs a name for each ref the remote holds, so
//! one push of 4,096 names over 60,000 remote refs did not end inside its bound, and every runner
//! raced it). Over its ref budget, a runner's idle pass moves at most a batch bound by that cost.
//!
//! BACKLOG 397 (a fleet finding, 2026-11-28: 357 compaction pushes in 3 h on two runners moved 574
//! names, 1.6 a push, as one landing's names fall in as many shards and a push moved one shard): a
//! push takes whole shards in its runner's order until its batch is full, the last perhaps in
//! part, the shards the runner owns among the runners the remote lists first, and appends each
//! shard it moves in the one push.
//!
//! Guards to mutate, in `src/compact.rs`: `order` answering the shards as listed; `run` taking
//! one shard a push; `batch` answering `PUSH_MAX` (its unit test).
//!
//! BACKLOG 339 (a fleet finding, 2026-11-26: 11 of 145 compaction pushes lost their shard's lease,
//! as runners whose lists differed took one place in them), and BACKLOG 353 (two runners that read
//! each other as gone counted one rank among the live runners): a runner takes the shards in an
//! order of its own name, whatever its list holds and whichever runners it reads live (G939).
//!
//! BACKLOG 334 (a fleet finding, 2026-11-26: at 59,000 remote refs a push of one shard's names
//! still took longer than its bound): a push's batch is sized by the time the last one took, read
//! from the runner's record. Guards: `sized` answering `FIRST` (a slow record does not shrink the
//! batch); `run` writing no record (the record keeps the old push).
//!
//! G921: a cut change's chain and request move too, the chain once its change has no other ref
//! left, so a runner's shards are read from the names it may move now.

#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;

use serde_json::Value;
use support::shards::{
    TwoRunners, batch_of, index, listed_runners, movable, moved, pass, path, remaining, shard,
    takes, two_runners,
};
use support::{EXECUTOR, TestBox};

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

#[test]
fn a_push_moves_whole_shards_in_its_runners_order() {
    let test_box = TestBox::new();
    let TwoRunners {
        host,
        runners: [first, second],
        changes,
        markers,
        ..
    } = two_runners(&test_box, 3, 0);
    let names: Vec<String> = changes.iter().flatten().cloned().collect();
    let left = || movable(&changes, &remaining(&test_box, &host, &changes));

    // GIVEN the first runner's pass, which cuts the three chains after its compaction, so it
    // moves nothing yet
    let ran = pass(&test_box, &first);
    let (alone, errors) = moved(&ran);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(alone.is_empty(), "{ran}");
    let cuts = ran["detail"]["ran"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["retention_cut"].is_string())
        .count();
    assert_eq!(cuts, 3, "{ran}");

    // WHEN each runner passes in turn
    let mut shards_a_push = Vec::new();
    for (clone, runner) in [(&second, "exec-2"), (&first, EXECUTOR), (&second, "exec-2")] {
        let before = left();
        if before.is_empty() {
            break;
        }
        let listed = listed_runners(&test_box, &host);
        let mut runners: Vec<&str> = listed.iter().map(String::as_str).collect();
        if !runners.contains(&runner) {
            runners.push(runner);
        }
        let ran = pass(&test_box, clone);
        let (taken, errors) = moved(&ran);
        assert!(errors.is_empty(), "{errors:?}");
        // THEN it moves whole shards in its own order, as many names as its batch holds
        let size = usize::try_from(batch_of(&ran).expect("a push")).unwrap();
        if let Err(why) = takes(&taken, &before, (runner, &runners), size, false) {
            panic!("{why}");
        }
        // AND its one push appends each shard it moved
        let appended = indexes_of(&ran);
        let shards: BTreeSet<String> = taken.iter().map(|name| index(name)).collect();
        assert_eq!(appended, shards, "{ran}");
        shards_a_push.push(shards.len());
    }
    assert!(
        shards_a_push.iter().any(|&shards| shards > 1),
        "no push moved more than one shard: {shards_a_push:?}"
    );

    // AND further passes move every name, each recorded in its shard
    for round in 0..32 {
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
    for (name, target) in &markers {
        let record = format!("refs/bay/landed-index/{}:{}", shard(name), path(name));
        assert_eq!(
            test_box.git_bare(&host, &["cat-file", "blob", &record]),
            *target,
            "{name}"
        );
    }
    for name in names
        .iter()
        .filter(|name| !markers.iter().any(|(marker, _)| marker == *name))
    {
        let kept = format!(
            "refs/bay/landed-index/{}:{}/target",
            shard(name),
            path(name)
        );
        test_box.git_bare(&host, &["cat-file", "-e", &kept]);
    }
}

#[test]
fn a_push_is_sized_by_the_time_the_last_one_took() {
    let test_box = TestBox::new();
    let TwoRunners {
        runners: [first, _],
        ..
    } = two_runners(&test_box, 3, 0);
    let record = first.join(".git").join("bay").join("compaction-push");

    // GIVEN a pass that cuts the three chains, and no push recorded
    pass(&test_box, &first);
    assert!(!record.exists());

    // WHEN the runner passes with no record
    let ran = pass(&test_box, &first);
    // THEN it pushes at most the first batch, and records the names it pushed, the time it took,
    // when it ended and how many refs the remote listed (BACKLOG 397)
    let (taken, errors) = moved(&ran);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(batch_of(&ran), Some(4), "{ran}");
    assert!(!taken.is_empty() && taken.len() <= 4, "{ran}");
    let written = std::fs::read_to_string(&record).unwrap();
    let fields: Vec<&str> = written.split_whitespace().collect();
    let &[names, ms, ended, listed] = fields.as_slice() else {
        panic!("{written}");
    };
    assert_eq!(names, taken.len().to_string(), "{written}");
    assert!(ms.parse::<u64>().is_ok(), "{written}");
    assert!(ended.parse::<u64>().is_ok(), "{written}");
    assert!(listed.parse::<u64>().unwrap() > 0, "{written}");

    // WHEN the last push, which ended then, moved 2 names in 60 s, past twice the target
    let slow = format!("2 60000 {ended}");
    std::fs::write(&record, &slow).unwrap();
    let ran = pass(&test_box, &first);
    // THEN the next push moves half of them: one name
    let (taken, errors) = moved(&ran);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(batch_of(&ran), Some(1), "{ran}");
    assert_eq!(taken.len(), 1, "{ran}");
    // AND the record keeps the push before it, so the next can part a push's fixed cost from
    // its cost a name (BACKLOG 336)
    let kept = std::fs::read_to_string(&record).unwrap();
    let kept: Vec<&str> = kept.lines().collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert_eq!(
        kept[0],
        format!("{slow} 0"),
        "a line before BACKLOG 397 listed none: {kept:?}"
    );
    assert!(kept[1].starts_with("1 "), "{kept:?}");
}
