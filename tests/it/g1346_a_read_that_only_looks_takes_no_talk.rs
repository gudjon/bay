//! G1346 (seen 2026-12-27: a panel read the store as the agent whose tab was open, with
//! `--deadline 0`. Its sweep took the agent's talks, so each said it was read, and nothing woke the
//! agent). A read that only looks at the store takes no talk, itself or by the sweep it starts. A
//! status that asks the remote still takes them.
//!
//! Guards to mutate: `src/talk/poll.rs` `command` (no `looks`), `src/sweeper.rs` `start` (no
//! `LOOKS_ENV`), `src/status.rs` `status` and `src/line.rs` `queue` (no `only_looks`).

use std::time::{Duration, Instant};

use crate::support::talk::{TalkCase, from_now, hosted_talk, talk_ref};

fn send(case: &TalkCase) -> String {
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
    sent["detail"]["talk"].as_str().unwrap().to_owned()
}

fn acked(case: &TalkCase, id: &str) -> bool {
    case.host_tip(&talk_ref("agent-b", id)).is_some_and(|tip| {
        case.files(None, &tip)
            .iter()
            .any(|file| file.contains("-ack.json"))
    })
}

fn swept_at(case: &TalkCase) -> Option<std::time::SystemTime> {
    std::fs::metadata(case.b.join(".git/bay/swept.json"))
        .and_then(|meta| meta.modified())
        .ok()
}

/// Runs `read` as agent-b in a clone whose last sweep is forgotten, and waits for the sweep it
/// starts to record itself.
fn look(case: &TalkCase, read: &[&str]) {
    let _ = std::fs::remove_file(case.b.join(".git/bay/swept.json"));
    let out = case.bay_as("agent-b").args(read).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let started = Instant::now();
    while swept_at(case).is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "no sweep ended after {read:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // A sweep records itself before it ends, and a status that meets it takes no talk either.
    let answer = serde_json::from_slice(&out.stdout).unwrap();
    crate::support::answered_sweep_ended(&case.b, &answer);
}

#[test]
fn a_store_read_leaves_the_talk_for_the_agent() {
    for read in [["status", "--deadline", "0"], ["queue", "--deadline", "0"]] {
        let case = hosted_talk();
        // GIVEN a talk that waits for agent-b
        let id = send(&case);
        // WHEN a panel reads the store as agent-b, and the sweep it left running ends
        look(&case, &read);
        // THEN nobody has read the talk
        assert!(!acked(&case, &id), "{read:?}");
        // WHEN agent-b asks for its status, THEN it has
        let (code, status) = case.status("agent-b");
        assert_eq!(code, 0, "{status}");
        assert!(acked(&case, &id), "{read:?}: {status}");
    }
}
