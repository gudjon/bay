//! G1348 (seen 2026-12-27 on a loaded machine: a red whose unit no older run had asked was read
//! back through thousands of landings, one evidence read each, by every status and sweep that ran,
//! for up to 13 minutes, and none kept what it read). The walk past runs that never ran a red's
//! unit reads the landings it asks next in one batch, and the judgement keeps each answer.
//!
//! Guards to mutate: in `src/red.rs`, `passed_asked`'s `ahead` never doubled (one read a landing);
//! `kept` always false (the kept answer is not read).

#![cfg(unix)]

use crate::g1202_a_pass_that_never_ran_the_failing_unit_is_no_pass_of_it::{Trunk, mark, trunk};

use serde_json::{Value, json};

/// The merges that run `suite` without t1.
const QUIET: usize = 6;

/// The red rows of `suite`, judged in a new listing, and how many evidence reads that took.
fn judged(trunk: &Trunk, name: &str) -> (Vec<Value>, usize) {
    let _ = std::fs::remove_dir_all(trunk.repo.join(".git/bay/status-answers"));
    let trace = trunk.repo.join(format!(".git/{name}"));
    let output = trunk
        .test_box
        .bay(&trunk.repo)
        .args(["status", "--json"])
        .env("BAY_TEST_GIT_TRACE", &trace)
        .output()
        .unwrap();
    let said: Value = serde_json::from_slice(&output.stdout).unwrap();
    let red = said["detail"]["red"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["check"] == "suite")
        .cloned()
        .collect();
    let reads = std::fs::read_to_string(trace)
        .unwrap()
        .lines()
        .filter(|line| line.contains("%(refname) %(tree)"))
        .count();
    (red, reads)
}

#[test]
fn a_walk_past_runs_without_the_reds_unit_reads_in_batches_and_keeps_the_answers() {
    // GIVEN a pass that ran t1, then merges whose runs never ran it, then one that breaks it
    let trunk = trunk(false);
    trunk.add_suite();
    let good = trunk.land_and_run("good", &[("src/one.rs", "fn one() {}\n")]);
    let quiet: Vec<(String, String)> = (0..QUIET)
        .map(|at| {
            let path = format!("lib/q{at}.rs");
            trunk.land_and_run(&format!("quiet{at}"), &[(path.as_str(), "fn q() {}\n")])
        })
        .collect();
    trunk.land_and_run(
        "breaks",
        &[("units/t1", "fail\n"), ("src/two.rs", "fn two() {}\n")],
    );

    // WHEN the red is judged with nothing kept, then from what that judgement kept
    let saved = trunk.repo.join(".git/bay/red-judged.json");
    let _ = std::fs::remove_file(&saved);
    let (red, whole) = judged(&trunk, "trace-whole");
    let (again, kept) = judged(&trunk, "trace-kept");

    // THEN both read past every quiet merge to the pass that ran t1
    assert_eq!(red.len(), 1, "{red:?}");
    assert_eq!(red[0]["suspect"]["last_passed"], mark(&good), "{red:?}");
    assert_eq!(again, red);

    // AND the walk took three batches (one, two and four landings) beside the read of the answers
    assert!(
        whole <= kept + 4,
        "{whole} evidence reads, {kept} from kept"
    );

    // AND each quiet merge's kept answer says that no run there passed t1
    let mut judgement: Value =
        serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    for (_, merge) in &quiet {
        let row = suite_row(&mut judgement, merge);
        assert_eq!(row["passed_asked"], json!({"t1": false}), "{row}");
    }

    // WHEN a kept answer says otherwise THEN the next judgement goes by it: it reads none again
    suite_row(&mut judgement, &quiet[2].1)["passed_asked"]["t1"] = json!(true);
    std::fs::write(&saved, judgement.to_string()).unwrap();
    let (red, _) = judged(&trunk, "trace-changed");
    assert_eq!(red[0]["suspect"]["last_passed"], mark(&quiet[2]), "{red:?}");
}

/// The row of `suite` that `judgement` keeps for landing `merge`.
fn suite_row<'a>(judgement: &'a mut Value, merge: &str) -> &'a mut Value {
    judgement["answers"][merge]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["check"] == "suite")
        .unwrap()
}
