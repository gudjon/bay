//! G1403 (found 2026-12-30 by reading): `bay start <change>` moved the view onto a newer main with a
//! forced checkout. An ignored file where main adds one was written over with no word, and so was an
//! edit made between the checkpoint and the move.
//!
//! Guards to mutate: `src/start.rs` `move_onto_main`, no `in_the_way` (the ignored file is lost),
//! `-f` (the late edit is lost), no `update-ref` (Git compares with a commit the index does not
//! hold, and the late edit's case is red); `src/behind.rs`, `taken` that looks at the file's own
//! path alone (an ignored link to a folder is lost), and no `written` (a file main never writes into
//! the view stops the start); `in_the_way`, `-i` for each caller (a new file is lost), and `listed`
//! that fails on a name that is no UTF-8.
#![cfg(unix)]

use crate::g1389_merge_from_takes_the_branchs_newer_commits::Machines;
use crate::support::*;
use serde_json::json;
use std::path::PathBuf;

/// A change with a view on the first machine, and then main with `src/b.rs` changed and `more` new.
pub fn main_moved(more: Option<&str>) -> (Machines, String, PathBuf) {
    let team = Machines::new();
    team.push_main("main\n");
    team.push("pushed\n");
    let change = team.submit(&team.first);
    let started = team
        .test_box
        .bay_ok(&team.first, &["start", &change, "--paths", "src/"]);
    if let Some(more) = more {
        let file = team.first.join(more);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "main's\n").unwrap();
        team.test_box.git_ok(&team.first, &["add", "-f", more]);
    }
    team.push_main("main moved\n");
    let view = started["detail"]["view"].as_str().unwrap().into();
    (team, change, view)
}

#[test]
fn an_ignored_file_where_main_adds_one_is_kept() {
    // GIVEN an ignored file in the view, where main has one now
    let (team, change, view) = main_moved(Some("src/local.rs"));
    std::fs::write(team.first.join(".git/info/exclude"), "local.rs\n").unwrap();
    std::fs::write(view.join("src/local.rs"), "mine\n").unwrap();

    // WHEN the view takes main in, THEN the file is named and kept
    let start = || result_json(team.test_box.bay(&team.first).args(["start", &change])).1;
    let refused = start();
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let conflicts = &refused["detail"]["conflicts"];
    assert_eq!(*conflicts, json!(["src/local.rs"]), "{refused}");
    let kept = std::fs::read_to_string(view.join("src/local.rs")).unwrap();
    assert_eq!(kept, "mine\n");

    // AND once it is out of the way, main comes in
    std::fs::remove_file(view.join("src/local.rs")).unwrap();
    let started = start();
    assert_eq!(started["decision"], "ok", "{started}");
    let taken = std::fs::read_to_string(view.join("src/local.rs")).unwrap();
    assert_eq!(taken, "main's\n");
}

#[test]
fn an_ignored_link_where_main_adds_a_folder_is_kept() {
    let (team, change, view) = main_moved(Some("src/data/new.rs"));
    std::fs::write(team.first.join(".git/info/exclude"), "/src/data\n").unwrap();
    let elsewhere = team.first.with_extension("data");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, view.join("src/data")).unwrap();

    let (_, refused) = result_json(team.test_box.bay(&team.first).args(["start", &change]));
    let conflicts = &refused["detail"]["conflicts"];
    assert_eq!(*conflicts, json!(["src/data"]), "{refused}");
    assert!(view.join("src/data").is_symlink());
}

#[test]
fn an_edit_made_while_main_comes_in_is_kept() {
    // GIVEN an edit, of a file main changed too, made after the view was saved
    let (team, change, view) = main_moved(None);
    let before = team.test_box.bay_ok(&team.first, &["status", &change]);
    let start = |late: Option<&str>| {
        let mut command = team.test_box.bay(&team.first);
        if let Some(file) = late {
            command.env("BAY_TEST_REFRESH_WRITE", file);
        }
        result_json(command.args(["start", &change])).1
    };
    let refused = start(Some("src/b.rs"));

    // THEN the start stops, and the edit is in the view
    assert_ne!(refused["decision"], "ok", "{refused} {before}");
    let said = refused["detail"].as_str().unwrap();
    assert!(said.contains("run the command again"), "{refused}");
    assert!(!said.contains("update-index"), "{refused}");
    let kept = std::fs::read_to_string(view.join("src/b.rs")).unwrap();
    assert!(kept.contains("written during the refresh"), "{kept}");

    // AND the next one takes main in and names the file both changed
    let next = start(None);
    assert_eq!(next["reason"], "MERGE_CONFLICT", "{next}");
    let kept = std::fs::read_to_string(view.join("src/b.rs")).unwrap();
    assert!(kept.contains("written during the refresh"), "{kept}");
    assert!(kept.contains("main moved"), "{kept}");
}

