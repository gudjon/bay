//! G1218 (owner, 2026-12-17: is bay measuring the right figures, and how does the industry keep
//! them): the flow of work as OpenTelemetry metrics, written by `bay status --otlp`.
//!
//! The document is one OTLP/JSON `ExportMetricsServiceRequest` (opentelemetry-proto
//! `collector/metrics/v1`, the JSON encoding of the OTLP specification), derived on read from the
//! listing's `detail.flow` ([`crate::flow`]) and never stored. bay holds no SDK and no exporter:
//! it writes the document to stdout, and a collector takes it from there (a file its
//! `otlpjsonfile` receiver reads, or a POST of it to `$OTEL_EXPORTER_OTLP_ENDPOINT/v1/metrics`
//! with `Content-Type: application/json`). The flow is the repository's, the same on each
//! machine of it: its series name no machine, so machines that each export it write the same
//! series. G1222: a second resource is the machine's own ([`machine`]), named by `host.name`.
//!
//! A metric takes a name of the OpenTelemetry semantic conventions only where its kind and its
//! required attributes are the convention's: `vcs.change.count` (state `open`). The others are
//! bay's own, under `bay.`. Each spread of the flow (its p50 and p90 over a window) is a Summary
//! point whose start time is the window's start and whose `bay.window` names the window, so it is
//! never read as a total since bay started. A figure the flow does not hold is no point, never a
//! zero.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::result::BayResult;

/// The most bytes of `bay/spent` lines [`machine`] reads, the newest first.
const MOST_BYTES: u64 = 64 * 1024 * 1024;

/// `AGGREGATION_TEMPORALITY_CUMULATIVE` of opentelemetry-proto `metrics/v1`.
const CUMULATIVE: u8 = 2;

/// The OTLP/JSON document of the flow of work `result` holds, at `now` (Unix seconds); `url` is
/// the hosted remote's URL when it is known, and `machine` this machine's own resource
/// ([`machine`]) when it has one. `None` when `result` holds no flow: a refusal, or a listing
/// whose flow was not read (`detail.flow.unread`).
#[must_use]
pub fn document(
    result: &BayResult,
    url: Option<&str>,
    machine: Option<Value>,
    now: u64,
) -> Option<Value> {
    let flow = crate::result::printed(result.detail.as_ref()?.get("flow")?);
    if !flow.is_object() || flow.get("unread").is_some() {
        return None;
    }
    let mut metrics = Metrics {
        now,
        list: Vec::new(),
    };
    let url = url.map(without_credentials);
    changes(&mut metrics, &flow, url.as_deref());
    merges(&mut metrics, &flow);
    checks(&mut metrics, &flow);
    environments(&mut metrics, &flow);
    configurations(&mut metrics, &flow);
    let mut resources = vec![resource(Vec::new(), metrics.list)];
    resources.extend(machine);
    Some(json!({"resourceMetrics": resources}))
}

/// G1222 (the owner's ask, 2026-12-17: what does each agent of a fleet wait for): this machine's
/// own resource, named `host.name` `name` ([`crate::live::machine`]), from the `bay/spent`
/// lines the store `dir` is in wrote in the recent window ([`crate::flow::RECENT_S`]); see
/// [`machine_of`]. None when no line was written then.
#[must_use]
pub fn machine(dir: &Path, name: &str, now: u64) -> Option<Value> {
    let since = now.saturating_sub(RECENT);
    let (lines, _) = crate::spent::lines_since(dir, since, MOST_BYTES);
    machine_of(&lines, name, since, now)
}

