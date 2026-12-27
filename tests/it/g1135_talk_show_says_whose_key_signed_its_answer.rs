//! G1135 (a fleet laptop's request, 2026-12-11): `bay talk --show` says
//! whose key signed a talk's answer. A reader acting for a person read only that an answer was
//! there: a party's answer counts by its agent key too (any session of the actor may answer it),
//! so "answered" could not tell an agent's answer from a person's. The shown talk now carries
//! `answer`: the standing answer's `value` and `by`, `verified` (it counts, as the question
//! tool and a talk's row judge it) and `signer`, `person` for an approver or registry key and
//! `agent` for a party's agent key. Its human line ends `(verified, person)`. Null with no answer.
//!
//! Guards to mutate: in `src/talk.rs` `answer_verdict`, every class read as `SignedBy::Person`
//! (the agent's answer reads as a person's); in `src/talk/show.rs` `show_talk`, `answer` left
//! out; in `text`, the verdict left off the standing answer's line.

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use serde_json::{Value, json};

use crate::g360_a_persons_answer_reaches_the_agent_as_theirs::{call, case, hook, reply, talks};
use crate::support::result_json;

#[test]
fn show_says_whether_an_agent_or_a_person_signed_the_standing_answer() {
    // GIVEN a question talk of agent-b's session, which the question tool's wait left unanswered
    let case = case(2);
    let child = hook(&case, &call(&case, "01-PreToolUse-AskUserQuestion.json"));
    let names = talks(&case, 1);
    assert_eq!(reply(child), Value::Null);
    let id = names[0].rsplit('/').next().unwrap();
    let (code, shown) = case.talk("agent-b", &["--show", id]);
    assert_eq!(code, 0, "{shown}");
    assert_eq!(shown["detail"]["answer"], Value::Null, "{shown}");

    // WHEN agent-b answers it with its agent key
    let (code, answered) = case.talk("agent-b", &["--answer", id, "--value", "Red"]);
    assert_eq!(code, 0, "{answered}");
    let red = answered["detail"]["answer"].as_str().unwrap().to_owned();

    // THEN the answer counts, signed by an agent
    let (code, shown) = case.talk("agent", &["--show", id]);
    assert_eq!(code, 0, "{shown}");
    assert_eq!(
        shown["detail"]["answer"],
        json!({"value": "Red", "by": "agent-b", "counts": true, "verified": true, "signer": "agent",
            "same_session": false}),
        "{shown}"
    );

    // WHEN Alice answers it in its place with her approver key
    let (code, answered) = result_json(case.test_box.bay(&case.c).args([
        "talk",
        "--answer",
        id,
        "--value",
        "Blue",
        "--supersedes",
        &red,
    ]));
    assert_eq!(code, 0, "{answered}");

    // THEN the standing answer is hers, signed by a person, and a person reads that too
    let (code, shown) = case.talk("agent", &["--show", id]);
    assert_eq!(code, 0, "{shown}");
    assert_eq!(
        shown["detail"]["answer"],
        json!({"value": "Blue", "by": "alice", "counts": true, "verified": true, "signer": "person",
            "same_session": false}),
        "{shown}"
    );
    let out = case
        .bay_as("agent")
        .env("BAY_TEST_STDERR_TERMINAL", "1")
        .args(["talk", "--show", id])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(text.contains(": Red\n"), "{text}");
    assert!(
        text.trim_end().ends_with(": Blue (verified, person)"),
        "{text}"
    );
}
