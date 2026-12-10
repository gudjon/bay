//! G1068 (a fleet finding, 2026-12-06: on one remote 34 claims were recorded in their shards while
//! their landed claims were neither on the remote nor in a shard, so each start of their intents
//! was refused, "is compacted without its merged claim"). A start reads such a claim's change
//! from its own store: its copy of the landed claim, which is created once and never moved, else
//! the commit the claim records, a commit of the claiming change's chain. The host's hook reads
//! the generation as closed from that commit too, so the next generation can be claimed. G1110: a
//! store that holds neither still claims the next generation, and names no change it supersedes,
//! and a host that pruned the claim's commit reads the generation as closed.
//!
//! Guards to mutate: in `src/start.rs`, `unrecorded_merge` reading no landed claim here (the
//! store that holds only the landed claim names no superseded change) or never reading the
//! claim's commit (the store that holds only that commit names none); in `src/hook.rs`,
//! `generation_closed` answering open when the landed claim is gone (the host refuses the next
//! claim).

#![cfg(unix)]

use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use support::shards::{index, path, shard, write_shards};
use support::{TestBox, TestKeys, check_files, passing_result, result_json};

/// A change of intent `reference` merged on a host, then its claim recorded in its shard and
/// both its claim and its landed claim gone from the host, past the hook, as G1068 found them:
/// the host, the agent's store that made it, the keys, the claim, the landed claim, the commit
/// the landed claim named and the change.
fn orphaned(
    test_box: &TestBox,
    reference: &str,
) -> (PathBuf, PathBuf, TestKeys, String, String, String, String) {
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let keys = test_box.keys();
    test_box.enroll(&repo, &keys);
    test_box.use_keys(&repo, &keys);
    let started = test_box.bay_ok(&repo, &["start", reference, "--paths", "src/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    let intent = started["detail"]["intent"].as_str().unwrap().to_owned();
    let id = started["change"].as_str().unwrap().to_owned();
    std::fs::write(view.join("src/new.rs"), "fn new() {}\n").unwrap();
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    let landed_intent = intent.replace("refs/bay/intent/", "refs/bay/landed-intent/");
    let claimed = test_box.git_bare(&host, &["rev-parse", &intent]);
    let landed = test_box.git_bare(&host, &["rev-parse", &landed_intent]);
    assert_eq!(
        landed.len(),
        claimed.len(),
        "{landed_intent} is not on the host"
    );
    let record = {
        let file = test_box.path().join("claim-record");
        std::fs::write(&file, format!("{claimed}\n")).unwrap();
        test_box.git_bare(&host, &["hash-object", "-w", file.to_str().unwrap()])
    };
    write_shards(
        test_box,
        &host,
        &BTreeMap::from([(shard(&intent), vec![(path(&intent), record)])]),
    );
    for name in [&intent, &landed_intent] {
        test_box.git_bare(&host, &["update-ref", "-d", name]);
    }
    (host, repo, keys, intent, landed_intent, landed, id)
}

/// Deletes `name` from the store in `dir` when it holds it.
fn forget(test_box: &TestBox, dir: &Path, name: &str) {
    let held = test_box.git_ok(dir, &["for-each-ref", "--format=%(objectname)", name]);
    if !held.is_empty() {
        test_box.git_ok(dir, &["update-ref", "-d", name, &held]);
    }
}

/// A start of `reference` in `dir`, which must claim the generation after `intent`'s and,
/// pushed to `host`, name `supersedes` as the change it supersedes.
fn starts_the_next_generation(
    test_box: &TestBox,
    (dir, host): (&Path, &Path),
    reference: &str,
    intent: &str,
    supersedes: Option<&str>,
) {
    let (code, next) = result_json(
        test_box
            .bay(dir)
            .args(["start", reference, "--paths", "src/"]),
    );
    assert_eq!(code, 0, "{next}");
    assert_eq!(
        next["detail"]["intent"].as_str(),
        Some(format!("{}/2", intent.strip_suffix("/1").unwrap()).as_str()),
        "{next}"
    );
    let chain = format!(
        "refs/bay/changes/{}:change.json",
        next["change"].as_str().unwrap()
    );
    let record: serde_json::Value =
        serde_json::from_str(&test_box.git_bare(host, &["show", &chain])).unwrap();
    assert_eq!(record["supersedes"].as_str(), supersedes, "{record}");
}

#[test]
fn a_store_holding_only_the_landed_claim_starts_the_next_generation() {
    let test_box = TestBox::new();
    // GIVEN a claim recorded in its shard whose landed claim the host lost unrecorded
    let (host, _repo, keys, intent, landed_intent, landed, id) = orphaned(&test_box, "ORPHAN-1");
    // AND a store that holds its copy of the landed claim and not the claim's commit, as a seat
    // store that read the landed claim before the host lost it (the clone holds the trunk commit
    // the landed claim names)
    let fresh = test_box.clone_of(&host, "fresh");
    test_box.use_keys(&fresh, &keys);
    test_box.git_ok(&fresh, &["update-ref", &landed_intent, &landed]);

    // WHEN it starts the intent, THEN it claims the next generation, superseding the change
    starts_the_next_generation(&test_box, (&fresh, &host), "ORPHAN-1", &intent, Some(&id));
}

#[test]
fn a_store_holding_only_the_claims_commit_starts_the_next_generation() {
    let test_box = TestBox::new();
    // GIVEN a claim recorded in its shard whose landed claim the host lost unrecorded
    let (host, repo, _keys, intent, landed_intent, _landed, id) = orphaned(&test_box, "ORPHAN-2");
    // AND the store that made the change, holding neither the claim nor the landed claim but the
    // claim's commit, its chain's
    forget(&test_box, &repo, &intent);
    forget(&test_box, &repo, &landed_intent);

    // WHEN it starts the intent, THEN it claims the next generation, superseding the change
    starts_the_next_generation(&test_box, (&repo, &host), "ORPHAN-2", &intent, Some(&id));
}

#[test]
fn a_store_holding_neither_starts_the_next_generation_naming_no_change() {
    let test_box = TestBox::new();
    // GIVEN a claim recorded in its shard whose landed claim the host lost unrecorded
    let (host, _repo, keys, intent, _landed_intent, _landed, id) = orphaned(&test_box, "ORPHAN-3");
    // AND a host that no longer holds the claim's commit, as once the refs that reach it (its
    // change's chain, request and marker) moved and the host pruned the commits no ref reaches
    let claimed = test_box.git_bare(
        &host,
        &["show", &format!("{}:{}", index(&intent), path(&intent))],
    );
    let reaching = test_box.git_bare(
        &host,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "--contains",
            &claimed,
        ],
    );
    for name in reaching.lines() {
        assert!(name.starts_with("refs/bay/"), "{name} reaches {claimed}");
        test_box.git_bare(&host, &["update-ref", "-d", name]);
    }
    assert!(
        reaching.contains(&format!("refs/bay/changes/{id}")),
        "{reaching}"
    );
    test_box.git_bare(&host, &["reflog", "expire", "--expire=now", "--all"]);
    test_box.git_bare(&host, &["gc", "--quiet", "--prune=now"]);
    let held = test_box
        .git(test_box.path())
        .arg(format!("--git-dir={}", host.display()))
        .args(["cat-file", "-e", &format!("{claimed}^{{commit}}")])
        .output()
        .unwrap();
    assert!(!held.status.success(), "the host still holds {claimed}");
    // AND a fresh store, which holds neither the landed claim nor the claim's commit
    let fresh = test_box.clone_of(&host, "fresh");
    test_box.use_keys(&fresh, &keys);

    // WHEN it starts the intent, THEN it claims the next generation, which the host takes (G1110:
    // a claim leaves the host only from a closed generation), and names no change it supersedes
    starts_the_next_generation(&test_box, (&fresh, &host), "ORPHAN-3", &intent, None);
}
