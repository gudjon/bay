//! G1412 (a study of hosted sessions, 2026-12-30): a hosted session works on a branch of the host's
//! naming, and its pull request is made of that branch. `bay merge` sent its commit to the branch
//! the runners merge alone, so the pull request lacked the commit bay merged and stayed open. The
//! whole trip is here: the session, the runner, and `examples/notify/github-status`.
//!
//! Guards to mutate, in `src/cloud.rs`:
//! - `own_branch`: `None` always (the pull request stays open).
//! - `own_branch`: push when the branch is not there (a branch nobody asked for).
//! - `sent`: drop the warning (nobody hears that the pull request shows older work).

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::support;

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json, write_executable};

const PLUGIN: &str = include_str!("../../examples/notify/github-status");

struct Team {
    test_box: TestBox,
    repo: PathBuf,
    remote: PathBuf,
    /// Each call of the stand-in for GitHub's own command.
    calls: PathBuf,
}

/// A main whose runner merges `merge/*` and tells the example adapter, and a stand-in for `gh` that
/// knows one open pull request, number 7, of the branch `hosted/one` as the remote has it.
fn team() -> Team {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let calls = test_box.path().join("calls");
    std::fs::create_dir_all(test_box.local_bin()).unwrap();
    std::fs::create_dir_all(repo.join("scripts")).unwrap();
    write_executable(
        &test_box.local_bin().join("gh"),
        &format!(
            "#!/bin/sh\necho \"$*\" >> '{calls}'\ncase \"$*\" in */pulls)\n\
             head=$(git --git-dir='{remote}' rev-parse refs/heads/hosted/one)\n\
             echo '[{{\"number\": 7, \"state\": \"open\", \"head\": {{\"sha\": \"'$head'\"}}, \"base\": {{\"ref\": \"main\"}}}}]' ;;\nesac\n",
            calls = calls.display(),
            remote = remote.display(),
        ),
    );
    write_executable(&repo.join("scripts/github-status"), PLUGIN);
    let mut files = check_files("", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\nmerge_branches = [\"merge/*\"]\n\n[plugin.notify]\ncommand = \"scripts/github-status team/project\"\n"
            .to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "one\n")], &files);
    Team {
        test_box,
        repo,
        remote,
        calls,
    }
}

impl Team {
    /// A hosted session's clone on `branch`.
    fn session(&self, branch: &str) -> PathBuf {
        let clone = ["clone", "-q", self.remote.to_str().unwrap(), "session"];
        self.test_box.git_ok(self.test_box.path(), &clone);
        let dir = self.test_box.path().join("session");
        self.git(&dir, &["switch", "-q", "-c", branch, "origin/main"]);
        self.git(&dir, &["config", "user.name", "one"]);
        self.git(&dir, &["config", "user.email", "one@example.invalid"]);
        dir
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        self.test_box.git_ok(dir, args).trim().to_owned()
    }

    fn merge(&self, dir: &Path) -> Value {
        let mut bay = self.test_box.bay(dir);
        let args = ["merge", "-m", "b: two", "--wait=0"];
        result_json(bay.env("BAY_CLOUD", "1").args(args)).1
    }

    /// The commit `branch` has on the remote, empty without one.
    fn there(&self, branch: &str) -> String {
        let name = format!("refs/heads/{branch}");
        let read = ["for-each-ref", "--format=%(objectname)", &name];
        self.test_box
            .git_bare(&self.remote, &read)
            .trim()
            .to_owned()
    }
}

#[test]
fn the_pull_request_of_a_merged_session_is_closed() {
    let team = team();
    let dir = team.session("hosted/one");
    std::fs::write(dir.join("src/b.rs"), "one\n").unwrap();
    team.git(&dir, &["add", "--all"]);
    team.git(&dir, &["commit", "-q", "-m", "b"]);
    // The session opened its pull request, then worked on.
    team.git(&dir, &["push", "-q", "origin", "hosted/one"]);
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let sent = team.merge(&dir);
    assert!(sent["detail"]["branch"] == "merge/hosted--one", "{sent}");
    let tip = team.git(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(team.there("hosted/one"), tip);
    team.test_box
        .bay_ok(&team.repo, &["runner", "run", "--once"]);
    let calls = std::fs::read_to_string(&team.calls).unwrap();
    assert!(calls.contains("pulls/7 -f state=closed"), "{calls}");
}

#[test]
fn a_branch_the_session_never_sent_stays_its_own() {
    let team = team();
    let dir = team.session("hosted/one");
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let sent = team.merge(&dir);
    assert_eq!(sent["decision"], "queued", "{sent}");
    assert_eq!(team.there("hosted/one"), "");
    assert_ne!(team.there("merge/hosted--one"), "");
}

#[test]
fn a_branch_that_cannot_follow_is_said_and_stops_no_merge() {
    let team = team();
    let dir = team.session("hosted/one");
    team.git(&dir, &["commit", "-q", "--allow-empty", "-m", "elsewhere"]);
    team.git(&dir, &["push", "-q", "origin", "hosted/one"]);
    let theirs = team.there("hosted/one");
    team.git(&dir, &["switch", "-q", "-C", "hosted/one", "origin/main"]);
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let sent = team.merge(&dir);
    assert_eq!(sent["decision"], "queued", "{sent}");
    assert_eq!(team.there("hosted/one"), theirs, "never forced");
    let warnings = sent["detail"]["warnings"].as_array().unwrap();
    let behind = |warning: &&Value| warning["code"] == "own_branch_behind";
    let warned = warnings.iter().find(behind);
    assert_eq!(warned.unwrap()["branch"], "hosted/one", "{sent}");
    assert_ne!(team.there("merge/hosted--one"), "");
}
