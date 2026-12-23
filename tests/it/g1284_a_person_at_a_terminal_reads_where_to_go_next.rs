//! The one sentence a terminal prints is enough to take the next step.
//!
//! A terminal prints a result's sentence and its change, no other field. `bay start` said "make
//! your edits in the folder shown, then save them" and showed no folder and no command, and a
//! command in a project without bay said "set it up" and not how.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/result.rs` `in_folder`: return `said` as it is (the start names no folder).
//! - `src/result.rs` `ConfigMissing`: drop the address (the refusal names no way to set bay up).

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

#[test]
fn a_start_names_the_folder_and_the_command_that_ends_it() {
    // GIVEN a project that merges with bay
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );

    // WHEN a change starts, and again when it is picked up
    let (_, started) = result_json(test_box.bay(&repo).args(["start", "x", "--paths", "src"]));
    let view = started["detail"]["view"].as_str().unwrap();
    let id = started["change"].as_str().unwrap();
    let (_, again) = result_json(test_box.bay(&repo).args(["start", id]));

    // THEN the sentence itself holds the folder and the command
    for result in [&started, &again] {
        let say = result["say"].as_str().unwrap();
        assert!(say.contains(view), "{result}");
        assert!(say.contains("run bay merge"), "{result}");
        assert!(!say.contains("folder shown"), "{result}");
    }
}

#[test]
fn a_project_without_bay_is_told_where_the_setup_is() {
    // GIVEN a project whose main holds no bay files
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_trunk(&repo, &[("src/a.rs", "fn a() {}\n")]);
    test_box.git_ok(&repo, &["rm", "-r", "-q", ".bay"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "no bay files"]);
    test_box.git_ok(&repo, &["push", "-q", "origin", "HEAD:main"]);

    // WHEN a change is started there
    let (_, refused) = result_json(test_box.bay(&repo).args(["start", "x", "--paths", "src"]));

    // THEN the refusal names the page that sets bay up
    assert_eq!(refused["reason"], "CONFIG_MISSING", "{refused}");
    let say = refused["say"].as_str().unwrap();
    assert!(say.contains("getbay.io/docs/quickstart"), "{refused}");
}
