//! G1280 (a gate failure, 2026-12-22: the one read again behind a saved answer saved nothing in
//! 60 s). A read again in a store's own checkout dropped its answer when any ref moved while it was
//! built, so on a store that moves all the time each one was built for nothing, and the reader kept
//! the old answer. It is saved for the reads at `--deadline 0`; a read that waits never serves it.
//!
//! Guard to mutate: in `src/saved.rs` `Before::save`, return when the store moved, and the old
//! answer stays.

#![cfg(unix)]

use crate::support;

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{TestBox, result_json};

use crate::g617_a_listings_sweep_serves_the_reads_in_its_window::{OPEN, store};

/// A listing read in `dir` with `args`, whose read again waits before its save.
fn read(test_box: &TestBox, dir: &Path, args: &[&str], trace: &Path) -> Value {
    let (code, result) = result_json(
        test_box
            .bay(dir)
            .arg("status")
            .args(args)
            .env("BAY_ACTOR", "reader")
            .env("BAY_TEST_SWEPT_S", OPEN)
            .env("BAY_TEST_REFRESH_AFTER_S", "0")
            .env("BAY_TEST_SAVE_DELAY_MS", "3000")
            .env("BAY_TEST_SECTION_TRACE", trace),
    );
    assert_eq!(code, 0, "{result}");
    result
}

/// Waits up to a minute until `done`.
fn wait(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < until, "not in a minute: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_read_again_is_saved_though_a_ref_moved_while_it_was_built() {
    // GIVEN a store's own checkout with a saved listing answer, and a ref moved since
    let (test_box, _, _, reader, _) = store();
    let _ = read(&test_box, &reader, &[], &test_box.path().join("first.txt"));
    support::sweeps_ended(&reader);
    test_box.git_ok(&reader, &["update-ref", "refs/bay/moved-once", "HEAD"]);
    std::thread::sleep(Duration::from_millis(2100));
    // WHEN a read at `--deadline 0` has it read again, and another ref moves after the listing is
    // built and before it is saved
    let trace = test_box.path().join("again.txt");
    let served = read(&test_box, &reader, &["--deadline", "0"], &trace);
    assert_eq!(served["detail"]["from_store"], true, "{served}");
    wait("the listing is built again", || {
        std::fs::read_to_string(&trace)
            .is_ok_and(|text| text.lines().any(|line| line.starts_with("listing ")))
    });
    test_box.git_ok(&reader, &["update-ref", "refs/bay/moved-twice", "HEAD"]);
    let answers = reader.join(".git/bay/status-answers");
    wait("the read again ended", || {
        !std::fs::read_dir(&answers)
            .unwrap()
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "refresh"))
    });
    // THEN the next such read is served the answer read again, not the old one
    let old = served["detail"]["age_s"].as_u64().unwrap();
    let next = read(
        &test_box,
        &reader,
        &["--deadline", "0"],
        &test_box.path().join("next.txt"),
    );
    assert_eq!(next["detail"]["from_store"], true, "{next}");
    assert!(
        next["detail"]["age_s"].as_u64().unwrap() < old,
        "the old answer: {next}"
    );
    // AND it is not current, and a read that waits builds its own
    assert_eq!(next["detail"]["current"], false, "{next}");
    let waits = read(&test_box, &reader, &[], &test_box.path().join("waits.txt"));
    assert!(waits["detail"]["saved_s"].is_null(), "{waits}");
}
