//! G1412 (a study of hosted sessions, 2026-12-30): a hosted session works on a branch of the host's
//! naming, and its pull request is made of that branch. `bay merge` sent its commit to the branch
//! the runners merge alone, so the pull request lacked the commit bay merged and stayed open. The
//! whole trip is here: the session, the runner, and `examples/notify/github-status`.
//!
//! Guards to mutate, in `src/cloud.rs`:
//! - `own_branch`: `None` always (the pull request stays open).
//! - `own_branch`: drop the targets or `made_here` (work nobody checked moves a branch others use).
//! - `is_older`: `true` always (a branch with another's newer work is called behind, or to be closed).
//! - `own_branch`: the answer read after its push left out (G1414, a merge in that moment is silent).
//! - `sent`: `behind` not mapped to `still_open` once merged (a push is advised that closes nothing).
//! - `own_branch_there`: `Some` when the branch is not there (a branch nobody asked for).
//! - `sent`: `own_branch` before `push` (a slow push of it takes the time the work needs), or drop a
//!   warning (nobody hears that the pull request shows older work, or is still open).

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
        "[runner]\nmerge_branches = [\"merge/*\"]\n\n[[target]]\nname = \"staging\"\n\n[plugin.notify]\ncommand = \"scripts/github-status team/project\"\n"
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
    let warned = sent["detail"]["warnings"].to_string();
    assert!(!warned.contains("own_branch_behind"), "{sent}");
    assert_ne!(team.there("merge/hosted--one"), "");
}

#[test]
fn a_branch_with_other_work_is_said_and_stops_no_merge() {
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
    let warned = sent["detail"]["warnings"].to_string();
    assert!(warned.contains("holds other work"), "{sent}");
    assert!(!warned.contains("git push"), "{sent}");
    team.test_box
        .bay_ok(&team.repo, &["runner", "run", "--once"]);
    // Merged: that pull request holds work nobody merged, so nobody is told to close it.
    let merged = team.merge(&dir);
    assert_eq!(merged["decision"], "merged", "{merged}");
    assert!(merged["detail"]["warnings"].is_null(), "{merged}");
}

