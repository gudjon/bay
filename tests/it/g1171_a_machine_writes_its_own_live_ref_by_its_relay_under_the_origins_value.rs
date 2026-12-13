//! G1171. A machine writes its own live ref by its relay under the origin's value.
//!
//! The origin keeps each live ref to itself, so a machine that reaches it only by the relay
//! leases its own live ref on what the hosted remote holds, which is never the origin's value.
//! The origin applies the machine's write of its own live ref under the value it holds now, when
//! the written summary is newer than the held one: a request applied late never takes a summary
//! back. Every other write keeps the machine's lease.

// The origin's hooks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use std::path::Path;

use serde_json::json;

use crate::g33_executors_publish_without_agent_keys_under_the_scoped_hook::blob_tree;
use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring;
use crate::g1073_a_machine_that_cannot_reach_its_origin_writes_through_its_relay::{
    answer, request,
};
use crate::support::TestBox;

/// A parentless live commit in `repo` summarising `machine` at `at`.
fn live_at(test_box: &TestBox, repo: &Path, machine: &str, at: &str) -> String {
    let summary = json!({"schema": "bay.live/1", "machine": machine, "at": at, "sessions": []});
    let tree = blob_tree(test_box, repo, "live.json", &summary.to_string());
    test_box.git_ok(repo, &["commit-tree", &tree, "-m", "live"])
}

#[test]
fn a_machines_own_live_ref_goes_under_the_origins_value_and_never_back() {
    let test_box = TestBox::new();
    // The fleet's origins mirror: in `through` mode the hook would send the live ref on.
    let (hosted, origin, repo) = mirroring(&test_box);
    let mine = "refs/bay/live/laptop-a";
    let first = live_at(&test_box, &repo, "laptop-a", "2026-12-13T10:00:00Z");
    let at = format!("{first}:{mine}");
    test_box.git_ok(&repo, &["push", "-q", origin.to_str().unwrap(), &at]);
    serve_once(&test_box, &origin);
    // The origin keeps the live ref to itself, so the machine's lease is the hosted remote's.
    assert_eq!(value(&test_box, &hosted, mine), None);

    // A newer summary goes under the origin's value, not under the machine's lease.
    let later = live_at(&test_box, &repo, "laptop-a", "2026-12-13T11:00:00Z");
    let id = request(
        &test_box,
        &repo,
        &hosted,
        "laptop-a",
        &[(mine, "", later.as_str())],
    );
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["relay"]["taken"], 1, "{served}");
    assert_eq!(value(&test_box, &origin, mine), Some(later.clone()));
    assert_eq!(value(&test_box, &hosted, mine), None);
    let said = answer(&test_box, &hosted, "laptop-a", &id).unwrap();
    assert_eq!(said["taken"], true, "{said}");

    // A request applied late never takes the summary back.
    let older = live_at(&test_box, &repo, "laptop-a", "2026-12-13T10:30:00Z");
    let late = request(
        &test_box,
        &repo,
        &hosted,
        "laptop-a",
        &[(mine, "", older.as_str())],
    );
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["relay"]["refused"], 1, "{served}");
    assert_eq!(value(&test_box, &origin, mine), Some(later));
    let said = answer(&test_box, &hosted, "laptop-a", &late).unwrap();
    assert_eq!(said["taken"], false, "{said}");
    assert!(said["said"][0].as_str().unwrap().contains(mine), "{said}");

    // Another machine's live ref keeps the lease the request names.
    let theirs = "refs/bay/live/laptop-b";
    let held = live_at(&test_box, &repo, "laptop-b", "2026-12-13T10:00:00Z");
    let at = format!("{held}:{theirs}");
    test_box.git_ok(&repo, &["push", "-q", origin.to_str().unwrap(), &at]);
    let newer = live_at(&test_box, &repo, "laptop-b", "2026-12-13T11:00:00Z");
    let other = request(
        &test_box,
        &repo,
        &hosted,
        "laptop-a",
        &[(theirs, "", newer.as_str())],
    );
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["relay"]["refused"], 1, "{served}");
    assert_eq!(value(&test_box, &origin, theirs), Some(held));
    let said = answer(&test_box, &hosted, "laptop-a", &other).unwrap();
    let why = said["rejected"][0][1].as_str().unwrap();
    assert!(why.contains("stale info"), "{said}");
}
