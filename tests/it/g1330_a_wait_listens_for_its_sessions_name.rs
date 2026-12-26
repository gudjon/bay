//! G1330 (seen 2026-12-26: a session resumed with no `BAY_ACTOR` was idle for 15 minutes while a
//! talk to its name waited). Its idle wait (`bay hook talk-wait`) listened as the account's user,
//! since only the other hooks took the name the session was given (G653). The wait now takes it
//! too, from the payload's session, or from the environment's after it moved to a new bay.
//!
//! Guard to mutate: `src/agent_hook.rs` `talk_wait`, the call of `act_as_kept`.

#![cfg(unix)]

use std::io::Write as _;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::support::talk::{TalkCase, from_now, hosted_talk};

/// A hook of session `s-b` in a process that names no actor, but for `envs`: its exit and stderr.
fn hook(
    case: &TalkCase,
    event: &str,
    payload: &str,
    envs: &[(&str, &str)],
) -> (Option<i32>, String) {
    let mut child = case
        .test_box
        .bay_process(&case.b)
        .env("USER", "box-login")
        .env("BAY_TEST_TALK_POLL_MS", "1")
        .envs(envs.iter().copied())
        .args(["hook", event])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(payload.as_bytes());
    // A wait that listens for another name never ends: it is stopped, and exits with no code.
    let until = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// A clone whose session `s-b` was named `agent-b` at its start, and a talk to `agent-b`.
fn named_and_sent() -> (TalkCase, String) {
    let case = hosted_talk();
    let file = case.test_box.path().join("s-b.sh");
    let start = json!({"session_id": "s-b", "hook_event_name": "SessionStart", "cwd": case.b});
    let envs = [
        ("BAY_ACTOR", "agent-b"),
        ("CLAUDE_ENV_FILE", file.to_str().unwrap()),
    ];
    let (code, said) = hook(&case, "session.start", &start.to_string(), &envs);
    assert_eq!(code, Some(0), "{said}");
    let (code, sent) = case.talk(
        "agent",
        &[
            "agent-b",
            "Review the parser change",
            "--follow-up",
            &from_now(3600),
        ],
    );
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap().to_owned();
    (case, id)
}

#[test]
fn a_talk_to_the_sessions_name_wakes_its_wait() {
    let (case, id) = named_and_sent();
    let stop = json!({"session_id": "s-b", "hook_event_name": "Stop", "cwd": case.b});
    let (code, said) = hook(&case, "talk-wait", &stop.to_string(), &[]);
    assert_eq!(code, Some(2), "{said}");
    assert!(said.contains(&id), "{said}");
}

#[test]
fn a_wait_that_moved_to_a_new_bay_still_listens_for_that_name() {
    let (case, id) = named_and_sent();
    // The new bay reads no payload: the wait before it read stdin, and names the session here.
    let (code, said) = hook(&case, "talk-wait", "", &[("BAY_SESSION", "s-b")]);
    assert_eq!(code, Some(2), "{said}");
    assert!(said.contains(&id), "{said}");
}
