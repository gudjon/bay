//! G1349 (seen 2026-12-27: twelve seats' panels read one store at `--deadline 0` on a loaded machine;
//! each actor's saved answer was read again by a process of its own, and twelve did the same work
//! side by side for up to 13 minutes). The reads again of one store take turns, whatever answer
//! each builds, and a saved answer names the process that reads it again, so a program that reads
//! often can wait for its end.
//!
//! Guards to mutate: in `src/saved.rs`, `turn` locks nothing (both are saved while the turn is held);
//! `refresh` answers no process for a lock that is held (the second read names none).

use crate::support;

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{TestBox, result_json, unchecked_files};

/// A listing read at `--deadline 0` in `repo` as `actor`, any saved answer old enough to read again.
fn read_now(test_box: &TestBox, repo: &Path, actor: &str) -> Value {
    let (code, answer) = result_json(
        test_box
            .bay(repo)
            .args(["status", "--deadline", "0"])
            .env("BAY_ACTOR", actor)
            .env("BAY_TEST_REFRESH_AFTER_S", "0"),
    );
    assert_eq!(code, 0, "{answer}");
    answer
}

/// When the listing answer of `actor` in `repo`'s store was saved.
fn saved_at(repo: &Path, actor: &str) -> u64 {
    std::fs::read_dir(repo.join(".git/bay/status-answers"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
        .find(|saved| saved["actor"] == actor)
        .and_then(|saved| saved["saved"].as_u64())
        .expect("the actor's answer is saved")
}

#[test]
fn the_reads_again_of_one_store_take_turns_and_each_is_named() {
    // GIVEN a store with a saved listing of two actors, a ref moved since, and a read again that
    // has the turn
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let actors = ["seat-one", "seat-two"];
    for actor in actors {
        read_now(&test_box, &repo, actor);
    }
    support::sweeps_ended(&repo);
    let turn = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(repo.join(".git/bay/status-answers/turn"))
        .unwrap();
    turn.lock().unwrap();
    test_box.git_ok(&repo, &["update-ref", "refs/bay/moved-after-save", "HEAD"]);
    std::thread::sleep(Duration::from_millis(1100));
    let before = actors.map(|actor| saved_at(&repo, actor));

    // WHEN each actor reads, and reads once more
    let pids =
        actors.map(|actor| read_now(&test_box, &repo, actor)["detail"]["read_again"].clone());
    let again =
        actors.map(|actor| read_now(&test_box, &repo, actor)["detail"]["read_again"].clone());

    // THEN each answer names its own read again, and the second read names the same one
    assert!(pids.iter().all(|by| by["pid"].is_u64()), "{pids:?}");
    assert_ne!(pids[0], pids[1]);
    assert_eq!(again, pids);
    // AND neither builds an answer before its turn
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(actors.map(|actor| saved_at(&repo, actor)), before);

    // WHEN the turn is over THEN both are built, one after the other
    drop(turn);
    let until = Instant::now() + Duration::from_secs(120);
    while Instant::now() < until
        && actors
            .iter()
            .zip(before)
            .any(|(actor, before)| saved_at(&repo, actor) == before)
    {
        std::thread::sleep(Duration::from_millis(200));
    }
    for (actor, before) in actors.iter().zip(before) {
        assert!(
            saved_at(&repo, actor) > before,
            "{actor} was not read again"
        );
    }
}
