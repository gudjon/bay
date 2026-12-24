//! G1303 (a measurement, 2026-12-24): a runner's blob-less store grew from 5 to 14 GB. Git's
//! hourly incremental repack (`git maintenance start`) wrote its packs again without their
//! `.promisor` mark, and each later fetch then copied every object it linked to into a new pack.
//!
//! `bay runner install` turns that one task off (g686), and doctor's `store` row names it in a
//! partial clone where it still runs, with the command that turns it off. A large pack that lost
//! its mark keeps the copies coming, so doctor names each one with the command that marks it.
//!
//! Guards to mutate: in `src/doctor.rs`, have `unmarking` return `None` (the first case fails),
//! or read no `maintenance.incremental-repack.enabled` (the second case fails); in `src/packs.rs` `unmarked`,
//! keep each mark that exists (the packs case fails).

#![cfg(unix)]

use crate::support;

use support::{TestBox, check_files, passing_result, result_json, row};

const NOTE: &str = "git config maintenance.incremental-repack.enabled false";
const UNMARKED: &str = "lack their promisor mark";

fn notes(test_box: &TestBox, dir: &std::path::Path) -> String {
    let (_, doctor) = result_json(
        test_box
            .bay(dir)
            .arg("doctor")
            .env("BAY_TEST_UNMARKED_BYTES", "1"),
    );
    let store = row(&doctor, "store").clone();
    assert_ne!(store["state"], "red", "{doctor}");
    store["notes"].to_string()
}

#[test]
fn doctor_names_the_task_that_drops_a_partial_clones_marks() {
    let test_box = TestBox::new();
    let full = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(
        &full,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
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
    // GIVEN two stores set up as `git maintenance start` leaves them
    for dir in [&cache, &full] {
        test_box.git_ok(dir, &["config", "maintenance.strategy", "incremental"]);
        test_box.git_ok(
            dir,
            &["config", "--add", "maintenance.repo", dir.to_str().unwrap()],
        );
    }

    // THEN doctor names the task in the partial clone, and not in the full one
    assert!(notes(&test_box, &cache).contains(NOTE));
    assert!(!notes(&test_box, &full).contains(NOTE));

    // WHEN the named command runs, THEN the note is gone
    test_box.git_ok(
        &cache,
        &["config", "maintenance.incremental-repack.enabled", "false"],
    );
    let after = notes(&test_box, &cache);
    assert!(!after.contains(NOTE), "{after}");
    assert!(!after.contains(UNMARKED), "{after}");

    // GIVEN a pack of the partial clone that lost its mark, as that repack leaves it
    let marks: Vec<std::path::PathBuf> = std::fs::read_dir(cache.join(".git/objects/pack"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "promisor"))
        .collect();
    assert!(!marks.is_empty());
    std::fs::remove_file(&marks[0]).unwrap();

    // THEN doctor names the mark it lacks; a full clone needs none
    let named = notes(&test_box, &cache);
    assert!(named.contains(UNMARKED), "{named}");
    assert!(
        named.contains(marks[0].file_name().unwrap().to_str().unwrap()),
        "{named}"
    );
    assert!(!notes(&test_box, &full).contains(UNMARKED));

    // AND with the mark back, the note is gone
    std::fs::write(&marks[0], "").unwrap();
    assert!(!notes(&test_box, &cache).contains(UNMARKED));
}
