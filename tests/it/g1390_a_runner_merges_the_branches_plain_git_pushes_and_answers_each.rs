//! G1390 (a team asked, 2026-12-29: its agents run in a hosted session with plain Git and no bay,
//! so a person landed each finished branch, and a session never heard why one was refused). With
//! `[runner] merge_branches`, a runner merges each branch of those names through the line, and
//! writes what it did on `refs/bay/branch/<branch>`, which plain Git reads.
//!
//! Guards to mutate:
//! - `src/executor.rs`: drop the call of `branches::take` (no branch merges), or of
//!   `branches::settle` (the answer stays `waiting`).
//! - `src/branches.rs` `is_due`: `true` for every state (a second pass answers again).
//! - `src/branches.rs` `taken`: drop the `forget` loop (an answer outlives its branch), or the
//!   `retain` (a branch a config of before named is taken); `?` on `take_one` or no `merge-base`
//!   (a branch of another history holds the others up, or is tried for ever).
//! - `src/branches.rs` `settle_one`: `Merged` for any landed change (a push that did not merge is
//!   told it did); no `merge_onto` (a conflict found in the line names no file).
//!   No fall-back to the last operation (an answer waits for ever once a newer revision replaced it).
//! - `src/start.rs` `older_view`: `false` (an older push merges as the newest one).
//! - `src/start.rs` `same_from`: `followed` `false` (a branch's third push meets an error).
//! - `src/branches.rs` `of_bays_own`: `false` (the author is told to mend what the line gave up on).
//! - `src/branches.rs` `actor`: always `ACTOR` (no request is signed); `takes_branches`: `false`
//!   (another machine waits for the takeover window).

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::support;

use serde_json::Value;
use support::{TestBox, check_files, passing_result, write_executable};

struct Team {
    test_box: TestBox,
    repo: PathBuf,
    remote: PathBuf,
    /// The hosted session's clone: plain Git, and no bay.
    cloud: PathBuf,
}

/// [`team_on`] a plain host.
fn team() -> Team {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    team_on(test_box, repo, remote)
}

/// A main whose check refuses the word `broken`, whose runner merges `merge/*`, and whose notify
/// adapter keeps each event.
fn team_on(test_box: TestBox, repo: PathBuf, remote: PathBuf) -> Team {
    let failed = passing_result(1).replace(
        "\\\"verdict\\\":\\\"pass\\\"",
        "\\\"verdict\\\":\\\"product_failure\\\",\\\"reason\\\":\\\"src/c.rs is broken\\\"",
    );
    let before = format!("if grep -rq broken src; then\n{failed}\nexit 0\nfi");
    let mut files = check_files(&before, &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\nmerge_branches = [\"merge/*\"]\nlease_s = 300\ntakeover_s = 600\n\n[plugin.notify]\ncommand = \"scripts/tell\"\n"
            .to_owned(),
    ));
    let events = test_box.path().join("events");
    std::fs::create_dir_all(repo.join("scripts")).unwrap();
    write_executable(
        &repo.join("scripts/tell"),
        &format!("#!/bin/sh\ncat >> '{}'\n", events.display()),
    );
    test_box.seed_with_check(&repo, &[("src/a.rs", "one\n")], &files);
    let cloud = test_box.path().join("cloud");
    test_box.git_ok(
        test_box.path(),
        &["clone", "-q", remote.to_str().unwrap(), "cloud"],
    );
    Team {
        test_box,
        repo,
        remote,
        cloud,
    }
}

impl Team {
    /// Commits `files` on `branch` in the hosted session's clone and pushes it. Returns its tip.
    fn push(&self, branch: &str, from: Option<&str>, files: &[(&str, &str)]) -> String {
        let git = |args: &[&str]| self.test_box.git_ok(&self.cloud, args);
        match from {
            Some(from) => git(&["switch", "-q", "-c", branch, from]),
            None => git(&["switch", "-q", branch]),
        };
        for (path, text) in files {
            std::fs::write(self.cloud.join(path), text).unwrap();
        }
        git(&["add", "--all"]);
        git(&["commit", "-q", "-m", &format!("work on {branch}")]);
        git(&["push", "-q", "origin", branch]);
        git(&["rev-parse", "HEAD"])
    }

