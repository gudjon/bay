//! G1070 (K2, a fleet ask 2026-12-06: a producer that makes its edits as commits had no
//! checkout to save from, so it opened a change, copied each commit into the change's view and
//! merged it). `bay save <intent> --commit <commit>` lands the edits one commit makes on its one
//! parent, which stands on main's history, merged onto main's tip. No checkout is read or moved
//! and no view is made: the change is viewless, and any land of it, `bay merge --wait <change>`
//! from any checkout too, lands its newest draft. `--no-wait` answers once the change is in line.
//! The intent's open change takes a newer commit as its next draft. A merge commit, a parent off
//! main's history, paths that do not cover the commit's files and a conflict with main are
//! refused before anything is made.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/start.rs` `new_view`, the `record.viewless` that skips the view: drop it and the first
//!   case finds a view of the change.
//! - `src/publish.rs` `drafted`, its viewless branch: drop it and the first case is refused (no
//!   view to freeze the draft from).
//! - `src/save.rs` `save_commit`, the `next_draft` of an adopted change: give `None` instead and
//!   the second case lands the first commit's edit, not the second's.
//! - `src/save.rs` `commit_on_main`, the parent's ancestor check: drop it and the third case's
//!   commit off main is not refused.

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::{TestBox, check_files, passing_result, result_json, unchecked_files};

const SEED: &[(&str, &str)] = &[
    ("src/a.rs", "fn a() {}\n"),
    ("src/b.rs", "fn b() {}\n"),
    ("src/x.rs", "one\ntwo\n"),
];

/// A trunk with [`SEED`] and no checks. Returns (box, main checkout, remote).
fn trunk() -> (TestBox, PathBuf, PathBuf) {
    trunk_with(&unchecked_files())
}

/// A trunk with [`SEED`] and one check that covers every file: a submit of a change waits in
/// line for it (G657).
fn checked_trunk() -> (TestBox, PathBuf, PathBuf) {
    trunk_with(&check_files("true", &passing_result(1), 1, 60))
}

fn trunk_with(check: &[(String, String)]) -> (TestBox, PathBuf, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(&repo, SEED, check);
    (test_box, repo, remote)
}

fn write(dir: &Path, path: &str, text: &str) {
    let full = dir.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, text).unwrap();
}

/// A linked worktree of `repo`, detached at `at`: the producer's own place, which bay never
/// reads.
fn producer(test_box: &TestBox, repo: &Path, name: &str, at: &str) -> PathBuf {
    let place = test_box.path().join(name);
    test_box.git_ok(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            place.to_str().unwrap(),
            at,
        ],
    );
    place
}

/// Writes `path` in `place` and commits it there. Returns the commit.
fn commit(test_box: &TestBox, place: &Path, path: &str, text: &str) -> String {
    write(place, path, text);
    test_box.git_ok(place, &["add", path]);
    test_box.git_ok(place, &["commit", "-q", "-m", &format!("write {path}")]);
    test_box.git_ok(place, &["rev-parse", "HEAD"])
}

/// Whether any folder under this box's views of `repo` is named `id`.
fn has_view(test_box: &TestBox, repo: &Path, id: &str) -> bool {
    fn walk(dir: &Path, id: &str, depth: usize) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let path = entry.path();
            path.is_dir() && (entry.file_name() == id || (depth > 0 && walk(&path, id, depth - 1)))
        })
    }
    walk(&test_box.views_dir(repo), id, 3)
}

/// The change record of `id` as this repository holds it.
fn change_record(test_box: &TestBox, repo: &Path, id: &str) -> serde_json::Value {
    let record = test_box.git_ok(
        repo,
        &[
            "cat-file",
            "blob",
            &format!("refs/bay/changes/{id}:change.json"),
        ],
    );
    serde_json::from_str(&record).unwrap()
}

fn status(test_box: &TestBox, dir: &Path) -> String {
    test_box.git_ok(dir, &["status", "--porcelain", "--untracked-files=all"])
}

