//! G1149 (a gate run, 2026-12-12: a test's `git pull --ff-only` in a clone said no ref was
//! fetched, as a fetch by a detached bay process in that clone rewrote `FETCH_HEAD` between the
//! pull's fetch and its merge). `FETCH_HEAD` is the person's: bay never reads it, so no fetch bay
//! runs writes it, and a person's fetch, pull or merge reads what their own fetch left there.
//!
//! Guard to mutate: in `src/git.rs`, `as_formatted` without `--no-write-fetch-head` (a bay fetch
//! rewrites the file and says nothing of it).

// The case logs git calls with a shell wrapper on PATH, so it runs on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::Path;

use support::{TestBox, unchecked_files};

/// The arguments of each `git fetch` the wrapper logged, past `-C <dir>` and `-c <key=value>`.
fn fetches(log: &Path) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.split('\x1e')
        .filter(|call| !call.is_empty())
        .map(|call| {
            call.strip_suffix('\x1f')
                .unwrap_or(call)
                .split('\x1f')
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|args| {
            let mut words = args.iter().map(String::as_str);
            while let Some(word) = words.next() {
                match word {
                    "-C" | "-c" => {
                        words.next();
                    }
                    _ if word.starts_with('-') => {}
                    _ => return word == "fetch",
                }
            }
            false
        })
        .collect()
}

#[test]
fn a_bay_fetch_leaves_the_fetch_head_a_persons_fetch_wrote() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    // A live change: `bay status` fetches its chain.
    test_box.start_and_edit(&repo);
    test_box.git_ok(&repo, &["fetch", "-q", "origin"]);
    let fetch_head = repo.join(test_box.git_ok(&repo, &["rev-parse", "--git-path", "FETCH_HEAD"]));
    let persons = std::fs::read(&fetch_head).expect("the person's fetch wrote FETCH_HEAD");
    let log = test_box.path().join("git-calls.log");
    test_box.log_git_calls(&log);

    test_box.bay_ok(&repo, &["status"]);
    support::sweeps_ended(&repo);

    let fetched = fetches(&log);
    assert!(!fetched.is_empty(), "bay status ran no fetch");
    for args in &fetched {
        assert!(
            args.iter().any(|word| word == "--no-write-fetch-head"),
            "a bay fetch may write FETCH_HEAD: {args:?}"
        );
    }
    assert_eq!(
        std::fs::read(&fetch_head).unwrap(),
        persons,
        "a bay fetch rewrote the person's FETCH_HEAD"
    );
}
