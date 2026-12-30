//! G1403 (found 2026-12-30 by reading): `bay start <change>` moved the view onto a newer main with a
//! forced checkout. An ignored file where main adds one was written over with no word, and so was an
//! edit made between the checkpoint and the move.
//!
//! Guards to mutate: `src/start.rs` `bring_in_trunk`, no `in_the_way` (the ignored file is lost);
//! `src/behind.rs` `move_view`, `checkout -f` (the late edit is lost), and `in_the_way`, `taken` that
//! looks at the file's own path alone (an ignored link to a folder is written through).
#![cfg(unix)]

use crate::g1389_merge_from_takes_the_branchs_newer_commits::Machines;
use crate::support::*;
use serde_json::json;
use std::path::PathBuf;

/// A change with a view on the first machine, and then main with `src/b.rs` changed and `more` new.
fn main_moved(more: Option<&str>) -> (Machines, String, PathBuf) {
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
