//! G1139 (a fleet finding, 2026-12-11: a seat's clone declared no `bay.checkEnvironment`, so it
//! served every environment; before a merge it ran a red post check whose `env` names a worker's
//! variables, set none of them, and the run ended `infra_failure`, `CHECK_UNKNOWN`). A box that
//! declares nothing runs no check that names in `env` a variable the process does not set: a
//! change that needs the check waits for a worker, as on a box that declares other environments
//! (G138), and the box passes the wait over until it sets the variable. The other checks of the
//! environment it runs all the same, so a change that needs only those lands. Its presence and
//! doctor's `environments` row name the checks it does not run. A box that declares the
//! environment runs the check all the same, and it stays `infra_failure` there (ruling 8b).
//!
//! Guards to mutate: in `src/check.rs`, `Served::runs` true for a check whose variable is unset
//! (the box runs it to `infra_failure`), false for a box that declares (the declared box waits),
//! or `check::unserved` judging the environment (the other checks wait too); in
//! `src/publish.rs`, `waits_for_worker` not reading the checks the change needs (the box claims
//! the wait again); in `src/presence.rs`, `record` not naming `lacking`.

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::{TestBox, check_files, passing_result, result_json, row};

/// A trunk whose one required check runs in `env-b`, names `WORKER_X` in `env`, and appends a
/// line to `runs` each time it runs, and a change submitted for an executor. Returns (change id,
/// remote, runs).
fn submitted(test_box: &TestBox) -> (String, PathBuf, PathBuf) {
    submitted_with(test_box, WORKER_X)
}

/// [`submitted`], with `check` after the required check's entry in the policy.
fn submitted_with(test_box: &TestBox, check: &str) -> (String, PathBuf, PathBuf) {
    let (repo, remote, runs) = seeded_with(test_box, check);
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, result) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{result}");
    (id, remote, runs)
}

/// The required check names `WORKER_X` in `env`.
const WORKER_X: &str = "env = [\"WORKER_X\"]\n";

/// A post check in `env-b` beside the required one, which names `WORKER_X` in `env`.
const POST_WORKER_X: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"env-b\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nenv = [\"WORKER_X\"]\n";

/// The trunk of [`submitted`], with no change yet. Returns (repo, remote, runs).
fn seeded(test_box: &TestBox) -> (PathBuf, PathBuf, PathBuf) {
    seeded_with(test_box, WORKER_X)
}

/// [`seeded`], with `check` after the required check's entry in the policy.
fn seeded_with(test_box: &TestBox, check: &str) -> (PathBuf, PathBuf, PathBuf) {
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let runs = test_box.path().join("runs");
    let mut files: Vec<(String, String)> = check_files(
        &test_box.relay(&format!("echo \"$tree\" >> '{}'", runs.display())),
        &passing_result(1),
        1,
        60,
    )
    .into_iter()
    .map(|(path, text)| (path, text.replace("\"local\"", "\"env-b\"")))
    .collect();
    files[1].1.push_str(check);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    (repo, remote, runs)
}

/// An executor clone of `remote` named `exec-x`, whose box declares `declared`, when given.
fn executor(test_box: &TestBox, remote: &Path, declared: Option<&str>) -> PathBuf {
    let clone = test_box.clone_of(remote, "exec-x");
    test_box.git_ok(&clone, &["config", "bay.runnerName", "exec-x"]);
    test_box.git_ok(&clone, &["config", "bay.producerName", "exec-x-checks"]);
    if let Some(environment) = declared {
        test_box.git_ok(&clone, &["config", "bay.checkEnvironment", environment]);
    }
    clone
}

fn line_count(path: &Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
}

