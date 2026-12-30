//! G1401 (found 2026-12-30 by a review of G1397): a session checkpointed its mend, and then a runner
//! recorded its refusal of the draft before it, which links that older draft to the chain's head
//! again. The session's stop compared its view with the head's draft alone, and was refused over
//! edits a checkpoint does record. The view's journal names the draft it last held, so that one
//! counts too.
//!
//! Guards to mutate: `src/session.rs`, `last` left out (the stop is refused); `src/writes.rs`
//! `uncheckpointed`, any `last` counts as recorded (an edit made since is not said), or one the chain
//! does not link (a draft that another machine's overtook is in no chain).
#![cfg(unix)]

use crate::g23_the_fleet_map_is_true::{fixture, hook_output};
use crate::g1397_a_plain_merge_never_undoes_a_newer_draft::{
    behind, refused_after_a_checkpoint, view_of,
};

#[test]
fn a_stop_over_a_saved_mend_goes_through_and_one_over_a_new_edit_is_refused() {
    // GIVEN a saved mend, and the refusal of the draft before it, which this machine has read
    let (team, change, view) = refused_after_a_checkpoint();
    team.test_box.bay_ok(&team.first, &["status", &change]);
    let head = format!("refs/bay/changes/{change}^2:src/a.rs");
    let shown = team.test_box.git_ok(&team.first, &["show", &head]);
    assert_eq!(shown, "broken");

    // WHEN the session stops, THEN nothing is said of the mend
    let stop = fixture("09-Stop.json", "s-g1401", &view);
    let (code, said) = hook_output(&team.test_box, &view, "turn.end", &stop);
    assert_eq!(code, 0, "{said}");

    // AND an edit no checkpoint records is
    std::fs::write(view.join("src/a.rs"), "one more edit\n").unwrap();
    let (code, said) = hook_output(&team.test_box, &view, "turn.end", &stop);
    assert_eq!(code, 2, "{said}");
    assert!(said.contains("no checkpoint records"), "{said}");
}

#[test]
fn a_stop_over_a_draft_another_machine_overtook_is_refused() {
    // GIVEN an edit checkpointed while the remote was away, and then a newer draft from another one
    let (team, change) = behind();
    team.test_box.bay_ok(&team.first, &["start", &change]);
    let view = view_of(&team, &change);
    let away = team.remote.with_extension("away");
    std::fs::rename(&team.remote, &away).unwrap();
    std::fs::write(view.join("src/a.rs"), "saved here alone\n").unwrap();
    let _ = team
        .test_box
        .bay(&team.first)
        .args(["live", "checkpoint", &change])
        .output();
    std::fs::rename(&away, &team.remote).unwrap();
    team.edit(&team.second, &change, "newer there\n");
    team.test_box.bay_ok(&team.second, &["merge", &change]);
    team.test_box.bay_ok(&team.first, &["status", &change]);
    let head = format!("refs/bay/changes/{change}^2:src/a.rs");
    let shown = team.test_box.git_ok(&team.first, &["show", &head]);
    assert_eq!(shown, "newer there");

    // WHEN the session stops, THEN it hears that no checkpoint of the change holds its edit
    let stop = fixture("09-Stop.json", "s-g1401b", &view);
    let (code, said) = hook_output(&team.test_box, &view, "turn.end", &stop);
    assert_eq!(code, 2, "{said}");
}
