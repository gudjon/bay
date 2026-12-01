//! G1002. A read path that refuses every check is red in a runner's doctor, and named in status.
//!
//! A box read path for checks (`bay.checkReadPath`, G285) that holds or lies in a path a check
//! never reads (the repository, a view, a key, the checks' scratch), or a value that is not
//! absolute, refuses every check on that box: each one is `infra_failure` in 0 s, and the change
//! is blocked `CHECK_UNKNOWN`. `bay doctor` reads the same refusal the runner does
//! (`check::read_path_refusal`): its `check-read-paths` row is red, reason
//! `CHECK_READ_PATH_REFUSED`, on a box that runs checks, and degraded on one that runs none. Its
//! note names the overlap, and its recovery says how to narrow the path. A refused check runs no
//! unit, so its record's `why` is its only reason: `bay status` names it on the record, as the
//! merge's refusal does.
//!
//! Found on a runner, 2026-11-30: `bay.checkReadPath = ~/.local` held the checks' scratch, every
//! check was refused for 1.5 h, doctor's row was green, and status gave `reasons: []`.
//!
//! The guards to mutate: in `src/doctor.rs`, `read_paths_row` sets the state `refused` when
//! `read_path_refusal` answers (drop the `overlap`, and the row is green); the `Err` arm's state
//! is `refused` (make it `"degraded"`, and a relative value leaves the runner's doctor ready);
//! in `src/status.rs`, `evidence_read` sets `row["why"]` (drop it, and status names no why).
//! The overlap case needs the check sandbox (with none nothing is bound, so nothing overlaps); on
//! a machine without one it is skipped, unless `BAY_REQUIRE_SANDBOX` is set.

#![cfg(unix)]

use crate::support;

use support::{TestBox, check_files, passing_result, result_json, row, unchecked_files};

fn set_read_path(test_box: &TestBox, value: &str) {
    test_box.git_ok(
        test_box.path(),
        &[
            "config",
            "--global",
            "--replace-all",
            "bay.checkReadPath",
            value,
        ],
    );
}

#[test]
fn a_read_path_over_the_checks_scratch_is_red_for_a_runner_and_degraded_for_a_view() {
    if support::sandbox().is_none() {
        eprintln!("no check sandbox on this machine; G1002 cannot run");
        return;
    }
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    // bay is set up here, so doctor reads the repository's rows.
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    // `~/.local/state` holds the checks' scratch and the views.
    set_read_path(&test_box, "~/.local/state");

    // A view runs no checks: the row says so and the box stays ready.
    let (code, result) = result_json(test_box.bay(&repo).arg("doctor"));
    assert_eq!(code, 0, "{result}");
    let paths = row(&result, "check-read-paths");
    assert_eq!(paths["state"], "degraded", "{result}");
    assert!(
        paths["note"]
            .as_str()
            .is_some_and(|note| note.contains("overlaps")),
        "{result}"
    );

    let (code, result) = result_json(test_box.bay(&repo).args(["doctor", "--role", "runner"]));
    assert_eq!(code, 10, "{result}");
    assert_eq!(result["reason"], "CHECK_READ_PATH_REFUSED", "{result}");
    let paths = row(&result, "check-read-paths");
    assert_eq!(paths["state"], "red", "{result}");
    let note = paths["note"].as_str().unwrap_or_default();
    assert!(
        note.contains("overlaps") && note.contains(".local/state"),
        "the row does not name the overlap: {result}"
    );
    assert!(
        paths["recovery"]
            .as_str()
            .is_some_and(|recovery| recovery.contains("bay.checkReadPath")),
        "{result}"
    );

    // A path apart from what a check never reads is green, and the runner is ready.
    let store = test_box.home.join(".store");
    std::fs::create_dir_all(&store).unwrap();
    set_read_path(&test_box, &store.display().to_string());
    let (code, result) = result_json(test_box.bay(&repo).args(["doctor", "--role", "runner"]));
    assert_eq!(code, 0, "{result}");
    assert_eq!(
        row(&result, "check-read-paths")["state"],
        "green",
        "{result}"
    );
}

#[test]
fn a_relative_read_path_is_red_for_a_runner_with_or_without_a_sandbox() {
    // A relative value refuses every check whatever the sandbox; a new test box chose to run
    // unsandboxed, so this runs on a machine without one too.
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    set_read_path(&test_box, "relative/store");
    let (code, result) = result_json(test_box.bay(&repo).args(["doctor", "--role", "runner"]));
    assert_eq!(code, 10, "{result}");
    assert_eq!(result["reason"], "CHECK_READ_PATH_REFUSED", "{result}");
    let paths = row(&result, "check-read-paths");
    assert_eq!(paths["state"], "red", "{result}");
    assert!(
        paths["note"]
            .as_str()
            .is_some_and(|note| note.contains("is not an absolute path")),
        "{result}"
    );
}

#[test]
fn status_names_why_a_refused_check_gave_no_answer() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("", &passing_result(1), 1, 60),
    );
    let (id, view) = test_box.start_and_edit(&repo);
    set_read_path(&test_box, "relative/store");
    let (code, refused) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "CHECK_UNKNOWN", "{refused}");

    let status = test_box.bay_ok(&repo, &["status", &id]);
    let records = status["detail"]["changes"][0]["evidence"]["records"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let record = records
        .iter()
        .find(|record| record["verdict"] == "infra_failure")
        .unwrap_or_else(|| panic!("no refused record: {status}"));
    assert_eq!(record["reasons"], serde_json::json!([]), "{status}");
    assert!(
        record["why"]
            .as_str()
            .is_some_and(|why| why.contains("bay.checkReadPath") && why.contains("relative/store")),
        "status does not name why the check was refused: {status}"
    );
}
