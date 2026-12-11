//! G1123 (BACKLOG 423, D2): a change's record names the bay that started it. The origin may
//! become every machine's way to main only when each machine that starts changes runs a bay that
//! can reach it, and that is read from the records those machines write, not asked of each person.
//!
//! Guard to mutate: in `src/start.rs` `create`, start a change with no `bay_version`.

#![cfg(unix)]

use crate::support;

use support::{TestBox, unchecked_files};

#[test]
fn a_change_record_names_the_bay_that_started_it() {
    // GIVEN a repository bay serves
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());

    // WHEN a change is started
    let (id, _view) = test_box.start_and_edit(&repo);

    // THEN its record names this bay's version
    let text = test_box.git_ok(
        &repo,
        &[
            "cat-file",
            "blob",
            &format!("refs/bay/changes/{id}:change.json"),
        ],
    );
    let record: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(record["bay_version"], env!("CARGO_PKG_VERSION"), "{record}");
}
