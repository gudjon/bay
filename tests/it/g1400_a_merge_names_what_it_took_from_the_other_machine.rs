//! G1400 (found 2026-12-30 by a review of G1397): a view that is behind took another machine's newer
//! draft in, and the command's result did not say so. The author read "merged" and never learned
//! that files they had not touched were in it. `detail.taken_in` names them.
//!
//! Guards to mutate: `src/behind.rs` `catch_up`, an empty list (nothing is named);
//! `src/publish.rs` `land_with`, no `taken_in` (a merge names nothing).
use crate::g1397_a_plain_merge_never_undoes_a_newer_draft::behind;
use serde_json::json;

#[test]
fn a_merge_names_the_files_a_newer_draft_changed_and_no_others() {
    // GIVEN a change edited on another machine, and this one's view with an edit of another file
    let (team, change) = behind();
    let here = crate::g1397_a_plain_merge_never_undoes_a_newer_draft::view_of(&team, &change);
    std::fs::write(here.join("src/mine.rs"), "mine\n").unwrap();

    // WHEN it is merged and waited for here
    let bay = |args: &[&str]| team.test_box.bay_ok(&team.first, args);
    let merged = bay(&["merge", &change, "--wait"]);

    // THEN the file the other machine changed is named, and this machine's own is not
    assert_eq!(
        merged["detail"]["taken_in"],
        json!(["src/a.rs"]),
        "{merged}"
    );
}

#[test]
fn a_start_names_them_once() {
    let (team, change) = behind();
    let start = || team.test_box.bay_ok(&team.first, &["start", &change]);

    let first = start();
    assert_eq!(first["detail"]["taken_in"], json!(["src/a.rs"]), "{first}");
    let again = start();
    assert_eq!(again["detail"]["taken_in"], json!([]), "{again}");

    // AND a merge that takes nothing in says nothing of it
    let merged = team
        .test_box
        .bay_ok(&team.first, &["merge", &change, "--wait"]);
    assert!(merged["detail"].get("taken_in").is_none(), "{merged}");
}
