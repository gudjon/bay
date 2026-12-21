//! G1252 (S7, the reuse measure; the owner's ruling of 2026-12-21): after each run of a check on
//! a view whose view did not fail, bay compares the run's read set with the candidates of the
//! check's earlier runs on the clone, and writes `bay: check <id> on <commit> reuse measure …`.
//! It decides nothing. A check the box runs on a view (`bay.viewRun`) is measured after its run;
//! a check it shadows (`bay.viewShadow`) after a shadow whose run had the real run's verdict
//! and units. A later candidate that changes no path the check saw picks the earlier run, and
//! one that changes a file the check opened stops every earlier run at that file.
//!
//! Guards to mutate: in `src/check.rs` `run_once`, drop the `reuse_measure::after` call (the first
//! test finds no measure line); in `src/check/view_shadow.rs` `Shadow::run`, drop it there (the
//! second test finds none); in `src/check/reuse_measure.rs` `keep`, write nothing (each run says
//! it has no earlier run); in `compare`, find a read file unchanged (the third run picks one).

// FUSE in a user namespace, and `bwrap`, are Linux's.
#![cfg(target_os = "linux")]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::time::Duration;

use support::{TestBox, check_files, passing_result};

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

/// Check-script shell that opens the candidate's `src/a.rs` and nothing else of its tree.
const READS_A: &str = "cat src/a.rs > /dev/null || exit 5\n";

/// A trunk whose one check `tests` reads `src/a.rs`, and a box that names it in `key`.
/// Returns the trunk's clone.
fn seeded(test_box: &TestBox, key: &str) -> PathBuf {
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n"), ("docs/guide.md", "guide\n")],
        &check_files(READS_A, &passing_result(1), 1, 120),
    );
    test_box.git_ok(test_box.path(), &["config", "--global", key, "tests"]);
    repo
}

/// Starts a change that writes `text` to `path` in its view, and queues it.
fn queue(test_box: &TestBox, repo: &Path, card: &str, (path, text): (&str, &str)) -> String {
    let started = test_box.bay_ok(repo, &["start", card, "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(path), text).unwrap();
    let queued = test_box.bay_ok(&view, &["merge"]);
    assert_eq!(queued["decision"], "queued", "{queued}");
    id
}

/// Runs the runner until it merges `id`, at most four times: what its runs wrote to stderr.
fn merge(test_box: &TestBox, remote: &Path, runner: &Path, id: &str) -> String {
    let mut stderr = String::new();
    for _ in 0..4 {
        let out = test_box
            .bay(runner)
            .args(["--json", "runner", "run", "--once"])
            .timeout(Duration::from_secs(600))
            .output()
            .unwrap();
        stderr.push_str(&String::from_utf8_lossy(&out.stderr));
        if test_box
            .trunk_change_ids(remote)
            .iter()
            .any(|merged| merged == id)
        {
            return stderr;
        }
    }
    panic!("the runner did not merge {id}: {stderr}");
}

/// The measure lines of the check `tests` in `stderr`.
fn measured(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.contains("bay: check tests on ") && line.contains(" reuse measure"))
        .collect()
}

/// Merges three changes on a box that names `tests` in `key`: one that adds a file, one that
/// adds another the check never sees, one that changes the file it opens. Returns the measure
/// lines of each merge.
fn three_merges(key: &str) -> Option<[String; 3]> {
    if !views() {
        eprintln!("skipped: no /dev/fuse, no user namespace or no bwrap");
        return None;
    }
    let test_box = TestBox::new();
    let repo = seeded(&test_box, key);
    let remote = test_box.path().join("repo-remote.git");
    let runner = test_box.clone_of(&remote, "runner");
    let changes = [
        ("CARD-1", ("src/new.rs", "fn new() {}\n")),
        ("CARD-2", ("src/other.rs", "fn other() {}\n")),
        ("CARD-3", ("src/a.rs", "fn a() { 3 }\n")),
    ];
    Some(changes.map(|(card, file)| {
        let id = queue(&test_box, &repo, card, file);
        let stderr = merge(&test_box, &remote, &runner, &id);
        measured(&stderr).join("\n")
    }))
}

fn assert_measured(lines: &[String; 3]) {
    // THEN the first run has no earlier run
    assert!(
        lines[0].contains(" reuse measure: no earlier run; "),
        "{}",
        lines[0]
    );
    // AND the second, which changes nothing the check saw, picks the first by both rules
    assert!(lines[1].contains(" reuse measure over "), "{}", lines[1]);
    assert!(lines[1].contains(" earlier: strict "), "{}", lines[1]);
    assert!(
        lines[1].contains(" verdict pass/pass same; loose "),
        "{}",
        lines[1]
    );
    assert!(lines[1].contains(" unchanged; "), "{}", lines[1]);
    // AND the third, which changes the file the check opened, picks none, and says where
    assert!(
        lines[2].contains(" earlier: strict none; loose none; newest "),
        "{}",
        lines[2]
    );
    assert!(
        lines[2].contains(" changed at read src/a.rs; "),
        "{}",
        lines[2]
    );
}

#[test]
fn a_check_the_box_runs_on_a_view_is_measured_against_its_earlier_runs() {
    // GIVEN a box that runs `tests` on a view
    // WHEN three changes merge
    let Some(lines) = three_merges("bay.viewRun") else {
        return;
    };
    assert_measured(&lines);
}

#[test]
fn a_shadow_that_matched_its_run_is_measured_against_the_earlier_runs() {
    // GIVEN a box that shadows `tests` on a view
    // WHEN three changes merge
    let Some(lines) = three_merges("bay.viewShadow") else {
        return;
    };
    assert_measured(&lines);
}
