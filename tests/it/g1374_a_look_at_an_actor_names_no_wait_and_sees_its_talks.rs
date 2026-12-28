//! G1374 (0.7.188, seen 2026-12-28 on the first day of G1372): a second look at an actor said
//! "`bay merge --actor=NAME --wait=3600` waits for it in one call", which is no command, and
//! "Nothing changed" though the actor had answered a talk in between.
//!
//! Guards to mutate, in `src/status.rs` `unchanged`: `look` always false (the wait names the key);
//! `talks_of` left out of the print (a new talk reads as nothing changed).

// Each case runs shell scripts (the fixture's wrappers), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use serde_json::Value;
use support::plain_talk::Plain;
use support::result_json;

/// What one session sees of agent-b from the saved answer, or once it is read again.
fn look(case: &Plain, now: bool) -> Value {
    let mut status = case.test_box.bay(&case.a);
    status
        .env("BAY_ACTOR", "agent")
        .env("BAY_SESSION", "session-1374")
        .env("BAY_TEST_REFRESH_AFTER_S", "3600")
        .args(["status", "--actor", "agent-b"]);
    if !now {
        status.args(["--deadline", "0"]);
    }
    let (code, look) = result_json(&mut status);
    assert_eq!(code, 0, "{look}");
    look
}

#[test]
fn a_look_at_an_actor_names_no_wait_and_sees_its_talks() {
    // GIVEN agent-b with one live change, looked at and saved
    let case = Plain::approvals();
    let (code, started) = result_json(
        case.test_box
            .bay(&case.a)
            .env("BAY_ACTOR", "agent-b")
            .args(["start", "Edit b", "--paths", "src/b.rs"]),
    );
    assert_eq!(code, 0, "{started}");
    look(&case, true);
    look(&case, false);

    // WHEN the session looks again and nothing moved
    let same = look(&case, false);

    // THEN it says so, and names no wait
    assert_eq!(same["detail"]["from_store"], true, "{same}");
    assert!(same["detail"]["unchanged_s"].is_u64(), "{same}");
    assert!(same["detail"]["wait_with"].is_null(), "{same}");
    let say = same["say"].as_str().unwrap();
    assert!(
        say.contains("Nothing changed since your read") && !say.contains("--actor="),
        "{say}"
    );

    // AND once agent-b owes a talk, the look is no longer the same
    let (code, sent) = case.bay("agent", &["talk", "agent-b", "Do you still edit b?"]);
    assert_eq!(code, 0, "{sent}");
    look(&case, true);
    let other = look(&case, false);
    assert_eq!(
        other["detail"]["talks_owed"].as_array().unwrap().len(),
        1,
        "{other}"
    );
    assert!(other["detail"]["unchanged_s"].is_null(), "{other}");
}
