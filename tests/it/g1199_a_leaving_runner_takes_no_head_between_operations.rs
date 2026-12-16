//! G1199 (a fleet finding, 2026-12-16: a runner whose binary was replaced took a queue head's
//! 35-minute batch between two of its operations, and moved to the new release only after it):
//! a runner that is leaving takes no head between its operations.
//!
//! As in G391, runner A holds the head in a check and is then killed, while runner B pre-checks
//! an entry behind it. B was asked to drain while that check ran: once A's head is abandoned and
//! B's check ends, B leaves the head and stops; a later pass takes the head.
//!
//! Guard to mutate, in `src/executor.rs`: the `leaving` term of the take between operations
//! (B takes A's head and lands it before it stops).

#![cfg(unix)]

use crate::support;

use std::io::BufRead as _;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use support::PRODUCER;
use support::queued::{Check, OTHER_PRODUCER, host};

const CONFIG: &str = "[runner]\nlease_s = 2\nheartbeat_s = 1\nahead = 2\n";

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The first line `out` writes, within two minutes.
fn first_line(out: impl std::io::Read + Send + 'static) -> String {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::BufReader::new(out).read_line(&mut line);
        let _ = send.send(line);
    });
    receive
        .recv_timeout(Duration::from_secs(120))
        .expect("the drained runner never stopped")
}

#[test]
fn a_drained_runner_leaves_a_stopped_runners_head_to_the_next_runner() {
    let held = host(&Check {
        config: CONFIG,
        policy: None,
        seed: &[("src/a.rs", "fn a() {}\n")],
        hold_first: true,
        fails: "false",
    });
    let one = held.queue("one", "src");
    let _two = held.queue("two", "src");
    let a = held.executor("exec-a", PRODUCER);
    let b = held.executor("exec-b", OTHER_PRODUCER);
    let mut runner_a = held.spawn(&a);
    held.wait_held();
    // B, a looping runner, finds the head held by a live A and pre-checks the entry behind it;
    // that check (run 2) holds.
    held.hold_run(2);
    let mut runner_b = Reaped(
        held.test_box
            .bay_process(&b)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    held.wait_held_run(2);
    // B is asked to drain while its check runs; A stops; A's head is abandoned after two leases.
    let asked = held.test_box.bay_ok(&b, &["runner", "drain"]);
    assert_eq!(asked["decision"], "ok", "{asked}");
    runner_a.kill().unwrap();
    let _ = runner_a.wait();
    std::thread::sleep(Duration::from_secs(6));
    held.go_run(2);
    let line = first_line(runner_b.0.stdout.take().unwrap());
    let pass: Value = serde_json::from_str(&line).unwrap();
    assert!(
        pass["detail"]["drained"]["asked_at"].is_string(),
        "the result names the drain: {pass}"
    );
    let took = pass["detail"]["ran"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["change"] == one.as_str() && row["decision"] == "merged");
    assert!(!took, "B took the head while it was leaving: {pass}");
    let status = runner_b.0.wait().unwrap();
    assert_eq!(status.code(), Some(0));
    assert!(!held.test_box.trunk_change_ids(&held.remote).contains(&one));
    // A later pass takes the head.
    let next = held.pass(&b);
    let landed = next["detail"]["ran"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["change"] == one.as_str() && row["decision"] == "merged");
    assert!(landed, "{next}");
}
