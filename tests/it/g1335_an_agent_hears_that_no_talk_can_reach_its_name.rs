//! G1335 (seen 2026-12-27: sessions named with a `_` got no talk, and nothing told them).
//!
//! A talk's recipient is part of a ref name, so an actor name with another character than a-z,
//! 0-9 and `-` receives none, but for a `_`, which talk reads as `-` (G1363). Where talk is on, the session's start and an advisory `actor` row of
//! `bay doctor` say so. A name a talk reaches, and a repository with talk off, hear nothing.
//!
//! Guards to mutate: `src/talk/known.rs` `no_talks`: answer `None`; drop its `on.then`.

#![cfg(unix)]

use crate::support;

use std::io::Write;
use std::process::Stdio;

use support::plain_talk::Plain;
use support::result_json;

/// What `actor` hears at a session's start on clone `a`, and its `actor` row of doctor.
fn hears(case: &Plain, actor: &str) -> (String, Option<serde_json::Value>) {
    let payload = serde_json::json!({
        "session_id": "s-1",
        "hook_event_name": "SessionStart",
        "source": "startup",
        "cwd": case.a,
    });
    let mut child = case
        .test_box
        .bay_process(&case.a)
        .env("BAY_ACTOR", actor)
        .args(["hook", "session.start"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(payload.to_string().as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");

    let (_, doctor) = result_json(
        case.test_box
            .bay(&case.a)
            .env("BAY_ACTOR", actor)
            .arg("doctor"),
    );
    let row = doctor["detail"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "actor")
        .cloned();
    (String::from_utf8_lossy(&out.stdout).into_owned(), row)
}

#[test]
fn a_name_no_talk_can_reach_is_told_so_where_talk_is_on() {
    let case = Plain::approvals();
    let (start, row) = hears(&case, "Agent_x");
    assert!(
        start.contains("no talk can reach the actor name \"Agent_x\""),
        "{start}"
    );
    let row = row.expect("doctor has an actor row");
    assert_eq!(row["required"], false, "advice, never red: {row}");
    assert!(row["note"].to_string().contains("BAY_ACTOR"), "{row}");

    let (start, row) = hears(&case, "agent-x");
    assert!(!start.contains("no talk can reach"), "{start}");
    assert_eq!(row, None, "a name a talk reaches has no row");
}

#[test]
fn with_talk_off_the_name_is_no_fault() {
    let case = Plain::new("");
    let (start, row) = hears(&case, "Agent_x");
    assert!(!start.contains("no talk can reach"), "{start}");
    assert_eq!(row, None, "no talk is sent here at all");
}
