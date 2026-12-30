//! G1400 (found 2026-12-30 by a review of G1397): a view that is behind took another machine's newer
//! draft in, and the command's result did not say so. The author read "merged" and never learned
//! that files they had not touched were in it. `detail.taken_in` names them.
//!
//! Guards to mutate: `src/behind.rs` `catch_up`, an empty list (nothing is named);
//! `src/publish.rs` `land_with`, no `taken_in` (a merge names nothing); `taken_in`, no `retain`
//! (main's own files are named), or
//! `theirs` read from `caught` (a file edited here that main changed too is named); `src/start.rs` `resume`, no `name_taken_in` on a refusal (a start
//! that main conflicts with names nothing, and the next one is no longer behind).
use crate::g1397_a_plain_merge_never_undoes_a_newer_draft::behind;
use crate::support::*;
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

#[test]
fn a_file_only_main_changed_is_not_named() {
    // GIVEN the change taken onto a newer main on the other machine
    let (team, change) = behind();
    team.push_main("main moved\n");
    team.test_box.bay_ok(&team.second, &["start", &change]);
    team.edit(&team.second, &change, "edited there again\n");
    team.test_box.bay_ok(&team.second, &["merge", &change]);

    let merged = team
        .test_box
        .bay_ok(&team.first, &["merge", &change, "--wait"]);
    let named = &merged["detail"]["taken_in"];
    assert_eq!(*named, json!(["src/a.rs"]), "{merged}");
}

#[test]
fn a_start_that_main_conflicts_with_names_them_too() {
    // GIVEN a newer draft of a file that main changes as well
    let (team, change) = behind();
    let started = team.test_box.bay_ok(&team.second, &["start", &change]);
    let there = std::path::Path::new(started["detail"]["view"].as_str().unwrap());
    std::fs::write(there.join("src/b.rs"), "theirs\n").unwrap();
    team.test_box.bay_ok(&team.second, &["merge", &change]);
    team.push_main("main moved\n");

    let (_, refused) = result_json(team.test_box.bay(&team.first).args(["start", &change]));
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let named = &refused["detail"]["taken_in"];
    assert_eq!(*named, json!(["src/a.rs", "src/b.rs"]), "{refused}");
}

#[test]
fn a_file_edited_here_that_main_changed_too_is_not_named() {
    // GIVEN both views on a main with a long file, edited here at its top
    let (team, change) = behind();
    let long = |last: &str| format!("top\n{}{last}\n", "line\n".repeat(20));
    team.push_main(&long("bottom"));
    team.test_box.bay_ok(&team.second, &["start", &change]);
    team.test_box.bay_ok(&team.second, &["merge", &change]);
    team.test_box.bay_ok(&team.first, &["start", &change]);
    let here = crate::g1397_a_plain_merge_never_undoes_a_newer_draft::view_of(&team, &change);
    let edited = long("bottom").replacen("top", "edited here", 1);
    std::fs::write(here.join("src/b.rs"), edited).unwrap();

    // WHEN main changes its end, and the other machine takes that in and edits another file
    team.push_main(&long("main moved"));
    team.test_box.bay_ok(&team.second, &["start", &change]);
    team.edit(&team.second, &change, "edited there again\n");
    team.test_box.bay_ok(&team.second, &["merge", &change]);

    // THEN only that other file is named
    let merged = team
        .test_box
        .bay_ok(&team.first, &["merge", &change, "--wait"]);
    let named = &merged["detail"]["taken_in"];
    assert_eq!(*named, json!(["src/a.rs"]), "{merged}");
}

#[test]
fn a_conflict_with_the_newer_draft_names_the_files_it_took_in_too() {
    // GIVEN one file both machines changed, and one only the other did
    let (team, change) = behind();
    let here = crate::g1397_a_plain_merge_never_undoes_a_newer_draft::view_of(&team, &change);
    std::fs::write(here.join("src/a.rs"), "edited here\n").unwrap();
    let started = team.test_box.bay_ok(&team.second, &["start", &change]);
    let there = std::path::Path::new(started["detail"]["view"].as_str().unwrap());
    std::fs::write(there.join("src/new.rs"), "new\n").unwrap();
    team.test_box.bay_ok(&team.second, &["merge", &change]);

    let (_, refused) = result_json(team.test_box.bay(&team.first).args(["merge", &change]));
    let detail = &refused["detail"];
    assert_eq!(detail["conflicts"], json!(["src/a.rs"]), "{refused}");
    assert_eq!(detail["taken_in"], json!(["src/new.rs"]), "{refused}");
}

#[test]
fn an_edit_the_newer_draft_took_back_is_named() {
    // GIVEN the change's edit, which the other machine put back to main's text
    let (team, change) = behind();
    let main = crate::g1397_a_plain_merge_never_undoes_a_newer_draft::on_main(&team);
    let started = team.test_box.bay_ok(&team.second, &["start", &change]);
    let there = std::path::Path::new(started["detail"]["view"].as_str().unwrap());
    std::fs::write(there.join("src/a.rs"), format!("{}\n", main.trim_end())).unwrap();
    std::fs::write(there.join("src/new.rs"), "new\n").unwrap();
    team.test_box.bay_ok(&team.second, &["merge", &change]);

    let taken = team.test_box.bay_ok(&team.first, &["start", &change]);
    let named = &taken["detail"]["taken_in"];
    assert_eq!(*named, json!(["src/a.rs", "src/new.rs"]), "{taken}");
}
