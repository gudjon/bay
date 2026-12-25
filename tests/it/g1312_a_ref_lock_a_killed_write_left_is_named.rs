//! G1312 (seen 2026-12-25: a ref write killed as it wrote left `tables.list.lock` in an origin;
//! for ten minutes no ref was written, each `bay start` said that the claim kept moving, and the
//! serve said "cannot lock references" with no file). bay unlinks no lock (G128), so it names one
//! that stays: `bay doctor` in the store, the origin's serve, and `bay start` says that the
//! remote's refs were locked.
//!
//! Mutations that fail it: make `origin::left_ref_locks` find none, or skip its age (a write that
//! runs now is named); drop `with_left_locks` in `origin::run_serve`; never set `locked` in
//! `start::create`.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::support::{TestBox, check_files, formats, passing_result, result_json};

/// The lock a write of `refs/heads/main` in the bare repository `bare` takes.
fn lock_of_main(test_box: &TestBox, bare: &Path) -> PathBuf {
    if test_box.git_bare(bare, &["rev-parse", "--show-ref-format"]) == "reftable" {
        bare.join("reftable/tables.list.lock")
    } else {
        bare.join("refs/heads/main.lock")
    }
}

/// Leaves `lock` as a write killed `age_s` seconds ago would.
fn leave(lock: &Path, age_s: u64) {
    let file = std::fs::File::create(lock).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(age_s))
        .unwrap();
}

#[test]
fn doctor_names_a_ref_lock_that_stays_and_not_one_a_write_holds_now() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let remote = test_box.path().join("repo-remote.git");
    let lock = lock_of_main(&test_box, &remote);

    // GIVEN a lock a write holds now THEN doctor names no lock
    leave(&lock, 0);
    let (_, doctor) = result_json(test_box.bay(&remote).arg("doctor"));
    assert!(!doctor.to_string().contains("a ref lock left"), "{doctor}");

    // GIVEN one ten minutes old THEN it names the file and how to recover, and leaves it
    leave(&lock, 600);
    let (_, doctor) = result_json(test_box.bay(&remote).arg("doctor"));
    let row = doctor["detail"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "store-stuck")
        .unwrap_or_else(|| panic!("no store-stuck row: {doctor}"));
    assert_eq!(row["state"], "degraded", "{row}");
    let name = lock.file_name().unwrap().to_str().unwrap();
    assert!(row["findings"].to_string().contains(name), "{row}");
    assert!(row["recovery"].as_str().unwrap().contains(name), "{row}");
    assert!(lock.exists());
}

#[test]
fn an_origins_serve_names_the_lock_that_stops_it() {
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
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &hosted);
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let lock = lock_of_main(&test_box, &origin);
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    leave(&lock, 600);

    // WHEN a pass takes the hosted main into the origin
    let serve = ["host", "serve", origin.to_str().unwrap(), "--once"];
    let (code, said) = result_json(test_box.bay(test_box.path()).args(serve));

    // THEN it fails and names the lock, which stays
    assert_ne!(code, 0, "{said}");
    let text = said.to_string();
    assert!(
        text.contains("a ref write that was killed left it"),
        "{said}"
    );
    assert!(
        text.contains(lock.file_name().unwrap().to_str().unwrap()),
        "{said}"
    );
    assert!(lock.exists());
}

/// Reftable only: there one lock covers every ref. In the files format each ref has a lock of its
/// own, and a claim's name is not known before the start writes it.
#[test]
fn a_start_whose_remote_takes_no_ref_write_says_its_refs_are_locked() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let remote = test_box.path().join("repo-remote.git");
    if test_box.git_bare(&remote, &["rev-parse", "--show-ref-format"]) != "reftable" {
        return;
    }
    let lock = remote.join("reftable/tables.list.lock");
    leave(&lock, 600);

    let (code, said) = result_json(test_box.bay(&repo).args(["start", "locked-out"]));

    assert_ne!(code, 0, "{said}");
    let text = said.to_string();
    assert!(text.contains("found the remote's refs locked"), "{said}");
    assert!(!text.contains("kept moving"), "{said}");
    assert!(lock.exists());
}
