//! G1317. An agent whose session has ended accepts nothing, and a talk to it answered `sent` like
//! any other, so its sender waited for a reply that no one was there to write. `bay talk --urgent`
//! now waits for the ack: read, it says so with the ack's `wake`; not read in the wait, it is
//! `TALK_UNREAD` with exit 10, names who did not read it, and the talk stays sent.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/send.rs` `deliver`: `answered` left out (an unread one exits 0).
//! - `src/talk/round.rs` `fan_out`: the `ask.urgent` branch left out (so does a round).
//! - `src/talk/urgent.rs` `moved`: an empty list (an ack on the remote is never seen).

use crate::support;

use std::time::Duration;

use serde_json::{Value, json};
use support::result_json;
use support::talk::{TalkCase, hosted_talk, talk_ref};

/// `bay talk <args>` as `agent`, waiting at most `ms` for the read.
fn urgent(case: &TalkCase, ms: &str, args: &[&str]) -> (i32, Value) {
    result_json(
        case.bay_as("agent")
            .env("BAY_TEST_TALK_URGENT_MS", ms)
            .arg("talk")
            .args(args)
            .arg("--urgent"),
    )
}

#[test]
fn nobody_read_it_so_the_send_exits_10_and_the_talk_stays_sent() {
    let case = hosted_talk();
    let (code, unread) = urgent(&case, "500", &["agent-b", "Stop the capture"]);
    assert_eq!(code, 10, "{unread}");
    assert_eq!(unread["reason"], "TALK_UNREAD", "{unread}");
    assert_eq!(unread["detail"]["unread"], json!(["agent-b"]), "{unread}");
    let id = unread["detail"]["talk"].as_str().unwrap().to_owned();
    assert!(case.host_tip(&talk_ref("agent-b", &id)).is_some());

    // The same command again sends nothing new; once it was read, it says so.
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    let (code, read) = urgent(&case, "500", &["agent-b", "Stop the capture"]);
    assert_eq!(code, 0, "{read}");
    assert_eq!(read["detail"]["talk"], json!(id), "{read}");
    assert_eq!(read["detail"]["read"], true, "{read}");
    assert!(read["detail"]["wake"]["result"].is_string(), "{read}");
}

#[test]
fn a_read_during_the_wait_ends_it() {
    let case = hosted_talk();
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(200));
                let (_, status) = result_json(
                    case.bay_as("agent-b")
                        .env("BAY_TEST_TALK_COMMAND_UNBOUNDED", "1")
                        .arg("status"),
                );
                let acked = &status["detail"]["talk_accept"]["acked"];
                if acked.as_array().is_some_and(|acked| !acked.is_empty()) {
                    return;
                }
            }
            panic!("the talk never came");
        });
        let (code, read) = urgent(&case, "60000", &["agent-b", "Stop the capture"]);
        assert_eq!(code, 0, "{read}");
        assert_eq!(read["detail"]["read"], true, "{read}");
        reader.join().unwrap();
    });
}

#[test]
fn a_round_names_each_recipient_that_did_not_read_it() {
    let case = hosted_talk();
    let round = ["--to", "agent-b", "--to", "agent-c", "Stop the capture"];
    let (code, unread) = urgent(&case, "500", &round);
    assert_eq!(code, 10, "{unread}");
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    let (code, unread) = urgent(&case, "500", &round);
    assert_eq!(code, 10, "{unread}");
    assert_eq!(unread["detail"]["unread"], json!(["agent-c"]), "{unread}");
}
