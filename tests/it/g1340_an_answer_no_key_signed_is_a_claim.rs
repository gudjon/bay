//! G1340, G1341 (seen 2026-12-27: one session asked as `alice` and answered as `bob` by
//! `BAY_ACTOR` alone, and `bay talk --show` called the answer verified). Under `[policy] signing =
//! "approvals"` no key signs an answer: it counts by its writer's name, and that name is a claim. So
//! `detail.answer` says `counts` true and `verified` false, and `same_session` true when the
//! session that asked wrote it too. The line a person reads says both.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk.rs` `AnswerVerdict::to_json`: `verified` from `counts` (the name reads as proof).
//! - `src/talk.rs` `answer_verdict`: `same_session` always false.

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use serde_json::{Value, json};
use support::result_json;
use support::talk::{Approvals, approvals_talk};

/// `agent` asks `agent-b`; an answer under `agent-b`'s name is written by `session`. The answer as
/// `agent` reads it, and the last line a person reads.
fn answered_by(case: &Approvals, session: &str) -> (Value, String) {
    let id = case.ask(
        "agent",
        "agent-b",
        "Pick the wire format",
        &["--kind", "discovery", "--decision", "wire-format"],
        &[],
    );
    let (code, answered) = result_json(
        case.test_box
            .bay(&case.b)
            .env("BAY_ACTOR", "agent-b")
            .env("BAY_SESSION", session)
            .args(["talk", "--answer", &id, "--value", "json"]),
    );
    assert_eq!(code, 0, "{answered}");
    let (code, shown) = case.bay("agent", &["talk", "--show", &id]);
    assert_eq!(code, 0, "{shown}");
    let out = case
        .test_box
        .bay(&case.a)
        .env("BAY_ACTOR", "agent")
        .env("BAY_SESSION", "s-agent")
        .env("BAY_TEST_STDERR_TERMINAL", "1")
        .args(["talk", "--show", &id])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stderr).unwrap();
    let line = text
        .lines()
        .find(|line| line.contains(" answer by "))
        .unwrap_or_else(|| panic!("{text}"))
        .to_owned();
    (shown["detail"]["answer"].clone(), line)
}

#[test]
fn an_answer_by_name_counts_and_is_not_verified() {
    let case = approvals_talk();
    let (answer, line) = answered_by(&case, "s-agent-b");
    assert_eq!(
        answer,
        json!({"value": "json", "by": "agent-b", "counts": true, "verified": false,
            "signer": null, "same_session": false})
    );
    assert!(line.ends_with(": json (name not verified)"), "{line}");
}

#[test]
fn an_answer_the_asking_session_wrote_says_so() {
    let case = approvals_talk();
    let (answer, line) = answered_by(&case, "s-agent");
    assert_eq!(answer["same_session"], true, "{answer}");
    assert_eq!(answer["verified"], false, "{answer}");
    assert!(
        line.ends_with(": json (name not verified; written by the session that asked)"),
        "{line}"
    );
}
