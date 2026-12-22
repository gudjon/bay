//! G1256 (a fleet finding, 2026-12-21: a red of one unit read back through hours of failures of
//! other units, took their first as its own first failure, and asked its pass to pass all of them,
//! so its range held merges that broke nothing of it). An older failure of other units is the
//! red's pass when its runs passed each unit the red fails; when none ran them, the walk reads
//! past it and names it in `suspect.other_failed`. A bisect step answers the units it asked, not
//! the others its run failed.
//!
//! Guards to mutate: in `src/red.rs`, `older_failure` always `Same` (the first two cases name
//! `other` as the first failure, or its culprit); in `src/bisect.rs`, `fails` without its
//! `named` test (the bisect names `other`).

#![cfg(unix)]

use crate::g1202_a_pass_that_never_ran_the_failing_unit_is_no_pass_of_it::{
    Trunk, bisect_rows, mark, trunk,
};

use crate::support::result_json;

use std::path::PathBuf;

use serde_json::{Value, json};

/// One run of `suite` on landing `commit`, by name: it runs the units of each path changed since
/// the check was added, so t1 and t2.
fn run_on(trunk: &Trunk, commit: &str) {
    let ran = trunk.test_box.bay_ok(
        &trunk.repo,
        &[
            "runner", "run", "--once", "--check", "suite", "--tip", commit,
        ],
    );
    assert_eq!(ran["detail"]["named"]["check"], "suite", "{ran}");
}

/// Lands `next` with `files` as the fix of `red`, the change that turned `suite` red: a fix lands
/// though its own run fails a unit. Its change id and its commit on main.
fn land_fix(trunk: &Trunk, red: &str, files: &[(&str, &str)]) -> (String, String) {
    let mut start = vec!["start", "next", "--fixes", red, "--paths"];
    start.extend(files.iter().map(|(path, _)| *path));
    let started = trunk.test_box.bay_ok(&trunk.repo, &start);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    for (path, text) in files {
        let file = view.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let (code, landed) = result_json(trunk.test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    (id, landed["detail"]["commit"].as_str().unwrap().to_owned())
}

/// `next` sets t1 to fail and t2 to pass, on `src/`.
const NEXT: [(&str, &str); 3] = [
    ("units/t1", "fail\n"),
    ("units/t2", "pass\n"),
    ("src/two.rs", "fn two() {}\n"),
];

#[test]
fn an_older_failure_that_passed_the_reds_unit_is_its_pass() {
    // GIVEN `other` sets t2 to fail, and `next` sets t1 to fail and t2 to pass
    let trunk = trunk(false);
    trunk.add_suite();
    trunk.land_and_run("good", &[("src/one.rs", "fn one() {}\n")]);
    let other = trunk.land(
        "other",
        &[
            ("units/t2", "fail\n"),
            ("src/x.rs", "fn x() {}\n"),
            ("lib/x.rs", "fn x() {}\n"),
        ],
    );
    let next = trunk.land("next", &NEXT);
    trunk.suite_pass();

    // AND a run on `other` passed t1 and failed t2
    run_on(&trunk, &other.1);

    // WHEN the red is read THEN `other` is t1's pass, and `next`, right above it, broke t1
    let red = trunk.red();
    assert_eq!(red.len(), 1, "{red:?}");
    let suspect = &red[0]["suspect"];
    assert_eq!(suspect["last_passed"], mark(&other), "{red:?}");
    assert_eq!(suspect["passed_units"], json!(["t1"]), "{red:?}");
    assert_eq!(red[0]["culprit"]["merge"], next.1.as_str(), "{red:?}");
    let said = red[0]["say"].as_str().unwrap();
    assert!(
        said.contains("failed on other units and passed t1"),
        "{said}"
    );
}

#[test]
fn an_older_failure_that_never_ran_the_reds_unit_is_read_past() {
    // GIVEN `other` changes `lib/` alone and sets both units to fail, so its run fails t2 and
    // never runs t1; `next` changes `src/`, and its run fails t1 and passes t2
    let trunk = trunk(false);
    trunk.add_suite();
    let good = trunk.land_and_run("good", &[("src/one.rs", "fn one() {}\n")]);
    let other = trunk.land_and_run(
        "other",
        &[
            ("units/t1", "fail\n"),
            ("units/t2", "fail\n"),
            ("lib/x.rs", "fn x() {}\n"),
        ],
    );
    let next = land_fix(
        &trunk,
        &other.0,
        &[("units/t2", "pass\n"), ("src/two.rs", "fn two() {}\n")],
    );
    trunk.suite_pass();

    // WHEN the red is read THEN t1 was first seen failing at `next`, its pass is `good`, and no
    // culprit is named
    let red = trunk.red();
    assert_eq!(red.len(), 1, "{red:?}");
    let suspect = &red[0]["suspect"];
    assert_eq!(red[0]["culprit"], Value::Null, "{red:?}");
    assert_eq!(suspect["first_failed"], mark(&next), "{red:?}");
    assert_eq!(suspect["last_passed"], mark(&good), "{red:?}");
    assert_eq!(
        suspect["merges"],
        json!([mark(&other), mark(&next)]),
        "{red:?}"
    );

    // AND it names the failure it read past, with the unit that failed there
    assert_eq!(
        suspect["other_failed"],
        json!({"merge": other.1, "change": other.0, "units": ["t2"]}),
        "{red:?}"
    );
    let said = red[0]["say"].as_str().unwrap();
    assert!(said.contains("on t2 alone, another cause"), "{said}");
}

#[test]
fn a_bisect_step_that_fails_another_unit_passes_the_unit_it_asked() {
    // GIVEN `other` changes `lib/` alone and breaks t2, `next` breaks t1, on a trunk that
    // bisects its post checks, and the run on `other` failed t2 and never ran t1
    let trunk = trunk(true);
    trunk.add_suite();
    trunk.land_and_run("good", &[("src/one.rs", "fn one() {}\n")]);
    let other = trunk.land_and_run(
        "other",
        &[("units/t2", "fail\n"), ("lib/x.rs", "fn x() {}\n")],
    );
    let next = land_fix(&trunk, &other.0, &NEXT);

    // WHEN runner passes run the tip and bisect its red
    let mut reports = Vec::new();
    for _ in 0..5 {
        reports.extend(bisect_rows(&trunk.pass()));
    }

    // THEN the bisect's step on `other` passed t1, and the bisect names `next`
    let report = reports
        .iter()
        .flat_map(|rows| rows.as_array().unwrap())
        .find(|row| row["outcome"] == "culprit")
        .unwrap_or_else(|| panic!("no bisect named a culprit: {reports:?}"));
    assert_eq!(report["culprit"], mark(&next), "{reports:?}");
    assert_eq!(report["tested"][0]["verdict"], "pass", "{reports:?}");
    let red = trunk.red();
    assert_eq!(red.len(), 1, "{red:?}");
    assert_eq!(red[0]["culprit"]["merge"], next.1.as_str(), "{red:?}");
    assert_eq!(red[0]["suspect"]["last_passed"], mark(&other), "{red:?}");
}
