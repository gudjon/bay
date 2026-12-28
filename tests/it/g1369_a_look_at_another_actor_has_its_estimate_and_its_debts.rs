//! G1369 (a status panel, 2026-12-28: it could not move to `bay status --actor`, which left out
//! four facts it draws). A look at another actor names, from this machine's copies: when each live
//! change is on main (`eta`), main's red checks on its paths (`red_on_paths`), the talks that
//! actor owes a reply on (`talks_owed`) and how old the copies are (`fetched_at`, `stale_s`).
//! No sentence says "you" of them: they are not the reader's.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/status.rs` `read_of_actor`: ask for no estimates, or leave out `red_on_paths`.
//! - `src/result.rs` `of_another`: always false (the reader is told to answer another's talk).

// Each case runs shell scripts (the fixture's wrappers), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use serde_json::json;
use support::plain_talk::Plain;
use support::result_json;

#[test]
fn a_look_names_the_estimate_the_debts_and_the_age_of_the_copies() {
    // GIVEN agent-b with a live change, and a talk to it that waits for its reply
    let case = Plain::approvals();
    let args = ["start", "Edit b", "--paths", "src/b.rs"];
    // In the reader's own clone, which both actors work in.
    let mut start = case.test_box.bay(&case.a);
    let (code, started) = result_json(start.env("BAY_ACTOR", "agent-b").args(args));
    assert_eq!(code, 0, "{started}");
    let (code, sent) = case.bay("agent", &["talk", "agent-b", "Which format"]);
    assert_eq!(code, 0, "{sent}");
    let (code, listed) = case.bay("agent", &["status"]);
    assert_eq!(code, 0, "{listed}");

    // WHEN agent looks at agent-b
    let (code, look) = case.bay("agent", &["status", "--actor", "agent-b"]);
    assert_eq!(code, 0, "{look}");
    let detail = &look["detail"];

    // THEN its live change says its stage, and that no red check of main is on its paths
    let row = &detail["changes"][0];
    assert_eq!(row["change"], started["change"], "{look}");
    assert_eq!(row["eta"]["stage"], "draft", "{look}");
    assert_eq!(row["red_on_paths"], json!([]), "{look}");
    // AND the talk is agent-b's to answer, and the copies have an age
    assert_eq!(
        detail["talks_owed"],
        json!([sent["detail"]["talk"]]),
        "{look}"
    );
    assert!(detail["fetched_at"].is_string(), "{look}");
    assert!(detail["stale_s"].is_u64(), "{look}");
    // AND the reader is not told to answer it
    let say = look["say"].as_str().unwrap();
    assert!(!say.contains("You owe"), "{say}");
}
