//! G1114 (a fleet finding, 2026-12-10: one remote listed 6 markers and 5 requests of changes whose
//! chains had moved into their shards, each at the target its shard records, and 8 leases of
//! changes cut 15 to 21 days before, and no pass moved them). A store moves a change's refs with
//! its cut chain, and no store holds that chain once it moved. A runner now also moves a request
//! or a marker the remote lists of a change whose chain it does not list, once its shard records
//! it at that target, so the push only deletes it (G966); and it releases the lease of such a
//! change once the chain's shard keeps it as ended and cut. A request at a target its shard does
//! not record stays, and so does a lease of a change no shard keeps; the pass reports no fault.
//!
//! Guards to mutate: in `src/compact.rs` `strays`, `loose` left empty: the request and the
//! marker stay; in `loose_movable`, the recorded-target filter dropped: a request at a target its
//! shard does not record is taken, and the second case fails; in `src/executor.rs` `pass`, `release_ended` left out:
//! the lease stays; in `src/lease.rs` `ended_leases`, the record check dropped: the lease of a
//! change no shard keeps goes.

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;
use support::TestBox;
use support::shards::{
    TwoRunners, index, listed_runners, moved, owner, pass, path, remaining, shard, two_runners,
};

/// A host whose first runner moved every ref the cut changes left into the shards.
fn compacted(test_box: &TestBox) -> TwoRunners {
    let runners = two_runners(test_box, 2, 1);
    for _ in 0..40 {
        if remaining(test_box, &runners.host, &runners.changes).is_empty() {
            break;
        }
        let (_, errors) = moved(&pass(test_box, &runners.runners[0]));
        assert!(errors.is_empty(), "{errors:?}");
    }
    assert_eq!(
        remaining(test_box, &runners.host, &runners.changes),
        BTreeSet::new()
    );
    runners
}

/// The ref of the first change under `prefix`.
fn of(runners: &TwoRunners, prefix: &str) -> String {
    runners.changes[0]
        .iter()
        .find(|name| name.starts_with(prefix))
        .unwrap()
        .clone()
}

/// The target the host's shard of `name` records for it: a marker's blob, a request's record.
fn recorded(test_box: &TestBox, host: &Path, name: &str) -> String {
    let entry = format!("{}:{}", index(name), path(name));
    if name.starts_with("refs/bay/requests/") {
        test_box.git_bare(host, &["cat-file", "-p", &format!("{entry}/target")])
    } else {
        test_box.git_bare(host, &["cat-file", "-p", &entry])
    }
}

/// Whether the host lists `name`.
fn listed(test_box: &TestBox, host: &Path, name: &str) -> bool {
    !test_box
        .git_bare(host, &["for-each-ref", "--format=%(refname)", name])
        .is_empty()
}

/// The leases a pass released.
fn released(ran: &Value) -> BTreeSet<String> {
    ran["detail"]["ran"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["released"].as_array())
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// The runner of `runners` that owns the shard of `chain` among those the host lists.
fn owner_of<'a>(test_box: &TestBox, runners: &'a TwoRunners, chain: &str) -> &'a Path {
    let listed = listed_runners(test_box, &runners.host);
    let names: Vec<&str> = listed.iter().map(String::as_str).collect();
    if owner(&names, shard(chain)) == "exec-2" {
        &runners.runners[1]
    } else {
        &runners.runners[0]
    }
}

#[test]
fn a_request_a_marker_and_a_lease_left_after_their_chain_moved_go() {
    let test_box = TestBox::new();
    let runners = compacted(&test_box);
    let (host, first) = (&runners.host, &runners.runners[0]);
    let chain = runners.changes[0][0].clone();
    let names = [
        of(&runners, "refs/bay/requests/"),
        of(&runners, "refs/bay/landed/"),
    ];
    // GIVEN the request and the marker of a change whose chain moved are on the host again, at the
    // targets their shards record, and its chain is not
    let mut tips = Vec::new();
    for name in &names {
        let target = recorded(&test_box, host, name);
        test_box.git_bare(host, &["update-ref", name, &target]);
        tips.push(test_box.git_bare(host, &["rev-parse", &index(name)]));
    }
    assert!(!listed(&test_box, host, &chain));
    // AND a lease of that change a holder never released (any commit: the release reads none)
    let lease = chain.replace("refs/bay/changes/", "refs/bay/lease/");
    let commit = test_box.git_bare(host, &["rev-parse", "HEAD"]);
    test_box.git_bare(host, &["update-ref", &lease, &commit]);

    // WHEN the first runner, which holds no chain of that change, passes until the host lists
    // neither name, and then the runner that owns the chain's shard passes
    let (mut moved_names, mut gone) = (BTreeSet::new(), BTreeSet::new());
    let mut run = |runner: &Path| {
        let ran = pass(&test_box, runner);
        let (more, errors) = moved(&ran);
        assert!(errors.is_empty(), "{errors:?}");
        moved_names.extend(more);
        gone.extend(released(&ran));
    };
    for _ in 0..6 {
        if !names.iter().any(|name| listed(&test_box, host, name)) {
            break;
        }
        run(first);
    }
    let lease_owner = owner_of(&test_box, &runners, &chain);
    if lease_owner != first.as_path() {
        run(lease_owner);
    }

    // THEN the request and the marker moved with no new shard commit, and the lease went
    for (name, tip) in names.iter().zip(&tips) {
        assert!(moved_names.contains(name), "{moved_names:?}");
        assert!(!listed(&test_box, host, name));
        assert_eq!(&test_box.git_bare(host, &["rev-parse", &index(name)]), tip);
    }
    assert_eq!(gone, BTreeSet::from([lease.clone()]));
    assert!(!listed(&test_box, host, &lease));
}

#[test]
fn a_request_at_a_target_its_shard_does_not_record_and_a_lease_no_shard_keeps_stay() {
    let test_box = TestBox::new();
    let runners = compacted(&test_box);
    let host = &runners.host;
    let request = of(&runners, "refs/bay/requests/");
    // GIVEN the request of a change whose chain moved is on the host again, at a commit its shard
    // does not record
    let other = test_box.git_bare(host, &["rev-parse", "HEAD"]);
    assert_ne!(other, recorded(&test_box, host, &request));
    test_box.git_bare(host, &["update-ref", &request, &other]);
    // AND a lease of a change whose chain the host does not list and no shard keeps
    let lease = "refs/bay/lease/zzzzzzzz";
    test_box.git_bare(host, &["update-ref", lease, &other]);

    // WHEN both runners pass
    for runner in &runners.runners {
        let ran = pass(&test_box, runner);
        let (names, errors) = moved(&ran);

        // THEN neither moves the request nor releases the lease, and neither reports a fault
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!names.contains(&request), "{names:?}");
        assert_eq!(released(&ran), BTreeSet::new());
    }
    assert!(listed(&test_box, host, &request));
    assert!(listed(&test_box, host, lease));
}