#[test]
fn a_clone_of_one_branch_brings_its_own_branch_along() {
    let team = team();
    let url = format!("file://{}", team.remote.display());
    let clone = ["clone", "-q", "--depth=1", &url, "narrow"];
    team.test_box.git_ok(team.test_box.path(), &clone);
    let dir = team.test_box.path().join("narrow");
    team.git(&dir, &["config", "user.name", "one"]);
    team.git(&dir, &["config", "user.email", "one@example.invalid"]);
    team.git(&dir, &["switch", "-q", "-c", "hosted/one"]);
    team.git(&dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    team.git(&dir, &["push", "-q", "-u", "origin", "hosted/one"]);
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let sent = team.merge(&dir);
    let tip = team.git(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(team.there("hosted/one"), tip, "{sent}");
}

#[test]
fn a_branch_that_ends_in_anothers_commit_is_never_moved() {
    let team = team();
    let dir = team.session("theirs");
    team.git(&dir, &["commit", "-q", "--allow-empty", "-m", "by another"]);
    team.git(&dir, &["push", "-q", "origin", "theirs"]);
    let before = team.there("theirs");
    // The session takes that branch up in a clone of its own.
    let clone = ["clone", "-q", team.remote.to_str().unwrap(), "second"];
    team.test_box.git_ok(team.test_box.path(), &clone);
    let dir = team.test_box.path().join("second");
    team.git(&dir, &["config", "user.name", "two"]);
    team.git(&dir, &["config", "user.email", "two@example.invalid"]);
    team.git(&dir, &["switch", "-q", "theirs"]);
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let sent = team.merge(&dir);
    assert_eq!(team.there("theirs"), before, "{sent}");
    assert_ne!(team.there("merge/theirs"), "");
    let warned = sent["detail"]["warnings"].to_string();
    assert!(warned.contains("git push origin theirs"), "{sent}");
    team.test_box
        .bay_ok(&team.repo, &["runner", "run", "--once"]);
    // Merged since: the runner's answer closed no pull request of that branch.
    let merged = team.merge(&dir);
    assert_eq!(merged["decision"], "merged", "{merged}");
    let warned = merged["detail"]["warnings"].to_string();
    assert!(warned.contains("Close it"), "{merged}");
}

#[test]
fn a_target_is_never_moved_or_advised_even_when_this_clone_made_its_commit() {
    let team = team();
    let dir = team.session("staging");
    team.git(&dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    team.git(&dir, &["push", "-q", "origin", "staging"]);
    let before = team.there("staging");
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let sent = team.merge(&dir);
    assert_eq!(team.there("staging"), before);
    let warned = sent["detail"]["warnings"].to_string();
    assert!(!warned.contains("own_branch_behind"), "{sent}");
}

#[test]
fn a_slow_push_of_the_own_branch_takes_nothing_from_the_work() {
    let team = team();
    let dir = team.session("hosted/one");
    team.git(&dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    team.git(&dir, &["push", "-q", "origin", "hosted/one"]);
    let pushes = team.test_box.path().join("pushes");
    // Git names the pushed ref on the hook's stdin; the own branch alone is slow.
    write_executable(
        &dir.join(".git/hooks/pre-push"),
        &format!(
            "#!/bin/sh\nread -r line; echo \"$line\" >> '{}'\ncase \"$line\" in *refs/heads/hosted/*) exec sleep 60 ;; esac\n",
            pushes.display()
        ),
    );
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let sent = team.merge(&dir);
    let tip = team.git(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(team.there("merge/hosted--one"), tip, "{sent}");
    let warned = sent["detail"]["warnings"].to_string();
    assert!(warned.contains("own_branch_behind"), "{sent}");
    let pushes = std::fs::read_to_string(&pushes).unwrap();
    let first = pushes.lines().next().unwrap();
    assert!(first.contains("refs/heads/merge/hosted--one"), "{pushes}");
}

/// G1414: the runner's answer went out before the own branch had the last commit, so it closed no pull
/// request; the session hears so, whether its late push then arrived (`ends` 0) or not.
fn merged_while_the_own_branch_is_pushed(ends: u8) {
    let team = team();
    let dir = team.session("hosted/one");
    team.git(&dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    team.git(&dir, &["push", "-q", "origin", "hosted/one"]);
    let (begun, merged) = (
        team.test_box.path().join("begun"),
        team.test_box.path().join("merged"),
    );
    write_executable(
        &dir.join(".git/hooks/pre-push"),
        &format!(
            "#!/bin/sh\nread -r line\ncase \"$line\" in *refs/heads/hosted/*) ;; *) exit 0 ;; esac\ntouch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.1; done\nexit {ends}\n",
            begun.display(),
            merged.display()
        ),
    );
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let sent = std::thread::scope(|scope| {
        let sent = scope.spawn(|| team.merge(&dir));
        while !begun.exists() {
            assert!(!sent.is_finished(), "the own branch was not pushed");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        team.test_box
            .bay_ok(&team.repo, &["runner", "run", "--once"]);
        std::fs::write(&merged, "").unwrap();
        sent.join().unwrap()
    });
    assert_eq!(sent["decision"], "merged", "{sent}");
    let warned = sent["detail"]["warnings"].to_string();
    assert!(warned.contains("Close it"), "{sent}");
}

#[test]
fn a_pull_request_the_merge_left_behind_is_told_when_its_branch_came_too_late() {
    merged_while_the_own_branch_is_pushed(0);
}

#[test]
fn a_pull_request_the_merge_left_behind_is_told_when_its_branch_never_came() {
    merged_while_the_own_branch_is_pushed(1);
}
