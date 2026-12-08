//! G1094 (S7 step 3, the virtual checkouts design of 2026-12-04): a box that names a check in
//! `bay.viewRun` runs it on a view of the candidate that bay serves from the store (`bay
//! virtual-tree`, G1053) in place of a tree it writes. The check is told its tree is a view
//! (G1092), sees the candidate's files, and writes in its tree as in a made one, through a layer
//! (G1087). The runner's log says `tree made in <s>s (view)` and `ran on a view: ready <ms> ms;
//! read …`. A check the box runs on a view is not shadowed as well. A fault of the view makes
//! the run `infra_failure`, whatever the check answered, and its why names the fault.
//!
//! Guards to mutate: in `src/check.rs` `run_once`, give the `Place` `view: None` (the check
//! runs on the empty mount point, its request names no view, and the change does not merge); in
//! `src/check/view_shadow.rs` `judge`, drop the `infra_failure` (the run keeps the adapter's
//! own answer, which names no failed view); in `applies`, drop `!view_run.contains` (the check
//! is shadowed too, and a shadow line is written). In `runs`, drop `view_run.contains`, and
//! G1065's third test fails: its real run is then told its tree is a view.

// FUSE in a user namespace, and `bwrap`, are Linux's.
#![cfg(target_os = "linux")]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::time::Duration;

use support::{TestBox, check_files, passing_result, result_json};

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

/// Check-script shell that fails unless its request names its tree a view (4), the tree holds
/// the candidate's `src/a.rs` (5), and the check can write in its tree (3).
const ON_VIEW: &str = r#"case "$req" in *'"view":true'*) ;; *) exit 4 ;; esac
test -f src/a.rs || exit 5
: > .bay-wrote && rm .bay-wrote || exit 3
"#;

/// A trunk whose one check `tests` passes only on a view ([`ON_VIEW`]). The box runs `tests`
/// on a view, and names it for a shadow too. Returns the trunk's clone.
fn seeded(test_box: &TestBox) -> PathBuf {
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n"), ("docs/guide.md", "guide\n")],
        &check_files(ON_VIEW, &passing_result(1), 1, 120),
    );
    for key in ["bay.viewRun", "bay.viewShadow"] {
        test_box.git_ok(test_box.path(), &["config", "--global", key, "tests"]);
    }
    repo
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

/// The shadow scratch left in the runner's check scratch root.
fn views_left(test_box: &TestBox, runner: &Path) -> Vec<String> {
    let root = bay::check::scratch_root_in(
        &test_box.home.join(".local/state/bay"),
        &runner.join(".git"),
    );
    std::fs::read_dir(root)
        .map(|dir| {
            dir.filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("view-"))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_check_the_box_runs_on_a_view_passes_there_with_no_made_tree_and_no_shadow() {
    if !views() {
        eprintln!("skipped: no /dev/fuse, no user namespace or no bwrap");
        return;
    }
    // GIVEN a box that runs the check `tests` on a view, and a change in the queue
    let test_box = TestBox::new();
    let repo = seeded(&test_box);
    let remote = test_box.path().join("repo-remote.git");
    let runner = test_box.clone_of(&remote, "runner");
    let (id, view) = test_box.start_and_edit(&repo);
    let queued = test_box.bay_ok(&view, &["merge"]);
    assert_eq!(queued["decision"], "queued", "{queued}");
    // WHEN the runner checks it
    let stderr = merge(&test_box, &remote, &runner, &id);
    // THEN the check passed on a view: told so, with the candidate's files, writing in its tree
    let ran = stderr
        .lines()
        .find(|line| line.contains("bay: check tests on ") && line.contains(" ran on a view: "))
        .unwrap_or_else(|| panic!("no ran-on-a-view line: {stderr}"));
    assert!(ran.contains(" ran on a view: ready "), "{ran}");
    assert!(!ran.contains("; fault "), "{ran}");
    // AND bay made no tree for it
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("bay: check tests on ") && line.ends_with(" (view)")),
        "no tree-made line naming the view: {stderr}"
    );
    // AND it was not shadowed as well
    assert!(!stderr.contains(" view shadow: "), "{stderr}");
    assert_eq!(views_left(&test_box, &runner), Vec::<String>::new());
}

#[test]
fn a_view_that_fails_makes_the_check_an_infra_failure_that_names_it() {
    if !views() {
        eprintln!("skipped: no /dev/fuse, no user namespace or no bwrap");
        return;
    }
    // GIVEN a box that runs the check `tests` on a view, and a view that cannot be served
    let test_box = TestBox::new();
    let repo = seeded(&test_box);
    let (_, view) = test_box.start_and_edit(&repo);
    // WHEN the change is merged
    let (code, refused) = result_json(
        test_box
            .bay(&view)
            .env("BAY_TEST_VIEW_REV", "nosuchrev")
            .args(["merge", "--wait"]),
    );
    // THEN the check is an infra failure, never a pass, and its why names the failed view
    assert_eq!(
        code, 10,
        "a failed view did not refuse the check: {refused}"
    );
    assert_eq!(refused["reason"], "CHECK_UNKNOWN", "{refused}");
    assert_eq!(
        refused["detail"]["checks"][0]["verdict"], "infra_failure",
        "{refused}"
    );
    assert!(
        refused
            .to_string()
            .contains("the view of the candidate failed"),
        "the refusal does not name the failed view: {refused}"
    );
}
