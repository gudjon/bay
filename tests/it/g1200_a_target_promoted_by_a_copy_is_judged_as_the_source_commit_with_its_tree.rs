//! G1200 (a fleet finding, 2026-12-16: a forge promoted `staging` by rebase pull requests, so no
//! commit of it was on `dev`, and bay named no commit promotable and every copy as drift): a
//! forge's pull request into a target, merged by a rebase or a merge commit, writes a new commit
//! with a source commit's tree. bay's records are keyed by tree, so the new commit is judged at
//! that source commit: its checks, its soak and its hold. A tip with the tree of no source
//! commit is off its source, and its drift is the commits above the newest copy below it.
//!
//! Guards to mutate: in `src/target.rs` `standing_of`, return `source: None` after the line
//! check (the copy and the merge are refused, off the trunk); in `judge`, judge `commit` in
//! place of `judged` (the old copy has soaked, and the refusal names the copy); in `drift`,
//! keep only the count of every commit the source does not reach (the drift counts the copy).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::g254_a_target_moves_only_to_a_checked_commit_on_its_source::{
    STAGING, hosted, push, side_commit, target,
};
use crate::support;

use std::path::Path;

use serde_json::json;
use support::{TestBox, unchecked_files};

/// A commit with `of`'s tree on `parents`, as a forge's promotion writes it: a rebase (on the
/// target's tip) or a merge commit (the target's tip, then `of`).
fn copy_of(test_box: &TestBox, repo: &Path, of: &str, parents: &[&str]) -> String {
    let tree = format!("{of}^{{tree}}");
    let mut args = vec!["commit-tree", tree.as_str()];
    for parent in parents {
        args.extend(["-p", *parent]);
    }
    args.extend(["-m", "promoted by a pull request"]);
    test_box.git_ok(repo, &args)
}

#[test]
fn a_rebase_copy_or_a_merge_commit_is_judged_as_the_trunk_commit_with_its_tree() {
    let hosted = hosted(STAGING);
    let (test_box, repo) = (&hosted.test_box, &hosted.repo);
    let (_, first) = hosted.land("src/first.rs", None);
    hosted.suite(&first, "pass");
    let (accepted, said) = push(test_box, repo, &format!("{first}:refs/heads/staging"));
    assert!(accepted, "{said}");

    // A rebase promotion: a new commit on the target's tip, with the landing's tree.
    let (_, second) = hosted.land("src/second.rs", None);
    hosted.suite(&second, "pass");
    let copy = copy_of(test_box, repo, &second, &[&first]);
    let (accepted, said) = push(test_box, repo, &format!("{copy}:refs/heads/staging"));
    assert!(accepted, "{said}");
    let row = hosted.staging();
    assert_eq!(row["tip"], copy.as_str(), "{row}");
    assert_eq!(row["on_from"], true, "{row}");
    assert_eq!(row["source_commit"], second.as_str(), "{row}");
    assert_eq!(row["drift"]["count"], 0, "{row}");
    assert_eq!(row["lag"], 0, "{row}");
    assert_eq!(row["checks"][0]["state"], "pass", "{row}");
    assert_eq!(row["tip_failures"], json!([]), "{row}");
    assert_eq!(row["promotable"]["at_from"], true, "{row}");

    // The next landing is promotable above the copy, and a merge promotion of it is judged as
    // that landing.
    let (_, third) = hosted.land("src/third.rs", None);
    hosted.suite(&third, "pass");
    let row = hosted.staging();
    assert_eq!(row["lag"], 1, "{row}");
    assert_eq!(row["promotable"]["commit"], third.as_str(), "{row}");
    let merged = copy_of(test_box, repo, &third, &[&copy, &third]);
    let (accepted, said) = push(test_box, repo, &format!("{merged}:refs/heads/staging"));
    assert!(accepted, "{said}");
    assert_eq!(hosted.staging()["source_commit"], third.as_str());

    // A copy of a landing whose check failed is refused, and the refusal names that landing.
    let (_, fourth) = hosted.land("src/fourth.rs", None);
    hosted.suite(&fourth, "product_failure");
    let failed = copy_of(test_box, repo, &fourth, &[&merged]);
    let (accepted, refused) = push(test_box, repo, &format!("{failed}:refs/heads/staging"));
    assert!(!accepted, "{refused}");
    assert!(
        refused.contains(&format!("check suite is product_failure for {fourth}")),
        "{refused}"
    );

    // A commit with a tree no trunk commit has is off the trunk, by line and by tree.
    let hotfix = side_commit(test_box, repo, &merged);
    let (accepted, refused) = push(test_box, repo, &format!("{hotfix}:refs/heads/staging"));
    assert!(!accepted, "{refused}");
    assert!(
        refused.contains("and no commit of that line has its tree"),
        "{refused}"
    );
}

#[test]
fn a_copy_soaks_from_the_trunk_commit_it_has_the_tree_of() {
    let hosted = hosted("main = \"main\"\n\n[[target]]\nname = \"staging\"\nsoak_s = 3600\n");
    let (test_box, repo) = (&hosted.test_box, &hosted.repo);
    let (_, first) = hosted.land("src/first.rs", None);
    // A copy dated long ago: its own time has soaked, the landing it copies has not.
    let (tree, parent) = (format!("{first}^{{tree}}"), format!("{first}^"));
    let out = test_box
        .git(repo)
        .env("GIT_COMMITTER_DATE", "2001-01-01 00:00:00 +0000")
        .args([
            "commit-tree",
            tree.as_str(),
            "-p",
            parent.as_str(),
            "-m",
            "promoted by a pull request",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let copy = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    let (accepted, refused) = push(test_box, repo, &format!("{copy}:refs/heads/staging"));
    assert!(!accepted, "{refused}");
    assert!(
        refused.contains(&format!("{first} has soaked")),
        "{refused}"
    );
}

#[test]
fn on_a_forge_a_hotfix_over_a_copy_is_the_only_drift() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let mut files = unchecked_files();
    files.push((
        ".bay/config.toml".to_owned(),
        "main = \"main\"\n\n[[target]]\nname = \"staging\"\n".to_owned(),
    ));
    let seeded = test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);

    // The forge takes any push: a copy of the trunk's tip, as a pull request's rebase writes it.
    let copy = copy_of(&test_box, &repo, &seeded, &[]);
    let (accepted, said) = push(&test_box, &repo, &format!("{copy}:refs/heads/staging"));
    assert!(accepted, "{said}");
    let row = target(&test_box, &repo, "staging");
    assert_eq!(row["on_from"], true, "{row}");
    assert_eq!(row["source_commit"], seeded.as_str(), "{row}");
    assert_eq!(row["drift"]["count"], 0, "{row}");

    // A hotfix made straight on the target over the copy is its one drift, on the trunk commit
    // the copy has the tree of.
    let hotfix = side_commit(&test_box, &repo, &copy);
    let (accepted, said) = push(&test_box, &repo, &format!("{hotfix}:refs/heads/staging"));
    assert!(accepted, "{said}");
    let row = target(&test_box, &repo, "staging");
    assert_eq!(row["on_from"], false, "{row}");
    assert_eq!(row["source_commit"], serde_json::Value::Null, "{row}");
    assert_eq!(row["drift"]["count"], 1, "{row}");
    assert_eq!(row["drift"]["commits"], json!([hotfix]), "{row}");
    assert_eq!(row["drift"]["on"], seeded.as_str(), "{row}");
    assert_eq!(row["tip_failures"][0]["rule"], "not_on_from", "{row}");
    assert_eq!(
        row["promotable"]["blocked_by"][0]["rule"], "not_fast_forward",
        "{row}"
    );
}
