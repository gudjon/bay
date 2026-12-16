//! G1197 (a fleet finding, 2026-12-16: a check stayed `pending_fix` for an hour after the run on
//! its fix answered `flaky` on a unit the red never failed, and the line waited for a slower
//! run). A landing newer than a red post check's newest failure that answers `flaky`, where no
//! run failed a unit the failing landings failed, answers the check as a pass does: the units
//! the red fails passed there (BACKLOG 340's rule). A flake on a unit the red failed answers
//! nothing: the check stays `pending_fix` until a run passes (G580).
//!
//! The post check `suite` retries its failed units once. Its units are the files under
//! `units/`: a unit fails when its file says `fail`, and fails a first run and passes a retry
//! when it says `flake`.
//!
//! Guards to mutate: in `src/red.rs`, `flaky_pass` returning `None`, or its hook in `decide`
//! removed (the fix flaky on t2 stays `pending_fix`); `passes_units` comparing no unit (the
//! control's flake on t1 ends the wait).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, result_json};

/// A pre check `tests` that always passes, and a post check `suite` on `src/**` that retries
/// once.
const POLICY: &str = "revision = 1\n\n[[check]]\nid = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\n\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 2\ntimeout_s = 60\nretry_on_failure = 1\nwhen_paths = [\"src/**\"]\n";

/// The adapter. A first run of `suite` runs every unit; a retry runs the `rerun` units alone.
const ADAPTER: &str = r#"#!/bin/sh
req=$(cat)
commit=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\1/p')
tree=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\2/p')
case "$req" in
*'"plan":{"id":"suite"'*) ;;
*) printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"selected":1,"completed":1},"checks":[{"id":"t0","verdict":"pass"}]}' "$commit" "$tree"; exit 0 ;;
esac
rerun=$(printf '%s' "$req" | sed -n 's/.*"rerun":\[\([^]]*\)\].*/\1/p' | tr -d '"' | tr ',' ' ')
retry=
case "$req" in *'"retry":'[1-9]*) retry=1 ;; esac
wanted=$(ls units)
[ -n "$retry" ] && wanted=
units=
n=0
seen=" "
for u in $wanted $rerun; do
  case "$seen" in *" $u "*) continue ;; esac
  seen="$seen$u "
  verdict=pass
  case "$(cat "units/$u")" in
  fail) verdict=product_failure ;;
  flake) [ -z "$retry" ] && verdict=product_failure ;;
  esac
  units="$units${units:+,}{\"id\":\"$u\",\"verdict\":\"$verdict\"}"
  n=$((n + 1))
done
printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"selected":%s,"completed":%s},"checks":[%s]}' "$commit" "$tree" "$n" "$n" "$units"
"#;

/// The `suite` records on the remote about `tip`, in the order they were run.
fn suite_records(test_box: &TestBox, remote: &Path, tip: &str) -> Vec<Value> {
    let refs = test_box.git_bare(
        remote,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/notes/bay/evidence/",
        ],
    );
    let mut out = Vec::new();
    for notes_ref in refs.lines() {
        let blobs = test_box.git_bare(
            remote,
            &["ls-tree", "-r", "--format=%(objectname)", notes_ref],
        );
        for blob in blobs.lines() {
            let text = test_box.git_bare(remote, &["cat-file", "blob", blob]);
            let records: Vec<Value> = serde_json::from_str(&text).unwrap();
            out.extend(records.into_iter().filter(|record| {
                record["check"]["id"] == "suite" && record["subject"]["commit"] == tip
            }));
        }
    }
    out
}

