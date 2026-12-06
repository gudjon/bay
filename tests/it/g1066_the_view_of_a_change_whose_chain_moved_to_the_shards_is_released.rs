//! G1066 (a fleet finding, 2026-12-06: on one machine, 34 views of ended changes in two stores
//! outlived every `bay start`). Once a runner moved a change's chain into the shard index, the
//! agent's store forgot the chain (G921), and a start found no change for the view, so it never
//! judged the view. A start now reads a moved chain from the shard that keeps it. The record the
//! shard keeps is the retention cut's, which names no draft and no end, so a store without the
//! cut's head reads them elsewhere: a landed change's draft and end from the commit its landed
//! marker names, an abandoned change's end from the shard commit that wrote its chain, never from
//! the shard's tip, which each later move makes newer; a store that holds the head reads the
//! drafts from it. The view of a landed change that holds nothing newer goes at once; one that
//! holds work is saved and freed once due (G784), however new its shard.
//!
//! Guards to mutate: in `src/start.rs`, `ended_view` answering `None` for a chain it does not
//! find (every view stays); `ended_view` answering `None` when the drafts of a moved chain
//! cannot be read (the first test's views stay); `moved_end` reading the marker's commit instead
//! of its `Revision-Id` (the fifth test's view stays: its `HEAD` is its author's commit, which
//! only the draft's tree and message match; a view at bay's own draft goes by G769 all the same);
//! `moved_end` taking the shard's tip
//! as a landed change's end (the third test's view stays), or as an abandoned change's end (the
//! fourth test's view stays); in `src/compact.rs`, `kept_chain` answering `None` (every view
//! stays).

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

/// The head the shard in `repo` names for change `id`, and whether the store holds it.
fn kept_head(test_box: &TestBox, repo: &Path, id: &str) -> (String, bool) {
    let opened = bay::repo::Repo::open(repo).unwrap();
    let head = bay::compact::kept_chain(&opened.git, id)
        .unwrap()
        .unwrap()
        .head;
    let present = test_box
        .git(repo)
        .args(["cat-file", "-e", &head])
        .output()
        .unwrap();
    (head, present.status.success())
}

/// A commit dated a month on, on the host's shard that keeps the chain of `id`, as a later move
/// into that shard writes: the shard's tip is then newer than the change's end. It changes no
/// entry of the shard.
fn later_move(test_box: &TestBox, (host, repo): (&Path, &Path), id: &str) {
    let opened = bay::repo::Repo::open(repo).unwrap();
    let tip = bay::compact::kept_chain(&opened.git, id)
        .unwrap()
        .unwrap()
        .index;
    let refs = test_box.git_bare(
        host,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            "refs/bay/landed-index/",
        ],
    );
    let shard = refs
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{tip} ")))
        .unwrap_or_else(|| panic!("no shard on the host is at {tip}: {refs}"))
        .to_owned();
    let month_on = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 30 * 86_400;
    let date = format!("{month_on} +0000");
    let made = test_box
        .git(test_box.path())
        .arg(format!("--git-dir={}", host.display()))
        .args([
            "commit-tree",
            &format!("{tip}^{{tree}}"),
            "-p",
            &tip,
            "-m",
            "a later move",
        ])
        .env("GIT_AUTHOR_NAME", "runner")
        .env("GIT_AUTHOR_EMAIL", "runner@example.invalid")
        .env("GIT_COMMITTER_NAME", "runner")
        .env("GIT_COMMITTER_EMAIL", "runner@example.invalid")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let later = String::from_utf8(made.stdout).unwrap().trim().to_owned();
    test_box.git_bare(host, &["update-ref", &shard, &later, &tip]);
}

/// The paths of the work saved for change `id` under bay's local ref in `repo` (G784).
fn saved(test_box: &TestBox, repo: &Path, id: &str) -> Vec<String> {
    let saved = test_box.git_ok(
        repo,
        &[
            "ls-tree",
            "-r",
            "--name-only",
            &format!("refs/bay/view-kept/{id}"),
        ],
    );
    saved.lines().map(str::to_owned).collect()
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
    // AND, after its landing, work no draft holds in one view
    std::fs::write(kept_view.join("src/notes.txt"), "mine\n").unwrap();
    // AND both chains moved into the shards, and the agent's store forgot them
    moved(&test_box, at, &[done.as_str(), kept.as_str()]);
    // AND the store lacks the head each shard names: a runner wrote it, the retention cut that
    // cleared the record's drafts, and the store never read it
    for id in [&done, &kept] {
        let (head, present) = kept_head(&test_box, &repo, id);
        assert!(!present, "the store holds {head}, the head of {id}");
    }
    assert_eq!(on_disk(&done_view), (true, true));
    assert_eq!(on_disk(&kept_view), (true, true));

    // WHEN the next change starts, which releases the views of ended changes
    let next = test_box.bay_ok(&repo, &["start", "MOVED-NEXT", "--paths", "src/"]);

    // THEN the view that holds nothing newer than the draft its landed marker names is gone, and
    // its journal with it
    assert_eq!(on_disk(&done_view), (false, false), "{next}");
    // AND the view that holds work stays, with its work
    assert_eq!(on_disk(&kept_view), (true, true), "{next}");
    assert!(kept_view.join("src/notes.txt").exists(), "{next}");
}

