//! G1271 (a fleet finding, 2026-12-22: on a box whose other work also runs at niceness 19, a check
//! got no more CPU than a background job). A box names the niceness of its checks with the Git
//! config `bay.checkNice`, a whole number from 0 to 19; bay adds it to its own. The record of each
//! check names it in `check_nice`. Any other value refuses the check by name, and `bay doctor` shows
//! it in its `check-nice` row. Without the setting a check runs at niceness 19 (G1111).
//!
//! The guards to mutate: in `src/check.rs`, `lowered` takes the box's level (use 19 always, and the
//! check runs at 19) and skips `ionice` below 19; `niceness` refuses a value out of range (drop the
//! filter, and 20 is not refused by name); `evidence` inserts `CHECK_NICE`.

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::{TestBox, check_files, passing_result, result_json, row};

/// The niceness of a process this test starts, as `nice` prints it.
fn own_niceness() -> i32 {
    let ran = Command::new("nice").output().unwrap();
    String::from_utf8_lossy(&ran.stdout).trim().parse().unwrap()
}

/// Whether this test runs in the idle I/O class: bay and its checks are then in it too.
fn own_io_is_idle() -> bool {
    Command::new("ionice")
        .args(["-p", &std::process::id().to_string()])
        .output()
        .is_ok_and(|ran| String::from_utf8_lossy(&ran.stdout).trim() == "idle")
}

fn set_nice(test_box: &TestBox, value: &str) {
    test_box.git_ok(
        test_box.path(),
        &["config", "--global", "bay.checkNice", value],
    );
}

/// A trunk whose one check passes only at niceness `nice` and, below 19, outside the idle I/O class.
/// Returns (repo, view).
fn submitted(test_box: &TestBox, nice: i32) -> (PathBuf, PathBuf) {
    // The check may be in the idle I/O class at niceness 19, or where this test is in it.
    let io_ok = if own_io_is_idle() { "true" } else { "false" };
    let before = "n=$(nice); io=$(ionice -p $$ 2>/dev/null)";
    let pass = passing_result(1);
    let fail = pass.replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    let result = format!(
        "if [ \"$n\" = '{nice}' ] && {{ [ \"$n\" = 19 ] || [ \"$io\" != idle ] || {io_ok}; }}; then {pass}; else \
         {fail}; fi"
    );
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files(before, &result, 1, 60),
    );
    let (_, view) = test_box.start_and_edit(&repo);
    (repo, view)
}

/// Every evidence record in `repo`'s notes, as one text.
fn records(test_box: &TestBox, repo: &Path) -> String {
    let refs = test_box.git_ok(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/notes/bay/evidence/",
        ],
    );
    refs.lines()
        .flat_map(|notes_ref| {
            test_box
                .git_ok(
                    repo,
                    &["ls-tree", "-r", "--format=%(objectname)", notes_ref],
                )
                .lines()
                .map(|blob| test_box.git_ok(repo, &["cat-file", "blob", blob]))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn a_box_niceness_is_the_checks_and_its_record_names_it() {
    // GIVEN a box that sets niceness 3 for its checks
    let test_box = TestBox::new();
    set_nice(&test_box, "3");
    let (repo, view) = submitted(&test_box, (own_niceness() + 3).min(19));

    // WHEN a change is merged
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));

    // THEN its check ran at that niceness, and the record names the setting
    assert_eq!(
        code, 0,
        "the check did not run at the box's niceness: {landed}"
    );
    assert_eq!(landed["decision"], "merged", "{landed}");
    let records = records(&test_box, &repo);
    assert!(records.contains("\"check_nice\":3"), "{records}");
}

#[test]
fn a_niceness_of_0_leaves_the_check_at_bays_own() {
    let test_box = TestBox::new();
    set_nice(&test_box, "0");
    let (_repo, view) = submitted(&test_box, own_niceness());
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(
        code, 0,
        "the check did not run at bay's own niceness: {landed}"
    );
}

#[test]
fn a_value_that_is_not_a_niceness_refuses_the_check_and_doctor_names_it() {
    for value in ["-5", "20", "low"] {
        let test_box = TestBox::new();
        let (repo, view) = submitted(&test_box, 19);
        let (_, result) = result_json(test_box.bay(&repo).arg("doctor"));
        assert!(
            result["detail"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["name"] != "check-nice"),
            "a box that sets none has the row: {result}"
        );
        set_nice(&test_box, value);
        let (code, refused) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 10, "{value} did not refuse the check: {refused}");
        assert_eq!(refused["reason"], "CHECK_UNKNOWN", "{refused}");
        let text = refused.to_string();
        assert!(
            text.contains("bay.checkNice") && text.contains("is not a niceness"),
            "the refusal does not name {value}: {refused}"
        );
        let (_, result) = result_json(test_box.bay(&repo).arg("doctor"));
        assert_eq!(row(&result, "check-nice")["state"], "degraded", "{result}");
    }
}
