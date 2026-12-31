//! G1411 (a person asked, 2026-12-30: an agent in a hosted session had to know a page of Git
//! commands to use bay): with `BAY_CLOUD=1`, `bay merge` pushes the session's work to a branch the
//! runners merge, waits, and gives the runner's answer as its own; `bay status` reads it again.
//! The remote here refuses such a session every push but a branch's, as a hosted one's does.
//!
//! Guards to mutate:
//! - `src/main.rs` `in_cloud`: `None` always (the first push of bay's own refs is refused).
//! - `src/cloud.rs` `answer`: drop the filter on the commit (work pushed after a merge or a refusal
//!   hears the old answer), or `listed`'s compare of the whole name.
//! - `src/cloud.rs` `open`: `here` always (a branch no runner merges waits for ever), or no compare
//!   with main (work on main is pushed under main's name).
//! - `src/cloud.rs` `merged`: drop the check of the edits (work in no commit is left out unsaid), or
//!   the first `answer` (a refused commit waits for a second answer that never comes).
//! - `src/cloud.rs` `unanswered`: `none` always `None` (nobody hears that no runner is alive).
//! - `src/cloud.rs` `push`: drop the refusal (a branch another session moved is told as a fault).
//! - `src/cloud.rs` `runner_gone`: `presence::fetch` for `fleet::fetch` (a live runner reads as none).
//! - `src/cloud.rs` `left_behind`: `false` always (work sent before a fresh clone is "all merged").
//! - `src/cloud.rs` `merged`: drop the `unsettled` stop (conflict marks merge), or `merging` (a merge
//!   settled to this side is left out unsaid).
//! - `src/cloud.rs` `told`: drop `of_bays_own` (a session is told to fix what bay broke).
//! - `src/cloud.rs` `name_main`: return at once (a clone of one branch cannot find main).

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::support;

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json, write_executable};

struct Team {
    test_box: TestBox,
    repo: PathBuf,
    remote: PathBuf,
}

/// A main whose check refuses the word `broken` and whose `.bay/config.toml` is `config`, on a
/// remote that takes nothing but branches from a session with `BAY_CLOUD=1`.
fn team(config: &str) -> Team {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let failed = passing_result(1).replace(
        "\\\"verdict\\\":\\\"pass\\\"",
        "\\\"verdict\\\":\\\"product_failure\\\",\\\"reason\\\":\\\"src/c.rs is broken\\\"",
    );
    let before = format!("if grep -rq broken src; then\n{failed}\nexit 0\nfi");
    let mut files = check_files(&before, &passing_result(1), 1, 60);
    files.push((".bay/config.toml".to_owned(), config.to_owned()));
    test_box.seed_with_check(&repo, &[("src/a.rs", "one\n")], &files);
    write_executable(
        &remote.join("hooks/update"),
        "#!/bin/sh\n[ \"$BAY_CLOUD\" = 1 ] || exit 0\ncase \"$3\" in *[1-9a-f]*) ;; *) exit 1 ;; esac\n\
         case \"$1\" in refs/heads/*) ;; *) echo only branches >&2; exit 1 ;; esac\n",
    );
    Team {
        test_box,
        repo,
        remote,
    }
}

const MERGES: &str = "[runner]\nmerge_branches = [\"merge/*\"]\n";

impl Team {
    /// A hosted session's clone, its work on `branch`, made from main as it is now.
    fn session(&self, name: &str, branch: &str) -> PathBuf {
        let clone = ["clone", "-q", self.remote.to_str().unwrap(), name];
        self.test_box.git_ok(self.test_box.path(), &clone);
        let dir = self.test_box.path().join(name);
        self.test_box
            .git_ok(&dir, &["switch", "-q", "-c", branch, "origin/main"]);
        for (key, value) in [("user.name", "one"), ("user.email", "one@example.invalid")] {
            self.test_box.git_ok(&dir, &["config", key, value]);
        }
        dir
    }

    /// `bay` as the hosted session runs it.
    fn cloud(&self, dir: &Path, args: &[&str]) -> (i32, Value) {
        let mut bay = self.test_box.bay(dir);
        result_json(bay.env("BAY_CLOUD", "1").args(args))
    }

    fn pass(&self) {
        self.test_box
            .bay_ok(&self.repo, &["runner", "run", "--once"]);
    }

