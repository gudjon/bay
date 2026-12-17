//! G1226 (a fleet finding, 2026-12-17: a plain `bay start <card>` of a card whose change another
//! actor had worked on minutes before watched it for the whole 900 s takeover window). A start
//! without `--adopt` never watches another actor's change: it takes one idle past the window at
//! once (G697), and otherwise answers `CHANGE_SUPERSEDED` at once, naming why and
//! `bay start <change> --adopt`. The watch of the window belongs to `--adopt`.
//!
//! Guard to mutate: in `src/start.rs` `holder_works`, the answer when `watch` is false (drop
//! it: the start watches the window and the test's bound fails).

#![cfg(unix)]

use crate::support;

use std::time::{Duration, Instant};

use support::{TestBox, check_files, passing_result, result_json};

/// The takeover window: long enough that a watch of it fails the test's bound.
const TAKEOVER_S: u64 = 120;

#[test]
fn a_start_answers_at_once_on_a_change_another_actor_works_on() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        format!("[runner]\ntakeover_s = {TAKEOVER_S}\n"),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);

    // GIVEN a change its actor started just now
    let started = test_box.bay_ok(&repo, &["start", "CARD-BUSY", "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();

    // WHEN another actor, on another clone, starts its intent
    let other = test_box.clone_of(&remote, "other");
    let began = Instant::now();
    let (code, refused) = result_json(test_box.bay(&other).env("BAY_ACTOR", "agent-b").args([
        "start",
        "CARD-BUSY",
        "--paths",
        "src/",
    ]));

    // THEN it is refused at once, with why and the way to take the change over
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "CHANGE_SUPERSEDED", "{refused}");
    assert_eq!(refused["change"], id.as_str(), "{refused}");
    assert!(
        refused["detail"]["why"]
            .as_str()
            .is_some_and(|why| why.contains("its actor worked on it")
                && why.contains(&format!("takeover window of {TAKEOVER_S} s"))),
        "{refused}"
    );
    assert_eq!(
        refused["detail"]["recovery"],
        format!(
            "bay start {id} --adopt takes it over once its actor is idle for the takeover window"
        ),
        "{refused}"
    );
    assert!(
        began.elapsed() < Duration::from_secs(TAKEOVER_S / 2),
        "the refusal took {:?}: it watched the window",
        began.elapsed()
    );

    // AND the change is still its actor's: the actor picks it up as its own
    let (code, own) = result_json(test_box.bay(&repo).args(["start", &id]));
    assert_eq!(code, 0, "{own}");
    assert_eq!(own["change"], id.as_str(), "{own}");
}
