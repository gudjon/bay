//! G1432 (a first-use walk, 2027-01-01: `bay setup` for Codex wrote bay's guide only where Claude
//! Code reads it, so Codex never had it). In a project of Codex, and where this user has run Codex,
//! `bay setup` and `bay install` write the guide to `$HOME/.agents/skills/bay/` too, which Codex
//! reads, and `bay doctor` of a project of Codex is red when it is gone. Anybody else gets no such
//! folder, and a `$HOME/.agents` bay cannot use stops nothing for them.
//!
//! Guards to mutate: in `skill::codex_dir` (`src/skill.rs`), `project ||` (drop it, and a first
//! setup of Codex writes none) and the `.codex` test (read `true`, and everybody gets the folder);
//! in `install::codex_guide` (`src/install.rs`), the `Err` arm (fail there, and install stops);
//! in `doctor::skill_row` (`src/doctor.rs`), `if for_codex && let Err` (drop it, and doctor
//! stops), `missing |= !for_codex`, and both `codex_adapter()` of the row (G1434).

// The fake agents on PATH are shell scripts, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::Path;
use support::{TestBox, result_json, row, write_executable};

fn fake_codex(test_box: &TestBox) {
    write_executable(
        &test_box.fakebin.join("codex"),
        "#!/bin/sh\necho codex-cli 0.153.2\n",
    );
}

/// The guide's state in `bay doctor`, and the folders it names as wrong.
fn guide(test_box: &TestBox, repo: &Path) -> (String, String) {
    let (_, told) = result_json(test_box.bay(repo).arg("doctor"));
    let skill = row(&told, "skill");
    (
        skill["state"].as_str().unwrap().to_owned(),
        skill["mismatched"].to_string(),
    )
}

#[test]
fn a_first_setup_of_codex_writes_the_guide_codex_reads() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    std::fs::remove_dir_all(repo.join(".bay")).unwrap();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    test_box.git_ok(&repo, &["add", "a.txt"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "the project"]);
    fake_codex(&test_box);
    let guide_dir = test_box.home.join(".agents/skills/bay");
    let named = serde_json::json!(guide_dir.display().to_string());
    // GIVEN a user who never ran Codex here THEN a project of Claude Code is told of no such folder
    let plan = |agent: &str| {
        let (code, told) = result_json(
            test_box
                .bay(&repo)
                .args(["setup", "--check", "true", "--agent", agent]),
        );
        assert_eq!(code, 0, "{told}");
        told["detail"]["guides"].as_array().unwrap().clone()
    };
    assert!(!plan("claude").contains(&named));
    // WHEN it is a project of Codex THEN the plan names it, and setup writes it
    assert!(plan("codex").contains(&named));
    let (_, ready) = result_json(
        test_box
            .bay(&repo)
            .args(["setup", "--check", "true", "--agent", "codex", "--yes"]),
    );
    assert_eq!(ready["detail"]["setup"], "ready", "{ready}");
    assert!(guide_dir.join("SKILL.md").is_file(), "{ready}");
}

#[test]
fn a_project_of_codex_says_when_the_guide_is_gone() {
    let test_box = TestBox::new();
    let codex = test_box.repo_any("codex");
    let claude = test_box.repo_any("claude");
    fake_codex(&test_box);
    test_box.fake_claude(Some("2.1.302"));
    test_box.commit_config(&codex, "[agent]\nproduct = \"codex\"\n");
    test_box.commit_config(&claude, "[agent]\nproduct = \"claude\"\n");
    let agents = test_box.home.join(".agents");
    let only = serde_json::json!([agents]).to_string();

    // GIVEN a user of Claude Code alone THEN install makes no folder for Codex
    test_box.bay_ok(&claude, &["install"]);
    assert!(!agents.exists());
    assert_eq!(guide(&test_box, &claude).0, "green");
    assert_eq!(guide(&test_box, &codex), ("red".to_owned(), only.clone()));

    // WHEN install runs in a project of Codex THEN it writes the same guide there, and says so
    let installed = test_box.bay_ok(&codex, &["install"]);
    assert_eq!(
        std::fs::read(agents.join("skills/bay/SKILL.md")).unwrap(),
        std::fs::read(test_box.home.join(".claude/skills/bay/SKILL.md")).unwrap()
    );
    let folder = agents.join("skills/bay").display().to_string();
    assert!(
        installed["detail"]["skills"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(folder)),
        "{installed}"
    );
    assert_eq!(guide(&test_box, &codex).0, "green");

    // G1434: AND the row says a project of Codex needs the guide, and the one of Claude Code is no
    // lack there
    std::fs::remove_dir_all(test_box.home.join(".claude/skills/bay")).unwrap();
    let (_, told) = result_json(test_box.bay(&codex).arg("doctor"));
    assert_eq!(row(&told, "skill")["required"], true, "{told}");
    assert_eq!(guide(&test_box, &codex).0, "green");
    test_box.bay_ok(&claude, &["install"]);

    // WHEN the user has run Codex and the guide is gone THEN only the project of Codex is red
    std::fs::create_dir_all(test_box.home.join(".codex")).unwrap();
    std::fs::remove_dir_all(&agents).unwrap();
    assert_eq!(guide(&test_box, &codex), ("red".to_owned(), only.clone()));
    assert_eq!(guide(&test_box, &claude).0, "green");

    // AND an install of the whole computer, as an update makes it, writes it again
    test_box.bay_ok(&claude, &["install", "--machine"]);
    assert_eq!(guide(&test_box, &codex).0, "green");

    // WHEN bay cannot use the folder THEN install goes on and says so, and only Codex's is red
    std::fs::remove_dir_all(&agents).unwrap();
    std::fs::write(&agents, "a file").unwrap();
    let installed = test_box.bay_ok(&claude, &["install"]);
    assert!(
        installed["detail"]["codex_guide"]["missing"].is_string(),
        "{installed}"
    );
    assert!(installed["detail"]["hooks"].is_string(), "{installed}");
    assert_eq!(guide(&test_box, &claude).0, "green");
    assert_eq!(guide(&test_box, &codex), ("red".to_owned(), only));
}