/// [`machine`] of `lines`, written from `since` to `now`:
/// - `bay.command.duration` (G1222): how long each bay command took, start to end, by command,
///   actor and decision; a runner's line is an hour of its loop (G1062), no command an agent
///   waits on, and is left out;
/// - `bay.read.staleness` (G1220): how old the view of the remote each read answered with was
///   (`stale_s`, G1001), by command: how long after main moved this machine saw it;
/// - `bay.command.part.duration` (G1220): each step a command names in its line's `parts`
///   (`<step>_ms`, as a host's `pre-receive` names its judgement and its forward to the hosted
///   remote), by command and step.
fn machine_of(lines: &[String], name: &str, since: u64, now: u64) -> Option<Value> {
    let (mut commands, mut stale, mut steps) =
        (Groups::default(), Groups::default(), Groups::default());
    for line in lines {
        let Ok(line) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(command) = line["command"].as_str() else {
            continue;
        };
        let text = |key: &str| line[key].as_str().unwrap_or_default().to_owned();
        let runner = line["shown"]["as"] == "runner";
        if let Some(ms) = line["ms"].as_u64().filter(|_| !runner) {
            let named = vec![
                ("bay.command", command.to_owned()),
                ("bay.actor", text("actor")),
                ("bay.decision", text("decision")),
            ];
            commands.add(named, ms);
        }
        if let Some(stale_s) = line["stale_s"].as_u64() {
            stale.add(
                vec![("bay.command", command.to_owned())],
                stale_s.saturating_mul(1000),
            );
        }
        for (key, value) in line["parts"].as_object().into_iter().flatten() {
            if let (Some(step), Some(ms)) = (key.strip_suffix("_ms"), value.as_u64()) {
                let named = vec![
                    ("bay.command", command.to_owned()),
                    ("bay.step", step.to_owned()),
                ];
                steps.add(named, ms);
            }
        }
    }
    if commands.0.is_empty() && stale.0.is_empty() && steps.0.is_empty() {
        return None;
    }
    let mut metrics = Metrics {
        now,
        list: Vec::new(),
    };
    metrics.add(
        (
            "bay.command.duration",
            "s",
            "How long a bay command took on this machine, start to end.",
        ),
        "summary",
        commands.points(since, now),
    );
    metrics.add(
        (
            "bay.read.staleness",
            "s",
            "How old the view of the remote a read on this machine answered with was.",
        ),
        "summary",
        stale.points(since, now),
    );
    metrics.add(
        (
            "bay.command.part.duration",
            "s",
            "How long a step a bay command names took on this machine.",
        ),
        "summary",
        steps.points(since, now),
    );
    Some(resource(vec![attr("host.name", name)], metrics.list))
}

