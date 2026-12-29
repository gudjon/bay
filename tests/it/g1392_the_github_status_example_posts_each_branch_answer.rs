//! G1392: `examples/notify/github-status` posts what bay did with a branch as a commit status, once
//! per answer, and leaves every other event alone.
//!
//! Guard to mutate: the `kind` test in the example (an unrelated event posts a status).

#![cfg(unix)]

use std::io::Write as _;
use std::process::{Command, Stdio};

use crate::support;

use support::{TestBox, write_executable};

const PLUGIN: &str = include_str!("../../examples/notify/github-status");

#[test]
fn a_branch_answer_is_a_commit_status_and_another_event_is_none() {
    let test_box = TestBox::new();
    let dir = test_box.path().join("plugin");
    std::fs::create_dir_all(&dir).unwrap();
    let calls = dir.join("calls");
    write_executable(&dir.join("github-status"), PLUGIN);
    write_executable(
        &dir.join("gh"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
            calls.display()
        ),
    );
    let send = |event: serde_json::Value| {
        let mut child = Command::new(dir.join("github-status"))
            .arg("team/project")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(event.to_string().as_bytes()).unwrap();
        drop(stdin);
        assert!(child.wait().unwrap().success());
    };
    send(serde_json::json!({"kind": "merged", "state": "merged", "line": "x", "commit": "a1"}));
    assert!(!calls.exists());
    send(
        serde_json::json!({"kind": "branch", "state": "refused", "commit": "a1b2",
        "line": "x ".repeat(200)}),
    );
    let calls = std::fs::read_to_string(&calls).unwrap();
    assert!(
        calls.contains("repos/team/project/statuses/a1b2\n"),
        "{calls}"
    );
    assert!(calls.contains("state=failure\n"), "{calls}");
    let words = calls
        .lines()
        .find(|line| line.starts_with("description="))
        .unwrap();
    assert_eq!(words.chars().count(), "description=".len() + 140, "{calls}");
}
