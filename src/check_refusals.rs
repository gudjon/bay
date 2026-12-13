//! `bay status --checks` (G1164): how often each check refused a change in the last [`DAYS`]
//! days, and its newest refusal, so a reader tells a check that catches failures from one that
//! never refused anything without reading the runners' logs by hand.
//!
//! It reads the refusal events every runner writes to its log ([`crate::log::refusals_since`]):
//! one event a refused candidate, however often and by whom it was written. A `CHECK_FAILED`
//! refusal counts once as `refused` for each check it names failing; a `CHECK_FLAKY` one counts
//! once as `flaky` for each check it names failing, so flakes stay apart. A row its refusal names
//! `not_run` or `unknown` never counts: that check did not answer. A refusal that names no
//! failing check counts in `unnamed`: a runner pass wrote it, with no detail, for a refusal the
//! logs lacked, as when the runner that reached it stopped before it logged it. A refusal its
//! author's own `bay merge --wait` reached is logged at once with its checks (G1165). A check
//! the policy at main's tip no longer has is a row of its own, with `stage` `null`. A
//! refusal names a check by its id, so two environments of one check share its counts.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::repo::Repo;
use crate::result::{BayResult, Reason};

/// The window, in days: a month.
pub const DAYS: u64 = 30;
/// One day, in seconds.
const DAY_S: u64 = 86_400;

#[must_use]
pub fn checks(dir: &Path) -> BayResult {
    run(dir).unwrap_or_else(BayResult::failed)
}

fn run(dir: &Path) -> Result<BayResult, String> {
    let repo = Repo::open(dir)?;
    let git = &repo.git;
    let trunk = repo.fetch_trunk().map_err(|error| error.message())?;
    crate::log::fetch(&repo);
    let since = crate::clock::unix_of(&crate::clock::now_rfc3339())
        .unwrap_or_default()
        .saturating_sub(DAYS * DAY_S);
    let tally = tally(&crate::log::refusals_since(git, since)?, since);
    let entries: Vec<Entry> = crate::policy::load_at(git, &trunk)?
        .map(|policy| policy.checks)
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| !entry.is_approval())
        .map(|entry| Entry {
            id: entry.id,
            environment: entry.environment,
            stage: json!(entry.stage),
        })
        .collect();
    Ok(BayResult::ok(json!({
        "trunk": trunk,
        "days": DAYS,
        "since": crate::clock::rfc3339_of(since),
        "checks": rows(&entries, &tally),
        "unnamed": tally.unnamed,
    })))
}

/// One check of the policy at main's tip that bay runs: its id, environment and stage.
struct Entry {
    id: String,
    environment: String,
    stage: Value,
}

/// What one check's refusals in the window were: how many refused a change, how many were
/// flaky, and the newest that refused.
#[derive(Clone, Debug, Default, PartialEq)]
struct Found {
    refused: u64,
    flaky: u64,
    last: Option<Value>,
}

/// Every check's [`Found`], by id, and the refusals that named no failing check.
#[derive(Debug, Default, PartialEq)]
struct Tally {
    checks: BTreeMap<String, Found>,
    unnamed: u64,
}

/// The [`Tally`] of `events`, each refusal at or after `since` once.
fn tally(events: &[Value], since: u64) -> Tally {
    let mut out = Tally::default();
    // Oldest first, so a check's last refusal read is its newest.
    let mut events: Vec<(u64, &Value)> = events
        .iter()
        .filter_map(|event| Some((crate::clock::unix_of(event["at"].as_str()?)?, event)))
        .filter(|(at, _)| *at >= since)
        .collect();
    events.sort_by_key(|(at, _)| *at);
    for (_, event) in events {
        let reason = event["reason"].as_str().and_then(Reason::from_code);
        let flaky = match (event["kind"].as_str(), reason) {
            (Some("check_failed"), _) => false,
            (Some("refused"), Some(Reason::CheckFlaky)) => true,
            _ => continue,
        };
        // Each check its refusal names failing, once, with the first row naming it.
        let mut failing: BTreeMap<&str, &Value> = BTreeMap::new();
        for row in event["detail"]["checks"].as_array().into_iter().flatten() {
            if let Some(check) = row["check"].as_str()
                && row["verdict"] == "product_failure"
            {
                failing.entry(check).or_insert(row);
            }
        }
        if failing.is_empty() {
            out.unnamed += 1;
            continue;
        }
        for (check, row) in failing {
            let found = out.checks.entry(check.to_owned()).or_default();
            if flaky {
                found.flaky += 1;
                continue;
            }
            found.refused += 1;
            found.last = Some(json!({
                "at": event["at"],
                "change": event["change"],
                "candidate": event["candidate"],
                "why": why(row),
            }));
        }
    }
    out
}

/// What a refusal's row says failed: the record's own `why`, else its first failing unit's
/// reason; `null` when it says neither.
fn why(row: &Value) -> Value {
    if row["why"].is_string() {
        return row["why"].clone();
    }
    row["reasons"][0]["reason"].clone()
}

