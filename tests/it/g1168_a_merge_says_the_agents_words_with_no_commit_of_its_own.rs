//! G1168 (a fleet finding, 2026-12-13): a merge says the agent's words with no commit of its own.
//!
//! An agent committed its change's edits in its view so that main's commit said what it did
//! (G344), under a seat identity it named with `git -c user.name=...`. An agent's permission
//! check refuses that form, so each landing waited for a person to type the commit; after a
//! refresh the agent also had to amend bay's `checkpoint` commit. `bay merge --message <text>`
//! commits the view's edits with those words itself, as bay, so no `git commit` is needed: main's
//! commit is titled by their first line, as by an agent's own commit's, and they win over a
//! commit's own words in the view. A later `merge` with no words keeps them.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/change.rs` `commit_said`: return at once (main's title is the intent).
//! - `src/publish.rs` `freeze`: skip `commit_said` (the same).
//! - `src/main.rs` `Command::Merge`: land `Draft::View` whatever `--message` says (the same).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use support::{TestBox, result_json, unchecked_files};

/// A started change with one edit in its view: the box, the repository, its remote, the change
/// and its view.
fn edited() -> (TestBox, PathBuf, PathBuf, String, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let started = test_box.bay_ok(&repo, &["start", "speed up the parser", "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/a.rs"), "fn a() { 1 }\n").unwrap();
    (test_box, repo, remote, id, view)
}

/// Main's message on the remote.
fn main_message(test_box: &TestBox, remote: &std::path::Path) -> String {
    test_box.git_bare(remote, &["log", "-1", "--format=%B", "main"])
}

#[test]
fn a_merge_with_a_message_lands_the_views_edits_with_those_words_and_no_commit() {
    let (test_box, _repo, remote, id, view) = edited();
    let words = "Speed up the parser\n\nThe tokenizer no longer copies each line.\n\n\
                 Open: benchmark it on the large corpus";
    let (code, merged) =
        result_json(
            test_box
                .bay(&view)
                .args(["merge", "--message", words, "--wait"]),
        );
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");

    let message = main_message(&test_box, &remote);
    assert!(
        message.starts_with(&format!("Speed up the parser: change {id}\n\n")),
        "{message}"
    );
    assert!(
        message.contains("\n\nThe tokenizer no longer copies each line.\n\n"),
        "{message}"
    );
    assert!(
        message.contains("Open: benchmark it on the large corpus"),
        "{message}"
    );
    assert_eq!(
        test_box.git_bare(&remote, &["show", "main:src/a.rs"]),
        "fn a() { 1 }"
    );
}

#[test]
fn a_message_wins_over_the_words_of_a_commit_in_the_view() {
    let (test_box, _repo, remote, id, view) = edited();
    test_box.git_ok(&view, &["add", "-A"]);
    test_box.git_ok(&view, &["commit", "-q", "-m", "first words"]);
    let (code, merged) =
        result_json(
            test_box
                .bay(&view)
                .args(["merge", "-m", "Better words", "--wait"]),
        );
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");
    let message = main_message(&test_box, &remote);
    assert!(
        message.starts_with(&format!("Better words: change {id}\n\n")),
        "{message}"
    );
    assert!(!message.contains("first words"), "{message}");
}

#[test]
fn a_later_merge_with_no_message_keeps_the_words() {
    let (test_box, _repo, remote, id, view) = edited();
    let (code, submitted) =
        result_json(
            test_box
                .bay(&view)
                .args(["merge", "--message", "Kept words"]),
        );
    assert!(code == 0 || code == 10, "{submitted}");
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", &id, "--wait"]));
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");
    let message = main_message(&test_box, &remote);
    assert!(
        message.starts_with(&format!("Kept words: change {id}\n\n")),
        "{message}"
    );
}

#[test]
fn an_empty_message_is_a_usage_error() {
    let (test_box, _repo, _remote, _id, view) = edited();
    let output = test_box
        .bay(&view)
        .args(["merge", "--message", ""])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}
