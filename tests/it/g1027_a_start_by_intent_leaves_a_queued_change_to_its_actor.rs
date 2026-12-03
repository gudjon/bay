//! G1027 (BACKLOG 461; a fleet finding, 2026-12-03: `bay start <intent>` watched another
//! actor's change for the whole takeover window and took it over while its operation waited in
//! the queue). A change in the queue makes no edits, so its quiet is no sign its actor left: a
//! start by intent never takes over another actor's change whose operation waits, and answers
//! `CHANGE_SUPERSEDED` at once, naming `bay start <change> --adopt`. `--adopt` still takes it.
//!
//! Guard to mutate: in `src/start.rs` `adopt_or_refuse`, the refusal of a waiting operation
//! (drop it: the start by intent takes the queued change over at once, as its chain is a day
//! old).

#![cfg(unix)]

use crate::support;

use std::time::{Duration, Instant};

use support::{TestBox, check_files, passing_result, result_json};

/// The takeover window: long enough that a watch of it fails the test's bound.
const TAKEOVER_S: u64 = 60;

#[test]
fn a_start_by_intent_leaves_a_queued_change_to_its_actor() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        format!("[runner]\ntakeover_s = {TAKEOVER_S}\n"),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);

    // GIVEN a change whose operation waits in the queue, its chain written a day ago, so its
    // actor shows idle past the window
    let day_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 86_400;
    let date = format!("@{day_ago} +0000");
    let (code, started) = result_json(
        test_box
            .bay(&repo)
            .env("GIT_COMMITTER_DATE", &date)
            .env("GIT_AUTHOR_DATE", &date)
            .args(["start", "CARD-QUEUED", "--paths", "src/"]),
    );
    assert_eq!(code, 0, "{started}");
    let id = started["change"].as_str().unwrap().to_owned();
    let view = std::path::PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/q.rs"), "fn q() {}\n").unwrap();
    let (code, queued) = result_json(
        test_box
            .bay(&view)
            .env("GIT_COMMITTER_DATE", &date)
            .env("GIT_AUTHOR_DATE", &date)
            .args(["merge"]),
    );
    assert_eq!(code, 0, "{queued}");
    assert_eq!(queued["decision"], "queued", "{queued}");

    // WHEN another actor starts its intent
    let other = test_box.clone_of(&remote, "other");
    let began = Instant::now();
    let (code, refused) = result_json(test_box.bay(&other).env("BAY_ACTOR", "agent-b").args([
        "start",
        "CARD-QUEUED",
        "--paths",
        "src/",
    ]));

    // THEN the change stays its actor's, at once, and the refusal names the way to take it
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "CHANGE_SUPERSEDED", "{refused}");
    assert_eq!(refused["change"], id.as_str(), "{refused}");
    assert!(
        refused["detail"]["why"]
            .as_str()
            .is_some_and(|why| why.contains("waits in the queue")),
        "{refused}"
    );
    assert_eq!(
        refused["detail"]["recovery"],
        format!("bay start {id} --adopt takes it over"),
        "{refused}"
    );
    assert!(
        began.elapsed() < Duration::from_secs(TAKEOVER_S / 2),
        "the refusal took {:?}: it watched the window",
        began.elapsed()
    );

    // AND --adopt takes it over
    let (code, adopted) = result_json(
        test_box
            .bay(&other)
            .env("BAY_ACTOR", "agent-b")
            .args(["start", &id, "--adopt"]),
    );
    assert_eq!(code, 0, "{adopted}");
    assert_eq!(adopted["detail"]["adopted"], true, "{adopted}");
}
