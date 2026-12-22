//! G1277 (a fleet finding, 2026-12-22: a box had some fifteen linked worktrees of one store, and
//! panels that read each as several actors. bay kept one saved listing for each worktree and actor,
//! over a hundred, and 32 reads again in 90 s built the same few). A listing depends on its
//! checkout only in a view, so the linked worktrees of one store share one saved listing per
//! actor. The store's own checkout keeps its own, stamped for reads that wait (G714).
//!
//! Guard to mutate: in `src/saved.rs` `place`, answer `root` for every read, and the second
//! worktree is served no saved listing.

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, result_json, unchecked_files};

const ACTOR: &str = "seat-one";

/// A read of the listing at `--deadline 0` in `dir`.
fn read_now(test_box: &TestBox, dir: &Path) -> Value {
    let (code, answer) = result_json(
        test_box
            .bay(dir)
            .args(["status", "--deadline", "0"])
            .env("BAY_ACTOR", ACTOR),
    );
    assert_eq!(code, 0, "{answer}");
    answer
}

/// How many listings `repo`'s store has saved for [`ACTOR`].
fn saved_listings(repo: &Path) -> usize {
    std::fs::read_dir(repo.join(".git/bay/status-answers"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|saved| saved["actor"] == ACTOR && saved["change"].is_null())
        .count()
}

/// A linked worktree of `repo` named `name`.
fn linked(test_box: &TestBox, repo: &Path, name: &str) -> PathBuf {
    let path = test_box.path().join(name);
    let at = path.to_str().unwrap();
    test_box.git_ok(repo, &["worktree", "add", "-q", "--detach", at]);
    path
}

#[test]
fn a_stores_worktrees_share_one_saved_listing() {
    // GIVEN a store with two linked worktrees, and a listing read in the first
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let first = linked(&test_box, &repo, "first");
    let second = linked(&test_box, &repo, "second");
    let answer = read_now(&test_box, &first);
    assert!(answer["detail"]["from_store"].is_null(), "{answer}");
    support::answered_sweep_ended(&repo, &answer);
    assert_eq!(saved_listings(&repo), 1);

    // WHEN the same actor reads the listing in the second
    let answer = read_now(&test_box, &second);

    // THEN it is served the listing saved in the first, and the store keeps one
    assert_eq!(answer["detail"]["from_store"], true, "{answer}");
    assert_eq!(saved_listings(&repo), 1);

    // AND the store's own checkout keeps a listing of its own
    let answer = read_now(&test_box, &repo);
    assert!(answer["detail"]["from_store"].is_null(), "{answer}");
    support::answered_sweep_ended(&repo, &answer);
    assert_eq!(saved_listings(&repo), 2);
}
