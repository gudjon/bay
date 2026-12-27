//! G1304 (measured 2026-12-24): each fetch into a runner's blob-less store copied tens of
//! megabytes it held already, because Git copies an unmarked pack's objects into the fetched
//! pack also when a marked pack holds them. After one compaction no fetch copies them again, and
//! what only this store holds stays, unmarked.
//!
//! Guards to mutate, in `src/packs/tidy.rs`: `run` without `drop_copies` (the fetch copies
//! again); `drop_copies` without the `^` lines (the same); the `kept` filter gone (the second
//! run deletes the pack it wrote, and the unpushed commit with it).

#![cfg(unix)]

use crate::support;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use support::{TestBox, unchecked_files};

/// The pack files of the store `git_dir`, each with its size and whether it is marked.
fn packs(git_dir: &Path) -> Vec<(PathBuf, u64, bool)> {
    std::fs::read_dir(git_dir.join("objects/pack"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "pack"))
        .map(|path| {
            let size = path.metadata().unwrap().len();
            let marked = path.with_extension("promisor").exists();
            (path, size, marked)
        })
        .collect()
}

fn bytes(git_dir: &Path) -> u64 {
    packs(git_dir).iter().map(|pack| pack.1).sum()
}

/// A partial clone of `url` that holds two commits of its own: one it pushed as `side`, with 20
/// big files, and one it did not push. Answers its folder and that second commit.
fn clone_with_own_work(test_box: &TestBox, url: &str) -> (PathBuf, String) {
    let cache = test_box.path().join("cache");
    let to = cache.to_str().unwrap();
    test_box.git_ok(
        test_box.path(),
        &["clone", "-q", "--filter=blob:none", url, to],
    );
    for (key, value) in [
        ("maintenance.auto", "false"),
        ("gc.auto", "0"),
        ("fetch.unpackLimit", "1"),
    ] {
        test_box.git_ok(&cache, &["config", key, value]);
    }
    for n in 0..20 {
        std::fs::write(cache.join(format!("src/big/f{n}.rs")), noise(100 + n)).unwrap();
    }
    test_box.git_ok(&cache, &["commit", "-q", "-a", "-m", "local"]);
    test_box.git_ok(&cache, &["push", "-q", "origin", "HEAD:refs/heads/side"]);
    std::fs::write(cache.join("src/mine.rs"), "fn mine() {}\n").unwrap();
    test_box.git_ok(&cache, &["add", "src/mine.rs"]);
    test_box.git_ok(&cache, &["commit", "-q", "-m", "mine"]);
    let mine = test_box.git_ok(&cache, &["rev-parse", "HEAD"]);
    (cache, mine.trim().to_owned())
}

/// Waits until the store of `cache` holds no loose object and only small unmarked packs, which
/// the geometric repack alone never leaves.
fn wait_until_compacted(test_box: &TestBox, cache: &Path) {
    let git_dir = cache.join(".git");
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let own: u64 = packs(&git_dir)
            .iter()
            .filter(|pack| !pack.2)
            .map(|pack| pack.1)
            .sum();
        let loose = test_box.git_ok(cache, &["count-objects"]);
        if own > 0 && own < 100_000 && loose.starts_with("0 ") {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{:?}, {loose}, {:?}",
            packs(&git_dir),
            std::fs::read_to_string(git_dir.join("bay/repack.stamp"))
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn a_compacted_partial_clone_copies_nothing_twice_and_loses_nothing() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    // GIVEN a partial clone of a tree of big files, with work of its own
    let big: Vec<(String, String)> = (0..20)
        .map(|n| (format!("src/big/f{n}.rs"), noise(n)))
        .collect();
    let files: Vec<(&str, &str)> = big
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    test_box.seed_with_check(&repo, &files, &unchecked_files());
    let url = format!("file://{}", remote.display());
    let (cache, mine) = clone_with_own_work(&test_box, &url);
    let git_dir = cache.join(".git");

    // WHEN another clone adds a commit on that work, and this one fetches it
    let other = test_box.path().join("other");
    let to = other.to_str().unwrap();
    test_box.git_ok(test_box.path(), &["clone", "-q", "-b", "side", &url, to]);
    let fetch = |n: usize| {
        std::fs::write(other.join(format!("src/o{n}.rs")), format!("// {n}\n")).unwrap();
        test_box.git_ok(&other, &["add", "--all"]);
        test_box.git_ok(&other, &["commit", "-q", "-m", &format!("o{n}")]);
        test_box.git_ok(&other, &["push", "-q", "origin", "side"]);
        let before = bytes(&git_dir);
        let side = "side:refs/remotes/origin/side";
        test_box.git_ok(
            &cache,
            &["fetch", "-q", "--filter=blob:none", "origin", side],
        );
        bytes(&git_dir) - before
    };
    // THEN Git copies the big files (what this test is about: when it stops, G1304 can go)
    let copied = fetch(1);
    assert!(copied > 100_000, "{copied} bytes");

    // WHEN a runner's pass finds the store past its pack limit, and compacts it in the background
    let pass = test_box
        .bay(&cache)
        .env("BAY_TEST_PACK_LIMIT", "1")
        .args(["runner", "run", "--once"])
        .output()
        .unwrap();
    assert!(pass.status.success(), "{pass:?}");
    wait_until_compacted(&test_box, &cache);

    // THEN the next fetches bring only what is new
    for n in 2..5 {
        let grown = fetch(n);
        assert!(grown < 20_000, "fetch {n} brought {grown} bytes");
    }

    // AND more runs, whose unmarked pack holds no copy, keep it
    for _ in 0..2 {
        let output = test_box.bay(&git_dir).arg("tidy").output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    // AND the unpushed commit is there, unmarked, with its file; nothing is broken
    let text = test_box.git_ok(&cache, &["show", &format!("{mine}:src/mine.rs")]);
    assert!(text.contains("fn mine"), "{text}");
    let left = packs(&git_dir);
    assert!(left.iter().any(|pack| !pack.2), "{left:?}");
    test_box.git_ok(&cache, &["fsck", "--connectivity-only"]);
    test_box.git_ok(&cache, &["multi-pack-index", "verify"]);
}

/// About 12 KB of text that does not compress well, different for each `seed`.
fn noise(seed: usize) -> String {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed as u64 + 1);
    let mut text = String::from("// ");
    for _ in 0..750 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        write!(text, "{state:016x}").unwrap();
    }
    text.push('\n');
    text
}
