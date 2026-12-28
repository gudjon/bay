//! G1365 (a review of another tool's messages to agents, 2026-12-28: `bay land`, renamed in 0.3.0,
//! was answered with clap's nearest spelling, `abandon`, and `bay help merge --json` with all of
//! bay). A renamed command names its new one, and help answers what it was asked.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/main.rs` `parse`: drop the `retired` branch (`land` is answered with `abandon`).
//! - `src/main.rs` `help`: drop the `contract::part` branch (help of one command is not JSON).
//! - `src/contract.rs` `part`: keep every command's row.

use crate::support;

use support::TestBox;

#[test]
fn a_renamed_command_names_its_new_one() {
    let case = TestBox::new();
    for (old, now) in [
        ("land", "`bay merge`"),
        ("watch", "`bay status --since`"),
        ("executor", "`bay runner`"),
        ("adapter", "`bay plugin`"),
    ] {
        let out = case.bay(case.path()).arg(old).output().unwrap();
        let said = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2), "{said}");
        assert!(said.contains(now), "{said}");
        assert!(!said.contains("abandon"), "{said}");
    }
}

#[test]
fn an_unknown_command_keeps_its_nearest_spelling() {
    let case = TestBox::new();
    let out = case.bay(case.path()).arg("mrege").output().unwrap();
    let said = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(2), "{said}");
    assert!(said.contains("merge"), "{said}");
}

#[test]
fn help_as_json_answers_the_part_it_was_asked() {
    let case = TestBox::new();
    let names = |detail: &serde_json::Value| -> Vec<String> {
        let rows = detail["commands"].as_array().unwrap().iter();
        rows.map(|row| row["command"].as_str().unwrap().to_owned())
            .collect()
    };
    let merge = case.bay_ok(case.path(), &["help", "merge"]);
    assert_eq!(names(&merge["detail"]), ["merge"], "{merge}");
    let host = case.bay_ok(case.path(), &["help", "host"]);
    let host = names(&host["detail"]);
    assert!(host.iter().any(|name| name == "host serve"), "{host:?}");
    assert!(host.iter().all(|name| name.starts_with("host")), "{host:?}");
    let reason = case.bay_ok(case.path(), &["help", "CHECK_FAILED"]);
    let rows = reason["detail"]["reasons"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{reason}");
    assert_eq!(rows[0]["code"], "CHECK_FAILED");
}
