//! G1269: a sparse checkout that leaves the settings file out is not red (a fleet finding,
//! 2026-12-22).
//!
//! A runner's clone checked out `/.bay/` alone, so the tracked `.claude/settings.json` was not on
//! its disk. Doctor read `HOOKS_MISSING` there and said to run bay install, which would write an
//! edit no one lands. When main's settings hold every entry, the rows say the sparse set leaves
//! the file out. A settings file deleted by hand stays red.
//!
//! Guards to mutate, in `src/doctor.rs`: `left_out` returning `false` (the first case reads
//! `HOOKS_MISSING`); `left_out` without its `starts_with('S')` (the second case is not red).

use std::path::{Path, PathBuf};

use crate::support;

use support::{TestBox, result_json, row};

/// A clone at main, whose `.claude/settings.json` holds every entry of this bay.
fn hooked(test_box: &TestBox) -> PathBuf {
    let repo = test_box.repo_any("repo");
    test_box.commit_config(&repo, "[agent]\nproduct = \"claude\"\n");
    test_box.git_ok(&repo, &["fetch", "-q", "origin", "main"]);
    test_box.git_ok(&repo, &["reset", "-q", "--hard", "origin/main"]);
    test_box.fake_claude(Some("2.1.302"));
    let (code, installed) = result_json(test_box.bay(&repo).arg("install"));
    assert_eq!(code, 0, "{installed}");
    test_box.git_ok(&repo, &["add", ".claude/settings.json"]);
    let identity = ["-c", "user.name=t", "-c", "user.email=t@t"];
    test_box.git_ok(
        &repo,
        &[&identity[..], &["commit", "-q", "-m", "entries"]].concat(),
    );
    test_box.git_ok(&repo, &["push", "-q", "origin", "main"]);
    repo
}

fn on_disk(repo: &Path) -> bool {
    repo.join(".claude/settings.json").exists()
}

#[test]
fn a_sparse_checkout_without_the_settings_file_is_told_its_sparse_set_leaves_it_out() {
    let test_box = TestBox::new();
    let repo = hooked(&test_box);
    test_box.git_ok(&repo, &["sparse-checkout", "set", "--no-cone", "/.bay/"]);
    assert!(!on_disk(&repo));

    let (_, result) = result_json(test_box.bay(&repo).arg("doctor"));

    assert_ne!(result["reason"], "HOOKS_MISSING", "{result}");
    let hooks = row(&result, "hooks");
    assert_eq!(hooks["state"], "left_out", "{hooks}");
    assert!(hooks.get("recovery").is_none(), "{hooks}");
    assert!(
        hooks["note"]
            .as_str()
            .is_some_and(|note| note.contains("git sparse-checkout add /.claude/settings.json")),
        "{hooks}"
    );
    assert_eq!(row(&result, "agent-hooks")["state"], "left_out", "{result}");
}

#[test]
fn a_settings_file_deleted_by_hand_stays_red() {
    let test_box = TestBox::new();
    let repo = hooked(&test_box);
    std::fs::remove_file(repo.join(".claude/settings.json")).unwrap();

    let (_, result) = result_json(test_box.bay(&repo).arg("doctor"));

    assert_eq!(result["reason"], "HOOKS_MISSING", "{result}");
    assert_eq!(row(&result, "hooks")["state"], "red", "{result}");
}
