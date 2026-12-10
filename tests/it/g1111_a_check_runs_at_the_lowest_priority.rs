//! G1111 (a fleet finding, 2026-12-10: on a box whose job lanes share the runner host, three
//! runners' checks at nice 0 put load1 at 52 to 83 and the lane jobs waited). bay starts each
//! check under `nice -n 19`, and under `ionice -c3`, the idle I/O class, where the system has
//! `ionice`, so the check and every process it starts take only the CPU and disk time the box's
//! other work leaves. On an idle box the check runs as fast.
//!
//! The guards to mutate: in `src/check.rs`, `run_one` starts the check through `lowered` (drop
//! it, and the check runs at the priority of this test); `lowered` adds `ionice -c3` where it
//! finds `ionice` (drop it, and the check's I/O class is not idle).

#![cfg(unix)]

use crate::support;

use std::process::Command;

use support::{TestBox, check_files, passing_result, result_json};

/// The niceness of a process this test starts, as `nice` prints it.
fn own_niceness() -> String {
    let ran = Command::new("nice").output().unwrap();
    String::from_utf8_lossy(&ran.stdout).trim().to_owned()
}

/// Whether `ionice` is on this test's `PATH`, which bay, which this test starts, looks in.
fn has_ionice() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("ionice").is_file()))
}

#[test]
fn a_check_runs_at_niceness_19_and_in_the_idle_io_class_where_the_box_has_ionice() {
    let test_box = TestBox::new();
    // A test that runs at niceness 19 already cannot tell a lowered check from one that is not.
    if own_niceness() == "19" {
        eprintln!("this test runs at niceness 19; G1111 cannot tell a lowered check here");
    }
    // `ionice -p` prints `idle` for the idle class.
    let io = if cfg!(target_os = "linux") && has_ionice() {
        "idle"
    } else {
        ""
    };
    let before = "n=$(nice); io=$(ionice -p $$ 2>/dev/null)";
    let pass = passing_result(1);
    let fail = pass.replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    let result = format!(
        "if [ \"$n\" = '19' ] && {{ [ -z '{io}' ] || [ \"$io\" = '{io}' ]; }}; then {pass}; else \
         {fail}; fi"
    );
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files(before, &result, 1, 60),
    );
    let (_, view) = test_box.start_and_edit(&repo);

    // WHEN the change is merged
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));

    // THEN its check ran at niceness 19, in the idle I/O class where the box has `ionice`
    assert_eq!(
        code, 0,
        "the check did not run at niceness 19 (I/O class '{io}'): {landed}"
    );
    assert_eq!(landed["decision"], "merged", "{landed}");
}
