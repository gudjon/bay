//! G1391 (a trial of 2026-12-29: two changes that each added one line to one list conflicted, and
//! merged once `.gitattributes` on main marked it `merge=union`). `bay setup` names the lists the
//! project's own history shows, with the lines to add, and writes none of them.
//!
//! Guards to mutate: `src/first_setup.rs` `naming` (return `result` at once), and
//! `src/shared_lists.rs` `find`: the `check-attr` condition (a marked list is named again).

#![cfg(unix)]

use std::fmt::Write as _;

use crate::support;

use support::TestBox;

#[test]
fn setup_names_a_list_most_commits_only_add_to_until_it_is_marked() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    std::fs::remove_dir_all(repo.join(".bay")).unwrap();
    // GIVEN a history where one list only grows, and a page is rewritten each time
    let mut list = String::new();
    for n in 0..6 {
        writeln!(list, "- task {n}").unwrap();
        std::fs::write(repo.join("tasks.md"), &list).unwrap();
        std::fs::write(repo.join("page.md"), format!("version {n}\n")).unwrap();
        test_box.git_ok(&repo, &["add", "--all"]);
        test_box.git_ok(&repo, &["commit", "-q", "-m", "work"]);
    }
    // WHEN setup shows its plan THEN it names the list alone, with the line that marks it
    let plan = test_box.bay_ok(&repo, &["setup", "--check", "true"]);
    assert_eq!(
        plan["detail"]["shared_lists"],
        serde_json::json!([{"path": "tasks.md", "gitattributes": "tasks.md merge=union"}]),
        "{plan}"
    );
    let shown = test_box
        .bay_process(&repo)
        .args(["setup", "--check", "true"])
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(shown.contains("tasks.md merge=union"), "{shown}");
    assert!(!repo.join(".gitattributes").exists());

    // WHEN the project marks it THEN setup has nothing to say of it
    std::fs::write(repo.join(".gitattributes"), "tasks.md merge=union\n").unwrap();
    let plan = test_box.bay_ok(&repo, &["setup", "--check", "true"]);
    assert!(plan["detail"]["shared_lists"].is_null(), "{plan}");
}
