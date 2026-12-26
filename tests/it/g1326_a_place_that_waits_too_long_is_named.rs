//! G1326 (a request, 2026-12-26: one machine ran a commit of two days before, and nobody was
//! told). A place that says what it runs is a row of `bay status --stuck` once a merge has waited
//! for it longer than the place says it may, with what holds it, until it runs that merge.
//!
//! Guards to mutate: in `src/waits.rs` `late`, compare with `DAY_S` alone (no row) or drop `held`;
//! in `src/outside.rs`, take any `within_s`.

// The machine's check is a shell adapter, so this runs on Unix only.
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
    std::fs::write(view.join(path), "// one\n").unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    landed["detail"]["commit"].as_str().unwrap().to_owned()
}

/// Records `verdict` about `commit` at the place `east`, with `body`.
fn record(test_box: &TestBox, repo: &Path, verdict: &str, commit: &str, body: &Value) -> i32 {
    let file = test_box.path().join("body.json");
    std::fs::write(&file, body.to_string()).unwrap();
    let mut cmd = test_box.bay(repo);
    cmd.args(["evidence", "record", "--kind", "running"])
        .args(["--verdict", verdict, "--commit", commit])
        .args(["--environment", "east", "--body"])
        .arg(&file);
    if verdict == "unknown" {
        cmd.args(["--why", "a match is on"]);
    }
    result_json(&mut cmd).0
}

#[test]
fn a_place_a_merge_waited_for_too_long_is_named_until_it_runs_it() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let first = land(&test_box, &repo, "src/one.rs");

    // GIVEN a place that runs the first merge, where a merge may wait a second
    assert_ne!(
        record(&test_box, &repo, "pass", &first, &json!({"within_s": 0})),
        0
    );
    let within = json!({"within_s": 1});
    assert_eq!(record(&test_box, &repo, "pass", &first, &within), 0);
    let second = land(&test_box, &repo, "src/two.rs");
    assert_eq!(record(&test_box, &repo, "unknown", &second, &json!({})), 0);
    std::thread::sleep(std::time::Duration::from_secs(3));

    // WHEN the second merge has waited longer
    let (code, read) = result_json(test_box.bay(&repo).args(["status", "--stuck"]));

    // THEN the place is named, with what holds it
    assert_eq!(code, 10, "{read}");
    let rows = read["detail"]["stuck"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{read}");
    assert_eq!(
        (&rows[0]["kind"], &rows[0]["name"]),
        (&json!("place"), &json!("east"))
    );
    let why = rows[0]["why"].as_str().unwrap();
    assert!(
        why.contains("held: a match is on") && why.contains(&first),
        "{read}"
    );
    assert!(read["say"].as_str().unwrap().contains("east"), "{read}");

    // AND once it runs that merge, nothing stands still
    assert_eq!(record(&test_box, &repo, "pass", &second, &within), 0);
    let read = test_box.bay_ok(&repo, &["status", "--stuck"]);
    assert_eq!(read["detail"]["stopped"], 0, "{read}");
}
