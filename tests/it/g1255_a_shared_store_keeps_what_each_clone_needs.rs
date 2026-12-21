//! G1255 (step 4 of the owner's ruling of 2026-12-21: "Each clone borrows from one store on the
//! machine ... a cleanup in the shared store must never delete objects that another clone still
//! needs"): `bay objects join` makes a clone borrow from the machine's object store and delete
//! its own copies; `bay objects prune` deletes there only what no clone reaches as `git gc` in
//! that clone counts it (rule D: refs, reflogs, the `HEAD` of each worktree, each index), and
//! nothing while a clone that borrows cannot be read; `bay objects leave` copies a clone's
//! objects back and ends its borrowing.
//!
//! Guards to mutate: in `src/objects.rs` `held`, return an empty set (the prune deletes the
//! reflog-only commit, the detached worktree's commit and the staged blob); in `prune_all`, go on
//! past an unreadable borrower (the second test's prune is not blocked); in `leave_in`, drop the
//! `-a` of the repack (the clone that left lacks its objects); in `row`, call every borrower
//! registered (the copied clone's doctor row is green).

// The cases run Git in a temporary home; a store's path is a Unix path here.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::Value;
use support::{TestBox, formats, result_json, row};

/// A clone at `<box>/<name>` in `object_format` with two commits on `main`.
fn clone_with_history(test_box: &TestBox, name: &str, object_format: &str) -> PathBuf {
    let dir = test_box.path().join(name);
    test_box.git_ok(
        test_box.path(),
        &[
            "init",
            "-q",
            "-b",
            "main",
            &format!("--object-format={object_format}"),
            dir.to_str().unwrap(),
        ],
    );
    commit(test_box, &dir, "a.txt", "a\n");
    commit(test_box, &dir, "b.txt", "b\n");
    dir
}

/// Writes `file` in `dir` and commits it; returns the commit.
fn commit(test_box: &TestBox, dir: &Path, file: &str, text: &str) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    test_box.git_ok(dir, &["add", file]);
    test_box.git_ok(
        dir,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@bay.invalid",
            "commit",
            "-q",
            "-m",
            file,
        ],
    );
    test_box.git_ok(dir, &["rev-parse", "HEAD"])
}

/// The machine's store for `object_format` in this box.
fn store(test_box: &TestBox, object_format: &str) -> PathBuf {
    test_box
        .home
        .join(format!(".local/share/bay/objects/{object_format}.git"))
}

/// `git count-objects -v` of `dir`: its own loose and packed object counts.
fn own_objects(test_box: &TestBox, dir: &Path) -> (u64, u64) {
    let out = test_box.git_ok(dir, &["count-objects", "-v"]);
    let field = |name: &str| -> u64 {
        out.lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or_else(|| panic!("no {name} in {out}"))
    };
    (field("count:"), field("in-pack:"))
}

fn has_object(test_box: &TestBox, dir: &Path, oid: &str) -> bool {
    test_box
        .git(dir)
        .args(["cat-file", "-e", oid])
        .status()
        .unwrap()
        .success()
}

/// Makes every file under `dir` a month old, as a store's objects are after a month.
fn age(dir: &Path) {
    let old = SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            age(&path);
        } else {
            std::fs::File::open(&path)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
    }
}

fn objects(test_box: &TestBox, dir: &Path, args: &[&str]) -> (i32, Value) {
    result_json(test_box.bay(dir).arg("objects").args(args))
}

/// GIVEN a clone with a commit only its reflog reaches, a commit on a detached worktree's `HEAD`
///   and a blob only its index names, and a second clone of it
/// WHEN both join the machine's store, the first deletes a branch, the store is a month old and
///   a prune runs
/// THEN each clone keeps no object of its own, the prune deletes the deleted branch's commit
///   from the store, and keeps every object either clone still reaches.
#[test]
fn a_prune_keeps_what_a_clones_reflog_worktree_and_index_reach() {
    let test_box = TestBox::new();
    let (object_format, _) = formats();
    let one = clone_with_history(&test_box, "one", &object_format);
    let reflog_only = commit(&test_box, &one, "c.txt", "c\n");
    test_box.git_ok(&one, &["reset", "-q", "--hard", "HEAD~1"]);
    let worktree = test_box.path().join("worktree");
    test_box.git_ok(
        &one,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            worktree.to_str().unwrap(),
        ],
    );
    let detached = commit(&test_box, &worktree, "d.txt", "d\n");
    std::fs::write(one.join("e.txt"), "only staged\n").unwrap();
    test_box.git_ok(&one, &["add", "e.txt"]);
    let staged = test_box.git_ok(&one, &["rev-parse", ":e.txt"]);
    let two = test_box.path().join("two");
    test_box.git_ok(
        test_box.path(),
        &["clone", "-q", one.to_str().unwrap(), two.to_str().unwrap()],
    );

    let (code, joined) = objects(&test_box, &one, &["join"]);
    assert_eq!(code, 0, "{joined}");
    assert_eq!(joined["detail"]["held"], 3, "{joined}");
    let (code, result) = objects(&test_box, &two, &["join"]);
    assert_eq!(code, 0, "{result}");
    for clone in [&one, &two] {
        assert_eq!(
            own_objects(&test_box, clone),
            (0, 0),
            "{} keeps objects of its own",
            clone.display()
        );
    }

    let tree = test_box.git_ok(&one, &["rev-parse", "HEAD^{tree}"]);
    let garbage = test_box.git_ok(
        &one,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@bay.invalid",
            "commit-tree",
            &tree,
            "-p",
            "HEAD",
            "-m",
            "garbage",
        ],
    );
    test_box.git_ok(&one, &["update-ref", "refs/heads/tmp", &garbage]);
    let (code, result) = objects(&test_box, &one, &["join"]);
    assert_eq!(code, 0, "{result}");
    test_box.git_ok(&one, &["update-ref", "-d", "refs/heads/tmp"]);
    let store = store(&test_box, &object_format);
    assert!(
        has_object(&test_box, &store, &garbage),
        "the store lacks {garbage}"
    );
    age(&store.join("objects"));

    let (code, pruned) = objects(&test_box, &one, &["prune"]);
    assert_eq!(code, 0, "{pruned}");
    assert!(
        !has_object(&test_box, &store, &garbage),
        "the prune kept {garbage}, which no clone reaches: {pruned}"
    );
    for oid in [&reflog_only, &detached, &staged] {
        assert!(has_object(&test_box, &one, oid), "one lost {oid}: {pruned}");
    }
    for clone in [&one, &two] {
        test_box.git_ok(clone, &["fsck", "--connectivity-only", "--no-progress"]);
    }
}

