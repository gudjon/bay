//! G1066 (a fleet finding, 2026-12-06: on one machine, 34 views of ended changes in two stores
//! outlived every `bay start`). Once a runner moved a change's chain into the shard index, the
//! agent's store forgot the chain (G921), and a start found no change for the view, so it never
//! judged the view. A start now reads a moved chain from the shard that keeps it: the view of a
//! landed change that holds nothing newer goes, one that holds work stays, and a store that
//! pruned the chain's commits judges the view from the record the shard keeps.
//!
//! Guards to mutate: in `src/start.rs`, `ended_view` answering `None` for a chain it does not
//! find (the moved change's view stays); `ended_view` answering `None` when the drafts of a
//! moved chain cannot be read (the pruned chain's view stays); in `src/compact.rs`,
//! `kept_chain` answering `None` (both views stay).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::{EXECUTOR, TestBox, TestKeys, check_files, passing_result, result_json};

/// A host with `config` as its `.bay/config.toml`, an agent's clone of it with enrolled keys,
/// and a runner's clone.
fn host(test_box: &TestBox, config: &str) -> (PathBuf, PathBuf, PathBuf, TestKeys) {
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((".bay/config.toml".to_owned(), config.to_owned()));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let keys = test_box.keys();
    test_box.enroll(&repo, &keys);
    test_box.use_keys(&repo, &keys);
    let runner = test_box.clone_of(&host, "runner");
    test_box.use_keys(&runner, &keys);
    (host, repo, runner, keys)
}

