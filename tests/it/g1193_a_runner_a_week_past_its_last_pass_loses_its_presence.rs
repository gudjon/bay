//! G1193 (a fleet reading, 2026-12-15: the presence of a runner last seen on 2026-11-27 was still
//! on the remote, and a delete by hand on an origin came back from its hosted remote). A week
//! after its runner's last pass a presence is dropped: the next pass of another runner deletes it
//! on the remote, by compare-and-swap on the value it read, and `bay status --all` lists it no
//! more. The host's hook takes that delete and refuses one of a younger presence. A runner that
//! comes back writes its presence again.
//!
//! Guards to mutate: in `src/presence.rs`, `dropped` answering false; in `src/hook.rs`, the
//! presence rule taking every delete.

#![cfg(unix)]

use crate::support;

use std::path::Path;

use serde_json::{Value, json};
use support::shards::{TwoRunners, listed_runners, two_runners};
use support::{EXECUTOR, TestBox, result_json};

/// The clock skew that moves a runner's clock eight days on: every presence the runners left
/// is then a week past its last pass.
const SKEW: &str = "BAY_TEST_PRESENCE_CLOCK_SKEW_S";
const EIGHT_DAYS_S: &str = "691200";
/// The second runner of [`two_runners`].
const SECOND: &str = "exec-2";

/// One pass of the runner in `clone`, its clock moved on by `skew_s`.
fn pass(test_box: &TestBox, clone: &Path, skew_s: &str) {
    let (code, ran) = result_json(test_box.bay(clone).env(SKEW, skew_s).args([
        "runner",
        "run",
        "--once",
        "--interval-s",
        "300",
    ]));
    assert_eq!(code, 0, "{ran}");
}

/// The runners whose presence a clone holds, `listed` by [`BY_RUNNER`].
fn runners(listed: &str) -> Vec<String> {
    let mut names: Vec<String> = listed.lines().map(str::to_owned).collect();
    names.sort();
    names
}

/// Lists the presences of a store by runner name.
const BY_RUNNER: [&str; 3] = [
    "for-each-ref",
    "--format=%(refname:strip=3)",
    "refs/bay/executor/",
];

#[test]
fn a_runner_a_week_past_its_last_pass_loses_its_presence_until_it_comes_back() {
    let test_box = TestBox::new();
    let TwoRunners {
        host,
        repo,
        runners: [first, second],
        ..
    } = two_runners(&test_box, 1, 0);
    let both = [EXECUTOR, SECOND];

    // GIVEN a pass of each runner, and the first holding the second's presence
    pass(&test_box, &first, "0");
    pass(&test_box, &second, "0");
    test_box.git_ok(
        &first,
        &[
            "fetch",
            "-q",
            "origin",
            "+refs/bay/executor/*:refs/bay/executor/*",
        ],
    );
    assert_eq!(listed_runners(&test_box, &host), both);

    // WHEN the first runner passes eight days on
    pass(&test_box, &first, EIGHT_DAYS_S);

    // THEN the second's presence is gone from the host and from the first's store; its own stays
    assert_eq!(listed_runners(&test_box, &host), [EXECUTOR]);
    assert_eq!(runners(&test_box.git_ok(&first, &BY_RUNNER)), [EXECUTOR]);
    let kept = std::fs::read_to_string(first.join(".git/bay/presence-drop.json")).unwrap();
    let look: Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(
        look["dropped"],
        json!([format!("refs/bay/executor/{SECOND}")]),
        "{look}"
    );

    // AND `bay status --all`, after the fetch of `bay status`, lists the first runner alone,
    // neither live nor retired
    let (code, status) = result_json(test_box.bay(&repo).arg("status"));
    assert_eq!(code, 0, "{status}");
    support::sweeps_ended(&repo);
    let (code, all) = result_json(test_box.bay(&repo).args(["status", "--all"]));
    assert_eq!(code, 0, "{all}");
    let mut listed = Vec::new();
    for key in ["runners", "retired_runners"] {
        let rows = all["detail"][key]
            .as_array()
            .unwrap_or_else(|| panic!("no {key}: {all}"));
        listed.extend(
            rows.iter()
                .map(|row| row["runner"].as_str().unwrap().to_owned()),
        );
    }
    assert_eq!(listed, [EXECUTOR], "{all}");

    // AND the host refuses a delete of a presence younger than a week
    let out = test_box
        .git(&second)
        .args(["push", "origin", &format!(":refs/bay/executor/{EXECUTOR}")])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("deleted only 7 days after"), "{stderr}");
    assert_eq!(listed_runners(&test_box, &host), [EXECUTOR]);

    // WHEN the second runner passes again, THEN its presence is on the host again
    pass(&test_box, &second, "0");
    assert_eq!(listed_runners(&test_box, &host), both);
}