/// Milliseconds by the attributes they were read with: each group one Summary point.
#[derive(Default)]
struct Groups(BTreeMap<Vec<(&'static str, String)>, Vec<u64>>);

impl Groups {
    fn add(&mut self, named: Vec<(&'static str, String)>, ms: u64) {
        self.0.entry(named).or_default().push(ms);
    }

    /// One Summary point a group, in seconds, over the window from `since` to `now`. An
    /// attribute with no value is left out: a line written before G1222 names no actor.
    fn points(self, since: u64, now: u64) -> Vec<Option<Value>> {
        let seconds = |ms: u64| double(ms) / 1000.0;
        let window = window_name(now.saturating_sub(since));
        self.0
            .into_iter()
            .map(|(named, mut ms)| {
                ms.sort_unstable();
                let mut attributes: Vec<Value> = named
                    .iter()
                    .filter(|(_, value)| !value.is_empty())
                    .map(|(key, value)| attr(key, value))
                    .collect();
                attributes.push(attr("bay.window", &window));
                Some(json!({
                    "attributes": attributes,
                    "startTimeUnixNano": nanos(since),
                    "timeUnixNano": nanos(now),
                    "count": ms.len().to_string(),
                    "sum": seconds(ms.iter().sum()),
                    "quantileValues": [
                        {"quantile": 0.5, "value": seconds(crate::flow::percentile(&ms, 50))},
                        {"quantile": 0.9, "value": seconds(crate::flow::percentile(&ms, 90))},
                    ],
                }))
            })
            .collect()
    }
}

/// One OTLP resource of bay, with `attributes` beside its service's, holding `metrics`.
fn resource(attributes: Vec<Value>, metrics: Vec<Value>) -> Value {
    let mut all = vec![
        attr("service.name", "bay"),
        attr("service.version", crate::version::BAY),
    ];
    all.extend(attributes);
    let mut resource = json!({
        "resource": {"attributes": all},
        "scopeMetrics": [{
            "scope": {"name": "bay", "version": crate::version::BAY},
            "metrics": [],
        }],
    });
    resource["scopeMetrics"][0]["metrics"] = Value::Array(metrics);
    resource
}

/// Why `result`, a listing, holds no flow of work to export: what [`document`] cannot write.
#[must_use]
pub fn unread(result: &BayResult) -> String {
    let flow = result
        .detail
        .as_ref()
        .and_then(|detail| detail.get("flow"))
        .cloned()
        .unwrap_or(Value::Null);
    match flow["unread"].as_str() {
        Some(why) => format!("the flow of work was not read: {why}"),
        None => "the result holds no flow of work (detail.flow)".to_owned(),
    }
}

/// The metrics of one document, each written as it is added.
struct Metrics {
    now: u64,
    list: Vec<Value>,
}

impl Metrics {
    /// Adds metric `name` of `kind` (`gauge`, `sum` or `summary`) with `points`, the
    /// absent ones left out; a metric with no point is not written.
    fn add(
        &mut self,
        (name, unit, about): (&str, &str, &str),
        kind: &str,
        points: Vec<Option<Value>>,
    ) {
        let points: Vec<Value> = points.into_iter().flatten().collect();
        if points.is_empty() {
            return;
        }
        let mut data = json!({"dataPoints": points});
        if kind == "sum" {
            data["aggregationTemporality"] = json!(CUMULATIVE);
            data["isMonotonic"] = json!(false);
        }
        let mut metric = json!({"name": name, "unit": unit, "description": about});
        metric[kind] = data;
        self.list.push(metric);
    }

    /// A number point of `value` (a whole number, or a fraction), at now; `None` when `value`
    /// is no number.
    fn number(&self, value: &Value, attributes: Vec<Value>) -> Option<Value> {
        let mut point = json!({"attributes": [], "timeUnixNano": nanos(self.now)});
        point["attributes"] = Value::Array(attributes);
        if let Some(whole) = value.as_u64() {
            point["asInt"] = json!(whole.to_string());
        } else {
            point["asDouble"] = json!(value.as_f64()?);
        }
        Some(point)
    }

    /// A Summary point of `spread` (`{p50, p90, sum, <count>}`, each key with `suffix`, as
    /// [`crate::flow`] and [`crate::eta::run_spread`] write one) over the window that began at
    /// `start`; `None` when the spread is null or lacks one of them.
    fn spread(
        &self,
        spread: &Value,
        (count, suffix): (&str, &str),
        start: u64,
        attributes: Vec<Value>,
    ) -> Option<Value> {
        let read = |key: &str| spread[format!("{key}{suffix}")].as_u64();
        let (p50, p90, sum, count) = (
            read("p50")?,
            read("p90")?,
            read("sum")?,
            spread[count].as_u64()?,
        );
        let mut point = json!({
            "attributes": [],
            "startTimeUnixNano": nanos(start),
            "timeUnixNano": nanos(self.now),
            "count": count.to_string(),
            "sum": double(sum),
            "quantileValues": [
                {"quantile": 0.5, "value": double(p50)},
                {"quantile": 0.9, "value": double(p90)},
            ],
        });
        point["attributes"] = Value::Array(attributes);
        Some(point)
    }

    /// [`Metrics::spread`] of a flow spread over the window of `window_s` that ends now.
    fn window(
        &self,
        spread: &Value,
        count: &str,
        window_s: u64,
        mut attributes: Vec<Value>,
    ) -> Option<Value> {
        attributes.push(attr("bay.window", &window_name(window_s)));
        self.spread(
            spread,
            (count, ""),
            self.now.saturating_sub(window_s),
            attributes,
        )
    }
}

/// The flow's week ([`crate::flow::CYCLE_S`]).
const WEEK: u64 = crate::flow::CYCLE_S;
/// The flow's `recent` window ([`crate::flow::RECENT_S`]).
const RECENT: u64 = crate::flow::RECENT_S;

/// The changes: how many are open ([`by_actor`]: by actor); their cycle time; the oldest; the
/// approvals.
fn changes(metrics: &mut Metrics, flow: &Value, url: Option<&str>) {
    let open = url.and_then(|url| {
        let mut attributes = vec![
            attr("vcs.change.state", "open"),
            attr("vcs.repository.url.full", url),
        ];
        if let Some(name) = repository_name(url) {
            attributes.push(attr("vcs.repository.name", name));
        }
        metrics.number(&flow["live"], attributes)
    });
    metrics.add(
        (
            "vcs.change.count",
            "{change}",
            "The changes open in the repository.",
        ),
        "sum",
        vec![open],
    );
    by_actor(metrics, flow);
    let cycle = metrics.window(&flow["cycle_time_s"], "merged", WEEK, Vec::new());
    metrics.add(
        (
            "bay.change.cycle_time",
            "s",
            "Start to merge, of the changes merged in the window.",
        ),
        "summary",
        vec![cycle],
    );
    let oldest = metrics.number(&flow["oldest_live"]["age_s"], Vec::new());
    metrics.add(
        (
            "bay.change.oldest_age",
            "s",
            "The age of the oldest live change.",
        ),
        "gauge",
        vec![oldest],
    );
    let waiting = &flow["waiting_approval"];
    let count = metrics.number(&waiting["count"], Vec::new());
    metrics.add(
        (
            "bay.approval.waiting",
            "{change}",
            "The live changes that wait for a person's approval.",
        ),
        "gauge",
        vec![count],
    );
    let age = metrics.number(&waiting["age_s"], Vec::new());
    metrics.add(
        (
            "bay.approval.oldest_age",
            "s",
            "How long the oldest of them has waited.",
        ),
        "gauge",
        vec![age],
    );
}

/// The changes of each actor: live, merged in the window, their cycle time and their land
/// requests per merge.
fn by_actor(metrics: &mut Metrics, flow: &Value) {
    let actors: Vec<&Value> = flow["by_actor"].as_array().into_iter().flatten().collect();
    let actor = |row: &Value| vec![attr("bay.actor", row["actor"].as_str().unwrap_or_default())];
    let live = actors
        .iter()
        .map(|row| metrics.number(&row["live"], actor(row)))
        .collect();
    metrics.add(
        (
            "bay.actor.change.live",
            "{change}",
            "The live changes of an actor.",
        ),
        "gauge",
        live,
    );
    let merged = actors
        .iter()
        .map(|row| {
            let mut attributes = actor(row);
            attributes.push(attr("bay.window", &window_name(WEEK)));
            metrics.number(&row["merged"], attributes)
        })
        .collect();
    metrics.add(
        (
            "bay.actor.change.merged",
            "{change}",
            "The changes of an actor merged in the window.",
        ),
        "gauge",
        merged,
    );
    let cycles = actors
        .iter()
        .map(|row| metrics.window(&row["cycle_time_s"], "merged", WEEK, actor(row)))
        .collect();
    metrics.add(
        (
            "bay.actor.change.cycle_time",
            "s",
            "Start to merge, of an actor's changes merged in the window.",
        ),
        "summary",
        cycles,
    );
    let submits = actors
        .iter()
        .map(|row| metrics.window(&row["submits"], "merged", WEEK, actor(row)))
        .collect();
    metrics.add(
        (
            "bay.actor.merge.submits",
            "{submit}",
            "Land requests per merge, of an actor's merges in the window.",
        ),
        "summary",
        submits,
    );
}

/// The merges: their queue wait, time to main and its parts, rate, CPU and rework.
fn merges(metrics: &mut Metrics, flow: &Value) {
    let recent = &flow["recent"];
    let waits = vec![
        metrics.window(&flow["queue_wait_s"], "merged", WEEK, Vec::new()),
        metrics.window(&recent["queue_wait_s"], "merged", RECENT, Vec::new()),
    ];
    metrics.add(
        (
            "bay.merge.queue_wait",
            "s",
            "Request to the first claim, of the merges in the window.",
        ),
        "summary",
        waits,
    );
    let total = metrics.window(&recent["total_s"], "merged", RECENT, Vec::new());
    metrics.add(
        (
            "bay.merge.duration",
            "s",
            "Request to main, of the merges in the window.",
        ),
        "summary",
        vec![total],
    );
    let rework = metrics.window(&recent["rework_s"], "merged", RECENT, Vec::new());
    metrics.add(
        (
            "bay.merge.rework",
            "s",
            "First claim to last claim, where work was done again.",
        ),
        "summary",
        vec![rework],
    );
    let last = metrics.window(&recent["final_s"], "merged", RECENT, Vec::new());
    metrics.add(
        (
            "bay.merge.final",
            "s",
            "Last claim to main, of the merges in the window.",
        ),
        "summary",
        vec![last],
    );
    let recent_window = || vec![attr("bay.window", &window_name(RECENT))];
    let rate = metrics.number(&recent["per_hour"], recent_window());
    metrics.add(
        (
            "bay.merge.rate",
            "{merge}/h",
            "Merges an hour over the window.",
        ),
        "gauge",
        vec![rate],
    );
    let cpu = metrics.window(&flow["cpu_s"], "merged", WEEK, Vec::new());
    metrics.add(
        (
            "bay.merge.cpu",
            "s",
            "The CPU of a merge's checks, of the merges in the window.",
        ),
        "summary",
        vec![cpu],
    );
    let submits = metrics.window(&flow["submits"], "merged", WEEK, Vec::new());
    metrics.add(
        (
            "bay.merge.submits",
            "{submit}",
            "Land requests per merge: one, and one more for each refusal.",
        ),
        "summary",
        vec![submits],
    );
    let causes = recent["rework"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(cause, count)| {
            let mut attributes = recent_window();
            attributes.push(attr("bay.cause", cause));
            metrics.number(count, attributes)
        })
        .collect();
    metrics.add(
        (
            "bay.merge.reworks",
            "{rework}",
            "Rework of the merges in the window, by cause.",
        ),
        "gauge",
        causes,
    );
}

/// The checks: how long a run takes, the check time no merge used, carried records and units.
fn checks(metrics: &mut Metrics, flow: &Value) {
    let runs = metrics.window(&flow["check_time_s"], "runs", WEEK, Vec::new());
    metrics.add(
        (
            "bay.check.duration",
            "s",
            "One check run, of the merges in the window.",
        ),
        "summary",
        vec![runs],
    );
    let unused = &flow["recent"]["unused_checks"];
    let used = unused["check_s"]
        .as_u64()
        .zip(unused["unused_s"].as_u64())
        .map(|(all, unused)| json!(all.saturating_sub(unused)));
    let mut kinds = vec![("used", used.unwrap_or(Value::Null))];
    for kind in ["redone", "stopped", "batch", "other"] {
        kinds.push((kind, unused["by_kind"][kind].clone()));
    }
    let time = kinds
        .iter()
        .map(|(kind, seconds)| {
            metrics.number(
                seconds,
                vec![
                    attr("bay.window", &window_name(RECENT)),
                    attr("bay.use", kind),
                ],
            )
        })
        .collect();
    metrics.add(
        (
            "bay.check.time",
            "s",
            "Check time of the merges in the window, by what used it.",
        ),
        "gauge",
        time,
    );
    let week = || attr("bay.window", &window_name(WEEK));
    let split = |whole: &Value, part: &Value| -> [Value; 2] {
        let rest = whole
            .as_u64()
            .zip(part.as_u64())
            .map_or(Value::Null, |(whole, part)| {
                json!(whole.saturating_sub(part))
            });
        [part.clone(), rest]
    };
    let [carried, run] = split(&flow["carried"]["runs"], &flow["carried"]["carried"]);
    let records = vec![
        metrics.number(&carried, vec![week(), attr("bay.carried", "true")]),
        metrics.number(&run, vec![week(), attr("bay.carried", "false")]),
    ];
    metrics.add(
        (
            "bay.check.records",
            "{record}",
            "Check records of the merges in the window, carried or run.",
        ),
        "gauge",
        records,
    );
    let [reused, ran] = split(&flow["units"]["total"], &flow["units"]["reused"]);
    let units = vec![
        metrics.number(&reused, vec![week(), attr("bay.reused", "true")]),
        metrics.number(&ran, vec![week(), attr("bay.reused", "false")]),
    ];
    metrics.add(
        (
            "bay.check.units",
            "{unit}",
            "Test units of the merges in the window, reused or run.",
        ),
        "gauge",
        units,
    );
}

/// Each check environment: the changes that wait for it, its runners, when it clears, and how
/// long each of its checks ran.
fn environments(metrics: &mut Metrics, flow: &Value) {
    let rows: Vec<&Value> = flow["environments"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let place = |row: &Value| {
        vec![attr(
            "bay.environment",
            row["environment"].as_str().unwrap_or_default(),
        )]
    };
    let waiting = rows
        .iter()
        .map(|row| metrics.number(&row["waiting"], place(row)))
        .collect();
    metrics.add(
        (
            "bay.environment.waiting",
            "{change}",
            "Places in line whose change may wake a check there.",
        ),
        "gauge",
        waiting,
    );
    let mut runners = Vec::new();
    for row in &rows {
        let (live, busy) = (&row["runners"]["live"], &row["runners"]["busy"]);
        let available = live
            .as_u64()
            .zip(busy.as_u64())
            .map_or(Value::Null, |(live, busy)| json!(live.saturating_sub(busy)));
        for (state, count) in [("available", available), ("busy", busy.clone())] {
            let mut attributes = place(row);
            attributes.push(attr("cicd.worker.state", state));
            runners.push(metrics.number(&count, attributes));
        }
    }
    metrics.add(
        (
            "bay.environment.runners",
            "{runner}",
            "The live runners that serve the environment.",
        ),
        "gauge",
        runners,
    );
    let clears = rows
        .iter()
        .map(|row| metrics.number(&row["clears_in_s"], place(row)))
        .collect();
    metrics.add(
        (
            "bay.environment.clears_in",
            "s",
            "How long its runners take to check every change waiting for it.",
        ),
        "gauge",
        clears,
    );
    let mut durations = Vec::new();
    for row in &rows {
        for check in row["checks"].as_array().into_iter().flatten() {
            let mut attributes = place(row);
            attributes.push(attr(
                "bay.check",
                check["check"].as_str().unwrap_or_default(),
            ));
            attributes.push(attr("bay.window", &window_name(crate::eta::WINDOW_S)));
            let start = metrics.now.saturating_sub(crate::eta::WINDOW_S);
            durations.push(metrics.spread(&check["ran"], ("runs", "_s"), start, attributes));
        }
    }
    metrics.add(
        (
            "bay.environment.check.duration",
            "s",
            "One run of a check of the environment, at a merge's last attempt.",
        ),
        "summary",
        durations,
    );
}

/// The merges by the configuration they ran under (G1219): the bay version and the policy.
fn configurations(metrics: &mut Metrics, flow: &Value) {
    let rows: Vec<&Value> = flow["configurations"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let named = |row: &Value| -> Vec<Value> {
        row["configuration"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| {
                let text = value
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| value.as_u64().map(|whole| whole.to_string()))?;
                // The record names the bay version `bay`: here it is `bay.configuration.version`.
                let key = if key == "bay" {
                    "version"
                } else {
                    key.as_str()
                };
                Some(attr(&format!("bay.configuration.{key}"), &text))
            })
            .collect()
    };
    for (key, name, about) in [
        (
            "total_s",
            "bay.configuration.merge.duration",
            "Request to main, of the merges under the configuration.",
        ),
        (
            "queue_wait_s",
            "bay.configuration.merge.queue_wait",
            "Request to the first claim, of the merges under the configuration.",
        ),
        (
            "rework_s",
            "bay.configuration.merge.rework",
            "First claim to last claim, of the merges under the configuration.",
        ),
    ] {
        let points = rows
            .iter()
            .map(|row| {
                let start = row["from_at"].as_u64()?;
                metrics.spread(&row[key], ("merged", ""), start, named(row))
            })
            .collect();
        metrics.add((name, "s", about), "summary", points);
    }
    let rates = rows
        .iter()
        .map(|row| metrics.number(&row["per_hour"], named(row)))
        .collect();
    metrics.add(
        (
            "bay.configuration.merge.rate",
            "{merge}/h",
            "Merges an hour over the configuration's span.",
        ),
        "gauge",
        rates,
    );
    let unused = rows
        .iter()
        .map(|row| metrics.number(&row["unused_checks"]["unused_pct"], named(row)))
        .collect();
    metrics.add(
        (
            "bay.configuration.check.unused",
            "%",
            "The share of check time no merge used, under the configuration.",
        ),
        "gauge",
        unused,
    );
}

/// An OTLP attribute of a string value.
pub(crate) fn attr(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

/// `secs` (Unix seconds) in Unix nanoseconds, as OTLP/JSON writes a 64-bit number: a string.
fn nanos(secs: u64) -> String {
    format!("{secs}000000000")
}

/// A whole number as an OTLP double.
#[allow(clippy::cast_precision_loss)]
fn double(whole: u64) -> f64 {
    whole as f64
}

/// A window's name: `7d`, `6h`, or `90s`.
fn window_name(secs: u64) -> String {
    match secs {
        0 => "0s".to_owned(),
        _ if secs.is_multiple_of(86_400) => format!("{}d", secs / 86_400),
        _ if secs.is_multiple_of(3600) => format!("{}h", secs / 3600),
        _ => format!("{secs}s"),
    }
}

/// `url` with no user name or password in it: OpenTelemetry's `vcs.repository.url.full` never
/// holds credentials. An scp-like `user@host:path` names a login, not a secret, and stays.
pub(crate) fn without_credentials(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, path) = rest
        .split_once('/')
        .map_or((rest, None), |(authority, path)| (authority, Some(path)));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    match path {
        Some(path) => format!("{scheme}://{host}/{path}"),
        None => format!("{scheme}://{host}"),
    }
}

/// The repository's name in `url`: its last path part, without `.git`.
pub(crate) fn repository_name(url: &str) -> Option<&str> {
    let last = url.trim_end_matches('/').rsplit(['/', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_loses_its_credentials_and_names_its_repository() {
        assert_eq!(
            without_credentials("https://bot:tok@example.com/org/app.git"),
            "https://example.com/org/app.git"
        );
        assert_eq!(
            without_credentials("https://example.com"),
            "https://example.com"
        );
        assert_eq!(
            without_credentials("git@example.com:org/app.git"),
            "git@example.com:org/app.git"
        );
        assert_eq!(without_credentials("/srv/git/app.git"), "/srv/git/app.git");
        assert_eq!(
            repository_name("https://example.com/org/app.git"),
            Some("app")
        );
        assert_eq!(repository_name("git@example.com:app.git"), Some("app"));
        assert_eq!(repository_name("/srv/git/app/"), Some("app"));
    }

    /// GIVEN a machine's lines: a status read, a runner's hour, a host's pre-receive with its
    /// steps, and a line written before G1222
    /// WHEN its resource is read
    /// THEN each command's time is a point, the runner's hour none, the read its staleness, and
    /// each named step its own point.
    #[test]
    fn a_machine_names_its_commands_reads_and_steps() {
        let lines: Vec<String> = [
            json!({"command": "status", "actor": "alice", "decision": "ok", "ms": 1500, "stale_s": 30}),
            json!({"command": "runner", "decision": "ok", "ms": 3_600_000, "shown": {"as": "runner"}}),
            json!({"command": "host pre-receive", "decision": "ok", "ms": 400,
                   "parts": {"judge_ms": 12, "forward_ms": 340, "until": "hour"}}),
            json!({"command": "status", "decision": "ok", "ms": 500}),
        ]
        .iter()
        .map(Value::to_string)
        .collect();
        let resource = machine_of(&lines, "box-1", 100, 100 + RECENT).unwrap();
        assert_eq!(
            resource["resource"]["attributes"][2],
            attr("host.name", "box-1")
        );
        let metrics = resource["scopeMetrics"][0]["metrics"].as_array().unwrap();
        let points = |name: &str| -> Vec<Value> {
            let metric = metrics
                .iter()
                .find(|metric| metric["name"] == name)
                .unwrap();
            metric["summary"]["dataPoints"].as_array().unwrap().clone()
        };
        let named = |point: &Value| -> Vec<String> {
            point["attributes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|attribute| attribute["key"].as_str().unwrap().to_owned())
                .collect()
        };
        let commands = points("bay.command.duration");
        // host pre-receive, status of no actor, status by alice; the runner's hour is none.
        assert_eq!(commands.len(), 3, "{commands:?}");
        assert_eq!(commands[1]["sum"], 0.5);
        assert_eq!(
            named(&commands[1]),
            ["bay.command", "bay.decision", "bay.window"]
        );
        assert_eq!(commands[2]["sum"], 1.5);
        assert_eq!(
            named(&commands[2]),
            ["bay.command", "bay.actor", "bay.decision", "bay.window"]
        );
        let stale = points("bay.read.staleness");
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0]["quantileValues"][0]["value"], 30.0);
        let steps = points("bay.command.part.duration");
        assert_eq!(steps.len(), 2, "{steps:?}");
        assert_eq!(steps[0]["attributes"][1], attr("bay.step", "forward"));
        assert_eq!(steps[0]["sum"], 0.34);
        assert_eq!(steps[1]["attributes"][1], attr("bay.step", "judge"));
        assert_eq!(steps[0]["startTimeUnixNano"], "100000000000");
    }

    #[test]
    fn a_window_is_named_in_its_largest_whole_unit() {
        assert_eq!(window_name(7 * 86_400), "7d");
        assert_eq!(window_name(6 * 3600), "6h");
        assert_eq!(window_name(90), "90s");
    }

    #[test]
    fn a_spread_with_no_sum_is_no_point_and_a_metric_with_no_point_is_not_written() {
        let mut metrics = Metrics {
            now: 100,
            list: Vec::new(),
        };
        let partial = json!({"p50": 1, "p90": 2, "merged": 3});
        assert_eq!(metrics.window(&partial, "merged", 10, Vec::new()), None);
        metrics.add(("bay.x", "s", "x"), "summary", vec![None]);
        assert_eq!(metrics.list, Vec::<Value>::new());
        let whole = json!({"p50": 1, "p90": 2, "merged": 3, "sum": 5});
        let point = metrics.window(&whole, "merged", 10, Vec::new()).unwrap();
        assert_eq!(point["startTimeUnixNano"], "90000000000");
        assert_eq!(point["count"], "3");
        assert_eq!(point["sum"], 5.0);
        assert_eq!(point["quantileValues"][1]["value"], 2.0);
    }
}
