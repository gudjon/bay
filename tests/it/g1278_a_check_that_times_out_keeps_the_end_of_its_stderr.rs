//! G1278 (a fleet finding, 2026-12-22: a suite reached its 900 s timeout on four runs in a day,
//! and no record said what it was running, so a hung test read as a busy machine). A check that
//! reaches its timeout keeps the end of its stderr in its record, as one that ends `unknown`
//! does (G979).
//!
//! Guard to mutate: in `src/run.rs` `bounded_until`, give `Fault::Timeout` an empty stderr, and
//! the result names no test.

// The adapter is a shell script, so this runs on Unix only.
#![cfg(unix)]

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

#[test]
fn a_check_that_times_out_keeps_the_end_of_its_stderr() {
    // GIVEN a check that says which test it runs, and then never ends
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files(
            "echo 'running slow.test.ts' >&2\nsleep 300",
            &passing_result(1),
            1,
            10,
        ),
    );
    let (_, view) = test_box.start_and_edit(&repo);

    // WHEN a merge runs it to its timeout
    let (code, result) = result_json(test_box.bay(&view).args(["merge", "--wait"]));

    // THEN the check is unknown, and its record names the timeout and the test
    assert_eq!(code, 10, "{result}");
    assert_eq!(result["reason"], "CHECK_UNKNOWN", "{result}");
    assert!(
        result
            .to_string()
            .contains("the check timed out after 10s; its stderr ended: running slow.test.ts"),
        "{result}"
    );
}
