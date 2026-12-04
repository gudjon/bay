//! G1045 (a fleet finding, 2026-12-04: the newest failing landing of a red post check held one
//! record, the run before its merge, judged against its base. Its own verdict was a pass, and on
//! main a failure (G677). The next change on the check's paths was asked none of the red's units,
//! because they were read from failing records by their own verdict. Its run passed on paths that
//! no failing unit read, and that pass cleared the red on main while the failure stood.) Each
//! change on a red main is asked the red's units again, the second as the first.
//!
//! Guard to mutate: in `src/bisect.rs` `failing`, read `record.verdict` in place of
//! `record.verdict_on_main()` (the second change clears the red).

// Each case runs a shell script (the check's adapter), so these run on Unix only.
#![cfg(unix)]

use crate::g815_a_red_checks_run_before_the_merge_asks_its_failed_units_again::{
    edited, red_main, red_of,
};
use crate::support::result_json;

#[test]
fn the_second_change_on_a_red_main_is_asked_the_reds_units_again() {
    let (test_box, repo) = red_main();
    for (intent, file) in [("FIRST", "src/first.rs"), ("SECOND", "src/second.rs")] {
        let view = edited(&test_box, &repo, intent, "src/", file);

        let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));

        // Its run was asked `t1` again and failed it, as main's own run does: no worse than main.
        assert_eq!(code, 0, "{intent}: {merged}");
        assert_eq!(merged["decision"], "merged", "{intent}: {merged}");
        assert_eq!(
            red_of(&test_box, &repo),
            "suite",
            "{intent}: a run that never ran the red's failed unit cleared it"
        );
    }
}
