//! G1429 (seen 2027-01-01: an agent that knew only the public text set a project up): five answers
//! named a wrong next step or left one out. A merge with no runner said bay adds it next; a start
//! that had put the conflict in the view said to start again; a refused talk named one of the two
//! lines it needs; the setup plan left out two files; and no status named the merge to undo.
//!
//! Guards to mutate (each makes a case here fail): `src/publish.rs` `left_to_nobody`
//! returning `sent` at once; `src/presence.rs` `runner_gone`, the `any_fresh` return, with the fetch's
//! rows judged dead; `src/start.rs` the two `IN_THE_VIEW`; `src/talk/send.rs` both `talk_keys`;
//! `src/first_setup.rs` `writes.push(hooks)`; `src/status.rs` `last_merged` saying `None`;
//! `src/result.rs` the `repository` case of `RemoteUnreachable`.

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::{TestBox, check_files, passing_result, result_json};

/// A repository whose check passes, and its bare remote.
fn checked(test_box: &TestBox) -> PathBuf {
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("tests/list.txt", "a\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    repo
}

fn edited(test_box: &TestBox, repo: &Path, card: &str, text: &str) -> (String, PathBuf) {
    let started = test_box.bay_ok(repo, &["start", card, "--paths", "tests/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("tests/list.txt"), text).unwrap();
    (started["change"].as_str().unwrap().to_owned(), view)
}

#[test]
fn a_merge_with_no_runner_alive_says_what_to_run() {
    // GIVEN a project where no runner ever ran WHEN an agent sends a change and leaves
    let test_box = TestBox::new();
    let repo = checked(&test_box);
    let (id, view) = edited(&test_box, &repo, "CARD-1", "a\nb\n");
    let sent = test_box.bay_ok(&view, &["merge"]);
    // THEN it is told that it waits, and both ways on
    assert_eq!(sent["decision"], "queued", "{sent}");
    let said = sent["say"].as_str().unwrap();
    assert!(
        said.contains("no runner of this project was seen lately"),
        "{sent}"
    );
    let next = sent["next_step"].as_str().unwrap();
    assert!(next.contains("bay runner run"), "{sent}");
    assert!(next.contains(&format!("bay merge {id} --wait")), "{sent}");

    // WHEN a runner made its pass THEN the change is on main, and the next one is not told so
    test_box.bay_ok(&repo, &["runner", "run", "--once"]);
    let (_, view) = edited(&test_box, &repo, "CARD-2", "a\nb\nc\n");
    let sent = test_box.bay_ok(&view, &["merge"]);
    assert_eq!(sent["decision"], "queued", "{sent}");
    assert!(sent["detail"]["warnings"].is_null(), "{sent}");
    assert!(
        sent["say"].as_str().unwrap().contains("adds it to main"),
        "{sent}"
    );
}

#[test]
fn a_start_that_shows_the_conflict_never_says_to_start_again() {
    let test_box = TestBox::new();
    let repo = checked(&test_box);
    let (id, view) = edited(&test_box, &repo, "CARD-1", "a\nmine\n");
    let (theirs, their_view) = edited(&test_box, &repo, "CARD-2", "a\ntheirs\n");
    test_box.bay_ok(&their_view, &["merge", "--wait"]);

    // THEN a status with nothing else to tell names that merge and its undo
    let (_, other) = result_json(
        test_box
            .bay(&repo)
            .env("BAY_ACTOR", "somebody-else")
            .arg("status"),
    );
    assert_eq!(other["detail"]["last_merged"]["change"], *theirs, "{other}");

    // WHEN the start puts the conflict in the view, and again while the markers are there
    for round in 0..2 {
        let (code, refused) = result_json(test_box.bay(&repo).args(["start", &id]));
        assert_eq!(code, 10, "{refused}");
        assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
        let next = refused["next_step"].as_str().unwrap();
        assert!(!next.contains("bay start"), "{refused}");
        assert!(next.contains("bay merge"), "{refused}");
        // G1433: the first answer says whose text is on which side of the markers
        if round == 0 {
            let why = refused["detail"]["next"].as_str().unwrap();
            assert!(
                why.contains("main's text is under <<<<<<<, yours is above >>>>>>>"),
                "{refused}"
            );
            let text = std::fs::read_to_string(view.join("tests/list.txt")).unwrap();
            let (above, below) = text.split_once("=======").unwrap();
            assert!(above.contains("theirs") && below.contains("mine"), "{text}");
        }
    }
    assert!(
        std::fs::read_to_string(view.join("tests/list.txt"))
            .unwrap()
            .contains("<<<<<<<")
    );
}

#[test]
fn a_refused_talk_names_each_line_it_needs() {
    let test_box = TestBox::new();
    let repo = checked(&test_box);
    let (code, refused) = result_json(test_box.bay(&repo).args(["talk", "alice", "Ready?"]));
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "TALK_REFUSED", "{refused}");
    let said = refused["say"].as_str().unwrap();
    assert!(said.contains("[talk] enabled = true"), "{refused}");
    assert!(said.contains("signing = \"approvals\""), "{refused}");
}

#[test]
fn the_setup_plan_names_each_file_setup_writes() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    std::fs::remove_dir_all(repo.join(".bay")).unwrap();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    test_box.git_ok(&repo, &["add", "a.txt"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "the project"]);
    let plan = test_box.bay_ok(&repo, &["setup", "--check", "true"]);
    let guide = PathBuf::from(plan["detail"]["guides"][0].as_str().unwrap());
    assert!(!guide.exists(), "{plan}");
    let ready = test_box.bay_ok(&repo, &["setup", "--check", "true", "--yes"]);
    assert_eq!(plan["detail"]["would_write"], ready["detail"]["wrote"]);
    assert!(guide.exists(), "{plan}");
}

#[test]
fn a_doctor_outside_a_project_never_blames_the_network() {
    let test_box = TestBox::new();
    let (code, red) = result_json(test_box.bay(test_box.path()).arg("doctor"));
    assert_eq!(code, 10, "{red}");
    assert_eq!(red["reason"], "REMOTE_UNREACHABLE", "{red}");
    let said = red["say"].as_str().unwrap();
    assert!(said.contains("not in a Git project"), "{red}");
    assert!(
        !red["next_step"].as_str().unwrap().contains("network"),
        "{red}"
    );
}
