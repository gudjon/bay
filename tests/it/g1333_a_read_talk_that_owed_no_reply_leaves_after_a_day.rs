//! G1333 (2026-12-27). Git walks every ref of the remote at each fetch and push, so the closed talks
//! a remote keeps set the cost of a send: 0.45 s with 8,000, 1.7 s with 54,000, a week of one busy
//! fleet. Most talks owe no reply (`--no-reply`), and nobody waits for one that was read. A
//! compaction pass now moves such a talk into its shard a day after its last entry; each other
//! closed talk keeps its week. The host's hook judges the same window.
//!
//! Guards to mutate (each makes the case here fail), in `src/talk/compact.rs` but the last:
//! - `window`: the `note` arm dropped (the read talk stays the week).
//! - `is_note` read as `true` (the lapsed question moves after a day; in `notes` alone the host's
//!   hook still refuses the move).
//! - `notes`: `fetch_objects` dropped (a blob-less runner reads no body; the talk stays).
//! - `src/hook.rs` `talk_ended`: `note` read as `false` (the host refuses the delete).

#![cfg(unix)]

use bay::clock::unix_of;
use bay::live::unix_now;

use crate::g1034_a_closed_talk_past_its_window_moves_into_its_shard::{SKEW, answered, host};
use crate::g1063_a_blob_less_runner_moves_a_talk_whose_entries_it_lacks::blob_less_runner;
use crate::support::result_json;
use crate::support::shards::index;
use crate::support::talk::{TalkCase, from_now, talk_ref};

/// A talk from `agent` to `agent-b` that owes no reply, read by `agent-b`: its ref.
fn read_note(case: &TalkCase) -> String {
    let (code, sent) = case.talk(
        "agent",
        &["agent-b", "The store was compacted at noon", "--no-reply"],
    );
    assert_eq!(code, 0, "{sent}");
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    talk_ref("agent-b", sent["detail"]["talk"].as_str().unwrap())
}

/// One runner pass in `runner`, its talk clock `hours` on.
fn pass(case: &TalkCase, runner: &std::path::Path, hours: u64) {
    let (code, ran) = result_json(
        case.test_box
            .bay(runner)
            .args(["runner", "run", "--once"])
            .env(SKEW, (hours * 3600).to_string()),
    );
    assert_eq!(code, 0, "{ran}");
    assert!(!ran.to_string().contains("no talk moved"), "{ran}");
}

#[test]
fn a_read_note_leaves_after_a_day_and_an_answered_question_stays() {
    // GIVEN a talk that owed no reply and was read, and a question that was answered
    let case = host();
    let note = read_note(&case);
    let question = talk_ref("agent-b", &answered(&case, "Pick the wire format", "wire"));

    // WHEN a pass runs 23 hours on, THEN both stay
    let early = case.test_box.clone_of(&case.host, "early");
    case.test_box.use_keys(&early, &case.keys);
    pass(&case, &early, 23);
    assert!(case.host_tip(&note).is_some(), "the note left too early");

    // WHEN a runner that holds no blob passes 25 hours on
    let late = blob_less_runner(&case);
    pass(&case, &late, 25);

    // THEN the note is in its shard, and the question is still on its ref
    assert_eq!(case.host_tip(&note), None);
    assert!(case.host_tip(&index(&note)).is_some());
    assert!(case.host_tip(&question).is_some(), "the question moved");

    // AND the note still shows
    let id = note.rsplit('/').next().unwrap();
    let (code, shown) = result_json(case.bay_as("agent-c").args(["talk", "--show", id]));
    assert_eq!(code, 0, "{shown}");
    assert_eq!(shown["detail"]["closed"], "read", "{shown}");
}

#[test]
fn a_question_that_closed_with_no_answer_keeps_its_week() {
    // GIVEN a question its sender let expire, closed by the read of its recipient
    let case = host();
    let expires = from_now(3);
    let (code, sent) = case.talk(
        "agent",
        &["agent-b", "Rebase before noon", "--expires", &expires],
    );
    assert_eq!(code, 0, "{sent}");
    let question = talk_ref("agent-b", sent["detail"]["talk"].as_str().unwrap());
    let expires = unix_of(&expires).unwrap();
    while unix_now() <= expires + 1 {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    let closed = &status["detail"]["talk_accept"]["closed"][0];
    assert_eq!(closed["state"], "expired", "{status}");

    // WHEN a pass runs 30 hours on, THEN it stays
    let runner = case.test_box.clone_of(&case.host, "runner");
    case.test_box.use_keys(&runner, &case.keys);
    pass(&case, &runner, 30);
    assert!(case.host_tip(&question).is_some(), "the question moved");

    // AND a pass moves it once its week is over (a new store: one lists the remote once an hour)
    let later = case.test_box.clone_of(&case.host, "later");
    case.test_box.use_keys(&later, &case.keys);
    pass(&case, &later, 8 * 24);
    assert_eq!(case.host_tip(&question), None, "the question never moved");
}
