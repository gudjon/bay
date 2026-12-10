//! G1110 (a fleet finding, 2026-12-10: one remote held 739 claims of abandoned changes whose
//! chains had moved into their shards, half its intent claims, and more each day, as a claim moved
//! only with a landed claim). When retention cuts an abandoned change, its runner moves its claim
//! into its shard, and its chain on a later pass, as a store reads a change from its chain; a claim
//! a chain left behind, as runners before G1110 left them, moves on a later pass that compacts; and
//! the host's hook takes the delete of a claim with no landed claim only once its change was
//! abandoned and retention cut it. G1112 (g925 on a dev run: a runner that first read the change
//! once it was cut held no commit its claim names, as the cut chain links none, and moved the
//! chain first): such a store fetches that commit, and so moves the claim first too.
//!
//! Guards to mutate: in `src/compact.rs`, `names_of` leaving out an abandoned change's claim (the
//! claim stays on the host), `candidates` moving a chain with the claim it holds (the chain goes
//! first), `orphaned` answering none (the claim left behind stays) and `fetch_claims` fetching
//! nothing (a store that first read the change once it was cut moves its chain first); in
//! `src/hook.rs`, `Judge::cut_unlanded` answering `Ok` (the claims of an open change and of an
//! uncut one are deleted).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::shards::{blob, forge, index, path, push};
use support::{TestBox, TestKeys, check_files, passing_result, result_json};

/// A host whose changes retention cuts at once, with no ref budget, and an agent's clone of it
/// with enrolled keys.
fn host_and_repo(test_box: &TestBox) -> (PathBuf, PathBuf, TestKeys) {
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[retention]\nwindow_s = 0\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let keys = test_box.keys();
    test_box.enroll(&repo, &keys);
    test_box.use_keys(&repo, &keys);
    (host, repo, keys)
}

/// A change of intent `reference` started in `repo` and given up, never submitted: its id and
/// its claim.
fn abandoned(test_box: &TestBox, repo: &Path, reference: &str) -> (String, String) {
    let started = test_box.bay_ok(repo, &["start", reference, "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let intent = started["detail"]["intent"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/gone.rs"), "fn gone() {}\n").unwrap();
    let (code, ended) = result_json(test_box.bay(&view).arg("abandon"));
    assert_eq!(code, 0, "{ended}");
    (id, intent)
}

/// The refs of `names` that `host` holds.
fn held(test_box: &TestBox, host: &Path, names: &[String]) -> Vec<String> {
    let listed = test_box.git_bare(host, &["for-each-ref", "--format=%(refname)", "refs/bay/"]);
    names
        .iter()
        .filter(|name| listed.lines().any(|line| line == name.as_str()))
        .cloned()
        .collect()
}

/// Runner passes in `executor` until `host` holds none of `names`, at most 12, none reporting
/// an error.
fn compact_away(test_box: &TestBox, host: &Path, executor: &Path, names: &[String]) {
    for _ in 0..12 {
        if held(test_box, host, names).is_empty() {
            return;
        }
        let ran = test_box.bay_ok(executor, &["runner", "run", "--once"]);
        for entry in ran["detail"]["ran"].as_array().into_iter().flatten() {
            assert!(entry.get("error").is_none(), "{ran}");
        }
    }
    assert_eq!(held(test_box, host, names), Vec::<String>::new());
}

/// Asserts that the shard of claim `claim` on `host` records it at `claimed`.
fn recorded(test_box: &TestBox, host: &Path, claim: &str, claimed: &str) {
    let at = format!("{}:{}", index(claim), path(claim));
    assert_eq!(test_box.git_bare(host, &["show", &at]), claimed, "{at}");
}

#[test]
fn a_cut_abandoned_change_moves_its_claim_then_its_chain() {
    let test_box = TestBox::new();
    let (host, repo, keys) = host_and_repo(&test_box);
    // GIVEN an abandoned change: a chain and a claim on the host
    let (id, intent) = abandoned(&test_box, &repo, "CLAIM-1");
    let chain = format!("refs/bay/changes/{id}");
    let names = [chain.clone(), intent.clone()];
    assert_eq!(held(&test_box, &host, &names), names);
    let claimed = test_box.git_bare(&host, &["rev-parse", &intent]);

    // WHEN retention cuts it and runners pass
    let executor = test_box.clone_of(&host, "executor");
    test_box.use_keys(&executor, &keys);
    compact_away(&test_box, &host, &executor, std::slice::from_ref(&intent));
    // THEN its claim moves first, and its chain waits for a later pass
    assert_eq!(held(&test_box, &host, &names), vec![chain]);
    compact_away(&test_box, &host, &executor, &names);

    // AND the host holds neither its chain nor its claim, which its shard records
    recorded(&test_box, &host, &intent, &claimed);
    // AND a fresh store's start of its intent claims the next generation, which the host takes
    let fresh = test_box.clone_of(&host, "fresh");
    test_box.use_keys(&fresh, &keys);
    let (code, next) = result_json(
        test_box
            .bay(&fresh)
            .args(["start", "CLAIM-1", "--paths", "src/"]),
    );
    assert_eq!(code, 0, "{next}");
    assert_eq!(
        next["detail"]["intent"].as_str(),
        Some(format!("{}/2", intent.strip_suffix("/1").unwrap()).as_str()),
        "{next}"
    );
}

