//! G1315: a red of main wakes the idle session that owns it, whatever machine found the red.
//!
//! The runner that finds a red asks its own machine's wake adapter to wake the owner. An owner on
//! another machine was woken by nothing, and heard of the red at its next prompt. Its idle wait
//! (`bay hook talk-wait`) now fetches the runners' logs and wakes it, once.
//!
//! Guards to mutate: `src/agent_hook.rs` `talk_wait`: the `logs` call left out (the clone never
//! holds the event); `src/notice.rs`: `holds_run` always true (a clone without the red's evidence
//! judges main green, and drops the red); `Reds::hear`: the cursor's `write` left out (the next
//! wait wakes it again).

#![cfg(unix)]

use std::io::Write as _;
use std::path::Path;
use std::process::{Output, Stdio};

use serde_json::json;

use crate::g630_a_red_that_fails_on_a_new_unit_tells_the_merge_on_its_paths::Suite;

/// `bay hook <event>` of session `session` in `dir`.
pub(crate) fn hook(suite: &Suite, dir: &Path, event: &str, session: &str) -> Output {
    let named = match event {
        "session.start" => "SessionStart",
        "turn.start" => "UserPromptSubmit",
        _ => "Stop",
    };
    let payload = json!({
        "session_id": session, "cwd": dir, "hook_event_name": named,
        "source": "startup", "prompt": "go on", "transcript_path": "/dev/null",
    });
    let mut child = suite
        .test_box()
        .bay_process(dir)
        .env("BAY_TEST_TALK_POLL_MS", "1")
        .args(["hook", event])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(payload.to_string().as_bytes()).unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

#[test]
fn a_red_found_on_another_machine_wakes_its_idle_owner_once() {
    let suite = Suite::new();
    suite.land(&["base", "--paths", "src"], &|view| {
        std::fs::write(view.join("src/base.rs"), "x\n").unwrap();
    });
    suite.run();

    // GIVEN two sessions on another machine, one of which lands the merge that breaks suite
    let away = suite.elsewhere();
    for session in ["s-owner", "s-other"] {
        let started = hook(&suite, &away, "session.start", session);
        assert!(started.status.success(), "{started:?}");
    }
    let broke = suite.land_in(
        &away,
        Some("s-owner"),
        &["broke", "--paths", "src", "units"],
        &|view| {
            std::fs::write(view.join("src/broke.rs"), "x\n").unwrap();
            std::fs::write(view.join("units/t1"), "fail\n").unwrap();
        },
    );
    let quiet = hook(&suite, &away, "talk-wait", "s-owner");
    assert_eq!(quiet.status.code(), Some(0), "no red yet: {quiet:?}");

    // WHEN the runner finds the red on its own machine
    suite.run();
    assert_eq!(suite.red()[0]["check"], "suite");
    std::thread::sleep(std::time::Duration::from_secs(2));

    // THEN the wait of the session that owns it wakes it, and no other session's does while the
    // owner is live (a test's live window is 4 s, so the owner says so again)
    let started = hook(&suite, &away, "session.start", "s-owner");
    assert!(started.status.success(), "{started:?}");
    let other = hook(&suite, &away, "talk-wait", "s-other");
    assert_eq!(other.status.code(), Some(0), "{other:?}");
    let woke = hook(&suite, &away, "talk-wait", "s-owner");
    let said = String::from_utf8(woke.stderr).unwrap();
    assert_eq!(woke.status.code(), Some(2), "{said}");
    assert!(said.contains(&broke) && said.contains("suite"), "{said}");

    // AND it is told once: neither the next wait nor the next prompt tells it again
    let again = hook(&suite, &away, "talk-wait", "s-owner");
    assert_eq!(again.status.code(), Some(0), "{again:?}");
    let prompt = hook(&suite, &away, "turn.start", "s-owner");
    let text = String::from_utf8(prompt.stdout).unwrap();
    assert!(!text.contains("suite"), "{text}");
}
