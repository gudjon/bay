//! G1405 (seen 2026-12-28: a change that edits the policy failed five times on two machines with
//! `write-tree exceeded 30s`, and merged on a third). bay states the policy's next revision itself,
//! so it writes the folder `.bay/` anew. `git write-tree` looks for every file of a folder it
//! writes. A runner's store is blob-less and holds only the files it read. For one it lacks, Git
//! walked every pack and then failed.
//!
//! Guard to mutate: `src/merge.rs` `with_files`: drop `--missing-ok`, and the change fails.

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::support;

use support::TestBox;
use support::queued::{Check, host, ran_for};

/// A blob-less clone of `remote` with nothing checked out.
fn blob_less(test_box: &TestBox, remote: &Path, name: &str) -> PathBuf {
    test_box.git_bare(remote, &["config", "uploadpack.allowFilter", "true"]);
    test_box.git_bare(remote, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    let dir = test_box.path().join(name);
    test_box.git_ok(
        test_box.path(),
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            "--no-checkout",
            &format!("file://{}", remote.display()),
            dir.to_str().unwrap(),
        ],
    );
    dir
}

/// Whether `store` holds the blob at `path` of main, asked without fetching it.
fn holds(test_box: &TestBox, store: &Path, path: &str) -> bool {
    let blob = test_box.git_ok(store, &["rev-parse", &format!("origin/main:{path}")]);
    test_box
        .git(store)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["cat-file", "-e", blob.trim()])
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn a_policy_edit_merges_in_a_store_that_lacks_the_files_beside_the_policy() {
    let held = host(&Check {
        config: "[runner]\nlease_s = 30\nheartbeat_s = 1\n",
        policy: None,
        seed: &[("src/a.rs", "fn a() {}\n"), (".bay/notes.md", "notes\n")],
        hold_first: false,
        fails: "false",
    });
    let test_box = &held.test_box;
    let script = test_box.git_bare(&held.remote, &["show", "main:scripts/bay-check"]);
    let edited = format!("{script}\n# a comment\n");
    let id = held.queue_with("edit", &["scripts"], &[("scripts/bay-check", &edited)]);
    // GIVEN a runner whose store lacks a file beside the policy
    let runner = blob_less(test_box, &held.remote, "runner");
    test_box.use_keys(&runner, &held.keys);
    assert!(!holds(test_box, &runner, ".bay/notes.md"));

    // WHEN it merges the change, whose policy revision bay raises
    let pass = held.pass(&runner);

    // THEN the change is on main with the next revision, and the file beside it is as it was
    let ran = ran_for(&pass, &id);
    assert!(ran.get("error").is_none(), "{pass}");
    assert_eq!(test_box.trunk_change_ids(&held.remote), vec![id], "{pass}");
    let policy = test_box.git_bare(&held.remote, &["show", "main:.bay/policy.toml"]);
    assert!(policy.contains("revision = 2"), "{policy}");
    let notes = test_box.git_bare(&held.remote, &["show", "main:.bay/notes.md"]);
    assert_eq!(notes.trim(), "notes");
}
