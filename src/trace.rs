//! G1223 (BACKLOG 2026-12-17, the owner's ask: measure the flow of work of a whole fleet, as
//! OpenTelemetry measures software): the W3C trace context
//! (<https://www.w3.org/TR/trace-context/>) bay gives each check process in `TRACEPARENT`, the
//! environment carrier OpenTelemetry names, so the spans a test tool exports join the trace of
//! the change it checks; and that trace, as `bay status <change> --otlp` writes it ([`document`]).
//!
//! Nothing is stored: each id is derived from what the records already hold. A change's trace
//! id is the first 16 bytes of SHA-256 of its id; a span id the first 8 bytes of SHA-256 of
//! what bay names the span by: a check run by its evidence record's id, unique to the run
//! (G29), an operation and a candidate by their own. A run that checks no single change (a
//! batch, a step of a bisection, a test of the adapter) is in a trace of its own, named by its
//! candidate id. A change id is unique in its repository, not across all: two repositories'
//! changes of one id share a trace id, and a collector that reads both draws them as one trace.
//!
//! The document is one OTLP/JSON `ExportTraceServiceRequest` (opentelemetry-proto
//! `collector/trace/v1`), derived on read from the terminal record of the change's last
//! operation and never stored; as with the metrics ([`crate::otlp`]), a collector takes it from
//! stdout. Its spans:
//!
//! - `merge`, the operation, the root: from its submit to its end (`merged_at`, else
//!   `ended_at`).
//! - `queue`: from its place in line (its submit, when it never queued) to its first claim.
//! - `attempt`, one per candidate checked: from its candidate's commit to the chain state that
//!   records it checked or blocked.
//! - `check <id>`, one per run of the last candidate (the record holds no other's runs): it ends
//!   when its record was written and lasts its `seconds`, so a carried record's lasts none. It
//!   is the span the run's `TRACEPARENT` named, so a test tool's spans are its children.
//! - A batch member's runs are its batch's, in the batch's own trace, and its `attempt` links to
//!   the batch's span there. The member at position 1, the batch's head, writes the `batch` span
//!   and its runs, so a collector that reads every member's document reads each run once.
//!
//! A part whose times the record does not hold is no span, and a value it does not hold no
//! attribute. A run recorded before 0.7.144 names no record id, so it is no span.

use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::agent_settings::hex;
use crate::otlp::attr;
use crate::result::BayResult;

/// `SPAN_KIND_INTERNAL` of opentelemetry-proto `trace/v1`.
const INTERNAL: u8 = 1;

/// `STATUS_CODE_OK` of opentelemetry-proto `trace/v1`.
const OK: u8 = 1;

/// `STATUS_CODE_ERROR` of opentelemetry-proto `trace/v1`.
const ERROR: u8 = 2;

/// SHA-256 of `parts`, each ended by a NUL.
fn digest(parts: &[&str]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher.finalize().to_vec()
}

/// The trace id of the change `change`, or of a run's own trace: 32 lowercase hex digits.
#[must_use]
pub fn trace_id(change: &str) -> String {
    hex(&digest(&["bay trace", change])[..16])
}

/// The span id of what bay names `name`: 16 lowercase hex digits. A check run is named by its
/// evidence record's id, an operation and a candidate by their own ids.
#[must_use]
pub fn span_id(name: &str) -> String {
    hex(&digest(&["bay span", name])[..8])
}

/// The `TRACEPARENT` of a span: version `00`, the trace, the span, and the sampled flag, so a
/// tool that samples by its parent records its spans.
#[must_use]
pub fn parent(trace: &str, span: &str) -> String {
    format!("00-{trace}-{span}-01")
}

