//! G1076 (BACKLOG 508; a fleet finding, 2026-12-06: `bay start <intent>` took over another
//! actor's change once its chain was quiet for the takeover window, while that actor's view on
//! the same machine held a commit its chain did not record yet). Work a view holds and no
//! checkpoint records is no part of the chain's quiet: a start without `--adopt` leaves such a
//! change to its actor at once and answers `CHANGE_SUPERSEDED`, naming `bay start <change>
//! --adopt`. `--adopt` still takes it, and a view that holds no such work is taken at once.
//!
//! Guards to mutate: in `src/start.rs` `adopt_or_refuse`, the refusal of a view that holds
//! work (drop it: the start takes the change and its view at once); in `view_holds_work`, the
//! read of the view's work (`false`: the same; `true`: a clean view is refused).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use support::{TestBox, check_files, passing_result, result_json};

/// The takeover window: long enough that a watch of it fails the test's bound.
const TAKEOVER_S: u64 = 60;

/// A start of `intent` by the default actor, its chain written a day ago, so its actor shows
/// idle past the window: the change and its view.
fn started_a_day_ago(test_box: &TestBox, repo: &Path, intent: &str) -> (String, PathBuf) {
    let day_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 86_400;
    let date = format!("@{day_ago} +0000");
    let (code, started) = result_json(
        test_box
            .bay(repo)
            .env("GIT_COMMITTER_DATE", &date)
            .env("GIT_AUTHOR_DATE", &date)
            .args(["start", intent, "--paths", "src/"]),
    );
    assert_eq!(code, 0, "{started}");
    (
        started["change"].as_str().unwrap().to_owned(),
        PathBuf::from(started["detail"]["view"].as_str().unwrap()),
    )
}

fn seeded(test_box: &TestBox) -> PathBuf {
    let repo = test_box.repo_any("repo");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        format!("[runner]\ntakeover_s = {TAKEOVER_S}\n"),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    repo
}

#[test]
fn a_start_leaves_a_change_whose_view_here_holds_work_to_its_actor() {
    let test_box = TestBox::new();
    let repo = seeded(&test_box);
    // GIVEN a change idle on its chain for a day, whose view on this machine holds a commit of
    // its actor that no checkpoint records
    let (id, view) = started_a_day_ago(&test_box, &repo, "CARD-VIEW");
    std::fs::write(view.join("src/v.rs"), "fn v() {}\n").unwrap();
    test_box.git_ok(&view, &["add", "--all", "--sparse"]);
    test_box.git_ok(&view, &["commit", "-q", "-m", "the actor's own commit"]);

    // WHEN another actor on the same machine starts the intent
    let began = Instant::now();
    let (code, refused) = result_json(test_box.bay(&repo).env("BAY_ACTOR", "agent-b").args([
        "start",
        "CARD-VIEW",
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
            .is_some_and(|why| why.contains("holds work of") && why.contains("does not record")),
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
    assert!(view.join("src/v.rs").exists(), "the view lost its work");

    // AND --adopt takes it over, with the work its view holds
    let (code, adopted) = result_json(
        test_box
            .bay(&repo)
            .env("BAY_ACTOR", "agent-b")
            .args(["start", &id, "--adopt"]),
    );
    assert_eq!(code, 0, "{adopted}");
    assert_eq!(adopted["detail"]["adopted"], true, "{adopted}");
    assert!(
        view.join("src/v.rs").exists(),
        "the adoption lost the view's work"
    );
}

#[test]
fn a_start_takes_an_idle_change_whose_view_here_holds_no_work_at_once() {
    let test_box = TestBox::new();
    let repo = seeded(&test_box);
    // GIVEN a change idle on its chain for a day, whose view on this machine holds nothing its
    // chain does not record
    let (id, _view) = started_a_day_ago(&test_box, &repo, "CARD-CLEAN");

    // WHEN another actor on the same machine starts the intent
    let began = Instant::now();
    let (code, adopted) = result_json(test_box.bay(&repo).env("BAY_ACTOR", "agent-b").args([
        "start",
        "CARD-CLEAN",
        "--paths",
        "src/",
    ]));

    // THEN it takes the change over at once (G697), as before
    assert_eq!(code, 0, "{adopted}");
    assert_eq!(adopted["change"], id.as_str(), "{adopted}");
    assert_eq!(adopted["detail"]["adopted"], true, "{adopted}");
    assert!(
        began.elapsed() < Duration::from_secs(TAKEOVER_S / 2),
        "the takeover took {:?}: it watched the window",
        began.elapsed()
    );
}
