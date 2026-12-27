//! G1338 (seen 2026-12-27: a talk to one agent was acked by the session of another, ended five
//! days before). A hook accepts its talks in a child that outlives it. That child found its
//! session by its ancestors, and once the hook had ended its ancestor was the machine's service
//! manager, which an orphaned hook had once been named against. The hook now hands the child its
//! session, and a service manager is no agent's process.
//!
//! Guard to mutate: `src/hook_poll.rs` `start`, the `BAY_SESSION` it hands the poll.

#![cfg(unix)]

use std::io::Write as _;
use std::process::Stdio;

use serde_json::json;

use crate::support::talk::{contents, from_now, hosted_talk, talk_ref};

#[test]
fn the_ack_names_the_session_of_the_hook_that_polled() {
    let case = hosted_talk();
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
    let id = sent["detail"]["talk"].as_str().unwrap();
    // No session can be named against an ancestor here, as for a poll whose hook has ended.
    let bay = case.b.join(".git").join("bay");
    std::fs::create_dir_all(&bay).unwrap();
    std::fs::write(bay.join("agents"), "").unwrap();

    let prompt = json!({"session_id": "s-b", "hook_event_name": "UserPromptSubmit",
        "cwd": case.b, "prompt": "go on"});
    let mut child = case
        .test_box
        .bay_process(&case.b)
        .env("BAY_ACTOR", "agent-b")
        .env_remove("BAY_SESSION")
        .args(["hook", "turn.start"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(prompt.to_string().as_bytes());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");

    let files = contents(&case.b, &talk_ref("agent-b", id));
    let ack = files
        .iter()
        .find(|(name, _)| name.ends_with("-ack.json"))
        .map_or_else(
            || panic!("no ack: {files:?} {out:?}"),
            |(_, text)| text.as_str(),
        );
    let ack: serde_json::Value = serde_json::from_str(ack).unwrap();
    assert_eq!(ack["actor"]["session"], "s-b", "{ack}");
}
