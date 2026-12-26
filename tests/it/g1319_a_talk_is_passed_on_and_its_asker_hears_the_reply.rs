//! G1319. An agent asked for another agent's work answered "ask X", and the asker sent it again.
//! `bay talk --pass <id> <agent>` hands the talk on: the next agent owes the reply, the first
//! asker hears it over any number of hands, and the passer owes nothing more.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/accept.rs` `fetch_talks`: the refspec of a passed talk left out (the asker never
//!   holds the next talk).
//! - `src/talk/pass.rs` `ask_of`: `asker` the sender of the old talk (two hands lose the asker).
//! - `src/talk/judge.rs` `create`: `may_pass` left out, or its `for` or its close test (the host
//!   takes a forged hand-on).
//! - `src/talk/judge.rs` `close`: the `PASSED` branch left out (a talk closes with no next one).

use crate::support;

use serde_json::{Value, json};
use support::talk::{TalkCase, canonical, contents, forge, from_now, hosted_talk, talk_ref};

/// `agent` asks `agent-b` to pick a codec: the talk's id.
fn asked(case: &TalkCase) -> String {
    let (code, sent) = case.talk(
        "agent",
        &[
            "agent-b",
            "Pick the codec",
            "--decision",
            "codec",
            "--context",
            "two are left",
        ],
    );
    assert_eq!(code, 0, "{sent}");
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    sent["detail"]["talk"].as_str().unwrap().to_owned()
}

/// `from` passes `id` on to `to`, who reads it: the next talk's id.
fn passed(case: &TalkCase, from: &str, id: &str, to: &str) -> String {
    let (code, passed) = case.talk(from, &["--pass", id, to, "You own the encoder"]);
    assert_eq!(code, 0, "{passed}");
    assert_eq!(passed["state"], "passed", "{passed}");
    assert_eq!(passed["detail"]["pushed"], true, "{passed}");
    let (code, status) = case.status(to);
    assert_eq!(code, 0, "{status}");
    passed["detail"]["talk"].as_str().unwrap().to_owned()
}

fn body(case: &TalkCase, actor: &str, id: &str) -> Value {
    let (code, shown) = case.talk(actor, &["--show", id]);
    assert_eq!(code, 0, "{shown}");
    shown["detail"]["body"].clone()
}

/// The host refuses these files as `agent-b`'s commit on `parent`, pushed to `name`: why.
fn refused(
    case: &TalkCase,
    parent: Option<&str>,
    files: &[(String, String)],
    name: &str,
) -> String {
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    // The commit has the time its newest file names, which may be a second ago by now.
    let newest: Value = serde_json::from_str(files.last().unwrap().1).unwrap();
    let field = if newest["sent"].is_string() {
        "sent"
    } else {
        "at"
    };
    let at = bay::clock::unix_of(newest[field].as_str().unwrap()).unwrap();
    let forged = forge(&case.b, &case.b_key, "agent-b", parent, &files, at);
    case.refused(&case.b, &format!("{forged}:{name}"))
}

#[test]
fn the_next_agent_answers_and_the_first_asker_is_told() {
    let case = hosted_talk();
    let id = asked(&case);
    let next = passed(&case, "agent-b", &id, "agent-c");

    let held = body(&case, "agent-c", &next);
    assert_eq!(held["what"], "Pick the codec", "{held}");
    assert_eq!(held["context"], "two are left", "{held}");
    assert_eq!(held["passes"], json!(id), "{held}");
    assert_eq!(held["for"], "agent", "{held}");
    assert_eq!(held["note"], "You own the encoder", "{held}");

    // The passer owes nothing more, and a second hand-on is the first one or refused.
    let (code, again) = case.talk("agent-b", &["--pass", &id, "agent-c"]);
    assert_eq!(code, 0, "{again}");
    assert_eq!(again["state"], "already_passed", "{again}");
    assert_eq!(again["detail"]["talk"], json!(next), "{again}");
    let (code, late) = case.talk("agent-b", &["--answer", &id, "av1"]);
    assert_eq!(code, 10, "{late}");

    let (code, answered) = case.talk("agent-c", &["--answer", &next, "av1"]);
    assert_eq!(code, 0, "{answered}");
    assert_eq!(answered["detail"]["from"], "agent", "{answered}");

    // The asker's own polls bring the close, then the next talk with its answer.
    let name = talk_ref("agent-c", &next);
    for _ in 0..2 {
        let (code, status) = case.status("agent");
        assert_eq!(code, 0, "{status}");
    }
    assert_eq!(case.local_tip(&case.a, &name), case.host_tip(&name));
    let repo = bay::repo::Repo::open(&case.a).unwrap();
    let told: Vec<String> = bay::talk::replies::pending(&repo, "agent", bay::live::unix_now())
        .unwrap()
        .replies
        .iter()
        .map(bay::talk::replies::line)
        .collect();
    assert!(
        told.iter().any(|line| line.contains(&id)
            && line.contains(&format!("was passed on to agent-c as talk {next}"))),
        "{told:?}"
    );
    assert!(
        told.iter()
            .any(|line| line.contains(&next) && line.contains("av1")),
        "{told:?}"
    );
}

