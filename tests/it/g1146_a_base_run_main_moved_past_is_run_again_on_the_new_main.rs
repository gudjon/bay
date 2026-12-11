//! G1146 (BACKLOG 2394; a fleet reading, 2026-12-07: main moved while a check ran on the base of
//! a candidate that failed a unit; the run on the base was stopped, and its `unknown` record
//! made the candidate `CHECK_UNKNOWN`, so its author had to send it again). A run on the base
//! that main's move stops is no answer and keeps no record, and the candidate's check keeps none
//! either: the run stopped, and the head builds again on the new main, where the base answers.
//!
//! The adapter fails `u` on a candidate (a tree with `src/new.rs`) and on any base, so `u` is a
//! failure main has. The first run on a base holds until the test lets it go.
//!
//! Guards to mutate, in `src/check.rs`:
//! - `run_serial`: the `stopped` guard after `base_answer` (drop it: the candidate's check is
//!   kept `unknown`, and the change is refused `CHECK_UNKNOWN`);
//! - `base_answer`: the `stopped` guard after the run on the base (drop it: the stopped run's
//!   `unknown` record is kept on the old base).

// The case runs a shell adapter, so it runs on Unix only.
#![cfg(unix)]

use crate::g271_a_baseline_check_fails_only_on_new_failures::result_of;
use crate::support;

use std::time::{Duration, Instant};

use support::queued::{finished, ran_for};
use support::{TestBox, check_files, result_json};

#[test]
fn a_base_run_main_moved_past_is_run_again_on_the_new_main() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let dir = test_box.path().to_path_buf();
    let failing = result_of(&[("t", "pass"), ("u", "product_failure")]);
    let hold = test_box.relay(&format!(
        "if [ ! -e '{held}' ]; then : > '{held}'; until [ -e '{go}' ] || ! kill -0 $PPID 2>/dev/null; do sleep 0.05; done; fi",
        held = dir.join("held").display(),
        go = dir.join("go").display(),
    ));
    let before =
        format!("if [ -f src/new.rs ]; then {failing}; exit 0; fi\n{hold}\n{failing}; exit 0");
    let files: Vec<(String, String)> = check_files(&before, "true", 1, 120)
        .into_iter()
        .map(|(path, text)| {
            if path == ".bay/policy.toml" {
                (path, format!("{text}baseline = \"base\"\n"))
            } else {
                (path, text)
            }
        })
        .chain([(
            ".bay/config.toml".to_owned(),
            "[runner]\nlease_s = 30\nheartbeat_s = 1\n".to_owned(),
        )])
        .collect();
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let seed_tree = test_box.git_bare(&remote, &["rev-parse", "main^{tree}"]);
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(
        test_box
            .bay(&view)
            .env("BAY_TEST_LEAVE_TO_RUNNER", "1")
            .arg("merge"),
    );
    assert_eq!(code, 0, "{queued}");
    let runner = test_box.clone_of(&remote, "runner");

    // GIVEN the runner's check of the change fails u, and its run on the base holds
    let mut child = test_box
        .bay_process(&runner)
        .args(["--json", "runner", "run", "--once"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let began = Instant::now();
    while !dir.join("held").exists() {
        assert!(
            began.elapsed() < Duration::from_secs(120),
            "no run on the base held"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // WHEN main moves while the run on the base holds
    let outside = test_box.clone_of(&remote, "mover");
    std::fs::create_dir_all(outside.join("docs")).unwrap();
    std::fs::write(outside.join("docs/moved.md"), "moved\n").unwrap();
    test_box.git_ok(&outside, &["add", "docs"]);
    test_box.git_ok(
        &outside,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "moved",
        ],
    );
    test_box.git_ok(&outside, &["push", "-q", "origin", "main"]);

    // THEN the runner stops the run on the base and builds the change again on the new main,
    // where the base fails u too, and lands it in the same visit
    let ended = loop {
        if child.try_wait().unwrap().is_some() {
            break true;
        }
        if began.elapsed() > Duration::from_secs(180) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    std::fs::write(dir.join("go"), "go").unwrap();
    let ran = finished(child);
    assert!(ended, "the run on the base went on after main moved: {ran}");
    assert_eq!(ran_for(&ran, &id)["decision"], "merged", "{ran}");
    assert!(test_box.trunk_change_ids(&remote).contains(&id), "{ran}");
    // The stopped run on the old base keeps no record.
    let refs = test_box.git_bare(
        &remote,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/notes/bay/evidence/",
        ],
    );
    for notes in refs.lines() {
        let listed = test_box.git_bare(&remote, &["notes", &format!("--ref={notes}"), "list"]);
        assert!(
            !listed.contains(&seed_tree),
            "the stopped run on the base left a record in {notes}: {listed}"
        );
    }
}
