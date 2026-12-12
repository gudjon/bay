//! G1004: a red post check is bisected k probes a round, side by side.
//!
//! A load run (2026-12-01) found a red batch of 16 named its culprit in 4 or 5 runs one after the
//! other. A box whose runner runs `[runner] parallel_checks = k` checks at once now runs k
//! probes of a round together, at the landings nearest the points that split the range into
//! k + 1 parts. The lowest failure keeps the landings up to it, the highest pass below it the
//! landings above it, and one rerun at the suspect rules out a flake, as before.

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use serde_json::{Value, json};

use crate::g244d_a_red_post_check_names_its_culprit_by_bisection::{Trunk, trunk_with};

fn tested((change, commit): &(String, String), verdict: &str) -> Value {
    json!({"merge": commit, "change": change, "verdict": verdict})
}

/// Nine landings on `src/`, `src/l0.rs` to `src/l8.rs`; the suite fails on every tree that
/// holds `src/l3.rs`. It passed on the first and failed on the last, so the suspect range is
/// the eight after the first.
fn red_over_eight(trunk: &Trunk) -> Vec<(String, String)> {
    let landings: Vec<(String, String)> = (0..9)
        .map(|n| trunk.land(&format!("src/l{n}.rs")))
        .collect();
    trunk.suite(&landings[0].1, "pass");
    trunk.suite(&landings[8].1, "product_failure");
    landings
}

#[test]
fn four_probes_a_round_name_the_culprit_of_eight_landings_in_one_round() {
    let trunk = trunk_with("[runner]\nbisect_post = true\nparallel_checks = 4\n", &[]);
    let landings = red_over_eight(&trunk);

    // The seven landings under the failure split into five parts at l2, l3, l5 and l6: l2
    // passes and l3 fails, so one round leaves l3, and a rerun there fails again.
    let report = trunk.executor_pass().expect("the executor bisects");
    let report = &report[0];
    assert_eq!(report["outcome"], "culprit", "{report}");
    assert_eq!(
        report["culprit"]["merge"],
        landings[3].1.as_str(),
        "{report}"
    );
    assert_eq!(
        report["tested"],
        json!([
            tested(&landings[2], "pass"),
            tested(&landings[3], "product_failure"),
            tested(&landings[5], "product_failure"),
            tested(&landings[6], "product_failure"),
            tested(&landings[3], "product_failure"),
        ]),
        "{report}"
    );
    assert_eq!(report["rounds"], 1, "{report}");
    assert_eq!(report["runs"], 5, "{report}");
    assert_eq!(
        report["bound"], 9,
        "two rounds of four and one rerun: {report}"
    );

    // The culprit owns the red, as with one probe a round.
    let red = trunk.red();
    assert_eq!(red.as_array().map(Vec::len), Some(1), "{red}");
    assert_eq!(red[0]["merge"], landings[3].1.as_str(), "{red}");
    assert_eq!(red[0]["culprit"]["change"], landings[3].0.as_str(), "{red}");
    assert_eq!(
        trunk.executor_pass(),
        None,
        "a pinned range is not bisected again"
    );
}

#[test]
fn one_probe_a_round_is_the_bisection_one_landing_at_a_time() {
    let trunk = trunk_with("[runner]\nbisect_post = true\nparallel_checks = 1\n", &[]);
    let landings = red_over_eight(&trunk);

    // Midpoint l4 fails, then l2 passes, then l3 fails, and a rerun there fails again.
    let report = trunk.executor_pass().expect("the executor bisects");
    let report = &report[0];
    assert_eq!(report["outcome"], "culprit", "{report}");
    assert_eq!(
        report["tested"],
        json!([
            tested(&landings[4], "product_failure"),
            tested(&landings[2], "pass"),
            tested(&landings[3], "product_failure"),
            tested(&landings[3], "product_failure"),
        ]),
        "{report}"
    );
    assert_eq!(report["rounds"], 3, "{report}");
    assert_eq!(report["bound"], 4, "log2(8) + 1: {report}");
}
