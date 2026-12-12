//! G1005 (BACKLOG 424, the red window at fleet volume: with `[red] undo_after_s = 0`, the undo
//! of a culprit the bisection named waited for the pass's next red work, which comes once every
//! `RED_EVERY` between its visits, or at the next pass): the bisect piece that names a red's
//! culprit tells it and opens its undo at once, on its own thread, when the wait is 0. The
//! culprit's row in the pass's result holds the notes of that red work. With a wait, the piece
//! does no red work, and the pass's red work tells the culprit, as before.
//!
//! Guards to mutate, in `src/executor/post.rs`: the `red_work_at_naming` call in `Post::start`
//! (remove it: the pass that names the culprit opens no undo), and its zero test (the wait test
//! removed: a piece with a wait tells the culprit in the pass that names it).

#![cfg(unix)]

use crate::g244d_a_red_post_check_names_its_culprit_by_bisection::{Trunk, trunk_with};

use serde_json::Value;

/// The wake adapter: appends each request to `$HOME/woken`. bay gives an adapter only PATH and
/// HOME.
const WAKE: &str = "#!/bin/sh\ncat >> \"$HOME/woken\"\necho >> \"$HOME/woken\"\nprintf '{\"schema\":\"bay.wake-result/1\",\"result\":\"woken\",\"reason\":null}'\n";

/// The words of the wake that tells a culprit it broke the check.
const BROKE: &str = "broke it: the check passed on the merge before it and failed on it";

/// A trunk that bisects its red post check, wakes its sessions, and undoes a culprit
/// `after` seconds after its owner was told.
fn trunk(after: u64) -> Trunk {
    trunk_with(
        &format!(
            "[runner]\nbisect_post = true\n\n[plugin.wake]\ncommand = \"scripts/bay-wake\"\n\n[red]\nundo_after_s = {after}\n"
        ),
        &[("scripts/bay-wake", WAKE)],
    )
}

/// Every red wake of `change`, oldest first.
fn red_wakes(trunk: &Trunk, change: &str) -> Vec<Value> {
    std::fs::read_to_string(trunk.test_box.home.join("woken"))
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|request| request["cause"] == "red" && request["change"] == change)
        .collect()
}

/// How many of `wakes` tell the culprit it broke the check.
fn told_broke(wakes: &[Value]) -> usize {
    wakes
        .iter()
        .filter(|wake| {
            wake["line"]
                .as_str()
                .is_some_and(|line| line.contains(BROKE))
        })
        .count()
}

#[test]
fn with_no_wait_the_pass_that_names_the_culprit_opens_its_undo() {
    // GIVEN a red the evidence pins on the fourth landing, and no wait.
    let trunk = trunk(0);
    let landings = trunk.red_over_four();
    let culprit = landings[3].0.as_str();

    // WHEN one pass bisects it.
    let report = trunk.executor_pass().expect("the executor bisects");

    // THEN that pass named the culprit, told it, and opened its undo; the culprit's row says so.
    assert_eq!(report[0]["outcome"], "culprit", "{report}");
    let undo = report[0]["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|note| note["red_undo"] == culprit)
        .and_then(|note| note["undo"].as_str())
        .unwrap_or_else(|| panic!("the row names no undo of {culprit}: {report}"))
        .to_owned();
    assert_ne!(undo, culprit);
    let wakes = red_wakes(&trunk, culprit);
    assert_eq!(told_broke(&wakes), 1, "{wakes:?}");
    assert!(
        wakes.iter().any(|wake| wake["undo"] == undo.as_str()),
        "{wakes:?}"
    );
    // AND the red's status row names the undo.
    let red = trunk.red();
    assert_eq!(red[0]["undo"]["change"], undo.as_str(), "{red}");
}

#[test]
fn with_a_wait_the_pass_that_names_the_culprit_leaves_it_to_the_red_work() {
    // GIVEN a red the evidence pins on the fourth landing, and a wait of an hour.
    let trunk = trunk(3600);
    let landings = trunk.red_over_four();
    let culprit = landings[3].0.as_str();

    // WHEN one pass bisects it.
    let report = trunk.executor_pass().expect("the executor bisects");

    // THEN that pass named the culprit and did no red work for it.
    assert_eq!(report[0]["outcome"], "culprit", "{report}");
    assert_eq!(report[0].get("notes"), None, "{report}");
    let wakes = red_wakes(&trunk, culprit);
    assert_eq!(told_broke(&wakes), 0, "{wakes:?}");

    // WHEN the next pass does its red work.
    trunk.executor_pass();

    // THEN it told the culprit, and its undo waits for the hour.
    let wakes = red_wakes(&trunk, culprit);
    assert_eq!(told_broke(&wakes), 1, "{wakes:?}");
    let red = trunk.red();
    assert!(red[0]["undo"]["due_at"].is_string(), "{red}");
    assert_eq!(red[0]["undo"]["change"], Value::Null, "{red}");
}
