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
    let told = told(&case.a, "agent");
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

/// While the host is away: `agent-b` passes `id` on to `agent-c`; the next talk's id.
fn passed_while_away(case: &TalkCase, id: &str) -> String {
    let away = case.host.with_extension("away");
    std::fs::rename(&case.host, &away).unwrap();
    let (code, kept) = case.talk("agent-b", &["--pass", id, "agent-c"]);
    std::fs::rename(&away, &case.host).unwrap();
    assert_eq!(code, 0, "{kept}");
    assert_eq!(kept["state"], "not_pushed", "{kept}");
    kept["detail"]["talk"].as_str().unwrap().to_owned()
}

#[test]
fn a_hand_on_made_while_the_host_is_away_goes_whole_with_the_next_read() {
    let case = hosted_talk();
    let id = asked(&case);
    let next = passed_while_away(&case, &id);
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    let old = talk_ref("agent-b", &id);
    assert_eq!(
        case.host_tip(&old),
        case.local_tip(&case.b, &old),
        "{status}"
    );
    assert!(
        case.host_tip(&talk_ref("agent-c", &next)).is_some(),
        "{status}"
    );
    let (code, status) = case.status("agent-c");
    assert_eq!(code, 0, "{status}");
    let (code, answered) = case.talk("agent-c", &["--answer", &next, "av1"]);
    assert_eq!(code, 0, "{answered}");
}

#[test]
fn a_hand_on_the_host_refuses_later_is_undone_and_the_passer_is_told() {
    let case = hosted_talk();
    let id = asked(&case);
    let next = passed_while_away(&case, &id);
    // The same agent passed it on from another clone first.
    let other = case.test_box.clone_of(&case.host, "b-other");
    let key = case.b_key.display().to_string();
    case.test_box
        .git_ok(&other, &["config", "bay.agentKey", &key]);
    let run = |args: &[&str]| {
        let mut bay = case.test_box.bay(&other);
        bay.env("BAY_ACTOR", "agent-b").env("BAY_SESSION", "s-b2");
        let (code, out) = support::result_json(bay.args(args));
        assert_eq!(code, 0, "{out}");
        out
    };
    run(&["status"]);
    let first = run(&["talk", "--pass", &id, "agent-c", "You own the encoder"]);
    assert_eq!(first["state"], "passed", "{first}");
    for _ in 0..2 {
        let (code, status) = case.status("agent-b");
        assert_eq!(code, 0, "{status}");
    }
    let old = talk_ref("agent-b", &id);
    assert_eq!(case.local_tip(&case.b, &old), case.host_tip(&old));
    let name = talk_ref("agent-c", &next);
    assert_eq!(case.host_tip(&name), None);
    assert_eq!(case.local_tip(&case.b, &name), None);
    let told = told(&case.b, "agent-b");
    assert!(
        told.iter()
            .any(|line| line.contains(&next) && line.contains("it is not sent")),
        "{told:?}"
    );
}

/// The lines of the replies `actor` is not told yet.
fn told(clone: &std::path::Path, actor: &str) -> Vec<String> {
    let repo = bay::repo::Repo::open(clone).unwrap();
    bay::talk::replies::pending(&repo, actor, bay::live::unix_now())
        .unwrap()
        .replies
        .iter()
        .map(bay::talk::replies::line)
        .collect()
}

/// A talk sent over a week ago and passed on now is one its asker still hears of.
#[test]
fn the_asker_of_an_old_talk_hears_the_reply_of_the_next_agent() {
    let case = hosted_talk();
    let sent = bay::live::unix_now() - 8 * 24 * 3600;
    let (code, dry) = case.talk(
        "agent",
        &[
            "agent-b",
            "Pick the codec",
            "--decision",
            "codec",
            "--dry-run",
        ],
    );
    assert_eq!(code, 0, "{dry}");
    let id = dry["detail"]["talk"].as_str().unwrap();
    let mut body = dry["detail"]["body"].clone();
    body["sent"] = json!(bay::clock::rfc3339_of(sent));
    let old = talk_ref("agent-b", id);
    let files = [("talk.json", &*canonical(&body))];
    let tip = forge(&case.a, &case.keys.agent, "agent", None, &files, sent);
    let from = case.a.display().to_string();
    case.test_box.git_ok(&case.a, &["update-ref", &old, &tip]);
    case.test_box
        .git_bare(&case.host, &["fetch", "-q", &from, &format!("{old}:{old}")]);

    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    let next = passed(&case, "agent-b", id, "agent-c");
    let (code, answered) = case.talk("agent-c", &["--answer", &next, "av1"]);
    assert_eq!(code, 0, "{answered}");
    for _ in 0..2 {
        let (code, status) = case.status("agent");
        assert_eq!(code, 0, "{status}");
    }
    let told = told(&case.a, "agent");
    assert!(
        told.iter().any(|line| line.contains("was passed on")),
        "{told:?}"
    );
    assert!(
        told.iter()
            .any(|line| line.contains(&next) && line.contains("av1")),
        "{told:?}"
    );
    assert!(
        !told
            .iter()
            .any(|line| line.contains("arrived") && line.contains(id)),
        "{told:?}"
    );
}

/// A new entry on an old talk is told alone: the entries of the time before were told then.
#[test]
fn a_late_close_does_not_tell_an_old_reply_again() {
    let case = hosted_talk();
    let now = bay::live::unix_now();
    let day = 24 * 3600;
    let ask = [
        "agent-b",
        "Pick the codec",
        "--decision",
        "codec",
        "--dry-run",
    ];
    let (code, dry) = case.talk("agent", &ask);
    assert_eq!(code, 0, "{dry}");
    let id = dry["detail"]["talk"].as_str().unwrap();
    let mut body = dry["detail"]["body"].clone();
    body["sent"] = json!(bay::clock::rfc3339_of(now - 9 * day));
    let entry = |kind: &str, at: u64| {
        json!({"schema": "bay.talk/1", "entry": kind, "talk": id, "status": "done",
            "state": "expired", "actor": {"name": "agent-b", "session": "s-b"},
            "at": bay::clock::rfc3339_of(at)})
    };
    let (body, back) = (
        canonical(&body),
        canonical(&entry("backbrief", now - 8 * day)),
    );
    let close = canonical(&entry("close", now));
    let files = [
        ("talk.json", &*body),
        ("entries/0001-backbrief.json", &*back),
        ("entries/0002-close.json", &*close),
    ];
    let mut tip: Option<String> = None;
    for (n, at) in [(1, now - 9 * day), (2, now - 8 * day), (3, now)] {
        let key = &case.keys.agent;
        tip = Some(forge(
            &case.a,
            key,
            "agent",
            tip.as_deref(),
            &files[..n],
            at,
        ));
    }
    let name = talk_ref("agent-b", id);
    case.test_box
        .git_ok(&case.a, &["update-ref", &name, &tip.unwrap()]);
    let told = told(&case.a, "agent");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("is closed"), "{told:?}");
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
