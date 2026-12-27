//! G1316. An agent that only tells another agent something had two bad ways to do it: the recipient
//! wrote an answer that said nothing, or the talk stayed open and held one of the sender's 20
//! places to that recipient. `bay talk <who> "<what>" --no-reply` sends a talk that owes no reply:
//! the read closes it (`state: read`), the notice names no reply command, no answer to it is
//! taken, and it is counted apart from the talks that wait for a reply.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/accept.rs` `accept`: `close_read` left out (the talk stays open).
//! - `src/notice.rs` `arrived_from`: `read` left out of `tell` (no session is told).
//! - `src/notice.rs` `arrived_from`: `window` as `TOLD_READ_S` alone (a late hook tells nothing).
//! - `src/watch.rs` `talk_events`: the `READ` state left out (no `talk_arrived`).
//! - `src/talk.rs` `backlog`: the `owes_no_reply` filter left out (it takes a place of the 20).
//! - `src/talk/judge.rs` `close`: the `READ` branch without its `owes_no_reply` test (the host
//!   takes a talk that waits for a reply as read).

// The hook fixtures and adapters are run as on Unix.
#![cfg(unix)]

use crate::support;

use std::io::Write as _;
use std::path::Path;
use std::process::Stdio;

use serde_json::{Value, json};
use support::talk::{
    TalkCase, approvals_talk, canonical, contents, forge, from_now, hosted_talk, talk_ref,
};

fn fixture(name: &str, session: &str, cwd: &Path) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude-code-2.1.302")
        .join(name);
    let mut payload: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    payload["session_id"] = Value::from(session);
    payload["cwd"] = Value::from(cwd.display().to_string());
    payload
}

/// `bay hook <event>` as `agent-b` on its clone: its stderr, where a notice goes.
fn hook(case: &TalkCase, event: &str, name: &str) -> String {
    hook_at(case, event, name, "s-b", 0)
}

/// [`hook`] in `session`, `skew` seconds from now.
fn hook_at(case: &TalkCase, event: &str, name: &str, session: &str, skew: u64) -> String {
    // The live poll (G54) ran a moment ago, so the hook only tells what accept already acked.
    let now = bay::live::unix_now();
    std::fs::create_dir_all(case.b.join(".git/bay")).unwrap();
    std::fs::write(
        case.b
            .join(".git/bay")
            .join(bay::talk::poll::state_name("agent-b")),
        format!("{{\"last\": {now}}}"),
    )
    .unwrap();
    let payload = fixture(name, session, &case.b);
    let mut child = case
        .test_box
        .bay_process(&case.b)
        .env("BAY_ACTOR", "agent-b")
        .env("BAY_TEST_TALK_CLOCK_SKEW_S", skew.to_string())
        .args(["hook", event])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

/// `bay talk agent-b <what> <more>` as `agent`, taken: its id.
fn send(case: &TalkCase, what: &str, more: &[&str]) -> String {
    let mut args = vec!["agent-b", what];
    args.extend(more);
    let (code, sent) = case.talk("agent", &args);
    assert_eq!(code, 0, "{sent}");
    sent["detail"]["talk"].as_str().unwrap().to_owned()
}

fn closed(status: &Value) -> Value {
    status["detail"]["talk_accept"]["closed"].clone()
}

#[test]
fn the_read_closes_it_and_the_recipient_is_told_once_with_no_reply_command() {
    let case = hosted_talk();
    hook(&case, "session.start", "01-SessionStart.json");
    let id = send(&case, "The store was compacted at noon", &["--no-reply"]);

    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    assert_eq!(
        status["detail"]["talk_accept"]["acked"],
        json!([id]),
        "{status}"
    );
    assert_eq!(
        closed(&status),
        json!([{"talk": id, "state": "read"}]),
        "{status}"
    );
    // The ack and the close reached the host in that read.
    let name = talk_ref("agent-b", &id);
    assert_eq!(case.host_tip(&name), case.local_tip(&case.b, &name));

    let told = hook(&case, "step.end", "08-PostToolBatch.json");
    let line = told
        .lines()
        .find(|line| line.contains(&id))
        .unwrap_or_else(|| panic!("no line for the talk: {told}"));
    assert!(line.contains("owes no reply: read it with"), "{told}");
    assert!(!line.contains("reply with"), "{told}");
    let again = hook(&case, "step.end", "08-PostToolBatch.json");
    assert!(!again.contains(&id), "told twice: {again}");

    // Neither reply command takes it, and each says what to do instead.
    for args in [["--answer", &id, "ok"], ["--backbrief", &id, "done"]] {
        let (code, refused) = case.talk("agent-b", &args);
        assert_ne!(code, 0, "{refused}");
        assert!(
            refused.to_string().contains("owes no reply and takes none"),
            "{refused}"
        );
    }
}

/// A session is told of a talk read since it began, however late its next hook is; one that begins
/// long after the read is not.
#[test]
fn a_session_hears_of_a_read_hours_ago_and_a_later_one_does_not() {
    let case = hosted_talk();
    hook(&case, "session.start", "01-SessionStart.json");
    let id = send(&case, "The store was compacted at noon", &["--no-reply"]);
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    let late = 5 * 3600;
    let (start, step) = ("01-SessionStart.json", "08-PostToolBatch.json");
    hook_at(&case, "session.start", start, "s-late", late);
    let other = hook_at(&case, "step.end", step, "s-late", late);
    assert!(!other.contains(&id), "{other}");
    let told = hook_at(&case, "step.end", step, "s-b", late);
    assert!(told.contains(&id), "not told: {told}");
}

#[test]
fn both_sides_see_it_in_their_events() {
    let case = approvals_talk();
    let (code, sent) = case.bay(
        "agent",
        &["talk", "agent-b", "The store was compacted", "--no-reply"],
    );
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap().to_owned();
    let (_, before) = case.since("agent", None, &id, &[]);
    let kinds = |events: &[Value]| -> Vec<Value> {
        events.iter().map(|event| event["kind"].clone()).collect()
    };
    let (arrived, _) = case.since("agent-b", None, &id, &[]);
    assert!(
        kinds(&arrived).contains(&json!("talk_arrived")),
        "{arrived:?}"
    );
    let (events, _) = case.since("agent", Some(&before), &id, &[]);
    let closed: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == "talk_closed")
        .collect();
    assert_eq!(closed.len(), 1, "the sender sees the read: {events:?}");
    assert_eq!(closed[0]["state"], "read", "{events:?}");
}

