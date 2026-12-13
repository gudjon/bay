//! G1172 (a fleet finding, 2026-12-13: a build-file change met a post-merge check, but its dry run
//! named none). `bay start <intent> --paths <paths> --dry-run` named only the pre-merge checks, so an agent
//! asking what a change would meet heard nothing of a check main runs after the merge. The dry run
//! now names those too, in `detail.post_merge`, read from main's policy as `pre_merge` is, and its
//! sentence says main runs them once the change merged. A post check never holds the merge.
//!
//! Guards to mutate: in `src/start.rs` `merge_checks`, the post rows (a dry run names no post
//! check); in `src/policy.rs` `Policy::post_merge`, its entries (the manifest's instead: the pre
//! check is named as post); in `src/result.rs` `preview_say`, the post clause.

// Each case runs a shell script (the check's adapter), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use support::{TestBox, check_files, passing_result};

/// A pre-merge check `tests` on `src/**` and a post-merge check `late` on `build/**`.
fn seeded() -> (TestBox, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            *text = text.replacen("timeout_s", "when_paths = [\"src/**\"]\ntimeout_s", 1);
            text.push_str(
                "\n[[check]]\nid = \"late\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\nstage = \"post\"\nwhen_paths = [\"build/**\"]\ntimeout_s = 60\n",
            );
        }
    }
    test_box.seed_with_check(
        &repo,
        &[
            ("src/a.rs", "fn a() {}\n"),
            ("build/CMakeLists.txt", "project(a)\n"),
            ("docs/a.md", "a\n"),
        ],
        &files,
    );
    (test_box, repo)
}

#[test]
fn a_path_a_post_check_reads_names_it_and_says_main_runs_it_after_the_merge() {
    let (test_box, repo) = seeded();

    let said = test_box.bay_ok(
        &repo,
        &[
            "start",
            "BUILD",
            "--paths",
            "build/CMakeLists.txt",
            "--dry-run",
        ],
    );

    assert_eq!(said["detail"]["pre_merge"]["at_once"], true, "{said}");
    assert_eq!(
        said["detail"]["post_merge"]["checks"][0]["check"], "late",
        "{said}"
    );
    assert_eq!(
        said["detail"]["post_merge"]["checks"]
            .as_array()
            .map(Vec::len),
        Some(1),
        "{said}"
    );
    assert!(
        said["say"]
            .as_str()
            .unwrap()
            .contains("after it merges, main runs late"),
        "{said}"
    );
    assert!(said["change"].is_null(), "{said}");
}

#[test]
fn a_path_only_a_pre_check_reads_names_no_post_check() {
    let (test_box, repo) = seeded();

    let said = test_box.bay_ok(&repo, &["start", "CODE", "--paths", "src/", "--dry-run"]);

    assert_eq!(
        said["detail"]["pre_merge"]["checks"][0]["check"], "tests",
        "{said}"
    );
    assert_eq!(
        said["detail"]["post_merge"]["checks"],
        serde_json::json!([]),
        "{said}"
    );
    assert!(
        !said["say"].as_str().unwrap().contains("after it merges"),
        "{said}"
    );
}
