//! G1313 (seen 2026-12-25: Git's maintenance expired every reflog of an origin inside one push, 186 s
//! for 4,200 refs; the push ran out of its 180 s, was killed in mid-write and left the ref lock,
//! and the origin took no ref write for ten minutes). A serve turns that task off for pushes and
//! expires the reflogs itself, a part at a time.
//!
//! Mutations that fail it: drop `reflog::off_pushes` or `reflog::pass` from
//! `origin::run_serve`.

#![cfg(unix)]

use crate::support::{TestBox, formats};

const AUTO: &str = "maintenance.reflog-expire.auto";

#[test]
fn a_serve_drops_old_entries_and_a_push_never_does() {
    // GIVEN an origin with one ref written long ago and one written now
    let test_box = TestBox::new();
    let hosted = test_box.bare_any("hosted.git");
    let origin = test_box.path().join("origin.git");
    let (object_format, _) = formats();
    test_box.bay_ok(
        test_box.path(),
        &[
            "host",
            origin.to_str().unwrap(),
            "--object-format",
            &object_format,
            "--upstream",
            hosted.to_str().unwrap(),
        ],
    );
    let tree = test_box.git_bare(&origin, &["hash-object", "-t", "tree", "-w", "/dev/null"]);
    let commit = test_box.git_bare(&origin, &["commit-tree", "-m", "kept", &tree]);
    let git_dir = format!("--git-dir={}", origin.display());
    let old = test_box
        .git(test_box.path())
        .env("GIT_COMMITTER_DATE", "2001-02-03T04:05:06Z")
        .args([&git_dir, "update-ref", "refs/kept/old", &commit])
        .status()
        .unwrap();
    assert!(old.success());
    test_box.git_bare(&origin, &["update-ref", "refs/kept/new", &commit]);
    let entries = |name: &str| {
        test_box
            .git_bare(&origin, &["reflog", "show", name])
            .lines()
            .count()
    };
    assert_eq!((entries("refs/kept/old"), entries("refs/kept/new")), (1, 1));

    // WHEN a serve makes a pass
    test_box.bay_ok(
        test_box.path(),
        &["host", "serve", origin.to_str().unwrap(), "--once"],
    );

    // THEN the old entry is gone and the new one stays, and Git's maintenance after a push
    // expires none
    assert_eq!((entries("refs/kept/old"), entries("refs/kept/new")), (0, 1));
    assert_eq!(test_box.git_bare(&origin, &["config", "--get", AUTO]), "0");

    // AND a value a person set stays
    test_box.git_bare(&origin, &["config", AUTO, "7"]);
    test_box.bay_ok(
        test_box.path(),
        &["host", "serve", origin.to_str().unwrap(), "--once"],
    );
    assert_eq!(test_box.git_bare(&origin, &["config", "--get", AUTO]), "7");
}
