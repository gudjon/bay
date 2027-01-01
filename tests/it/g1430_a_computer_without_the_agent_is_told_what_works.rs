//! A computer without the project's coding agent is told what works there (G1430, seen 2027-01-01:
//! a first use on a computer with no Claude Code set a project up for Claude Code, and then
//! `bay doctor` said "Nothing was done" and "upgrade", while every merge worked).
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/first_setup.rs` `plan`: choose Claude Code when neither agent's folder is there.
//! - `src/first_setup.rs` `plan`: choose Codex whenever it is on PATH.
//! - `src/doctor.rs` `claude_row`: recover from an absent program with an upgrade.

// Each case puts stub programs on PATH, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::Path;

use support::{TestBox, result_json, row, write_executable};

/// The agent `bay setup` plans for in `repo`. Its PATH holds this box's stubs and git alone: the
/// host's own agents (one may have Codex in /usr/bin) say nothing here.
fn planned(test_box: &TestBox, repo: &Path) -> String {
    let tools = test_box.path().join("git-alone");
    if !tools.exists() {
        std::fs::create_dir(&tools).unwrap();
        for tool in ["git", "sh"] {
            let held = ["/usr/bin", "/bin"].map(|dir| Path::new(dir).join(tool));
            let held = held.iter().find(|path| path.exists()).unwrap();
            std::os::unix::fs::symlink(held, tools.join(tool)).unwrap();
        }
    }
    let path = std::env::join_paths([test_box.fakebin.clone(), test_box.local_bin(), tools]);
    let (_, plan) = result_json(
        test_box
            .bay(repo)
            .env("PATH", path.unwrap())
            .args(["setup", "--check", "true"]),
    );
    plan["detail"]["agent"].as_str().unwrap().to_owned()
}

#[test]
fn setup_chooses_the_one_agent_this_computer_has() {
    // GIVEN a project with no agent's folder
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    std::fs::remove_dir_all(repo.join(".bay")).unwrap();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    test_box.git_ok(&repo, &["add", "a.txt"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "the project"]);
    // WHEN the computer has neither THEN it is Claude Code, as before
    test_box.fake_claude(None);
    assert_eq!(planned(&test_box, &repo), "claude");
    // WHEN it has only Codex THEN it is Codex
    let codex = test_box.local_bin().join("codex");
    std::fs::create_dir_all(test_box.local_bin()).unwrap();
    write_executable(&codex, "#!/bin/sh\necho codex-cli 0.153.2\n");
    assert_eq!(planned(&test_box, &repo), "codex");
    // AND its person is told that Codex runs no hook before they trust it
    let (_, ready) = result_json(
        test_box
            .bay(&repo)
            .args(["setup", "--check", "true", "--agent", "codex", "--yes"]),
    );
    assert_eq!(ready["detail"]["setup"], "ready", "{ready}");
    assert!(ready["detail"]["trust_note"].is_string(), "{ready}");
    for made in [".bay", ".codex"] {
        std::fs::remove_dir_all(repo.join(made)).unwrap();
    }
    // WHEN Claude Code was used here, though it is not on PATH THEN it is Claude Code
    let used = test_box.home.join(".claude").join("projects");
    std::fs::create_dir_all(&used).unwrap();
    assert_eq!(planned(&test_box, &repo), "claude");
    std::fs::remove_dir(&used).unwrap();
    // WHEN it has both THEN it is Claude Code, as before
    test_box.fake_claude(Some("2.1.302"));
    assert_eq!(planned(&test_box, &repo), "claude");
    // AND a folder in the project says more than the computer does
    test_box.fake_claude(None);
    std::fs::create_dir_all(repo.join(".claude")).unwrap();
    assert_eq!(planned(&test_box, &repo), "claude");
}

#[test]
fn a_doctor_without_the_agent_says_that_merges_work() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.commit_config(&repo, "[agent]\nproduct = \"claude\"\n");
    test_box.fake_claude(None);
    let (code, red) = result_json(test_box.bay(&repo).arg("doctor"));
    assert_eq!(code, 10, "{red}");
    assert_eq!(red["reason"], "TOOL_ABSENT", "{red}");
    let said = red["say"].as_str().unwrap();
    assert!(said.contains("Work still reaches main without it"), "{red}");
    let recovery = row(&red, "claude")["recovery"].as_str().unwrap().to_owned();
    assert!(recovery.starts_with("install Claude Code"), "{red}");
}
