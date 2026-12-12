//! G1006 (BACKLOG 424; a load measurement, 2026-12-01: in the window after a broken change
//! landed, each batch ran main's red post check at its turn, 33-46 s, one batch after the
//! other, so a change waited for the red-checked batch ahead of it and then ran its own). A
//! batch checked ahead of its turn now runs the red post checks its head will run before the
//! merge (G677, G938), judged against the tip the batch before it predicts, so at its turn exact
//! reuse lands it with no run of its own.
//!
//! Guards to mutate, in `src/publish.rs`: `checked_ahead` checking with the policy as loaded,
//! not `judging_red` (the batch checked ahead runs no `suite`, and its turn runs it);
//! `ahead_reds` reading no red (the same).

// Each case runs shell scripts (the check adapter, the relay), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::queued::{Check, Held, OTHER_PRODUCER, finished, host};
use support::{PRODUCER, passing_result, wait_lease_names};

/// `tests` runs on every change; `suite`, a post check, on `lib/` alone.
const POLICY: &str = "revision = 1\n\n[[check]]\nid = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 120\n\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 120\nwhen_paths = [\"lib/**\"]\n";

/// A host batching up to eight at any failure rate, whose main is red on `suite`: it fails
/// unit t1 while `lib/bad.rs` exists, and t1 and t2 while `lib/worse.rs` does too. Returns
/// the host and the runner's clone.
fn red_main() -> (Held, PathBuf) {
    let two = passing_result(2).replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    let fails = format!(
        "[ \"$1\" = suite ] && {{ [ -e lib/worse.rs ] && {{ {two}; exit 0; }}; [ -e lib/bad.rs ]; }}"
    );
    let held = host(&Check {
        config: "[runner]\npost = true\nbisect_post = true\nlease_s = 30\nheartbeat_s = 1\nahead = 4\nbatch = { min = 2, max = 8, max_failure_rate = 1.0 }\n",
        policy: Some(POLICY),
        seed: &[("src/a.rs", "fn a() {}\n"), ("lib/a.rs", "fn a() {}\n")],
        hold_first: false,
        fails: &fails,
    });
    let executor = held.executor("exec", PRODUCER);
    // suite passes on a first landing on lib/, so the red that follows has a good end.
    let _good = held.queue("good", "lib");
    let _ = held.pass(&executor);
    let _ = held.pass(&executor);
    let _bad = held.queue("bad", "lib");
    for _ in 0..5 {
        let _ = held.pass(&executor);
        if red_on(&held, &executor) == Some("suite".to_owned()) {
            return (held, executor);
        }
    }
    let status = held.test_box.bay_ok(&executor, &["status"]);
    panic!(
        "main never went red on suite: {} {}",
        status["detail"]["red"], status["detail"]["red_pending"]
    );
}

/// The check main is red on first, if any, as the runner's clone `clone` judges it (the
/// agent's clone holds no post evidence until a status read fetches it).
fn red_on(held: &Held, clone: &Path) -> Option<String> {
    let status = held.test_box.bay_ok(clone, &["status"]);
    status["detail"]["red"][0]["check"]
        .as_str()
        .map(str::to_owned)
}

/// The paths a check request names as changed, sorted.
fn changed(request: &Value) -> Vec<String> {
    let mut paths: Vec<String> = request["changed_paths"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|path| path.as_str().map(str::to_owned))
        .collect();
    paths.sort_unstable();
    paths
}

/// The turn of each run of check `id` whose candidate changes `paths` and nothing else.
fn turns_of(held: &Held, id: &str, paths: &[&str]) -> Vec<String> {
    held.requests()
        .iter()
        .filter(|request| request["plan"]["id"] == id && changed(request) == paths)
        .map(|request| request["turn"].as_str().unwrap_or("none").to_owned())
        .collect()
}

#[test]
fn a_batch_behind_a_head_on_a_red_main_runs_the_red_check_ahead_and_lands_on_it() {
    // GIVEN main red on suite, and runner A's check of one, on suite's paths, held at its first run
    let (held, a) = red_main();
    let one = held.queue("one", "lib");
    let first = u32::try_from(held.requests().len()).unwrap() + 1;
    held.hold_run(first);
    let runner_a = held.spawn(&a);
    held.wait_held_run(first);
    wait_lease_names(&held.remote, &one, &[format!("{one}.1")]);
    // WHEN two and three join the line behind it on suite's paths, and runner B makes a pass
    let two = held.queue("two", "lib");
    let three = held.queue("three", "lib");
    let b = held.executor("exec-b", OTHER_PRODUCER);
    let ahead = held.pass(&b);
    // THEN B checks two and three together ahead of their turn, suite among its checks
    let batch = ["lib/three.rs", "lib/two.rs"];
    assert_eq!(turns_of(&held, "tests", &batch), ["ahead"], "{ahead}");
    assert_eq!(
        turns_of(&held, "suite", &batch),
        ["ahead"],
        "the batch checked ahead ran no red check: {ahead}"
    );
    // AND once one lands, two and three land on that record, with no run of their own
    held.go_run(first);
    let landed_one = finished(runner_a);
    let after = held.pass(&a);
    let landed = held.test_box.trunk_change_ids(&held.remote);
    for id in [&one, &two, &three] {
        assert!(
            landed.contains(id),
            "{id} did not land: {landed_one} {after}"
        );
    }
    assert_eq!(
        turns_of(&held, "suite", &batch),
        ["ahead"],
        "the batch ran suite again at its turn: {after}"
    );
    assert_eq!(turns_of(&held, "tests", &batch), ["ahead"], "{after}");
}
