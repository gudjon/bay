//! G1021. An origin serves a blob-less store the delta base it asks for by its id.
//!
//! A runner's store is a blob-less clone, and a fetch that brings blobs may fetch the delta bases
//! its pack names, by their ids (G432). Through an origin the store reads over SSH, and an SSH
//! server that does not pass `GIT_PROTOCOL` speaks protocol v0, which refuses a request for an
//! object no ref names. Measured 2026-12-03 on a fleet runner: 717 reads of 55 changes failed in
//! 24 hours with "Server does not allow request for unadvertised object", and the runner read a
//! failed change again on each pass. A full-clone runner on the same machine failed none.
//!
//! Now an origin serves any object it holds by its id (`uploadpack.allowAnySHA1InWant`), as
//! protocol v2 does: `bay host` sets it, and `bay host serve` sets it on an origin made before.
//!
//! The guards to mutate, in `src/origin.rs`: drop the `ANY_WANT` row from `configure`, and the
//! first test fails; drop the `serve_any_object` call from `run_serve`, and the second fails.

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{fleet, serve_once};
use crate::support;

use support::{TestBox, formats};

const ANY_WANT: &str = "uploadpack.allowAnySHA1InWant";

/// An origin `bay host` made, never served: its path.
fn made_origin(test_box: &TestBox) -> PathBuf {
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
    origin
}

/// The origin's value of [`ANY_WANT`], empty when it has none.
fn any_want(test_box: &TestBox, origin: &Path) -> String {
    let out = test_box
        .git(test_box.path())
        .arg(format!("--git-dir={}", origin.display()))
        .args(["config", "--get", ANY_WANT])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Gives `origin` one ref, a commit of the empty tree on `refs/heads/main`. A fetch over
/// protocol v0 from a remote that names no ref ends before it sends a want ("no matching remote
/// head"), and a fleet origin always names main.
fn name_one_ref(test_box: &TestBox, origin: &Path) {
    let tree = test_box.git_bare(origin, &["hash-object", "-t", "tree", "-w", "/dev/null"]);
    let commit = test_box.git_bare(
        origin,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit-tree",
            tree.trim(),
            "-m",
            "seed",
        ],
    );
    test_box.git_bare(origin, &["update-ref", "refs/heads/main", commit.trim()]);
}

/// A blob the origin holds and no ref names: its id.
fn unnamed_blob(test_box: &TestBox, origin: &Path) -> String {
    let file = test_box.path().join("base.txt");
    std::fs::write(&file, "a delta base no ref names\n").unwrap();
    test_box
        .git_bare(origin, &["hash-object", "-w", file.to_str().unwrap()])
        .trim()
        .to_owned()
}

/// Whether a new store named `name` reads `oid` from `origin` by its id over protocol v0, as
/// a store reads over SSH, and what Git said.
fn read_by_id_v0(test_box: &TestBox, origin: &Path, oid: &str, name: &str) -> (bool, String) {
    let store = test_box.bare_any(name);
    let out = test_box
        .git(&store)
        .args([
            "-c",
            "protocol.version=0",
            "fetch",
            "-q",
            "--no-tags",
            "--no-write-fetch-head",
            origin.to_str().unwrap(),
            oid,
        ])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.success(), said)
}

#[test]
fn an_origin_serves_an_object_no_ref_names_by_its_id() {
    let test_box = TestBox::new();
    let origin = made_origin(&test_box);
    assert_eq!(any_want(&test_box, &origin), "true");
    name_one_ref(&test_box, &origin);
    let oid = unnamed_blob(&test_box, &origin);
    let (read, said) = read_by_id_v0(&test_box, &origin, &oid, "store-new.git");
    assert!(read, "{said}");
}

#[test]
fn a_serve_sets_it_on_an_origin_made_before() {
    let test_box = TestBox::new();
    let (_, origin, _) = fleet(&test_box);
    test_box.git_bare(&origin, &["config", "--unset", ANY_WANT]);
    let oid = unnamed_blob(&test_box, &origin);
    let (read, said) = read_by_id_v0(&test_box, &origin, &oid, "store-before.git");
    assert!(
        !read,
        "an origin made before G1021 refuses the read: {said}"
    );
    assert!(said.contains("unadvertised object"), "{said}");
    serve_once(&test_box, &origin);
    assert_eq!(any_want(&test_box, &origin), "true");
    let (read, said) = read_by_id_v0(&test_box, &origin, &oid, "store-after.git");
    assert!(read, "{said}");
}