#[test]
fn a_claim_its_chain_left_behind_moves_on_a_later_pass() {
    let test_box = TestBox::new();
    let (host, repo, keys) = host_and_repo(&test_box);
    // GIVEN an abandoned change whose chain moved into its shard and left its claim on the host,
    // as runners before G1110 moved it: its claim kept from the runner's sight meanwhile
    let (id, intent) = abandoned(&test_box, &repo, "CLAIM-2");
    let chain = format!("refs/bay/changes/{id}");
    let claimed = test_box.git_bare(&host, &["rev-parse", &intent]);
    test_box.git_bare(&host, &["update-ref", "-d", &intent]);
    let executor = test_box.clone_of(&host, "executor");
    test_box.use_keys(&executor, &keys);
    compact_away(&test_box, &host, &executor, std::slice::from_ref(&chain));
    test_box.git_bare(&host, &["update-ref", &intent, &claimed]);
    // AND a runner's store that let the chain go, as a store does once its shard records it, and
    // so reads the change only from that record
    let kept = test_box.git_ok(
        &executor,
        &["for-each-ref", "--format=%(objectname)", &chain],
    );
    if !kept.is_empty() {
        test_box.git_ok(&executor, &["update-ref", "-d", &chain, &kept]);
    }

    // WHEN another change is given up, so a pass compacts, and runners pass
    let (other, other_intent) = abandoned(&test_box, &repo, "CLAIM-3");
    let names = [
        intent.clone(),
        format!("refs/bay/changes/{other}"),
        other_intent,
    ];
    compact_away(&test_box, &host, &executor, &names);

    // THEN the claim left behind moved too, and its shard records it
    recorded(&test_box, &host, &intent, &claimed);
}

#[test]
fn a_store_that_first_reads_a_cut_change_moves_its_claim_then_its_chain() {
    let test_box = TestBox::new();
    let (host, repo, keys) = host_and_repo(&test_box);
    // GIVEN an abandoned change a runner's pass cut, its chain and its claim still on the host
    let (id, intent) = abandoned(&test_box, &repo, "CLAIM-6");
    let chain = format!("refs/bay/changes/{id}");
    let names = [chain.clone(), intent.clone()];
    let claimed = test_box.git_bare(&host, &["rev-parse", &intent]);
    let first = test_box.clone_of(&host, "first");
    test_box.use_keys(&first, &keys);
    test_box.bay_ok(&first, &["runner", "run", "--once"]);
    let cut = test_box.git_bare(&host, &["log", "-1", "--format=%s", &chain]);
    assert!(cut.starts_with("retention cut"), "{cut}");
    assert_eq!(held(&test_box, &host, &names), names);
    // AND a store made since, whose runner reads the change only as cut, which links no commit its
    // claim names
    let late = test_box.clone_of(&host, "late");
    test_box.use_keys(&late, &keys);
    let holds = test_box
        .git(&late)
        .args(["cat-file", "-e", &claimed])
        .status()
        .unwrap();
    assert!(!holds.success(), "{claimed}");

    // WHEN that store's runner passes
    compact_away(&test_box, &host, &late, std::slice::from_ref(&intent));
    // THEN the claim moves first, and its chain waits for a later pass
    assert_eq!(held(&test_box, &host, &names), vec![chain]);
    compact_away(&test_box, &host, &late, &names);

    // AND the claim's shard records it at the commit it named
    recorded(&test_box, &host, &intent, &claimed);
}

#[test]
fn the_host_refuses_the_compaction_of_a_claim_whose_change_was_not_abandoned_and_cut() {
    let test_box = TestBox::new();
    let (host, repo, keys) = host_and_repo(&test_box);
    // GIVEN an open change, and an abandoned change no runner has cut yet
    let started = test_box.bay_ok(&repo, &["start", "CLAIM-4", "--paths", "src/"]);
    let open = started["detail"]["intent"].as_str().unwrap().to_owned();
    let (_, uncut) = abandoned(&test_box, &repo, "CLAIM-5");

    for claim in [&open, &uncut] {
        // WHEN a runner-signed push records the claim in its shard and deletes it
        let claimed = test_box.git_bare(&host, &["rev-parse", claim]);
        let record = [(path(claim), blob(&test_box, &repo, &format!("{claimed}\n")))];
        let forged = forge(&test_box, &repo, &keys, claim, &record);
        let (pushed, stderr) = push(
            &test_box,
            &repo,
            &[format!("{forged}:{}", index(claim)), format!(":{claim}")],
            &[],
        );
        // THEN the host refuses it, and keeps the claim
        assert!(!pushed, "{claim} was deleted");
        assert!(
            stderr.contains(
                "a claim is compacted only once its generation merged, or once its change was \
                 abandoned and cut by retention"
            ),
            "{claim}: {stderr}"
        );
        assert_eq!(test_box.git_bare(&host, &["rev-parse", claim]), claimed);
    }
}