    /// Writes the refusal `more` of `branch` at `tip`, as a runner's answer.
    fn refuse(&self, branch: &str, tip: &str, more: &Value) {
        let mut answer = serde_json::json!({"branch": branch, "commit": tip, "state": "refused",
            "say": "It did not merge.", "next": "ask", "schema": "bay.branch/1", "by": "runner"});
        for (key, value) in more.as_object().unwrap() {
            answer[key] = value.clone();
        }
        let file = self.test_box.path().join("answer.json");
        std::fs::write(&file, answer.to_string()).unwrap();
        let git = |args: &[&str]| self.test_box.git_ok(&self.repo, args).trim().to_owned();
        let blob = git(&["hash-object", "-w", file.to_str().unwrap()]);
        let entry = format!("100644,{blob},answer.json");
        git(&["update-index", "--add", "--cacheinfo", &entry]);
        let tree = git(&["write-tree"]);
        git(&["update-index", "--force-remove", "answer.json"]);
        let commit = git(&["commit-tree", &tree, "-m", "answer"]);
        let to = format!("+{commit}:refs/bay/branch/{branch}");
        git(&["push", "-q", "origin", &to]);
    }

    fn on_main(&self, path: &str) -> bool {
        let shown = ["ls-tree", "-r", "--name-only", "main"];
        self.test_box
            .git_bare(&self.remote, &shown)
            .lines()
            .any(|line| line == path)
    }
}

#[test]
fn one_command_merges_the_work_of_a_session_that_may_push_only_branches() {
    let team = team(MERGES);
    // A branch of the host's own naming, which no runner merges under that name.
    let dir = team.session("one", "hosted/task-1");
    // Another branch whose name only ends in this one's says nothing of it.
    let other = "HEAD:refs/heads/refs/heads/merge/hosted--task-1";
    team.test_box.git_ok(&dir, &["push", "-q", "origin", other]);
    let (_, status) = team.cloud(&dir, &["status"]);
    assert_eq!(status["detail"]["work_sent"], "no", "{status}");
    // Git would take the first push of this one for a push to it.
    let gone = &other["HEAD".len()..];
    team.test_box.git_ok(&dir, &["push", "-q", "origin", gone]);
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    // Edits in no commit are never left out unsaid.
    let (code, refused) = team.cloud(&dir, &["merge", "--wait=0"]);
    assert_eq!((code, &refused["reason"]), (10, &"CLOUD_REFUSED".into()));
    // WHEN no runner is alive, THEN the wait ends with that said, and the work sent.
    let (code, sent) = team.cloud(&dir, &["merge", "-m", "b: two", "--wait=0"]);
    assert_eq!((code, &sent["decision"]), (0, &"queued".into()), "{sent}");
    let said = sent["say"].as_str().unwrap();
    assert!(said.contains("no runner works on this project"), "{sent}");
    let warned = &sent["detail"]["warnings"][0]["code"];
    assert_eq!(warned, "no_live_runner", "{sent}");
    assert_eq!(sent["detail"]["branch"], "merge/hosted--task-1", "{sent}");
    team.pass();
    // THEN the same command, asked again, gives the answer, and so does a read.
    let (code, merged) = team.cloud(&dir, &["merge"]);
    assert_eq!(
        (code, &merged["decision"]),
        (0, &"merged".into()),
        "{merged}"
    );
    assert!(merged["detail"]["merged"].is_string(), "{merged}");
    assert!(team.on_main("src/b.rs"));
    let (_, status) = team.cloud(&dir, &["status"]);
    assert_eq!(status["detail"]["state"], "merged", "{status}");
    // A commit after it is new work, which nobody answered.
    std::fs::write(dir.join("src/d.rs"), "four\n").unwrap();
    let (_, sent) = team.cloud(&dir, &["merge", "-m", "d", "--wait=0"]);
    assert_eq!(sent["decision"], "queued", "{sent}");
}

