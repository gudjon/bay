//! G973 (BACKLOG 392; a fleet finding, 2026-11-28: a change moved a check from one environment
//! to another and waited two days. Its wait named only the second environment, a live runner
//! served that one, and `bay status` said a runner would take it without its author, while no
//! box served both). A change that raises the policy's revision is judged by the policy at
//! trunk and by its own (§ 7), and one runner runs every check of a candidate (G819). So a wait
//! names every environment the candidate needs and each check its own policy moves, and when no
//! live runner serves them together it says so and says to tell the user.
//!
//! Guards to mutate: in `src/status.rs`, `waiting` naming the wait's own environments; in
//! `src/publish.rs`, `unserved_whole` judging the wait's own environments, and `needed`
//! leaving `moved` empty.

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::{TestBox, check_files, passing_result, result_json};

/// A trunk whose one check, `tests`, runs in `env-a`, on a developer box that serves `env-a`,
/// with a live runner for each of `live` (a name and the environments its box serves); and a
/// change whose own policy moves `tests` to `env-b`, sent with `bay merge <wait>`. Returns
/// the remote, the change, its view and the wait's answer.
fn moved(
    test_box: &TestBox,
    wait: &str,
    live: &[(&str, &[&str])],
) -> (PathBuf, String, PathBuf, Value) {
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let files: Vec<(String, String)> = check_files("true", &passing_result(1), 1, 60)
        .into_iter()
        .map(|(path, text)| (path, text.replace("\"local\"", "\"env-a\"")))
        .collect();
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    test_box.git_ok(&repo, &["config", "--add", "bay.checkEnvironment", "env-a"]);
    for (name, environments) in live {
        runner_pass(test_box, &remote, name, environments);
    }
    let started = test_box.bay_ok(&repo, &["start", "CARD-G973", "--paths", ".bay/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    let policy = std::fs::read_to_string(view.join(".bay/policy.toml")).unwrap();
    let own = policy
        .replace("revision = 1", "revision = 2")
        .replace("\"env-a\"", "\"env-b\"");
    std::fs::write(view.join(".bay/policy.toml"), own).unwrap();
    let (_, sent) = result_json(test_box.bay(&view).args(["merge", wait]));
    (remote, id, view, sent)
}

/// The runner named `exec-<name>` in its own clone of `remote`, on a box that serves
/// `environments`, made once.
fn runner(test_box: &TestBox, remote: &Path, name: &str, environments: &[&str]) -> PathBuf {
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
    runner
}

/// One pass of [`runner`].
fn runner_pass(test_box: &TestBox, remote: &Path, name: &str, environments: &[&str]) -> Value {
    let runner = runner(test_box, remote, name, environments);
    let (code, ran) =
        result_json(
            test_box
                .bay(&runner)
                .args(["runner", "run", "--once", "--interval-s", "300"]),
        );
    assert_eq!(code, 0, "{ran}");
    ran
}

/// A live runner for `env-a` and one for `env-b`, and none for both.
const ONE_EACH: &[(&str, &[&str])] = &[("a", &["env-a"]), ("b", &["env-b"])];

fn the_move() -> Value {
    json!([{"check": "tests", "from": "env-a", "to": "env-b"}])
}

fn names_the_move(say: &str) -> bool {
    say.contains("env-a and env-b together")
        && say.contains("its own policy moves tests from env-a to env-b")
        && say.contains("tell the user")
}

#[test]
fn a_change_that_moves_a_check_waits_for_one_machine_that_serves_both() {
    let test_box = TestBox::new();
    // GIVEN a change whose own policy moves its check from env-a to env-b, a live runner for
    // each environment and none for both
    let (_remote, id, view, sent) = moved(&test_box, "--wait=15", ONE_EACH);
    // THEN the wait names both environments and the move, and says to tell the user
    assert_eq!(sent["reason"], "CHECK_UNAVAILABLE", "{sent}");
    assert_eq!(
        sent["detail"]["environments"],
        json!(["env-a", "env-b"]),
        "{sent}"
    );
    assert_eq!(sent["detail"]["moved"], the_move(), "{sent}");
    assert!(
        names_the_move(sent["say"].as_str().unwrap_or_default()),
        "{sent}"
    );
    // AND the status says no live runner serves them together, never that one takes it
    let (code, status) = result_json(test_box.bay(&view).args(["status", &id]));
    assert_eq!(code, 0, "{status}");
    let operation = &status["detail"]["changes"][0]["operation"];
    assert_eq!(operation["waiting_for"], "worker", "{status}");
    assert_eq!(
        operation["environments"],
        json!(["env-a", "env-b"]),
        "{status}"
    );
    assert_eq!(operation["served_together"], false, "{status}");
    assert_eq!(operation["moved"], the_move(), "{status}");
    let say = status["say"].as_str().unwrap_or_default();
    assert!(names_the_move(say), "{status}");
    assert!(!say.contains("taken without you"), "{status}");
}

#[test]
fn a_live_runner_that_serves_both_takes_the_move_and_lands_it() {
    let test_box = TestBox::new();
    // GIVEN a live runner whose box serves both environments, beside one for each
    let live: &[(&str, &[&str])] = &[
        ("a", &["env-a"]),
        ("b", &["env-b"]),
        ("ab", &["env-a", "env-b"]),
    ];
    // WHEN the change that moves the check is sent
    let (remote, id, view, sent) = moved(&test_box, "--wait=15", live);
    // THEN the wait does not say to tell the user, and the status says a live runner takes it
    assert_ne!(sent["reason"], "CHECK_UNAVAILABLE", "{sent}");
    let (_, status) = result_json(test_box.bay(&view).args(["status", &id]));
    let operation = &status["detail"]["changes"][0]["operation"];
    assert_ne!(operation["served_together"], false, "{status}");
    assert!(operation["moved"].is_null(), "{status}");
    assert!(
        !status["say"]
            .as_str()
            .unwrap_or_default()
            .contains("tell the user"),
        "{status}"
    );
    // AND the runners that serve one environment each pass it over, and the one that serves
    // both lands it
    runner_pass(&test_box, &remote, "a", &["env-a"]);
    runner_pass(&test_box, &remote, "b", &["env-b"]);
    assert!(
        !test_box.trunk_change_ids(&remote).contains(&id),
        "a runner that serves one environment landed it"
    );
    for _ in 0..3 {
        runner_pass(&test_box, &remote, "ab", &["env-a", "env-b"]);
        if test_box.trunk_change_ids(&remote).contains(&id) {
            break;
        }
    }
    assert!(test_box.trunk_change_ids(&remote).contains(&id), "{status}");
}

/// The own run's answer to a plain `bay merge --wait` names them too.
#[test]
fn a_plain_wait_names_both_environments_and_the_move() {
    let test_box = TestBox::new();
    let (_remote, _id, _view, sent) = moved(&test_box, "--wait", ONE_EACH);
    assert_eq!(sent["reason"], "CHECK_UNAVAILABLE", "{sent}");
    assert_eq!(
        sent["detail"]["environments"],
        json!(["env-a", "env-b"]),
        "{sent}"
    );
    assert_eq!(sent["detail"]["served_together"], false, "{sent}");
    assert_eq!(sent["detail"]["moved"], the_move(), "{sent}");
    assert!(
        names_the_move(sent["say"].as_str().unwrap_or_default()),
        "{sent}"
    );
}
