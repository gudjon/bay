//! G1164 (a check's owner asked which checks catch failures, and no read counted a check's
//! refusals): `bay status --checks` names each check of the policy at main's tip with how many
//! changes it refused in the last 30 days and its newest refusal. A check that never refused
//! reads 0, and a check its refusal names `not_run` is never counted.
//!
//! Guards to mutate, in `src/log.rs` `refusals_since`: read no `event check_failed` commit,
//! or read the logs from a time after now.

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use serde_json::Value;

use support::{TestBox, check_files, passing_result, result_json};

/// A second check, `lint`, that always passes, run by the same adapter.
const LINT: &str = "\n[[check]]\nid = \"lint\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\n";

/// `tests` fails while `src/bad.rs` is in the tree; `lint` always passes.
const BEFORE: &str =
    r#"fail=no; case "$req" in *'"plan":{"id":"tests"'*) [ -f src/bad.rs ] && fail=yes ;; esac"#;

/// The row of `check` in `bay status --checks`, and the whole read.
fn row(test_box: &TestBox, repo: &std::path::Path, check: &str) -> (Value, Value) {
    let read = test_box.bay_ok(repo, &["status", "--checks"]);
    let row = read["detail"]["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no checks: {read}"))
        .iter()
        .find(|row| row["check"] == check)
        .unwrap_or_else(|| panic!("no row for {check}: {read}"))
        .clone();
    (row, read)
}

#[test]
fn a_checks_read_counts_each_checks_refusals() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let pass = passing_result(1);
    let fail = pass.replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    assert_ne!(pass, fail, "the failing result must differ: {fail}");
    let result = format!("if [ \"$fail\" = yes ]; then {fail}; else {pass}; fi");
    let mut files = check_files(BEFORE, &result, 1, 60);
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str(LINT);
        }
    }
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let submit = |name: &str, file: &str| {
        let started = test_box.bay_ok(&repo, &["start", name, "--paths", "src"]);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        std::fs::write(view.join(file), "x\n").unwrap();
        let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
        (started["change"].as_str().unwrap().to_owned(), code, merged)
    };

    // GIVEN no change was refused yet
    // THEN each check reads 0, with no last refusal
    let (tests, read) = row(&test_box, &repo, "tests");
    assert_eq!(tests["refused"], 0, "{read}");
    assert!(tests["last"].is_null(), "{read}");
    assert_eq!(tests["stage"], "pre", "{read}");
    assert_eq!(read["detail"]["unnamed"], 0, "{read}");

    // WHEN a change whose tree fails tests is refused
    let (bad, code, merged) = submit("bad", "src/bad.rs");
    assert_eq!(code, 10, "{merged}");
    assert_eq!(merged["reason"], "CHECK_FAILED", "{merged}");
    // THEN tests refused one change, named as its last; lint, which passed or never ran, none
    let (tests, read) = row(&test_box, &repo, "tests");
    assert_eq!(tests["refused"], 1, "{read}");
    assert_eq!(tests["flaky"], 0, "{read}");
    assert_eq!(tests["last"]["change"], bad.as_str(), "{read}");
    assert!(tests["last"]["at"].is_string(), "{read}");
    let (lint, read) = row(&test_box, &repo, "lint");
    assert_eq!(lint["refused"], 0, "{read}");
    let said = read["say"].as_str().unwrap_or_default();
    assert!(
        said.starts_with("Of 2 checks, 1 refused a change"),
        "{read}"
    );

    // WHEN a change that passes both lands
    let (_, code, merged) = submit("good", "src/good.rs");
    assert_eq!(code, 0, "{merged}");
    // THEN the count stays one
    let (tests, read) = row(&test_box, &repo, "tests");
    assert_eq!(tests["refused"], 1, "{read}");
}
