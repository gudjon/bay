//! G1392: `examples/notify/github-status` posts what bay did with a branch as a commit status, once
//! per answer, and leaves every other event alone. G1411: the pull request whose newest commit it is
//! gets a refusal as a comment, and is closed once bay merged it, as GitHub sees no merge.
//!
//! Guards to mutate, in the example: the `kind` test (an unrelated event posts a status); the test
//! of `head.sha` in `pulls` (a pull request built on this one is closed too), or of `base.ref` (one into another branch is).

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
    let pulls = serde_json::json!([
        {"number": 7, "state": "open", "head": {"sha": "a1b2"}, "base": {"ref": "trunk"}},
        {"number": 8, "state": "open", "head": {"sha": "c3d4"}, "base": {"ref": "trunk"}},
        {"number": 9, "state": "closed", "head": {"sha": "a1b2"}, "base": {"ref": "trunk"}},
        {"number": 6, "state": "open", "head": {"sha": "a1b2"}, "base": {"ref": "staging"}},
    ]);
    write_executable(&dir.join("github-status"), PLUGIN);
    write_executable(
        &dir.join("gh"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\ncase \"$*\" in */pulls) echo '{pulls}' ;; esac\n",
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
        serde_json::json!({"kind": "branch", "state": "refused", "commit": "a1b2", "main": "trunk",
        "line": "x ".repeat(200), "conflicts": ["src/a.rs"], "next": "merge main"}),
    );
    let refused = std::fs::read_to_string(&calls).unwrap();
    assert!(refused.contains("issues/7/comments"), "{refused}");
    assert!(
        refused.contains("- `src/a.rs`\n\nNext: merge main"),
        "{refused}"
    );
    assert!(!refused.contains("state=closed"), "{refused}");
    send(
        serde_json::json!({"kind": "branch", "state": "merged", "commit": "a1b2", "main": "trunk",
        "line": "on main", "merged": "e5f6"}),
    );
    let merged = std::fs::read_to_string(&calls).unwrap();
    let merged = merged.strip_prefix(&refused).unwrap();
    assert!(merged.contains("into trunk as e5f6"), "{merged}");
    assert!(
        merged.contains("PATCH\nrepos/team/project/pulls/7\n-f\nstate=closed\n"),
        "{merged}"
    );
    assert!(
        !["/6", "/8", "/9"]
            .iter()
            .any(|other| merged.contains(other)),
        "{merged}"
    );
    let calls = refused;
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
