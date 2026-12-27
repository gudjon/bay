//! G464 (bay 0.6.0, T3; H4 of the owner's probe). Under `[policy] signing = "approvals"` any
//! actor name may be a talk's `who` or `decides` (G445), so a typo sends a talk nobody reads. The
//! send still goes, and its result names each name no record here names, in `detail.unseen`
//! with a sentence in `detail.warning`, so the typo is seen at once. A name is seen when a talk
//! to it is here or on the remote, when a change record this clone holds names it as its actor,
//! or when it is the sender's own. Under `all` the registry already refuses a name it does not
//! enrol, so the result names none.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/send.rs` `unseen`: return no names (the typo goes with no warning).
//! - `src/talk/send.rs` `unseen`: drop the talk-ref source (a name already talked to is
//!   warned again).
//! - `src/talk/send.rs` `unseen`: drop the change-record source (an actor with a change is
//!   warned), or the sender's own name (a note to oneself is warned).

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use serde_json::{Value, json};
use support::plain_talk::Plain;
use support::talk::from_now;

fn unseen(result: &Value) -> Value {
    result["detail"]["unseen"].clone()
}

#[test]
fn a_name_no_record_names_is_sent_and_warned() {
    let case = Plain::approvals();
    let follow_up = from_now(3600);
    let (code, typo) = case.talk(
        "agent",
        &[
            "agent-bb",
            "Pick the wire format",
            "--kind",
            "discovery",
            "--decision",
            "wire",
            "--follow-up",
            &follow_up,
        ],
    );
    assert_eq!(code, 0, "{typo}");
    assert_eq!(typo["state"], "sent", "{typo}");
    assert_eq!(unseen(&typo), json!(["agent-bb"]), "{typo}");
    let warning = typo["detail"]["warning"].as_str().unwrap_or_default();
    assert!(warning.contains("\"agent-bb\""), "{typo}");
    let (code, dry) = case.talk("agent", &["agent-cc", "Pick", "--dry-run"]);
    assert_eq!(code, 0, "{dry}");
    assert_eq!(unseen(&dry), json!(["agent-cc"]), "{dry}");

    // A talk to it is a record that names it.
    let (code, again) = case.talk("agent", &["agent-bb", "Pick the log format"]);
    assert_eq!(code, 0, "{again}");
    assert!(unseen(&again).is_null(), "{again}");

    // So is a change record of its, once this clone holds it; and the sender is its own name.
    case.bay("agent-b", &["start", "CARD-1", "--paths", "src/"]);
    case.test_box.git_ok(
        &case.a,
        &[
            "fetch",
            "-q",
            "origin",
            "refs/bay/changes/*:refs/bay/changes/*",
        ],
    );
    let (code, known) = case.talk("agent", &["agent-b", "Review the parser"]);
    assert_eq!(code, 0, "{known}");
    assert!(unseen(&known).is_null(), "{known}");
    let (code, own) = case.talk("agent", &["agent", "A note to myself"]);
    assert_eq!(code, 0, "{own}");
    assert!(unseen(&own).is_null(), "{own}");

    // `decides` is judged the same way.
    let (code, decides) = case.talk(
        "agent",
        &["agent-b", "Pick the field name", "--decides", "agent-x"],
    );
    assert_eq!(code, 0, "{decides}");
    assert_eq!(unseen(&decides), json!(["agent-x"]), "{decides}");
}

/// G660 (seen 2026-11-05: two talks went to names nobody reads, and the sentence an
/// agent reads said only "Sent"). The sentence says it too. Guard to mutate, in `src/result.rs`
/// `talk_say`: the `unseen` it reads.
#[test]
fn the_sentence_says_so_too() {
    let case = Plain::approvals();
    let follow_up = from_now(3600);
    let (code, sent) = case.talk(
        "agent",
        &[
            "nobody-reads-this",
            "Pick the wire format",
            "--kind",
            "discovery",
            "--decision",
            "wire",
            "--follow-up",
            &follow_up,
        ],
    );
    assert_eq!(code, 0, "{sent}");
    let say = sent["say"].as_str().unwrap();
    assert!(say.contains("a name new here"), "{sent}");
}

/// G1320: `bay talk <args>` as `agent`, with no test name let through.
fn strict(case: &Plain, args: &[&str]) -> (i32, Value) {
    support::result_json(
        case.test_box
            .bay(&case.a)
            .env_remove("BAY_TEST_TALK_ANY_NAME")
            .env("BAY_ACTOR", "agent")
            .env("BAY_SESSION", "s-agent")
            .arg("talk")
            .args(args),
    )
}

/// G1320: a name no record names is refused, dry run or not, with the nearest known names, and
/// nothing is sent; `--first-time` sends it. A name only the remote's talks name is known. Guards
/// to mutate: in `src/talk/send.rs`, `refuse_unknown` (return Ok first); in `src/talk/known.rs`,
/// the talk names `read` lists (the talk to `agent-c` from another clone names it here).
#[test]
fn an_unknown_name_is_refused_with_the_nearest_names() {
    let case = Plain::approvals();
    let (code, told) = case.talk("agent-b", &["agent-c", "The gate is open"]);
    assert_eq!(code, 0, "{told}");
    for args in [
        &["agent-cc", "Pick"][..],
        &["agent-cc", "Pick", "--dry-run"],
        &["--to", "agent-c", "--to", "agent-cc", "Pick"],
        &["agent-c", "Pick", "--decides", "agent-cc"],
    ] {
        let (code, refused) = strict(&case, args);
        assert_eq!(code, 10, "{refused}");
        assert_eq!(refused["reason"], "TALK_REFUSED", "{refused}");
        assert_eq!(refused["detail"]["unknown"], "agent-cc", "{refused}");
        assert_eq!(refused["detail"]["near"], json!(["agent-c"]), "{refused}");
    }
    assert_eq!(case.remote_talks().len(), 1);

    let (code, known) = strict(&case, &["agent-c", "Pick the port"]);
    assert_eq!(code, 0, "{known}");
    assert_eq!(known["state"], "sent", "{known}");
    let (code, first) = strict(&case, &["agent-new", "Welcome", "--first-time"]);
    assert_eq!(code, 0, "{first}");
    assert_eq!(first["state"], "sent", "{first}");
    assert_eq!(unseen(&first), json!(["agent-new"]), "{first}");
}

/// G1320: with the remote out of reach no name can be called unknown: the talk is kept here.
#[test]
fn an_unreachable_remote_refuses_no_name() {
    let case = Plain::approvals();
    let away = case.remote.with_extension("away");
    std::fs::rename(&case.remote, &away).unwrap();
    let (code, kept) = strict(&case, &["agent-cc", "Pick"]);
    std::fs::rename(&away, &case.remote).unwrap();
    assert_eq!(code, 0, "{kept}");
    assert_eq!(kept["state"], "not_pushed", "{kept}");
}