/// GIVEN a clone that borrows from the machine's store, then is deleted
/// WHEN a prune runs, then `bay objects leave <its path>`, then a prune again
/// THEN the first prune is blocked with BORROWER_UNREADABLE and names the clone; the leave takes
///   it off the store, and the second prune runs.
#[test]
fn a_clone_that_cannot_be_read_blocks_the_prune_until_it_leaves() {
    let test_box = TestBox::new();
    let (object_format, _) = formats();
    let one = clone_with_history(&test_box, "one", &object_format);
    let (code, result) = objects(&test_box, &one, &["join"]);
    assert_eq!(code, 0, "{result}");
    std::fs::remove_dir_all(&one).unwrap();

    let (code, blocked) = objects(&test_box, test_box.path(), &["prune"]);
    assert_eq!(code, 10, "{blocked}");
    assert_eq!(blocked["reason"], "BORROWER_UNREADABLE", "{blocked}");
    let named = blocked["detail"]["unreadable"][0]["path"].as_str().unwrap();
    assert!(named.ends_with("one/.git"), "{blocked}");

    let (code, left) = objects(
        &test_box,
        test_box.path(),
        &["leave", one.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{left}");
    assert_eq!(left["detail"]["gone"], true, "{left}");
    let (code, pruned) = objects(&test_box, test_box.path(), &["prune"]);
    assert_eq!(code, 0, "{pruned}");
}

/// GIVEN a clone that borrows from the machine's store
/// WHEN it leaves
/// THEN it has no alternates, every object it reaches is its own, and the store no longer names
///   it.
#[test]
fn a_clone_that_leaves_holds_its_own_objects_again() {
    let test_box = TestBox::new();
    let (object_format, _) = formats();
    let one = clone_with_history(&test_box, "one", &object_format);
    let (code, result) = objects(&test_box, &one, &["join"]);
    assert_eq!(code, 0, "{result}");
    assert!(one.join(".git/objects/info/alternates").is_file());

    let (code, left) = objects(&test_box, &one, &["leave"]);
    assert_eq!(code, 0, "{left}");
    assert!(!one.join(".git/objects/info/alternates").exists(), "{left}");
    test_box.git_ok(&one, &["fsck", "--connectivity-only", "--no-progress"]);
    let store = store(&test_box, &object_format);
    let named = test_box
        .git(&store)
        .args(["config", "--get-all", "bay.borrower"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&named.stdout).trim().is_empty(),
        "the store still names {}",
        String::from_utf8_lossy(&named.stdout)
    );
}

/// GIVEN a SHA-1 clone and a SHA-256 clone on one machine
/// WHEN both join
/// THEN each borrows from the store of its own object format.
#[test]
fn each_object_format_has_a_store_of_its_own() {
    let test_box = TestBox::new();
    for object_format in ["sha1", "sha256"] {
        let clone = clone_with_history(&test_box, object_format, object_format);
        let (code, joined) = objects(&test_box, &clone, &["join"]);
        assert_eq!(code, 0, "{joined}");
        let store = store(&test_box, object_format);
        assert_eq!(
            joined["detail"]["store"],
            store.to_str().unwrap(),
            "{joined}"
        );
        assert_eq!(
            test_box.git_ok(&store, &["rev-parse", "--show-object-format"]),
            object_format
        );
        assert_eq!(own_objects(&test_box, &clone), (0, 0));
    }
}

/// GIVEN a local `git clone` of a clone that borrows, which copies its alternates
/// WHEN `bay doctor` runs in the copy, then the copy joins and doctor runs again
/// THEN the first `objects` row is degraded and names `bay objects join`; the second is green.
#[test]
fn doctor_names_a_clone_that_borrows_unregistered() {
    let test_box = TestBox::new();
    let (object_format, _) = formats();
    let one = clone_with_history(&test_box, "one", &object_format);
    let (code, result) = objects(&test_box, &one, &["join"]);
    assert_eq!(code, 0, "{result}");
    let copy = test_box.path().join("copy");
    test_box.git_ok(
        test_box.path(),
        &["clone", "-q", one.to_str().unwrap(), copy.to_str().unwrap()],
    );
    assert!(copy.join(".git/objects/info/alternates").is_file());

    let (_, doctor) = result_json(test_box.bay(&copy).arg("doctor"));
    let objects_row = row(&doctor, "objects");
    assert_eq!(objects_row["state"], "degraded", "{doctor}");
    assert_eq!(objects_row["recovery"], "bay objects join", "{doctor}");

    let (code, result) = objects(&test_box, &copy, &["join"]);
    assert_eq!(code, 0, "{result}");
    let (_, doctor) = result_json(test_box.bay(&copy).arg("doctor"));
    assert_eq!(row(&doctor, "objects")["state"], "green", "{doctor}");
}
