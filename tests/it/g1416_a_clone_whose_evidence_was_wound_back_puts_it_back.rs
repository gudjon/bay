//! G1416 (seen 2026-12-31: a script's `git fetch +refs/notes/bay/*` in a clone that merges came
//! between a record's write and its push, and put the remote's older copy over it. The push went
//! through, the next records grew from the older copy, and from then on each merge of that clone
//! failed as a collision with another runner). A clone that finds on the remote notes it wrote
//! itself goes back to them and puts the records written since on top. Notes that another clone
//! wrote under the same name are still a collision.
//!
//! Guards to mutate: in `src/publish.rs` `push_evidence`, the call of `evidence::put_back` (the
//! first test); in `src/evidence.rs` `put_back`, the call of `wrote` (the second) and the ref the
//! notes are built on (the fourth); in `join`, the call of `free_id` (the third); in
//! `src/outside.rs` `refresh_own`, the call of `put_back` (the third); in `push_evidence`,
//! what a second refusal answers (the fifth); and in `push_written`, the call of
//! `evidence::restore` (the last).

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

/// Winds the notes back to `before` and writes there, as a rerun that counted its records on the
/// older copy does, a record under an id that is on the remote. Returns the tree and the id.
fn rerun_on_the_older_copy(
    test_box: &TestBox,
    (repo, name, before): (&Path, &str, &str),
    signature: Option<&str>,
) -> (String, String) {
    let main = "refs/remotes/origin/main^{tree}";
    let tree = tip(test_box, repo, main);
    let notes = format!("--ref={name}");
    let held = test_box.git_ok(repo, &["notes", &notes, "show", &tree]);
    let mut records: serde_json::Value = serde_json::from_str(&held).unwrap();
    let id = records[0]["id"].as_str().unwrap().to_owned();
    records[0]["why"] = "the rerun".into();
    if let Some(signature) = signature {
        records[0]["signature"] = signature.into();
    }
    let mut retry = records[0].clone();
    retry["id"] = format!("{id}-rerun-1").into();
    retry["retry_of"] = id.clone().into();
    let one = serde_json::json!([records[0], retry]).to_string();
    test_box.git_ok(repo, &["update-ref", "-m", "fetch", name, before]);
    test_box.git_ok(repo, &["notes", &notes, "add", "-f", "-m", &one, &tree]);
    (tree, id)
}

const RUNNING: [&str; 8] = [
    "evidence",
    "record",
    "--kind",
    "running",
    "--environment",
    "place",
    "--verdict",
    "pass",
];

fn record_running(test_box: &TestBox, repo: &Path) -> (i32, serde_json::Value) {
    let commit = tip(test_box, repo, "refs/remotes/origin/main");
    result_json(test_box.bay(repo).args(RUNNING).args(["--commit", &commit]))
}

#[test]
fn a_rerun_under_an_id_the_remote_holds_keeps_both_records() {
    // GIVEN notes that were wound back, and a rerun there that took a pushed record's id
    let test_box = TestBox::new();
    let (repo, name, before) = merged_once(&test_box);
    let (tree, id) = rerun_on_the_older_copy(&test_box, (&repo, &name, &before), None);

    // WHEN the clone records one more
    let (code, recorded) = record_running(&test_box, &repo);

    // THEN it is pushed, the remote holds both runs, each under an id of its own, and the
    // rerun's retry names the rerun
    assert_eq!(code, 0, "{recorded}");
    let remote = test_box.path().join("repo-remote.git");
    let notes = format!("--ref={name}");
    let held = test_box.git_bare(&remote, &["notes", &notes, "show", &tree]);
    let held: serde_json::Value = serde_json::from_str(&held).unwrap();
    let has = |id: &str, rerun: bool| {
        held.as_array()
            .unwrap()
            .iter()
            .any(|record| record["id"] == id && (record["why"] == "the rerun") == rerun)
    };
    assert!(has(&id, false), "{held}");
    assert!(has(&format!("{id}-again-1"), true), "{held}");
    let mut held = held.as_array().unwrap().iter();
    let retry = held.find(|record| record["id"] == format!("{id}-rerun-1"));
    assert_eq!(retry.unwrap()["retry_of"], format!("{id}-again-1"));
}

#[test]
fn a_put_back_that_fails_leaves_the_notes_as_they_were() {
    // GIVEN a rerun that took a pushed record's id, signed with a key that is not here
    let test_box = TestBox::new();
    let (repo, name, before) = merged_once(&test_box);
    rerun_on_the_older_copy(&test_box, (&repo, &name, &before), Some("a signature"));
    let here = tip(&test_box, &repo, &name);

    // WHEN the clone records one more
    let (code, refused) = record_running(&test_box, &repo);

    // THEN it says why, and no record left the notes
    assert_ne!(code, 0, "{refused}");
    assert!(refused.to_string().contains("key is not here"), "{refused}");
    assert_eq!(tip(&test_box, &repo, &name), here);
}

#[test]
fn a_push_the_remote_refuses_is_no_collision() {
    // GIVEN a remote that refuses evidence
    use std::os::unix::fs::PermissionsExt;
    let test_box = TestBox::new();
    let (repo, _, _) = merged_once(&test_box);
    let hooks = test_box.path().join("repo-remote.git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-receive");
    std::fs::write(&hook, "#!/bin/sh\necho not today >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    // WHEN the clone records one
    let (code, refused) = record_running(&test_box, &repo);

    // THEN the answer gives the remote's reason
    assert_ne!(code, 0, "{refused}");
    let said = refused.to_string();
    assert!(said.contains("pre-receive hook declined"), "{said}");
    assert!(!said.contains("collides"), "{said}");
}

#[test]
fn a_record_taken_off_before_its_push_is_pushed_all_the_same() {
    // GIVEN another program that winds the notes back the moment a record is written
    use std::os::unix::fs::PermissionsExt;
    let test_box = TestBox::new();
    let (repo, name, before) = merged_once(&test_box);
    let done = test_box.path().join("wound-back");
    let hook = repo.join(".git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script = format!(
        "#!/bin/sh\nlines=$(cat)\n[ \"$1\" = committed ] || exit 0\ncase \"$lines\" in *{name}*) ;; *) exit 0;; esac\n[ -e '{done}' ] && exit 0\n: > '{done}'\ngit update-ref -m fetch {name} {before}\n",
        done = done.display()
    );
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    // WHEN the clone records one
    let (code, recorded) = record_running(&test_box, &repo);

    // THEN the remote holds it
    assert_eq!(code, 0, "{recorded}");
    assert!(done.exists(), "nothing wound the notes back");
    let remote = test_box.path().join("repo-remote.git");
    let tree = tip(&test_box, &repo, "refs/remotes/origin/main^{tree}");
    let notes = format!("--ref={name}");
    let held = test_box.git_bare(&remote, &["notes", &notes, "show", &tree]);
    let id = recorded["detail"]["records"][0].as_str().unwrap();
    assert!(held.contains(id), "{held}");
}
