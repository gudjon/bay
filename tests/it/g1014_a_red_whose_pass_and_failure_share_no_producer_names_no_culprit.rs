//! G1014 (a fleet finding, 2026-12-02): a post check passed at one tip on one machine and failed
//! at the next tip on another, whose runner could not run it (a missing tool, a stale cache). The
//! red judgement pinned the merge between the two as the culprit, so its change owned the red and
//! an undo could take it off main, though the code had not broken the check.
//!
//! A pass and the first failure right above it that share no producer leave the red with no
//! culprit; its suspect names the producers on each side (`apart`). A runner of a producer that
//! failed it runs the check once at the pass, with no election. A pass there makes that producer
//! answer both trees, so the judgement names the culprit as before. A failure there is recorded as
//! an `infra_failure` that names the producers that passed the tree, and the machine then leaves
//! the check to the other machines (G951).
//!
//! The post check `suite` declares the variable `PROBE`; each case says when it fails.
//!
//! Guards to mutate: the shared-producer test in `red::Answers::apart` (`src/red.rs`; always
//! apart, and the second case names no culprit after the run at the pass); `apart_here` in
//! `bisect::culprits` (`src/bisect.rs`; make it false, and the first case runs nothing at the
//! pass); the reclassification in `run_at` (keep the `product_failure`, and the first case
//! reports `undecided`); the `APART` test in `bisect::unable_machines` (drop it, and the runner
//! of the failing machine runs the check on the next tip).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::g822_a_post_check_runs_on_one_live_runner::weight;
use support::{TestBox, check_files, passing_result, result_json};

/// A repository whose post check `suite` fails where `fails` (a shell test) holds, and its
/// remote. Each runner runs `suite` on main's tips and bisects a red of it.
fn setup(test_box: &TestBox, fails: &str) -> (PathBuf, PathBuf) {
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let failing = passing_result(1).replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    let mut files = check_files(
        &format!("[ \"$1\" = suite ] && {fails} && {{ {failing}; exit 0; }}"),
        &passing_result(1),
        1,
        60,
    );
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            let _ = write!(
                text,
                "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 600\nenv = [\"PROBE\"]\n"
            );
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\npost = true\nbisect_post = true\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    (repo, remote)
}

/// A runner's clone of `remote` named `name` on machine `machine`; its producer is
/// `<name>-checks`.
fn runner(test_box: &TestBox, remote: &Path, name: &str, machine: &str) -> PathBuf {
    let clone = test_box.clone_of(remote, name);
    test_box.git_ok(&clone, &["config", "bay.runnerName", name]);
    test_box.git_ok(
        &clone,
        &["config", "bay.producerName", &format!("{name}-checks")],
    );
    test_box.git_ok(&clone, &["config", "bay.machine", machine]);
    clone
}

/// The two names, the one that weighs more with `suite` first: that runner owns the check.
fn by_weight<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
    if weight(a) > weight(b) {
        (a, b)
    } else {
        (b, a)
    }
}

