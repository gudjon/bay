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
//! The same runner, 2026-12-09, with `fetch.writeCommitGraph` off in its store: its disk still
//! filled at about 11 GB an hour. A fetch that Git starts for a lazy read runs Git's auto
//! maintenance (only bay's own fetches say `--no-auto-maintenance`, G685), and the maintenance's
//! commit-graph task wrote the graph from a Git that may fetch lazily. Now no fetch that Git
//! starts for such a call runs auto maintenance.
//!
//! In each case the runner's store lacks trunk's version of the file the change edits, and the
//! change's blob comes as a delta against it (G432), so Git fetches the base on its own. The
//! change waits for its check, so the runner fetches it before trunk holds it: a change with no
//! check lands at the merge, and the runner then reads trunk's new commit without its blobs and
//! needs no base. A fetch of bay's own, by object id, gives its `-c` options before the word
//! `fetch`, and once ran auto maintenance too.
//!
//! Read from Git's own event trace (`GIT_TRACE2_EVENT`), with the `GIT_NO_LAZY_FETCH` of each
//! Git process (`GIT_TRACE2_ENV_VARS`).
//!
//! The guard to mutate: `NO_GRAPH_WRITE` in `Git::command` and `Git::output_of`
//! (`src/git.rs`); drop it and the runner's records fetch writes the graph. Drop only its
//! `maintenance.auto=false` and a fetch Git starts for the runner runs auto maintenance. In
//! `as_formatted`, ask for the command word first again and a fetch by object id runs it.

use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// A file large enough that an edit to one line travels as a delta against its old version.
fn big(edited: usize) -> String {
    (0..2000)
        .map(|n| {
            if n == edited {
                format!("line {n:04}: edited\n")
            } else {
                format!("line {n:04}: as it was seeded, long enough to be worth a delta\n")
            }
        })
        .collect()
}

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

/// A runner's store, its remote, the commit gc pruned from the store, and the change in line.
struct Runner {
    test_box: TestBox,
    executor: PathBuf,
    remote: PathBuf,
    pruned: String,
    change: String,
}

