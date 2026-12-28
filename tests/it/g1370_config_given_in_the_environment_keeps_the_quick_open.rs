//! G1370 (a measurement, 2026-12-28: 47 of the 49 agents of one machine were started with
//! `GIT_CONFIG_COUNT`, which turned the quick open of G810 off for each of them; a hook took 0.4 to
//! 0.65 s with it and 0.08 s without). A hook of an agent given config that cannot change what the
//! last open read, such as a thread count, reads what it read. Any other opens the repository.
//!
//! Guards to mutate, in `src/repo.rs`: `given_config_may_matter` returning `true` for any count (the
//! warm call runs Git), and returning `false` for every key (an include is served by another's open).

#![cfg(unix)]

use crate::support;

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;
use support::TestBox;

/// `bay hook tool.before` for a Bash call in `view`, given `config` in its environment: the Git
/// calls of its own process.
fn judged(test_box: &TestBox, view: &Path, config: &[(&str, &str)]) -> Vec<String> {
    let trace = test_box.path().join("trace");
    let payload = serde_json::json!({
        "session_id": "g1370-session",
        "transcript_path": "/dev/null",
        "cwd": view,
        "permission_mode": "bypassPermissions",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "ls -la"},
        "tool_use_id": "toolu_g1370",
    });
    let mut hook = test_box.bay_process(view);
    hook.args(["hook", "tool.before"])
        .env("BAY_TEST_GIT_TRACE", &trace)
        .env("GIT_CONFIG_COUNT", config.len().to_string());
    for (at, (key, value)) in config.iter().enumerate() {
        hook.env(format!("GIT_CONFIG_KEY_{at}"), key)
            .env(format!("GIT_CONFIG_VALUE_{at}"), value);
    }
    let mut child = hook
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let pid = child.id();
    assert_eq!(child.wait().unwrap().code(), Some(0));
    std::fs::read_to_string(&trace)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["pid"] == pid)
        .map(|line| format!("{} {}", line["sub"], line["args"]))
        .collect()
}

/// A change's view in a repository whose agent product is Claude Code.
fn view(test_box: &TestBox) -> PathBuf {
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &support::check_files("true", &support::passing_result(1), 1, 60),
    );
    test_box.commit_config(&repo, "main = \"main\"\n\n[agent]\nproduct = \"claude\"\n");
    test_box.fake_claude(Some("2.1.302"));
    let (_, view) = test_box.start_and_edit(&repo);
    view
}

#[test]
fn a_warm_call_given_plain_config_runs_no_git_process_of_its_own() {
    let test_box = TestBox::new();
    let view = view(&test_box);
    let threads = [("grep.threads", "2"), ("pack.threads", "2")];
    // GIVEN a call that opened the repository, given two thread counts in its environment
    assert_ne!(judged(&test_box, &view, &threads).len(), 0);
    // WHEN the session makes its next call
    let calls = judged(&test_box, &view, &threads);
    // THEN the hook ran no Git process of its own
    assert!(calls.is_empty(), "the warm call ran Git: {calls:#?}");
    // AND an agent given none reads the same open
    let calls = judged(&test_box, &view, &[]);
    assert!(calls.is_empty(), "an agent given none ran Git: {calls:#?}");
}

#[test]
fn a_call_given_config_that_may_matter_opens_the_repository_itself() {
    let test_box = TestBox::new();
    let view = view(&test_box);
    // GIVEN a call that opened the repository, given no config
    judged(&test_box, &view, &[]);
    assert_eq!(judged(&test_box, &view, &[]).len(), 0);
    let missing = test_box.path().join("missing");
    for (key, value) in [
        ("include.path", missing.to_str().unwrap()),
        ("Core.logAllRefUpdates", "true"),
        ("bay.main", "main"),
    ] {
        // WHEN a call is given a setting that may change where the repository is or what it reads
        let calls = judged(&test_box, &view, &[("grep.threads", "2"), (key, value)]);
        // THEN it opens the repository itself
        assert!(!calls.is_empty(), "{key} was served by another's open");
    }
}
