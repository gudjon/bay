//! `bay install` finds main in a project that was not cloned with its commits, and never says
//! it is done while the project cannot be used.
//!
//! Git records a remote's default branch (`refs/remotes/<remote>/HEAD`) only when it clones a
//! repository that has commits. A project made with `git init` and pushed, or cloned while it was
//! empty, has no such record. Install then wrote no main, said "Done; nothing else is needed.",
//! and every later command was refused `CONFIG_MISSING`.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/install.rs` `write_bootstrap`: drop `remote_main` (no main is found).
//! - `src/install.rs` `remote_main`: return `None` in place of the only branch.
//! - `src/result.rs` `ok_say`: drop the `config` branch (the sentence says "Done").

#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use support::{TestBox, result_json};

/// A project made by `git init` with a pushed main that holds bay's config, and no record of its
/// remote's default branch. Returns (project, remote).
fn made_here(test_box: &TestBox) -> (PathBuf, PathBuf) {
    let seed = test_box.repo_any("seed");
    let remote = test_box.path().join("seed-remote.git");
    test_box.seed_trunk(&seed, &[("src/a.rs", "fn a() {}\n")]);
    let made = test_box.repo_without_remote_any("made");
    test_box.git_ok(
        &made,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    test_box.git_ok(
        &made,
        &["fetch", "-q", "origin", "main:refs/remotes/origin/main"],
    );
    // Newer Git records the default branch at a fetch; this project has none.
    let _ = test_box
        .git(&made)
        .args(["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"])
        .output();
    (made, remote)
}

#[test]
fn install_asks_the_remote_for_its_default_branch() {
    // GIVEN a project whose remote names main as its default branch, beside another branch
    let test_box = TestBox::new();
    let (made, remote) = made_here(&test_box);
    test_box.git_ok(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    test_box.git_ok(&remote, &["branch", "other", "main"]);
    // WHEN bay is installed there
    let installed = test_box.bay_ok(&made, &["install"]);
    // THEN main is known, and the next command is not refused
    assert_eq!(
        installed["detail"]["bootstrap"]["main"], "main",
        "{installed}"
    );
    let (_, status) = result_json(test_box.bay(&made).arg("status"));
    assert_ne!(status["reason"], "CONFIG_MISSING", "{status}");
}

#[test]
fn a_remote_with_one_branch_needs_no_default() {
    // GIVEN a remote whose default branch was never pushed, and one other branch
    let test_box = TestBox::new();
    let (made, remote) = made_here(&test_box);
    test_box.git_ok(&remote, &["symbolic-ref", "HEAD", "refs/heads/unborn"]);
    // WHEN bay is installed THEN the only branch is main
    let installed = test_box.bay_ok(&made, &["install"]);
    assert_eq!(
        installed["detail"]["bootstrap"]["main"], "main",
        "{installed}"
    );
}

#[test]
fn install_that_cannot_tell_main_says_how_to_name_it() {
    // GIVEN a remote with two branches and no default among them
    let test_box = TestBox::new();
    let (made, remote) = made_here(&test_box);
    test_box.git_ok(&remote, &["symbolic-ref", "HEAD", "refs/heads/unborn"]);
    test_box.git_ok(&remote, &["branch", "other", "main"]);
    // WHEN bay is installed THEN it guesses nothing, and its sentence names the step left
    let installed = test_box.bay_ok(&made, &["install"]);
    assert!(
        installed["detail"]["bootstrap"]["main"].is_null(),
        "{installed}"
    );
    let say = installed["say"].as_str().unwrap_or_default();
    assert!(say.contains("bay install --main <name>"), "{installed}");
    // AND a command says the project's main is not known, not that bay is not set up
    let (code, status) = result_json(test_box.bay(&made).arg("status"));
    assert_eq!(code, 10, "{status}");
    let say = status["say"].as_str().unwrap_or_default();
    assert!(say.contains("Run bay install"), "{status}");
}

#[test]
fn install_in_a_project_with_no_bay_files_says_what_is_left() {
    // GIVEN a project whose main holds no bay files
    let test_box = TestBox::new();
    let (made, _) = made_here(&test_box);
    let seed = test_box.path().join("seed");
    test_box.git_ok(&seed, &["rm", "-r", "-q", ".bay"]);
    test_box.git_ok(&seed, &["commit", "-q", "-m", "no bay files"]);
    test_box.git_ok(&seed, &["push", "-q", "origin", "main"]);
    test_box.git_ok(
        &made,
        &["fetch", "-q", "origin", "main:refs/remotes/origin/main"],
    );
    // WHEN bay is installed THEN its sentence names the files, never "Done"
    let installed = test_box.bay_ok(&made, &["install"]);
    let say = installed["say"].as_str().unwrap_or_default();
    assert!(say.contains(".bay/policy.toml on main"), "{installed}");
}