    fn pass(&self) -> Value {
        self.test_box
            .bay_ok(&self.repo, &["runner", "run", "--once"])
    }

    /// The answer to `branch`, read as the hosted session reads it, and its words.
    fn answer(&self, branch: &str) -> (Value, String) {
        let git = |args: &[&str]| self.test_box.git_ok(&self.cloud, args);
        git(&[
            "fetch",
            "-q",
            "origin",
            &format!("refs/bay/branch/{branch}"),
        ]);
        let words = git(&["log", "-1", "--format=%B", "FETCH_HEAD"]);
        let json = git(&["show", "FETCH_HEAD:answer.json"]);
        (serde_json::from_str(&json).unwrap(), words)
    }

    /// Makes `answer` the newest one of `branch`: it waits, at `tip`.
    fn waits(&self, branch: &str, tip: &str, mut answer: Value) {
        let git = |args: &[&str]| self.test_box.git_ok(&self.cloud, args);
        answer["state"] = "waiting".into();
        answer["commit"] = tip.into();
        std::fs::write(self.cloud.join("answer.json"), answer.to_string()).unwrap();
        git(&["add", "answer.json"]);
        let tree = git(&["write-tree"]);
        git(&["rm", "-q", "-f", "--cached", "answer.json"]);
        let subject = format!("waiting: {branch} at {}", &tip[..12]);
        let name = format!("refs/bay/branch/{branch}");
        git(&["fetch", "-q", "origin", &name]);
        let parent = git(&["rev-parse", "FETCH_HEAD"]);
        let waiting = git(&["commit-tree", &tree, "-p", &parent, "-m", &subject]);
        git(&["push", "-q", "origin", &format!("{waiting}:{name}")]);
    }

    /// Submits `branch` from `machine` as a runner's take does, one that ends before its answer.
    fn left_take(&self, machine: &Path, branch: &str) -> Value {
        let mut merge = self.test_box.bay(machine);
        merge.env("BAY_ACTOR", "bay-branches");
        let from = format!("--from={branch}");
        let (_, result) = support::result_json(merge.args(["merge", &from]));
        assert_eq!(result["decision"], "queued", "{result}");
        result
    }

    /// The newest revision `change` was submitted at.
    fn submitted(&self, change: &Value) -> Value {
        let file = format!("refs/bay/changes/{}:change.json", change.as_str().unwrap());
        let record = self.test_box.git_bare(&self.remote, &["show", &file]);
        let record: Value = serde_json::from_str(&record).unwrap();
        record["operations"].as_array().unwrap().last().unwrap()["revision"].clone()
    }

    fn on_main(&self, path: &str) -> String {
        self.test_box
            .git_bare(&self.remote, &["show", &format!("main:{path}")])
    }

    fn refs(&self, prefix: &str) -> String {
        self.test_box.git_bare(
            &self.remote,
            &["for-each-ref", "--format=%(objectname) %(refname)", prefix],
        )
    }
}