/// Lands a change that writes `path`: its change id and its commit on main. The lander's
/// machine sets `PROBE`, as the check declares, so the red checks a landing runs on its
/// candidate while main is red (G677) can run there: without it the run is an infra failure,
/// and the landing waits for a runner.
fn land(test_box: &TestBox, repo: &Path, path: &str) -> (String, String) {
    let started = test_box.bay_ok(repo, &["start", path, "--paths", "src"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(path), format!("{path}\n")).unwrap();
    let (code, landed) = result_json(
        test_box
            .bay(&view)
            .args(["merge", "--wait"])
            .env("PROBE", "ok"),
    );
    assert_eq!(code, 0, "{landed}");
    let commit = landed["detail"]["commit"]
        .as_str()
        .unwrap_or_else(|| panic!("{landed}"))
        .to_owned();
    (id, commit)
}

/// One pass of the runner in `clone` with `PROBE` set to `probe`: the post check it ran (or
/// `""`), and its `bisect` rows when it made any.
fn pass(test_box: &TestBox, clone: &Path, probe: &str) -> (String, Option<Value>) {
    let (code, ran) = result_json(
        test_box
            .bay(clone)
            .args(["runner", "run", "--once"])
            .env("PROBE", probe),
    );
    assert_eq!(code, 0, "{ran}");
    let rows = ran["detail"]["ran"].as_array().cloned().unwrap_or_default();
    let post = rows
        .iter()
        .find_map(|row| row.get("post"))
        .and_then(|post| post[0]["check"].as_str().map(str::to_owned))
        .unwrap_or_default();
    // G1128: a pass that ran no post check says what it did, so a case that expected one names
    // the row it got.
    if post.is_empty() {
        eprintln!("g1014 pass with PROBE={probe} ran no post check: {ran}");
    }
    let bisect = rows
        .iter()
        .find_map(|row| row.get("bisect").cloned())
        .filter(|report| report.as_array().is_some_and(|rows| !rows.is_empty()));
    (post, bisect)
}

fn red(test_box: &TestBox, repo: &Path) -> Value {
    test_box.bay_ok(repo, &["status"])["detail"]["red"].clone()
}

/// The `suite` records the producer `producer` wrote on `commit`'s tree, as the remote holds
/// them.
fn records(test_box: &TestBox, remote: &Path, producer: &str, commit: &str) -> Vec<Value> {
    let tree = test_box.git_bare(remote, &["rev-parse", &format!("{commit}^{{tree}}")]);
    let notes = test_box.git_bare(
        remote,
        &[
            "notes",
            &format!("--ref=refs/notes/bay/evidence/{producer}"),
            "show",
            tree.trim(),
        ],
    );
    let records: Vec<Value> = serde_json::from_str(&notes).unwrap();
    records
        .into_iter()
        .filter(|record| record["check"]["id"] == "suite")
        .collect()
}

/// A red of `suite` that passed at `s0` on good-box and failed at `s1` on bad-box, where the
/// owner of the check runs: the box, both runners (bad first) and both landings.
struct Apart {
    test_box: TestBox,
    repo: PathBuf,
    remote: PathBuf,
    bad: (PathBuf, String),
    good: (PathBuf, String),
    landings: [(String, String); 2],
}

fn apart(fails: &str) -> Apart {
    let test_box = TestBox::new();
    let (repo, remote) = setup(&test_box, fails);
    let (owner, other) = by_weight("exec-a", "exec-b");
    let bad = runner(&test_box, &remote, owner, "bad-box");
    let good = runner(&test_box, &remote, other, "good-box");
    // good-box runs the check at s0 while it is the one live runner
    let s0 = land(&test_box, &repo, "src/s0.rs");
    assert_eq!(pass(&test_box, &good, "ok").0, "suite");
    // AND bad-box, its owner, fails it at s1
    let s1 = land(&test_box, &repo, "src/s1.rs");
    assert_eq!(pass(&test_box, &bad, "broken").0, "suite");
    Apart {
        test_box,
        repo,
        remote,
        bad: (bad, format!("{owner}-checks")),
        good: (good, format!("{other}-checks")),
        landings: [s0, s1],
    }
}

#[test]
fn a_failure_on_one_machine_above_a_pass_on_another_names_no_culprit_and_stays_the_machines() {
    // GIVEN a check that fails on bad-box whatever the tree
    let apart = apart("[ \"$PROBE\" = broken ]");
    let (test_box, [s0, _]) = (&apart.test_box, &apart.landings);

    // THEN the red names no culprit, and says which producers stand on each side
    let red_now = red(test_box, &apart.repo);
    assert_eq!(red_now[0]["culprit"], Value::Null, "{red_now}");
    assert_eq!(
        red_now[0]["suspect"]["apart"],
        json!({"passed_by": [apart.good.1], "failed_by": [apart.bad.1]}),
        "{red_now}"
    );

    // WHEN good-box passes, it runs nothing for the red
    assert_eq!(pass(test_box, &apart.good.0, "ok"), (String::new(), None));

    // WHEN bad-box passes, it runs the check once at the pass, and fails it there
    let (post, report) = pass(test_box, &apart.bad.0, "broken");
    assert_eq!(post, "");
    let report = report.expect("bad-box runs the check at the pass");
    let report = &report[0];
    assert_eq!(report["outcome"], "apart_failed", "{report}");
    assert_eq!(report["culprit"], Value::Null, "{report}");
    assert_eq!(
        report["tested"],
        json!([{"merge": s0.1, "change": s0.0, "verdict": "infra_failure"}]),
        "{report}"
    );
    assert_eq!(report["runs"], 1, "{report}");
    // AND the run is an infra_failure that names the producer that passed the tree
    let written = records(test_box, &apart.remote, &apart.bad.1, &s0.1);
    assert_eq!(written.len(), 1, "{written:?}");
    assert_eq!(written[0]["verdict"], "infra_failure", "{written:?}");
    assert_eq!(written[0]["apart"], json!([apart.good.1]), "{written:?}");

    // AND it is never run twice
    assert_eq!(
        pass(test_box, &apart.bad.0, "broken"),
        (String::new(), None),
        "the check ran at the pass again"
    );

    // WHEN a new tip lands
    land(test_box, &apart.repo, "src/s2.rs");
    // THEN bad-box leaves the check to good-box, and main is green once good-box has passed
    assert_eq!(
        pass(test_box, &apart.bad.0, "broken").0,
        "",
        "a machine whose failure was its own ran the check again while another machine was live"
    );
    let good_ran = pass(test_box, &apart.good.0, "ok").0;
    let red_now = red(test_box, &apart.repo);
    assert!(
        red_now.as_array().is_none_or(Vec::is_empty),
        "good-box ran {good_ran:?}: {red_now}"
    );
}

#[test]
fn a_pass_at_the_pass_on_the_failing_machine_names_the_culprit() {
    // GIVEN a check that fails on every tree with src/s1.rs
    let apart = apart("[ -e src/s1.rs ]");
    let (test_box, [s0, s1]) = (&apart.test_box, &apart.landings);
    assert_eq!(red(test_box, &apart.repo)[0]["culprit"], Value::Null);

    // WHEN bad-box runs the check at the pass, and passes it
    let report = pass(test_box, &apart.bad.0, "broken")
        .1
        .expect("bad-box runs the check at the pass");
    assert_eq!(report[0]["outcome"], "apart_passed", "{report}");
    assert_eq!(
        report[0]["tested"],
        json!([{"merge": s0.1, "change": s0.0, "verdict": "pass"}]),
        "{report}"
    );

    // THEN both sides share a producer, and the merge between them is the culprit
    let red_now = red(test_box, &apart.repo);
    assert_eq!(red_now[0]["suspect"]["apart"], Value::Null, "{red_now}");
    assert_eq!(red_now[0]["culprit"]["change"], s1.0.as_str(), "{red_now}");
    assert_eq!(red_now[0]["change"], s1.0.as_str(), "{red_now}");
}
