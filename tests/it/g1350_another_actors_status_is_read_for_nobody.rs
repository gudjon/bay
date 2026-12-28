//! G1350 (asked 2026-12-27: a panel shows the work of the agent whose tab is open, and could read
//! it only by running bay under that agent's name, which takes its talks). `bay status --actor
//! <name>` shows another actor's live changes and open talks from this machine's copies, under the
//! reader's own name. It takes no talk of either, and it asks the remote nothing.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/main.rs` `saved_listing`: `actor: None` left out (the reader's own listing is served).
//! - `src/status.rs` `read_of_actor`: the actor's name not compared, or the `live` filter left out.
//! - `src/status.rs` `read_of_actor`: `actor_unseen` never given.

// Each case runs shell scripts (the fixture's wrappers), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use crate::g617_a_listings_sweep_serves_the_reads_in_its_window::OPEN;
use serde_json::Value;
use support::plain_talk::Plain;
use support::result_json;

/// `bay <args>` as `actor` in clone `a`, which both actors of these cases work in.
fn in_a(case: &Plain, actor: &str, args: &[&str]) -> Value {
    let (code, answer) = result_json(
        case.test_box
            .bay(&case.a)
            .env("BAY_ACTOR", actor)
            .env("BAY_SESSION", format!("s-{actor}"))
            // A sweep serves the reads after it, so a listing may be answered as it was saved.
            .env("BAY_TEST_SWEPT_S", OPEN)
            .args(args),
    );
    assert_eq!(code, 0, "{answer}");
    answer
}

fn started(case: &Plain, actor: &str, path: &str) -> String {
    // An intent of its own: a second start of one intent resumes the change that holds it.
    let answer = in_a(
        case,
        actor,
        &["start", &format!("Edit {path}"), "--paths", path],
    );
    answer["change"].as_str().unwrap().to_owned()
}

fn ids(answer: &Value) -> Vec<&str> {
    answer["detail"]["changes"]
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"))
        .iter()
        .map(|row| row["change"].as_str().unwrap())
        .collect()
}

#[test]
fn another_actors_live_changes_are_shown_and_not_the_readers() {
    // GIVEN two actors with a change each in one clone, one with an ended change as well, and the
    // reader's own listing saved
    let case = Plain::approvals();
    let theirs = started(&case, "agent-b", "src/b.rs");
    let ended = started(&case, "agent-b", "src/c.rs");
    in_a(&case, "agent-b", &["abandon", &ended]);
    let mine = started(&case, "agent", "src/d.rs");
    in_a(&case, "agent", &["status"]);
    in_a(&case, "agent", &["status"]);
    let own = in_a(&case, "agent", &["status"]);
    assert!(own["detail"]["saved_s"].is_u64(), "no saved listing: {own}");
    assert!(ids(&own).contains(&mine.as_str()), "{own}");

    // WHEN the reader reads the other actor's status
    let answer = in_a(&case, "agent", &["status", "--actor", "agent-b"]);

    // THEN it names that actor's live change alone, and says it fetched nothing
    assert_eq!(ids(&answer), [theirs.as_str()], "{answer}");
    assert_eq!(answer["detail"]["actor"], "agent-b", "{answer}");
    assert_eq!(
        answer["detail"]["warnings"],
        serde_json::json!([]),
        "{answer}"
    );
    assert!(
        answer["freshness"]["fetched_at"]
            .as_str()
            .unwrap()
            .contains("not fetched"),
        "{answer}"
    );
    // AND the reader's next own listing is still its own
    let own = in_a(&case, "agent", &["status"]);
    assert!(ids(&own).contains(&mine.as_str()), "{own}");
}

#[test]
fn the_look_takes_no_talk_and_needs_no_remote() {
    // GIVEN a talk to agent-b that the sender's clone holds, and a remote that is away
    let case = Plain::approvals();
    let (code, sent) = case.bay("agent", &["talk", "agent-b", "Which format"]);
    assert_eq!(code, 0, "{sent}");
    let talk = sent["detail"]["talk"].as_str().unwrap();
    let name = format!("refs/bay/talk/agent-b/{talk}");
    let tip = case.remote_tip(&name);
    assert!(tip.is_some(), "{sent}");
    let away = case.remote.with_extension("away");
    std::fs::rename(&case.remote, &away).unwrap();

    // WHEN the sender looks at agent-b
    let answer = in_a(&case, "agent", &["status", "--actor", "agent-b"]);

    // THEN the talk is listed as not read, and the look wrote nothing to it
    let rows = answer["detail"]["talks"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{answer}");
    assert_eq!(rows[0]["talk"], talk, "{answer}");
    assert!(rows[0]["ack_age_s"].is_null(), "{answer}");
    std::fs::rename(&away, &case.remote).unwrap();
    assert_eq!(case.remote_tip(&name), tip, "the look wrote to the talk");
}

#[test]
fn a_name_nobody_uses_is_said_so() {
    let case = Plain::approvals();
    started(&case, "agent-b", "src/b.rs");
    let answer = in_a(&case, "agent", &["status", "--actor", "agent-bb"]);
    assert_eq!(ids(&answer), Vec::<&str>::new(), "{answer}");
    assert_eq!(
        answer["detail"]["warnings"][0]["code"], "actor_unseen",
        "{answer}"
    );
}