/// The states the notify adapter was told, in order.
fn told(events: &Path) -> Vec<String> {
    std::fs::read_to_string(events)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["kind"] == "branch")
        .map(|event| event["state"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_pushed_branch_merges_and_a_refused_one_says_why_until_its_next_push_mends_it() {
    let team = team();

    // GIVEN three branches pushed with plain Git: good, broken, and one of another name
    let good = team.push("merge/good", Some("main"), &[("src/b.rs", "two\n")]);
    team.push("merge/bad", Some("main"), &[("src/c.rs", "broken\n")]);
    team.push("claude/draft", Some("main"), &[("src/d.rs", "draft\n")]);

    // WHEN a runner makes one pass
    let ran = team.pass();

    // THEN the good one is on main, and its answer names the commit
    assert_eq!(team.on_main("src/b.rs"), "two", "{ran}");
    let (answer, words) = team.answer("merge/good");
    assert_eq!(answer["state"], "merged", "{answer}");
    assert_eq!(answer["commit"], good.as_str(), "{answer}");
    let on_main = answer["merged"].as_str().unwrap_or_default();
    assert!(!on_main.is_empty(), "{answer}");
    team.test_box.git_bare(
        &team.remote,
        &["merge-base", "--is-ancestor", on_main, "main"],
    );
    assert!(words.starts_with("merged: merge/good at "), "{words}");

    // AND the broken one is refused, with the reason and what to do in words
    let (answer, words) = team.answer("merge/bad");
    assert_eq!(answer["state"], "refused", "{answer}");
    assert_eq!(answer["reason"], "CHECK_FAILED", "{answer}");
    assert!(words.contains("tests"), "{words}");
    assert!(words.contains("push merge/bad again"), "{words}");
    // with what the check printed
    assert_eq!(
        answer["failed"][0]["output"], "src/c.rs is broken",
        "{answer}"
    );
    assert!(words.contains("src/c.rs is broken"), "{words}");

    // AND the other one is left alone
    assert_eq!(team.refs("refs/bay/branch/claude"), "", "{ran}");

    // AND a pass with nothing new answers nothing again
    let answers = team.refs("refs/bay/branch/");
    team.pass();
    assert_eq!(team.refs("refs/bay/branch/"), answers);

    // WHEN the fix is pushed to the same branch
    team.push("merge/bad", None, &[("src/c.rs", "mended\n")]);
    team.pass();

    // THEN it merges
    let (answer, _) = team.answer("merge/bad");
    assert_eq!(answer["state"], "merged", "{answer}");
    assert_eq!(team.on_main("src/c.rs"), "mended");
    let states = told(&team.test_box.path().join("events"));
    let count = |state: &str| states.iter().filter(|told| *told == state).count();
    assert_eq!((count("merged"), count("refused")), (2, 1), "{states:?}");

    // WHEN a branch is deleted
    team.test_box
        .git_ok(&team.cloud, &["push", "-q", "origin", ":merge/good"]);
    team.pass();

    // THEN its answer goes with it, and the other stays
    let left = team.refs("refs/bay/branch/");
    assert!(!left.contains("merge/good"), "{left}");
    assert!(left.contains("merge/bad"), "{left}");
}

#[test]
fn a_branch_in_conflict_with_main_is_told_the_files_and_merges_once_main_is_in_it() {
    let team = team();

    // GIVEN two branches that change one line apart
    team.push("merge/one", Some("main"), &[("src/a.rs", "left\n")]);
    team.pass();
    assert_eq!(team.on_main("src/a.rs"), "left");
    team.push("merge/two", Some("main"), &[("src/a.rs", "right\n")]);

    // WHEN a runner takes the second one
    team.pass();

    // THEN its answer names the file and says to merge main
    let (answer, words) = team.answer("merge/two");
    assert_eq!(answer["state"], "refused", "{answer}");
    assert_eq!(
        answer["conflicts"],
        serde_json::json!(["src/a.rs"]),
        "{answer}"
    );
    assert!(words.contains("merge main into merge/two"), "{words}");

    // WHEN the session does so and pushes again
    let git = |args: &[&str]| team.test_box.git_ok(&team.cloud, args);
    git(&["fetch", "-q", "origin", "main"]);
    git(&["switch", "-q", "merge/two"]);
    git(&["merge", "-q", "-X", "ours", "-m", "main in", "origin/main"]);
    git(&["push", "-q", "origin", "merge/two"]);
    team.pass();

    // THEN it merges
    let (answer, _) = team.answer("merge/two");
    assert_eq!(answer["state"], "merged", "{answer}");
    assert_eq!(team.on_main("src/a.rs"), "right");
}

#[test]
fn a_branch_goes_on_after_a_merge_and_no_push_is_told_it_merged_when_an_older_one_did() {
    let team = team();

    // GIVEN a branch that merged twice, each push the next work on it
    team.push("merge/a", Some("main"), &[("src/one.rs", "one\n")]);
    team.pass();
    for text in ["two", "three"] {
        let path = format!("src/{text}.rs");
        let tip = team.push("merge/a", None, &[(&path, text)]);
        let ran = team.pass();
        let (answer, _) = team.answer("merge/a");
        assert_eq!(answer["state"], "merged", "{answer} {ran}");
        assert_eq!(answer["commit"], tip.as_str(), "{answer}");
        assert_eq!(team.on_main(&path), text);
    }

    // WHEN the next push waits in a change that merged without it
    let (mut answer, _) = team.answer("merge/a");
    let tip = team.push("merge/a", None, &[("src/four.rs", "four\n")]);
    answer["revision"] = tip.as_str().into();
    team.waits("merge/a", &tip, answer);
    team.pass();

    // THEN its answer is not that it merged, and the next pass merges it
    let (answer, words) = team.answer("merge/a");
    assert_eq!(answer["state"], "retrying", "{answer}");
    assert!(words.contains("without the newest commits"), "{words}");
    team.pass();
    let (answer, _) = team.answer("merge/a");
    assert_eq!(answer["state"], "merged", "{answer}");
    assert_eq!(team.on_main("src/four.rs"), "four");
}

#[test]
fn a_conflict_found_in_the_line_names_its_files_too() {
    let team = team();

    // GIVEN two branches that change one line apart, pushed before any pass
    team.push("merge/one", Some("main"), &[("src/a.rs", "left\n")]);
    team.push("merge/two", Some("main"), &[("src/a.rs", "right\n")]);

    // WHEN a runner takes both in one pass
    team.pass();
    team.pass();

    // THEN one is on main, and the other is told the file and what to do
    let answers = ["merge/one", "merge/two"].map(|branch| team.answer(branch));
    let refused: Vec<_> = answers
        .iter()
        .filter(|(answer, _)| answer["state"] == "refused")
        .collect();
    assert_eq!(refused.len(), 1, "{answers:?}");
    let (answer, words) = refused[0];
    assert_eq!(answer["reason"], "MERGE_CONFLICT", "{answer}");
    let files = serde_json::json!(["src/a.rs"]);
    assert_eq!(answer["conflicts"], files, "{answer}");
    assert!(words.contains("merge main into merge/"), "{words}");
}

#[test]
fn a_branch_that_cannot_merge_holds_no_other_up_and_an_old_pattern_is_let_go() {
    let team = team();
    let git = |args: &[&str]| team.test_box.git_ok(&team.cloud, args);

    // GIVEN a branch with a history of its own, first by name, and a good one
    git(&["switch", "-q", "--orphan", "merge/alone"]);
    git(&["commit", "-q", "--allow-empty", "-m", "alone"]);
    git(&["push", "-q", "origin", "merge/alone"]);
    // AND one whose answer the host takes from nobody, a fault of bay's own
    team.push("merge/closed", Some("main"), &[("src/c.rs", "two\n")]);
    write_executable(
        &team.remote.join("hooks/update"),
        "#!/bin/sh\ntest \"$1\" != refs/bay/branch/merge/closed\n",
    );
    team.push("merge/good", Some("main"), &[("src/b.rs", "two\n")]);

    // WHEN a runner makes one pass
    let ran = team.pass();

    // THEN the good one merged, and the other is refused with the reason
    assert!(ran.to_string().contains("could not be pushed"), "{ran}");
    assert_eq!(team.answer("merge/good").0["state"], "merged", "{ran}");
    let (answer, _) = team.answer("merge/alone");
    assert_eq!(answer["state"], "refused", "{answer}");
    let say = answer["say"].as_str().unwrap();
    assert!(say.contains("shares no history with main"), "{say}");

    // WHEN main names other branches, and one of the old names gets a push
    git(&["fetch", "-q", "origin", "main"]);
    git(&["switch", "-q", "--detach", "origin/main"]);
    let config = std::fs::read_to_string(team.cloud.join(".bay/config.toml")).unwrap();
    std::fs::write(
        team.cloud.join(".bay/config.toml"),
        config.replace("merge/*", "land/*"),
    )
    .unwrap();
    git(&["commit", "-q", "-a", "-m", "other names"]);
    git(&["push", "-q", "origin", "HEAD:main"]);
    let before = team.refs("refs/bay/branch/");
    team.push("merge/good", None, &[("src/b.rs", "late\n")]);
    // The runner's store holds the tip, as a pass cut short leaves it.
    let tip = "+refs/heads/merge/good:refs/bay/branch-tip/merge/good";
    team.test_box
        .git_ok(&team.repo, &["fetch", "-q", "origin", tip]);
    team.push("land/new", Some("origin/main"), &[("src/c.rs", "new\n")]);
    let ran = team.pass();

    // THEN only a branch of the new names is taken, and no old answer changes
    assert_eq!(team.answer("land/new").0["state"], "merged", "{ran}");
    assert_eq!(team.on_main("src/b.rs"), "two");
    let after = team.refs("refs/bay/branch/merge/");
    assert_eq!(after, before, "{ran}");
}

#[test]
fn where_requests_are_signed_each_machine_signs_for_the_branches_it_takes() {
    // GIVEN a bay host whose requests are signed, and two machines, each with its own agent key
    let test_box = TestBox::new();
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let team = team_on(test_box, repo, host);
    let test_box = &team.test_box;
    let keys = test_box.keys();
    let more: [(&str, &Path); 1] = [("two", &keys.rogue)];
    let own = test_box.path().join("keys/producer-2");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "ci-2", "-f"])
        .arg(&own)
        .status();
    assert!(made.unwrap().success());
    let producers: [(&str, &Path); 2] = [("ci-1", &keys.producer), ("ci-2", &own)];
    test_box.enroll_classes(&team.repo, &keys, &keys.executor, &more, &producers);
    test_box.use_keys(&team.repo, &keys);
    let second = test_box.clone_of(&team.remote, "second");
    test_box.use_keys(&second, &keys);
    let rogue = keys.rogue.display().to_string();
    test_box.git_ok(&second, &["config", "bay.agentKey", &rogue]);
    test_box.git_ok(&second, &["config", "bay.producerName", "ci-2"]);
    let own = own.display().to_string();
    test_box.git_ok(&second, &["config", "bay.producerKey", &own]);

    // WHEN the first takes a broken branch, and the second its mended push at once
    team.push("merge/a", Some("main"), &[("src/c.rs", "broken\n")]);
    let ran = team.pass();
    let (answer, _) = team.answer("merge/a");
    assert_eq!(answer["reason"], "CHECK_FAILED", "{answer} {ran}");
    team.push("merge/a", None, &[("src/c.rs", "mended\n")]);
    let ran = test_box.bay_ok(&second, &["runner", "run", "--once"]);

    // THEN it merges, in the change the first one opened
    let change = answer["change"].clone();
    let (answer, _) = team.answer("merge/a");
    assert_eq!(answer["state"], "merged", "{answer} {ran}");
    assert_eq!(answer["change"], change, "{answer}");
    assert_eq!(team.on_main("src/c.rs"), "mended");

    // AND a machine with no agent key says so, and takes none
    test_box.git_ok(&team.repo, &["config", "--unset", "bay.agentKey"]);
    team.push("merge/b", Some("main"), &[("src/d.rs", "new\n")]);
    let ran = team.pass();
    assert!(ran.to_string().contains("no agent key"), "{ran}");
    assert_eq!(team.refs("refs/bay/branch/merge/b"), "");
}