/// A blob-less runner store that writes the commit-graph on fetch, with `settings` set in it,
/// whose graph names a commit gc pruned from it; and a change in line, which waits for its
/// check, so the runner fetches its records with their blobs. The change's blob is a delta
/// against trunk's version of the file, which the store lacks, so Git fetches that base on its
/// own (G432).
fn a_runner_whose_graph_names_a_pruned_commit(settings: &[(&str, &str)]) -> Runner {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.git_bare(&remote, &["config", "uploadpack.allowFilter", "true"]);
    test_box.seed_with_check(
        &repo,
        &[("data/big.txt", &big(usize::MAX))],
        &check_files("true", &passing_result(1), 1, 60),
    );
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
    // Trunk moves the file; the blob-less store fetches the commit but not its blob.
    std::fs::write(repo.join("data/big.txt"), big(1000)).unwrap();
    test_box.git_ok(&repo, &["commit", "-q", "-am", "trunk edits line 1000"]);
    test_box.git_ok(&repo, &["push", "-q", "origin", "HEAD:main"]);
    test_box.git_ok(&executor, &["fetch", "-q", "origin"]);
    let on_trunk = test_box.git_ok(&repo, &["rev-parse", "HEAD:data/big.txt"]);
    assert!(
        !holds(&test_box, &executor, on_trunk.trim()),
        "the store holds trunk's blob, so nothing comes as a delta against a missing one"
    );
    test_box.git_ok(&executor, &["config", "fetch.writeCommitGraph", "true"]);
    for (key, value) in settings {
        test_box.git_ok(&executor, &["config", key, value]);
    }
    let pruned = prune_a_graphed_commit(&test_box, &executor, &remote);
    // A change edits another line of it and is submitted; it waits for its check.
    let started = test_box.bay_ok(&repo, &["start", "edit-big", "--paths", "data"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("data/big.txt"), big(1500)).unwrap();
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");
    let change = queued["change"].as_str().unwrap().to_owned();
    Runner {
        test_box,
        executor,
        remote,
        pruned,
        change,
    }
}

/// One Git process of an event trace.
struct Traced {
    /// Its command line.
    argv: String,
    /// It may fetch lazily: it was given no `GIT_NO_LAZY_FETCH=1` (Git's default is to fetch).
    lazy: bool,
    /// It wrote the commit-graph at the end of a fetch.
    fetch_wrote_graph: bool,
}

impl Runner {
    /// Makes one pass of the runner with Git's event trace on, and checks that it landed the
    /// change. The Git processes of the pass.
    fn traced_pass(&self) -> Vec<Traced> {
        let events = self.test_box.path().join("trace2.jsonl");
        let (code, ran) = result_json(
            self.test_box
                .bay(&self.executor)
                .args(["runner", "run", "--once"])
                .env("GIT_TRACE2_EVENT", &events)
                .env("GIT_TRACE2_ENV_VARS", "GIT_NO_LAZY_FETCH"),
        );
        assert_eq!(code, 0, "{ran}");
        assert!(
            self.test_box
                .trunk_change_ids(&self.remote)
                .contains(&self.change),
            "the runner never landed the change: {ran}"
        );
        let text = std::fs::read_to_string(&events).unwrap();
        let mut by_sid: BTreeMap<String, Traced> = BTreeMap::new();
        for event in text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        {
            let sid = event["sid"].as_str().unwrap_or_default().to_owned();
            let process = by_sid.entry(sid).or_insert_with(|| Traced {
                argv: String::new(),
                lazy: true,
                fetch_wrote_graph: false,
            });
            match event["event"].as_str() {
                Some("start") => {
                    let words: Vec<&str> = event["argv"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    process.argv = words.join(" ");
                }
                Some("def_param") if event["param"] == "GIT_NO_LAZY_FETCH" => {
                    process.lazy = event["value"] != "1";
                }
                Some("region_enter")
                    if event["category"] == "fetch" && event["label"] == "write-commit-graph" =>
                {
                    process.fetch_wrote_graph = true;
                }
                _ => {}
            }
        }
        by_sid.into_values().collect()
    }

    /// Whether the store still lacks the commit gc pruned.
    fn pruned_stays_pruned(&self) -> bool {
        !holds(&self.test_box, &self.executor, &self.pruned)
    }
}

/// The command lines of the processes in `processes` that may fetch lazily and that
/// `matching` holds for.
fn lazy(processes: &[Traced], matching: impl Fn(&Traced) -> bool) -> Vec<&str> {
    processes
        .iter()
        .filter(|process| process.lazy && matching(process))
        .map(|process| process.argv.as_str())
        .collect()
}

#[test]
fn a_runner_pass_never_fetches_back_a_commit_its_store_pruned() {
    // GIVEN a blob-less runner store that writes the commit-graph on fetch, whose graph names a
    // commit gc pruned from it, and runs no auto maintenance; AND a change in line, whose
    // records the runner fetches with their blobs
    let runner = a_runner_whose_graph_names_a_pruned_commit(&[("maintenance.auto", "false")]);

    // WHEN the runner makes a pass
    let processes = runner.traced_pass();

    // THEN a Git that may fetch lazily fetched the records, and none wrote the commit-graph
    let fetchers = lazy(&processes, |process| {
        process.argv.contains(" fetch ") && process.argv.contains("--no-filter")
    });
    assert!(
        !fetchers.is_empty(),
        "no fetch that may fetch lazily ran, so nothing was tested"
    );
    let graph_writers = lazy(&processes, |process| process.fetch_wrote_graph);
    assert!(graph_writers.is_empty(), "{}", graph_writers.join("\n"));
    // AND the commit gc pruned stays pruned
    assert!(
        runner.pruned_stays_pruned(),
        "the runner fetched back a commit its store had pruned"
    );
}

#[test]
fn a_fetch_git_starts_for_a_runner_runs_no_auto_maintenance() {
    // GIVEN such a store whose auto maintenance runs after each command that asks for it, in
    // the foreground, and writes the commit-graph each time
    let runner = a_runner_whose_graph_names_a_pruned_commit(&[
        ("maintenance.auto", "true"),
        ("maintenance.autoDetach", "false"),
        ("maintenance.gc.enabled", "false"),
        ("maintenance.commit-graph.enabled", "true"),
        ("maintenance.commit-graph.auto", "-1"),
    ]);

    // WHEN the runner makes a pass, and fetches the change's records with their blobs
    let processes = runner.traced_pass();

    // THEN Git started a fetch of its own for the delta base the store lacked (bay names the
    // store with `-C` or `--git-dir` after the program, which is the box's own path to Git; a
    // fetch Git starts names neither)
    let by_bay = |process: &Traced| {
        process
            .argv
            .split(' ')
            .nth(1)
            .is_some_and(|word| word == "-C" || word.starts_with("--git-dir="))
    };
    let gits_own = lazy(&processes, |process| {
        process.argv.contains(" fetch ") && !by_bay(process)
    });
    let fetches: Vec<&str> = processes
        .iter()
        .filter(|process| process.argv.contains(" fetch "))
        .map(|process| process.argv.as_str())
        .collect();
    assert!(
        !gits_own.is_empty(),
        "Git fetched nothing of its own, so nothing was tested; the fetches:\n{}",
        fetches.join("\n")
    );
    // AND every fetch bay ran said `--no-auto-maintenance`
    let unsaid: Vec<&str> = processes
        .iter()
        .filter(|process| {
            by_bay(process)
                && process.argv.contains(" fetch ")
                && !process.argv.contains("--no-auto-maintenance")
        })
        .map(|process| process.argv.as_str())
        .collect();
    assert!(unsaid.is_empty(), "{}", unsaid.join("\n"));
    // AND no Git that may fetch lazily ran maintenance or wrote the commit-graph
    let maintainers = lazy(&processes, |process| {
        process.argv.contains(" maintenance ")
            || process.argv.contains(" commit-graph write")
            || process.fetch_wrote_graph
    });
    assert!(maintainers.is_empty(), "{}", maintainers.join("\n"));
    // AND the commit gc pruned stays pruned
    assert!(
        runner.pruned_stays_pruned(),
        "the runner fetched back a commit its store had pruned"
    );
}
