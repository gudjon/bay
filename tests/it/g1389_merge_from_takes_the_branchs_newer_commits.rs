//! G1389 (seen 2026-12-29: a branch whose check failed was pushed again with the fix, and
//! `bay merge --from <branch>` answered the old refusal, as its change kept the old draft). A
//! merge of a branch whose live change took in an older tip takes the new tip in, with the paths
//! it changes now, in the same change.
//!
//! Guards to mutate: `src/start.rs` `newer_tip`, give `adopted` back at once (the fix never
//! merges); `older_view`, drop `earlier.iter().any(holds)` (an older push merges as the newest), or
//! say `true` there (an edit in the view is dropped).

#![cfg(unix)]

use std::path::Path;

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

#[test]
fn a_machine_with_an_older_push_in_its_view_merges_the_newest_one() {
    let test_box = TestBox::new();
    let first = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let failed = passing_result(1).replace("pass", "product_failure");
    let before = format!("if grep -q broken src/a.rs; then\n{failed}\nexit 0\nfi");
    let files = check_files(&before, &passing_result(1), 1, 60);
    test_box.seed_with_check(&first, &[("src/a.rs", "one\n")], &files);
    let second = test_box.clone_of(&remote, "second");
    let push = |text: &str| {
        test_box.git_ok(&first, &["switch", "-q", "outside"]);
        std::fs::write(first.join("src/a.rs"), text).unwrap();
        test_box.git_ok(&first, &["commit", "-q", "-a", "-m", "outside"]);
        test_box.git_ok(&first, &["push", "-q", "origin", "outside"]);
        test_box.git_ok(&first, &["switch", "-q", "main"]);
    };
    let merge = |machine: &Path, more: &[&str]| {
        let mut merge = test_box.bay(machine);
        result_json(merge.args(["merge", "--from", "origin/outside"]).args(more))
    };

    // GIVEN a machine whose view holds a push that was refused
    test_box.git_ok(&first, &["branch", "-q", "outside"]);
    push("broken\n");
    let (_, refused) = merge(&first, &["--wait"]);
    assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");

    // AND the mended push, which its author submitted from another machine
    push("mended\n");
    test_box.git_ok(&second, &["fetch", "-q", "origin"]);
    let (_, queued) = merge(&second, &[]);
    assert_eq!(queued["change"], refused["change"], "{queued}");

    // WHEN the author merges the branch on the first machine
    let (code, merged) = merge(&first, &["--wait"]);

    // THEN the mended files merge
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["change"], refused["change"], "{merged}");
    let on_main = test_box.git_bare(&remote, &["show", "main:src/a.rs"]);
    assert_eq!(on_main, "mended");
}

#[test]
fn an_edit_in_the_view_of_a_merged_branch_is_submitted_with_it() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let failed = passing_result(1).replace("pass", "product_failure");
    let before = format!("if grep -q broken src/a.rs; then\n{failed}\nexit 0\nfi");
    let files = check_files(&before, &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "one\n")], &files);
    let merge = || {
        result_json(
            test_box
                .bay(&repo)
                .args(["merge", "--from", "outside", "--wait"]),
        )
    };

    // GIVEN a branch the check refused
    test_box.git_ok(&repo, &["switch", "-q", "-c", "outside"]);
    std::fs::write(repo.join("src/a.rs"), "broken\n").unwrap();
    test_box.git_ok(&repo, &["commit", "-q", "-a", "-m", "outside"]);
    test_box.git_ok(&repo, &["switch", "-q", "main"]);
    let (_, refused) = merge();
    assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");

    // WHEN its author mends it in the view, and merges the same branch again
    let id = refused["change"].as_str().unwrap();
    let status = test_box.bay_ok(&repo, &["status", id]);
    let view = status["detail"]["leftovers"][0]["view"]
        .as_str()
        .unwrap_or_else(|| panic!("{status}"));
    std::fs::write(Path::new(view).join("src/a.rs"), "mended here\n").unwrap();
    let (code, merged) = merge();

    // THEN the edit merges
    assert_eq!(code, 0, "{merged}");
    let on_main = test_box.git_bare(&remote, &["show", "main:src/a.rs"]);
    assert_eq!(on_main, "mended here");
}