/// The presence record the remote holds for `exec-x`.
fn presence(test_box: &TestBox, remote: &Path) -> Value {
    let text = test_box.git_bare(remote, &["show", "refs/bay/executor/exec-x:presence.json"]);
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_box_that_declares_nothing_leaves_a_check_whose_variable_it_lacks_to_a_worker() {
    // GIVEN a change whose check names WORKER_X, and an executor whose box declares nothing and
    // does not set it
    let test_box = TestBox::new();
    let (id, remote, runs) = submitted(&test_box);
    let clone = executor(&test_box, &remote, None);

    // WHEN it runs THEN it runs nothing, and the change waits for a worker that serves env-b
    let first = test_box.bay_ok(&clone, &["runner", "run", "--once"]);
    let result = &first["detail"]["ran"][0];
    assert_eq!(result["decision"], "queued", "{first}");
    assert_eq!(result["reason"], "CHECK_UNAVAILABLE", "{first}");
    assert_eq!(
        result["detail"]["environments"],
        json!(["env-b"]),
        "{first}"
    );
    assert_eq!(
        result["detail"]["unset"],
        json!([{"check": "tests", "environment": "env-b", "env": "WORKER_X"}]),
        "{first}"
    );
    assert_eq!(line_count(&runs), 0, "the box ran a check it cannot set up");
    let environments = &presence(&test_box, &remote)["environments"];
    assert_eq!(environments["source"], "default", "{environments}");
    assert_eq!(
        environments["lacking"],
        json!([{"check": "tests", "environment": "env-b"}]),
        "{environments}"
    );

    // AND its next pass leaves the wait: it does not take the change again
    test_box.bay_ok(&clone, &["runner", "run", "--once"]);
    let log = test_box.git_bare(
        &remote,
        &["log", "--format=%s", &format!("refs/bay/changes/{id}")],
    );
    assert!(
        !log.contains("epoch 2"),
        "the box took the wait again: {log}"
    );

    // WHEN the box sets WORKER_X THEN it serves env-b, runs the check and lands the change
    let (code, ran) = result_json(
        test_box
            .bay(&clone)
            .env("WORKER_X", "set")
            .args(["runner", "run", "--once"]),
    );
    assert_eq!(code, 0, "{ran}");
    assert_eq!(ran["detail"]["ran"][0]["decision"], "merged", "{ran}");
    assert_eq!(test_box.trunk_change_ids(&remote), vec![id]);
    assert!(line_count(&runs) >= 1, "the box never ran the env-b check");
    let environments = &presence(&test_box, &remote)["environments"];
    assert_eq!(environments["lacking"], Value::Null, "{environments}");
}

#[test]
fn a_merge_that_waits_on_a_box_that_declares_nothing_names_the_variable_it_lacks() {
    // GIVEN a change whose check names WORKER_X, in a view on a box that declares nothing and
    // does not set it
    let test_box = TestBox::new();
    let (repo, _, runs) = seeded(&test_box);
    let (_, view) = test_box.start_and_edit(&repo);

    // WHEN it merges and waits THEN it runs nothing, waits for a worker, and names WORKER_X
    let (code, result) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["decision"], "queued", "{result}");
    assert_eq!(result["reason"], "CHECK_UNAVAILABLE", "{result}");
    assert_eq!(
        result["detail"]["unset"],
        json!([{"check": "tests", "environment": "env-b", "env": "WORKER_X"}]),
        "{result}"
    );
    assert!(
        result["detail"]["recovery"]
            .as_str()
            .is_some_and(|recovery| recovery.contains("set them here")),
        "{result}"
    );
    assert_eq!(line_count(&runs), 0, "the box ran a check it cannot set up");
}

#[test]
fn a_box_that_declares_the_environment_runs_the_check_and_says_why_it_failed() {
    // GIVEN a change whose check names WORKER_X, and an executor whose box declares env-b and
    // does not set it
    let test_box = TestBox::new();
    let (_, remote, _) = submitted(&test_box);
    let clone = executor(&test_box, &remote, Some("env-b"));

    // WHEN it runs THEN the check is its own to answer: it does not wait for a worker
    let first = test_box.bay_ok(&clone, &["runner", "run", "--once"]);
    let result = &first["detail"]["ran"][0];
    assert_ne!(result["reason"], "CHECK_UNAVAILABLE", "{first}");
    assert_eq!(
        presence(&test_box, &remote)["environments"]["lacking"],
        Value::Null,
        "{first}"
    );
}

#[test]
fn doctor_names_the_environments_a_box_that_declares_nothing_lacks() {
    // GIVEN an executor whose box declares nothing, under a policy whose env-b check names
    // WORKER_X
    let test_box = TestBox::new();
    let (_, remote, _) = submitted(&test_box);
    let clone = executor(&test_box, &remote, None);

    // WHEN doctor reads the box without WORKER_X THEN it serves env-b and names the check there
    // it does not run
    let (_, result) = result_json(test_box.bay(&clone).args(["doctor", "--role", "runner"]));
    let environments = row(&result, "environments");
    assert_eq!(environments["source"], "default", "{result}");
    assert_eq!(
        environments["lacking"],
        json!([{"check": "tests", "environment": "env-b"}]),
        "{result}"
    );
    assert_eq!(environments["serves"], json!(["env-b"]), "{result}");
    // The variable is still this runner's to set: check-env says so.
    assert_eq!(row(&result, "check-env")["state"], "red", "{result}");

    // WHEN it sets WORKER_X THEN it runs every check there
    let (_, result) = result_json(
        test_box
            .bay(&clone)
            .env("WORKER_X", "set")
            .args(["doctor", "--role", "runner"]),
    );
    let environments = row(&result, "environments");
    assert_eq!(environments["lacking"], Value::Null, "{result}");
    assert_eq!(environments["serves"], json!(["env-b"]), "{result}");
}

#[test]
fn a_box_that_declares_nothing_runs_the_other_checks_of_that_environment() {
    // GIVEN a change whose required check in env-b names no variable, beside a post check there
    // that names WORKER_X, and an executor whose box declares nothing and does not set it
    let test_box = TestBox::new();
    let (id, remote, runs) = submitted_with(&test_box, POST_WORKER_X);
    let clone = executor(&test_box, &remote, None);

    // WHEN it runs THEN it runs the required check and lands the change: the post check's
    // variable keeps no other check of env-b from it
    let ran = test_box.bay_ok(&clone, &["runner", "run", "--once"]);
    assert_eq!(ran["detail"]["ran"][0]["decision"], "merged", "{ran}");
    assert_eq!(test_box.trunk_change_ids(&remote), vec![id]);
    assert!(
        line_count(&runs) >= 1,
        "the box never ran the required check"
    );

    // AND its presence names the post check, the one check it does not run
    assert_eq!(
        presence(&test_box, &remote)["environments"]["lacking"],
        json!([{"check": "suite", "environment": "env-b"}])
    );
}
