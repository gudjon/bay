//! G1019 (BACKLOG 441, a fleet finding, 2026-12-02: a post check that wakes on its own paths had
//! no answer on main's newest 64 landings, and both runners of its environment ran it on one tip,
//! 587 s each, 4 s apart). G822 gave a post check to its owner only once some producer had
//! answered it on main's newest landings, so a check that its paths seldom wake ran on every
//! runner that served it. With no answer there, the owner runs it alone, until a landing that wakes
//! it is as old as the check's timeout; past that, any runner runs it.
//!
//! Guards to mutate: in `bisect::left_to` (`src/bisect.rs`), run the check at once when no
//! landing answered it, and the first case runs it beside its live owner; drop the `overdue` test
//! there, and the second case waits on an owner that gave no answer within the check's timeout.

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use support::TestBox;

use crate::g822_a_post_check_runs_on_one_live_runner::{land, ran_post, runs_of, two_runners_with};

/// The check wakes on `src/` alone.
const WAKES: &str = "when_paths = [\"src/**\"]\n";

#[test]
fn a_post_check_no_landing_answered_runs_on_its_owner_alone() {
    // GIVEN two runners, and an owner that is live and has answered nothing: its one pass came
    // after a landing that does not wake the check
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners_with(&test_box, 600, "", WAKES);
    land(&test_box, &owner, "notes.md", "notes.md");
    assert_eq!(
        ran_post(&test_box, &owner, 0),
        "",
        "the check ran off its paths"
    );

    // WHEN a landing wakes the check, and the runner that does not own it comes first
    land(&test_box, &owner, "src", "src/s0.rs");

    // THEN it leaves the check to its owner, which runs it
    assert_eq!(
        ran_post(&test_box, &other, 0),
        "",
        "a runner ran a post check no landing answered beside its live owner"
    );
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    assert_eq!(runs_of(&runs), 1, "one tip, one run");
}

#[test]
fn a_post_check_no_landing_answered_runs_on_another_past_its_timeout() {
    // GIVEN two runners and a check with a 5 s timeout that no landing answered
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners_with(&test_box, 5, "", WAKES);
    land(&test_box, &owner, "notes.md", "notes.md");
    assert_eq!(
        ran_post(&test_box, &owner, 0),
        "",
        "the check ran off its paths"
    );
    land(&test_box, &owner, "src", "src/s0.rs");

    // WHEN the runner that does not own it comes 5 s on: the owner still reads live, and the
    // landing that woke the check is as old as its timeout
    // THEN it runs the check
    assert_eq!(
        ran_post(&test_box, &other, 5),
        "suite",
        "a post check waited past its timeout on an owner that gave no answer"
    );
    assert_eq!(runs_of(&runs), 1);
}
