//! G1294 (a fleet finding, 2026-12-23: a check that sends its work to another machine showed
//! almost no CPU, so its cost stayed out of the CPU of a merge): the result may name
//! `remote_cpu_s`. The record keeps it apart from `cpu_s`, which bay measured, and
//! `detail.flow.cpu_s` counts both. It decides nothing: one that is no time is left out.
//!
//! Guards to mutate: in `src/check.rs` `judge`, take a value below zero; in `src/flow.rs`
//! `cpu_per_landing`, count `cpu_s` alone.

// CPU times are read from Linux's /proc, so this runs on Linux only.
#![cfg(target_os = "linux")]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use support::{TestBox, check_files, passing_result, result_json};

/// Lands one change that makes the check name `remote`, and returns its first run's record.
fn land(test_box: &TestBox, repo: &Path, remote: &str) -> Value {
    let started = test_box.bay_ok(repo, &["start", &format!("names {remote}")]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("remote"), remote).unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    let id = started["change"].as_str().unwrap();
    let status = test_box.bay_ok(repo, &["status", id]);
    let terminal = status["detail"]["changes"][0]["terminal"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["outcome"] == "merged")
        .unwrap_or_else(|| panic!("no merged record: {status}"));
    let checks = terminal["checks"].as_array().unwrap();
    checks.last().unwrap()["runs"][0].clone()
}

/// GIVEN a check whose result names the CPU it used on another machine
/// WHEN a merge names 100 s, one a time below zero, and one a word
/// THEN the 100 s stand beside the measured CPU and count for that merge; the others merge too,
/// and name none
#[test]
fn the_cpu_a_check_used_elsewhere_counts_for_its_merge() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let named = passing_result(1).replacen('{', "{\\\"remote_cpu_s\\\":$(cat remote),", 1);
    let files = check_files("true", &named, 1, 60);
    test_box.seed_with_check(&repo, &[("remote", "1\n")], &files);

    let run = land(&test_box, &repo, "100");
    assert_eq!(run["remote_cpu_s"], json!(100.0), "{run}");
    assert!(run["cpu_s"].as_f64().unwrap() < 50.0, "{run}");
    for wrong in ["-7", "\"many\""] {
        let run = land(&test_box, &repo, wrong);
        assert_eq!(run["verdict"], "pass", "{run}");
        assert!(run["remote_cpu_s"].is_null(), "{run}");
    }

    let status = test_box.bay_ok(&repo, &["status"]);
    let cpu = &status["detail"]["flow"]["cpu_s"];
    assert_eq!(cpu["merged"], 3, "{status}");
    let sum = cpu["sum"].as_u64().unwrap();
    assert!((100..150).contains(&sum), "{status}");
}