/// A change started as `name` on `src/` with a new file: its id and its view.
fn started(test_box: &TestBox, repo: &Path, name: &str) -> (String, PathBuf) {
    let started = test_box.bay_ok(repo, &["start", name, "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(format!("src/{id}.rs")), "fn x() {}\n").unwrap();
    (id, view)
}

/// Change `id` submitted from `view`, its place joined as an executor joins it, and landed by
/// the runner in `runner`.
fn landed(
    test_box: &TestBox,
    (host, repo, runner): (&Path, &Path, &Path),
    keys: &TestKeys,
    (id, view): (&str, &Path),
) {
    let (code, submitted) = result_json(test_box.bay(view).arg("merge"));
    assert_eq!(code, 0, "{submitted}");
    let op_id = submitted["op_id"].as_str().unwrap();
    let signer = bay::signing::Signer {
        key: keys.executor.clone(),
        name: EXECUTOR.to_owned(),
    };
    let opened = bay::repo::Repo::open(repo).unwrap();
    bay::queue::join(&opened, Some(&signer), op_id, id).unwrap();
    let marker = format!("refs/bay/landed/{id}");
    for _ in 0..10 {
        if listed(test_box, host, &marker).contains(&marker) {
            return;
        }
        pass(test_box, runner);
    }
    panic!("{id} never landed");
}

/// The refs `host` holds under `prefix`.
fn listed(test_box: &TestBox, host: &Path, prefix: &str) -> Vec<String> {
    let listed = test_box.git_bare(host, &["for-each-ref", "--format=%(refname)", prefix]);
    listed.lines().map(str::to_owned).collect()
}

/// One runner pass in `runner`, which must name no error.
fn pass(test_box: &TestBox, runner: &Path) {
    let ran = test_box.bay_ok(runner, &["runner", "run", "--once"]);
    for entry in ran["detail"]["ran"].as_array().into_iter().flatten() {
        assert!(entry.get("error").is_none(), "{ran}");
    }
}

/// Runner passes in `runner` until `host` holds the chain of none of `ids`, at most 40; then
/// `bay status` in `repo` forgets each moved chain, and the shard the store fetched keeps it.
fn moved(test_box: &TestBox, (host, repo, runner): (&Path, &Path, &Path), ids: &[&str]) {
    let chains: Vec<String> = ids
        .iter()
        .map(|id| format!("refs/bay/changes/{id}"))
        .collect();
    let on_host = || -> Vec<String> {
        let held = listed(test_box, host, "refs/bay/changes/");
        chains
            .iter()
            .filter(|chain| held.contains(chain))
            .cloned()
            .collect()
    };
    for _ in 0..40 {
        if on_host().is_empty() {
            break;
        }
        pass(test_box, runner);
    }
    assert_eq!(on_host(), Vec::<String>::new());
    let _ = test_box.bay_ok(repo, &["status"]);
    let opened = bay::repo::Repo::open(repo).unwrap();
    for (id, chain) in ids.iter().zip(&chains) {
        let local = test_box.git_ok(repo, &["for-each-ref", "--format=%(refname)", chain]);
        assert_eq!(local, "", "the store still holds the chain of {id}");
        let kept = bay::compact::kept_chain(&opened.git, id).unwrap();
        assert!(kept.is_some(), "no shard here keeps the chain of {id}");
    }
}

/// Whether `view` or its journal is still on disk.
fn on_disk(view: &Path) -> (bool, bool) {
    (view.exists(), view.with_extension("journal").exists())
}

#[test]
fn a_start_releases_the_view_of_a_landed_change_whose_chain_moved_to_the_shards() {
    let test_box = TestBox::new();
    // GIVEN a budget no store fits under, so a runner moves each ended change into the shards
    let (host, repo, runner, keys) = host(&test_box, "[retention]\nref_budget = 1\n");
    let at = (host.as_path(), repo.as_path(), runner.as_path());
    // AND two changes, both started before either lands, so no start judged their views
    let (done, done_view) = started(&test_box, &repo, "MOVED-1");
    let (kept, kept_view) = started(&test_box, &repo, "MOVED-2");
    landed(&test_box, at, &keys, (done.as_str(), done_view.as_path()));
    landed(&test_box, at, &keys, (kept.as_str(), kept_view.as_path()));
    // AND the agent's store read both landings before they moved
    let _ = test_box.bay_ok(&repo, &["status"]);
    // AND, after its landing, work no draft holds in one view
    std::fs::write(kept_view.join("src/notes.txt"), "mine\n").unwrap();
    // AND both chains moved into the shards, and the agent's store forgot them
    moved(&test_box, at, &[done.as_str(), kept.as_str()]);
    assert_eq!(on_disk(&done_view), (true, true));
    // AND the store still holds the head the shard names for each, so its drafts are read
    let opened = bay::repo::Repo::open(&repo).unwrap();
    for id in [&done, &kept] {
        let head = bay::compact::kept_chain(&opened.git, id)
            .unwrap()
            .unwrap()
            .head;
        let present = test_box
            .git(&repo)
            .args(["cat-file", "-e", &head])
            .output()
            .unwrap();
        assert!(present.status.success(), "the store lacks the head of {id}");
    }
    assert_eq!(on_disk(&kept_view), (true, true));

    // WHEN the next change starts, which releases the views of ended changes
    let next = test_box.bay_ok(&repo, &["start", "MOVED-NEXT", "--paths", "src/"]);

    // THEN the view that holds nothing newer is gone, and its journal with it
    assert_eq!(on_disk(&done_view), (false, false), "{next}");
    // AND the view that holds work stays, with its work
    assert_eq!(on_disk(&kept_view), (true, true), "{next}");
    assert!(kept_view.join("src/notes.txt").exists(), "{next}");
}

#[test]
fn a_store_that_pruned_a_moved_chain_judges_its_view_from_the_shards_record() {
    let test_box = TestBox::new();
    let (host, repo, runner, keys) = host(&test_box, "[retention]\nref_budget = 1\n");
    let at = (host.as_path(), repo.as_path(), runner.as_path());
    // GIVEN a landed change whose chain moved into the shards, which the store forgot
    let (done, done_view) = started(&test_box, &repo, "PRUNED-1");
    landed(&test_box, at, &keys, (done.as_str(), done_view.as_path()));
    let _ = test_box.bay_ok(&repo, &["status"]);
    moved(&test_box, at, &[done.as_str()]);
    // AND the store holds the chain's commits no more: no ref reaches its head, and a prune ran
    let opened = bay::repo::Repo::open(&repo).unwrap();
    let head = bay::compact::kept_chain(&opened.git, &done)
        .unwrap()
        .unwrap()
        .head;
    let present = test_box
        .git(&repo)
        .args(["cat-file", "-e", &head])
        .output()
        .unwrap();
    assert!(present.status.success(), "the store never held {head}");
    let reaching = test_box.git_ok(
        &repo,
        &["for-each-ref", "--format=%(refname)", "--contains", &head],
    );
    for name in reaching.lines() {
        test_box.git_ok(&repo, &["update-ref", "-d", name]);
    }
    test_box.git_ok(&repo, &["reflog", "expire", "--expire=now", "--all"]);
    test_box.git_ok(&repo, &["gc", "--prune=now", "--quiet"]);
    let present = test_box
        .git(&repo)
        .args(["cat-file", "-e", &head])
        .output()
        .unwrap();
    assert!(!present.status.success(), "the store still holds {head}");
    assert_eq!(on_disk(&done_view), (true, true));

    // WHEN the next change starts
    let next = test_box.bay_ok(&repo, &["start", "PRUNED-NEXT", "--paths", "src/"]);

    // THEN the view is judged from the record the shard keeps, holds nothing newer, and goes
    assert_eq!(on_disk(&done_view), (false, false), "{next}");
}
