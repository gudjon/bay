//! G1170 (S7): what the kernel keeps, it asks the view no more. A name the commit lacks is
//! answered as an entry with no node, which the kernel keeps as it keeps a found one; a directory
//! is opened, and a file closed, with no request; and a file's bytes are read from the store at
//! its first read, not at each opening. The read set counts the requests the kernel sent the view
//! (`asked`) and the objects read from the store (`fetched`).
//!
//! Guards to mutate: in `src/check/virtual_tree.rs` `Server::lookup`, answer a name the commit
//! lacks `ENOENT` (each lookup of it asks again); in `Server::answer`, answer `OPENDIR` when the
//! kernel offers to open directories itself (each listing asks two requests more); answer `FLUSH`
//! (each closing asks once more); in `Server::open`, read the bytes at the opening (each opening
//! fetches the file again).

// FUSE in a user namespace is Linux's.
#![cfg(target_os = "linux")]

use crate::support;

use std::path::Path;
use std::process::Command as StdCommand;
use std::time::Duration;

use serde_json::Value;
use support::TestBox;

/// Whether this machine mounts FUSE in a new user namespace: `/dev/fuse` and `unshare -Urm`.
fn mounts() -> bool {
    Path::new("/dev/fuse").exists()
        && StdCommand::new("unshare")
            .args(["-Urm", "true"])
            .status()
            .is_ok_and(|status| status.success())
}

/// A trunk of a file and a directory with a file in it: its store and its commit.
fn trunk(test_box: &TestBox) -> (std::path::PathBuf, String) {
    let repo = test_box.repo_any("work");
    let commit = test_box.seed_trunk(&repo, &[("a.txt", "alpha\n"), ("dir/b.txt", "beta\n")]);
    (repo, commit)
}

/// The read set of `step` run `times` times in one command, in a view of `commit` named
/// `name`; `{m}` in the step is the view.
fn read_set(test_box: &TestBox, (repo, commit): (&Path, &str), step: &str, times: u32) -> Value {
    let name = format!("view-{times}");
    let view = test_box.path().join(&name);
    std::fs::create_dir_all(&view).unwrap();
    let set = test_box.path().join(format!("{name}.json"));
    let step = step.replace("{m}", &view.display().to_string());
    let script = format!("i=0; while [ $i -lt {times} ]; do {step}; i=$((i + 1)); done");
    let out = test_box
        .bay(repo)
        .args(["virtual-tree", commit])
        .arg(&view)
        .arg("--read-set")
        .arg(&set)
        .args(["--", "sh", "-c", &script])
        .timeout(Duration::from_secs(60))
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

#[test]
fn a_name_asked_for_again_and_a_directory_listed_again_ask_the_view_nothing_more() {
    if !mounts() {
        eprintln!("skipped: no /dev/fuse, or no user namespace");
        return;
    }
    // GIVEN a trunk with a directory
    let test_box = TestBox::new();
    let (repo, commit) = trunk(&test_box);
    // WHEN a command asks for a name the commit lacks and lists the directory, once and ten times
    let step = "test -e {m}/missing.txt; ls {m}/dir >/dev/null";
    let once = read_set(&test_box, (&repo, &commit), step, 1);
    let ten = read_set(&test_box, (&repo, &commit), step, 10);
    // THEN ten times asks the view no more than once: the kernel kept the absence and the listing
    let (asked_once, asked_ten) = (count(&once, "asked"), count(&ten, "asked"));
    assert!(asked_once > 0, "{once}");
    assert!(
        asked_ten <= asked_once + 2,
        "once {asked_once} requests, ten times {asked_ten}"
    );
    // AND the read set still names the absence and the listing
    assert_eq!(ten["absent"], serde_json::json!(["missing.txt"]));
    assert_eq!(ten["listed"], serde_json::json!(["dir"]));
}

#[test]
fn a_file_opened_again_is_read_from_the_store_once() {
    if !mounts() {
        eprintln!("skipped: no /dev/fuse, or no user namespace");
        return;
    }
    // GIVEN a trunk with a file
    let test_box = TestBox::new();
    let (repo, commit) = trunk(&test_box);
    // WHEN a command reads the file once, and ten times
    let step = "cat {m}/a.txt >/dev/null";
    let once = read_set(&test_box, (&repo, &commit), step, 1);
    let ten = read_set(&test_box, (&repo, &commit), step, 10);
    // THEN each read two objects from the store: the root's tree and the file
    assert_eq!(count(&once, "fetched"), 2, "{once}");
    assert_eq!(count(&ten, "fetched"), 2, "{ten}");
    // AND the read set names the file read
    assert_eq!(ten["read"], serde_json::json!(["a.txt"]));
    // AND each opening after the first asks two requests, OPEN and RELEASE: the kernel closes the
    // file without a FLUSH
    let (asked_once, asked_ten) = (count(&once, "asked"), count(&ten, "asked"));
    assert!(
        asked_ten <= asked_once + 2 * 9 + 2,
        "once {asked_once} requests, ten times {asked_ten}"
    );
}