#[test]
fn unread_ones_take_no_place_of_the_talks_that_wait_for_a_reply() {
    let case = hosted_talk();
    for n in 0..bay::talk::BAY_TALK_OPEN_MAX {
        send(&case, &format!("Note {n}"), &["--no-reply"]);
    }
    for n in 0..bay::talk::BAY_TALK_OPEN_MAX {
        send(&case, &format!("Ask {n}"), &[]);
    }
    let (code, refused) = case.talk("agent", &["agent-b", "One ask more"]);
    assert_ne!(code, 0, "{refused}");
    assert!(
        refused.to_string().contains("BAY_TALK_OPEN_MAX 20"),
        "{refused}"
    );
    send(&case, "One note more", &["--no-reply"]);
}

#[test]
fn it_names_no_reply_time_and_the_host_closes_no_other_talk_as_read() {
    let case = hosted_talk();
    let time = from_now(3600);
    for more in [["--follow-up", time.as_str()], ["--decides", "agent-c"]] {
        let mut args = vec!["agent-b", "A note", "--no-reply"];
        args.extend(more);
        let out = case
            .bay_as("agent")
            .arg("talk")
            .args(&args)
            .output()
            .unwrap();
        let why = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{why}");
        assert!(why.contains("cannot be used with"), "{why}");
    }

    let id = send(&case, "Which colour?", &[]);
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    assert_eq!(closed(&status), json!([]), "an ask stays open: {status}");
    let name = talk_ref("agent-b", &id);
    let tip = case.local_tip(&case.b, &name).unwrap();
    // One reading of the clock: the host compares the entry's time with its commit's.
    let now = bay::live::unix_now();
    let close = canonical(
        &json!({"schema": "bay.talk/1", "entry": "close", "talk": id,
        "actor": {"name": "agent-b", "session": "s-b"}, "state": "read", "at": bay::clock::rfc3339_of(now)}),
    );
    let mut files = contents(&case.b, &tip);
    files.push(("entries/0002-close.json".to_owned(), close));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let forged = forge(&case.b, &case.b_key, "agent-b", Some(&tip), &files, now);
    let why = case.refused(&case.b, &format!("{forged}:{name}"));
    assert!(why.contains("does not close as read"), "{why}");
}

/// G1344: a notice that nobody read before its `expires` closes with no line about it.
#[test]
fn one_that_expired_unread_is_not_told() {
    let case = hosted_talk();
    hook(&case, "session.start", "01-SessionStart.json");
    let soon = from_now(2);
    let late = send(
        &case,
        "The run started",
        &["--no-reply", "--expires", &soon],
    );
    let kept = send(&case, "The run ended", &["--no-reply"]);
    std::thread::sleep(std::time::Duration::from_secs(4));
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    assert!(closed(&status).to_string().contains("expired"), "{status}");
    let told = hook(&case, "step.end", "08-PostToolBatch.json");
    assert!(told.contains(&kept), "{told}");
    assert!(!told.contains(&late), "{told}");
}