#[test]
fn a_store_that_holds_a_moved_chains_head_judges_its_view_from_that_head() {
    let test_box = TestBox::new();
    let (host, repo, runner, keys) = host(&test_box, "[retention]\nref_budget = 1\n");
    let at = (host.as_path(), repo.as_path(), runner.as_path());
    // GIVEN a landed change whose chain moved into the shards, which the store forgot
    let (done, done_view) = started(&test_box, &repo, "HEAD-1");
    landed(&test_box, at, &keys, (done.as_str(), done_view.as_path()));
    moved(&test_box, at, &[done.as_str()]);
    // AND the store holds the head the shard names, as a store does that read the chain between
    // its retention cut and its move
    let (head, present) = kept_head(&test_box, &repo, &done);
    assert!(!present, "the store holds {head}");
    test_box.git_ok(&repo, &["fetch", "-q", host.to_str().unwrap(), &head]);
    assert!(
        kept_head(&test_box, &repo, &done).1,
        "the store lacks {head}"
    );
    assert_eq!(on_disk(&done_view), (true, true));

    // WHEN the next change starts
    let next = test_box.bay_ok(&repo, &["start", "HEAD-NEXT", "--paths", "src/"]);

    // THEN the view is judged from the drafts that head names, holds nothing newer, and goes
    assert_eq!(on_disk(&done_view), (false, false), "{next}");
}

#[test]
fn a_moved_landed_views_work_is_saved_and_freed_once_due_however_new_its_shard() {
    let test_box = TestBox::new();
    // GIVEN no retention window, so the view of an ended change that holds work is due at once
    let (host, repo, runner, keys) = host(&test_box, "[retention]\nwindow_s = 0\nref_budget = 1\n");
    let at = (host.as_path(), repo.as_path(), runner.as_path());
    // AND a landed change whose view holds work no draft holds
    let (done, view) = started(&test_box, &repo, "DUE-1");
    landed(&test_box, at, &keys, (done.as_str(), view.as_path()));
    std::fs::write(view.join("src/notes.txt"), "mine\n").unwrap();
    // AND its chain moved into the shards, and the store lacks the head the shard names
    moved(&test_box, at, &[done.as_str()]);
    let (head, present) = kept_head(&test_box, &repo, &done);
    assert!(!present, "the store holds {head}");
    // AND a later move made the shard's tip a month newer than the landing
    later_move(&test_box, (&host, &repo), &done);
    assert_eq!(on_disk(&view), (true, true));

    // WHEN the next change starts
    let next = test_box.bay_ok(&repo, &["start", "DUE-NEXT", "--paths", "src/"]);

    // THEN the view's work is saved under bay's local ref, and the view goes
    assert_eq!(on_disk(&view), (false, false), "{next}");
    let kept = saved(&test_box, &repo, &done);
    assert!(kept.iter().any(|path| path == "src/notes.txt"), "{kept:?}");
}

#[test]
fn a_moved_abandoned_views_work_is_saved_and_freed_once_due_however_new_its_shard() {
    let test_box = TestBox::new();
    let (host, repo, runner, _keys) =
        host(&test_box, "[retention]\nwindow_s = 0\nref_budget = 1\n");
    let at = (host.as_path(), repo.as_path(), runner.as_path());
    // GIVEN a change submitted and then abandoned, whose view holds the file it was started for
    let (gone, view) = started(&test_box, &repo, "GONE-1");
    let (code, submitted) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{submitted}");
    test_box.bay_ok(&repo, &["abandon", &gone, "--why", "not needed"]);
    // AND its chain moved into the shards, and the store lacks the head the shard names
    moved(&test_box, at, &[gone.as_str()]);
    let (head, present) = kept_head(&test_box, &repo, &gone);
    assert!(!present, "the store holds {head}");
    // AND a later move made the shard's tip a month newer than the move that wrote the chain
    later_move(&test_box, (&host, &repo), &gone);
    assert_eq!(on_disk(&view), (true, true));

    // WHEN the next change starts
    let next = test_box.bay_ok(&repo, &["start", "GONE-NEXT", "--paths", "src/"]);

    // THEN the view's work is saved under bay's local ref, and the view goes
    assert_eq!(on_disk(&view), (false, false), "{next}");
    let kept = saved(&test_box, &repo, &gone);
    let file = format!("src/{gone}.rs");
    assert!(kept.iter().any(|path| *path == file), "{kept:?}");
}

/// Agents commit in their views before they submit (G97), so a landed view's `HEAD` is its
/// author's commit, which no draft names: only its tree and message match the draft that landed,
/// the `Revision-Id` of the commit the landed marker names. Judged against that commit instead,
/// whose message bay wrote, the view would hold something newer and stay.
#[test]
fn a_moved_landed_view_its_author_committed_in_goes_at_once() {
    let test_box = TestBox::new();
    let (host, repo, runner, keys) = host(&test_box, "[retention]\nref_budget = 1\n");
    let at = (host.as_path(), repo.as_path(), runner.as_path());
    // GIVEN a landed change whose author committed in its view before submitting
    let (done, view) = started(&test_box, &repo, "OWN-1");
    test_box.git_ok(&view, &["add", "--all", "--sparse"]);
    test_box.git_ok(&view, &["commit", "-q", "-m", "the author's own commit"]);
    landed(&test_box, at, &keys, (done.as_str(), view.as_path()));
    // AND its chain moved into the shards, and the store lacks the head the shard names
    moved(&test_box, at, &[done.as_str()]);
    let (head, present) = kept_head(&test_box, &repo, &done);
    assert!(!present, "the store holds {head}");
    assert_eq!(on_disk(&view), (true, true));

    // WHEN the next change starts
    let next = test_box.bay_ok(&repo, &["start", "OWN-NEXT", "--paths", "src/"]);

    // THEN the view, whose files and message are the draft that landed, goes at once
    assert_eq!(on_disk(&view), (false, false), "{next}");
}