/// The OTLP/JSON traces document of change `change` in `result`, a listing of it; `url` is the
/// hosted remote's URL when it is known.
///
/// # Errors
///
/// Why none is written: the listing holds no such change, it was never sent to merge, its last
/// operation has not ended, or that operation's terminal record names no submit or no end.
pub fn document(result: &BayResult, change: &str, url: Option<&str>) -> Result<Value, String> {
    let row = result
        .detail
        .as_ref()
        .and_then(|detail| detail["changes"].as_array())
        .and_then(|rows| {
            rows.iter().find(|row| {
                row["change"]
                    .as_str()
                    .is_some_and(|id| !change.is_empty() && id.starts_with(change))
            })
        })
        .ok_or_else(|| format!("the listing holds no change {change}"))?;
    let change = row["change"].as_str().unwrap_or(change);
    let op = row["operation"]["op_id"]
        .as_str()
        .ok_or_else(|| format!("{change} was never sent to merge, so it has no trace"))?;
    let terminal = row["terminal"]
        .as_array()
        .and_then(|records| records.iter().rev().find(|record| record["op_id"] == op))
        .map(crate::result::printed)
        .ok_or_else(|| format!("{op} has not ended: its trace is read from its terminal record"))?;
    let spans = spans(change, op, &terminal)?;
    let mut attributes = vec![
        attr("service.name", "bay"),
        attr("service.version", crate::version::BAY),
    ];
    if let Some(url) = url.map(crate::otlp::without_credentials) {
        attributes.push(attr("vcs.repository.url.full", &url));
        if let Some(name) = crate::otlp::repository_name(&url) {
            attributes.push(attr("vcs.repository.name", name));
        }
    }
    Ok(json!({"resourceSpans": [{
        "resource": {"attributes": attributes},
        "scopeSpans": [{
            "scope": {"name": "bay", "version": crate::version::BAY},
            "spans": spans,
        }],
    }]}))
}

/// The spans of operation `op` of change `change`, from its printed terminal record
/// `terminal` (the module's list).
fn spans(change: &str, op: &str, terminal: &Value) -> Result<Vec<Value>, String> {
    let (Some(submitted), Some(ended)) = (
        terminal["submitted_at"].as_u64(),
        terminal["merged_at"]
            .as_u64()
            .or_else(|| terminal["ended_at"].as_u64()),
    ) else {
        return Err(format!(
            "the terminal record of {op} names no submit or no end"
        ));
    };
    let trace = trace_id(change);
    let root = span_id(op);
    let mut attributes = vec![attr("vcs.change.id", change), attr("bay.operation", op)];
    attributes.extend(texts(&[("bay.outcome", &terminal["outcome"])]));
    let mut merge = span(
        (&trace, &root, None),
        "merge",
        (nanos(submitted), nanos(ended)),
        attributes,
    );
    if terminal["outcome"] == "merged" {
        merge["status"] = json!({"code": OK});
    }
    let mut spans = vec![merge];
    if let Some(head_at) = terminal["head_at"].as_u64() {
        let queued = terminal["queued_at"].as_u64().unwrap_or(submitted);
        spans.push(span(
            (&trace, &span_id(&format!("{op} queue")), Some(&root)),
            "queue",
            (nanos(queued), nanos(head_at)),
            Vec::new(),
        ));
    }
    // Only the last attempt's row holds runs, and the record's `batch` is that attempt's.
    let batch = &terminal["batch"];
    let head = batch["position"].as_u64() == Some(1);
    for row in terminal["checks"].as_array().into_iter().flatten() {
        spans.extend(attempt(row, (&trace, &root), (batch, head)));
    }
    Ok(spans)
}