/// Lands `name` on src/ and units/ (a fix of `fixes`, when one is given), writing `units` in
/// its view, runs one runner pass, and returns the `suite` records on the new tip.
fn land_and_run(
    test_box: &TestBox,
    (repo, remote): (&Path, &Path),
    name: &str,
    fixes: Option<&str>,
    units: &[(&str, &str)],
) -> Vec<Value> {
    let mut args = vec!["start", name, "--paths", "src", "units"];
    if let Some(change) = fixes {
        args.extend(["--fixes", change]);
    }
    let started = test_box.bay_ok(repo, &args);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(format!("src/{name}.rs")), "x\n").unwrap();
    for (unit, text) in units {
        std::fs::write(view.join("units").join(unit), text).unwrap();
    }
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    assert!(
        test_box.trunk_change_ids(remote).contains(&id),
        "{name} lands: {merged}"
    );
    let ran = test_box.bay_ok(repo, &["runner", "run", "--once"]);
    let tip = test_box
        .git_bare(remote, &["rev-parse", "main"])
        .trim()
        .to_owned();
    let records = suite_records(test_box, remote, &tip);
    assert!(!records.is_empty(), "suite ran on {name}: {ran}");
    records
}

/// `good` passes `suite`, `bad` makes t1 fail every run, and `fix`, a fix of the red, makes
/// t1 pass and `flaky` flake. Returns `bay status` after the run on `fix`.
fn red_then_flaky_fix(flaky: &str) -> Value {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let files = vec![
        ("scripts/bay-check".to_owned(), ADAPTER.to_owned()),
        (".bay/policy.toml".to_owned(), POLICY.to_owned()),
        (
            ".bay/config.toml".to_owned(),
            "[runner]\npost = true\nbisect_post = false\n".to_owned(),
        ),
    ];
    test_box.seed_with_check(
        &repo,
        &[
            ("src/a.rs", "fn a() {}\n"),
            ("units/t1", "pass\n"),
            ("units/t2", "pass\n"),
        ],
        &files,
    );
    let remotes = (repo.as_path(), remote.as_path());
    let status = || test_box.bay_ok(&repo, &["status"]);

    let good = land_and_run(&test_box, remotes, "good", None, &[]);
    assert_eq!(good[0]["verdict"], "pass", "{}", good[0]);

    let bad = land_and_run(&test_box, remotes, "bad", None, &[("t1", "fail\n")]);
    assert_eq!(bad.len(), 2, "suite ran, then retried: {bad:?}");
    assert_eq!(bad[1]["verdict"], "product_failure", "{}", bad[1]);
    let red = status();
    assert_eq!(red["detail"]["red"][0]["check"], "suite", "{red}");
    let owner = red["detail"]["red"][0]["change"]
        .as_str()
        .unwrap()
        .to_owned();

    let fix = land_and_run(
        &test_box,
        remotes,
        "fix",
        Some(&owner),
        &[("t1", "pass\n"), (flaky, "flake\n")],
    );
    assert_eq!(fix.len(), 2, "suite ran, then retried: {fix:?}");
    assert_eq!(fix[0]["verdict"], "product_failure", "{}", fix[0]);
    assert_eq!(fix[1]["verdict"], "pass", "the fix is flaky: {}", fix[1]);
    status()
}

/// `detail.red_pending`'s row for `suite`, when it has one.
fn suite_pending(status: &Value) -> Option<Value> {
    status["detail"]["red_pending"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["check"] == "suite").cloned())
}

#[test]
fn a_flaky_run_on_a_fix_that_passed_the_reds_units_ends_the_wait() {
    // GIVEN a red on t1, and a fix whose run fails t2 once and passes it on the retry.
    // WHEN the run on the fix is read.
    let status = red_then_flaky_fix("t2");

    // THEN no run there failed t1, so the fix answered the red: the check is green.
    assert_eq!(
        suite_pending(&status),
        None,
        "a flake on another unit ends the wait: {status}"
    );
    assert_eq!(
        status["detail"]["red"].as_array().map(Vec::len),
        Some(0),
        "{status}"
    );
}

#[test]
fn a_flaky_run_on_a_fix_that_failed_a_reds_unit_answers_nothing() {
    // GIVEN a red on t1, and a fix whose run fails t1 once and passes it on the retry.
    // WHEN the run on the fix is read.
    let status = red_then_flaky_fix("t1");

    // THEN a run there failed the red's unit: the check waits for a run that passes.
    let pending = suite_pending(&status).unwrap_or_else(|| panic!("suite waits: {status}"));
    assert_eq!(pending["state"], "pending_fix", "{pending}");
}
