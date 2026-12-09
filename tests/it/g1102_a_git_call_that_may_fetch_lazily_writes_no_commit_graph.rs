//! G1102. A Git call that may fetch an absent object writes no commit-graph.
//!
//! A runner's store is a blob-less clone, and `bay install` sets `fetch.writeCommitGraph` in it
//! (G193). A fetch that may fetch an absent object, such as the records fetch (G432), then also
//! wrote the graph. The write merges the graph's layers and looks up each commit in them. For a
//! commit that gc had pruned, Git fetched it from the promisor remote, with the history it
//! reaches. A fleet finding, 2026-12-08: each pass of one runner fetched about 80 MB of old
//! commits and trees, for about four minutes. Now no call that may fetch lazily writes the
//! graph, and no fetch that Git starts for such a call does. A call that fetches nothing on its
//! own still writes the graph, and drops a pruned commit from it.
//!
//! Read from Git's own event trace (`GIT_TRACE2_EVENT`), with the `GIT_NO_LAZY_FETCH` of each
//! Git process (`GIT_TRACE2_ENV_VARS`).
//!
//! The guard to mutate: `NO_GRAPH_WRITE` in `Git::command` and `Git::output_of`
//! (`src/git.rs`); drop it and the runner's records fetch writes the graph.

use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, result_json, unchecked_files};

/// Whether `store` holds `oid`, asked without fetching it.
fn holds(test_box: &TestBox, store: &Path, oid: &str) -> bool {
    test_box
        .git(store)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["cat-file", "-e", oid])
        .output()
        .unwrap()
        .status
        .success()
}

/// Gives `store` a commit-graph whose top layer holds one commit, then prunes that commit from
/// the store. The remote keeps the commit, so a lazy fetch of it would bring it back. Its id.
fn prune_a_graphed_commit(test_box: &TestBox, store: &Path, remote: &Path) -> String {
    let tip = test_box.git_ok(store, &["rev-parse", "refs/remotes/origin/main"]);
    let tree = test_box.git_ok(store, &["rev-parse", "refs/remotes/origin/main^{tree}"]);
    let text = test_box.path().join("pruned-commit");
    std::fs::write(
        &text,
        format!(
            "tree {}\nparent {}\nauthor t <t@example.invalid> 1700000000 +0000\n\
             committer t <t@example.invalid> 1700000000 +0000\n\nlater pruned\n",
            tree.trim(),
            tip.trim()
        ),
    )
    .unwrap();
    let text = text.to_str().unwrap();
    let pruned = test_box.git_ok(store, &["hash-object", "-w", "-t", "commit", text]);
    let pruned = pruned.trim().to_owned();
    test_box.git_bare(remote, &["hash-object", "-w", "-t", "commit", text]);
    test_box.git_bare(remote, &["update-ref", "refs/keep/pruned", &pruned]);
    test_box.git_ok(store, &["commit-graph", "write", "--reachable", "--split"]);
    test_box.git_ok(store, &["update-ref", "refs/keep/pruned", &pruned]);
    test_box.git_ok(
        store,
        &["commit-graph", "write", "--reachable", "--split=no-merge"],
    );
    test_box.git_ok(store, &["update-ref", "-d", "refs/keep/pruned"]);
    test_box.git_ok(store, &["reflog", "expire", "--expire=now", "--all"]);
    test_box.git_ok(store, &["prune", "--expire=now"]);
    assert!(
        !holds(test_box, store, &pruned),
        "the store still holds the commit it was to prune"
    );
    pruned
}

/// The Gits in the event trace at `events` that may fetch lazily: the command line of each
/// that fetched with `--no-filter`, and of each that wrote the commit-graph. A Git given no
/// `GIT_NO_LAZY_FETCH` may fetch lazily: that is Git's default.
fn lazy_gits(events: &Path) -> (Vec<String>, Vec<String>) {
    let text = std::fs::read_to_string(events).unwrap();
    let mut argv_by_sid: BTreeMap<String, String> = BTreeMap::new();
    let mut lazy_by_sid: BTreeMap<String, bool> = BTreeMap::new();
    let mut graph_writers: Vec<String> = Vec::new();
    for event in text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        let sid = event["sid"].as_str().unwrap_or_default().to_owned();
        match event["event"].as_str() {
            Some("start") => {
                let words: Vec<&str> = event["argv"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                argv_by_sid.insert(sid, words.join(" "));
            }
            Some("def_param") if event["param"] == "GIT_NO_LAZY_FETCH" => {
                lazy_by_sid.insert(sid, event["value"] != "1");
            }
            Some("region_enter")
                if event["category"] == "fetch" && event["label"] == "write-commit-graph" =>
            {
                graph_writers.push(sid);
            }
            _ => {}
        }
    }
    let lazy = |sid: &str| lazy_by_sid.get(sid).copied().unwrap_or(true);
    let fetchers = argv_by_sid
        .iter()
        .filter(|(sid, words)| {
            lazy(sid) && words.contains(" fetch ") && words.contains("--no-filter")
        })
        .map(|(_, words)| words.clone())
        .collect();
    let writers = graph_writers
        .iter()
        .filter(|sid| lazy(sid))
        .map(|sid| argv_by_sid.get(sid).cloned().unwrap_or_default())
        .collect();
    (fetchers, writers)
}

#[test]
fn a_runner_pass_never_fetches_back_a_commit_its_store_pruned() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.git_bare(&remote, &["config", "uploadpack.allowFilter", "true"]);
    test_box.seed_with_check(&repo, &[("data/a.txt", "a\n")], &unchecked_files());
    // GIVEN a blob-less runner store that writes the commit-graph on fetch, whose graph names a
    // commit gc pruned from it
    let executor = test_box.path().join("executor");
    test_box.git_ok(
        test_box.path(),
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            &format!("file://{}", remote.display()),
            executor.to_str().unwrap(),
        ],
    );
    test_box.git_ok(&executor, &["config", "fetch.writeCommitGraph", "true"]);
    test_box.git_ok(&executor, &["config", "maintenance.auto", "false"]);
    let pruned = prune_a_graphed_commit(&test_box, &executor, &remote);
    // AND a change in line, whose records the runner fetches with their blobs
    let started = test_box.bay_ok(&repo, &["start", "edit-a", "--paths", "data"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("data/a.txt"), "edited\n").unwrap();
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");
    let id = queued["change"].as_str().unwrap().to_owned();

    // WHEN the runner makes a pass
    let events = test_box.path().join("trace2.jsonl");
    let (code, ran) = result_json(
        test_box
            .bay(&executor)
            .args(["runner", "run", "--once"])
            .env("GIT_TRACE2_EVENT", &events)
            .env("GIT_TRACE2_ENV_VARS", "GIT_NO_LAZY_FETCH"),
    );
    assert_eq!(code, 0, "{ran}");
    assert!(
        test_box.trunk_change_ids(&remote).contains(&id),
        "the runner never landed the change: {ran}"
    );

    // THEN a Git that may fetch lazily fetched the records, and none wrote the commit-graph
    let (fetchers, graph_writers) = lazy_gits(&events);
    assert!(
        !fetchers.is_empty(),
        "no fetch that may fetch lazily ran, so nothing was tested"
    );
    assert!(graph_writers.is_empty(), "{}", graph_writers.join("\n"));
    // AND the commit gc pruned stays pruned
    assert!(
        !holds(&test_box, &executor, &pruned),
        "the runner fetched back a commit its store had pruned"
    );
}
