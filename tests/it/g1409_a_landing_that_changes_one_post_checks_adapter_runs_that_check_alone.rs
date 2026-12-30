//! G1409. A landing that changes one post check's adapter runs that check alone.
//!
//! A fleet measurement of 2026-12-30: 70 of 605 landings changed the policy file or an adapter
//! path of some check, and after each one every post check ran, whether or not the landing changed
//! it. Before a merge that stays so. After it, a post check runs when a path matches its
//! `when_paths`, when its own entry or one of its own adapter files changed, or when
//! `.gitattributes` did; and the green tip owes no more than the runner runs.
//!
//! The guard to mutate: `Policy::waits` (`src/policy.rs`): wake by `self.policy_change` and `b`
//! runs too; make `same_post` always true and `a` does not; leave `shared_change` out and
//! `.gitattributes` wakes neither; compare the landings after the answered one only and the new
//! form of `a` never runs; compare the two ends only and what was put back leaves no tip green. In
//! `tips` (`src/bisect.rs`), `unrun` always false: a check no path wakes never runs on a long line.
//! In `answers_of` (`src/publish.rs`), `policy.unwoken` again: no tip is green, since `b` owes an
//! answer it never gives.

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// Post check `id`, which wakes on `edge/<id>/**` and names `<id>.txt` as an adapter file.
fn post(id: &str, minimum: u32) -> String {
    format!(
        "\n[[check]]\nid = \"{id}\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\", \"{id}.txt\"]\nexpected_minimum = {minimum}\ntimeout_s = 60\nwhen_paths = [\"edge/{id}/**\"]\n"
    )
}

/// A trunk with the pre check `tests` and the post checks `a` and `b`, each answered at its tip;
/// returns the box, the repo and the policy text.
fn trunk() -> (TestBox, PathBuf, String) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let mut files = check_files("", &passing_result(1), 1, 60);
    let mut policy = String::new();
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str(&post("a", 1));
            text.push_str(&post("b", 1));
            policy.clone_from(text);
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\npost = true\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("a.txt", "a\n"), ("b.txt", "b\n")], &files);
    land(
        &test_box,
        &repo,
        &[("edge/a/x", "1\n"), ("edge/b/x", "1\n")],
    );
    assert_eq!(ran(&test_box, &repo), ["a", "b"]);
    (test_box, repo, policy)
}