#[test]
fn over_two_hands_the_first_asker_still_hears_it() {
    let case = hosted_talk();
    let (code, sent) = case.talk(
        "agent-c",
        &["agent", "Pick the codec", "--decision", "codec"],
    );
    assert_eq!(code, 0, "{sent}");
    let first = sent["detail"]["talk"].as_str().unwrap();
    let (code, status) = case.status("agent");
    assert_eq!(code, 0, "{status}");
    let second = passed(&case, "agent", first, "agent-b");
    // Not back to the one who asked first, whoever sent this one.
    let (code, back) = case.talk("agent-b", &["--pass", &second, "agent-c"]);
    assert_eq!(code, 10, "{back}");
    let third = passed(&case, "agent-b", &second, "agent");
    let held = body(&case, "agent", &third);
    assert_eq!(held["for"], "agent-c", "{held}");
    let (code, answered) = case.talk("agent", &["--answer", &third, "av1"]);
    assert_eq!(code, 0, "{answered}");
    for _ in 0..3 {
        let (code, status) = case.status("agent-c");
        assert_eq!(code, 0, "{status}");
    }
    let name = talk_ref("agent", &third);
    assert_eq!(case.local_tip(&case.c, &name), case.host_tip(&name));
}

#[test]
fn only_the_recipient_of_an_open_talk_that_owes_a_reply_passes_it_on() {
    let case = hosted_talk();
    let id = asked(&case);
    for (actor, to, why) in [
        ("agent-c", "agent-b", "only agent-b passes"),
        ("agent-b", "agent", "asked talk"),
        ("agent-b", "agent-b", "yours already"),
    ] {
        let (code, refused) = case.talk(actor, &["--pass", &id, to]);
        assert_eq!(code, 10, "{refused}");
        assert_eq!(refused["reason"], "TALK_REFUSED", "{refused}");
        assert!(refused.to_string().contains(why), "{refused}");
    }
    let (code, dry) = case.talk("agent-b", &["--pass", &id, "agent-c", "--dry-run"]);
    assert_eq!(code, 0, "{dry}");
    let next = dry["detail"]["talk"].as_str().unwrap();
    assert_eq!(case.local_tip(&case.b, &talk_ref("agent-c", next)), None);

    let (code, answered) = case.talk("agent-b", &["--answer", &id, "av1"]);
    assert_eq!(code, 0, "{answered}");
    let (code, late) = case.talk("agent-b", &["--pass", &id, "agent-c"]);
    assert_eq!(code, 10, "{late}");
    assert!(late.to_string().contains("nothing to pass on"), "{late}");

    let (code, note) = case.talk("agent", &["agent-b", "A note", "--no-reply"]);
    assert_eq!(code, 0, "{note}");
    let note = note["detail"]["talk"].as_str().unwrap();
    let (code, refused) = case.talk("agent-b", &["--pass", note, "agent-c"]);
    assert_eq!(code, 10, "{refused}");
}

#[test]
fn the_host_takes_no_half_and_no_forged_hand_on() {
    let case = hosted_talk();
    let id = asked(&case);
    let (code, dry) = case.talk("agent-b", &["--pass", &id, "agent-c", "--dry-run"]);
    assert_eq!(code, 0, "{dry}");
    let body = &dry["detail"]["body"];
    let next = dry["detail"]["talk"].as_str().unwrap();
    let name = talk_ref("agent-c", next);

    // The next talk alone: the old one stays open, so two agents would owe one reply.
    let alone = [("talk.json".to_owned(), canonical(body))];
    let why = refused(&case, None, &alone, &name);
    assert!(why.contains("by the push that closes it"), "{why}");

    // The same for an agent who never asked.
    let mut other = body.clone();
    other["for"] = json!("someone-else");
    let other = [("talk.json".to_owned(), canonical(&other))];
    let why = refused(&case, None, &other, &name);
    assert!(why.contains("asks the same, `for` agent"), "{why}");

    // The close alone: the reply would be owed by no one.
    let old = talk_ref("agent-b", &id);
    let tip = case.local_tip(&case.b, &old).unwrap();
    let mut files = contents(&case.b, &tip);
    files.push((
        "entries/0002-close.json".to_owned(),
        canonical(
            &json!({"schema": "bay.talk/1", "entry": "close", "talk": id,
            "actor": {"name": "agent-b", "session": "s-b"}, "state": "passed",
            "to": "agent-c", "by": next, "at": from_now(0)}),
        ),
    ));
    let why = refused(&case, Some(&tip), &files, &old);
    assert!(why.contains("closes as passed on by"), "{why}");

    // The whole of it is taken.
    passed(&case, "agent-b", &id, "agent-c");
}
