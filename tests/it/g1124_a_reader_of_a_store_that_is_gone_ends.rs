//! G1124 (a gate measurement, 2026-12-11: two test binaries held 58 `git cat-file --batch`
//! children, most of them readers of stores whose temporary folders were gone). A process ends
//! its open reader of a store it no longer finds when it opens a reader of another store, not
//! when it exits.
//!
//! Guard to mutate, in `src/git.rs` `read_open`: drop the `retain` of the stores that exist,
//! and the reader of the removed store lives on.

// The readers are found in /proc.
#![cfg(target_os = "linux")]

use std::path::Path;

use crate::support::{TestBox, unchecked_files};

/// The pids of this process's `git cat-file` children whose command line names a path under
/// one of `dirs`.
fn readers_of(dirs: &[&Path]) -> Vec<u32> {
    let me = std::process::id();
    let dirs: Vec<String> = dirs.iter().map(|dir| dir.display().to_string()).collect();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let pid: u32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let parent: u32 = stat
                .rsplit_once(')')?
                .1
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()?;
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let words: Vec<String> = line
                .split(|&byte| byte == 0)
                .map(|word| String::from_utf8_lossy(word).into_owned())
                .collect();
            let names = words.iter().any(|word| {
                let word = word.trim_start_matches("--git-dir=");
                dirs.iter().any(|dir| word.starts_with(dir.as_str()))
            });
            (parent == me && names && words.iter().any(|word| word == "cat-file")).then_some(pid)
        })
        .collect()
}

/// Reads the tip commit of `repo` in this process, so it opens the store's reader.
fn read_tip(repo: &Path) {
    let git = bay::git::Git::new(repo);
    let tip = git.run(&["rev-parse", "HEAD"]).unwrap();
    git.run(&["cat-file", "commit", tip.trim()]).unwrap();
}

#[test]
fn a_reader_of_a_store_that_is_gone_ends() {
    // GIVEN this process read a commit of a store, so it holds the store's open reader
    let test_box = TestBox::new();
    let gone = test_box.repo_any("gone");
    test_box.seed_with_check(&gone, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let gone_real = std::fs::canonicalize(&gone).unwrap();
    read_tip(&gone);
    assert_ne!(
        readers_of(&[&gone, &gone_real]),
        Vec::<u32>::new(),
        "a read of a commit opens the store's reader"
    );

    // WHEN the store is removed and the process reads another store
    std::fs::remove_dir_all(&gone).unwrap();
    let other = test_box.repo_any("other");
    test_box.seed_with_check(&other, &[("src/b.rs", "fn b() {}\n")], &unchecked_files());
    read_tip(&other);

    // THEN the removed store's reader has ended, and the other store has its own
    assert_eq!(readers_of(&[&gone, &gone_real]), Vec::<u32>::new());
    let other_real = std::fs::canonicalize(&other).unwrap();
    assert_ne!(
        readers_of(&[&other, &other_real]),
        Vec::<u32>::new(),
        "the other store has its own reader"
    );
}
