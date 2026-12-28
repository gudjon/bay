//! G1362: an idle session wakes with the outcome of an operation it left queued in another
//! repository of its box.
//!
//! The idle wait (`bay hook talk-wait`) runs in the repository the session works in, and read the
//! markers of that repository alone. A session that merged into a second one was never told how
//! the merge ended. A marker now names its repository in the box's state, and the wait reads its
//! actor's markers in each one named. A marker of another session live here is left for it.

// The checks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::{TestBox, check_files, passing_result, result_json};

const SESSION: &str = "s-g1362-seat";
/// A name with a `_` hears its outcomes too (G1363).
const ACTOR: &str = "team_x";

/// `bay hook talk-wait` in `dir` as `session`: its exit code and the wake's text.
fn wait(test_box: &TestBox, dir: &Path, session: &str) -> (i32, String) {
    let out = test_box
        .bay(dir)
        .env("BAY_ACTOR", ACTOR)
        .env("BAY_SESSION", session)
        .env("BAY_TEST_TALK_POLL_MS", "20")
        .args(["hook", "talk-wait"])
        .write_stdin(format!(
            "{{\"session_id\": \"{session}\", \"hook_event_name\": \"Stop\"}}"
        ))
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Two repositories on one box, and a change of the session's merged in the second by a runner of
/// another clone after `bay merge` answered `queued`: the change, and both repositories.
fn merged_in_the_other(test_box: &TestBox) -> (String, PathBuf, PathBuf) {
    let home = test_box.repo_any("home-repo");
    test_box.seed_with_check(
        &home,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let other = test_box.repo_any("other");
    test_box.seed_with_check(
        &other,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let as_actor = |dir: &Path, args: &[&str]| {
        result_json(
            test_box
                .bay(dir)
                .env("BAY_ACTOR", ACTOR)
                .env("BAY_SESSION", SESSION)
                .args(args),
        )
    };
    let (code, started) = as_actor(&other, &["start", "CARD-1", "--paths", "src/"]);
    assert_eq!(code, 0, "{started}");
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/new.rs"), "fn new() {}\n").unwrap();
    let (code, queued) = as_actor(&view, &["merge"]);
    assert_eq!(code, 0, "{queued}");
    assert_eq!(queued["decision"], "queued", "{queued}");
    let executor = test_box.clone_of(&test_box.path().join("other-remote.git"), "executor");
    let ran = test_box.bay_ok(&executor, &["runner", "run", "--once"]);
    assert_eq!(ran["detail"]["ran"][0]["decision"], "merged", "{ran}");
    (id, home, other)
}

#[test]
fn a_merge_in_another_repository_wakes_the_session_once() {
    let test_box = TestBox::new();
    // GIVEN a session at work in one repository, whose queued operation merged in another
    let (id, home, _) = merged_in_the_other(&test_box);
    // WHEN it goes idle where it works
    let (code, told) = wait(&test_box, &home, SESSION);
    // THEN it wakes with one line that says so
    assert_eq!(code, 2, "{told}");
    assert!(
        told.contains(&format!("bay: change {id}: merged {id}.1 as ")),
        "{told}"
    );
    assert_eq!(told.lines().count(), 1, "{told}");
    // AND its record there names the operation it was told of
    let record = home.join(format!(".git/bay/sessions/{SESSION}.jsonl"));
    let text = std::fs::read_to_string(record).unwrap();
    assert!(text.contains(&format!("\"{id}.1\"")), "{text}");
    // AND a second wait has nothing to say
    let (code, again) = wait(&test_box, &home, SESSION);
    assert_eq!((code, again.as_str()), (0, ""));
}

#[test]
fn a_marker_of_another_session_live_here_is_left_for_it() {
    let test_box = TestBox::new();
    let (id, home, other) = merged_in_the_other(&test_box);
    // GIVEN the session that queued the operation is live where it works
    test_box
        .bay(&home)
        .env("BAY_ACTOR", ACTOR)
        .env("BAY_SESSION", SESSION)
        .args(["hook", "session-start"])
        .write_stdin(format!(
            "{{\"session_id\": \"{SESSION}\", \"hook_event_name\": \"SessionStart\", \"source\": \"startup\"}}"
        ))
        .output()
        .unwrap();
    // WHEN another session of its actor goes idle there
    let (code, told) = wait(&test_box, &home, "s-g1362-second");
    // THEN it hears nothing, and the marker stays
    assert_eq!((code, told.as_str()), (0, ""));
    let held = std::fs::read_dir(other.join(".git/bay/awaiting"))
        .unwrap()
        .flatten()
        .any(|actor| actor.path().join(format!("{id}.1")).exists());
    assert!(held, "the marker is gone");
    // AND the session that queued it is told
    let (code, told) = wait(&test_box, &home, SESSION);
    assert_eq!(code, 2, "{told}");
    assert!(told.contains(&format!("{id}: merged")), "{told}");
}
