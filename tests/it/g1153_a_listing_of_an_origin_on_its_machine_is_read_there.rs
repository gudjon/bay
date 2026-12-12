//! G1153. A listing of the store's origin on its own machine is read there, in one process.
//!
//! Asked 2026-12-12 (a fleet reading on bay 0.7.111): one machine's two runners started about 100
//! `git ls-remote` calls a minute to their origin on the same disk. Each started the origin's
//! `upload-pack` as a second process, which listed every ref the origin holds. So a listing whose
//! remote the store's route sends to a bare origin on this machine is one `for-each-ref` in the
//! origin, matched as `ls-remote` matches its patterns. An origin that hides refs from a listing
//! is listed by its own `upload-pack`, as before.
//!
//! The guards to mutate: `output_of` in `src/git.rs` asks `list_in_origin` first (leave it out,
//! and the first test counts listings of the origin); `hides_none` in `src/origin_list.rs` (answer
//! true, and the second test counts none).

#![cfg(target_os = "linux")]

use std::path::Path;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::value;
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring;
use crate::support;

use support::{TestBox, result_json};

const MAIN: &str = "refs/heads/main";

/// The Git processes a trace2 event log started, each as its arguments after `git`.
fn started(trace: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(trace)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["event"] == "start")
        .filter_map(|event| {
            event["argv"].as_array().map(|argv| {
                argv.iter()
                    .skip(1)
                    .filter_map(|word| word.as_str().map(str::to_owned))
                    .collect()
            })
        })
        .collect()
}

/// The `ls-remote` calls of the remote `origin` among `started`.
fn listings(started: &[Vec<String>]) -> usize {
    started
        .iter()
        .filter(|argv| argv.iter().any(|word| word == "ls-remote"))
        .filter(|argv| argv.iter().any(|word| word == "origin"))
        .count()
}

/// The reads of every ref in `origin` among `started`: `for-each-ref` there with the format of an
/// `ls-remote` line alone. Other reads of the origin print other formats, such as each ref's object.
fn reads_in(started: &[Vec<String>], origin: &Path) -> usize {
    let dir = format!("--git-dir={}", origin.display());
    started
        .iter()
        .filter(|argv| argv.len() == 3 && argv[0] == dir && argv[1] == "for-each-ref")
        .filter(|argv| argv[2].starts_with("--format=%(objectname)%09%(refname)"))
        .count()
}

/// Lands one change from a new view of `repo`, with trace2 events written to `trace`; the
/// Git processes it started.
fn land(test_box: &TestBox, repo: &Path, origin: &Path, trace: &Path) -> Vec<Vec<String>> {
    let (_, view) = test_box.start_and_edit(repo);
    let (code, landed) = result_json(
        test_box
            .bay(&view)
            .env("GIT_TRACE2_EVENT", trace)
            .args(["merge", "--wait"]),
    );
    assert_eq!(code, 0, "{landed}");
    let commit = landed["detail"]["commit"]
        .as_str()
        .unwrap_or_else(|| panic!("{landed}"));
    assert_eq!(value(test_box, origin, MAIN).as_deref(), Some(commit));
    started(trace)
}

#[test]
fn a_store_reads_its_origin_on_its_machine_without_an_ls_remote() {
    let test_box = TestBox::new();
    let (_, origin, repo) = mirroring(&test_box);
    let trace = test_box.path().join("trace-g1153.json");

    let started = land(&test_box, &repo, &origin, &trace);
    assert_eq!(listings(&started), 0, "{started:#?}");
    assert!(reads_in(&started, &origin) > 0, "{started:#?}");
}

#[test]
fn an_origin_that_hides_refs_is_listed_by_its_own_upload_pack() {
    let test_box = TestBox::new();
    let (_, origin, repo) = mirroring(&test_box);
    test_box.git_bare(
        &origin,
        &["config", "transfer.hideRefs", "refs/bay-origin/"],
    );
    let trace = test_box.path().join("trace-g1153-hidden.json");

    let started = land(&test_box, &repo, &origin, &trace);
    assert!(listings(&started) > 0, "{started:#?}");
    assert_eq!(reads_in(&started, &origin), 0, "{started:#?}");
}