#[test]
fn a_push_merges_in_the_change_that_carries_its_branch_though_it_names_none() {
    let team = team();

    // GIVEN a change of the branch's intent that names no branch, as the one a merge opens from
    // the edits made after its first revision was checked, held on another machine
    let second = team.test_box.clone_of(&team.remote, "second");
    let mut start = team.test_box.bay(&second);
    start.env("BAY_ACTOR", "bay-branches");
    let (code, started) = support::result_json(start.args(["start", "merge/a", "--paths", "src/"]));
    assert_eq!(code, 0, "{started}");

    // WHEN the branch gets a push
    team.push("merge/a", Some("main"), &[("src/b.rs", "two\n")]);
    let ran = team.pass();

    // THEN it merges in that change
    let (answer, _) = team.answer("merge/a");
    assert_eq!(answer["state"], "merged", "{answer} {ran}");
    assert_eq!(answer["change"], started["change"], "{answer}");
}

#[test]
fn a_machine_that_took_an_older_push_never_submits_it_again_as_the_newest() {
    let team = team();

    // GIVEN a machine that took a push which was refused, and still has its files
    team.push("merge/a", Some("main"), &[("src/c.rs", "broken\n")]);
    team.pass();
    assert_eq!(team.answer("merge/a").0["state"], "refused");

    // AND another one that took the mended push, and stopped before it answered
    let tip = team.push("merge/a", None, &[("src/c.rs", "mended\n")]);
    let second = team.test_box.clone_of(&team.remote, "second");
    team.left_take(&second, "merge/a");

    // WHEN the first machine takes that push
    let ran = team.pass();

    // THEN the mended files merge
    let (answer, _) = team.answer("merge/a");
    assert_eq!(answer["state"], "merged", "{answer} {ran}");
    assert_eq!(answer["commit"], tip.as_str(), "{answer}");
    assert_eq!(team.on_main("src/c.rs"), "mended");
}

