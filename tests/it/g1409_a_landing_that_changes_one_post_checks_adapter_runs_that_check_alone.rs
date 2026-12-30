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
//! `tips` (`src/bisect.rs`), `unrun` always false: a check no path wakes never runs on a long line;
//! `late` always false: it waits for good on an owner that does not run it; `since_answer` by the last run,
//! not the last answer: a run that answered nothing ends the wait; `span` with no `red_reach`: the
//! run comes too late. In `last_runs`, the tip's policy for each landing: the edit of one check
//! hides what the other runners answered. In `answers_of` (`src/publish.rs`), `policy.unwoken` again: no tip is green, since `b` owes an
//! answer it never gives.

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use crate::g822_a_post_check_runs_on_one_live_runner::{ran_post, runs_of, two_runners_with};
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
    trunk_with(1)
}

/// [`trunk`], whose check `b` expects `minimum` units; each run has one.
fn trunk_with(minimum: u32) -> (TestBox, PathBuf, String) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let mut files = check_files("", &passing_result(1), 1, 60);
    let mut policy = String::new();
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str(&post("a", 1));
            text.push_str(&post("b", minimum));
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

/// Puts `count` landings that change `z.txt` alone on the remote's main, with no bay.
fn lengthen(test_box: &TestBox, count: usize, word: &str) {
    let remote = test_box.path().join("repo-remote.git");
    let index = test_box.path().join("long-line-index");
    let text = test_box.path().join("long-line-text");
    let git = |args: &[&str]| {
        let out = test_box
            .git(&remote)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let mut tip = git(&["rev-parse", "main"]);
    git(&["read-tree", &tip]);
    for at in 0..count {
        std::fs::write(&text, format!("{word}{at}\n")).unwrap();
        let blob = git(&["hash-object", "-w", text.to_str().unwrap()]);
        let entry = format!("100644,{blob},z.txt");
        git(&["update-index", "--add", "--cacheinfo", &entry]);
        let tree = git(&["write-tree"]);
        tip = git(&["commit-tree", &tree, "-p", &tip, "-m", "a landing"]);
    }
    git(&["update-ref", "refs/heads/main", &tip]);
}

/// The green tip reads back to a check's last answer, and only so far.
#[test]
fn a_check_no_landing_wakes_runs_before_its_answer_is_out_of_reach() {
    let (test_box, repo, _) = trunk();
    lengthen(&test_box, 30, "near");
    assert_eq!(ran(&test_box, &repo), Vec::<String>::new());
    lengthen(&test_box, 30, "far");
    assert_eq!(ran(&test_box, &repo), ["a", "b"]);
    let (main, green) = tips(&test_box, &repo);
    assert_eq!(green, main);
}

/// A run that answered nothing is no answer: the next tip runs the check again.
#[test]
fn a_run_that_answers_nothing_does_not_end_the_wait_for_an_answer() {
    let (test_box, repo, _) = trunk_with(2);
    lengthen(&test_box, 70, "far");
    assert_eq!(ran(&test_box, &repo), ["a", "b"]);
    lengthen(&test_box, 1, "next");
    assert_eq!(ran(&test_box, &repo), ["b"], "b answered nothing yet");
}

/// The check of `g822` that wakes on `src/` alone.
const WAKES: &str = "when_paths = [\"src/**\"]\n";

/// An edit of another check makes a new manifest; what a runner answered before it still counts.
#[test]
fn what_another_runner_answered_counts_after_the_policy_changed() {
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners_with(&test_box, 5, "", WAKES);
    land(&test_box, &owner, &[("src/s0.rs", "0\n")]);
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    let policy = test_box.git_ok(&owner, &["show", "origin/main:.bay/policy.toml"]);
    let edited = policy.replace("revision = 1", "revision = 2").replacen(
        "timeout_s = 60",
        "timeout_s = 61",
        1,
    );
    assert_ne!(edited, policy);
    land(&test_box, &owner, &[(".bay/policy.toml", &edited)]);
    land(&test_box, &owner, &[("z.txt", "1\n")]);
    assert_eq!(
        ran_post(&test_box, &other, 10),
        "",
        "suite and its paths did not change since its owner answered it"
    );
    assert_eq!(runs_of(&runs), 1);
}

/// The owner reads live and never runs the check: another runner takes it past the span.
#[test]
fn a_check_its_owner_leaves_past_the_span_runs_on_another() {
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners_with(&test_box, 120, "lease_s = 900\n", WAKES);
    land(&test_box, &owner, &[("src/s0.rs", "0\n")]);
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    lengthen(&test_box, 55, "near");
    assert_eq!(ran_post(&test_box, &other, 0), "", "it is its owner's turn");
    lengthen(&test_box, 15, "far");
    assert_eq!(ran_post(&test_box, &other, 0), "", "its owner has its time");
    assert_eq!(ran_post(&test_box, &other, 200), "suite");
    assert_eq!(runs_of(&runs), 2);
}

/// `[red] reach` shorter than the span: the check runs before its answer is out of that.
#[test]
fn a_shorter_reach_brings_the_run_forward() {
    let test_box = TestBox::new();
    let red = "[red]\nwindow = 8\nreach = 8\n";
    let (owner, _, _) = two_runners_with(&test_box, 600, red, WAKES);
    land(&test_box, &owner, &[("src/s0.rs", "0\n")]);
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    lengthen(&test_box, 5, "near");
    assert_eq!(ran_post(&test_box, &owner, 0), "");
    lengthen(&test_box, 1, "far");
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
}

#[test]
fn a_change_of_gitattributes_wakes_each_check() {
    let (test_box, repo, _) = trunk();
    land(&test_box, &repo, &[(".gitattributes", "*.bin binary\n")]);
    assert_eq!(ran(&test_box, &repo), ["a", "b"]);
}
