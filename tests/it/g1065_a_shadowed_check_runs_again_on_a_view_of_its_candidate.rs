//! G1065 (BACKLOG 449; S7 step 2, the virtual checkouts design of 2026-12-04): a box that names
//! a check in `bay.viewShadow` runs it a second time after each real run, on a view of the
//! candidate that bay serves from the store (`bay virtual-tree`, G1053), and writes one line
//! that compares the two runs: verdicts, units, times, how long the view took to be ready and
//! what the check read in it. The shadow decides nothing: the change lands on the real run's
//! verdict, whatever the view's. G1087: the check writes in its tree, as an adapter that makes
//! the tree a Git repository does, and the view takes the write in a layer of the shadow's own.
//!
//! Guards to mutate: in `src/check.rs` `run_once`, drop the `view_shadow::start` call (no
//! shadow line); in `run_one`, drop the `view.wrap` (the second run sees the empty mount point,
//! and its units differ); in `src/check/virtual_tree.rs` `Kind::mode`, give a file its write bit
//! back (the view's files are not the kept files an adapter trusts, and its units differ); in
//! `src/check/view_shadow.rs` `View::wrap`, drop the `--layer` (the check cannot write in its
//! tree, and the view's run fails).
//!
//! G1092: the view's run is told its tree is a view (`candidate.listing.view`), and the real run
//! is not, so an adapter may take the tree's files from the listing and walk nothing. Guard to
//! mutate: in `src/check.rs` `request`, drop `named["view"]` (the view's run is not told, and
//! the shadow finds the same units).

// FUSE in a user namespace, and `bwrap`, are Linux's.
#![cfg(target_os = "linux")]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::time::Duration;

use support::{TestBox, check_files};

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

/// Check-script shell that first writes in the check's tree, and fails when it cannot, then
/// names what the tree holds in two units: `files-<id>`, the blob and path of each file, hashed,
/// and `odd-<n>`, the count of its files that are writable or newer than the kept time the
/// request names. Two runs on the same files that bay kept give the same units.
const SEEN: &str = r#": > .bay-wrote && rm .bay-wrote || exit 3
scratch=$(mktemp -d)
format=sha1; case "$req" in *'"tree":"'????????????????????????????????????????????????????????????????'"'*) format=sha256 ;; esac
git init -q --bare --object-format="$format" "$scratch/g"
files=$(find . -type f | sort | while read -r f; do printf '%s:%s,' "$(GIT_DIR="$scratch/g" git hash-object --no-filters "$f")" "${f#./}"; done)
sum=$(printf '%s' "$files" | GIT_DIR="$scratch/g" git hash-object --stdin)
kept=$(printf '%s' "$req" | tr -d '\n' | sed -n 's/.*"kept_mtime_s":\([0-9]*\).*/\1/p')
TZ=UTC0 touch -d "@${kept:-0}" "$scratch/kept"
odd=$(find . -type f \( -newer "$scratch/kept" -o -perm -200 \) | wc -l | tr -d ' ')
rm -rf "$scratch"
"#;

/// The result of a run with the two units of [`SEEN`], each with `verdict`.
fn result(verdict: &str) -> String {
    result_of(verdict, &["files-$sum", "odd-$odd"])
}

/// The result of a run with the units `ids`, each with `verdict`.
fn result_of(verdict: &str, ids: &[&str]) -> String {
    let checks = ids
        .iter()
        .map(|id| format!("{{\\\"id\\\":\\\"{id}\\\",\\\"verdict\\\":\\\"{verdict}\\\"}}"))
        .collect::<Vec<_>>()
        .join(",");
    let n = ids.len();
    format!(
        "printf '%s' \"{{\\\"schema\\\":\\\"bay.check.result/1\\\",\\\"exercised\\\":{{\\\"commit\\\":\\\"$commit\\\",\\\"tree\\\":\\\"$tree\\\"}},\\\"plan\\\":{{\\\"discovered\\\":{n},\\\"selected\\\":{n},\\\"completed\\\":{n}}},\\\"checks\\\":[{checks}]}}\""
    )
}

