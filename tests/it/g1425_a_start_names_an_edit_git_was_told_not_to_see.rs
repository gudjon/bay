//! G1425. `bay start <change>` says how to get past an edit that Git was told not to see.
//!
//! Found 2026-12-30 by reading: a file under `git update-index --assume-unchanged` is in no draft, so
//! when main changes it too, Git keeps the edit and refuses to move the view. bay took that for a write
//! of the same moment and said to run the command again, which stopped the same way each time.
//!
//! The guard to mutate: `move_onto_main` in `src/start.rs`, never `Moved::Unseen`: the answer names no
//! file. Every changed file as unseen: `g1403` is red.
#![cfg(unix)]

use crate::g1403_taking_main_in_writes_over_no_file::main_moved;
use crate::support::*;

#[test]
fn a_start_names_an_edit_git_was_told_not_to_see_and_the_way_past_it() {
    // GIVEN an edit of a file main changed too, which Git was told not to see
    let (team, change, view) = main_moved(None);
    let hide = ["update-index", "--assume-unchanged", "src/b.rs"];
    team.test_box.git_ok(&view, &hide);
    // Of another length: Git can take an edit of the same size and second for no edit.
    std::fs::write(view.join("src/b.rs"), "my own longer text\n").unwrap();
    let start = || result_json(team.test_box.bay(&team.first).args(["start", &change])).1;

    // WHEN the view takes main in, THEN the answer names the file and the command
    let refused = start();
    let said = refused["detail"].as_str().unwrap();
    let way = format!(
        "git -C '{}' update-index --no-assume-unchanged -- 'src/b.rs',",
        view.display()
    );
    assert!(said.contains(&way), "{refused}");
    let kept = std::fs::read_to_string(view.join("src/b.rs")).unwrap();
    assert_eq!(kept, "my own longer text\n");

    // AND after that command both sides of the file are shown
    let show = ["update-index", "--no-assume-unchanged", "--", "src/b.rs"];
    team.test_box.git_ok(&view, &show);
    let next = start();
    assert_eq!(next["reason"], "MERGE_CONFLICT", "{next}");
    let both = std::fs::read_to_string(view.join("src/b.rs")).unwrap();
    assert!(
        both.contains("my own") && both.contains("main moved"),
        "{both}"
    );
}
