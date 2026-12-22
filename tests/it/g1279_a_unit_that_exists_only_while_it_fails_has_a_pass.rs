//! G1279 (a fleet finding, 2026-12-22: a type error is a unit of its check only while it fails. A
//! merge brought one, one merge above a whole pass of the check. No run had ever listed that unit
//! with a pass, so the red read past each pass, 249 merges back, and ran the check on the oldest.
//! That run was asked the unit, named it gone and passed, and still was no pass of it. The red
//! never named its culprit, so no undo came). A run that was asked a unit, named it gone and passed
//! is a pass of that unit, and a bisect with no pass runs the newest pass it read past first.
//!
//! Guards to mutate: in `src/evidence.rs`, `passed_unit` without `names_gone` (no run below the
//! break is the red's pass); in `src/bisect.rs`, `read_past` always `None` (the first run is on the
//! merge that added the check); `bisect` returning the run on the read-past pass when it failed
//! (the last case has no `base_passed`).

#![cfg(unix)]

use crate::g1202_a_pass_that_never_ran_the_failing_unit_is_no_pass_of_it::{
    bisect_rows, mark, trunk, trunk_with,
};

use serde_json::{Value, json};

/// The adapter. Each run of `suite` is whole: it passes t0, and fails the unit `units/error`
/// names, when the tree has that file. A unit of `rerun` it does not report is gone.
const ADAPTER: &str = r#"#!/bin/sh
req=$(cat)
commit=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\1/p')
tree=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\2/p')
rerun=$(printf '%s' "$req" | sed -n 's/.*"rerun":\[\([^]]*\)\].*/\1/p' | tr -d '"' | tr ',' ' ')
error=
case "$req" in
*'"plan":{"id":"suite"'*) [ -f units/error ] && error=$(cat units/error) ;;
esac
units='{"id":"t0","verdict":"pass"}'
n=1
if [ -n "$error" ]; then
  units="$units,{\"id\":\"$error\",\"verdict\":\"product_failure\"}"
  n=2
fi
gone=
for u in $rerun; do
  [ "$u" = t0 ] || [ "$u" = "$error" ] || gone="$gone${gone:+,}\"$u\""
done
printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"selected":%s,"completed":%s,"gone":[%s]},"checks":[%s]}' "$commit" "$tree" "$n" "$n" "$gone" "$units"
"#;

fn tested((change, commit): &(String, String), verdict: &str) -> Value {
    json!({"merge": commit, "change": change, "verdict": verdict})
}

#[test]
fn a_bisect_with_no_pass_runs_the_newest_pass_it_read_past_first() {
    // GIVEN two whole passes, then `breaks` brings the error, and the run on `next` fails on it
    let trunk = trunk_with(true, ADAPTER);
    trunk.add_suite();
    trunk.land_and_run("one", &[("src/one.rs", "fn one() {}\n")]);
    let two = trunk.land_and_run("two", &[("src/two.rs", "fn two() {}\n")]);
    let breaks = trunk.land("breaks", &[("units/error", "TS2322\n")]);
    trunk.land("next", &[("src/next.rs", "fn next() {}\n")]);
    trunk.suite_pass();
    let red = trunk.red();
    assert_eq!(red.len(), 1, "{red:?}");
    assert_eq!(red[0]["suspect"]["last_passed"], Value::Null, "{red:?}");
    assert_eq!(red[0]["suspect"]["unran"]["merge"], two.1, "{red:?}");

    // WHEN a runner pass bisects THEN its one run is on `two`, which passes: the error is gone
    let report = bisect_rows(&trunk.pass()).expect("the runner bisects");
    assert_eq!(report[0]["outcome"], "read_past_passed", "{report}");
    assert_eq!(
        report[0]["tested"],
        json!([tested(&two, "pass")]),
        "{report}"
    );
    let red = trunk.red();
    assert_eq!(red[0]["suspect"]["last_passed"], mark(&two), "{red:?}");

    // AND the next pass names `breaks`
    let report = bisect_rows(&trunk.pass()).expect("the runner bisects");
    assert_eq!(report[0]["outcome"], "culprit", "{report}");
    assert_eq!(report[0]["culprit"], mark(&breaks), "{report}");
    let red = trunk.red();
    assert_eq!(red[0]["culprit"]["merge"], breaks.1.as_str(), "{red:?}");
}

#[test]
fn a_run_on_the_base_that_names_the_unit_gone_is_its_pass() {
    // GIVEN a red with no pass at all below its first failure
    let trunk = trunk_with(true, ADAPTER);
    let added = trunk.add_suite();
    trunk.land(
        "breaks",
        &[("units/error", "TS2322\n"), ("src/b.rs", "fn b() {}\n")],
    );
    trunk.suite_pass();

    // WHEN a runner pass runs the merge that added the check THEN that pass is the red's
    let report = bisect_rows(&trunk.pass()).expect("the runner bisects");
    assert_eq!(report[0]["outcome"], "base_passed", "{report}");
    let red = trunk.red();
    assert_eq!(red[0]["suspect"]["last_passed"], mark(&added), "{red:?}");
}

#[test]
fn a_read_past_pass_that_fails_the_unit_leaves_the_base_to_the_same_pass() {
    // GIVEN `breaks` sets t1 to fail, its own run passed t2 alone, and `next` fails t1
    let trunk = trunk(true);
    let added = trunk.add_suite();
    let breaks = trunk.land_and_run(
        "breaks",
        &[("units/t1", "fail\n"), ("lib/x.rs", "fn x() {}\n")],
    );
    trunk.land_and_run("next", &[("src/two.rs", "fn two() {}\n")]);

    // WHEN a runner pass bisects THEN `breaks` fails t1, and the base runs in the same pass
    let report = bisect_rows(&trunk.pass()).expect("the runner bisects");
    assert_eq!(report[0]["outcome"], "base_passed", "{report}");
    assert_eq!(
        report[0]["tested"],
        json!([tested(&breaks, "product_failure"), tested(&added, "pass")]),
        "{report}"
    );
    assert_eq!(report[0]["runs"], 2, "{report}");
    let red = trunk.red();
    assert_eq!(red[0]["culprit"]["merge"], breaks.1.as_str(), "{red:?}");
}
