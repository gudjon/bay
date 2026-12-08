//! G1100 (a fleet finding, 2026-12-08: `bay status` told an agent that no live runner served a
//! change's environments together and to tell the user, while two live runners on one box served
//! them. It judged them on its store's own presence refs, which a status read does not fetch and
//! which were 18 minutes old). A status read judges whether a live runner serves a waiting
//! change's environments together on the copy of the runners it fetched, and when that copy is
//! too old to judge, it says the answer is unknown: never "no live runner", never "tell the user".
//!
//! Guards to mutate, in `src/status.rs`: `waiting` judging `served_together` by
//! `crate::presence::serving_until` again (the store's own presence refs); in `src/flow.rs`:
//! `served_together` and `serving` ignoring `copy_too_old` (the flow unit test); in
//! `src/result.rs`: `worker_wait_say` with no branch for a null `served_together` (the result
//! unit test).

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// A repository whose policy has one check in `env-a` and one in `env-b`, on a developer box
/// that serves neither, with a live runner for `env-a` and one for `env-b`, and, when `both`,
/// a live runner `exec-ab` whose box serves both; and a change sent with `bay merge --wait=15`,
/// which waits for a worker (`CHECK_UNAVAILABLE`). Returns the repository, the remote, the
/// change and its view.
fn waiting(test_box: &TestBox, both: bool) -> (PathBuf, PathBuf, String, PathBuf) {
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let files: Vec<(String, String)> = check_files("true", &passing_result(1), 1, 60)
        .into_iter()
        .map(|(path, text)| {
            if path == ".bay/policy.toml" {
                let second = text
                    .split_once("[[check]]")
                    .unwrap()
                    .1
                    .replace("id = \"tests\"", "id = \"lint\"")
                    .replace("\"local\"", "\"env-b\"");
                let first = text.replace("\"local\"", "\"env-a\"");
                (path, format!("{first}\n[[check]]{second}"))
            } else {
                (path, text)
            }
        })
        .collect();
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    test_box.git_ok(
        &repo,
        &["config", "--add", "bay.checkEnvironment", "elsewhere"],
    );
    runner_pass(test_box, &remote, "a", &["env-a"]);
    runner_pass(test_box, &remote, "b", &["env-b"]);
    // The runner for both passes before the change is sent, so it takes nothing and its presence
    // is a real one. Its refs are set aside on the remote while the change is sent, so the send
    // finds no runner for both and records the wait for a worker (as an earlier attempt did in
    // the fleet finding); then they are put back as the runner left them, live.
    let set_aside: Vec<(String, String)> = if both {
        runner_pass(test_box, &remote, "ab", &["env-a", "env-b"]);
        let refs = test_box.git_bare(
            &remote,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/bay/",
            ],
        );
        let ab: Vec<(String, String)> = refs
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(name, _)| name.ends_with("/exec-ab") || name.ends_with("/box-ab"))
            .map(|(name, commit)| (name.to_owned(), commit.to_owned()))
            .collect();
        assert!(
            ab.iter()
                .any(|(name, _)| name.starts_with("refs/bay/executor/")),
            "{refs}"
        );
        for (name, commit) in &ab {
            test_box.git_bare(&remote, &["update-ref", "-d", name, commit]);
        }
        ab
    } else {
        Vec::new()
    };
    let (id, view) = test_box.start_and_edit(&repo);
    let (_, sent) = result_json(test_box.bay(&view).args(["merge", "--wait=15"]));
    assert_eq!(sent["reason"], "CHECK_UNAVAILABLE", "{sent}");
    for (name, commit) in &set_aside {
        test_box.git_bare(&remote, &["update-ref", name, commit]);
    }
    (repo, remote, id, view)
}

/// One pass of a runner named `exec-<name>` in its own clone of `remote`, on a box that serves
/// `environments`.
fn runner_pass(test_box: &TestBox, remote: &Path, name: &str, environments: &[&str]) {
    let runner = test_box.path().join(format!("runner-{name}"));
    if !runner.exists() {
        let runner = test_box.clone_of(remote, &format!("runner-{name}"));
        test_box.git_ok(&runner, &["config", "bay.machine", &format!("box-{name}")]);
        test_box.git_ok(
            &runner,
            &["config", "bay.runnerName", &format!("exec-{name}")],
        );
        for environment in environments {
            test_box.git_ok(
                &runner,
                &["config", "--add", "bay.checkEnvironment", environment],
            );
        }
    }
    let (code, ran) =
        result_json(
            test_box
                .bay(&runner)
                .args(["runner", "run", "--once", "--interval-s", "300"]),
        );
    assert_eq!(code, 0, "{ran}");
}

