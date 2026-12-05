//! G1064 (BACKLOG 493, a fleet finding, 2026-12-05: talk refs a runner had compacted came back to
//! the host, about 1,300 a day). A talk accept pushes each talk to its actor whose tip here is not
//! the remote's, and a talk a runner compacted is one the remote lacks: the accept pushed it back,
//! the host had no bay hook to refuse it, and the next compaction moved it again. A talk the
//! remote lacks that its shard records is now forgotten here and never pushed. And the accept's
//! one fetch asked each talk its actor sent by name, so a sent talk a runner compacted before its
//! close came here failed the whole fetch, and no talk to the actor arrived: each sent talk is
//! now asked by a pattern of its name, which matches nothing once the talk is gone.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/accept.rs` `compacted_talks`: no name counted lacking (the talk is pushed back).
//! - `src/talk/accept.rs` `fetch_talks`: a sent talk asked by its name (no talk arrives).

#![cfg(unix)]

use crate::g1034_a_closed_talk_past_its_window_moves_into_its_shard::{
    SKEW, answered, host, land, past_the_window,
};
use crate::support;

use serde_json::Value;
use support::result_json;
use support::shards::index;
use support::talk::{TalkCase, from_now, talk_ref};

/// Runner passes in a clone of the host, its talk clock a week and an hour on, until the host
/// holds neither `talk` nor the chain of a change `agent` lands, at most 12.
fn compact(case: &TalkCase, talk: &str) {
    let executor = case.test_box.clone_of(&case.host, "executor");
    case.test_box.use_keys(&executor, &case.keys);
    let chain = format!("refs/bay/changes/{}", land(case, "first.rs"));
    let skew = past_the_window();
    for _ in 0..12 {
        if case.host_tip(talk).is_none() && case.host_tip(&chain).is_none() {
            break;
        }
        let (code, ran) = result_json(
            case.test_box
                .bay(&executor)
                .env(SKEW, &skew)
                .args(["runner", "run", "--once"]),
        );
        assert_eq!(code, 0, "{ran}");
    }
    assert_eq!(case.host_tip(talk), None, "{talk} is still on the host");
    assert!(case.host_tip(&index(talk)).is_some(), "the shard of {talk}");
}

/// `bay status` as `actor`, its talk poll due: the outcome of its talk accept.
fn accept(case: &TalkCase, actor: &str) -> Value {
    let (code, status) = result_json(
        case.bay_as(actor)
            .env("BAY_TEST_TALK_COMMAND_UNBOUNDED", "1")
            .arg("status"),
    );
    assert_eq!(code, 0, "{status}");
    status["detail"]["talk_accept"].clone()
}

#[test]
fn a_talk_a_runner_compacted_is_forgotten_here_not_pushed_back() {
    let case = host();
    let closed = answered(&case, "Pick the wire format", "wire-format");
    let closed_ref = talk_ref("agent-b", &closed);
    compact(&case, &closed_ref);
    // GIVEN a host with no bay hook, as a hosting service is
    for key in ["command", "event"] {
        case.test_box.git_bare(
            &case.host,
            &["config", "--unset", &format!("hook.bay-scope.{key}")],
        );
    }
    // AND the recipient's store still holds the talk the runner compacted
    assert!(case.local_tip(&case.b, &closed_ref).is_some());

    // WHEN the recipient accepts its talks
    let accepted = accept(&case, "agent-b");

    // THEN the host holds the talk no more, and the recipient's store forgot it
    assert_eq!(accepted["state"], "accepted", "{accepted}");
    assert_eq!(case.host_tip(&closed_ref), None, "{accepted}");
    assert_eq!(case.local_tip(&case.b, &closed_ref), None, "{accepted}");
    assert_eq!(accepted["pushed"], true, "{accepted}");
}

#[test]
fn a_sent_talk_a_runner_compacted_keeps_no_talk_from_arriving() {
    let case = host();
    let sent = answered(&case, "Pick the wire format", "wire-format");
    let sent_ref = talk_ref("agent-b", &sent);
    let root = case
        .test_box
        .git_ok(&case.a, &["rev-list", "--max-parents=0", &sent_ref]);
    compact(&case, &sent_ref);
    // GIVEN the sender's store holds the talk as it sent it, open here: the answer and the
    // compaction both came while the sender fetched nothing
    case.test_box
        .git_ok(&case.a, &["update-ref", &sent_ref, root.trim()]);
    // AND a new talk to the sender
    let follow_up = from_now(3600);
    let (code, new) = case.talk(
        "agent-c",
        &[
            "agent",
            "Pick the log format",
            "--kind",
            "discovery",
            "--decision",
            "log-format",
            "--follow-up",
            &follow_up,
        ],
    );
    assert_eq!(code, 0, "{new}");
    let new = new["detail"]["talk"].as_str().unwrap().to_owned();

    // WHEN the sender accepts its talks
    let accepted = accept(&case, "agent");

    // THEN the new talk arrived and is acked
    assert_eq!(accepted["state"], "accepted", "{accepted}");
    let acked = accepted["acked"]
        .as_array()
        .unwrap_or_else(|| panic!("{accepted}"));
    assert!(
        acked.iter().any(|id| id.as_str() == Some(new.as_str())),
        "{accepted}"
    );
    // AND the talk the runner compacted stays gone from the host
    assert_eq!(case.host_tip(&sent_ref), None, "{accepted}");
}
