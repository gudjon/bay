//! G67. A trunk with no live executor is stated (fleet-rollout-analysis F6).
//!
//! Each `bay runner run` pass publishes the executor's presence, `refs/bay/executor/<name>`:
//! one parentless commit whose `presence.json` names the executor, its machine, its bay and Git,
//! the environments the box serves, the time of the pass, the operation whose lease it holds
//! (G1029), the queue depth it saw and the age past which bay's readers judge it stale (G1030).
//! `bay status` fetches it with the fleet refs, `bay status --all` lists it with its age and
//! `stale`, and `bay doctor --role runner` shows the box's own. With operations queued and no
//! fresh presence, `bay status` warns `no_live_executor`: never a refusal, and never a first
//! fetch of an old presence read as a live executor.

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, result_json, row, unchecked_files};

/// A repository with a trunk and a check, its remote, and a clone the executor runs in.
fn seeded() -> (TestBox, PathBuf, PathBuf, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let executor = test_box.clone_of(&remote, "executor");
    (test_box, repo, remote, executor)
}

/// One `bay runner run --once` in `dir`, which must succeed.
fn once(test_box: &TestBox, dir: &Path) -> Value {
    let (code, result) = result_json(test_box.bay(dir).args(["runner", "run", "--once"]));
    assert_eq!(code, 0, "{result}");
    result
}

/// The presence record the remote holds for executor `name`, and its commit.
fn presence(test_box: &TestBox, remote: &Path, name: &str) -> (String, Value) {
    let reference = format!("refs/bay/executor/{name}");
    let commit = test_box.git_bare(remote, &["rev-parse", &reference]);
    let text = test_box.git_bare(
        remote,
        &["cat-file", "blob", &format!("{commit}:presence.json")],
    );
    (commit, serde_json::from_str(&text).unwrap())
}

/// `bay status` in `dir`, with the reader's clock moved `skew_s` seconds on.
fn status(test_box: &TestBox, dir: &Path, skew_s: u64) -> Value {
    let (code, result) = result_json(
        test_box
            .bay(dir)
            .arg("status")
            .env("BAY_TEST_PRESENCE_CLOCK_SKEW_S", skew_s.to_string()),
    );
    assert_eq!(code, 0, "{result}");
    result
}

