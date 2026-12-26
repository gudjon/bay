//! G1329 (2026-12-26). A repository that is only a place for talks lands no change, so retention cuts
//! none, and with no ref budget no pass of its runner listed the remote: a closed talk stayed there
//! for good. An idle pass now lists the remote for its talks alone, once an hour while talk is on.
//!
//! Guards to mutate (each makes the case here fail), in `src/compact.rs`:
//! - `over`: `!talks_due(repo)` read as `true` (the closed talk stays).
//! - `talks_due`: the age check dropped (each idle pass lists the remote).
//! - `run`: the mark kept after a move (the next pass does not look again).

#![cfg(unix)]

use crate::g695_a_pass_under_the_ref_budget_lists_the_remote_hourly::listings;
use crate::g1034_a_closed_talk_past_its_window_moves_into_its_shard::{
    SKEW, answered, host, past_the_window,
};
use crate::support::result_json;
use crate::support::shards::index;
use crate::support::talk::talk_ref;

#[test]
fn a_store_with_talks_alone_drops_a_closed_talk_past_its_window() {
    // GIVEN a host with a closed talk, where no change ever landed
    let case = host();
    let closed = talk_ref("agent-b", &answered(&case, "Pick the wire format", "wire"));
    let early = case.test_box.clone_of(&case.host, "early");
    case.test_box.use_keys(&early, &case.keys);

    // WHEN passes run inside the talk's window: the first lists the remote, the next does not
    assert_eq!(listings(&case.test_box, &early, "first"), 1);
    assert_eq!(listings(&case.test_box, &early, "second"), 0);
    assert!(case.host_tip(&closed).is_some(), "the talk left too early");

    // WHEN a pass runs past the window
    let late = case.test_box.clone_of(&case.host, "late");
    case.test_box.use_keys(&late, &case.keys);
    let (code, ran) = result_json(
        case.test_box
            .bay(&late)
            .args(["runner", "run", "--once"])
            .env(SKEW, past_the_window()),
    );

    // THEN the talk left its ref for its shard, and the next pass looks again at once
    assert_eq!(code, 0, "{ran}");
    assert_eq!(case.host_tip(&closed), None, "{ran}");
    assert!(case.host_tip(&index(&closed)).is_some(), "{ran}");
    assert_eq!(listings(&case.test_box, &late, "again"), 1);
}
