//! G1334 (seen 2026-12-27: a script's forced fetch of the evidence notes, in the clone a check ran
//! from, put the remote's copy over a pass written two seconds before; the change was blocked
//! `CHECK_UNKNOWN` with no why). A run puts back a record of its own that another program removed.
//!
//! Guard to mutate: in `src/publish.rs` `run_policy`, the call of `evidence::restore`.

#![cfg(unix)]

use std::time::{Duration, Instant};

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

const NOTES: &str = "refs/notes/bay/evidence/";

#[test]
fn a_record_another_program_removes_during_a_run_is_put_back() {
    // GIVEN two checks, the second of which takes some seconds
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let slow = "case \"$req\" in *'\"id\":\"slow\"'*) sleep 4;; esac";
    let files: Vec<(String, String)> = check_files(slow, &passing_result(1), 1, 60)
        .into_iter()
        .map(|(path, text)| {
            if path == ".bay/policy.toml" {
                let second = text
                    .split_once("[[check]]")
                    .unwrap()
                    .1
                    .replace("\"tests\"", "\"slow\"");
                (path, format!("{text}\n[[check]]{second}"))
            } else {
                (path, text)
            }
        })
        .collect();
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let (_, view) = test_box.start_and_edit(&repo);

    // WHEN another program removes the first check's record while the second runs
    let mut merge = test_box.bay(&view);
    merge.args(["merge", "--wait"]);
    let merging = std::thread::spawn(move || result_json(&mut merge));
    let deadline = Instant::now() + Duration::from_secs(60);
    let removed = loop {
        let refs = test_box.git_ok(&repo, &["for-each-ref", "--format=%(refname)", NOTES]);
        if let Some(name) = refs.lines().next() {
            test_box.git_ok(&repo, &["update-ref", "-d", name]);
            break name.to_owned();
        }
        assert!(Instant::now() < deadline, "no record was ever written");
        std::thread::sleep(Duration::from_millis(50));
    };

    // THEN the change merges, and the first check's record is there again
    let (_, merged) = merging.join().unwrap();
    assert_eq!(merged["decision"], "merged", "{merged}");
    let tree = test_box.git_ok(&repo, &["rev-parse", "refs/remotes/origin/main^{tree}"]);
    let note = test_box.git_ok(
        &repo,
        &["notes", &format!("--ref={removed}"), "show", tree.trim()],
    );
    for check in ["tests", "slow"] {
        assert!(note.contains(&format!("\"id\":\"{check}\"")), "{note}");
    }
}
