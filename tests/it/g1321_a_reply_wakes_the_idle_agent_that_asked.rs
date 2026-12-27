//! G1321: a reply to a talk wakes the idle agent that asked.
//!
//! The idle wait (`bay hook talk-wait`) fetched the replies to its actor's own talks and woke for
//! none of them, so an agent that asked and stopped learned the answer at its next prompt, whenever
//! that was. It now wakes on an answer, a backbrief, a hand-on, or an ask that expired unread. An
//! ack, or the read of a talk that owes no reply, wakes no one.
//!
//! G1344: nor does a talk that owes no reply itself: it is told at the next turn, unless it is urgent.
//!
//! Guards to mutate: `src/agent_hook.rs` `talk_wait`: the `replies::wake` call left out;
//! `src/talk/replies.rs` `wake`: the `any` test left out (an ack wakes), or `mark` left out (the
//! same answer wakes again); `src/talk/accept.rs` `accept`: the `Reader::Idle` test left out (a notice wakes);
//! `src/talk.rs` `wakes_no_one`: the `urgent` test left out (an urgent notice wakes no one).

#![cfg(unix)]

use std::io::Read as _;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::support::talk::{TalkCase, hosted_talk};

/// The idle wait of `agent`, a second of its schedule scaled to a millisecond, for at most
/// `limit` seconds of the schedule.
struct Wait(std::process::Child);

impl Drop for Wait {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Wait {
    fn new(case: &TalkCase, limit: &str) -> Self {
        let mut wait = case.test_box.bay_process(case.clone_of("agent"));
        wait.env("BAY_ACTOR", "agent")
            .env("BAY_SESSION", "s-agent")
            .env("BAY_TEST_TALK_POLL_MS", "1")
            .env("BAY_TEST_TALK_WAIT_S", limit)
            .args(["hook", "talk-wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        Self(wait.spawn().unwrap())
    }

    /// What it said as it woke the session.
    fn woke(mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if let Some(status) = self.0.try_wait().unwrap() {
                let mut said = String::new();
                let mut stderr = self.0.stderr.take().unwrap();
                stderr.read_to_string(&mut said).unwrap();
                assert_eq!(status.code(), Some(2), "{said}");
                return said;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the wait was not woken");
    }

    fn sleeps_on(&mut self) {
        std::thread::sleep(Duration::from_secs(4));
        assert_eq!(self.0.try_wait().unwrap(), None, "the wait was woken");
    }
}

const NOTHING: &str =
    "bay: no talk came in this whole wait; nothing to do, the next wait goes on\n";

fn ask(case: &TalkCase, args: &[&str]) -> String {
    let (code, sent) = case.talk("agent", args);
    assert_eq!(code, 0, "{sent}");
    sent["detail"]["talk"].as_str().unwrap().to_owned()
}

#[test]
fn an_answer_wakes_it_once_and_an_ack_does_not() {
    let case = hosted_talk();
    let id = ask(&case, &["agent-b", "Pick the codec", "--decision", "codec"]);
    let mut wait = Wait::new(&case, "600000");
    let (code, read) = case.status("agent-b");
    assert_eq!(code, 0, "{read}");
    wait.sleeps_on();

    let (code, answered) = case.talk("agent-b", &["--answer", &id, "av1"]);
    assert_eq!(code, 0, "{answered}");
    let said = wait.woke();
    assert!(
        said.contains(&format!(
            "bay: your talk {id} to agent-b is answered with av1"
        )),
        "{said}"
    );
    assert_eq!(Wait::new(&case, "120").woke(), NOTHING);
}

#[test]
fn a_hand_on_wakes_it_then_the_next_agents_answer() {
    let case = hosted_talk();
    let id = ask(&case, &["agent-b", "Pick the codec", "--decision", "codec"]);
    let (code, read) = case.status("agent-b");
    assert_eq!(code, 0, "{read}");
    let (code, passed) = case.talk("agent-b", &["--pass", &id, "agent-c"]);
    assert_eq!(code, 0, "{passed}");
    let next = passed["detail"]["talk"].as_str().unwrap();
    let said = Wait::new(&case, "600000").woke();
    assert!(
        said.contains(&format!("was passed on to agent-c as talk {next}")),
        "{said}"
    );

    let wait = Wait::new(&case, "600000");
    let (code, answered) = case.talk("agent-c", &["--answer", next, "av1"]);
    assert_eq!(code, 0, "{answered}");
    let said = wait.woke();
    assert!(
        said.contains(&format!(
            "bay: your talk {next} to agent-c is answered with av1"
        )),
        "{said}"
    );
}

#[test]
fn the_read_of_a_talk_that_owes_no_reply_wakes_no_one() {
    let case = hosted_talk();
    ask(&case, &["agent-b", "The store was compacted", "--no-reply"]);
    let (code, read) = case.status("agent-b");
    assert_eq!(code, 0, "{read}");
    assert_eq!(Wait::new(&case, "120").woke(), NOTHING);
}

#[test]
fn a_talk_that_owes_no_reply_waits_for_the_next_turn_and_an_urgent_one_wakes() {
    let case = hosted_talk();
    let tell = |args: &[&str]| {
        let (code, sent) = case.talk("agent-b", args);
        assert_eq!(code, 0, "{sent}");
        sent["detail"]["talk"].as_str().unwrap().to_owned()
    };
    let mut wait = Wait::new(&case, "600000");
    let quiet = tell(&["agent", "The run started", "--no-reply"]);
    wait.sleeps_on();

    let urgent = tell(&["agent", "Stop the run", "--no-reply", "--urgent"]);
    let said = wait.woke();
    assert!(said.contains(&urgent), "{said}");
    assert!(!said.contains(&quiet), "{said}");

    // It stayed unread, and the woken session's own read takes it.
    let (code, read) = case.status("agent");
    assert_eq!(code, 0, "{read}");
    let accepted = &read["detail"]["talk_accept"];
    assert_eq!(accepted["acked"], serde_json::json!([quiet]), "{read}");
}