/// A trunk whose one check `tests` reports [`SEEN`]'s units with the verdict `result` prints,
/// a runner's clone, and a change waiting in the queue. The box shadows `tests` on a view.
/// Returns (remote, runner, change id).
fn queued(test_box: &TestBox, result: &str) -> (PathBuf, PathBuf, String) {
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n"), ("docs/guide.md", "guide\n")],
        &check_files(SEEN, result, 2, 120),
    );
    test_box.git_ok(
        test_box.path(),
        &["config", "--global", "bay.viewShadow", "tests"],
    );
    let runner = test_box.clone_of(&remote, "runner");
    let (id, view) = test_box.start_and_edit(&repo);
    let queued = test_box.bay_ok(&view, &["merge"]);
    assert_eq!(queued["decision"], "queued", "{queued}");
    (remote, runner, id)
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

/// The view-shadow line of check `tests`.
fn shadow_line(stderr: &str) -> &str {
    stderr
        .lines()
        .find(|line| line.contains("bay: check tests on ") && line.contains(" view shadow: "))
        .unwrap_or_else(|| panic!("no view shadow line: {stderr}"))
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
fn a_shadowed_check_runs_again_on_a_view_and_finds_the_same_kept_files() {
    if !views() {
        eprintln!("skipped: no /dev/fuse, no user namespace or no bwrap");
        return;
    }
    // GIVEN a box that shadows the check `tests`, and a change in the queue
    let test_box = TestBox::new();
    let (remote, runner, id) = queued(&test_box, &result("pass"));
    // WHEN the runner checks and merges it
    let stderr = merge(&test_box, &remote, &runner, &id);
    // THEN the check ran again on a view of the candidate: the same files, with the same blobs,
    // each read-only at the time its request named, so the same units and the same verdict
    let line = shadow_line(&stderr);
    assert!(
        line.contains("view shadow: same (verdict pass/pass; units 2/2, 0 differ)"),
        "{line}"
    );
    // AND the line says when the view was ready and what the check read in it
    assert!(line.contains(" ms; read "), "{line}");
    assert!(!line.contains("; fault "), "{line}");
    // AND the CPU seconds of both runs (BL 2354), read where the box can read them
    assert!(line.contains("; cpu ran "), "{line}");
    // AND the shadow left no scratch behind
    assert_eq!(views_left(&test_box, &runner), Vec::<String>::new());
}

#[test]
fn a_shadow_whose_check_fails_in_the_view_says_so_and_decides_nothing() {
    if !views() {
        eprintln!("skipped: no /dev/fuse, no user namespace or no bwrap");
        return;
    }
    // GIVEN a box that shadows the check `tests`, which fails when it runs in a shadow's scratch
    let test_box = TestBox::new();
    let check = format!(
        "case \"$(pwd -P)\" in */view-*) {} ;; *) {} ;; esac",
        result("product_failure"),
        result("pass")
    );
    let (remote, runner, id) = queued(&test_box, &check);
    // WHEN the runner checks it
    let stderr = merge(&test_box, &remote, &runner, &id);
    // THEN the change merged on the real run's pass, and the line says the view's run differs
    let line = shadow_line(&stderr);
    assert!(
        line.contains("view shadow: DIFFERS (verdict pass/product_failure; units 2/2, 4 differ)"),
        "{line}"
    );
    assert_eq!(views_left(&test_box, &runner), Vec::<String>::new());
}

#[test]
fn a_check_in_a_view_is_told_its_tree_is_a_view_and_a_real_run_is_not() {
    if !views() {
        eprintln!("skipped: no /dev/fuse, no user namespace or no bwrap");
        return;
    }
    // GIVEN a box that shadows the check `tests`, whose third unit says whether its request
    // names its tree a view, and whose real run fails when its request says so
    let test_box = TestBox::new();
    let check = format!(
        "case \"$(pwd -P)\" in */view-*) ;; *) case \"$req\" in *'\"view\":true'*) exit 4 ;; esac ;; esac\ncase \"$req\" in *'\"view\":true'*) view=1 ;; *) view=0 ;; esac\n{}",
        result_of("pass", &["files-$sum", "odd-$odd", "view-$view"])
    );
    let (remote, runner, id) = queued(&test_box, &check);
    // WHEN the runner checks and merges it
    let stderr = merge(&test_box, &remote, &runner, &id);
    // THEN the real run was not told, the view's run was, and nothing else differs: the same
    // files with the same kept times, and only the unit that names the flag (view-0, view-1)
    let line = shadow_line(&stderr);
    assert!(
        line.contains("view shadow: DIFFERS (verdict pass/pass; units 3/3, 2 differ)"),
        "{line}"
    );
    assert_eq!(views_left(&test_box, &runner), Vec::<String>::new());
}