#[test]
fn an_ignored_file_outside_the_declared_paths_stops_nothing() {
    let (team, change, view) = main_moved(Some("notes/local.rs"));
    std::fs::write(team.first.join(".git/info/exclude"), "local.rs\n").unwrap();
    std::fs::create_dir_all(view.join("notes")).unwrap();
    std::fs::write(view.join("notes/local.rs"), "mine\n").unwrap();

    team.test_box.bay_ok(&team.first, &["start", &change]);
    let kept = std::fs::read_to_string(view.join("notes/local.rs")).unwrap();
    assert_eq!(kept, "mine\n");
}

#[test]
fn an_ignored_file_in_a_folder_added_to_the_view_by_hand_is_kept() {
    // GIVEN a view with a folder more than its declared paths
    let (team, change, view) = main_moved(Some("notes/local.rs"));
    team.test_box
        .git_ok(&view, &["sparse-checkout", "add", "/notes/"]);
    std::fs::write(team.first.join(".git/info/exclude"), "local.rs\n").unwrap();
    std::fs::create_dir_all(view.join("notes")).unwrap();
    std::fs::write(view.join("notes/local.rs"), "mine\n").unwrap();

    let (_, refused) = result_json(team.test_box.bay(&team.first).args(["start", &change]));
    let conflicts = &refused["detail"]["conflicts"];
    assert_eq!(*conflicts, json!(["notes/local.rs"]), "{refused}");
    let kept = std::fs::read_to_string(view.join("notes/local.rs")).unwrap();
    assert_eq!(kept, "mine\n");
}

#[test]
fn an_edit_and_an_unfinished_git_merge_come_onto_main() {
    // GIVEN an edit in the view, and the mark of a merge that an agent never ended
    let (team, change, view) = main_moved(None);
    std::fs::write(view.join("src/a.rs"), "edited here\n").unwrap();
    let git = |args: &[&str]| team.test_box.git_ok(&view, args);
    let mark = git(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "MERGE_HEAD",
    ]);
    std::fs::write(&mark, format!("{}\n", git(&["rev-parse", "HEAD"]))).unwrap();

    // WHEN main comes in, THEN both are there and the merge is over
    team.test_box.bay_ok(&team.first, &["start", &change]);
    let text = |file: &str| std::fs::read_to_string(view.join(file)).unwrap();
    assert_eq!(text("src/a.rs"), "edited here\n");
    assert_eq!(text("src/b.rs"), "main moved\n");
    assert!(!std::path::Path::new(&mark).exists());
}

#[test]
fn a_file_made_while_main_adds_one_there_is_kept() {
    // GIVEN no file yet where main adds one, and one that Git does not ignore made at the last moment
    let (team, change, view) = main_moved(Some("src/new.rs"));
    let mut command = team.test_box.bay(&team.first);
    command.env("BAY_TEST_REFRESH_WRITE", "src/new.rs");
    let refused = result_json(command.args(["start", &change])).1;

    let conflicts = &refused["detail"]["conflicts"];
    assert_eq!(*conflicts, json!(["src/new.rs"]), "{refused}");
    let kept = std::fs::read_to_string(view.join("src/new.rs")).unwrap();
    assert_eq!(kept, "written during the refresh\n");
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_of_main_whose_name_is_no_text_stops_no_start() {
    use std::os::unix::ffi::OsStrExt as _;
    let (team, change, view) = main_moved(None);
    let name = std::ffi::OsStr::from_bytes(b"\xff.rs");
    std::fs::write(team.first.join(name), "main's\n").unwrap();
    team.test_box.git_ok(&team.first, &["add", "--all"]);
    team.push_main("main moved again\n");

    team.test_box.bay_ok(&team.first, &["start", &change]);
    let taken = std::fs::read_to_string(view.join("src/b.rs")).unwrap();
    assert_eq!(taken, "main moved again\n");
}
