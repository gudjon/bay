//! G1218 (owner, 2026-12-17 11:06Z: does bay measure what a fleet of a hundred agents needs, in
//! the shape the industry keeps metrics in). `bay status --otlp` prints the flow of work as one
//! OTLP/JSON metrics document, in place of the result, for an OpenTelemetry collector to take.
//!
//! The document is derived on read from the listing's `detail.flow`: the open changes under the
//! semantic-convention name `vcs.change.count`, and bay's own figures under `bay.`, each spread of
//! a window a Summary point that names its window.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/main.rs` `finish_as`: `if !otlp || …` (make it `if true`: stdout is the result, with
//!   no `resourceMetrics`);
//! - `src/flow.rs` `spread`: `"sum": values.iter().sum::<u64>(),` (drop it: no spread is a
//!   Summary point, and `bay.merge.queue_wait` is not written);
//! - `src/otlp.rs` `changes`: `metrics.number(&flow["live"], attributes)` (make it `None`:
//!   `vcs.change.count` is not written).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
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

/// The metric named `name` in `document`.
fn metric<'a>(document: &'a Value, name: &str) -> &'a Value {
    document["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
        .as_array()
        .unwrap_or_else(|| panic!("no metrics: {document}"))
        .iter()
        .find(|metric| metric["name"] == name)
        .unwrap_or_else(|| panic!("no {name}: {document}"))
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
fn status_otlp_prints_the_flow_of_work_as_one_otlp_metrics_document() {
    let test_box = TestBox::new();
    let repo = seeded(&test_box);
    let landing = start(&test_box, &repo, "alice", "CARD-1", "src/one.rs");
    let _live = start(&test_box, &repo, "bob", "CARD-2", "src/two.rs");
    let (code, merged) = result_json(
        test_box
            .bay(&landing)
            .env("BAY_ACTOR", "alice")
            .args(["merge", "--wait"]),
    );
    assert_eq!(code, 0, "{merged}");

    let output = test_box
        .bay(&repo)
        .args(["status", "--otlp"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    let document: Value =
        serde_json::from_str(&stdout).unwrap_or_else(|why| panic!("{why}: {stdout}"));

    let resource = &document["resourceMetrics"][0]["resource"];
    assert_eq!(
        attribute(resource, "service.name"),
        Some("bay"),
        "{document}"
    );
    assert!(
        attribute(resource, "service.version").is_some(),
        "{document}"
    );

    // bob's change is open: the semantic convention's count of changes, with its state.
    let open = &metric(&document, "vcs.change.count")["sum"];
    assert_eq!(open["isMonotonic"], false, "{document}");
    assert_eq!(open["aggregationTemporality"], 2, "{document}");
    let point = &open["dataPoints"][0];
    assert_eq!(point["asInt"], "1", "{document}");
    assert_eq!(
        attribute(point, "vcs.change.state"),
        Some("open"),
        "{document}"
    );
    assert!(
        attribute(point, "vcs.repository.url.full").is_some(),
        "{document}"
    );

    // alice's one merge: a Summary point of the week's queue wait, with its count and its window.
    let waits = metric(&document, "bay.merge.queue_wait")["summary"]["dataPoints"]
        .as_array()
        .unwrap();
    let week = waits
        .iter()
        .find(|point| attribute(point, "bay.window") == Some("7d"))
        .unwrap_or_else(|| panic!("no 7d point: {document}"));
    assert_eq!(week["count"], "1", "{document}");
    let quantiles: Vec<f64> = week["quantileValues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|quantile| quantile["quantile"].as_f64().unwrap())
        .collect();
    assert_eq!(quantiles, [0.5, 0.9], "{document}");
    let start: u64 = week["startTimeUnixNano"].as_str().unwrap().parse().unwrap();
    let time: u64 = week["timeUnixNano"].as_str().unwrap().parse().unwrap();
    assert_eq!(time - start, 7 * 86_400 * 1_000_000_000, "{document}");

    // Each actor's live changes, as a gauge by actor.
    let live = metric(&document, "bay.actor.change.live")["gauge"]["dataPoints"]
        .as_array()
        .unwrap();
    let bob = live
        .iter()
        .find(|point| attribute(point, "bay.actor") == Some("bob"))
        .unwrap_or_else(|| panic!("no bob: {document}"));
    assert_eq!(bob["asInt"], "1", "{document}");
}

#[test]
fn status_otlp_reads_the_listing_and_nothing_beside_it() {
    let test_box = TestBox::new();
    let repo = seeded(&test_box);
    for other in ["--all", "--checks", "--branches"] {
        let output = test_box
            .bay(&repo)
            .args(["status", "--otlp", other])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{other}: {output:?}");
    }
}
