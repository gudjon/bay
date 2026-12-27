//! G1332. A tool that watches over agents could not read which talks wait for one of them:
//! `bay status` as that agent acks its talks, and `bay status --all` lists only the newest ones.
//! `bay talk --waiting <agent>` lists every talk that waits, marks none as read, and fails when
//! the remote does not answer, so an empty list means that nothing waits.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/waiting.rs` `waiting_in`: the `standing` filter left out (an expired talk).
//! - `src/talk/waiting.rs` `waiting_in`: the `listed` filter left out (a talk long compacted).
//! - `src/talk/waiting.rs` `fetched`: a failed listing read as an empty one.
//! - `src/talk/waiting.rs` `fetched`: a listed talk that did not arrive passed over.
//! - `src/talk/waiting.rs` `list`: the caller's own talks left out when it names a home.

// Each case runs shell scripts (the fixture's wrappers), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use serde_json::Value;
use support::plain_talk::Plain;

fn sent(case: &Plain, from: &str, args: &[&str]) -> String {
    let (code, sent) = case.bay(from, args);
    assert_eq!(code, 0, "{sent}");
    sent["detail"]["talk"].as_str().unwrap().to_owned()
}

/// What `bay talk --waiting` as `agent-c` lists for `agents`: each talk's id.
fn waiting(case: &Plain, agents: &[&str]) -> (Vec<String>, Value) {
    let mut args = vec!["talk"];
    for agent in agents {
        args.extend(["--waiting", agent]);
    }
    let (code, listed) = case.bay("agent-c", &args);
    assert_eq!(code, 0, "{listed}");
    let ids = listed["detail"]["talks"]
        .as_array()
        .unwrap_or_else(|| panic!("{listed}"))
        .iter()
        .map(|row| row["talk"].as_str().unwrap().to_owned())
        .collect();
    (ids, listed)
}

/// An ask waits until it is answered and a note until it is read, and the look itself is no read.
#[test]
fn what_waits_is_listed_until_it_is_answered_or_read() {
    let case = Plain::approvals();
    let ask = sent(&case, "agent", &["talk", "agent-b", "Stop job 12"]);
    let note = sent(
        &case,
        "agent",
        &["talk", "agent-b", "Main is green", "--no-reply"],
    );
    let other = sent(&case, "agent-b", &["talk", "agent", "Which format"]);
    let name = format!("refs/bay/talk/agent-b/{ask}");
    let tip = case.remote_tip(&name);

    let (ids, listed) = waiting(&case, &["agent-b"]);
    assert_eq!(ids.len(), 2, "{listed}");
    assert!(ids.contains(&ask) && ids.contains(&note), "{listed}");
    for row in listed["detail"]["talks"].as_array().unwrap() {
        assert!(row["ack_age_s"].is_null(), "{listed}");
    }
    assert_eq!(case.remote_tip(&name), tip, "the look wrote to the talk");
    let (both, listed) = waiting(&case, &["agent-b", "agent"]);
    assert_eq!(both.len(), 3, "{listed}");
    assert!(both.contains(&other), "{listed}");

    let (code, read) = case.bay("agent-b", &["status"]);
    assert_eq!(code, 0, "{read}");
    let (ids, listed) = waiting(&case, &["agent-b"]);
    assert_eq!(ids, std::slice::from_ref(&ask), "{listed}");
    assert!(
        listed["detail"]["talks"][0]["ack_age_s"].is_u64(),
        "{listed}"
    );

    let (code, answered) = case.bay("agent-b", &["talk", "--answer", &ask, "Stopped"]);
    assert_eq!(code, 0, "{answered}");
    let (ids, listed) = waiting(&case, &["agent-b"]);
    assert_eq!(ids, Vec::<String>::new(), "{listed}");
    assert!(
        listed["say"].as_str().unwrap().starts_with("No talk waits"),
        "{listed}"
    );
}

