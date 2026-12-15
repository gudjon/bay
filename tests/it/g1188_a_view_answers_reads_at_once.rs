//! G1188 (S7): a view answers requests at once. Threads serve the view, each request the store
//! answers holds a `git cat-file` no other request holds, and a directory or a file that several
//! requests need at once is read from the store once. The read set counts the most requests the
//! store answered at once (`at_once`). In a test build each answer of the store first waits
//! `BAY_TEST_VIEW_READ_MS` milliseconds, so the reads are in the store together.
//!
//! Guards to mutate: in `src/check/virtual_tree.rs`, make `servers` answer 1 (one thread
//! answers eight reads one at a time); in `Pool::take`, open no store past the first (each
//! request waits for the one store); in `Server::load`, read the tree at each request that finds
//! the directory unread (the store reads the root's tree more than once).

// FUSE in a user namespace is Linux's.
#![cfg(target_os = "linux")]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::time::Duration;

use serde_json::Value;
use support::TestBox;

/// The files of the trunk, each read by a command of its own.
const FILES: u64 = 8;

/// Whether this machine mounts FUSE in a new user namespace: `/dev/fuse` and `unshare -Urm`.
fn mounts() -> bool {
    Path::new("/dev/fuse").exists()
        && StdCommand::new("unshare")
            .args(["-Urm", "true"])
            .status()
            .is_ok_and(|status| status.success())
}

/// A trunk of [`FILES`] files at its root: its store and its commit.
fn trunk(test_box: &TestBox) -> (PathBuf, String) {
    let repo = test_box.repo_any("work");
    let files: Vec<(String, String)> = (1..=FILES)
        .map(|n| (format!("f{n}.txt"), format!("file {n}\n")))
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let commit = test_box.seed_trunk(&repo, &files);
    (repo, commit)
}

/// The read set of `script` run in a view of `commit` named `name`, each answer of the store
/// held 200 ms; `{m}` in the script is the view.
fn read_set(test_box: &TestBox, (repo, commit): (&Path, &str), name: &str, script: &str) -> Value {
    let view = test_box.path().join(name);
    std::fs::create_dir_all(&view).unwrap();
    let set = test_box.path().join(format!("{name}.json"));
    let script = script.replace("{m}", &view.display().to_string());
    let out = test_box
        .bay(repo)
        .env("BAY_TEST_VIEW_READ_MS", "200")
        .args(["virtual-tree", commit])
        .arg(&view)
        .arg("--read-set")
        .arg(&set)
        .args(["--", "sh", "-c", &script])
        .timeout(Duration::from_secs(120))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    let record: Value = serde_json::from_str(&std::fs::read_to_string(&set).unwrap()).unwrap();
    assert!(record["fault"].is_null(), "{record}");
    record
}

fn count(record: &Value, key: &str) -> u64 {
    record[key]
        .as_u64()
        .unwrap_or_else(|| panic!("{key} is a count: {record}"))
}

/// The files of the trunk by name, in order.
fn names() -> Value {
    (1..=FILES).map(|n| format!("f{n}.txt")).collect()
}

/// `step` for each file, `{f}` in it the file's path, joined by `then`.
fn each_file(step: &str, then: &str) -> String {
    (1..=FILES)
        .map(|n| step.replace("{f}", &format!("{{m}}/f{n}.txt")))
        .collect::<Vec<_>>()
        .join(then)
}

#[test]
fn reads_at_once_are_answered_at_once_and_each_object_is_read_once() {
    if !mounts() {
        eprintln!("skipped: no /dev/fuse, or no user namespace");
        return;
    }
    // GIVEN a trunk of eight files
    let test_box = TestBox::new();
    let (repo, commit) = trunk(&test_box);
    // WHEN a command reads the eight files at once
    let script = format!("{}; wait", each_file("cat {f} >/dev/null &", " "));
    let record = read_set(&test_box, (&repo, &commit), "at-once", &script);
    // THEN the store answered more than one request at once
    assert!(count(&record, "at_once") >= 2, "{record}");
    // AND read the root's tree and each file once
    assert_eq!(count(&record, "fetched"), 1 + FILES, "{record}");
    // AND the read set names each file read
    assert_eq!(record["read"], names(), "{record}");
}

#[test]
fn reads_one_after_another_are_answered_one_at_a_time() {
    if !mounts() {
        eprintln!("skipped: no /dev/fuse, or no user namespace");
        return;
    }
    // GIVEN a trunk of eight files
    let test_box = TestBox::new();
    let (repo, commit) = trunk(&test_box);
    // WHEN a command reads the eight files one after another
    let script = each_file("cat {f} >/dev/null", "; ");
    let record = read_set(&test_box, (&repo, &commit), "in-turn", &script);
    // THEN the store answered one request at a time: the count is of requests at once, not of
    // requests
    assert_eq!(count(&record, "at_once"), 1, "{record}");
    assert_eq!(count(&record, "fetched"), 1 + FILES, "{record}");
    assert_eq!(record["read"], names(), "{record}");
}
