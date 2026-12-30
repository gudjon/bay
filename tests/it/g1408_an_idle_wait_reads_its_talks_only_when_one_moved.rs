//! G1408: an idle session's wait reads its talks in full only when something that concerns it moved.
//!
//! Each poll of each wait fetched and read all its talks to learn that nothing had come: on a
//! machine with 43 waits (2026-12-30) that started hundreds of Git processes a minute for one
//! talk a minute. A poll now compares one shared listing with what it last read in full.
//!
//! Guards to mutate: `src/talk/watch.rs` `Watch::poll`: `same` set to false (each poll reads in
//! full); `src/talk/send.rs` `push`: the `pushing` call left out (the wait does not learn of the talk
//! its own agent sent, so the answer does not wake it before the next full read); `src/talk/accept.rs`
//! `accept`: `outcome.fetched` left true (a talk whose fetch failed counts as read);
//! `src/talk/watch.rs` `asked`: each closed talk skipped (a replaced answer wakes no one).

#![cfg(unix)]

use std::io::Read as _;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use crate::support::talk::{TalkCase, hosted_talk};

/// What a trace line holds of a call that brings refs here.
const FETCH: &str = "\"sub\":\"fetch\"";

/// The idle wait of `agent`, a second of its schedule scaled to `ms`, its Git calls in `trace`.
fn wait(case: &TalkCase, trace: &Path, ms: &str) -> Child {
    let mut wait = case.test_box.bay_process(case.clone_of("agent"));
    wait.env("BAY_ACTOR", "agent")
        .env("BAY_TEST_TALK_POLL_MS", ms)
        .env("BAY_TEST_TALK_WAIT_S", "600000")
        .env("BAY_TEST_GIT_TRACE", trace)
        .args(["hook", "talk-wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    wait.spawn().unwrap()
}

fn calls(trace: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(trace).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

/// Waits until the wait has read in full twice, and has settled.
fn settled(trace: &Path) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while calls(trace)
        .iter()
        .filter(|call| call.contains(FETCH))
        .count()
        < 2
    {
        assert!(Instant::now() < deadline, "{:#?}", calls(trace));
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_secs(2));
}

fn woke(mut wait: Child, within: Duration) -> String {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if let Some(status) = wait.try_wait().unwrap() {
            let mut said = String::new();
            wait.stderr
                .take()
                .unwrap()
                .read_to_string(&mut said)
                .unwrap();
            assert_eq!(status.code(), Some(2), "{said}");
            return said;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = wait.kill();
    let _ = wait.wait();
    panic!("the wait was not woken");
}

#[test]
fn polls_with_nothing_new_fetch_nothing_and_a_talk_still_wakes() {
    let case = hosted_talk();
    let trace = case.test_box.path().join("wait.trace");
    // A poll each 0.6 to 1.2 s, and a full read each 9.6 s or more whatever moved.
    let wait = wait(&case, &trace, "20");
    settled(&trace);
    let before = calls(&trace).len();
    std::thread::sleep(Duration::from_secs(5));
    let idle = calls(&trace).split_off(before);
    assert!(!idle.is_empty(), "it went on asking the remote");
    assert!(
        idle.iter().all(|call| !call.contains(FETCH)) && idle.len() <= 20,
        "{idle:#?}"
    );

    let (code, sent) = case.talk("agent-b", &["agent", "Rebase onto the parser"]);
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap();
    assert!(woke(wait, Duration::from_secs(8)).contains(id));
}

#[test]
fn a_talk_whose_fetch_failed_is_fetched_at_the_next_poll() {
    let case = hosted_talk();
    let trace = case.test_box.path().join("wait.trace");
    let down = case.test_box.path().join("down");
    case.test_box.wrap_git(&format!(
        "case \" $* \" in *' fetch '*) [ ! -e '{}' ] || exit 1;; esac",
        down.display()
    ));
    // A full read each 48 s or more whatever moved: later than this test looks.
    let wait = wait(&case, &trace, "100");
    settled(&trace);
    let (code, sent) = case.talk("agent-b", &["agent", "Rebase onto the parser"]);
    std::fs::write(&down, "").unwrap();
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap();
    std::thread::sleep(Duration::from_secs(9));
    std::fs::remove_file(&down).unwrap();
    assert!(woke(wait, Duration::from_secs(20)).contains(id));
}

#[test]
fn an_answer_that_replaces_another_wakes_the_agent_that_asked() {
    let case = hosted_talk();
    let (code, sent) = case.talk(
        "agent",
        &["agent-b", "Pick the codec", "--decision", "codec"],
    );
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap();
    let answer = |value: &str, more: &[&str]| {
        let args = [&["--answer", id, value], more].concat();
        let (code, answered) = case.talk("agent-b", &args);
        assert_eq!(code, 0, "{answered}");
        answered["detail"]["answer"].as_str().unwrap().to_owned()
    };
    let first = answer("av1", &[]);
    let trace = case.test_box.path().join("first.trace");
    let said = woke(wait(&case, &trace, "100"), Duration::from_secs(20));
    assert!(said.contains("is answered with av1"), "{said}");

    // A full read each 48 s or more whatever moved: later than this test looks.
    let trace = case.test_box.path().join("next.trace");
    let next = wait(&case, &trace, "100");
    settled(&trace);
    answer("vp9", &["--supersedes", &first]);
    let said = woke(next, Duration::from_secs(20));
    assert!(said.contains("is answered with vp9"), "{said}");
}

#[test]
fn the_answer_to_a_talk_sent_while_it_waits_wakes_it() {
    let case = hosted_talk();
    let trace = case.test_box.path().join("wait.trace");
    // A full read each 48 s or more whatever moved: later than this test looks.
    let wait = wait(&case, &trace, "100");
    settled(&trace);
    let (code, sent) = case.talk(
        "agent",
        &["agent-b", "Pick the codec", "--decision", "codec"],
    );
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap();
    // The wait reads what its agent sent, then sleeps on.
    std::thread::sleep(Duration::from_secs(8));
    let (code, answered) = case.talk("agent-b", &["--answer", id, "av1"]);
    assert_eq!(code, 0, "{answered}");
    let said = woke(wait, Duration::from_secs(20));
    assert!(
        said.contains(&format!("your talk {id} to agent-b is answered with av1")),
        "{said}"
    );
}
