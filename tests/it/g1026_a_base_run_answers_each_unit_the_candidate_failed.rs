//! G1026 (BACKLOG 460; a fleet finding, 2026-12-03: a batch failed one unit that was red on main
//! since an earlier landing; the base's run selected the tests of the base's own diff, which held
//! none of that unit's, so the unit counted as new and a bisect refused an innocent member). A
//! check with `baseline = "base"` asks the base about each unit the candidate failed: the base's
//! run names them in `rerun`, and a base record that ran none of them is no answer. A unit the
//! base does not have stays a new failure, as before.
//!
//! The adapter selects as a path-based one does: on the base it reports `u` only when the
//! request's `rerun` names it, and `u` fails there; on a candidate (a tree with `src/new.rs`)
//! it reports `u` failing whatever it is asked.
//!
//! Guards to mutate, in `src/check.rs`:
//! - `base_answer`: `rerun: &rerun` in the base's run (make it `asked`: the first two cases are
//!   `CHECK_FAILED`).
//! - `base_record`: `answers_units(record, rerun)` (make it `answers_units(record, &[])`: the
//!   second case reuses the first landing's record, which never ran `u`, and is `CHECK_FAILED`).
//! - `judge`: the `may_lack` filter (drop it: in the third case the base's run, asked about `v`,
//!   which the base does not have, is `unknown`, and the candidate `CHECK_UNKNOWN`), and the
//!   `may_lack` clause of `judged.gone` (drop it: the third case's base run does not name `v`
//!   gone, so a later candidate that fails `v` runs the base again).

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::g271_a_baseline_check_fails_only_on_new_failures::{records_on, result_of};
use crate::support;

use std::path::PathBuf;

use serde_json::{Value, json};
use support::{TestBox, check_files, result_json};

const BASELINE: &str = "baseline = \"base\"\n";

/// A trunk whose one required check `tests`, with `baseline = "base"`, runs `before`.
fn trunk(test_box: &TestBox, before: &str) -> (PathBuf, PathBuf) {
    let repo = test_box.repo_any("repo");
    let files: Vec<(String, String)> = check_files(before, "true", 1, 60)
        .into_iter()
        .map(|(path, text)| {
            if path == ".bay/policy.toml" {
                (path, format!("{text}{BASELINE}"))
            } else {
                (path, text)
            }
        })
        .collect();
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    (repo, test_box.path().join("repo-remote.git"))
}

/// On a candidate (a tree with `src/new.rs`) `t` passes and `u` fails; on any other tree the
/// adapter reports `t` alone, and `u` failing only when the request's `rerun` names it.
fn selecting() -> String {
    let failing = result_of(&[("t", "pass"), ("u", "product_failure")]);
    format!(
        "if [ -f src/new.rs ]; then {failing}; exit 0; fi\ncase \"$req\" in *'\"rerun\":'*'\"u\"'*) {failing} ;; *) {} ;; esac\nexit 0",
        result_of(&[("t", "pass")])
    )
}

/// The `baseline_failures` a landing names for `tests` under `coverage_gaps`.
fn baseline_failures(landed: &Value) -> Value {
    landed["detail"]["coverage_gaps"]
        .as_array()
        .and_then(|gaps| gaps.iter().find(|gap| gap["check"] == "tests"))
        .map_or(Value::Null, |gap| gap["baseline_failures"].clone())
}

/// Whether `record` holds unit `id` with `verdict`.
fn holds(record: &Value, id: &str, verdict: &str) -> bool {
    record["units"].as_array().is_some_and(|units| {
        units
            .iter()
            .any(|unit| unit["id"] == id && unit["verdict"] == verdict)
    })
}