#[test]
fn an_answer_that_waits_ends_when_a_newer_revision_of_its_change_is_refused() {
    let team = team();

    // GIVEN an answer that waits for a revision which a newer, broken one replaced
    team.push("merge/a", Some("main"), &[("src/c.rs", "broken\n")]);
    team.pass();
    let (mut answer, _) = team.answer("merge/a");
    let second = team.test_box.clone_of(&team.remote, "second");
    team.push("merge/a", None, &[("src/c.rs", "mended\n")]);
    let change = team.left_take(&second, "merge/a")["change"].clone();
    answer["revision"] = team.submitted(&change);
    let tip = team.push("merge/a", None, &[("src/c.rs", "broken again\n")]);
    team.left_take(&second, "merge/a");
    assert_ne!(answer["revision"], team.submitted(&change));
    for key in ["reason", "failed"] {
        answer.as_object_mut().unwrap().remove(key);
    }
    team.waits("merge/a", &tip, answer);

    // WHEN the newer one's check fails
    let ran = team.pass();

    // THEN the branch hears of it
    let (answer, _) = team.answer("merge/a");
    assert_eq!(answer["state"], "refused", "{answer} {ran}");
    assert_eq!(answer["reason"], "CHECK_FAILED", "{answer}");
}

#[test]
fn a_change_the_line_gave_up_on_goes_again_with_no_new_push() {
    let team = team();

    // GIVEN a host that lets nobody lock main
    let held = team.test_box.path().join("held");
    std::fs::write(&held, "").unwrap();
    write_executable(
        &team.remote.join("hooks/update"),
        &format!(
            "#!/bin/sh\n[ \"$1\" = refs/heads/main ] && [ -e '{}' ] || exit 0\necho \"error: cannot lock ref '$1'\" >&2\nexit 1\n",
            held.display()
        ),
    );
    let tip = team.push("merge/a", Some("main"), &[("src/b.rs", "two\n")]);

    // WHEN a runner gives up on its change
    let ran = team.pass();

    // THEN the branch is not told to mend anything
    let (answer, words) = team.answer("merge/a");
    assert_eq!(answer["reason"], "MERGE_RETRY_EXHAUSTED", "{answer} {ran}");
    assert_eq!(answer["state"], "retrying", "{answer}");
    assert!(words.contains("bay tries again by itself"), "{words}");

    // AND once the lock is gone and the wait is over, the same commit merges
    std::fs::remove_file(&held).unwrap();
    let git = |args: &[&str]| team.test_box.git_ok(&team.cloud, args);
    let old = team
        .test_box
        .git(&team.cloud)
        .args(["commit-tree", "FETCH_HEAD^{tree}", "-p", "FETCH_HEAD"])
        .args(["-m", &words])
        .env("GIT_COMMITTER_DATE", "2001-01-01T00:00:00Z")
        .output()
        .unwrap();
    let old = String::from_utf8(old.stdout).unwrap();
    git(&[
        "push",
        "-q",
        "origin",
        &format!("{}:refs/bay/branch/merge/a", old.trim()),
    ]);
    let ran = team.pass();
    let (answer, _) = team.answer("merge/a");
    assert_eq!(answer["state"], "merged", "{answer} {ran}");
    assert_eq!(answer["commit"], tip.as_str(), "{answer}");
    assert_eq!(team.on_main("src/b.rs"), "two");
}
