//! `bay setup` takes a project to its first checked change (G1347, asked 2026-12-27: a newcomer copied
//! three files by hand, edited a command in two places and ran the check on a sample).
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/first_setup.rs` `run`: write the files when the check did not pass.
//! - `src/first_setup.rs` `run`: go on when a bay file is there already.
//! - `src/first_setup.rs` `plan`: take the first of several test commands.
//! - `src/adapter.rs` `try_on`: call a run that failed passed.

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::{TestBox, result_json};

const PASSES: &str = "import unittest\n\n\nclass First(unittest.TestCase):\n    def test_it(self):\n        self.assertTrue(True)\n";

/// A pushed project that holds `files` and nothing of bay's.
fn project(test_box: &TestBox, files: &[(&str, &str)]) -> PathBuf {
    let repo = test_box.repo_any("repo");
    // Every test repository gets a bay config; a newcomer's project has none.
    std::fs::remove_dir_all(repo.join(".bay")).unwrap();
    for (path, text) in files {
        std::fs::write(repo.join(path), text).unwrap();
        test_box.git_ok(&repo, &["add", path]);
    }
    test_box.git_ok(&repo, &["commit", "-q", "-m", "the project"]);
    test_box.git_ok(&repo, &["push", "-q", "origin", "HEAD:main"]);
    repo
}

fn untouched(test_box: &TestBox, repo: &Path) {
    assert!(!repo.join(".bay").exists());
    assert_eq!(test_box.git_ok(repo, &["status", "--porcelain"]).trim(), "");
}

#[test]
fn a_project_with_one_test_command_reaches_its_first_merge() {
    // GIVEN a project whose files name one test command
    let test_box = TestBox::new();
    let repo = project(&test_box, &[("test_first.py", PASSES)]);
    // WHEN setup runs without a yes THEN it shows the check and writes nothing
    // The host of this test may hold only Codex (G1430).
    test_box.fake_claude(Some("2.1.302"));
    let plan = test_box.bay_ok(&repo, &["setup"]);
    assert_eq!(plan["detail"]["setup"], "planned", "{plan}");
    assert_eq!(plan["detail"]["check"], "python3 -m unittest", "{plan}");
    assert_eq!(plan["detail"]["network"], false, "{plan}");
    untouched(&test_box, &repo);
    // WHEN the person says yes THEN the check ran on the project, and the files are there
    let ready = test_box.bay_ok(&repo, &["setup", "--yes"]);
    assert_eq!(ready["detail"]["setup"], "ready", "{ready}");
    for path in [
        ".bay/config.toml",
        ".bay/policy.toml",
        ".bay/check.py",
        ".claude/settings.json",
    ] {
        assert!(repo.join(path).is_file(), "{path}: {ready}");
        assert!(
            ready["detail"]["next"][0].as_str().unwrap().contains(path),
            "{ready}"
        );
    }
    // AND once the person commits and pushes them, a first change merges
    test_box.git_ok(&repo, &["add", ".bay", ".claude/settings.json"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "Set up bay"]);
    test_box.git_ok(&repo, &["push", "-q", "origin", "HEAD:main"]);
    let started = test_box.bay_ok(&repo, &["start", "a first change", "--paths", "src/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::create_dir_all(view.join("src")).unwrap();
    std::fs::write(view.join("src/a.txt"), "a\n").unwrap();
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait=60"]));
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");
    // AND setup run again keeps every file
    let policy = std::fs::read(repo.join(".bay/policy.toml")).unwrap();
    let again = test_box.bay_ok(&repo, &["setup", "--check", "true", "--yes"]);
    assert_eq!(again["detail"]["setup"], "kept", "{again}");
    assert_eq!(
        std::fs::read(repo.join(".bay/policy.toml")).unwrap(),
        policy
    );
}

#[test]
fn a_check_that_fails_writes_nothing_and_shows_why() {
    // GIVEN a project whose tests fail
    let test_box = TestBox::new();
    let failing = PASSES.replace("assertTrue(True)", "fail('the reason it fails')");
    let repo = project(&test_box, &[("test_first.py", &failing)]);
    // WHEN setup is told yes
    let (code, result) = result_json(test_box.bay(&repo).args(["setup", "--yes"]));
    // THEN it fails, shows the test's own words, and writes nothing
    assert_eq!(code, 20, "{result}");
    assert_eq!(result["detail"]["setup"], "check_failed", "{result}");
    let output = result["detail"]["output"].as_str().unwrap_or_default();
    assert!(output.contains("the reason it fails"), "{result}");
    untouched(&test_box, &repo);
}

#[test]
fn bay_asks_when_the_files_name_two_commands_or_none() {
    // GIVEN a project whose files name two test commands
    let test_box = TestBox::new();
    let repo = project(
        &test_box,
        &[("test_first.py", PASSES), ("go.mod", "module a\n")],
    );
    // WHEN setup is told yes THEN it names both and chooses neither
    let (code, result) = result_json(test_box.bay(&repo).args(["setup", "--yes"]));
    assert_eq!(code, 20, "{result}");
    let said = result.to_string();
    assert!(said.contains("go test ./..."), "{result}");
    assert!(said.contains("python3 -m unittest"), "{result}");
    untouched(&test_box, &repo);
    // AND a command the person names, of two steps, is the check, and both steps run
    let named = test_box.bay_ok(
        &repo,
        &[
            "setup",
            "--check",
            "python3 -m compileall -q . && python3 -m unittest",
            "--yes",
        ],
    );
    assert_eq!(named["detail"]["setup"], "ready", "{named}");

    // GIVEN a project with no test command WHEN setup runs THEN it asks for one
    let empty = TestBox::new();
    let repo = project(&empty, &[("notes.txt", "notes\n")]);
    let (code, result) = result_json(empty.bay(&repo).args(["setup", "--yes"]));
    assert_eq!(code, 20, "{result}");
    assert!(result.to_string().contains("--check"), "{result}");
    untouched(&empty, &repo);
}

#[test]
fn a_second_step_does_not_hide_that_the_first_failed() {
    // GIVEN a project whose first step fails and whose second passes
    let test_box = TestBox::new();
    let repo = project(&test_box, &[("test_first.py", PASSES)]);
    // WHEN setup is told yes THEN the check did not pass
    let (code, result) = result_json(test_box.bay(&repo).args([
        "setup",
        "--check",
        "false && python3 -m unittest",
        "--yes",
    ]));
    assert_eq!(code, 20, "{result}");
    untouched(&test_box, &repo);
}
