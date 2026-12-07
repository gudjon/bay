//! G1083 (BACKLOG 514; a fleet finding, 2026-12-06: each runner of one remote made every due
//! retention cut, and the host refused the push of the runner that came second, about 32 a day on
//! one store). A runner's pass makes the cuts of the changes whose chains are in the shards it owns
//! among the runners whose presence the remote lists, so of two runners each due cut is made by
//! one.
//!
//! Guard to mutate, in `src/executor.rs` `pass`: drop the filter on
//! `crate::compact::chain_owned`.

#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::Value;
use support::shards::{TwoRunners, listed_runners, owner, pass, shard, two_runners_under};
use support::{EXECUTOR, TestBox, result_json};

/// The changes a pass's retention cuts took, and the errors it reported.
fn cuts(ran: &Value) -> (BTreeSet<String>, Vec<Value>) {
    let mut cut = BTreeSet::new();
    let mut errors = Vec::new();
    for entry in ran["detail"]["ran"].as_array().into_iter().flatten() {
        if entry.get("error").is_some() {
            errors.push(entry.clone());
        }
        if entry
            .get("retention_cut")
            .is_some_and(|head| !head.is_null())
        {
            cut.insert(entry["change"].as_str().unwrap().to_owned());
        }
    }
    (cut, errors)
}

#[test]
fn a_due_cut_is_made_by_the_runner_that_owns_its_chains_shard() {
    let test_box = TestBox::new();
    let TwoRunners {
        host,
        repo,
        runners: [first, second],
        ..
    } = two_runners_under(&test_box, 0, 0, 0);
    // GIVEN two runners whose presence the remote lists
    for runner in [&first, &second] {
        let (_, errors) = cuts(&pass(&test_box, runner));
        assert!(errors.is_empty(), "{errors:?}");
    }
    let listed = listed_runners(&test_box, &host);
    let runners: Vec<&str> = listed.iter().map(String::as_str).collect();
    assert_eq!(runners.len(), 2, "{runners:?}");
    // AND ended changes, each due for its cut at once, until each runner owns the chain of one
    let mut owned: [BTreeSet<String>; 2] = [BTreeSet::new(), BTreeSet::new()];
    for n in 1..=24 {
        if owned.iter().all(|ids| !ids.is_empty()) {
            break;
        }
        let started = test_box.bay_ok(&repo, &["start", &format!("CUT-{n}"), "--paths", "src/"]);
        let id = started["change"].as_str().unwrap().to_owned();
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        std::fs::write(
            view.join(format!("src/c{n}.rs")),
            format!("fn c{n}() {{}}\n"),
        )
        .unwrap();
        let (code, ended) = result_json(test_box.bay(&view).arg("abandon"));
        assert_eq!(code, 0, "{ended}");
        let by = owner(&runners, shard(&format!("refs/bay/changes/{id}")));
        owned[usize::from(by != EXECUTOR)].insert(id);
    }
    assert!(
        owned.iter().all(|ids| !ids.is_empty()),
        "one runner owns every chain: {owned:?}"
    );

    // WHEN each runner passes, the second first
    let (by_second, errors) = cuts(&pass(&test_box, &second));
    assert!(errors.is_empty(), "{errors:?}");
    let (by_first, errors) = cuts(&pass(&test_box, &first));
    assert!(errors.is_empty(), "{errors:?}");

    // THEN each cut the changes whose chains are in its own shards, and none of the other's
    assert_eq!(
        by_second, owned[1],
        "exec-2 cut other than its own: {owned:?}"
    );
    assert_eq!(
        by_first, owned[0],
        "{EXECUTOR} cut other than its own: {owned:?}"
    );
}
