//! G1246 (a measurement, 2026-12-18 on one busy host: 26 of 129 background reads again saved their
//! listing twice, 1-2 s apart, 13 % of the time spent building listings; 46 of 47 such pairs in two
//! windows were in linked worktrees). A read again (G778) built the listing from the store at once
//! and saved it, and the sweep it started, whose answer it never took, built the listing again to
//! save it. A read again waits for its sweep's answer and takes it, so the listing is built once,
//! after the sweep. A read in a linked worktree that took its sweep's answer saves the listing for
//! it, as a read in the store's own checkout does (G971): only the own checkout serves a saved
//! listing to a read that waits (G714).
//!
//! Guards to mutate: in `src/status.rs` `fetch_swept`, a read again waits for no sweep, and the
//! listing is built twice; in `run`, a read in a linked worktree saves the listing for no sweep,
//! and its sweep builds it again.

#![cfg(unix)]

use crate::support;

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{TestBox, result_json};

use crate::g617_a_listings_sweep_serves_the_reads_in_its_window::{OPEN, store};

/// A listing read at `--deadline 0` in `dir` as the actor `reader`, with a sweep window of
/// `window` seconds and any saved answer old enough to read again; it and what it starts trace
/// the sections of each listing they build to `trace`.
fn read_now(test_box: &TestBox, dir: &Path, window: &str, trace: &Path) -> Value {
    let (code, result) = result_json(
        test_box
            .bay(dir)
            .args(["status", "--deadline", "0"])
            .env("BAY_ACTOR", "reader")
            .env("BAY_TEST_SWEPT_S", window)
            .env("BAY_TEST_REFRESH_AFTER_S", "0")
            .env("BAY_TEST_SECTION_TRACE", trace),
    );
    assert_eq!(code, 0, "{result}");
    result
}

/// Waits until no read again holds its lock in the store whose own checkout is `store`, and
/// its sweep has ended.
fn reads_again_ended(store: &Path) {
    let answers = store.join(".git/bay/status-answers");
    let until = Instant::now() + Duration::from_secs(120);
    while Instant::now() < until
        && std::fs::read_dir(&answers).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.path().extension().is_some_and(|ext| ext == "refresh"))
        })
    {
        std::thread::sleep(Duration::from_millis(100));
    }
    support::sweeps_ended(store);
}

/// The listings built in `trace`: each build reads the changes it shows, in a read or in its
/// sweep. (The scan of the trunk G971 counts runs once in a store: the commit that added the
/// config is an answer kept for the next process, G721.)
fn listing_builds(trace: &Path) -> (usize, String) {
    let text = std::fs::read_to_string(trace).unwrap_or_default();
    let builds = text
        .lines()
        .filter(|line| line.starts_with("shown_changes "))
        .count();
    (builds, text)
}

/// The sweep the saved listing answer of `reader` at `dir` was built after.
fn saved_after_sweep(store: &Path, dir: &Path) -> Value {
    // G1277: a linked worktree's listing is saved for all of them, at the store's directory.
    let place = if dir == store {
        dir.to_path_buf()
    } else {
        store.join(".git")
    };
    let root = place.canonicalize().expect("the checkout exists");
    std::fs::read_dir(store.join(".git/bay/status-answers"))
        .expect("answers were saved")
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
        .find(|saved| {
            saved["actor"] == "reader"
                && saved["root"]
                    .as_str()
                    .and_then(|path| Path::new(path).canonicalize().ok())
                    .is_some_and(|path| path == root)
        })
        .map(|saved| saved["swept_at"].clone())
        .expect("no saved listing answer of the reader")
}

/// The listings built when the saved listing answer at `dir`, a checkout of the store whose own
/// checkout is `store`, is read again behind a read at `--deadline 0` past the last sweep's
/// window, and the sweep the answer saved after it was built after.
fn read_again(test_box: &TestBox, store: &Path, dir: &Path) -> ((usize, String), Value, Value) {
    let first = test_box.path().join("first-sections.txt");
    let answer = read_now(test_box, dir, OPEN, &first);
    support::answered_sweep_ended(store, &answer);
    reads_again_ended(store);
    let before = saved_after_sweep(store, dir);
    // A ref of the store moved after the answer was saved, so it is no longer current (G778b).
    test_box.git_ok(store, &["update-ref", "refs/bay/moved-after-save", "HEAD"]);
    std::thread::sleep(Duration::from_millis(1100));
    let trace = test_box.path().join("again-sections.txt");
    let served = read_now(test_box, dir, "0", &trace);
    assert_eq!(served["detail"]["from_store"], true, "{served}");
    reads_again_ended(store);
    (
        listing_builds(&trace),
        before,
        saved_after_sweep(store, dir),
    )
}

#[test]
fn a_read_again_builds_the_listing_once() {
    // GIVEN a store's own checkout with a saved listing answer, and a ref moved since
    let (test_box, _, _, reader, _) = store();
    // WHEN a read at `--deadline 0` is served it and has it read again, past the sweep's window
    let (builds, before, after) = read_again(&test_box, &reader, &reader);
    // THEN the listing was built once, in the read again or in its sweep
    let (builds, sections) = builds;
    assert_eq!(
        builds, 1,
        "the listing was built {builds} times: {sections}"
    );
    // AND the answer saved is the store after the read again's sweep
    assert!(
        after.is_string() && after != before,
        "{before} then {after}"
    );
}

#[test]
fn a_read_again_in_a_linked_worktree_builds_the_listing_once() {
    // GIVEN a linked worktree of a store, with a saved listing answer, and a ref moved since
    let (test_box, _, _, reader, _) = store();
    let linked = test_box.path().join("reader-linked");
    test_box.git_ok(
        &reader,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    // WHEN a read at `--deadline 0` in it is served it and has it read again, past the window
    let (builds, before, after) = read_again(&test_box, &reader, &linked);
    // THEN the listing was built once
    let (builds, sections) = builds;
    assert_eq!(
        builds, 1,
        "the listing was built {builds} times: {sections}"
    );
    // AND the answer saved is the store after the read again's sweep
    assert!(
        after.is_string() && after != before,
        "{before} then {after}"
    );
}
