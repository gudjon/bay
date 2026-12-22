//! G1237 (a measurement, 2026-12-17: on a box whose panels read some 40 saved answers every 4 s,
//! the reads again behind them used 422 CPU-minutes in 24 h; each took 3-11 s, and the next began
//! 5 s after one saved). A saved answer served at `--deadline 0` is read again in the background
//! no sooner than four times what its last build took; an answer that took little is read again
//! after 5 s, as before.
//!
//! Guard to mutate: in `src/saved.rs` `read_again_after_s`, answer `REFRESH_AFTER_S` alone, and
//! the answer whose build took an hour is read again at once.

use crate::support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use support::{TestBox, result_json, unchecked_files};

use crate::g617_a_listings_sweep_serves_the_reads_in_its_window::OPEN;

const ACTOR: &str = "seat-one";

/// The saved answer of the listing as [`ACTOR`] in `repo`'s store: its file and its content.
fn listing_answer(repo: &Path) -> (PathBuf, Value) {
    let dir = repo.join(".git").join("bay").join("status-answers");
    std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .find_map(|path| {
            let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
            (saved["actor"] == ACTOR && saved["change"].is_null()).then_some((path, saved))
        })
        .expect("no saved listing answer")
}

/// Makes the saved listing answer 30 s old, with a build that took `took_ms`.
fn age_answer(repo: &Path, took_ms: u64) -> u64 {
    let (path, mut saved) = listing_answer(repo);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    saved["saved"] = json!(now - 30);
    saved["took_ms"] = json!(took_ms);
    std::fs::write(&path, saved.to_string()).unwrap();
    now - 30
}

/// A read of the listing at `--deadline <deadline>` in `repo`, in the window of the last sweep.
fn read(test_box: &TestBox, repo: &Path, deadline: &str) -> Value {
    let (code, answer) = result_json(
        test_box
            .bay(repo)
            .args(["status", "--deadline", deadline])
            .env("BAY_TEST_SWEPT_S", OPEN)
            .env("BAY_ACTOR", ACTOR),
    );
    assert_eq!(code, 0, "{answer}");
    answer
}

/// Whether a read again of the listing answer holds its lock in `repo`'s store.
fn reading_again(repo: &Path) -> bool {
    std::fs::read_dir(repo.join(".git").join("bay").join("status-answers"))
        .unwrap()
        .flatten()
        .any(|entry| entry.path().extension().is_some_and(|ext| ext == "refresh"))
}

#[test]
fn an_answer_is_read_again_no_sooner_than_four_times_its_build() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    // The first read waits for its sweep and saves the listing itself. One at `--deadline 0` left
    // before its sweep took the lock (under load, 2026-12-22), so nothing below waited for it, and
    // it saved a current answer over the aged one: the last read then started no read again.
    let _ = read(&test_box, &repo, "120");
    support::sweeps_ended(&repo);
    // GIVEN a saved listing answer 30 s old, whose build took an hour, and a ref moved since
    let saved = age_answer(&repo, 3_600_000);
    test_box.git_ok(&repo, &["update-ref", "refs/bay/moved-after-save", "HEAD"]);

    // WHEN the listing is read at once
    let answer = read(&test_box, &repo, "0");

    // THEN it is the saved answer, and no read again starts behind it
    assert_eq!(answer["detail"]["from_store"], true, "{answer}");
    assert_eq!(answer["detail"]["current"], false, "{answer}");
    assert!(
        !reading_again(&repo),
        "a read again started behind an answer 30 s old"
    );
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(
        listing_answer(&repo).1["saved"],
        json!(saved),
        "the answer was read again"
    );

    // GIVEN the same answer, whose build took 1 s
    support::sweeps_ended(&repo);
    let saved = age_answer(&repo, 1000);

    // WHEN the listing is read at once
    let answer = read(&test_box, &repo, "0");

    // THEN a read again behind it saves a newer answer
    assert_eq!(answer["detail"]["from_store"], true, "{answer}");
    let until = Instant::now() + Duration::from_secs(60);
    while listing_answer(&repo).1["saved"] == json!(saved) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_ne!(
        listing_answer(&repo).1["saved"],
        json!(saved),
        "no read again saved a newer answer"
    );
}
