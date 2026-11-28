//! G975 (BACKLOG 396, a measurement of a run at 20 landings a minute, 2026-11-28: one runner
//! ran 8,480 Git calls in five minutes. A host hook asked Git for `bay.main` three times, and
//! an absent file cost a failed `cat-file blob` and a `rev-parse`: most of them the registry's
//! `removed` file, which a registry that never removed a key does not have). What a process
//! holds already costs no Git call:
//!
//! - a host hook reads bay's keys from its one config snapshot;
//! - an absent file costs no failed read: its blob and the tree that would name it are one read.
//!
//! Read from the trace a test build writes when `BAY_TEST_GIT_TRACE` names a file (G171).
//!
//! Guards to mutate: in `src/host.rs` `served_branch`, ask `git config --get` again (the hook
//! asks Git for its key); in `src/git.rs` `file_at`, read the blob alone first (an absent file
//! costs a failed read).

#![cfg(unix)]

use crate::support;

use std::path::Path;

use serde_json::Value;
use support::{
    AGENT, EXECUTOR, PRODUCER, REGISTRAR, TestBox, check_files, key_line, passing_result,
};

/// One traced Git call: its subcommand, its arguments past the global options, and its exit
/// code.
#[derive(Debug)]
struct Call {
    sub: String,
    args: Vec<String>,
    exit: i64,
}

/// The Git calls of the trace at `trace`; none when no bay process wrote it.
fn calls(trace: &Path) -> Vec<Call> {
    let Ok(text) = std::fs::read_to_string(trace) else {
        return Vec::new();
    };
    text.lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("{e}: {line}")))
        .map(|line| {
            let sub = line["sub"].as_str().unwrap_or_default().to_owned();
            let all: Vec<String> = line["args"]
                .as_array()
                .map(|args| {
                    args.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let args = all
                .iter()
                .position(|arg| *arg == sub)
                .map_or_else(Vec::new, |at| all[at + 1..].to_vec());
            Call {
                sub,
                args,
                exit: line["exit"].as_i64().unwrap_or(-1),
            }
        })
        .collect()
}

/// A host, and a repository whose origin it is, with main seeded: the box and the repository.
fn hosted() -> (TestBox, std::path::PathBuf) {
    let test_box = TestBox::new();
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    (test_box, repo)
}

/// The Git calls the host's hook ran for `git push -q origin <refs>` from `repo`.
fn pushed(test_box: &TestBox, repo: &Path, refs: &str) -> Vec<Call> {
    let trace = test_box.path().join("hook-trace.jsonl");
    let _ = std::fs::remove_file(&trace);
    let out = test_box
        .git(repo)
        .env("BAY_TEST_GIT_TRACE", &trace)
        .args(["push", "-q", "origin", refs])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = calls(&trace);
    assert!(!calls.is_empty(), "the hook ran no Git");
    calls
}

#[test]
fn a_host_hook_reads_bays_keys_from_its_one_config_snapshot() {
    // GIVEN a host, and a repository whose origin it is with a new commit on main
    let (test_box, repo) = hosted();
    std::fs::write(repo.join("src/b.rs"), "fn b() {}\n").unwrap();
    test_box.git_ok(&repo, &["add", "src/b.rs"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "b"]);

    // WHEN main is pushed to it
    let calls = pushed(&test_box, &repo, "main");

    // THEN its hook asked Git for none of bay's keys alone
    let asked: Vec<&Call> = calls
        .iter()
        .filter(|call| call.sub == "config" && call.args.iter().any(|arg| arg == "--get"))
        .filter(|call| call.args.iter().any(|arg| arg.starts_with("bay.")))
        .collect();
    assert!(asked.is_empty(), "{asked:?}");
}

#[test]
fn an_absent_file_costs_no_failed_read() {
    // GIVEN a host whose registry never removed a key, so it has no `removed` file
    let (test_box, repo) = hosted();
    let keys = test_box.keys();
    test_box.enroll(&repo, &keys);

    // WHEN a registry that enrols one more agent is pushed to it: its hook reads that registry
    // and the one before it
    let agents = key_line(AGENT, &keys.agent) + &key_line("agent-975", &keys.rogue);
    let files = [
        ("agent", agents),
        ("runner", key_line(EXECUTOR, &keys.executor)),
        ("producer", key_line(PRODUCER, &keys.producer)),
        ("registry", key_line(REGISTRAR, &keys.registry)),
    ];
    let commit = test_box.registry_commit(&repo, &keys, &files);
    test_box.git_ok(&repo, &["update-ref", "refs/bay/registry", &commit]);
    let calls = pushed(&test_box, &repo, "refs/bay/registry");

    // THEN no read of a file failed: an absent one is told by the tree read with its blob
    let failed: Vec<&Call> = calls
        .iter()
        .filter(|call| call.exit != 0)
        .filter(|call| {
            (call.sub == "cat-file" && call.args.first().is_some_and(|arg| arg == "blob"))
                || (call.sub == "rev-parse"
                    && call.args.last().is_some_and(|arg| arg.contains(':')))
        })
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
}
