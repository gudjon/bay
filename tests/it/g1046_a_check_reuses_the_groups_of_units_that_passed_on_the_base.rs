//! G1046 (plan row S5, the tier "test units"): a check with `reuse = "units"` does not run again
//! the groups of units that passed on the base. Its adapter keys each group of units
//! (`unit_keys`); bay offers the next run each group whose every unit passed in the base's
//! record, with its key (the request's `reusable`), and copies the units of each group the
//! result names in `reused`. They count toward the minimum. A claim of reuse that bay did not
//! offer makes the run `unknown`, and a check without `reuse` is offered nothing.
//!
//! The adapter keys group `a::` by `a/key` and group `b::` by `b/key`; each group holds two
//! units. `conf/mode` says what it reuses: `honest` reuses each group offered with its key,
//! `claim` claims `a::` whatever bay offered and runs two more units (`c::t1`, `c::t2`), so a
//! run that took the claim would reach the minimum, and `never` reuses nothing and fails when
//! bay offers anything.
//!
//! Guards to mutate (each makes a case fail):
//! - `src/publish.rs` `reusable_of`: `None => base_records(ctx, policy, base_tree),` (make it
//!   `Ok(Vec::new())`: nothing is offered, and `a::` runs again);
//! - `src/check.rs` `request`: `request["reusable"] = offer.request();` (drop it);
//! - `src/check.rs` `judge`: `units.extend(reused.units);` (drop it: 2 units of a minimum of 4);
//! - `src/check/reuse.rs` `judged`: the `else` that returns "which bay did not offer" (make it
//!   `continue`: the claim with no offer reaches the minimum and lands);
//! - `src/timing.rs`: `"units_reused": record.units_reused(),` (drop it);
//! - `src/flow.rs` `flow`: `"units": reused_units(&published),` (drop it);
//! - `src/check.rs` `judge`: `crate::cache::count(crate::cache::UNITS, copied, ran);` (drop it:
//!   the store's lines count no unit of the units tier, G1187).

// Each case runs shell scripts (the adapter), so these run on Unix only.
#![cfg(unix)]

use crate::g738_a_command_records_where_its_time_went::lines;
use crate::support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{TestBox, result_json};

/// The policy: one pre check `tests` with a minimum of 4 units, with `reuse` when `reuse` is
/// set.
fn policy(reuse: bool) -> String {
    let extra = if reuse { "reuse = \"units\"\n" } else { "" };
    format!(
        "revision = 1\n\n[[check]]\nid = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 4\ntimeout_s = 60\n{extra}"
    )
}

/// The adapter (see the module header).
const ADAPTER: &str = r#"#!/bin/sh
req=$(cat)
commit=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\1/p')
tree=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\2/p')
mode=$(cat conf/mode)
keys=""
reused=""
checks=""
ran=0
for g in a b; do
  k=$(cat "$g/key")
  keys="$keys${keys:+,}\"$g::\":\"$k\""
  take=""
  if [ "$mode" = claim ]; then
    [ "$g" = a ] && take=y
  elif [ "$mode" = honest ] && printf '%s' "$req" | grep -q "\"$g::\":\"$k\""; then
    take=y
  fi
  if [ -n "$take" ]; then
    reused="$reused${reused:+,}\"$g::\""
  else
    checks="$checks${checks:+,}{\"id\":\"$g::t1\",\"verdict\":\"pass\"},{\"id\":\"$g::t2\",\"verdict\":\"pass\"}"
    ran=$((ran+2))
  fi
done
if [ "$mode" = claim ]; then
  checks="$checks,{\"id\":\"c::t1\",\"verdict\":\"pass\"},{\"id\":\"c::t2\",\"verdict\":\"pass\"}"
  ran=$((ran+2))
fi
if [ "$mode" = never ] && printf '%s' "$req" | grep -q '"reusable"'; then
  checks="$checks,{\"id\":\"offered\",\"verdict\":\"product_failure\"}"
  ran=$((ran+1))
fi
printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"discovered":4,"selected":%s,"completed":%s},"unit_keys":{%s},"reused":[%s],"checks":[%s]}' "$commit" "$tree" "$ran" "$ran" "$keys" "$reused" "$checks"
"#;

/// A key of 64 `c`.
fn key(c: char) -> String {
    c.to_string().repeat(64)
}

struct Line {
    test_box: TestBox,
    repo: PathBuf,
    remote: PathBuf,
}

impl Line {
    /// A trunk with the adapter in `mode`, under a policy with `reuse` when `reuse` is set.
    fn new(mode: &str, reuse: bool) -> Self {
        let test_box = TestBox::new();
        let repo = test_box.repo_any("repo");
        let remote = test_box.path().join("repo-remote.git");
        let files = vec![
            ("scripts/bay-check".to_owned(), ADAPTER.to_owned()),
            (".bay/policy.toml".to_owned(), policy(reuse)),
        ];
        let (a, b, mode) = (key('a'), key('b'), format!("{mode}\n"));
        test_box.seed_with_check(
            &repo,
            &[
                ("a/key", a.as_str()),
                ("b/key", b.as_str()),
                ("conf/mode", mode.as_str()),
            ],
            &files,
        );
        Self {
            test_box,
            repo,
            remote,
        }
    }

