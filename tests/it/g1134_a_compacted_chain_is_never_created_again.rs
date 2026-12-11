//! G1134 (a fleet finding, 2026-12-11: one desk sent compacted chains back to its origin by the
//! origin's relay, one about every 50 s, in name order; the origin took each, as its registry
//! signs only approvals, and a runner compacted each again). Two holes, one test each:
//!
//! - A host whose registry signs only approvals (N-21) judged only its registry and evidence refs,
//!   so it took the create of a name its shard records. Create-only holds after compaction in
//!   that mode too (§ 10a).
//! - A status sweep sees only that the remote lacks a chain. The chains it saw deleted go from the
//!   store before the sync, but only when every shard they need is fetched (G921): one shard the
//!   remote lacks (a chain the remote lost, or one made here offline) failed that fetch, and the
//!   sync then pushed every compacted chain back. The sync now reads which of those shards the
//!   remote holds and judges each chain as it judges a listing's (G963).
//!
//! Guards to mutate: in `src/hook.rs` `approvals_only`, the `not_compacted` arm dropped: the host
//! takes the chain again; in `src/receipts.rs` `shards_listed`, nothing added to `lacking`:
//! the sweep's sync creates each compacted chain on the host again.

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;
use std::path::Path;

use support::shards::{TwoRunners, index, moved, pass, remaining, two_runners};
use support::{TestBox, result_json, sweeps_ended};

/// The chains of `changes` the host holds none of, once the first runner moved every ref the cut
/// changes left into the shards; the second store fetched every chain before.
fn compacted_after_second_fetched(test_box: &TestBox, runners: &TwoRunners) -> BTreeSet<String> {
    let TwoRunners {
        host,
        runners: [first, second],
        changes,
        ..
    } = runners;
    test_box.git_ok(
        second,
        &[
            "fetch",
            "-q",
            "origin",
            "+refs/bay/changes/*:refs/bay/changes/*",
        ],
    );
    for _ in 0..40 {
        if remaining(test_box, host, changes).is_empty() {
            break;
        }
        let (_, errors) = moved(&pass(test_box, first));
        assert!(errors.is_empty(), "{errors:?}");
    }
    assert_eq!(remaining(test_box, host, changes), BTreeSet::new());
    changes.iter().map(|change| change[0].clone()).collect()
}

/// The refs of `store` under `prefix`.
fn refs(test_box: &TestBox, store: &Path, prefix: &str) -> BTreeSet<String> {
    test_box
        .git_ok(store, &["for-each-ref", "--format=%(refname)", prefix])
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_host_that_signs_only_approvals_refuses_a_compacted_chain() {
    let test_box = TestBox::new();
    let runners = two_runners(&test_box, 1, 1);
    let chains = compacted_after_second_fetched(&test_box, &runners);
    let TwoRunners {
        host,
        repo,
        runners: [_, second],
        ..
    } = &runners;
    // GIVEN a host whose registry signs only approvals, its trunk's config written past its hook
    let hook: Vec<(String, String)> = ["command", "event"]
        .iter()
        .map(|key| {
            let name = format!("hook.bay-scope.{key}");
            let value = test_box.git_bare(host, &["config", "--get", &name]);
            test_box.git_bare(host, &["config", "--unset", &name]);
            (name, value)
        })
        .collect();
    let config = test_box.git_bare(host, &["show", "main:.bay/config.toml"]);
    test_box.commit_config(
        repo,
        &format!("{config}\n\n[policy]\nsigning = \"approvals\"\n"),
    );
    for (name, value) in &hook {
        test_box.git_bare(host, &["config", name, value]);
    }
    // AND a store that still holds a chain the host compacted
    let chain = chains.iter().next().unwrap();
    let target = test_box.git_ok(second, &["rev-parse", chain]);

    // WHEN that store pushes the chain to the host
    let pushed = test_box
        .git(second)
        .args(["push", "origin", &format!("{target}:{chain}")])
        .output()
        .unwrap();

    // THEN the host refuses it, as compacted, and holds none of the chains
    let said = String::from_utf8_lossy(&pushed.stderr);
    assert!(!pushed.status.success(), "{said}");
    assert!(said.contains("is compacted"), "{said}");
    assert_eq!(
        refs(&test_box, host, "refs/bay/changes/")
            .intersection(&chains)
            .count(),
        0
    );
}

#[test]
fn a_sweep_whose_shards_are_not_all_there_pushes_back_no_compacted_chain() {
    let test_box = TestBox::new();
    let runners = two_runners(&test_box, 2, 1);
    let TwoRunners {
        host,
        repo,
        runners: [_, second],
        changes,
        ..
    } = &runners;
    // GIVEN a host with no bay hook, as a hosting service is
    for key in ["command", "event"] {
        test_box.git_bare(
            host,
            &["config", "--unset", &format!("hook.bay-scope.{key}")],
        );
    }
    // AND a second store that holds every chain the first runner then compacted
    let chains = compacted_after_second_fetched(&test_box, &runners);
    // AND a chain that store holds and the host lost, in a shard the host keeps no index of
    let shards = refs(&test_box, host, "refs/bay/landed-index/");
    let mut lost = None;
    for n in 1..=12 {
        let started = test_box.bay_ok(repo, &["start", &format!("LOST-{n}"), "--paths", "src/"]);
        let name = format!("refs/bay/changes/{}", started["change"].as_str().unwrap());
        if !shards.contains(&index(&name)) {
            lost = Some(name);
            break;
        }
    }
    let lost = lost.expect("a change in a shard the host keeps no index of");
    sweeps_ended(repo);
    test_box.git_ok(
        second,
        &["fetch", "-q", "origin", &format!("+{lost}:{lost}")],
    );
    test_box.git_bare(host, &["update-ref", "-d", &lost]);

    // WHEN the second store reads its status, which sweeps the host
    let (code, status) = result_json(test_box.bay(second).arg("status"));
    assert_eq!(code, 0, "{status}");
    sweeps_ended(second);

    // THEN the host holds none of the compacted refs again
    assert_eq!(remaining(&test_box, host, changes), BTreeSet::new());
    // AND the second store holds none of the compacted chains
    let held = refs(&test_box, second, "refs/bay/changes/");
    assert_eq!(held.intersection(&chains).count(), 0, "{held:?}");
    // AND the chain the host lost is on it again: work the remote lacks still goes to it
    assert!(
        refs(&test_box, host, "refs/bay/changes/").contains(&lost),
        "{lost}"
    );
}
