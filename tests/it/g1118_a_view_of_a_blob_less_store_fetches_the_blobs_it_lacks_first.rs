//! G1118 (a fleet finding, 2026-12-10: one run in 69 of a check a box runs on a view was an
//! `infra_failure`: `object … is missing from the store`). A runner's store is a
//! blob-less partial clone. A made tree fetches the blobs it lacks first (G170), but the view
//! reads the store with lazy fetching off (G1053), and the other runner's merge had written the
//! blob that this runner's fetch of the trunk left out. bay now fetches the blobs a view's
//! candidate lacks, in one batched fetch, before the check runs on the view, and the runner's log
//! says how many.
//!
//! Guard to mutate: in `src/check.rs` `prepare`, give a check on a view `Ok(())` in place of
//! `prefetch_tree` (its view lacks the blobs, and the run is an `infra_failure` naming one).

// FUSE in a user namespace, and `bwrap`, are Linux's.
#![cfg(target_os = "linux")]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;

use support::{TestBox, check_files, passing_result};

/// The files of trunk under `lib/`, which the change's view does not declare.
const FILES: usize = 20;

/// Whether this machine serves a view to a sandboxed check: `/dev/fuse`, `unshare -Urm` and
/// `bwrap` as the check sandbox.
fn views() -> bool {
    Path::new("/dev/fuse").exists()
        && StdCommand::new("unshare")
            .args(["-Urm", "true"])
            .status()
            .is_ok_and(|status| status.success())
        && support::sandbox() == Some("bwrap")
}

/// Check-script shell that fails unless its request names its tree a view (4) and it reads
/// every file of `lib/` and `src/a.rs` (5).
const READS_ALL: &str = r#"case "$req" in *'"view":true'*) ;; *) exit 4 ;; esac
cat lib/*.txt src/a.rs > /dev/null || exit 5
"#;

/// The blobs of trunk's `lib/` the clone at `cache` does not hold.
fn lib_absent(test_box: &TestBox, cache: &Path) -> usize {
    (0..FILES)
        .filter(|at| {
            !test_box
                .git(cache)
                .env("GIT_NO_LAZY_FETCH", "1")
                .args(["cat-file", "-e", &format!("origin/main:lib/m{at:02}.txt")])
                .status()
                .unwrap()
                .success()
        })
        .count()
}

#[test]
fn a_check_on_a_view_of_a_blob_less_store_fetches_the_blobs_it_lacks_and_passes() {
    if !views() {
        eprintln!("skipped: no /dev/fuse, no user namespace or no bwrap");
        return;
    }
    // GIVEN a blob-less clone that lacks the blobs of trunk's `lib/`, on a box that runs the
    // check `tests` on a view
    let test_box = TestBox::new();
    let seed = test_box.repo_any("seed");
    let remote = test_box.path().join("seed-remote.git");
    test_box.git_bare(&remote, &["config", "uploadpack.allowFilter", "true"]);
    let files: Vec<(String, String)> = (0..FILES)
        .map(|at| (format!("lib/m{at:02}.txt"), format!("module {at}\n")))
        .chain([("src/a.rs".to_owned(), "fn a() {}\n".to_owned())])
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    test_box.seed_with_check(
        &seed,
        &files,
        &check_files(READS_ALL, &passing_result(1), 1, 120),
    );
    test_box.git_ok(
        test_box.path(),
        &["config", "--global", "bay.viewRun", "tests"],
    );
    let cache = test_box.path().join("cache");
    test_box.git_ok(
        test_box.path(),
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            "--no-checkout",
            &format!("file://{}", remote.display()),
            cache.to_str().unwrap(),
        ],
    );
    let started = test_box.bay_ok(&cache, &["start", "CARD-1", "--paths", "src/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/new.rs"), "fn new() {}\n").unwrap();
    assert_eq!(lib_absent(&test_box, &cache), FILES, "the clone holds lib/");
    // WHEN the change is merged
    let out = test_box
        .bay(&view)
        .args(["--json", "merge", "--wait"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let result = String::from_utf8_lossy(&out.stdout);
    // THEN the check passed on its view, which named no fault, and the change merged
    assert_eq!(out.status.code(), Some(0), "{result}\n{stderr}");
    let ran = stderr
        .lines()
        .find(|line| line.contains("bay: check tests on ") && line.contains(" ran on a view: "))
        .unwrap_or_else(|| panic!("no ran-on-a-view line: {stderr}"));
    assert!(!ran.contains("; fault "), "{ran}");
    // AND the runner's log says it fetched the blobs the view lacked first
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("bay: check tests on ")
                && line.contains(" blobs its view lacked")),
        "no fetched line: {stderr}"
    );
    // AND the clone now holds them
    assert_eq!(lib_absent(&test_box, &cache), 0, "{stderr}");
}
