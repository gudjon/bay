//! G1389 (seen 2026-12-29: a branch whose check failed was pushed again with the fix, and
//! `bay merge --from <branch>` answered the old refusal, as its change kept the old draft). A
//! merge of a branch whose live change took in an older tip takes the new tip in, with the paths
//! it changes now, in the same change.
//!
//! Guard to mutate: `src/start.rs` `newer_tip`, give `adopted` back at once (the fix never merges).

#![cfg(unix)]

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

#[test]
fn a_refused_branch_pushed_again_with_the_fix_merges_in_the_same_change() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let failed = passing_result(1).replace("pass", "product_failure");
    let before = format!("if grep -q broken src/a.rs; then\n{failed}\nexit 0\nfi");
    let files = check_files(&before, &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "one\n")], &files);
    let push = |files: &[(&str, &str)]| {
        test_box.git_ok(&repo, &["switch", "-q", "outside"]);
        for (path, text) in files {
            std::fs::write(repo.join(path), text).unwrap();
        }
        test_box.git_ok(&repo, &["add", "--all"]);
        test_box.git_ok(&repo, &["commit", "-q", "-m", "outside"]);
        test_box.git_ok(&repo, &["push", "-q", "origin", "outside"]);
        test_box.git_ok(&repo, &["switch", "-q", "main"]);
    };
    let merge = || {
        result_json(
            test_box
                .bay(&repo)
                .args(["merge", "--from", "outside", "--wait"]),
        )
    };

    // GIVEN a branch the check refused
    test_box.git_ok(&repo, &["branch", "-q", "outside"]);
    push(&[("src/a.rs", "broken\n")]);
    let (_, refused) = merge();
    assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");

    // WHEN its fix is pushed to the same branch, with a file more, and it is merged again
    push(&[("src/a.rs", "mended\n"), ("README.md", "words\n")]);
    let (code, merged) = merge();

    // THEN the same change merges the branch's new tip
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");
    assert_eq!(merged["change"], refused["change"], "{merged}");
    let on_main = |path: &str| test_box.git_bare(&remote, &["show", &format!("main:{path}")]);
    assert_eq!(on_main("src/a.rs"), "mended");
    assert_eq!(on_main("README.md"), "words");
}
