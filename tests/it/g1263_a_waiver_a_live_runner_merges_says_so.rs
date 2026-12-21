//! G1263 (getbay review, 2026-12-21): `bay approve --waive` on a change blocked `CHECK_UNKNOWN`
//! said its author runs `bay merge --wait`, while a runner pass asks that block again (G574, on
//! fewer than `UNKNOWN_RETRIES` unknown candidates) and the waiver changes its condition, so a
//! live runner's next pass merges it. With a live runner the waiver now says `lands_by:
//! runner` (the output word for `executor`) and "on its own", and one pass merges the change.
//!
//! Guards to mutate (each makes the case here fail):
//! - `src/approve.rs` `waive_in`: `} else if asked && runner_live(repo) {` to
//!   `} else if false {` (the waiver names its author).
//! - `src/result.rs` `answered_say`: drop the `("executor", true)` arm (the waiver says
//!   "Approved").

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use serde_json::Value;
use support::approval::{Trunk, trunk_before};
use support::result_json;

/// One runner pass in the work repository; its presence stays live for 300 s after it.
fn pass(trunk: &Trunk) -> Value {
    let (code, ran) = result_json(trunk.test_box.bay(&trunk.repo).args([
        "runner",
        "run",
        "--once",
        "--interval-s",
        "300",
    ]));
    assert_eq!(code, 0, "{ran}");
    ran
}

#[test]
fn a_waiver_a_live_runner_merges_says_so_and_one_pass_merges_it() {
    // GIVEN a waivable `tests` check with no answer for `src/unknown`, a change blocked
    // `CHECK_UNKNOWN` on one candidate, and a runner pass that leaves its presence live.
    let trunk = trunk_before("waivable = true\n", "[ -e src/unknown ] && exit 3\n");
    // As on people's machines, so the approver reads the author's evidence (G297).
    std::fs::write(&trunk.test_box.global_config, support::UNSANDBOXED_CHOICE).unwrap();
    let (id, view) = trunk.start("CARD-unknown", &["src/"], &[("src/unknown", "1\n")]);
    let (code, blocked) = trunk.land(&view);
    assert_eq!(code, 10, "{blocked}");
    assert_eq!(blocked["reason"], "CHECK_UNKNOWN", "{blocked}");
    let idle = pass(&trunk);
    let host = trunk.test_box.path().join("host.git");
    assert!(
        !trunk.test_box.trunk_change_ids(&host).contains(&id),
        "an unchanged block lands nothing: {idle}"
    );

    // WHEN the approver waives `tests`.
    let (code, waived) = trunk.approve(
        &trunk.approver_box,
        &id,
        &["--waive", "tests", "--why", "the check gave no answer"],
    );

    // THEN the answer says a runner merges it, and one pass does.
    assert_eq!(code, 0, "{waived}");
    assert_eq!(waived["detail"]["lands_by"], "runner", "{waived}");
    let say = waived["say"].as_str().unwrap_or_default();
    assert!(say.starts_with("Waived"), "{waived}");
    assert!(say.contains("on its own"), "{waived}");
    let ran = pass(&trunk);
    assert!(
        trunk.test_box.trunk_change_ids(&host).contains(&id),
        "the runner's pass merged nothing: {ran}"
    );
}
