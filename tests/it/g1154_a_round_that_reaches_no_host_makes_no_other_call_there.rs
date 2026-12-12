//! G1154. A serve round that reaches no host on the hosted remote makes no other call there.
//!
//! Asked 2026-12-12 (an outage drill: an origin's hosted remote at an address that took no
//! connection for 27 minutes): each call there waited the system's connect timeout out (130 s),
//! a listing was tried twice more (G847), and the round went on to call the hosted remote again.
//! So one round took 9 minutes, and the trunk's lag drained 8 minutes after the hosted remote was
//! back. Now a call that waited out a host that never answered is not tried again (`tried_again`
//! in `src/git.rs`), and once a call of a round reached no host there the round makes no other
//! call there: the tail sends nothing, notes the trunk's lag all the same, and `bay doctor` reads
//! the origin degraded, with what the hosted remote's address answered.
//!
//! The guards to mutate: `serve_round` in `src/origin.rs` passes the tail `Reach::Unreached`
//! (pass `Reach::of(None, sweep)`, and the round lists the hosted remote three times more);
//! `judge_lag` reads `unreached` (leave it out, and the doctor reads green).

#![cfg(unix)]

use std::path::Path;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::serve_once;
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring;
use crate::support;

use support::{TestBox, result_json, row};

/// The hosted remote's address while it takes no connection.
const AWAY: &str = "ssh://hosted.invalid/hosted.git";

/// Sends the origin's calls to [`AWAY`], reached by an ssh that finds no listener there.
fn away(test_box: &TestBox, origin: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let ssh = test_box.path().join("dead-ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\necho 'ssh: connect to host hosted.invalid port 22: Connection refused' >&2\nexit 255\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    test_box.git_bare(
        origin,
        &["config", "core.sshCommand", ssh.to_str().unwrap()],
    );
    test_box.git_bare(origin, &["config", "bay.upstream", AWAY]);
}

/// The Git processes a trace2 event log started that name [`AWAY`].
fn calls_away(trace: &Path) -> Vec<String> {
    std::fs::read_to_string(trace)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["event"] == "start")
        .map(|event| event["argv"].to_string())
        .filter(|argv| argv.contains(AWAY))
        .collect()
}

fn doctor(test_box: &TestBox, origin: &Path) -> serde_json::Value {
    result_json(test_box.bay(origin).arg("doctor")).1
}

#[test]
fn a_round_that_reaches_no_host_calls_the_hosted_remote_once_and_the_doctor_reads_it() {
    let test_box = TestBox::new();
    let (hosted, origin, _) = mirroring(&test_box);
    away(&test_box, &origin);
    let trace = test_box.path().join("trace-g1154.json");

    let (code, served) = result_json(
        test_box
            .bay(test_box.path())
            .env("GIT_TRACE2_EVENT", &trace)
            .args(["host", "serve", origin.to_str().unwrap(), "--once"]),
    );
    assert_ne!(code, 0, "{served}");
    let calls = calls_away(&trace);
    assert_eq!(calls.len(), 1, "{calls:#?}");

    // The tail noted the trunk's lag, with what the address answered.
    let result = doctor(&test_box, &origin);
    let origin_row = row(&result, "origin");
    assert_eq!(origin_row["state"], "degraded", "{result}");
    assert!(
        origin_row["main"]["unreached"]
            .as_str()
            .is_some_and(|why| why.contains("ssh: connect to host")),
        "{result}"
    );

    // Back, the round reaches it, and the doctor reads green again.
    test_box.git_bare(
        &origin,
        &["config", "bay.upstream", hosted.to_str().unwrap()],
    );
    serve_once(&test_box, &origin);
    let result = doctor(&test_box, &origin);
    let origin_row = row(&result, "origin");
    assert_eq!(origin_row["state"], "green", "{result}");
    assert!(origin_row["main"]["unreached"].is_null(), "{result}");
}
