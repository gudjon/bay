//! G1376 (a measurement, 2026-12-28: a look at an agent with no live change took 2.3 s, 1.8 s of it
//! reading main's evidence to name the red checks its changes touch): with no live change there is
//! no row to name them on, so no evidence is read.
//!
//! Guard to mutate: `src/status.rs` `red_on_paths`, its return when no row is live.

// Each case runs shell scripts (the fixture's wrappers), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use support::plain_talk::Plain;
use support::result_json;

/// How many Git commands a look at agent-b runs that read the evidence refs.
fn evidence_reads(case: &Plain, name: &str) -> usize {
    let trace = case.test_box.path().join(name);
    let (code, look) = result_json(
        case.test_box
            .bay(&case.a)
            .env("BAY_ACTOR", "agent")
            .env("GIT_TRACE2_EVENT", &trace)
            .args(["status", "--actor", "agent-b"]),
    );
    assert_eq!(code, 0, "{look}");
    let trace = std::fs::read_to_string(&trace).unwrap();
    assert!(trace.contains("\"event\":\"start\""), "no trace");
    trace
        .lines()
        .filter(|line| {
            line.contains("\"event\":\"start\"") && line.contains("refs/notes/bay/evidence/")
        })
        .count()
}

#[test]
fn a_look_at_an_agent_with_no_change_reads_no_evidence() {
    let case = Plain::approvals();
    assert_eq!(evidence_reads(&case, "none.json"), 0);

    // With a live change its row names main's reds, so the evidence is read.
    let (code, started) = result_json(
        case.test_box
            .bay(&case.a)
            .env("BAY_ACTOR", "agent-b")
            .args(["start", "Edit b", "--paths", "src/b.rs"]),
    );
    assert_eq!(code, 0, "{started}");
    assert!(evidence_reads(&case, "live.json") > 0);
}