/// The `no_live_executor` warning of a status result, if it carries one.
fn no_live_executor(result: &Value) -> Option<&Value> {
    result["detail"]["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|warning| warning["code"] == "no_live_runner")
}

#[test]
fn an_executor_pass_publishes_its_presence_and_replaces_the_last_one() {
    let (test_box, repo, remote, executor) = seeded();
    let ran = once(&test_box, &executor);
    assert_eq!(ran["detail"]["presence"]["pushed"], true, "{ran}");
    let (first, record) = presence(&test_box, &remote, "local");
    assert_eq!(record["schema"], "bay.executor/1", "{record}");
    assert_eq!(record["executor"], "local", "{record}");
    assert_eq!(record["bay"], bay::version::BAY, "{record}");
    assert!(record["machine"].is_string(), "{record}");
    assert!(record["git"].is_string(), "{record}");
    assert!(record["at"].is_string(), "{record}");
    assert_eq!(record["environments"]["source"], "default", "{record}");
    assert_eq!(record["holding"], Value::Null, "{record}");
    assert_eq!(record["queue_depth"], 0, "{record}");
    // No pid: the machine names the box.
    assert!(record.get("pid").is_none(), "{record}");

    // With an operation queued, the next pass's presence replaces the last one: one parentless
    // commit, never a growing chain. G1029: it names the operation only while it holds its
    // lease: the pass's own write as it begins names none, and a beat inside the visit, when a
    // heartbeat passed, names this one.
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(
        test_box
            .bay(&view)
            .env("BAY_TEST_LEAVE_TO_RUNNER", "1")
            .arg("merge"),
    );
    assert_eq!(code, 0, "{queued}");
    let op_id = queued["op_id"].as_str().unwrap().to_owned();
    // A presence says its time to the second, and its commit is made to the second: a pass that
    // writes the same record in the same second makes the same commit (a dev run, 2026-12-09: the
    // second pass pushed the first one's commit). The next pass begins in a later second.
    let first_at = bay::clock::unix_of(record["at"].as_str().unwrap_or_default()).unwrap();
    while std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        <= first_at
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let again = once(&test_box, &executor);
    let (second, record) = presence(&test_box, &remote, "local");
    // A pass whose presence did not move says why: its result carries its presence write's outcome.
    assert_ne!(first, second, "{again}");
    assert!(
        record["holding"].is_null() || record["holding"] == op_id.as_str(),
        "{record}"
    );
    assert_eq!(
        test_box.git_bare(&remote, &["rev-list", "--count", "refs/bay/executor/local"]),
        "1"
    );
}

#[test]
fn the_fleet_map_lists_each_executor_with_its_version_and_environments() {
    let (test_box, repo, remote, executor) = seeded();
    test_box.git_ok(&executor, &["config", "bay.machine", "box-exec"]);
    test_box.git_ok(
        &executor,
        &["config", "--add", "bay.checkEnvironment", "linux-x86_64"],
    );
    once(&test_box, &executor);

    status(&test_box, &repo, 0);
    let (code, fleet) = result_json(test_box.bay(&repo).args(["status", "--all"]));
    assert_eq!(code, 0, "{fleet}");
    let executors = fleet["detail"]["runners"]
        .as_array()
        .unwrap_or_else(|| panic!("no executors: {fleet}"));
    assert_eq!(executors.len(), 1, "{fleet}");
    let seen = &executors[0];
    assert_eq!(seen["runner"], "local", "{fleet}");
    assert_eq!(seen["machine"], "box-exec", "{fleet}");
    assert_eq!(seen["bay"], bay::version::BAY, "{fleet}");
    assert!(seen["git"].is_string(), "{fleet}");
    assert_eq!(seen["environments"]["source"], "declared", "{fleet}");
    assert_eq!(
        seen["environments"]["declared"],
        serde_json::json!(["linux-x86_64"]),
        "{fleet}"
    );
    assert_eq!(seen["readable"], true, "{fleet}");
    assert_eq!(seen["stale"], false, "{fleet}");
    assert!(
        seen["age_s"].is_u64() && seen["stale_after_s"].is_u64(),
        "{fleet}"
    );
    assert!(seen["last_pass"].is_string(), "{fleet}");
    // G1030: the record carries the bar bay's readers judge it by, so a reader outside bay
    // needs no copy of the rule.
    let (_, record) = presence(&test_box, &remote, "local");
    assert_eq!(record["stale_after_s"], seen["stale_after_s"], "{record}");

    // The box's own presence, in doctor.
    let (_, doctor) = result_json(test_box.bay(&executor).args(["doctor", "--role", "runner"]));
    let own = row(&doctor, "presence");
    assert_eq!(own["state"], "green", "{doctor}");
    assert_eq!(own["runner"], "local", "{doctor}");
    assert_eq!(own["bay"], bay::version::BAY, "{doctor}");
    assert_eq!(own["last_push"]["pushed"], true, "{doctor}");
}

/// BACKLOG 292: `--all` never fetches, so a copy of the presences older than a row's stale
/// window says nothing of that runner now: its `stale` is unknown, and says why.
#[test]
fn an_old_copy_of_the_presences_leaves_a_runner_unknown_not_stale() {
    let (test_box, repo, _remote, executor) = seeded();
    once(&test_box, &executor);
    status(&test_box, &repo, 0);
    let all = || {
        let (code, fleet) = result_json(test_box.bay(&repo).args(["status", "--all"]));
        assert_eq!(code, 0, "{fleet}");
        fleet["detail"]["runners"][0].clone()
    };
    let fresh = all();
    assert_eq!(fresh["stale"], false, "{fresh}");
    assert!(fresh.get("stale_why").is_none(), "{fresh}");
    // The sweep a status read starts records its own fetch when it ends.
    support::sweeps_ended(&repo);

    let common = test_box.git_ok(&repo, &["rev-parse", "--git-common-dir"]);
    let record = repo.join(common.trim()).join("bay/fleet/fetched.json");
    let mut fetched: Value =
        serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    let after = fresh["stale_after_s"].as_u64().unwrap();
    let at = bay::clock::unix_of(fetched["at"].as_str().unwrap()).unwrap() - after - 60;
    fetched["at"] = Value::from(bay::clock::rfc3339_of(at));
    std::fs::write(&record, fetched.to_string()).unwrap();
    let old = all();
    assert_eq!(old["stale"], Value::Null, "{old}");
    assert!(
        old["stale_why"]
            .as_str()
            .is_some_and(|why| why.contains("bay status")),
        "{old}"
    );
}

#[test]
fn queued_work_with_only_a_stale_presence_says_no_live_executor() {
    let (test_box, repo, _remote, executor) = seeded();
    once(&test_box, &executor);
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(
        test_box
            .bay(&view)
            .env("BAY_TEST_LEAVE_TO_RUNNER", "1")
            .arg("merge"),
    );
    assert_eq!(code, 0, "{queued}");
    assert_eq!(queued["decision"], "queued", "{queued}");

    // The executor's pass a moment ago is a live executor: no warning.
    let fresh = status(&test_box, &view, 0);
    assert!(no_live_executor(&fresh).is_none(), "{fresh}");

    // An hour on, the same presence is stale: the queued work is told nobody is executing it.
    let later = status(&test_box, &view, 3600);
    let warning = no_live_executor(&later).unwrap_or_else(|| panic!("no warning: {later}"));
    assert!(warning["queued"].as_u64() >= Some(1), "{later}");
    assert!(warning["seen_s"].as_u64() >= Some(3600), "{later}");
    assert!(
        warning["runner"]
            .as_str()
            .is_some_and(|text| text.starts_with("none seen for ")),
        "{later}"
    );
    assert_eq!(warning["runners"][0]["runner"], "local", "{later}");
    assert_eq!(warning["runners"][0]["stale"], true, "{later}");
    // A warning, never a refusal.
    assert_eq!(later["decision"], "ok", "{later}");
}

#[test]
fn queued_work_and_no_executor_ever_says_none_seen() {
    let (test_box, repo, _remote, _executor) = seeded();
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(
        test_box
            .bay(&view)
            .env("BAY_TEST_LEAVE_TO_RUNNER", "1")
            .arg("merge"),
    );
    assert_eq!(code, 0, "{queued}");
    let result = status(&test_box, &view, 0);
    let warning = no_live_executor(&result).unwrap_or_else(|| panic!("no warning: {result}"));
    assert_eq!(warning["runner"], "none seen", "{result}");
    assert_eq!(warning["seen_s"], Value::Null, "{result}");
    assert_eq!(warning["runners"], serde_json::json!([]), "{result}");

    // Nothing queued, nothing to warn of.
    let (idle_box, idle_repo, _idle_remote, _idle_executor) = seeded();
    let idle = status(&idle_box, &idle_repo, 0);
    assert!(no_live_executor(&idle).is_none(), "{idle}");
}
