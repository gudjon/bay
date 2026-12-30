//! G1300 (a team that ranked its waits: most of a change's time was before its first submit, and
//! nothing told work from waiting): `bay pause` says what an open change waits for, `bay status`
//! shows it beside the change's age, and `bay status --waits` sums it, with what the agent's
//! session did in that time, read from the hook's own records.
//!
//! Guards to mutate: in `src/start.rs` `resume`, never end the pause; in
//! `src/pause.rs`, let `submitted` skip `end_pause` or `Spent::of`, or drop the actor check of
//! `refused`; in `src/session.rs` `states_since`, count an idle prompt as a wait on a person.

// The box's check is a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use support::{TestBox, check_files, passing_result, result_json};

const SESSION: &str = "s-pause-1";

fn setup() -> (TestBox, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    (test_box, repo)
}

/// Runs bay as session [`SESSION`]: its result, whatever it decided.
fn bay(test_box: &TestBox, dir: &Path, args: &[&str]) -> (i32, Value) {
    result_json(test_box.bay(dir).env("BAY_SESSION", SESSION).args(args))
}

fn started(test_box: &TestBox, repo: &Path) -> (String, PathBuf) {
    let (code, started) = bay(test_box, repo, &["start", "CARD-1", "--paths", "src/"]);
    assert_eq!(code, 0, "{started}");
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/b.rs"), "fn b() {}\n").unwrap();
    (started["change"].as_str().unwrap().to_owned(), view)
}

/// `paused` of change `id`'s row in `bay status`.
fn paused(test_box: &TestBox, repo: &Path, id: &str) -> Value {
    let status = test_box.bay_ok(repo, &["status", id]);
    status["detail"]["changes"][0]["paused"].clone()
}

/// GIVEN an open change
/// WHEN its actor says what it waits for, picks it up again, says it again and submits
/// THEN status shows each wait while it holds, and the waits read sums them and the session's time
#[test]
fn a_pause_shows_until_the_change_goes_on_and_is_summed_after_it_merged() {
    let (test_box, repo) = setup();
    // The session's records: idle since long before the change, at the product's own prompt.
    let sessions = repo.join(".git/bay/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let line = json!({"schema": "bay.session/1", "at": "2026-01-01T00:00:00Z",
        "session": SESSION, "event": "notification", "state": "waiting",
        "waiting_for": {"kind": "idle_prompt"}});
    std::fs::write(
        sessions.join(format!("{SESSION}.jsonl")),
        format!("{line}\n"),
    )
    .unwrap();
    let (id, view) = started(&test_box, &repo);
    assert_eq!(paused(&test_box, &repo, &id), Value::Null);

    let words = [
        "pause",
        "--for",
        "person",
        "--why",
        "the owner picks a name",
    ];
    let (code, said) = bay(&test_box, &view, &words);
    assert_eq!(code, 0, "{said}");
    let now = paused(&test_box, &repo, &id);
    assert_eq!(now["for"], "person", "{now}");
    assert_eq!(now["why"], "the owner picks a name", "{now}");
    assert!(now["for_s"].as_u64().is_some(), "{now}");

    let (code, again) = bay(&test_box, &repo, &["start", &id]);
    assert_eq!(code, 0, "{again}");
    assert_eq!(paused(&test_box, &repo, &id), Value::Null);

    let (code, said) = bay(&test_box, &repo, &["pause", &id, "--for", "machine"]);
    assert_eq!(code, 0, "{said}");
    assert_eq!(paused(&test_box, &repo, &id)["for"], "machine");
    std::thread::sleep(std::time::Duration::from_secs(2));
    let (code, merged) = bay(&test_box, &view, &["merge", "--wait"]);
    assert_eq!(code, 0, "{merged}");

    let read = test_box.bay_ok(&repo, &["status", "--waits"]);
    let before = &read["detail"]["before_submit"];
    let rows = before["paused"].as_array().unwrap();
    let kind = |name: &str| rows.iter().find(|row| row["for"] == name);
    assert!(kind("person").is_some(), "{read}");
    assert!(
        kind("machine").unwrap()["total_s"].as_u64() >= Some(2),
        "{read}"
    );
    assert!(
        rows[0]["total_s"].as_u64() >= rows[1]["total_s"].as_u64(),
        "the longest first: {read}"
    );
    assert_eq!(before["session"]["merged"], 1, "{read}");
    assert_eq!(before["session"]["person_s"], 0, "{read}");
    assert_eq!(before["session"]["unseen_s"], 0, "{read}");
    assert!(before["session"]["idle_s"].as_u64() >= Some(2), "{read}");
    // The change that held most of that time is named, with its idle part.
    let longest = &before["longest"][0];
    assert_eq!(longest["change"], id.as_str(), "{read}");
    assert_eq!(longest["idle_s"], before["session"]["idle_s"], "{read}");
    assert_eq!(longest["took_s"], before["total_s"], "{read}");
}

/// GIVEN a change that is open, then merged
/// WHEN another actor pauses it, its own actor ends a wait it never named, or pauses it merged
/// THEN nothing is written, and the answer says why
#[test]
fn only_the_actor_of_an_open_change_says_what_it_waits_for() {
    let (test_box, repo) = setup();
    let (id, view) = started(&test_box, &repo);
    let (code, refused) = result_json(
        test_box
            .bay(&repo)
            .env("BAY_ACTOR", "someone-else")
            .args(["pause", &id, "--for", "release"]),
    );
    assert_ne!(code, 0, "{refused}");
    assert!(
        refused.to_string().contains("only its own actor"),
        "{refused}"
    );
    let (code, none) = bay(&test_box, &view, &["pause", "--over"]);
    assert_eq!(code, 0, "{none}");
    assert_eq!(none["detail"]["paused"], Value::Null);
    let (code, merged) = bay(&test_box, &view, &["merge", "--wait"]);
    assert_eq!(code, 0, "{merged}");
    let (code, late) = bay(&test_box, &repo, &["pause", &id, "--for", "person"]);
    assert_ne!(code, 0, "{late}");
    // A change with no wait and no session record has neither in the read.
    let read = test_box.bay_ok(&repo, &["status", "--waits"]);
    let before = &read["detail"]["before_submit"];
    assert_eq!(before["paused"], json!([]), "{read}");
    assert_eq!(before["session"], Value::Null, "{read}");
}