/// One row a check of `entries`, in the policy's order, then one a check the refusals name that
/// the policy no longer has, with `environment` and `stage` `null`.
fn rows(entries: &[Entry], tally: &Tally) -> Vec<Value> {
    let row = |check: &str, environment: Value, stage: Value| {
        let found = tally.checks.get(check).cloned().unwrap_or_default();
        json!({
            "check": check,
            "environment": environment,
            "stage": stage,
            "refused": found.refused,
            "flaky": found.flaky,
            "last": found.last,
        })
    };
    let mut rows: Vec<Value> = entries
        .iter()
        .map(|entry| row(&entry.id, json!(entry.environment), entry.stage.clone()))
        .collect();
    for check in tally.checks.keys() {
        if !entries.iter().any(|entry| entry.id == *check) {
            rows.push(row(check, Value::Null, Value::Null));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Entry, rows, tally};

    fn refusal(kind: &str, reason: &str, change: &str, at: &str, checks: Value) -> Value {
        let mut event = json!({
            "schema": "bay.event/1",
            "id": format!("evt_{change}_{at}"),
            "at": at,
            "kind": kind,
            "change": change,
            "candidate": format!("{change}.1.1"),
            "reason": reason,
            "detail": {},
        });
        event["detail"]["checks"] = checks;
        event
    }

    fn failed(check: &str) -> Value {
        json!({"check": check, "verdict": "product_failure", "why": null,
            "reasons": [{"unit": "u", "verdict": "product_failure", "reason": format!("{check} broke")}]})
    }

    const SINCE: u64 = 1_764_547_200; // 2025-12-01T00:00:00Z

    #[test]
    fn a_failed_refusal_counts_for_each_failing_check_once_and_a_flaky_one_apart() {
        // GIVEN two refusals by tests (one with two rows for it, one naming lint not run), a
        // flaky refusal by tests, one naming no check, one that is no check's, and one before
        // the window
        let events = [
            refusal(
                "check_failed",
                "CHECK_FAILED",
                "a",
                "2025-12-02T10:00:00Z",
                json!([failed("tests"), failed("tests"), {"check": "lint", "verdict": "not_run"}]),
            ),
            refusal(
                "check_failed",
                "CHECK_FAILED",
                "b",
                "2025-12-03T10:00:00Z",
                json!([failed("tests")]),
            ),
            refusal(
                "refused",
                "CHECK_FLAKY",
                "c",
                "2025-12-04T10:00:00Z",
                json!([failed("tests")]),
            ),
            refusal(
                "check_failed",
                "CHECK_FAILED",
                "d",
                "2025-12-05T10:00:00Z",
                Value::Null,
            ),
            refusal(
                "refused",
                "MERGE_CONFLICT",
                "e",
                "2025-12-05T10:00:00Z",
                Value::Null,
            ),
            refusal(
                "check_failed",
                "CHECK_FAILED",
                "f",
                "2025-11-30T10:00:00Z",
                json!([failed("tests")]),
            ),
        ];
        // WHEN they are tallied
        let tally = tally(&events, SINCE);
        // THEN tests refused two changes, one flaky apart, lint none, and one names no check
        let tests = &tally.checks["tests"];
        assert_eq!((tests.refused, tests.flaky), (2, 1), "{tally:?}");
        assert!(!tally.checks.contains_key("lint"), "{tally:?}");
        assert_eq!(tally.unnamed, 1, "{tally:?}");
        // AND its last refusal is the newest that refused, never the flaky one
        let last = tests.last.as_ref().unwrap();
        assert_eq!(last["change"], "b", "{last}");
        assert_eq!(last["at"], "2025-12-03T10:00:00Z", "{last}");
        assert_eq!(last["why"], "tests broke", "{last}");
    }

    #[test]
    fn every_check_of_the_policy_is_a_row_and_a_retired_one_follows() {
        // GIVEN a policy of tests and a post check, and a refusal by a check it no longer has
        let events = [refusal(
            "check_failed",
            "CHECK_FAILED",
            "a",
            "2025-12-02T10:00:00Z",
            json!([failed("old")]),
        )];
        let entries = [
            Entry {
                id: "tests".to_owned(),
                environment: "local".to_owned(),
                stage: json!("pre"),
            },
            Entry {
                id: "suite".to_owned(),
                environment: "local".to_owned(),
                stage: json!("post"),
            },
        ];
        // WHEN the rows are made
        let rows = rows(&entries, &tally(&events, SINCE));
        // THEN each policy check is a row with no refusal, and the retired one follows
        let named: Vec<(&Value, &Value, &Value)> = rows
            .iter()
            .map(|row| (&row["check"], &row["stage"], &row["refused"]))
            .collect();
        assert_eq!(
            named,
            vec![
                (&json!("tests"), &json!("pre"), &json!(0)),
                (&json!("suite"), &json!("post"), &json!(0)),
                (&json!("old"), &Value::Null, &json!(1)),
            ]
        );
        assert!(rows[0]["last"].is_null(), "{rows:?}");
    }
}
