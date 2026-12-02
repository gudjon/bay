//! G1009 (a load measurement, 2026-12-01: with a footprint on every check, each of 30 to 45
//! changes behind a head was passed over as one that passes it, so the head's batch was of one;
//! only three of them could pass, and the rest waited for the next head, one landing at a time).
//! A change that needs a check passes a head no more than three times, so only the first three
//! are passed over, and the changes behind them join the head's batch.
//!
//! Guard to mutate: in `src/publish.rs` `pass_over_passing`, the `left` count (all six are
//! passed over, and the batch of one is not formed).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use support::{TestBox, check_files, passing_result, result_json};

/// An executor clone of `remote` named `name`.
fn executor(test_box: &TestBox, remote: &Path, name: &str) -> PathBuf {
    let clone = test_box.clone_of(remote, name);
    test_box.git_ok(&clone, &["config", "bay.runnerName", name]);
    test_box.git_ok(
        &clone,
        &["config", "bay.producerName", &format!("{name}-checks")],
    );
    clone
}

/// Starts a change on `src/`, writes `file`, and submits it for a runner.
fn submit(test_box: &TestBox, repo: &Path, intent: &str, file: &str) -> String {
    let started = test_box.bay_ok(repo, &["start", intent, "--paths", "src/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(file), format!("{intent}\n")).unwrap();
    let (code, queued) = result_json(
        test_box
            .bay(&view)
            .env("BAY_TEST_LEAVE_TO_RUNNER", "1")
            .arg("merge"),
    );
    assert_eq!(code, 0, "{queued}");
    started["change"].as_str().unwrap().to_owned()
}

/// Runs `runner` until main holds `count` changes.
fn land(test_box: &TestBox, runner: &Path, remote: &Path, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while test_box.trunk_change_ids(remote).len() < count {
        assert!(Instant::now() < deadline, "main never held {count} changes");
        let _ = test_box
            .bay(runner)
            .args(["runner", "run", "--once"])
            .output();
    }
}

#[test]
fn a_change_that_cannot_pass_the_head_joins_its_batch() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let base = check_files("true", &passing_result(1), 1, 120);
    let script = base
        .iter()
        .find(|(path, _)| path == "scripts/bay-check")
        .unwrap()
        .1
        .clone();
    let policy = "revision = 1\n\n[policy]\nreuse_unsigned = true\n\n[[check]]\nid = \"code\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check code\"\nadapter = [\"scripts/bay-check\"]\nwhen_paths = [\"src/**\"]\nfootprint = \"observed\"\nexpected_minimum = 1\ntimeout_s = 120\n";
    let files = vec![
        ("scripts/bay-check".to_owned(), script),
        (".bay/policy.toml".to_owned(), policy.to_owned()),
        (
            ".bay/config.toml".to_owned(),
            "[policy]\nevidence_reuse = \"exact-inputs\"\n\n[runner]\nbatch = { max = 8 }\n"
                .to_owned(),
        ),
    ];
    let sources: Vec<(String, String)> = (0..=7)
        .map(|n| (format!("src/f{n}.rs"), format!("fn f{n}() {{}}\n")))
        .collect();
    let seeded: Vec<(&str, &str)> = sources
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    test_box.seed_with_check(&repo, &seeded, &files);

    // GIVEN a landing whose check observed what it read, on main
    let warm = submit(&test_box, &repo, "WARM", "src/f7.rs");
    let runner = executor(&test_box, &remote, "exec-a");
    land(&test_box, &runner, &remote, 1);
    assert_eq!(test_box.trunk_change_ids(&remote), vec![warm]);

    // AND a head and six changes behind it, each to a file the check never read
    let head = submit(&test_box, &repo, "HEAD", "src/f0.rs");
    let behind: Vec<String> = (1..=6)
        .map(|n| {
            submit(
                &test_box,
                &repo,
                &format!("BEHIND {n}"),
                &format!("src/f{n}.rs"),
            )
        })
        .collect();
    let handle = bay::repo::Repo::open(&repo).unwrap();
    for id in std::iter::once(&head).chain(&behind) {
        bay::queue::join(&handle, None, &format!("{id}.1"), id).unwrap();
    }

    // WHEN the runner takes the head
    let out = test_box
        .bay(&runner)
        .args(["runner", "run", "--once"])
        .output()
        .unwrap();
    let journal = String::from_utf8_lossy(&out.stderr);

    // THEN only the first three behind it are passed over, as only three may pass it
    let line = journal
        .lines()
        .find(|line| line.contains(" batch of "))
        .unwrap_or_else(|| panic!("no batch line: {journal}"));
    let passing = line
        .split("; passed over, lands from its own place: ")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .unwrap_or_default();
    assert_eq!(passing, behind[..3].join(", "), "{journal}");
    // AND the three after them are in the head's batch
    assert!(line.contains("batch of 4 planned"), "{journal}");

    // AND every change lands
    land(&test_box, &runner, &remote, 8);
}