/// An ask or a note past its `--expires` waits for nobody, though it was never read.
#[test]
fn an_expired_talk_does_not_wait() {
    let case = Plain::approvals();
    let expires = support::talk::from_now(4);
    let ask = ["talk", "agent-b", "Join now", "--expires", &expires];
    sent(&case, "agent", &ask);
    let note = [
        "talk",
        "agent-b",
        "It ran",
        "--no-reply",
        "--expires",
        &expires,
    ];
    sent(&case, "agent", &note);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let (ids, listed) = waiting(&case, &["agent-b"]);
        if ids.is_empty() {
            break;
        }
        assert!(std::time::Instant::now() < until, "{listed}");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// A talk the remote dropped after its close does not wait, though this clone last saw it open.
#[test]
fn a_talk_the_remote_no_longer_holds_does_not_wait() {
    let case = Plain::approvals();
    let ask = sent(&case, "agent", &["talk", "agent-b", "Stop job 12"]);
    assert_eq!(waiting(&case, &["agent-b"]).0, std::slice::from_ref(&ask));
    case.test_box.git_bare(
        &case.remote,
        &["update-ref", "-d", &format!("refs/bay/talk/agent-b/{ask}")],
    );
    let (ids, listed) = waiting(&case, &["agent-b"]);
    assert_eq!(ids, Vec::<String>::new(), "{listed}");
}

/// No answer from the remote is a failure, never "nothing waits".
#[test]
fn a_remote_that_does_not_answer_fails_the_read() {
    let case = Plain::approvals();
    sent(&case, "agent", &["talk", "agent-b", "Stop job 12"]);
    waiting(&case, &["agent-b"]);
    let away = case.remote.with_extension("away");
    std::fs::rename(&case.remote, &away).unwrap();
    let (code, failed) = case.bay("agent-c", &["talk", "--waiting", "agent-b"]);
    assert_eq!(code, 20, "{failed}");
    assert_eq!(failed["decision"], "failed", "{failed}");
    std::fs::rename(&away, &case.remote).unwrap();
}

/// A talk the remote lists and this clone could not take is a failure, never left out: here the
/// clone's own copy of the talk went another way, so the fetch refuses it. The copy reads as a
/// talk, so only the check of what arrived can tell.
#[test]
fn a_listed_talk_that_does_not_arrive_fails_the_read() {
    let case = Plain::approvals();
    let ask = sent(&case, "agent", &["talk", "agent-b", "Stop job 12"]);
    let name = format!("refs/bay/talk/agent-b/{ask}");
    waiting(&case, &["agent-b"]);
    let tree = format!("{name}^{{tree}}");
    let made = case
        .test_box
        .git(&case.c)
        .args(["commit-tree", &tree, "-m", "another way"])
        .output()
        .unwrap();
    assert!(made.status.success());
    let commit = String::from_utf8(made.stdout).unwrap();
    let set = case
        .test_box
        .git(&case.c)
        .args(["update-ref", &name, commit.trim()])
        .status()
        .unwrap();
    assert!(set.success());
    let (code, failed) = case.bay("agent-c", &["talk", "--waiting", "agent-b"]);
    assert_eq!(code, 20, "{failed}");
    assert!(failed.to_string().contains(&name), "{failed}");
}

#[test]
fn a_name_that_is_a_pattern_is_refused() {
    let case = Plain::approvals();
    sent(&case, "agent", &["talk", "agent-b", "Stop job 12"]);
    let (code, refused) = case.bay("agent-c", &["talk", "--waiting", "*"]);
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "TALK_REFUSED", "{refused}");
}

/// Once the repository names a home, a talk there and one sent before both wait.
#[test]
fn a_home_and_the_repository_itself_are_both_read() {
    let home = Plain::approvals();
    let case = Plain::approvals();
    let before = sent(&case, "agent", &["talk", "agent-b", "Sent before"]);
    let url = home.remote.display().to_string();
    for dir in [&case.a, &case.c] {
        let set = case
            .test_box
            .git(dir)
            .args(["config", "bay.talkHome", &url])
            .status()
            .unwrap();
        assert!(set.success());
    }
    let after = sent(&case, "agent", &["talk", "agent-b", "Sent after"]);
    assert_eq!(home.remote_talks().len(), 1);
    let (ids, listed) = waiting(&case, &["agent-b"]);
    assert_eq!(ids.len(), 2, "{listed}");
    assert!(ids.contains(&before) && ids.contains(&after), "{listed}");
}
