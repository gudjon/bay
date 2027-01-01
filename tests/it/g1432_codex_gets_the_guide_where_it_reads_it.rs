//! G1432 (a first-use walk, 2027-01-01: `bay setup` for Codex wrote bay's guide only where Claude
//! Code reads it, so Codex never had it). Where this user has run Codex, `bay install` writes the
//! guide to `$HOME/.agents/skills/bay/` too, which Codex reads, and `bay doctor` of a project of
//! Codex is red when it is gone. A computer with no Codex gets no such folder.
//!
//! Guards to mutate: in `skill::codex_dir` (`src/skill.rs`), the `.codex` test (drop it, and every
//! computer gets the folder); in `doctor::skill_row` (`src/doctor.rs`), `config.codex_adapter()`
//! (read `true`, and a project of Claude Code is red for it; read `false`, and Codex's is green).

// The fake agents on PATH are shell scripts, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use support::{TestBox, result_json, row, write_executable};

/// The guide's state in `bay doctor`, and the folders it names as wrong.
fn guide(test_box: &TestBox, repo: &std::path::Path) -> (String, String) {
    let (_, told) = result_json(test_box.bay(repo).arg("doctor"));
    let skill = row(&told, "skill");
    (
        skill["state"].as_str().unwrap().to_owned(),
        skill["mismatched"].to_string(),
    )
}

#[test]
fn codex_gets_the_guide_and_its_project_says_when_it_is_gone() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    write_executable(
        &test_box.fakebin.join("codex"),
        "#!/bin/sh\necho codex-cli 0.153.2\n",
    );
    test_box.fake_claude(Some("2.1.302"));
    test_box.commit_config(&repo, "[agent]\nproduct = \"codex\"\n");
    let agents = test_box.home.join(".agents");
    let guide_file = agents.join("skills/bay/SKILL.md");

    // GIVEN a user who never ran Codex here THEN install makes no folder for it
    let (code, installed) = result_json(test_box.bay(&repo).arg("install"));
    assert_eq!(code, 0, "{installed}");
    assert!(!agents.exists(), "{installed}");

    // WHEN the user has run Codex THEN install writes the guide there, and says so
    std::fs::create_dir_all(test_box.home.join(".codex")).unwrap();
    assert_eq!(guide(&test_box, &repo).0, "red");
    let (code, installed) = result_json(test_box.bay(&repo).args(["install", "--machine"]));
    assert_eq!(code, 0, "{installed}");
    assert_eq!(
        std::fs::read(&guide_file).unwrap(),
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
    assert_eq!(guide(&test_box, &repo).0, "green");

    // WHEN it is gone THEN the project of Codex is red, and names that folder alone
    std::fs::remove_dir_all(&agents).unwrap();
    let (state, wrong) = guide(&test_box, &repo);
    assert_eq!(state, "red");
    assert_eq!(wrong, serde_json::json!([agents]).to_string());

    // AND a project of Claude Code does not need it
    let other = test_box.repo_any("other");
    test_box.commit_config(&other, "[agent]\nproduct = \"claude\"\n");
    assert_eq!(guide(&test_box, &other).0, "green");
}