/// The spans of `row`, one attempt of a terminal record's `checks`, in `trace` under the
/// operation's span `root`: the attempt, and the runs the row holds. A batch member's runs are
/// in the trace of their batch; `head`, the member at position 1 of `batch`, writes the
/// batch's span and its runs.
fn attempt(row: &Value, (trace, root): (&str, &str), (batch, head): (&Value, bool)) -> Vec<Value> {
    let Some(candidate) = row["candidate"].as_str() else {
        return Vec::new();
    };
    let mut spans = Vec::new();
    let attempt = span_id(candidate);
    let mut runs = Vec::new();
    // Each batch candidate whose runs the row holds, with their first start and last end.
    let mut batches: Vec<(String, u64, u64)> = Vec::new();
    for run in row["runs"].as_array().into_iter().flatten() {
        let (Some(id), Some(times)) = (run["id"].as_str(), run_times(run)) else {
            continue;
        };
        if row.get("batch").is_none() {
            runs.push(run_span(run, (trace, id, &attempt), times));
            continue;
        }
        let Some(of) = run["producer"]
            .as_str()
            .and_then(|producer| crate::check::candidate_of(id, producer))
        else {
            continue;
        };
        match batches.iter_mut().find(|(known, _, _)| known == of) {
            Some((_, start, end)) => {
                *start = (*start).min(times.0);
                *end = (*end).max(times.1);
            }
            None => batches.push((of.to_owned(), times.0, times.1)),
        }
        if head {
            runs.push(run_span(run, (&trace_id(of), id, &span_id(of)), times));
        }
    }
    if let (Some(started), Some(finished)) =
        (row["started_at"].as_u64(), row["finished_at"].as_u64())
    {
        let mut made = span(
            (trace, &attempt, Some(root)),
            "attempt",
            (nanos(started), nanos(finished)),
            texts(&[
                ("bay.candidate", &row["candidate"]),
                ("bay.verdict", &row["verdict"]),
                ("bay.batch", &row["batch"]),
            ]),
        );
        if !batches.is_empty() {
            let links: Vec<Value> = batches
                .iter()
                .map(|(of, _, _)| json!({"traceId": trace_id(of), "spanId": span_id(of)}))
                .collect();
            made["links"] = json!(links);
        }
        spans.push(made);
    }
    if head {
        for (of, start, end) in &batches {
            let mut attributes = vec![attr("bay.candidate", of)];
            attributes.extend(texts(&[("bay.batch", &batch["id"])]));
            attributes.extend(
                batch["size"]
                    .as_u64()
                    .map(|size| int("bay.batch.size", size)),
            );
            spans.push(span(
                (&trace_id(of), &span_id(of), None),
                "batch",
                (*start, *end),
                attributes,
            ));
        }
    }
    spans.extend(runs);
    spans
}

/// The span of `run`, a row of a terminal record's `runs`: `id` its record's id, in `trace`
/// under `parent`, between `start` and `end`.
fn run_span(run: &Value, (trace, id, parent): (&str, &str, &str), times: (u64, u64)) -> Value {
    let mut attributes = texts(&[
        ("bay.check", &run["check"]),
        ("bay.environment", &run["environment"]),
        ("bay.producer", &run["producer"]),
        ("bay.verdict", &run["verdict"]),
    ]);
    attributes.push(attr("bay.record", id));
    if let Some(carried) = run["carried"].as_bool() {
        attributes.push(json!({"key": "bay.carried", "value": {"boolValue": carried}}));
    }
    attributes.extend(run["units"].as_u64().map(|units| int("bay.units", units)));
    if let Some(cpu_s) = run["cpu_s"].as_f64() {
        attributes.push(json!({"key": "bay.cpu_s", "value": {"doubleValue": cpu_s}}));
    }
    if let Some(cpu_s) = run["remote_cpu_s"].as_f64() {
        attributes.push(json!({"key": "bay.remote_cpu_s", "value": {"doubleValue": cpu_s}}));
    }
    let name = run["check"]
        .as_str()
        .map_or_else(|| "check".to_owned(), |check| format!("check {check}"));
    let mut made = span(
        (trace, &span_id(id), Some(parent)),
        &name,
        times,
        attributes,
    );
    match run["verdict"].as_str() {
        Some("pass") => made["status"] = json!({"code": OK}),
        Some(verdict) => made["status"] = json!({"code": ERROR, "message": verdict}),
        None => {}
    }
    made
}

/// When `run` started and ended, in Unix nanoseconds: it ended when its record was written
/// (`at`) and lasted its `seconds` (none when the record names none). `None` without `at`.
fn run_times(run: &Value) -> Option<(u64, u64)> {
    let end = nanos(run["at"].as_u64()?);
    let lasted = run["seconds"]
        .as_f64()
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .map_or(0, |lasted| {
            u64::try_from(lasted.as_nanos()).unwrap_or(u64::MAX)
        });
    Some((end.saturating_sub(lasted), end))
}

