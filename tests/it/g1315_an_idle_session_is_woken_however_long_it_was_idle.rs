//! G1315: a talk wakes an idle session however long it was idle.
//!
//! The idle wait (`bay hook talk-wait`) ended after an hour and woke no one, so a talk sent to a
//! session idle for longer waited for its next turn. The wait now goes on while its agent lives.
//! At its end, a week, it wakes the session once, whose next stop starts the next wait. A wait
//! that long outlives a release, so between polls it moves in place to a bay installed meanwhile,
//! silent, with the session and the time it waited.
//!
//! Guards to mutate: `src/agent_hook.rs` `MAX_WAIT_S` (an hour: the first case ends unwoken), the
//! `limit` return, and the call of `move_quietly` (the new bay never runs).

#![cfg(unix)]

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::release_fixture::RetryBusy as _;
use crate::support::talk::{TalkCase, from_now, hosted_talk};

const NEWER: &str = "9.0.0";

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Reaped {
    /// How it ended, within `bound`, and its stderr.
    fn ended(&mut self, bound: Duration) -> (Option<i32>, String) {
        let deadline = Instant::now() + bound;
        while Instant::now() < deadline {
            if let Some(status) = self.0.try_wait().unwrap() {
                let mut said = String::new();
                let mut stderr = self.0.stderr.take().unwrap();
                stderr.read_to_string(&mut said).unwrap();
                return (status.code(), said);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the wait still runs after {bound:?}");
    }
}

/// `bay hook talk-wait` as `agent-b`, a second of its schedule scaled to `tick` milliseconds.
fn talk_wait(case: &TalkCase, tick: &str) -> Command {
    let mut wait = case.test_box.bay_process(case.clone_of("agent-b"));
    wait.env("BAY_ACTOR", "agent-b")
        .env("BAY_SESSION", "s-agent-b")
        .env("BAY_TEST_TALK_POLL_MS", tick)
        .args(["hook", "talk-wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    wait
}

#[test]
fn a_talk_wakes_a_session_idle_for_more_than_an_hour() {
    let case = hosted_talk();
    // GIVEN a session idle for more than an hour of the schedule (3.6 s here, and its polls)
    let mut wait = Reaped(talk_wait(&case, "1").spawn().unwrap());
    std::thread::sleep(Duration::from_secs(15));
    assert_eq!(wait.0.try_wait().unwrap(), None, "the wait ended unwoken");
    // WHEN a talk is sent to it
    let (code, sent) = case.talk(
        "agent",
        &[
            "agent-b",
            "Rebase onto the new parser",
            "--kind",
            "delivery",
            "--change",
            "abcd2345",
            "--follow-up",
            &from_now(3600),
        ],
    );
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap();
    // THEN it wakes with the talk's line
    let (code, said) = wait.ended(Duration::from_secs(30));
    assert_eq!(code, Some(2), "{said}");
    assert!(said.contains(&format!("bay: talk {id} ")), "{said}");
}

#[test]
fn a_wait_that_reaches_its_end_wakes_the_session_to_start_the_next() {
    let case = hosted_talk();
    let mut wait = Reaped(
        talk_wait(&case, "1")
            .env("BAY_TEST_TALK_WAIT_S", "120")
            .spawn()
            .unwrap(),
    );
    let (code, said) = wait.ended(Duration::from_secs(30));
    assert_eq!(code, Some(2), "{said}");
    assert_eq!(
        said,
        "bay: no talk came in this whole wait; nothing to do, the next wait goes on\n"
    );
}

#[test]
fn a_wait_moves_to_a_bay_installed_meanwhile_and_says_nothing() {
    let case = hosted_talk();
    // GIVEN bay as installed waits
    std::fs::create_dir_all(case.test_box.local_bin()).unwrap();
    let installed = case.test_box.local_bin().join("bay");
    std::fs::copy(env!("CARGO_BIN_EXE_bay"), &installed).unwrap();
    let model = talk_wait(&case, "20");
    let mut wait = Command::new(&installed);
    wait.args(model.get_args())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(dir) = model.get_current_dir() {
        wait.current_dir(dir);
    }
    for (name, value) in model.get_envs() {
        match value {
            Some(value) => wait.env(name, value),
            None => wait.env_remove(name),
        };
    }
    let mut wait = Reaped(wait.spawn_busy());
    std::thread::sleep(Duration::from_secs(2));
    // WHEN the box installs a newer bay over it, which logs what it is given
    let ran_new = case.test_box.home.join("ran-new");
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in --version) echo \"bay {NEWER}\"; exit 0;; esac\nfor a; do [ \"$a\" = --help ] && exit 0; done\necho \"$* session=$BAY_SESSION waited=$BAY_WAITED_S\" > {}\nexit 0\n",
        ran_new.display()
    );
    let next = case.test_box.local_bin().join(".bay.next");
    std::fs::write(&next, script).unwrap();
    let mut mode = std::fs::metadata(&next).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
    std::fs::set_permissions(&next, mode).unwrap();
    std::fs::rename(&next, &installed).unwrap();
    // THEN the same process is the new bay, told the session and the time waited, and an agent
    // that reads its stderr is told nothing of the move
    let (code, said) = wait.ended(Duration::from_secs(60));
    assert_eq!(code, Some(0), "{said}");
    assert_eq!(said, "");
    let ran = std::fs::read_to_string(&ran_new).unwrap();
    assert!(
        ran.contains("hook talk-wait session=s-agent-b waited="),
        "{ran}"
    );
    let waited = ran.trim().rsplit('=').next().unwrap();
    assert!(waited.parse::<u64>().is_ok(), "{ran}");
}
