//! A refusal says what failed and where to fix it, however the author waited for it.
//!
//! `bay merge --wait=<seconds>` runs the merge in a process of its own and reads the outcome back
//! from the change's record. That read named no check and no reason, so the author was told "a
//! check did not pass" and had to ask `bay status` which one; `--wait` alone named both. And a
//! conflict said the changes "must be combined first", never where or with which command.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/publish.rs` `retry_blocked`: drop `detail["checks"]` (the wait names no check).
//! - `src/result.rs` `combine`: return the last sentence always (no folder, no command).

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

/// A check result of two units, the first failing with `reason`.
fn failing(reason: &str) -> String {
    passing_result(2).replacen(
        "\\\"verdict\\\":\\\"pass\\\"",
        &format!("\\\"verdict\\\":\\\"product_failure\\\",\\\"reason\\\":\\\"{reason}\\\""),
        1,
    )
}

#[test]
fn a_bounded_wait_names_the_check_that_failed_and_why() {
    // GIVEN a project whose check fails with a reason
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &failing("AssertionError: 2 is not 3"), 1, 60),
    );
    let (id, view) = test_box.start_and_edit(&repo);

    // WHEN its author waits for a bounded time
    let (code, refused) = result_json(test_box.bay(&view).args(["merge", "--wait=60"]));

    // THEN the answer names the check, its failed unit and the reason
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");
    let checks = refused["detail"]["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 1, "{refused}");
    assert_eq!(checks[0]["check"], "tests", "{refused}");
    let say = refused["say"].as_str().unwrap();
    assert!(say.contains("(tests)"), "{refused}");
    assert!(say.contains("AssertionError: 2 is not 3"), "{refused}");

    // AND the same request again, which runs nothing, names them too
    let (_, again) = result_json(test_box.bay(&view).args(["merge", "--wait", &id]));
    assert_eq!(again["detail"]["unchanged"], true, "{again}");
    assert_eq!(again["say"], refused["say"], "{again}");
}

#[test]
fn a_conflict_names_the_command_then_the_folder() {
    // GIVEN two changes that edit the same line, the first merged
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let (_, first) = test_box.start_and_edit(&repo);
    let (id, second) = test_box.start_and_edit(&repo);
    std::fs::write(first.join("src/a.rs"), "fn a() { first }\n").unwrap();
    std::fs::remove_file(second.join("src/new.rs")).unwrap();
    std::fs::write(second.join("src/a.rs"), "fn a() { second }\n").unwrap();
    test_box.bay_ok(&first, &["merge", "--wait"]);

    // WHEN the second is merged
    let (_, refused) = result_json(test_box.bay(&second).args(["merge", "--wait"]));

    // THEN it names the command that brings both versions together
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let say = refused["say"].as_str().unwrap();
    assert!(say.contains(&format!("bay start {id}")), "{refused}");

    // AND that command names the folder whose files hold both
    let (_, marked) = result_json(test_box.bay(&repo).args(["start", &id]));
    assert_eq!(marked["reason"], "MERGE_CONFLICT", "{marked}");
    let say = marked["say"].as_str().unwrap();
    assert!(say.contains(second.to_str().unwrap()), "{marked}");
    assert!(say.contains("bay merge"), "{marked}");
}
