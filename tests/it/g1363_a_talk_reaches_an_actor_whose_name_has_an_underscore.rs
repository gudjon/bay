//! G1363 (seen 2026-12-28: a team's sessions were named with a `_`, no talk reached them, and none
//! of them could be renamed while their person was away): talk reads a `_` in an actor's name as
//! `-`.
//!
//! A talk sent to either spelling is one ref, waits there, and is read by the session of the
//! actor, which answers it, and which hears the answers to its own talks. Only talk reads a name
//! so: a change's record keeps the name as its actor gave it.
//!
//! Guard to mutate: `src/names.rs` `talk_name`: answer the name as it is.

#![cfg(unix)]

use std::path::Path;

use serde_json::Value;

use crate::support::plain_talk::Plain;
use crate::support::result_json;

const TEAM: &str = "team_x";

/// `bay <args>` in `dir` as the team's session.
fn team(case: &Plain, dir: &Path, args: &[&str]) -> (i32, Value) {
    result_json(
        case.test_box
            .bay(dir)
            .env("BAY_ACTOR", TEAM)
            .env("BAY_SESSION", "s-team")
            .args(args),
    )
}

/// The idle wait of the team's session on `b`: its exit code and what it said.
fn wait(case: &Plain) -> (i32, String) {
    let out = case
        .test_box
        .bay(&case.b)
        .env("BAY_ACTOR", TEAM)
        .env("BAY_SESSION", "s-team")
        .env("BAY_TEST_TALK_POLL_MS", "1")
        .env("BAY_TEST_TALK_WAIT_S", "120")
        .args(["hook", "talk-wait"])
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_talk_to_either_spelling_waits_for_the_actor_and_is_answered() {
    let case = Plain::approvals();
    // GIVEN a talk sent to each spelling of the name before any session has it
    for (to, what) in [("team-x", "Pick the codec"), ("team_x", "Pick the port")] {
        let (code, sent) = case.talk("agent", &[to, what]);
        assert_eq!(code, 0, "{sent}");
    }
    let refs = case.remote_talks();
    assert_eq!(refs.len(), 2, "{refs:?}");
    assert!(
        refs.iter()
            .all(|name| name.starts_with("refs/bay/talk/team-x/")),
        "{refs:?}"
    );
    let (_, waiting) = case.talk("agent-b", &["--waiting", TEAM]);
    assert_eq!(
        waiting["detail"]["talks"].as_array().map(Vec::len),
        Some(2),
        "{waiting}"
    );
    // WHEN the session goes idle
    let (code, told) = wait(&case);
    // THEN it wakes with both
    assert_eq!(code, 2, "{told}");
    let ids: Vec<&str> = refs
        .iter()
        .filter_map(|name| name.rsplit('/').next())
        .collect();
    assert!(ids.iter().all(|id| told.contains(id)), "{told}");
    // AND it answers one as the talk's own recipient
    let (code, answered) = team(&case, &case.b, &["talk", "--answer", ids[0], "av1"]);
    assert_eq!(code, 0, "{answered}");
    let (_, shown) = case.talk("agent", &["--show", ids[0]]);
    assert_eq!(shown["detail"]["answer"]["value"], "av1", "{shown}");
    assert_eq!(shown["detail"]["answer"]["counts"], true, "{shown}");
}

#[test]
fn it_hears_the_answer_to_its_own_talk() {
    let case = Plain::approvals();
    let (code, sent) = team(&case, &case.b, &["talk", "agent", "Pick the codec"]);
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap();
    let (code, answered) = case.talk("agent", &["--answer", id, "av1"]);
    assert_eq!(code, 0, "{answered}");
    let (code, told) = wait(&case);
    assert_eq!(code, 2, "{told}");
    assert!(
        told.contains(&format!("your talk {id} to agent is answered with av1")),
        "{told}"
    );
}

#[test]
fn a_change_keeps_the_name_its_actor_gave() {
    let case = Plain::approvals();
    let (code, started) = team(&case, &case.b, &["start", "CARD-1", "--paths", "src/"]);
    assert_eq!(code, 0, "{started}");
    assert_eq!(started["detail"]["actor"]["name"], TEAM, "{started}");
    let (_, status) = team(&case, &case.b, &["status"]);
    assert_eq!(
        status["detail"]["changes"][0]["change"], started["change"],
        "{status}"
    );
}
