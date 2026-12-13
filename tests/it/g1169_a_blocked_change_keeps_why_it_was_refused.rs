//! G1169 (a fleet finding, 2026-12-13: a change whose policy named a glob in a check's `paths`
//! was blocked `POLICY_INVALID` twice; its author's `--wait` read the block another process
//! wrote, and that answer, `bay status` and the change's five receipts each named no why, so its
//! author read bay's source to find the glob). A block keeps the why its refusal named: an
//! unchanged retry and a read of the block repeat it, `bay status` names it on the operation,
//! and each receipt names it.
//!
//! Guards to mutate, in `src/publish.rs`: `persist_attempt` leaving `blocked_why` out (the
//! first case's status and retry name no why), and `config_gate` leaving it out (the second
//! case's status names none); in `src/status.rs`: the operation leaving out `why` (both
//! cases), and `receipts_of` reading `unknown_why` alone (the first case's receipts).

use crate::support;

use std::path::PathBuf;

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// A repository with one check, and a change that edits `.bay/`. Returns the box, the
/// repository, the change id and its view.
fn change_to_bay() -> (TestBox, PathBuf, String, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let started = test_box.bay_ok(&repo, &["start", "BAY-1", "--paths", ".bay/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    (test_box, repo, id, view)
}

/// The operation `bay status <id>` reads, and the change's receipts.
fn status(test_box: &TestBox, repo: &std::path::Path, id: &str) -> (Value, Vec<Value>) {
    let status = test_box.bay_ok(repo, &["status", id]);
    let row = &status["detail"]["changes"][0];
    let receipts = row["receipts"].as_array().cloned().unwrap_or_default();
    (row["operation"].clone(), receipts)
}

fn names(value: &Value, text: &str) -> bool {
    value.as_str().is_some_and(|why| why.contains(text))
}

#[test]
fn a_policy_that_names_a_glob_in_paths_keeps_why_it_was_refused() {
    let (test_box, repo, id, view) = change_to_bay();
    // GIVEN a change whose own policy names a glob in a check's paths
    let policy = std::fs::read_to_string(view.join(".bay/policy.toml")).unwrap();
    let policy = policy.replacen("revision = 1", "revision = 2", 1);
    std::fs::write(
        view.join(".bay/policy.toml"),
        format!("{policy}paths = [\"src/*.rs\"]\n"),
    )
    .unwrap();

    // WHEN it is refused
    let (code, refused) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "POLICY_INVALID", "{refused}");
    assert!(names(&refused["detail"]["why"], "glob"), "{refused}");

    // THEN bay status names why on the operation, and on each receipt of the refusal
    let (op, receipts) = status(&test_box, &repo, &id);
    assert_eq!(op["outcome"], "POLICY_INVALID", "{op}");
    assert!(names(&op["why"], "glob"), "{op}");
    for receipt in receipts
        .iter()
        .filter(|receipt| receipt["reason"] == "POLICY_INVALID")
    {
        assert!(names(&receipt["why"], "glob"), "{receipt}");
    }

    // AND an unchanged retry, which runs nothing, repeats it
    let (code, again) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 10, "{again}");
    assert_eq!(again["reason"], "POLICY_INVALID", "{again}");
    assert_eq!(again["detail"]["unchanged"], true, "{again}");
    assert!(names(&again["detail"]["why"], "glob"), "{again}");
}

#[test]
fn a_config_that_does_not_load_keeps_why_it_was_refused() {
    let (test_box, repo, id, view) = change_to_bay();
    // GIVEN a change that edits the config into one bay cannot load
    let config = std::fs::read_to_string(view.join(".bay/config.toml")).unwrap();
    std::fs::write(
        view.join(".bay/config.toml"),
        format!("not_a_bay_key = 1\n{config}"),
    )
    .unwrap();

    // WHEN it is refused
    let (_, refused) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(refused["reason"], "POLICY_INVALID", "{refused}");

    // THEN bay status names why on the operation
    let (op, _) = status(&test_box, &repo, &id);
    assert_eq!(op["outcome"], "POLICY_INVALID", "{op}");
    assert!(names(&op["why"], "not_a_bay_key"), "{op}");
}
