//! G1239 (a fleet reading, 2026-12-17: a check failed on a candidate, and its run on the base took
//! 1320 s and 1593 s for the base's whole selection, where the failed units alone took 133 s and
//! 35 s; the line waited). A check with `baseline = "base"` names the failed units in `only` on its
//! run on the base, so an adapter may run them alone. The policy's minimum does not bind that run,
//! its record answers the next candidate on that base, and it is never the check's own record on
//! that tree. An adapter that ignores `only` is judged as before (g1026).
//!
//! The adapter reports `t`, `u` and `v` on a candidate (a tree with `src/new.rs`), `u` and `v`
//! failing. Asked `only`, it reports `u` failing, and says nothing of `v`, which the base lacks.
//! On the base without `only` it answers nothing at all.
//!
//! Guards to mutate:
//! - `src/check.rs`, `request`: `if candidate.only` (make it `false`: the base's run answers
//!   nothing, and the first merge is `CHECK_UNKNOWN`).
//! - `src/check.rs`, `floor_of`: `else if only` (make it `false`: a base run that passes its 1 unit
//!   is under the policy's 3, and the merge of the second test is `CHECK_UNKNOWN`).
//! - `src/check.rs`, `base_answer`: `if on.only` (make it `false`: the record is a `check`).
//! - `src/policy.rs`, `answers_base`: `record.kind != KIND_BASE` (make it `true`: the second
//!   candidate runs the check on the base again).

// The case runs a shell adapter, so it runs on Unix only.
#![cfg(unix)]

use crate::g271_a_baseline_check_fails_only_on_new_failures::{records_on, result_of};
use crate::support;

use serde_json::{Value, json};
use support::{TestBox, check_files, result_json};

#[test]
fn the_base_run_names_only_the_failed_units_and_its_record_answers_the_base_alone() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let before = format!(
        "case \"$req\" in *'\"only\":[\"u\",\"v\"]'*) {}; exit 0 ;; esac\nif [ -f src/new.rs ]; then {}; exit 0; fi",
        result_of(&[("u", "product_failure")]),
        result_of(&[
            ("t", "pass"),
            ("u", "product_failure"),
            ("v", "product_failure")
        ]),
    );
    let files: Vec<(String, String)> = check_files(&before, "true", 3, 60)
        .into_iter()
        .map(|(path, text)| {
            if path == ".bay/policy.toml" {
                (path, format!("{text}baseline = \"base\"\n"))
            } else {
                (path, text)
            }
        })
        .collect();
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let remote = test_box.path().join("repo-remote.git");
    let base_tree = test_box.git_bare(&remote, &["rev-parse", "main^{tree}"]);

    // WHEN two candidates on one base each fail `u`, which the base fails, and `v`, which it lacks
    for nth in 0..2 {
        let (_, view) = test_box.start_and_edit(&repo);
        std::fs::write(view.join("src/nth.rs"), format!("fn nth{nth}() {{}}\n")).unwrap();
        let (code, refused) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
        // THEN `v` alone is new
        assert_eq!(code, 10, "{refused}");
        assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");
        let check = refused["detail"]["checks"]
            .as_array()
            .and_then(|checks| checks.iter().find(|check| check["check"] == "tests"))
            .unwrap_or_else(|| panic!("tests is not named: {refused}"));
        assert_eq!(
            check["reasons"],
            json!([{"unit": "v", "verdict": "product_failure", "reason": "v broke"}]),
            "{refused}"
        );
    }

    // AND the base ran once, asked the two units alone, in a record that is no `check`
    let on_base: Vec<Value> = records_on(&test_box, &remote, &base_tree)
        .into_iter()
        .filter(|record| record["check"]["id"] == "tests")
        .collect();
    assert_eq!(on_base.len(), 1, "{on_base:#?}");
    assert_eq!(on_base[0]["kind"], "base", "{on_base:#?}");
    assert_eq!(on_base[0]["gone"], json!(["v"]), "{on_base:#?}");
    assert_eq!(
        on_base[0]["units"].as_array().map(Vec::len),
        Some(1),
        "{on_base:#?}"
    );
}

#[test]
fn a_failed_unit_that_passes_on_the_base_is_the_changes_own() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    // GIVEN a policy minimum of 3, and a base that passes the one failed unit it is asked
    let before = format!(
        "case \"$req\" in *'\"only\":[\"u\"]'*) {}; exit 0 ;; esac\nif [ -f src/new.rs ]; then {}; exit 0; fi",
        result_of(&[("u", "pass")]),
        result_of(&[("t", "pass"), ("u", "product_failure"), ("v", "pass")]),
    );
    let files: Vec<(String, String)> = check_files(&before, "true", 3, 60)
        .into_iter()
        .map(|(path, text)| {
            if path == ".bay/policy.toml" {
                (path, format!("{text}baseline = \"base\"\n"))
            } else {
                (path, text)
            }
        })
        .collect();
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);

    // WHEN a candidate fails it
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, refused) = result_json(test_box.bay(&view).args(["merge", "--wait"]));

    // THEN the base's answer of 1 unit is an answer, and the failure is the change's own
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");
}
