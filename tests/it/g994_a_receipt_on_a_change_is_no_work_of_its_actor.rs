//! G994 (a fleet finding, 2026-11-30: another actor's `bay abandon` of a change whose actor was
//! gone was refused, its receipt was written on the change's chain, and the `bay start <change>
//! --adopt` after it watched the whole takeover window, saying nothing, until the caller's
//! timeout ended it). A receipt says that a command failed: it is no work of the change's actor,
//! so a change idle past the window is still taken at once with receipts on top of its chain.
//!
//! Guard to mutate: in `src/start.rs` `holder_works`, the chain's quiet read from its newest
//! state that is not a receipt (read it from the head: the adoption waits out the whole window).

#![cfg(unix)]

use crate::support;

use std::time::{Duration, Instant};

use support::{TestBox, check_files, passing_result, result_json};

/// The takeover window: long enough that a watch of it fails the test's bound.
const TAKEOVER_S: u64 = 60;

#[test]
fn a_receipt_on_an_idle_change_never_holds_its_adoption() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        format!("[runner]\ntakeover_s = {TAKEOVER_S}\n"),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);

    // GIVEN a change its actor opened a day ago and left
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
            .args(["start", "CARD-GONE", "--paths", "src/"]),
    );
    assert_eq!(code, 0, "{started}");
    let id = started["change"].as_str().unwrap().to_owned();

    // AND another actor's abandon of it, refused, whose receipt is now the chain's head
    let other = test_box.clone_of(&remote, "other");
    let (code, refused) = result_json(
        test_box
            .bay(&other)
            .env("BAY_ACTOR", "agent-b")
            .args(["abandon", &id]),
    );
    assert_ne!(code, 0, "{refused}");
    assert_eq!(refused["reason"], "ABANDON_REFUSED", "{refused}");
    let head = test_box.git_bare(
        &remote,
        &[
            "log",
            "-1",
            "--format=%s",
            &format!("refs/bay/changes/{id}"),
        ],
    );
    assert!(head.starts_with("receipt "), "{head}");

    // WHEN that actor takes the change over
    let began = Instant::now();
    let (code, adopted) = result_json(
        test_box
            .bay(&other)
            .env("BAY_ACTOR", "agent-b")
            .args(["start", &id, "--adopt"]),
    );

    // THEN it is theirs at once, well inside the window
    assert_eq!(code, 0, "{adopted}");
    assert_eq!(adopted["detail"]["adopted"], true, "{adopted}");
    assert!(
        began.elapsed() < Duration::from_secs(TAKEOVER_S / 2),
        "the adoption took {:?}, watching the window of a change idle for a day under a receipt",
        began.elapsed()
    );
}
