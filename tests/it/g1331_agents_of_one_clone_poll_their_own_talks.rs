//! G1331 (seen 2026-12-26: a talk to a busy agent stood unread for 15 minutes). A live session
//! fetches its talks at most once in 30 s, and the time of the last fetch was kept per clone.
//! Thirty agents shared the clone, so nearly every hook of each found that another had just
//! fetched, and fetched nothing for itself. The time, and the lock of a running poll, are now
//! kept per actor.
//!
//! Guards to mutate: `src/talk/poll.rs` `state_name` (one name for all), `src/hook_poll.rs`
//! `talk_lock_name` (one name for all).

use crate::support::talk::{TalkCase, from_now, hosted_talk};

fn step(case: &TalkCase, actor: &str) {
    let mut hook = case.bay_as("agent-b");
    let out = hook
        .env("BAY_ACTOR", actor)
        .args(["hook", "step.end"])
        .write_stdin("{}")
        .output()
        .unwrap();
    assert!(out.status.code().is_some(), "{out:?}");
}

/// Sends a talk to `agent-b`, then ends a tool batch as `agent-b`; whether that hook's poll acked
/// it. The hook waits a bounded time and its poll goes on behind it, so on a loaded box (the gate of
/// 2027-01-01, load 31) the ack comes after the hook ended. No later hook runs here to bring it.
fn heard(case: &TalkCase) -> bool {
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
    step(case, "agent-b");
    let name = crate::support::talk::talk_ref("agent-b", &id);
    let acked = || {
        case.host_tip(&name).is_some_and(|tip| {
            case.files(None, &tip)
                .iter()
                .any(|file| file.contains("-ack.json"))
        })
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !acked() {
        if std::time::Instant::now() > until {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    true
}

#[test]
fn another_agents_fetch_does_not_put_off_mine() {
    let case = hosted_talk();
    // GIVEN another agent of agent-b's clone that has just fetched its own talks
    step(&case, "agent-c");
    // WHEN a talk arrives and agent-b ends a tool batch, THEN agent-b reads it
    assert!(heard(&case));
}

#[test]
fn another_agents_running_poll_does_not_put_off_mine() {
    let case = hosted_talk();
    // GIVEN another agent of agent-b's clone whose poll still runs
    let dir = case.b.join(".git/bay");
    std::fs::create_dir_all(&dir).unwrap();
    let lock = dir.join(bay::hook_poll::talk_lock_name("agent-c"));
    assert!(bay::live::acquire(
        &lock,
        std::time::Duration::from_secs(600)
    ));
    // WHEN a talk arrives and agent-b ends a tool batch, THEN agent-b reads it
    assert!(heard(&case));
}