/// The operation of change `id` in `status`. Each status read of these tests runs with
/// `BAY_TEST_SWEPT_S=0`, so no earlier sweep serves it: it sweeps the remote, or tries to.
fn operation_of(status: &Value, id: &str) -> Value {
    status["detail"]["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|change| change["change"] == id)
        .map_or(Value::Null, |change| change["operation"].clone())
}

#[test]
fn a_live_runner_for_both_is_seen_though_the_store_holds_no_presence_of_it() {
    let test_box = TestBox::new();
    // GIVEN a change that waits for a worker for env-a and env-b, a live runner whose box serves
    // both, and a store whose own presence refs (which no status read fetches) hold none of them
    let (repo, _remote, id, view) = waiting(&test_box, true);
    support::sweeps_ended(&repo);
    let held = test_box.git_ok(
        &repo,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/bay/executor/",
        ],
    );
    for (name, commit) in held.lines().filter_map(|line| line.split_once(' ')) {
        test_box.git_ok(&repo, &["update-ref", "-d", name, commit]);
    }
    // WHEN its status is read
    let (code, status) = result_json(
        test_box
            .bay(&view)
            .args(["status", &id])
            .env("BAY_TEST_SWEPT_S", "0"),
    );
    assert_eq!(code, 0, "{status}");
    // THEN it says a live runner serves them together, never to tell the user
    let operation = operation_of(&status, &id);
    assert_eq!(operation["waiting_for"], "worker", "{status}");
    assert_eq!(operation["served_together"], true, "{status}");
    let say = status["say"].as_str().unwrap_or_default();
    assert!(!say.contains("tell the user"), "{status}");
}

#[test]
fn a_copy_of_the_runners_too_old_to_judge_says_unknown_never_tell_the_user() {
    let test_box = TestBox::new();
    // GIVEN a change that waits for a worker for env-a and env-b, which no live runner serves
    // together, as a status read that fetched says
    let (repo, remote, id, view) = waiting(&test_box, false);
    let (_, fresh) = result_json(
        test_box
            .bay(&view)
            .args(["status", &id])
            .env("BAY_TEST_SWEPT_S", "0"),
    );
    assert_eq!(
        operation_of(&fresh, &id)["served_together"],
        false,
        "{fresh}"
    );
    support::sweeps_ended(&repo);
    // WHEN the store's copy of the runners is six hours old and a status read cannot fetch it
    // again, as its remote does not answer
    let common = test_box.git_ok(&repo, &["rev-parse", "--git-common-dir"]);
    let record = repo.join(common.trim()).join("bay/fleet/fetched.json");
    let mut fetched: Value =
        serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    let at = bay::clock::unix_of(fetched["at"].as_str().unwrap()).unwrap() - 6 * 3600;
    fetched["at"] = Value::from(bay::clock::rfc3339_of(at));
    std::fs::write(&record, fetched.to_string()).unwrap();
    let away = remote.with_extension("away");
    std::fs::rename(&remote, &away).unwrap();
    let (_, old) = result_json(
        test_box
            .bay(&view)
            .args(["status", &id])
            .env("BAY_TEST_SWEPT_S", "0"),
    );
    std::fs::rename(&away, &remote).unwrap();
    // THEN whether a live runner serves them together is unknown, and no one is told to act
    let operation = operation_of(&old, &id);
    assert_eq!(operation["waiting_for"], "worker", "{old}");
    assert!(operation.get("served_together").is_some(), "{old}");
    assert_eq!(operation["served_together"], Value::Null, "{old}");
    let say = old["say"].as_str().unwrap_or_default();
    assert!(!say.contains("tell the user"), "{old}");
    assert!(!say.contains("no live runner"), "{old}");
}
