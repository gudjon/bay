//! G1084 (BACKLOG 515, a fleet finding, 2026-12-07: from 2026-12-06 17:59Z each lapse pass of the
//! two runner stores of one machine failed at `git mktree`, `entry '0001-ack.json' object <blob>
//! is unavailable`, so no quiet talk closed). A runner's store is blob-less: a lapse pass (G1074)
//! fetched a quiet talk's tip with its body and backbriefs alone, and a close's tree lists every
//! entry the talk holds, so the first talk with an ack failed the whole pass. A pass now fetches
//! the entries of the talks it closes in one fetch by id, and when that fails, each talk's alone.
//! A talk whose close the store still cannot write stays open a day, named in `left_out`, and the
//! rest close.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/lapse.rs` `run`: the one `fetch_entries` of the talks to close answering `Ok`
//!   (the pass fails at `mktree`, and no talk closes).
//! - `src/talk/lapse.rs` `run`: the fetch a talk dropped after the one fetch failed (the talk
//!   whose entries the host holds stays open too).
//! - `src/talk/lapse.rs` `run`: a close it cannot write failing the pass (the pass names an
//!   error).
//! - `src/talk/lapse.rs` `run`: the `refuse` of the talks it could not close dropped (the
//!   runner's store does not hold the talk out of the next day's passes).

#![cfg(unix)]

use crate::g1034_a_closed_talk_past_its_window_moves_into_its_shard::{host, land};
use crate::g1063_a_blob_less_runner_moves_a_talk_whose_entries_it_lacks::{
    blob_less_runner, entry_blobs, holds,
};
use crate::g1074_a_quiet_open_talk_closes_as_lapsed::{passes_until, past_the_lapse, sent};
use crate::support;

use serde_json::Value;
use support::talk::{TalkCase, talk_ref};

/// Two talks from `agent` to `agent-b`, each owed a reply in an hour, which `agent-b` has read,
/// so each holds an ack: the ref of each, with its tip.
fn acked(case: &TalkCase) -> [(String, String); 2] {
    let ids = [
        sent(case, "Pick the wire format", "wire-format", 3600),
        sent(case, "Pick the log format", "log-format", 3600),
    ];
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    ids.map(|id| {
        let name = talk_ref("agent-b", &id);
        let tip = case.host_tip(&name).expect("the talk is on the host");
        (name, tip)
    })
}

/// The one entry of the talk at `tip`, an ack: its blob.
fn ack(case: &TalkCase, tip: &str) -> String {
    let entries = entry_blobs(case, tip);
    let [(file, blob)] = entries.as_slice() else {
        panic!("one ack: {entries:?}");
    };
    assert!(file.ends_with("-ack.json"), "{file}");
    blob.clone()
}

/// The `lapsed` close at the host's tip of `name`, after its ack.
fn close(case: &TalkCase, name: &str) -> Value {
    let tip = case.host_tip(name).expect("the closed talk is on the host");
    let text = case.test_box.git_bare(
        &case.host,
        &["show", &format!("{tip}:entries/0002-close.json")],
    );
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_blob_less_runner_fetches_the_entries_of_each_quiet_talk_it_closes() {
    let case = host();
    let talks = acked(&case);
    let executor = blob_less_runner(&case);
    let acks: Vec<String> = talks.iter().map(|(_, tip)| ack(&case, tip)).collect();
    for blob in &acks {
        assert!(
            !holds(&case, &executor, blob),
            "{blob} is in the runner's store"
        );
    }

    // WHEN a cut chain moves fifteen days and an hour on, in the blob-less store
    let skew = past_the_lapse();
    land(&case, "first.rs");
    let passes = passes_until(&case, &executor, Some(&skew), |case| {
        talks
            .iter()
            .all(|(name, tip)| case.host_tip(name).as_deref() != Some(tip.as_str()))
    });

    // THEN each talk closed as lapsed, after its ack
    for (name, _) in &talks {
        let closed = close(&case, name);
        assert_eq!(closed["state"], "lapsed", "{closed} {passes:?}");
    }
    // AND the runner's store fetched each ack to write the close
    for blob in &acks {
        assert!(holds(&case, &executor, blob), "{blob}");
    }
}

#[test]
fn a_quiet_talk_whose_entry_no_remote_holds_stays_open_a_day_and_the_rest_close() {
    let case = host();
    let [(lost_ref, lost_tip), (whole_ref, whole_tip)] = acked(&case);
    // The host loses the blob of one talk's ack: a loose object, as a push this small leaves it.
    let blob = ack(&case, &lost_tip);
    let loose = case.host.join("objects").join(&blob[..2]).join(&blob[2..]);
    std::fs::remove_file(&loose).unwrap_or_else(|error| panic!("{}: {error}", loose.display()));
    let executor = blob_less_runner(&case);

    // WHEN a cut chain moves fifteen days and an hour on, in the blob-less store
    let skew = past_the_lapse();
    land(&case, "first.rs");
    let passes = passes_until(&case, &executor, Some(&skew), |case| {
        case.host_tip(&whole_ref).as_deref() != Some(whole_tip.as_str())
    });

    // THEN the talk whose ack the host holds closed, though the one fetch of both acks failed
    let closed = close(&case, &whole_ref);
    assert_eq!(closed["state"], "lapsed", "{closed} {passes:?}");
    // AND the other is open at its tip, and the pass names it with the ack it lacks
    assert_eq!(case.host_tip(&lost_ref).as_deref(), Some(lost_tip.as_str()));
    let left_out: Vec<String> = passes
        .iter()
        .flat_map(|ran| ran["detail"]["ran"].as_array().into_iter().flatten())
        .filter(|step| step.get("lapsed").is_some())
        .flat_map(|step| step["left_out"].as_array().into_iter().flatten())
        .map(Value::to_string)
        .collect();
    assert_eq!(left_out.len(), 1, "{passes:?}");
    assert!(
        left_out[0].contains(&lost_ref) && left_out[0].contains(&blob),
        "{left_out:?}"
    );
    // AND the runner's store holds it out of the passes of the next day
    let refused = std::fs::read_to_string(executor.join(".git").join("bay").join("lapse-refused"))
        .unwrap_or_default();
    assert!(refused.contains(&lost_ref), "{refused:?}");
}