#[test]
fn the_base_run_is_asked_the_unit_the_candidate_failed() {
    let test_box = TestBox::new();
    let (repo, remote) = trunk(&test_box, &selecting());
    let seed_tree = test_box.git_bare(&remote, &["rev-parse", "main^{tree}"]);
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "a failure main has failed the candidate: {landed}");
    assert_eq!(landed["decision"], "merged", "{landed}");
    assert_eq!(baseline_failures(&landed), json!(["u"]), "{landed}");
    let base_run = records_on(&test_box, &remote, &seed_tree)
        .into_iter()
        .find(|record| record["check"]["id"] == "tests")
        .unwrap_or_else(|| panic!("no run of tests on the base {seed_tree}"));
    assert!(
        holds(&base_run, "u", "product_failure"),
        "the base's run did not run u: {base_run}"
    );
}

#[test]
fn a_base_landing_that_never_ran_the_failing_unit_is_no_answer() {
    let test_box = TestBox::new();
    let (repo, remote) = trunk(&test_box, &selecting());
    // A first change on a file that selects no `u` lands: the record of `tests` on main's new
    // tip is its own run, which reports `t` alone.
    let started = test_box.bay_ok(&repo, &["start", "G1026-FIRST", "--paths", "src/"]);
    let first = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(first.join("src/w.rs"), "fn w() {}\n").unwrap();
    let (code, landed) = result_json(test_box.bay(&first).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    let first_tree = test_box.git_bare(&remote, &["rev-parse", "main^{tree}"]);
    let own = records_on(&test_box, &remote, &first_tree)
        .into_iter()
        .find(|record| record["check"]["id"] == "tests" && record["verdict"] == "pass")
        .unwrap_or_else(|| panic!("no passing tests record on the first landing {first_tree}"));
    assert!(!holds(&own, "u", "product_failure"), "{own}");

    // The second change fails `u`. Its base is the first landing, whose own record never ran
    // `u`: the base runs again, asked `u`, and `u` fails there too.
    let (_, second) = test_box.start_and_edit(&repo);
    let (code, landed) = result_json(test_box.bay(&second).args(["merge", "--wait"]));
    assert_eq!(
        code, 0,
        "the base's own record, which never ran u, counted it new: {landed}"
    );
    assert_eq!(landed["decision"], "merged", "{landed}");
    assert_eq!(baseline_failures(&landed), json!(["u"]), "{landed}");
    let base_run = records_on(&test_box, &remote, &first_tree)
        .into_iter()
        .find(|record| {
            record["check"]["id"] == "tests"
                && record["id"]
                    .as_str()
                    .is_some_and(|id| id.contains("-baseline-"))
        })
        .unwrap_or_else(|| panic!("no second run of tests on the first landing {first_tree}"));
    assert!(
        holds(&base_run, "u", "product_failure"),
        "the base's run did not run u: {base_run}"
    );
}

#[test]
fn a_unit_the_base_does_not_have_stays_a_new_failure() {
    let test_box = TestBox::new();
    // The candidate adds `v`, which fails; the base has no `v`, and its run, asked `v`,
    // reports `t` alone and names no unit gone.
    let before = format!(
        "if [ -f src/new.rs ]; then {}; exit 0; fi\n{}; exit 0",
        result_of(&[("t", "pass"), ("v", "product_failure")]),
        result_of(&[("t", "pass")])
    );
    let (repo, remote) = trunk(&test_box, &before);
    let seed = test_box.git_bare(&remote, &["rev-parse", "main"]);
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, refused) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");
    assert_eq!(test_box.git_bare(&remote, &["rev-parse", "main"]), seed);
    let check = refused["detail"]["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["check"] == "tests"))
        .unwrap_or_else(|| panic!("tests is not named: {refused}"));
    assert_eq!(
        check["reasons"],
        json!([{"unit": "v", "verdict": "product_failure", "reason": "v broke"}]),
        "{refused}"
    );
    // The base's run names `v` gone, so it answers `v` for the next candidate that fails it.
    let seed_tree = test_box.git_bare(&remote, &["rev-parse", "main^{tree}"]);
    let base_run = records_on(&test_box, &remote, &seed_tree)
        .into_iter()
        .find(|record| record["check"]["id"] == "tests")
        .unwrap_or_else(|| panic!("no run of tests on the base {seed_tree}"));
    assert_eq!(base_run["gone"], json!(["v"]), "{base_run}");
}
