//! G1017 (BACKLOG 438, a fleet ask, 2026-12-02: a person reaches the fleet's sessions from their
//! own account, and main's history is to name the person each change was done for). A start
//! whose environment names a person (`BAY_REQUESTER`) keeps the name in its change record, and
//! the landing names it in the requester trailer: `Requested-by`, unless `[trailers] requester`
//! renames it. Unset or empty, no requester trailer is written.
//!
//! The guard to mutate: the requester line of `bay_message` in `src/publish.rs` (main's commit
//! then names no one).

#![cfg(unix)]

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

/// Lands one change whose start ran with `requester` as `BAY_REQUESTER` (unset for `None`),
/// under `config`; its merge runs with none. Returns the message of the trunk commit it
/// published.
fn land(requester: Option<&str>, config: Option<&str>) -> String {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    if let Some(config) = config {
        files.push((".bay/config.toml".to_owned(), config.to_owned()));
    }
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let mut start = test_box.bay(&repo);
    start.args(["start", "CARD-1", "--paths", "src/"]);
    if let Some(requester) = requester {
        start.env("BAY_REQUESTER", requester);
    }
    let (code, started) = result_json(&mut start);
    assert_eq!(code, 0, "{started}");
    let view = std::path::PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/new.rs"), "fn new() {}\n").unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    assert_eq!(landed["decision"], "merged", "{landed}");
    test_box.git_bare(&remote, &["log", "-1", "--format=%B", "main"])
}

#[test]
fn a_landing_names_the_person_its_start_named() {
    // GIVEN a start whose environment names a person WHEN its change lands, by a merge whose
    // environment names no one THEN main's commit names the person once, beside the actor.
    let message = land(Some(" Pat Doe "), None);
    let named: Vec<&str> = message
        .lines()
        .filter(|line| line.starts_with("Requested-by:"))
        .collect();
    assert_eq!(named, vec!["Requested-by: Pat Doe"], "{message}");
}

#[test]
fn a_start_that_names_no_one_lands_with_no_requester_trailer() {
    for requester in [None, Some(""), Some("  ")] {
        let message = land(requester, None);
        assert!(
            !message.contains("Requested-by:"),
            "{requester:?}: {message}"
        );
    }
}

#[test]
fn the_requester_trailer_takes_the_configured_key() {
    let message = land(
        Some("Pat Doe"),
        Some("[trailers]\nrequester = \"Asked-by\"\n"),
    );
    assert!(
        message.lines().any(|line| line == "Asked-by: Pat Doe"),
        "{message}"
    );
    assert!(!message.contains("Requested-by:"), "{message}");
}
