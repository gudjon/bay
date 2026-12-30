//! G1389 (seen 2026-12-29: a branch whose check failed was pushed again with the fix, and
//! `bay merge --from <branch>` answered the old refusal, as its change kept the old draft). A
//! merge of a branch whose live change took in an older tip takes the new tip in, with the paths
//! it changes now, in the same change.
//!
//! Guards to mutate: `src/start.rs` `newer_tip`, give `adopted` back at once (the fix never
//! merges); `older_view`, `Ok(false)` for a person (an older push merges as the newest), or no look
//! at the draft the view held (an edit put back is dropped); `src/publish.rs` `submit`, no
//! `set_draft` (a view whose edit was submitted is taken for an edit still).

#![cfg(unix)]

use std::path::{Path, PathBuf};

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

/// One author's two machines on a repository whose check passes, and the branch `outside`.
pub(crate) struct Machines {
    pub(crate) test_box: TestBox,
    pub(crate) first: PathBuf,
    pub(crate) second: PathBuf,
    pub(crate) remote: PathBuf,
}

impl Machines {
    pub(crate) fn new() -> Self {
        Self::checked_by("true")
    }

    /// As [`Machines::new`], with the shell lines `before` run first in the check.
    pub(crate) fn checked_by(before: &str) -> Self {
        let test_box = TestBox::new();
        let first = test_box.repo_any("repo");
        let remote = test_box.path().join("repo-remote.git");
        let files = check_files(before, &passing_result(1), 1, 60);
        test_box.seed_with_check(&first, &[("src/a.rs", "main\n")], &files);
        test_box.git_ok(&first, &["branch", "-q", "outside"]);
        let second = test_box.clone_of(&remote, "second");
        Self {
            test_box,
            first,
            second,
            remote,
        }
    }

    pub(crate) fn push(&self, text: &str) {
        let git = |args: &[&str]| self.test_box.git_ok(&self.first, args);
        git(&["switch", "-q", "outside"]);
        std::fs::write(self.first.join("src/a.rs"), text).unwrap();
        git(&["commit", "-q", "-a", "-m", "outside"]);
        git(&["push", "-q", "origin", "outside"]);
        git(&["switch", "-q", "main"]);
        self.test_box
            .git_ok(&self.second, &["fetch", "-q", "origin"]);
    }

    /// Submits the branch from `machine`, and gives the change.
    pub(crate) fn submit(&self, machine: &Path) -> String {
        let args = ["merge", "--from", "origin/outside"];
        let (_, queued) = result_json(self.test_box.bay(machine).args(args));
        assert_eq!(queued["decision"], "queued", "{queued}");
        queued["change"].as_str().unwrap().to_owned()
    }

    /// Writes `text` in the view `machine` has of `change`.
    pub(crate) fn edit(&self, machine: &Path, change: &str, text: &str) {
        let status = self.test_box.bay_ok(machine, &["status", change]);
        let view = status["detail"]["leftovers"][0]["view"]
            .as_str()
            .unwrap_or_else(|| panic!("{status}"));
        std::fs::write(Path::new(view).join("src/a.rs"), text).unwrap();
    }

    pub(crate) fn push_main(&self, text: &str) {
        std::fs::write(self.first.join("src/b.rs"), text).unwrap();
        for args in [
            &["add", "src/b.rs"][..],
            &["commit", "-q", "-m", "main moves"],
            &["push", "-q", "origin", "main"],
        ] {
            self.test_box.git_ok(&self.first, args);
        }
    }

    /// Merges the branch from the first machine: the text on main then.
    pub(crate) fn merge(&self) -> String {
        let args = ["merge", "--from", "origin/outside", "--wait"];
        let (code, merged) = result_json(self.test_box.bay(&self.first).args(args));
        assert_eq!(code, 0, "{merged}");
        self.test_box
            .git_bare(&self.remote, &["show", "main:src/a.rs"])
    }
}

#[test]
fn a_machine_with_an_older_push_in_its_view_merges_the_newest_one() {
    let team = Machines::new();

    // GIVEN a machine that took a push in, and the next push, taken in on another one
    team.push("old\n");
    let change = team.submit(&team.first);
    team.push("new\n");
    assert_eq!(team.submit(&team.second), change);

    // WHEN the author merges the branch on the first machine
    // THEN the newest push merges
    assert_eq!(team.merge(), "new");
}

#[test]
fn a_machine_whose_own_edit_was_submitted_before_the_newest_push_merges_that_push() {
    // GIVEN a machine whose edit of an older push was submitted, with a message or without one
    for message in [None, Some("my words")] {
        let team = Machines::new();
        team.push("old\n");
        let change = team.submit(&team.first);
        team.edit(&team.first, &change, "old, edited\n");
        let mut args = vec!["merge", change.as_str()];
        args.extend(message.iter().flat_map(|text| ["--message", *text]));
        let (_, queued) = result_json(team.test_box.bay(&team.first).args(&args));
        assert_eq!(queued["decision"], "queued", "{queued}");

        // WHEN the next push is taken in on another one, and the author merges on the first
        team.push("new\n");
        team.submit(&team.second);

        // THEN the newest push merges
        assert_eq!(team.merge(), "new", "{message:?}");
    }
}

#[test]
fn an_edit_of_the_same_push_made_on_another_machine_merges() {
    let team = Machines::new();

    // GIVEN a push two machines took in, main moved since, and an edit submitted on the second
    team.push("pushed\n");
    let change = team.submit(&team.first);
    team.push_main("newer main\n");
    team.submit(&team.second);
    team.test_box.bay_ok(&team.second, &["start", &change]);
    team.edit(&team.second, &change, "pushed, edited\n");
    team.submit(&team.second);

    // WHEN the author merges the branch on the first machine
    // THEN the edit merges, on the newer main
    assert_eq!(team.merge(), "pushed, edited");
    let main = &["show", "main:src/b.rs"];
    assert_eq!(team.test_box.git_bare(&team.remote, main), "newer main");
}

#[test]
fn an_edit_made_on_another_machine_after_the_newest_push_merges_too() {
    let team = Machines::new();

    // GIVEN a machine that took a push in, and the next push, taken in and edited on another one
    team.push("old\n");
    let change = team.submit(&team.first);
    team.push("new\n");
    team.submit(&team.second);
    team.edit(&team.second, &change, "new, edited\n");
    team.submit(&team.second);

    // WHEN the author merges the branch on the first machine
    // THEN the edit merges
    assert_eq!(team.merge(), "new, edited");
}

#[test]
fn an_author_who_goes_back_to_an_earlier_edit_merges_that_edit() {
    // GIVEN a branch taken in, with an edit submitted, then another
    // WHEN the author puts the first edit back, or the branch's own text, and merges
    // THEN that text merges
    for back in ["first edit", "pushed"] {
        let team = Machines::new();
        team.push("pushed\n");
        let change = team.submit(&team.first);
        for text in ["first edit\n", "second edit\n"] {
            team.edit(&team.first, &change, text);
            team.submit(&team.first);
        }
        team.edit(&team.first, &change, &format!("{back}\n"));
        assert_eq!(team.merge(), back);
    }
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
