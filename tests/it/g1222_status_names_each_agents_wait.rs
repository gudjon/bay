//! G1222 (BACKLOG 2026-12-17, the owner's 11:06Z ask: what does each agent of a fleet wait
//! for). `detail.flow.submits` names how many land requests each change landed in the last 7
//! days took, one and one more for each refusal its agent answered, and each `by_actor` row the
//! same of that actor's changes. Each `bay/spent` line names its actor, and `bay status --otlp`
//! adds this machine's own resource: `bay.command.duration`, how long each bay command took
//! here, by command, actor and decision.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/flow.rs` `submits_of`: `last.op_id.rsplit_once('.')?.1.parse().ok()` (make it
//!   `Some(0)`: alice's landing took no request);
//! - `src/spent.rs` `record_parts`: `"actor": crate::change::actor_name(),` (drop it: no
//!   command point names alice);
//! - `src/main.rs` `finish_as`: `.and_then(|name| bay::otlp::machine(dir, &name, now))` (make
//!   it `.and(None)`: the document holds one resource).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::{TestBox, check_files, passing_result, result_json};

/// A repository whose trunk holds `src/a.rs` and one passing check.
fn seeded(test_box: &TestBox) -> PathBuf {
    let repo = test_box.repo_any("repo");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    repo
}

/// `bay start <intent> --paths src/` as `actor`, writing `file` in its view: the view.
fn start(test_box: &TestBox, repo: &Path, actor: &str, intent: &str, file: &str) -> PathBuf {
    let (code, started) = result_json(
        test_box
            .bay(repo)
            .env("BAY_ACTOR", actor)
            .args(["start", intent, "--paths", "src/"]),
    );
    assert_eq!(code, 0, "{started}");
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(file), "fn more() {}\n").unwrap();
    view
}

/// alice's change merged and bob's live, in a seeded repository: the repository.
fn one_merged(test_box: &TestBox) -> PathBuf {
    let repo = seeded(test_box);
    let landing = start(test_box, &repo, "alice", "CARD-1", "src/one.rs");
    start(test_box, &repo, "bob", "CARD-2", "src/two.rs");
    let (code, merged) = result_json(
        test_box
            .bay(&landing)
            .env("BAY_ACTOR", "alice")
            .args(["merge", "--wait"]),
    );
    assert_eq!(code, 0, "{merged}");
    repo
}

/// The string value of attribute `key` of `item` (a resource or a point).
fn attribute<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    item["attributes"]
        .as_array()?
        .iter()
        .find(|attribute| attribute["key"] == key)?["value"]["stringValue"]
        .as_str()
}

#[test]
fn status_names_the_land_requests_of_each_merge_by_actor() {
    let test_box = TestBox::new();
    let repo = one_merged(&test_box);

    let status = test_box.bay_ok(&repo, &["status"]);
    let flow = &status["detail"]["flow"];
    // One request, refused never: one round trip.
    let one = json!({"p50": 1, "p90": 1, "sum": 1, "merged": 1});
    assert_eq!(flow["submits"], one, "{flow}");
    let rows = flow["by_actor"].as_array().unwrap();
    assert_eq!(rows[0]["actor"], "alice", "{flow}");
    assert_eq!(rows[0]["submits"], one, "{flow}");
    assert_eq!(rows[1]["actor"], "bob", "{flow}");
    assert_eq!(rows[1]["submits"], Value::Null, "{flow}");
}

#[test]
fn status_otlp_names_how_long_each_command_took_on_this_machine() {
    let test_box = TestBox::new();
    let repo = one_merged(&test_box);

    let output = test_box
        .bay(&repo)
        .args(["status", "--otlp"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    let document: Value =
        serde_json::from_str(&stdout).unwrap_or_else(|why| panic!("{why}: {stdout}"));
    let resources = document["resourceMetrics"].as_array().unwrap();
    assert_eq!(resources.len(), 2, "{document}");
    // The flow is the repository's: it names no machine. The second resource is this machine's.
    assert_eq!(
        attribute(&resources[0]["resource"], "host.name"),
        None,
        "{document}"
    );
    let machine = &resources[1];
    assert!(
        attribute(&machine["resource"], "host.name").is_some(),
        "{document}"
    );

    let metrics = machine["scopeMetrics"][0]["metrics"].as_array().unwrap();
    let duration = metrics
        .iter()
        .find(|metric| metric["name"] == "bay.command.duration")
        .unwrap_or_else(|| panic!("no bay.command.duration: {document}"));
    assert_eq!(duration["unit"], "s", "{document}");
    let points = duration["summary"]["dataPoints"].as_array().unwrap();
    // alice's `bay start`, run in the repository: its line is in this store.
    let started = points
        .iter()
        .find(|point| {
            attribute(point, "bay.command") == Some("start")
                && attribute(point, "bay.actor") == Some("alice")
                && attribute(point, "bay.decision") == Some("ok")
        })
        .unwrap_or_else(|| panic!("no start of alice: {document}"));
    assert_eq!(started["count"], "1", "{document}");
    assert!(
        started["sum"].as_f64().is_some_and(|sum| sum > 0.0),
        "{document}"
    );
    assert_eq!(attribute(started, "bay.window"), Some("6h"), "{document}");
}