#[test]
fn the_command_waits_for_the_runners_answer() {
    let team = team(MERGES);
    let dir = team.session("one", "merge/one");
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let mut bay = team.test_box.bay_process(&dir);
    bay.env("BAY_CLOUD", "1");
    bay.args(["--json", "merge", "-m", "b", "--wait=300"]);
    let mut child = bay.stdout(std::process::Stdio::piped()).spawn().unwrap();
    let pushed = ["for-each-ref", "refs/heads/merge/one"];
    while team.test_box.git_bare(&team.remote, &pushed).is_empty() {
        if child.try_wait().unwrap().is_some() {
            let output = child.wait_with_output().unwrap();
            panic!("no push: {}", String::from_utf8_lossy(&output.stdout));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    team.pass();
    let output = child.wait_with_output().unwrap();
    let merged: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(merged["decision"], "merged", "{merged}");
}

#[test]
fn a_refusal_names_what_failed_and_the_fix_merges() {
    let team = team(MERGES);
    let dir = team.session("one", "merge/one");
    std::fs::write(dir.join("src/c.rs"), "broken\n").unwrap();
    team.cloud(&dir, &["merge", "-m", "c", "--wait=0"]);
    team.pass();
    for _ in 0..2 {
        let (code, refused) = team.cloud(&dir, &["merge", "--wait=0"]);
        assert_eq!(
            (code, &refused["reason"]),
            (10, &"CHECK_FAILED".into()),
            "{refused}"
        );
        let failed = refused["detail"]["failed"].to_string();
        assert!(failed.contains("src/c.rs is broken"), "{refused}");
        let next = refused["next_step"].as_str().unwrap();
        assert!(next.contains("bay merge -m"), "{refused}");
    }
    std::fs::write(dir.join("src/c.rs"), "whole\n").unwrap();
    let (_, sent) = team.cloud(&dir, &["merge", "-m", "c again", "--wait=0"]);
    assert_eq!(sent["decision"], "queued", "{sent}");
    team.pass();
    let (_, merged) = team.cloud(&dir, &["merge"]);
    assert_eq!(merged["decision"], "merged", "{merged}");
}

#[test]
fn a_conflict_names_its_files_and_the_commands_that_settle_it() {
    let team = team(MERGES);
    let (one, two) = (
        team.session("one", "merge/one"),
        team.session("two", "merge/two"),
    );
    for (dir, text) in [(&one, "mine\n"), (&two, "theirs\n")] {
        std::fs::write(dir.join("src/a.rs"), text).unwrap();
        team.cloud(dir, &["merge", "-m", "a", "--wait=0"]);
        team.pass();
    }
    let (code, refused) = team.cloud(&two, &["merge", "--wait=0"]);
    assert_eq!((code, &refused["reason"]), (10, &"MERGE_CONFLICT".into()));
    assert_eq!(refused["detail"]["conflicts"][0], "src/a.rs", "{refused}");
    let next = refused["next_step"].as_str().unwrap();
    assert!(
        next.contains("git fetch origin main && git merge FETCH_HEAD"),
        "{refused}"
    );
}

#[test]
fn what_such_a_session_cannot_do_is_said_before_anything_is_done() {
    let team = team(MERGES);
    let dir = team.session("one", "merge/one");
    let asked: [&[&str]; 9] = [
        &["prune"],
        &["live", "push"],
        &[
            "evidence",
            "record",
            "--kind=review",
            "--verdict=pass",
            "--commit=HEAD",
        ],
        &["start", "b", "--paths", "src"],
        &["save", "b"],
        &["talk", "somebody", "a word", "--urgent"],
        &["runner", "run", "--once"],
        &["merge", "abcd2345"],
        &["merge", "--from=merge/one"],
    ];
    for args in asked {
        let (code, refused) = team.cloud(&dir, args);
        assert_eq!(
            (code, &refused["reason"]),
            (10, &"CLOUD_REFUSED".into()),
            "{refused}"
        );
    }
    // Work on main itself has no branch to go by, and none with nothing new is pushed.
    let (code, empty) = team.cloud(&dir, &["merge"]);
    assert_eq!((code, &empty["state"]), (0, &"no_effect".into()), "{empty}");
    team.test_box.git_ok(&dir, &["switch", "-q", "main"]);
    let (code, refused) = team.cloud(&dir, &["merge"]);
    assert_eq!((code, &refused["reason"]), (10, &"CLOUD_REFUSED".into()));
    let heads = ["for-each-ref", "--format=%(refname)", "refs/heads/"];
    let heads = team.test_box.git_bare(&team.remote, &heads);
    assert_eq!(heads.trim(), "refs/heads/main");
}

#[test]
fn a_branch_another_session_moved_and_a_main_that_merges_none_are_said_plainly() {
    let team = team(MERGES);
    for name in ["one", "two"] {
        let dir = team.session(name, "merge/same");
        std::fs::write(dir.join(format!("src/{name}.rs")), "x\n").unwrap();
        let (code, result) = team.cloud(&dir, &["merge", "-m", name, "--wait=0"]);
        let next = result["next_step"].as_str().unwrap_or_default();
        assert_eq!(code == 10, name == "two", "{result}");
        assert_eq!(next.contains("git merge FETCH_HEAD"), name == "two");
    }
    let none = self::team("[runner]\nlease_s = 300\n");
    let dir = none.session("one", "merge/one");
    let (code, refused) = none.cloud(&dir, &["merge"]);
    assert_eq!((code, &refused["reason"]), (10, &"CLOUD_REFUSED".into()));
    let next = refused["next_step"].as_str().unwrap();
    assert!(next.contains("merge_branches"), "{refused}");
}

#[test]
fn work_sent_before_a_fresh_clone_is_named_and_a_live_runner_is_seen() {
    let team = team(MERGES);
    team.pass();
    let dir = team.session("one", "hosted/task");
    std::fs::write(dir.join("src/c.rs"), "broken\n").unwrap();
    // WHEN a runner passed a moment ago, THEN a fresh clone says it is sent, not that none works.
    let (_, sent) = team.cloud(&dir, &["merge", "-m", "c", "--wait=0"]);
    assert_eq!(sent["detail"]["work_sent"], "unanswered", "{sent}");
    team.pass();
    // The machine starts again: a clone in which the branch is at main.
    let again = team.session("again", "hosted/task");
    let (_, status) = team.cloud(&again, &["status"]);
    assert_eq!(status["detail"]["work_sent"], "not_here", "{status}");
    let (code, refused) = team.cloud(&again, &["merge"]);
    assert_eq!((code, &refused["reason"]), (10, &"CLOUD_REFUSED".into()));
    let next = refused["next_step"].as_str().unwrap();
    assert!(next.contains("git merge FETCH_HEAD"), "{refused}");
    let fetch = ["fetch", "-q", "origin", "merge/hosted--task"];
    team.test_box.git_ok(&again, &fetch);
    let merge = ["merge", "-q", "FETCH_HEAD"];
    team.test_box.git_ok(&again, &merge);
    let (_, refused) = team.cloud(&again, &["merge"]);
    assert_eq!(refused["reason"], "CHECK_FAILED", "{refused}");
}

#[test]
fn a_merge_that_is_not_settled_is_never_sent() {
    let team = team(MERGES);
    let dir = team.session("one", "merge/one");
    let git = |args: &[&str]| team.test_box.git_ok(&dir, args);
    std::fs::write(dir.join("src/a.rs"), "mine\n").unwrap();
    git(&["commit", "-qam", "mine"]);
    git(&["switch", "-q", "-c", "theirs", "origin/main"]);
    std::fs::write(dir.join("src/a.rs"), "theirs\n").unwrap();
    git(&["commit", "-qam", "theirs"]);
    git(&["switch", "-q", "merge/one"]);
    let mut merge = team.test_box.git(&dir);
    assert!(
        !merge
            .args(["merge", "-q", "theirs"])
            .status()
            .unwrap()
            .success()
    );
    let (code, refused) = team.cloud(&dir, &["merge", "-m", "x", "--wait=0"]);
    assert_eq!((code, &refused["reason"]), (10, &"CLOUD_REFUSED".into()));
    assert!(refused.to_string().contains("src/a.rs"), "{refused}");
    // Settled to this side it changes no file, and is still a merge in no commit.
    std::fs::write(dir.join("src/a.rs"), "mine\n").unwrap();
    git(&["add", "src/a.rs"]);
    let (code, refused) = team.cloud(&dir, &["merge", "--wait=0"]);
    assert_eq!((code, &refused["reason"]), (10, &"CLOUD_REFUSED".into()));
    let (_, sent) = team.cloud(&dir, &["merge", "-m", "settled", "--wait=0"]);
    assert_eq!(sent["decision"], "queued", "{sent}");
    git(&["merge-base", "--is-ancestor", "theirs", "HEAD"]);
}

#[test]
fn a_refusal_of_bays_own_asks_for_a_person_and_a_new_commit_goes_again() {
    let team = team(MERGES);
    let dir = team.session("one", "merge/one");
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    team.cloud(&dir, &["merge", "-m", "b", "--wait=0"]);
    let tip = team.test_box.git_ok(&dir, &["rev-parse", "HEAD"]);
    // The answer a runner writes once bay failed on the commit five times.
    let line = serde_json::json!({"tries": 5, "reason": "QUEUE_DEADLINE_EXCEEDED"});
    team.refuse("merge/one", tip.trim(), &line);
    // A branch of no shared history is refused with no reason: the work's own, and never bay's.
    let (_, own) = {
        team.refuse("merge/one", tip.trim(), &serde_json::json!({"tries": 1}));
        team.cloud(&dir, &["merge"])
    };
    assert!(
        own["next_step"].as_str().unwrap().starts_with("Fix it"),
        "{own}"
    );
    let given_up = serde_json::json!({"tries": 1, "reason": "abandoned"});
    team.refuse("merge/one", tip.trim(), &given_up);
    let (_, given_up) = team.cloud(&dir, &["merge"]);
    let next = given_up["next_step"].as_str().unwrap();
    assert!(
        next.starts_with("Somebody gave this work up: ask the user"),
        "{given_up}"
    );
    let fault = serde_json::json!({"tries": 5, "fault": true});
    for refusal in [&fault, &line] {
        team.refuse("merge/one", tip.trim(), refusal);
        let (_, refused) = team.cloud(&dir, &["merge"]);
        let next = refused["next_step"].as_str().unwrap();
        assert!(next.starts_with("bay failed on it 5 times"), "{refused}");
    }
    let (code, refused) = team.cloud(&dir, &["merge"]);
    assert_eq!(code, 10, "{refused}");
    let next = refused["next_step"].as_str().unwrap();
    assert!(next.contains("tell the user"), "{refused}");
    assert!(next.contains("--allow-empty"), "{refused}");
    let empty = ["commit", "-q", "--allow-empty", "-m", "again"];
    team.test_box.git_ok(&dir, &empty);
    team.cloud(&dir, &["merge", "--wait=0"]);
    team.pass();
    let (_, merged) = team.cloud(&dir, &["merge"]);
    assert_eq!(merged["decision"], "merged", "{merged}");
}

#[test]
fn a_clone_of_one_branch_finds_main() {
    let team = team(MERGES);
    let first = team.session("one", "merge/one");
    std::fs::write(first.join("src/b.rs"), "two\n").unwrap();
    team.cloud(&first, &["merge", "-m", "b", "--wait=0"]);
    let url = format!("file://{}", team.remote.display());
    let clone = [
        "clone",
        "-q",
        "--single-branch",
        "--branch=merge/one",
        &url,
        "only",
    ];
    team.test_box.git_ok(team.test_box.path(), &clone);
    let only = team.test_box.path().join("only");
    let (code, status) = team.cloud(&only, &["status"]);
    assert_eq!(code, 0, "{status}");
    assert_eq!(status["detail"]["branch"], "merge/one", "{status}");
}

#[test]
fn work_that_is_sent_is_never_called_failed_when_the_answer_cannot_be_read() {
    let team = team(MERGES);
    let dir = team.session("one", "merge/one");
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    let mut bay = team.test_box.bay_process(&dir);
    bay.env("BAY_CLOUD", "1");
    bay.args(["--json", "merge", "-m", "b", "--wait=6"]);
    let mut child = bay.stdout(std::process::Stdio::piped()).spawn().unwrap();
    let pushed = ["for-each-ref", "refs/heads/merge/one"];
    while team.test_box.git_bare(&team.remote, &pushed).is_empty() {
        assert!(child.try_wait().unwrap().is_none(), "no push");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // The push may still be ending: its report comes after the ref.
    std::thread::sleep(std::time::Duration::from_secs(2));
    std::fs::rename(&team.remote, team.test_box.path().join("away")).unwrap();
    let output = child.wait_with_output().unwrap();
    let sent: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(sent["decision"], "queued", "{sent}");
    assert_eq!(sent["detail"]["work_sent"], "unread", "{sent}");
    assert!(sent["say"].as_str().unwrap().starts_with("Sent"), "{sent}");
}

#[test]
fn work_that_was_rewritten_or_merged_before_is_told_apart_from_anothers() {
    let team = team(MERGES);
    let dir = team.session("one", "merge/one");
    let git = |dir: &Path, args: &[&str]| team.test_box.git_ok(dir, args);
    std::fs::write(dir.join("src/b.rs"), "two\n").unwrap();
    std::fs::write(dir.join("src/secret.rs"), "broken\n").unwrap();
    team.cloud(&dir, &["merge", "-m", "b", "--wait=0"]);
    let first = git(&dir, &["rev-parse", "HEAD"]);
    team.pass();
    // WHEN the session takes a file out of the commit it sent, THEN the advice keeps it out.
    git(&dir, &["rm", "-q", "src/secret.rs"]);
    git(&dir, &["commit", "-q", "--amend", "-m", "b"]);
    let (code, refused) = team.cloud(&dir, &["merge", "--wait=0"]);
    assert_eq!((code, &refused["reason"]), (10, &"CLOUD_REFUSED".into()));
    let ours = format!("git merge -s ours {}", first.trim());
    assert!(
        refused["next_step"].as_str().unwrap().contains(&ours),
        "{refused}"
    );
    git(&dir, &["merge", "-q", "-s", "ours", first.trim()]);
    team.cloud(&dir, &["merge", "--wait=0"]);
    team.pass();
    let (_, merged) = team.cloud(&dir, &["merge"]);
    assert_eq!(merged["decision"], "merged", "{merged}");
    assert!(team.on_main("src/b.rs") && !team.on_main("src/secret.rs"));
    // WHEN another start of it does new work under the used name, THEN it is told to take another.
    let again = team.session("again", "merge/one");
    std::fs::write(again.join("src/d.rs"), "new\n").unwrap();
    let (_, refused) = team.cloud(&again, &["merge", "-m", "d", "--wait=0"]);
    let next = refused["next_step"].as_str().unwrap();
    assert!(next.starts_with("That earlier work is merged"), "{refused}");
    git(&again, &["switch", "-q", "-c", "merge/other"]);
    team.cloud(&again, &["merge", "--wait=0"]);
    team.pass();
    assert!(team.on_main("src/d.rs"));
}

#[test]
fn a_push_that_ends_in_an_error_says_whether_the_work_is_sent() {
    let team = team(MERGES);
    let dir = team.session("one", "merge/one");
    let write = |text: &str| std::fs::write(dir.join("src/b.rs"), text).unwrap();
    let hook = team.remote.join("hooks/update");
    let takes = std::fs::read_to_string(&hook).unwrap();
    // WHEN the remote refuses it, THEN the commit bay made is not left unsaid.
    write_executable(&hook, "#!/bin/sh\nexit 1\n");
    write("two\n");
    let (code, refused) = team.cloud(&dir, &["merge", "-m", "b", "--wait=0"]);
    assert_eq!((code, &refused["reason"]), (10, &"CLOUD_REFUSED".into()));
    assert!(
        refused.to_string().contains("committed, not sent"),
        "{refused}"
    );
    write_executable(&hook, &takes);
    // WHEN the line drops after the remote took it, THEN it is sent, or nobody can tell.
    let away = team.test_box.path().join("away");
    let cut = |then: &str| {
        let snippet =
            format!("case \" $* \" in *' push '*) \"$real\" \"$@\"; {then} exit 1 ;; esac");
        team.test_box.wrap_git(&snippet);
    };
    cut("");
    let (_, sent) = team.cloud(&dir, &["merge", "--wait=0"]);
    assert_eq!(sent["detail"]["work_sent"], "no_runner", "{sent}");
    cut(&format!(
        "mv '{}' '{}';",
        team.remote.display(),
        away.display()
    ));
    write("three\n");
    let (code, sent) = team.cloud(&dir, &["merge", "-m", "c", "--wait=0"]);
    assert_eq!((code, &sent["decision"]), (0, &"queued".into()), "{sent}");
    assert_eq!(sent["detail"]["work_sent"], "unknown", "{sent}");
}