    /// Opens change `name` on `path`, writes `text` there, and merges it with `--wait`, run
    /// here as its author runs it: the change and the result.
    fn merge(&self, name: &str, path: &str, text: &str) -> (String, Value) {
        let started = self
            .test_box
            .bay_ok(&self.repo, &["start", name, "--paths", path]);
        let id = started["change"].as_str().unwrap().to_owned();
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        let file = view.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
        let (_, merged) = result_json(self.test_box.bay(&view).args(["merge", "--wait"]));
        (id, merged)
    }

    /// Lands change `name` on `path`, writing `text`: the change.
    fn land(&self, name: &str, path: &str, text: &str) -> String {
        let (id, merged) = self.merge(name, path, text);
        assert!(
            self.test_box.trunk_change_ids(&self.remote).contains(&id),
            "{name} lands: {merged}"
        );
        id
    }

    /// The runs of the published terminal record of change `id`, as `bay status <id>` shows it.
    fn runs(&self, id: &str) -> Vec<Value> {
        let status = self.test_box.bay_ok(&self.repo, &["status", id]);
        let record = status["detail"]["changes"][0]["terminal"]
            .as_array()
            .unwrap_or_else(|| panic!("no terminal records: {status}"))
            .iter()
            .find(|record| record["outcome"] == "merged")
            .unwrap_or_else(|| panic!("no published terminal record: {status}"))
            .clone();
        record["checks"]
            .as_array()
            .and_then(|rows| rows.last())
            .and_then(|row| row["runs"].as_array())
            .cloned()
            .unwrap_or_else(|| panic!("no runs: {record}"))
    }

    /// G1187: the hits and misses of the units tier the lines of the store and its remote
    /// count, once the hits reach `hits` or 20 s pass (a runner writes its line as it ends).
    fn units_counted(&self, hits: u64) -> (u64, u64) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let counted = [self.repo.join(".git"), self.remote.clone()]
                .iter()
                .flat_map(|common| lines(common.as_path()))
                .fold((0, 0), |(copied, ran), line| {
                    let pair = &line["cache"]["units"];
                    (
                        copied + pair[0].as_u64().unwrap_or(0),
                        ran + pair[1].as_u64().unwrap_or(0),
                    )
                });
            if counted.0 >= hits || Instant::now() > deadline {
                return counted;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// `detail.flow.units` of `bay status`.
    fn flow_units(&self) -> Value {
        let status = self.test_box.bay_ok(&self.repo, &["status"]);
        status["detail"]["flow"]["units"].clone()
    }
}

/// The sum of `field` over `runs`.
fn sum(runs: &[Value], field: &str) -> u64 {
    runs.iter()
        .map(|run| {
            run[field]
                .as_u64()
                .unwrap_or_else(|| panic!("no {field}: {runs:?}"))
        })
        .sum()
}

#[test]
fn a_check_reuses_the_groups_of_units_that_passed_on_the_base_and_runs_the_rest() {
    let line = Line::new("honest", true);

    // GIVEN a change landed with no record on its base: all 4 units ran, none reused
    let first = line.land("first", "src/one.rs", "fn one() {}\n");
    let runs = line.runs(&first);
    assert_eq!(sum(&runs, "units"), 4, "{runs:?}");
    assert_eq!(sum(&runs, "units_reused"), 0, "{runs:?}");

    // WHEN a change that changes what group b:: reads lands on it
    let second = line.land("second", "b/key", &key('c'));

    // THEN its run reused the 2 units of a::, which passed on the base with the same key, ran
    // the 2 of b::, and holds all 4
    let runs = line.runs(&second);
    assert_eq!(sum(&runs, "units"), 4, "{runs:?}");
    assert_eq!(sum(&runs, "units_reused"), 2, "{runs:?}");

    // AND the flow names the units of both landings and how many were reused
    let units = line.flow_units();
    assert_eq!(units["total"], 8, "{units}");
    assert_eq!(units["reused"], 2, "{units}");

    // AND G1187: the lines of the commands count the 2 units copied as hits of the units tier,
    // and the units run as misses
    let (hits, misses) = line.units_counted(2);
    assert!(
        hits >= 2 && misses >= 2,
        "units tier: {hits} hits, {misses} misses"
    );
}

#[test]
fn a_claim_of_reuse_that_bay_did_not_offer_is_unknown() {
    let line = Line::new("claim", true);

    // WHEN the adapter claims a:: with no record on the base to offer it from
    let (_, merged) = line.merge("claimed", "src/one.rs", "fn one() {}\n");

    // THEN the run is unknown: no offer, no reuse
    assert_eq!(merged["reason"], "CHECK_UNKNOWN", "{merged}");

    // AND the same adapter, made honest by the change, gives a result that lands
    let honest = line.land("honest", "conf/mode", "honest\n");
    assert_eq!(sum(&line.runs(&honest), "units_reused"), 0);
}

#[test]
fn a_check_without_reuse_is_offered_nothing() {
    let line = Line::new("never", false);

    // WHEN two changes land, the second on the first's record
    line.land("first", "src/one.rs", "fn one() {}\n");
    let second = line.land("second", "src/two.rs", "fn two() {}\n");

    // THEN bay offered the second run nothing (the adapter fails a run it offers anything), and
    // no unit was reused
    let runs = line.runs(&second);
    assert_eq!(sum(&runs, "units"), 4, "{runs:?}");
    assert_eq!(sum(&runs, "units_reused"), 0, "{runs:?}");
    assert_eq!(line.flow_units()["reused"], 0);
}
