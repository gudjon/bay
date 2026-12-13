//! G1174 (a fleet read, 2026-12-13: on one host 74 claims belonged to changes recorded landed
//! with neither a landed marker nor a landed claim, as a ref or in a shard: `end_left` ends a
//! change so (G1151), and a push before G1069 lost some (G902)). A start reads such a change as
//! merged by its publication on main and claims the next generation; the host's hook reads the
//! same publication and takes that claim, whether the old claim is a ref or recorded in its shard.
//!
//! Guards to mutate: in `src/hook.rs`, `generation_closed` dropping `|| self.landed_unmarked(…)`
//! (the host refuses the claim after a live one), and `claimant_closed` dropping it (the host
//! refuses the claim after a compacted one).

#![cfg(unix)]

use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use support::shards::{path, shard, write_shards};
use support::{TestBox, check_files, passing_result, result_json};

/// A change of intent `reference` merged on a host, then its landed marker and its landed claim
/// gone from the host, past the hook, and from the store that made it: the host, that store, the
/// claim and the change.
fn unmarked(test_box: &TestBox, reference: &str) -> (PathBuf, PathBuf, String, String) {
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
    let marker = format!("refs/bay/landed/{id}");
    for name in [&landed_intent, &marker] {
        let held = test_box.git_bare(&host, &["for-each-ref", "--format=%(objectname)", name]);
        assert!(!held.trim().is_empty(), "the landing pushed no {name}");
        test_box.git_bare(&host, &["update-ref", "-d", name]);
        forget(test_box, &repo, name);
    }
    (host, repo, intent, id)
}

/// Deletes `name` from the store in `dir` when it holds it.
fn forget(test_box: &TestBox, dir: &Path, name: &str) {
    let held = test_box.git_ok(dir, &["for-each-ref", "--format=%(objectname)", name]);
    if !held.is_empty() {
        test_box.git_ok(dir, &["update-ref", "-d", name, &held]);
    }
}

/// A start of `reference` in `repo`, which must claim the generation after `intent`'s on
/// `host`, naming `landed` as the change it supersedes.
fn starts_the_next_generation(
    test_box: &TestBox,
    (repo, host): (&Path, &Path),
    reference: &str,
    intent: &str,
    landed: &str,
) {
    let (code, next) = result_json(
        test_box
            .bay(repo)
            .args(["start", reference, "--paths", "src/"]),
    );
    assert_eq!(code, 0, "{next}");
    let claim = format!("{}/2", intent.strip_suffix("/1").unwrap());
    assert_eq!(
        next["detail"]["intent"].as_str(),
        Some(claim.as_str()),
        "{next}"
    );
    let held = test_box.git_bare(host, &["for-each-ref", "--format=%(objectname)", &claim]);
    assert!(!held.trim().is_empty(), "the host holds no {claim}: {next}");
    let chain = format!(
        "refs/bay/changes/{}:change.json",
        next["change"].as_str().unwrap()
    );
    let record: serde_json::Value =
        serde_json::from_str(&test_box.git_bare(host, &["show", &chain])).unwrap();
    assert_eq!(record["supersedes"].as_str(), Some(landed), "{record}");
}

#[test]
fn the_host_takes_the_next_claim_after_a_landing_with_no_marker() {
    let test_box = TestBox::new();
    // GIVEN a host whose landed change has neither its landed marker nor its landed claim
    let (host, repo, intent, id) = unmarked(&test_box, "UNMARKED-1");

    // WHEN its intent starts again, THEN the host takes the claim of the next generation
    starts_the_next_generation(&test_box, (&repo, &host), "UNMARKED-1", &intent, &id);
}

#[test]
fn the_host_takes_the_next_claim_after_a_compacted_landing_with_no_marker() {
    let test_box = TestBox::new();
    // GIVEN a host whose landed change has neither its landed marker nor its landed claim
    let (host, repo, intent, id) = unmarked(&test_box, "UNMARKED-2");
    // AND whose claim is recorded in its shard, the ref gone, as a retention cut leaves it
    let claimed = test_box.git_bare(&host, &["rev-parse", &intent]);
    let record = {
        let file = test_box.path().join("claim-record");
        std::fs::write(&file, format!("{claimed}\n")).unwrap();
        test_box.git_bare(&host, &["hash-object", "-w", file.to_str().unwrap()])
    };
    write_shards(
        &test_box,
        &host,
        &BTreeMap::from([(shard(&intent), vec![(path(&intent), record)])]),
    );
    test_box.git_bare(&host, &["update-ref", "-d", &intent]);
    forget(&test_box, &repo, &intent);

    // WHEN its intent starts again, THEN the host takes the claim of the next generation
    starts_the_next_generation(&test_box, (&repo, &host), "UNMARKED-2", &intent, &id);
}
