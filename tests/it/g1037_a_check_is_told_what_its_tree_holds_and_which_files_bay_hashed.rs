//! G1037 (a measurement, 2026-12-03: a check whose tree is the whole repository spent 23-33 s
//! of each run hashing its files to prove them the candidate's, where bay made the tree in
//! 1-3 s). A check is told, in `candidate.listing`, the file that lists each entry its tree
//! holds with its blob and size, and the time of a file bay kept: such a file is read-only, and
//! bay hashed it to its blob before it kept it.
//!
//! Guards to mutate: `src/check.rs` `request`: drop `request["candidate"]["listing"]`;
//! `src/materialize.rs` `listed`: drop the `-l`.

// Each case runs a check adapter (a shell script), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

const FILES: &[(&str, &str)] = &[
    ("src/one.txt", "one\n"),
    ("src/deep/two.txt", "two\n"),
    ("docs/guide.md", "guide\n"),
    ("docs/faq.md", "faq\n"),
];

/// A trunk whose one check (its `[[check]]` table ends with `extra`) logs, on each run, the
/// blob, size and path of each file of its tree, the listing it was told, the count of its files
/// that are writable or newer than 2000-01-02, and the request, and passes.
fn trunk(test_box: &TestBox, extra: &str) -> (PathBuf, PathBuf) {
    let repo = test_box.repo_any("repo");
    let log = test_box.path().join("seen.log");
    let relay = test_box.relay(&format!("printf '%s\\n' \"$req\" >> '{}'", log.display()));
    let before = String::new()
        + "scratch=$(mktemp -d)\n"
        // The repository's object format, read from the length of the candidate's tree id.
        + "format=sha1; case \"$req\" in *'\"tree\":\"'????????????????????????????????????????????????????????????????'\"'*) format=sha256 ;; esac\n"
        + "git init -q --bare --object-format=\"$format\" \"$scratch/g\"\n"
        + "files=$(find . -type f | sort | while read -r f; do printf '%s:%s:%s,' \"$(GIT_DIR=\"$scratch/g\" git hash-object --no-filters \"$f\")\" \"$(wc -c < \"$f\" | tr -d ' ')\" \"${f#./}\"; done)\n"
        + "listing=$(printf '%s' \"$req\" | tr -d '\\n' | sed -n 's/.*\"listing\":{[^}]*\"path\":\"\\([^\"]*\\)\".*/\\1/p')\n"
        + "listed=''; if [ -n \"$listing\" ]; then listed=$(tr '\\000\\t' ',:' < \"$listing\"); fi\n"
        + "TZ=UTC0 touch -t 200001020000.00 \"$scratch/kept\"\n"
        + "odd=$(find . -type f \\( -newer \"$scratch/kept\" -o -perm -200 \\) | wc -l | tr -d ' ')\n"
        + "rm -rf \"$scratch\"\n"
        + "req=\"$files|$listed|$odd|$(printf '%s' \"$req\" | tr -d '\\n')\"\n"
        + &relay;
    let files: Vec<(String, String)> = check_files(&before, &passing_result(1), 1, 60)
        .into_iter()
        .map(|(path, text)| {
            if path == ".bay/policy.toml" {
                (path, format!("{text}{extra}"))
            } else {
                (path, text)
            }
        })
        .collect();
    test_box.seed_with_check(&repo, FILES, &files);
    (repo, log)
}

/// What the check's one run saw: its files and the listing, each as `(blob, size, path)`, the
/// count of its files that are writable or newer than a kept file, and the request.
struct Seen {
    files: BTreeSet<(String, String, String)>,
    listed: BTreeSet<(String, String, String)>,
    odd: String,
    request: Value,
}

fn run(log: &Path) -> Seen {
    let text = std::fs::read_to_string(log).unwrap();
    let line = text.lines().next().expect("the check never ran");
    let mut parts = line.splitn(4, '|');
    let (files, listed, odd, request) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let files = files
        .split(',')
        .filter(|file| !file.is_empty())
        .map(|file| {
            let mut words = file.splitn(3, ':');
            let (blob, size, path) = (words.next(), words.next(), words.next());
            (
                blob.unwrap().to_owned(),
                size.unwrap().to_owned(),
                path.unwrap().to_owned(),
            )
        })
        .collect();
    let listed = listed
        .split(',')
        .filter(|record| !record.is_empty())
        .map(|record| {
            let (head, path) = record.split_once(':').unwrap();
            let words: Vec<&str> = head.split_whitespace().collect();
            (words[2].to_owned(), words[3].to_owned(), path.to_owned())
        })
        .collect();
    Seen {
        files,
        listed,
        odd: odd.to_owned(),
        request: serde_json::from_str(request).unwrap(),
    }
}

fn land(test_box: &TestBox, repo: &Path, intent: &str) {
    let started = test_box.bay_ok(repo, &["start", intent, "--paths", "src/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/one.txt"), "one, changed\n").unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    assert_eq!(landed["decision"], "merged", "{landed}");
}

/// Every file of the tree is listed with its own blob and size, the listing names no other, and
/// each file is one bay kept: read-only, at the time the request names.
fn assert_listed_and_kept(seen: &Seen) {
    let request = &seen.request;
    assert_eq!(
        request["candidate"]["listing"]["kept_mtime_s"], 946_771_200,
        "{request}"
    );
    assert!(!seen.files.is_empty(), "{request}");
    assert_eq!(seen.listed, seen.files, "{request}");
    assert_eq!(
        seen.odd, "0",
        "every file is read-only and at the kept time"
    );
}

#[test]
fn a_check_on_part_of_the_tree_is_told_the_listing_of_that_part() {
    let test_box = TestBox::new();
    let (repo, log) = trunk(&test_box, "paths = [\"src/\", \"docs/guide.md\"]\n");
    land(&test_box, &repo, "LIST-1");
    let seen = run(&log);
    assert_listed_and_kept(&seen);
    let paths: BTreeSet<&str> = seen
        .listed
        .iter()
        .map(|(_, _, path)| path.as_str())
        .collect();
    assert_eq!(
        paths,
        BTreeSet::from(["src/one.txt", "src/deep/two.txt", "docs/guide.md"])
    );
}

#[test]
fn a_check_on_the_whole_tree_is_told_the_whole_listing() {
    let test_box = TestBox::new();
    let (repo, log) = trunk(&test_box, "");
    land(&test_box, &repo, "LIST-2");
    let seen = run(&log);
    assert_listed_and_kept(&seen);
    assert!(
        seen.listed.iter().any(|(_, _, path)| path == "docs/faq.md"),
        "{}",
        seen.request
    );
}