/// One span: `trace`, its own `id` and its `parent`'s (none for a root), between `start`
/// and `end` (Unix nanoseconds).
fn span(
    (trace, id, parent): (&str, &str, Option<&str>),
    name: &str,
    (start, end): (u64, u64),
    attributes: Vec<Value>,
) -> Value {
    let mut span = json!({
        "traceId": trace,
        "spanId": id,
        "name": name,
        "kind": INTERNAL,
        "startTimeUnixNano": start.to_string(),
        "endTimeUnixNano": end.to_string(),
        "attributes": Value::Array(attributes),
    });
    if let Some(parent) = parent {
        span["parentSpanId"] = json!(parent);
    }
    span
}

/// The string attributes of `pairs` whose value is a string.
fn texts(pairs: &[(&str, &Value)]) -> Vec<Value> {
    pairs
        .iter()
        .filter_map(|(key, value)| Some(attr(key, value.as_str()?)))
        .collect()
}

/// An OTLP attribute of a whole number, written as OTLP/JSON writes a 64-bit one: a string.
fn int(key: &str, value: u64) -> Value {
    json!({"key": key, "value": {"intValue": value.to_string()}})
}

/// `secs` (Unix seconds) in Unix nanoseconds.
fn nanos(secs: u64) -> u64 {
    secs.saturating_mul(1_000_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GIVEN one change and two runs of its checks
    /// WHEN their contexts are derived
    /// THEN each is a valid W3C `traceparent`, the trace is the change's, and each run its own
    /// span, a rerun's too.
    #[test]
    fn a_change_is_one_trace_and_each_run_its_own_span() {
        let trace = trace_id("abc12345");
        assert_eq!(trace.len(), 32);
        assert_eq!(trace, trace_id("abc12345"));
        assert_ne!(trace, trace_id("abc12346"));
        let first = span_id("runner-a/abc12345.1.1-1");
        let rerun = span_id("runner-a/abc12345.1.1-1-rerun-1");
        assert_eq!(first.len(), 16);
        assert_ne!(first, rerun);
        let traceparent = parent(&trace, &first);
        let fields: Vec<&str> = traceparent.split('-').collect();
        assert_eq!(fields, ["00", trace.as_str(), first.as_str(), "01"]);
        assert!(
            traceparent
                .chars()
                .all(|c| c == '-' || c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{traceparent}"
        );
    }

    /// A listing of change `abc12345` whose operation `abc12345.1` ended with `terminal`.
    fn listing(terminal: &Value) -> BayResult {
        BayResult::ok(json!({"changes": [{
            "change": "abc12345",
            "operation": {"op_id": "abc12345.1"},
            "terminal": [terminal],
        }]}))
    }

    /// The spans of `document`.
    fn spans_of(document: &Value) -> Vec<Value> {
        document["resourceSpans"][0]["scopeSpans"][0]["spans"]
            .as_array()
            .unwrap()
            .clone()
    }

    /// The span of `spans` whose id is that of `name`.
    fn named<'a>(spans: &'a [Value], name: &str) -> &'a Value {
        let id = span_id(name);
        spans
            .iter()
            .find(|span| span["spanId"] == id.as_str())
            .unwrap_or_else(|| panic!("no span of {name}: {spans:?}"))
    }

    /// GIVEN a merged change's terminal record, one attempt and its one run
    /// WHEN its trace is written
    /// THEN the operation is the root, the queue and the attempt its children, and the run the
    /// attempt's child, named by its record id, ending when its record was written.
    #[test]
    fn a_merged_change_is_a_tree_of_its_operation_attempts_and_runs() {
        let run = "runner-a/abc12345.1.1-1";
        let terminal = json!({
            "op_id": "abc12345.1", "outcome": "published",
            "submitted_at": 100, "queued_at": 101, "head_at": 105, "published_at": 130,
            "checks": [{
                "candidate": "abc12345.1.1", "started_at": 105, "finished_at": 129,
                "verdict": "pass",
                "runs": [{
                    "id": run, "at": 128, "seconds": 20.5, "check": "lint",
                    "environment": "local", "producer": "runner-a", "verdict": "pass",
                    "carried": false, "units": 3, "cpu_s": 40.0,
                }],
            }],
        });
        let document = document(&listing(&terminal), "abc12345", None).unwrap();
        let spans = spans_of(&document);
        assert_eq!(spans.len(), 4, "{spans:?}");
        let trace = trace_id("abc12345");
        assert!(spans.iter().all(|span| span["traceId"] == trace.as_str()));
        let merge = named(&spans, "abc12345.1");
        assert!(merge.get("parentSpanId").is_none(), "{merge}");
        assert_eq!(merge["status"]["code"], OK, "{merge}");
        assert_eq!(merge["startTimeUnixNano"], "100000000000", "{merge}");
        assert_eq!(merge["endTimeUnixNano"], "130000000000", "{merge}");
        let queue = named(&spans, "abc12345.1 queue");
        assert_eq!(queue["parentSpanId"], span_id("abc12345.1"), "{queue}");
        assert_eq!(queue["startTimeUnixNano"], "101000000000", "{queue}");
        let attempt = named(&spans, "abc12345.1.1");
        assert_eq!(attempt["parentSpanId"], span_id("abc12345.1"), "{attempt}");
        let check = named(&spans, run);
        assert_eq!(check["name"], "check lint", "{check}");
        assert_eq!(check["parentSpanId"], span_id("abc12345.1.1"), "{check}");
        assert_eq!(check["startTimeUnixNano"], "107500000000", "{check}");
        assert_eq!(check["endTimeUnixNano"], "128000000000", "{check}");
        assert_eq!(check["status"]["code"], OK, "{check}");
    }

    /// A terminal record of batch member `abc12345` at `position` in a batch of three, whose
    /// one run is the batch's.
    fn member(position: u64) -> Value {
        json!({
            "op_id": "abc12345.1", "outcome": "published",
            "submitted_at": 100, "published_at": 130,
            "batch": {"id": "0123456789abcdef", "position": position, "size": 3},
            "checks": [{
                "candidate": "abc12345.1.1", "started_at": 105, "finished_at": 129,
                "verdict": "pass", "batch": "0123456789abcdef",
                "runs": [{
                    "id": "runner-a/batch-0123456789abcdef-3-1", "at": 128, "seconds": 10.0,
                    "check": "lint", "producer": "runner-a", "verdict": "product_failure",
                }],
            }],
        })
    }

    /// GIVEN two members of one batch
    /// WHEN each one's trace is written
    /// THEN each one's attempt links to the batch's span in the batch's own trace, and only the
    /// member at position 1 writes the batch and its run, so a run is read once.
    #[test]
    fn a_batch_member_links_to_its_batch_and_its_head_writes_the_batch() {
        let batch = "batch-0123456789abcdef-3";
        let second = spans_of(&document(&listing(&member(2)), "abc12345", None).unwrap());
        assert_eq!(second.len(), 2, "{second:?}");
        let link = &named(&second, "abc12345.1.1")["links"][0];
        assert_eq!(link["traceId"], trace_id(batch), "{link}");
        assert_eq!(link["spanId"], span_id(batch), "{link}");
        let head = spans_of(&document(&listing(&member(1)), "abc12345", None).unwrap());
        assert_eq!(head.len(), 4, "{head:?}");
        let made = named(&head, batch);
        assert_eq!(made["traceId"], trace_id(batch), "{made}");
        assert!(made.get("parentSpanId").is_none(), "{made}");
        let run = named(&head, "runner-a/batch-0123456789abcdef-3-1");
        assert_eq!(run["traceId"], trace_id(batch), "{run}");
        assert_eq!(run["parentSpanId"], span_id(batch), "{run}");
        assert_eq!(run["status"]["code"], ERROR, "{run}");
    }

    /// GIVEN a change whose operation has not ended
    /// WHEN its trace is asked for
    /// THEN none is written, and the answer says why.
    #[test]
    fn an_operation_under_way_has_no_trace_yet() {
        let result = BayResult::ok(json!({"changes": [{
            "change": "abc12345",
            "operation": {"op_id": "abc12345.1"},
            "terminal": [],
        }]}));
        let why = document(&result, "abc12345", None).unwrap_err();
        assert!(why.contains("has not ended"), "{why}");
    }
}
