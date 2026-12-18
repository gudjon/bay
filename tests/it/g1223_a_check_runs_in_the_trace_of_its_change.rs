//! G1223 (BACKLOG 2026-12-17, the owner's 11:06Z ask: measure the flow of work as
//! OpenTelemetry measures software). Each check process starts with the W3C trace context of
//! the change it checks in `TRACEPARENT`, the environment carrier OpenTelemetry names, so the
//! spans a test tool exports join the change's trace. The trace id is derived from the change
//! id, the span id from the run's evidence record id ([`bay::trace`]), and a policy that
//! declares `TRACEPARENT` in `env` is invalid: the executor's own trace never overrides it.
//! `bay status <change> --otlp` prints that trace: the run's span is the child of its attempt,
//! the attempt's of the operation, the root.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/check.rs` `run_one`: `.env("TRACEPARENT", place.traceparent)` (drop it: the check
//!   sees no context and ends unknown);
//! - `src/check.rs` `traceparent`: `candidate.change.map_or(candidate.id, |change| &change.id)`
//!   (make it `candidate.id`: the trace is not the change's), and `span_id(id)` (make it
//!   `span_id(candidate.id)`: the span is not the record's);
//! - `src/policy.rs` `BASELINE_VARIABLES`: `"TRACEPARENT"` (drop it: the policy is valid);
//! - `src/timing.rs` `checks`: `"id": record.id` (drop it: the run is no span);
//! - `src/trace.rs` `spans`: `(&trace, id, &attempt)` (make the parent `&root`);
//! - `src/main.rs` `main`: `change.clone().map_or(Otlp::Flow, Otlp::Trace)` (make it
//!   `Otlp::Flow`: the change's trace is not printed).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

/// Each failed condition exits without a result, so the check is unknown, never a pass. Only a
/// tree that names the trace it wants is judged: the change's candidate.
const BEFORE: &str = "if [ -f src/trace-id ]; then\n\
     want=$(cat src/trace-id)\n\
     case \"$TRACEPARENT\" in\n\
     00-\"$want\"-????????????????-01) ;;\n\
     *) echo \"TRACEPARENT is $TRACEPARENT, want the trace $want\" >&2; exit 3 ;;\n\
     esac\n\
     fi";

#[test]
fn a_check_runs_in_the_trace_of_the_change_it_checks() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = check_files(BEFORE, &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let (change, view) = test_box.start_and_edit(&repo);
    std::fs::write(view.join("src/trace-id"), bay::trace::trace_id(&change)).unwrap();

    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");
}

#[test]
fn a_policy_that_declares_traceparent_is_invalid() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files: Vec<(String, String)> = check_files("true", &passing_result(1), 1, 60)
        .into_iter()
        .map(|(path, text)| {
            if path == ".bay/policy.toml" {
                (path, format!("{text}env = [\"TRACEPARENT\"]\n"))
            } else {
                (path, text)
            }
        })
        .collect();
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let (_, view) = test_box.start_and_edit(&repo);

    let (code, refused) = result_json(
        test_box
            .bay(&view)
            .env(
                "TRACEPARENT",
                "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01",
            )
            .args(["merge", "--wait"]),
    );
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "POLICY_INVALID", "{refused}");
}

/// Each failed condition exits without a result, so the check is unknown, never a pass. Only a
/// tree that names the context it wants is judged: the second change's candidate.
const EXACT: &str = "if [ -f src/traceparent ]; then\n\
     want=$(cat src/traceparent)\n\
     if [ \"$TRACEPARENT\" != \"$want\" ]; then\n\
     echo \"TRACEPARENT is $TRACEPARENT, want $want\" >&2; exit 3\n\
     fi\n\
     fi";

/// GIVEN a change whose check requires the exact `TRACEPARENT` its evidence record's id names
/// WHEN it merges, and its trace is asked for with `bay status <change> --otlp`
/// THEN the check ran in that span, and the trace holds the span under the change's attempt,
/// under the operation, its root.
#[test]
fn a_check_runs_in_the_span_of_its_record_and_status_prints_the_trace() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = check_files(EXACT, &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    // A first change names the producer, the first part of each record id.
    let (first, view) = test_box.start_and_edit(&repo);
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    let status = test_box.bay_ok(&repo, &["status", &first]);
    let named = status["detail"]["changes"][0]["terminal"]
        .as_array()
        .and_then(|records| records.last())
        .and_then(|record| record["checks"][0]["runs"][0]["id"].as_str())
        .unwrap_or_else(|| panic!("no record id: {status}"));
    let producer = named.split('/').next().unwrap().to_owned();

    let (second, view) = test_box.start_and_edit(&repo);
    let operation = format!("{second}.1");
    let candidate = format!("{operation}.1");
    let record = format!("{producer}/{candidate}-1");
    let trace = bay::trace::trace_id(&second);
    let context = bay::trace::parent(&trace, &bay::trace::span_id(&record));
    std::fs::write(view.join("src/second.rs"), "fn second() {}\n").unwrap();
    std::fs::write(view.join("src/traceparent"), &context).unwrap();
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");

    let output = test_box
        .bay(&repo)
        .args(["status", &second, "--otlp"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    let document: serde_json::Value =
        serde_json::from_str(&stdout).unwrap_or_else(|why| panic!("{why}: {stdout}"));
    let spans = document["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .unwrap_or_else(|| panic!("no spans: {document}"));
    let span = |name: &str| {
        let id = bay::trace::span_id(name);
        spans
            .iter()
            .find(|span| span["spanId"] == id.as_str())
            .unwrap_or_else(|| panic!("no span of {name}: {document}"))
    };
    let run = span(&record);
    assert_eq!(run["traceId"], trace.as_str(), "{run}");
    assert_eq!(
        run["parentSpanId"],
        bay::trace::span_id(&candidate),
        "{run}"
    );
    assert_eq!(
        span(&candidate)["parentSpanId"],
        bay::trace::span_id(&operation),
        "{document}"
    );
    let root = span(&operation);
    assert_eq!(root["name"], "merge", "{root}");
    assert!(root.get("parentSpanId").is_none(), "{root}");
}
