//! G1416 (seen 2026-12-31: a script's `git fetch +refs/notes/bay/*` in a clone that merges came
//! between a record's write and its push, and put the remote's older copy over it. The push went
//! through, the next records grew from the older copy, and from then on each merge of that clone
//! failed as a collision with another runner). A clone that finds on the remote notes it wrote
//! itself goes back to them and puts the records written since on top. Notes that another clone
//! wrote under the same name are still a collision.
//!
//! Guard to mutate: in `src/publish.rs` `push_evidence`, the call of `evidence::put_back` (the
//! first test), and in `src/evidence.rs` `put_back`, the call of `wrote` (the second).

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

const NOTES: &str = "refs/notes/bay/evidence/";

/// A repository where one change merged, its notes ref, and the ref's commit before that merge.
fn merged_once(test_box: &TestBox) -> (PathBuf, String, String) {
    let repo = test_box.repo_any("repo");
    let check = check_files("", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &check);
    merge(test_box, &repo, "one");
    let name = test_box.git_ok(&repo, &["for-each-ref", "--format=%(refname)", NOTES]);
    let name = name.trim().to_owned();
    let before = tip(test_box, &repo, &name);
    merge(test_box, &repo, "two");
    assert_ne!(tip(test_box, &repo, &name), before, "no record was written");
    (repo, name, before)
}

fn tip(test_box: &TestBox, repo: &Path, name: &str) -> String {
    test_box
        .git_ok(repo, &["rev-parse", name])
        .trim()
        .to_owned()
}

/// Merges a change that adds the file `<word>.rs`; returns the answer.
fn try_merge(test_box: &TestBox, repo: &Path, word: &str) -> serde_json::Value {
    let (_, view) = test_box.start_and_edit(repo);
    std::fs::write(view.join(format!("src/{word}.rs")), format!("// {word}\n")).unwrap();
    result_json(test_box.bay(&view).args(["merge", "--wait"])).1
}

fn merge(test_box: &TestBox, repo: &Path, word: &str) {
    let merged = try_merge(test_box, repo, word);
    assert_eq!(merged["decision"], "merged", "{merged}");
}

#[test]
fn a_clone_whose_evidence_was_wound_back_puts_it_back() {
    // GIVEN a clone whose own notes another program wound back to an older copy
    let test_box = TestBox::new();
    let (repo, name, before) = merged_once(&test_box);
    let pushed = tip(&test_box, &repo, &name);
    let why = "fetch -q origin +refs/notes/bay/*:refs/notes/bay/*: forced-update";
    test_box.git_ok(&repo, &["update-ref", "-m", why, &name, &before]);

    // WHEN it merges the next change
    merge(&test_box, &repo, "three");

    // THEN the remote holds the records from before and after, on one line
    let remote = test_box.path().join("repo-remote.git");
    let now = tip(&test_box, &repo, &name);
    assert_eq!(
        test_box.git_bare(&remote, &["rev-parse", &name]).trim(),
        now
    );
    test_box.git_ok(&repo, &["merge-base", "--is-ancestor", &pushed, &now]);
    let main = "refs/remotes/origin/main";
    for commit in [main.to_owned(), format!("{main}~1"), format!("{main}~2")] {
        let tree = test_box.git_ok(&repo, &["rev-parse", &format!("{commit}^{{tree}}")]);
        let show = ["notes", &format!("--ref={name}"), "show", tree.trim()];
        assert!(test_box.git_ok(&repo, &show).contains("\"pass\""));
    }
}

#[test]
fn notes_another_clone_wrote_under_the_same_name_are_still_a_collision() {
    // GIVEN a clone whose notes were wound back, and no log that says it wrote the newer ones
    let test_box = TestBox::new();
    let (repo, name, before) = merged_once(&test_box);
    test_box.git_ok(&repo, &["update-ref", "-d", &name]);
    test_box.git_ok(
        &repo,
        &[
            "update-ref",
            "--create-reflog",
            "-m",
            "fetch",
            &name,
            &before,
        ],
    );

    // WHEN it merges the next change
    let failed = try_merge(&test_box, &repo, "three");

    // THEN the merge names the collision, and the remote's notes stand
    assert_eq!(failed["decision"], "failed", "{failed}");
    assert!(
        failed.to_string().contains("collides with another runner"),
        "{failed}"
    );
}
