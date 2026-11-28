//! G977 (a fleet finding, 2026-11-28: from 15:17 to 16:19 six changes ran as repairs of a red
//! main from their own places, past heads under checks of 49 and 34 minutes, and those heads were
//! checked again four times and three times). Each was the next generation of an intent whose last
//! change had landed while main was red, and `bay start` names that change in the new one's
//! `Supersedes:` itself (G293). That name claims no repair: it answers a red only as one of the
//! red's own names (its check, its owner, its fix name), never as a landing of its suspect range.
//! So the change waits behind a head under a long check (G791), as any change that could pass it.
//!
//! The hold window is two minutes; a test build reads it from `bay.testPasserHoldS`, here zero,
//! so the head is under a long check from its claim.
//!
//! Guard to mutate, in `src/red.rs`: `Red::answered_by` reading `follows` as it reads `claimed`
//! (the next generation runs as a repair, lands past the head, and the head checks again).

#![cfg(unix)]

use crate::support;

use std::time::Duration;

use serde_json::Value;
use support::queued::{Check, OTHER_PRODUCER, Trust, finished, host_under};
use support::{PRODUCER, check_files, passing_result, result_json};

const POST: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"src/**\"]\n";

#[test]
fn the_next_generation_of_a_landing_under_a_red_waits_behind_a_long_head() {
    // A pre-merge check for lib/, the head's, and a post check for src/, which goes red.
    let policy = check_files("x", &passing_result(1), 1, 120)
        .into_iter()
        .find(|(path, _)| path == ".bay/policy.toml")
        .map(|(_, text)| {
            let pre = text.replacen("timeout_s", "when_paths = [\"lib/**\"]\ntimeout_s", 1);
            format!("{pre}{POST}")
        })
        .unwrap();
    let held = host_under(
        &Check {
            config: "[runner]\nlease_s = 60\nheartbeat_s = 1\nahead = 4\n",
            policy: Some(&policy),
            seed: &[
                ("src/a.rs", "fn a() {}\n"),
                ("lib/a.rs", "fn a() {}\n"),
                ("docs/a.md", "a\n"),
            ],
            hold_first: true,
            fails: "false",
        },
        // Unsigned, so the post records a third clone writes count, as an unsigned host takes them.
        Trust::Unsigned,
    );
    let holder = held.executor("exec-a", PRODUCER);
    let passer = held.executor("exec-b", OTHER_PRODUCER);
    for clone in [&holder, &passer] {
        held.test_box
            .git_ok(clone, &["config", "bay.testPasserHoldS", "0"]);
    }

    // GIVEN the suite passed on the first landing, `x` and `y` landed, and it failed on `y`'s:
    // main is red, `y` owns it, and `x` is a landing of its suspect range
    let first = held.queue("w", "src");
    let pass = held.pass(&holder);
    assert!(
        held.test_box
            .trunk_change_ids(&held.remote)
            .contains(&first),
        "{pass}"
    );
    let good = held.test_box.git_bare(&held.remote, &["rev-parse", "main"]);
    let x = held.queue("x", "src");
    let pass = held.pass(&holder);
    assert!(
        held.test_box.trunk_change_ids(&held.remote).contains(&x),
        "{pass}"
    );
    let y = held.queue("y", "src");
    let pass = held.pass(&holder);
    assert!(
        held.test_box.trunk_change_ids(&held.remote).contains(&y),
        "{pass}"
    );
    let landing = held.test_box.git_bare(&held.remote, &["rev-parse", "main"]);
    let suite = held.test_box.clone_of(&held.remote, "suite-box");
    let key = support::talk::fresh_key(&held.test_box, "suite-1");
    held.test_box
        .git_ok(&suite, &["config", "bay.producerName", "suite-1"]);
    held.test_box.git_ok(
        &suite,
        &["config", "bay.producerKey", key.to_str().unwrap()],
    );
    for (commit, verdict) in [(&good, "pass"), (&landing, "product_failure")] {
        let (code, written) = result_json(held.test_box.bay(&suite).args([
            "evidence",
            "record",
            "--kind",
            "check",
            "--check",
            "suite",
            "--environment",
            "local",
            "--verdict",
            verdict,
            "--commit",
            commit,
        ]));
        assert_eq!(code, 0, "{written}");
    }

    // AND a head under its check, on paths the red does not hold
    let slow = held.queue("slow", "lib");
    let runner = held.spawn(&holder);
    held.wait_held();

    // WHEN the next generation of `x`'s intent comes, which names `x` in its `Supersedes:`, and
    // a second runner passes
    let next = held.queue_with("x", &["docs"], &[("docs/x.md", "x\n")]);
    let chain = held.test_box.git_bare(
        &held.remote,
        &["show", &format!("refs/bay/changes/{next}:change.json")],
    );
    let record: Value = serde_json::from_str(&chain).unwrap();
    assert_eq!(record["supersedes"].as_str(), Some(x.as_str()), "{record}");
    std::thread::sleep(Duration::from_secs(1));
    let pass = held.pass(&passer);
    let jumped = held.test_box.trunk_change_ids(&held.remote).contains(&next);
    held.go();
    let ran = finished(runner);

    // THEN it waits behind the head, which lands on its first check, and then it lands
    assert!(
        !jumped,
        "the next generation ran as a repair past a head under a long check: {pass}\nhead: {ran}"
    );
    assert!(
        held.test_box.trunk_change_ids(&held.remote).contains(&slow),
        "the head did not land: {ran}"
    );
    assert!(
        !ran.to_string().contains("main moved"),
        "the head was checked again: {ran}"
    );
    let pass = held.pass(&passer);
    assert!(
        held.test_box.trunk_change_ids(&held.remote).contains(&next),
        "the next generation never landed: {pass}"
    );
}
