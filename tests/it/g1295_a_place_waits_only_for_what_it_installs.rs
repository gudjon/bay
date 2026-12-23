//! G1295 (a fleet finding, 2026-12-23: 487 of the 839 merges that waited for one machine changed
//! only documents, which no machine installs): a deploy tool names what its place installs, as
//! `paths` in the body of its `running` record, and `bay status --waits` counts a merge that
//! changed none of them under `elsewhere`.
//!
//! Guards to mutate: in `src/waits.rs` `to_running`, drop the `installed` test; in `changed_by`,
//! leave out `--diff-merges=first-parent`; in `src/outside.rs`, take any `paths`.

// The box's check is a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use support::{TestBox, check_files, passing_result, result_json};

/// Lands one change of `path` and returns its commit on main.
fn land(test_box: &TestBox, repo: &Path, path: &str) -> String {
    let started = test_box.bay_ok(repo, &["start", path, "--paths", path]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::create_dir_all(view.join(path).parent().unwrap()).unwrap();
    std::fs::write(view.join(path), "one\n").unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    landed["detail"]["commit"].as_str().unwrap().to_owned()
}

/// Records that `place` runs `commit` and installs `paths`.
fn record(
    test_box: &TestBox,
    repo: &Path,
    place: &str,
    commit: &str,
    paths: &Value,
) -> (i32, Value) {
    let body = test_box.path().join(format!("{place}.json"));
    std::fs::write(&body, json!({"paths": paths}).to_string()).unwrap();
    result_json(
        test_box
            .bay(repo)
            .args([
                "evidence",
                "record",
                "--kind",
                "running",
                "--verdict",
                "pass",
            ])
            .args(["--commit", commit, "--environment", place, "--body"])
            .arg(&body),
    )
}

/// GIVEN a machine that installs the service and a site that installs the pages
/// WHEN a service, a page and a document merge
/// THEN each waits only for its own, and a record with no list of globs is refused
#[test]
fn a_place_waits_only_for_what_it_installs() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let first = land(&test_box, &repo, "service/one.rs");
    for (place, paths) in [
        ("machine", json!(["service/"])),
        ("site", json!(["pages/"])),
    ] {
        let (code, said) = record(&test_box, &repo, place, &first, &paths);
        assert_eq!(code, 0, "{said}");
    }
    land(&test_box, &repo, "service/two.rs");
    land(&test_box, &repo, "pages/two.html");
    land(&test_box, &repo, "docs/two.md");
    land(&test_box, &repo, "service/three.rs");

    let read = test_box.bay_ok(&repo, &["status", "--waits"]);
    let counts = |place: &str| {
        let row = read["detail"]["waits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["place"] == place)
            .unwrap_or_else(|| panic!("no row for {place}: {read}"));
        (row["waiting"].clone(), row["elsewhere"].clone())
    };
    assert_eq!(counts("machine"), (json!(2), json!(2)), "{read}");
    assert_eq!(counts("site"), (json!(1), json!(3)), "{read}");

    let (code, said) = record(&test_box, &repo, "machine", &first, &json!("service/"));
    assert_ne!(code, 0, "{said}");
    assert!(said.to_string().contains("one or more globs"), "{said}");
}