/// Lands a change that writes `files`.
fn land(test_box: &TestBox, repo: &Path, files: &[(&str, &str)]) {
    let mut args = vec!["start", files[0].0, "--paths"];
    args.extend(files.iter().map(|(path, _)| *path));
    let started = test_box.bay_ok(repo, &args);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    for (path, text) in files {
        let path = view.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
}

/// The post checks with a record on main's tip tree after three passes of the runner.
fn ran(test_box: &TestBox, repo: &Path) -> Vec<String> {
    for _ in 0..3 {
        let _ = test_box.bay_ok(repo, &["runner", "run", "--once"]);
    }
    let remote = test_box.path().join("repo-remote.git");
    let tree = test_box.git_bare(&remote, &["rev-parse", "main^{tree}"]);
    let notes = test_box
        .git(&remote)
        .args([
            "--git-dir",
            remote.to_str().unwrap(),
            "notes",
            "--ref=refs/notes/bay/evidence/local",
            "show",
            tree.trim(),
        ])
        .output()
        .unwrap();
    let mut ids: Vec<String> = serde_json::from_slice::<Vec<Value>>(&notes.stdout)
        .unwrap_or_default()
        .iter()
        .filter_map(|record| record["check"]["id"].as_str().map(str::to_owned))
        .filter(|id| id != "tests")
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Main's tip and the green tip bay names.
fn tips(test_box: &TestBox, repo: &Path) -> (String, String) {
    let remote = test_box.path().join("repo-remote.git");
    let main = test_box.git_bare(&remote, &["rev-parse", "main"]);
    let green = test_box.bay_ok(repo, &["status", "--green-tip"]);
    let green = green["detail"]["green_tip"]["commit"].as_str();
    (main.trim().to_owned(), green.unwrap_or("none").to_owned())
}

#[test]
fn an_adapter_file_and_the_revision_wake_the_check_that_lists_the_file() {
    let (test_box, repo, policy) = trunk();
    let policy = policy.replace("revision = 1", "revision = 2");
    land(
        &test_box,
        &repo,
        &[(".bay/policy.toml", &policy), ("a.txt", "a2\n")],
    );
    assert_eq!(ran(&test_box, &repo), ["a"], "b.txt did not change");
    let (main, green) = tips(&test_box, &repo);
    assert_eq!(green, main, "b owes main's tip nothing");
}

#[test]
fn an_edit_of_a_checks_entry_wakes_that_check() {
    let (test_box, repo, policy) = trunk();
    let policy = policy.replace("revision = 1", "revision = 2").replace(
        &post("b", 1),
        &post("b", 1).replace("timeout_s = 60", "timeout_s = 61"),
    );
    land(&test_box, &repo, &[(".bay/policy.toml", &policy)]);
    assert_eq!(
        ran(&test_box, &repo),
        ["b"],
        "the entry of a did not change"
    );
}

/// The run on the landing that changes `a` is of `a` as its base has it, so the next one is of the
/// new form, and it is the last.
#[test]
fn the_new_form_of_a_check_runs_once_on_the_next_landing() {
    let (test_box, repo, _) = trunk();
    land(&test_box, &repo, &[("a.txt", "a2\n")]);
    assert_eq!(ran(&test_box, &repo), ["a"]);
    land(&test_box, &repo, &[("z.txt", "1\n")]);
    assert_eq!(ran(&test_box, &repo), ["a"], "its new form ran nowhere yet");
    land(&test_box, &repo, &[("z.txt", "2\n")]);
    assert_eq!(ran(&test_box, &repo), Vec::<String>::new());
    let (main, green) = tips(&test_box, &repo);
    assert_eq!(green, main);
}

/// Both landings owe the check, so a tip is green only once it runs.
#[test]
fn what_a_later_landing_put_back_wakes_the_check() {
    for (path, was) in [("a.txt", "a\n"), ("edge/a/x", "1\n")] {
        let (test_box, repo, _) = trunk();
        land(&test_box, &repo, &[(path, "other\n")]);
        land(&test_box, &repo, &[(path, was), ("z.txt", "1\n")]);
        assert_eq!(ran(&test_box, &repo), ["a"], "{path}");
        let (main, green) = tips(&test_box, &repo);
        assert_eq!(green, main, "{path}");
    }
}

/// The green tip reads back to a check's last answer, and only so far.
#[test]
fn a_check_with_no_run_on_a_long_line_runs_though_no_path_wakes_it() {
    let (test_box, repo, _) = trunk();
    let remote = test_box.path().join("repo-remote.git");
    let lengthen = |by: usize, from: &str| {
        let mut parent = test_box.git_bare(&remote, &["rev-parse", "main"]);
        for at in 0..by {
            let base = parent.trim().to_owned();
            let index = test_box.path().join("long-line-index");
            let text = test_box.path().join("long-line-text");
            std::fs::write(&text, format!("{from}{at}\n")).unwrap();
            let blob = test_box.git_bare(&remote, &["hash-object", "-w", text.to_str().unwrap()]);
            let git = |args: &[&str]| {
                let out = test_box
                    .git(&remote)
                    .env("GIT_INDEX_FILE", &index)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{out:?}");
                String::from_utf8(out.stdout).unwrap()
            };
            git(&["read-tree", &base]);
            let entry = format!("100644,{},z.txt", blob.trim());
            git(&["update-index", "--add", "--cacheinfo", &entry]);
            let tree = git(&["write-tree"]);
            parent = git(&["commit-tree", tree.trim(), "-p", &base, "-m", "a landing"]);
        }
        test_box.git_bare(&remote, &["update-ref", "refs/heads/main", parent.trim()]);
    };
    lengthen(40, "short");
    assert_eq!(ran(&test_box, &repo), Vec::<String>::new(), "a run is near");
    lengthen(40, "long");
    assert_eq!(ran(&test_box, &repo), ["a", "b"]);
}

#[test]
fn a_change_of_gitattributes_wakes_each_check() {
    let (test_box, repo, _) = trunk();
    land(&test_box, &repo, &[(".gitattributes", "*.bin binary\n")]);
    assert_eq!(ran(&test_box, &repo), ["a", "b"]);
}