#[test]
fn a_commit_lands_with_no_view_and_no_checkout_moved() {
    // GIVEN a commit made in a producer's own worktree, on main's tip
    let (test_box, repo, remote) = trunk();
    let before = test_box.git_bare(&remote, &["rev-parse", "main"]);
    let place = producer(&test_box, &repo, "producer", &before);
    let made = commit(&test_box, &place, "src/a.rs", "fn a() { 1 }\n");

    // WHEN it is saved by its id, from the main checkout
    let (code, saved) = result_json(
        test_box
            .bay(&repo)
            .args(["save", "CARD-1", "--commit", &made]),
    );

    // THEN main holds its edits, as one new commit on the old tip
    assert_eq!(code, 0, "{saved}");
    assert_eq!(saved["decision"], "merged", "{saved}");
    assert_eq!(
        saved["detail"]["saved"],
        serde_json::json!(["src/a.rs"]),
        "{saved}"
    );
    assert_eq!(saved["detail"]["saved_commit"], made.as_str(), "{saved}");
    let tip = test_box.git_bare(&remote, &["rev-parse", "main"]);
    // A result prints the `landed` key as `merged` (0.3.5).
    assert_eq!(saved["detail"]["merged"], tip.as_str(), "{saved}");
    assert_eq!(test_box.git_bare(&remote, &["rev-parse", "main^"]), before);
    assert_eq!(
        test_box.git_bare(&remote, &["show", "main:src/a.rs"]),
        "fn a() { 1 }"
    );
    let id = saved["change"].as_str().unwrap().to_owned();
    assert_eq!(test_box.trunk_change_ids(&remote)[0], id);

    // AND no view was made, and neither checkout moved
    assert!(
        !has_view(&test_box, &repo, &id),
        "a save of a commit makes no view"
    );
    assert_eq!(test_box.git_ok(&repo, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        status(&test_box, &repo),
        "",
        "the main checkout is as it was"
    );
    assert_eq!(test_box.git_ok(&place, &["rev-parse", "HEAD"]), made);
    assert_eq!(
        status(&test_box, &place),
        "",
        "the producer's worktree is as it was"
    );

    // AND a second save of the same commit lands nothing
    let (code, again) = result_json(
        test_box
            .bay(&place)
            .args(["save", "CARD-1", "--commit", &made]),
    );
    assert_eq!(code, 0, "{again}");
    assert_eq!(again["decision"], "ok", "{again}");
    assert_eq!(again["state"], "no_effect", "{again}");
    assert_eq!(
        again["detail"]["why"], "nothing to save: main already holds the commit's edits",
        "{again}"
    );
    assert_eq!(test_box.git_bare(&remote, &["rev-parse", "main"]), tip);
}

#[test]
fn no_wait_answers_in_line_and_a_newer_commit_is_the_next_draft() {
    // GIVEN a commit a check covers, saved with --no-wait from the producer's worktree
    let (test_box, repo, remote) = checked_trunk();
    let before = test_box.git_bare(&remote, &["rev-parse", "main"]);
    let place = producer(&test_box, &repo, "producer", &before);
    let first = commit(&test_box, &place, "src/a.rs", "fn a() { 1 }\n");
    let (code, queued) =
        result_json(
            test_box
                .bay(&place)
                .args(["save", "CARD-2", "--commit", &first, "--no-wait"]),
        );
    assert_eq!(code, 0, "{queued}");
    assert_eq!(queued["decision"], "queued", "{queued}");
    let id = queued["change"].as_str().unwrap().to_owned();
    assert_eq!(queued["detail"]["change"], id.as_str(), "{queued}");
    assert_eq!(
        queued["detail"]["merged"],
        serde_json::Value::Null,
        "{queued}"
    );
    assert_eq!(change_record(&test_box, &repo, &id)["viewless"], true);
    assert_eq!(test_box.git_bare(&remote, &["rev-parse", "main"]), before);

    // WHEN a newer commit on main's history is saved under the same intent, still in line
    test_box.git_ok(&place, &["checkout", "-q", "--detach", &before]);
    let second = commit(&test_box, &place, "src/a.rs", "fn a() { 2 }\n");
    let (code, next) = result_json(test_box.bay(&place).args([
        "save",
        "CARD-2",
        "--commit",
        &second,
        "--no-wait",
    ]));
    assert_eq!(code, 0, "{next}");
    assert_eq!(next["decision"], "queued", "{next}");
    assert_eq!(
        next["change"],
        id.as_str(),
        "the intent's change takes it: {next}"
    );

    // THEN a wait from the main checkout, by the change's id, lands the newer draft
    let (code, landed) = result_json(test_box.bay(&repo).args(["merge", "--wait", &id]));
    assert_eq!(code, 0, "{landed}");
    assert_eq!(landed["decision"], "merged", "{landed}");
    assert_eq!(
        test_box.git_bare(&remote, &["show", "main:src/a.rs"]),
        "fn a() { 2 }"
    );
    assert_eq!(test_box.git_bare(&remote, &["rev-parse", "main^"]), before);
    assert!(!has_view(&test_box, &repo, &id), "no land made a view");
    assert_eq!(test_box.git_ok(&repo, &["rev-parse", "HEAD"]), before);
}

#[test]
fn a_commit_bay_cannot_land_as_it_is_is_refused_before_anything_is_made() {
    let (test_box, repo, remote) = trunk();
    let before = test_box.git_bare(&remote, &["rev-parse", "main"]);
    let place = producer(&test_box, &repo, "producer", &before);
    let changes = |test_box: &TestBox| {
        test_box.git_bare(
            &remote,
            &["for-each-ref", "--format=%(refname)", "refs/bay/changes/"],
        )
    };

    // A merge commit: two parents.
    let side = commit(&test_box, &place, "src/b.rs", "fn b() { 1 }\n");
    let tree = test_box.git_ok(&place, &["rev-parse", "HEAD^{tree}"]);
    let merge = test_box.git_ok(
        &place,
        &[
            "commit-tree",
            &tree,
            "-p",
            &before,
            "-p",
            &side,
            "-m",
            "a merge",
        ],
    );
    let (code, refused) = result_json(
        test_box
            .bay(&repo)
            .args(["save", "CARD-M", "--commit", &merge]),
    );
    assert_eq!(code, 20, "{refused}");
    assert!(
        refused["detail"]
            .as_str()
            .unwrap()
            .contains("has 2 parents"),
        "{refused}"
    );

    // A commit whose parent is off main's history.
    let off = commit(&test_box, &place, "src/b.rs", "fn b() { 2 }\n");
    let (code, refused) = result_json(
        test_box
            .bay(&repo)
            .args(["save", "CARD-O", "--commit", &off]),
    );
    assert_eq!(code, 20, "{refused}");
    assert!(
        refused["detail"]
            .as_str()
            .unwrap()
            .contains("is not on the history of main"),
        "{refused}"
    );

    // Paths that do not cover the commit's files.
    let (code, refused) = result_json(
        test_box
            .bay(&repo)
            .args(["save", "CARD-P", "--commit", &side, "--paths", "docs/"]),
    );
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "PATHS_UNDECLARED", "{refused}");
    assert_eq!(
        refused["detail"]["uncovered"],
        serde_json::json!(["src/b.rs"]),
        "{refused}"
    );

    // A commit that changes no file.
    let empty = test_box.git_ok(
        &place,
        &[
            "commit-tree",
            &format!("{before}^{{tree}}"),
            "-p",
            &before,
            "-m",
            "nothing",
        ],
    );
    let (code, nothing) = result_json(
        test_box
            .bay(&repo)
            .args(["save", "CARD-E", "--commit", &empty]),
    );
    assert_eq!(code, 0, "{nothing}");
    assert_eq!(nothing["decision"], "ok", "{nothing}");
    assert_eq!(
        nothing["detail"]["why"], "nothing to save: the commit changes no file",
        "{nothing}"
    );
    assert_eq!(changes(&test_box), "", "no refusal made a change");

    // --no-wait is for --commit only.
    let out = test_box
        .bay(&repo)
        .args(["save", "CARD-N", "--no-wait"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--commit"));
}

#[test]
fn a_commit_that_conflicts_with_main_is_refused_and_makes_no_change() {
    let (test_box, repo, remote) = trunk();
    let before = test_box.git_bare(&remote, &["rev-parse", "main"]);
    let place = producer(&test_box, &repo, "producer", &before);
    let changes = |test_box: &TestBox| {
        test_box.git_bare(
            &remote,
            &["for-each-ref", "--format=%(refname)", "refs/bay/changes/"],
        )
    };

    // GIVEN main's tip changed src/x.rs since the producer's commit stood on it
    let started = test_box.bay_ok(&repo, &["start", "CARD-MAIN", "--paths", "src/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    write(&view, "src/x.rs", "one\nthree\n");
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    let made = changes(&test_box);
    test_box.git_ok(&place, &["checkout", "-q", "--detach", &before]);
    let clash = commit(&test_box, &place, "src/x.rs", "one\nfour\n");

    // WHEN a commit that changes the same line is saved
    let (code, refused) = result_json(
        test_box
            .bay(&repo)
            .args(["save", "CARD-C", "--commit", &clash]),
    );

    // THEN it is refused, and no change was made for it
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    assert_eq!(changes(&test_box), made, "the conflict made no change");
}
