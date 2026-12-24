//! G1175 (a record read, 2026-12-14: change lehfbaok read `landed` for 21 days, its landed
//! operation put back to `admitted` 46 s after the landing by a runner that had not seen it,
//! while main never held its commit and the remote held no landed marker of it. Its actor's
//! session had ended, so no land of its author came to open it again as G931 does, and the idle
//! pass of G1151 found no publication on main to end it at: every reader listed it as waiting).
//!
//! An idle runner pass now opens such a change again, once its record is older than a landing
//! under way could be: its operation ends failed `MERGE_OUTCOME_UNKNOWN` and the change is ready,
//! as G931's reopen leaves it, so its author, or one who adopts it, merges it again or gives it up.
//!
//! Guards to mutate: in `src/publish.rs` `end_left`, the `never_taken` branch dropped (the
//! change stays landed with its operation admitted); in `reopen_left`, the operation left as it
//! was (it stays admitted) or the change left landed; in `end_left`, the age test dropped (the
//! young landing opens again under a push that may still land it).
//!
//! G1179 (a record read, 2026-12-14: change lehfbaok, opened again so, read in `bay status` that
//! bay would look at it again on its next pass, with `retry_when` `by_itself`; no pass of bay's
//! does). Its status now sends its author to merge it again or give it up (`reopened` and
//! `advise_reopened` in `src/result.rs`, and `ended_say`).
//!
//! Guards to mutate: `reopened` false for every operation (the say and the advice are the
//! reason's own again); in `src/status.rs`, the `advise_reopened` call dropped (the row keeps
//! `by_itself`); in `ended_say`, the `reopened` arm dropped ("Not known yet").

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::Value;

use support::{TestBox, check_files, passing_result, result_json};

/// The change record of `id` as `git` reads it.
fn chain(git: &dyn Fn(&[&str]) -> String, id: &str) -> Value {
    serde_json::from_str(&git(&[
        "show",
        &format!("refs/bay/changes/{id}:change.json"),
    ]))
    .unwrap()
}

/// How many times the remote's main holds change `id`.
fn on_main(test_box: &TestBox, remote: &Path, id: &str) -> usize {
    test_box
        .trunk_change_ids(remote)
        .iter()
        .filter(|landed| **landed == id)
        .count()
}

/// Runs git in `dir` with `input` on its stdin: its stdout, trimmed.
fn git_with_input(test_box: &TestBox, dir: &Path, args: &[&str], input: &str) -> String {
    let mut child = test_box
        .git(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A change queued with one passing check, whose runner ended before its publishing push; then
/// the remote chain of the change says it landed, linking its candidate, with its operation put
/// back on the line as a later write of a runner that had not seen the landing left it, its record
/// committed `age_s` seconds ago. Main never holds it, and the remote holds no landed marker of it.
/// Answers the test box, the remote, the change, its view and the landing commit main lacks.
fn put_back_phantom(age_s: u64) -> (TestBox, PathBuf, String, PathBuf, String) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");
    let e1 = test_box.clone_of(&remote, "e1");
    test_box.git_ok(&e1, &["config", "bay.producerName", "e1-checks"]);
    let out = test_box
        .bay_process(&e1)
        .env("BAY_TEST_LAND_APART", "1")
        .env("BAY_TEST_KILL_AT", "before-publish")
        .args(["--json", "runner", "run", "--once"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(137), "{out:?}");

    let forger = test_box.clone_of(&remote, "forger");
    let name = format!("refs/bay/changes/{id}");
    test_box.git_ok(
        &forger,
        &["fetch", "-q", "origin", &format!("+{name}:{name}")],
    );
    let git = |args: &[&str]| test_box.git_ok(&forger, args);
    let head = git(&["rev-parse", &name]);
    let draft = git(&["rev-parse", &format!("{head}^2")]);
    let mut record = chain(&git, &id);
    record["state"] = Value::from("landed");
    let op = record["operations"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap();
    op["state"] = Value::from("admitted");
    op["outcome"] = Value::from("QUEUED");
    let candidate = op["attempts"].as_array().unwrap().last().unwrap()["commit"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut json = serde_json::to_string_pretty(&record).unwrap();
    json.push('\n');
    let blob = git_with_input(&test_box, &forger, &["hash-object", "-w", "--stdin"], &json);
    let tree = git_with_input(
        &test_box,
        &forger,
        &["mktree"],
        &format!("100644 blob {blob}\tchange.json\n"),
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let out = test_box
        .git(&forger)
        .env("GIT_COMMITTER_DATE", format!("@{} +0000", now - age_s))
        .args([
            "commit-tree",
            &tree,
            "-p",
            &head,
            "-p",
            &draft,
            "-p",
            &candidate,
        ])
        .args(["-m", &format!("queued {id}.1")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let commit = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    git(&["push", "-q", "origin", &format!("{commit}:{name}")]);
    assert_eq!(on_main(&test_box, &remote, &id), 0);
    (test_box, remote, id, view, candidate)
}

/// The rows of runner pass `ran` about change `id` that name `key`.
fn rows(ran: &Value, id: &str, key: &str) -> Vec<Value> {
    ran["detail"]["ran"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row["change"] == id && row.get(key).is_some())
        .collect()
}

#[test]
fn a_landing_main_never_took_left_waiting_opens_again_on_an_idle_pass() {
    // GIVEN a change whose chain says it landed an hour ago, with its operation put back on the
    // line, which main never took
    let (test_box, remote, id, view, candidate) = put_back_phantom(3600);
    let remote_git = |args: &[&str]| test_box.git_bare(&remote, args);
    assert_eq!(
        chain(&remote_git, &id)["operations"][0]["state"],
        "admitted"
    );

    // WHEN a runner makes an idle pass
    let executor = test_box.clone_of(&remote, "executor");
    let ran = test_box.bay_ok(&executor, &["runner", "run", "--once"]);

    // THEN the pass names the change opened again, at the landing commit main never took
    assert_eq!(
        rows(&ran, &id, "reopened_left"),
        [serde_json::json!({"change": id, "reopened_left": candidate})],
        "{ran}"
    );
    assert!(rows(&ran, &id, "ended_left").is_empty(), "{ran}");

    // AND the change is ready, its operation failed with the outcome unknown
    let record = chain(&remote_git, &id);
    assert_eq!(record["state"], "ready", "{record}");
    let ops = record["operations"].as_array().unwrap();
    assert_eq!(ops.len(), 1, "{record}");
    assert_eq!(ops[0]["state"], "failed", "{record}");
    assert_eq!(ops[0]["outcome"], "MERGE_OUTCOME_UNKNOWN", "{record}");

    // AND the next pass leaves it as it is
    let name = format!("refs/bay/changes/{id}");
    let tip = remote_git(&["rev-parse", &name]);
    let again = test_box.bay_ok(&executor, &["runner", "run", "--once"]);
    assert!(rows(&again, &id, "reopened_left").is_empty(), "{again}");
    assert_eq!(remote_git(&["rev-parse", &name]), tip);

    // AND (G1179) its status sends its author to merge it again or give it up, never to wait
    let status = test_box.bay_ok(&executor, &["status", &id]);
    let said = status["say"].as_str().unwrap_or_default();
    assert!(said.contains("opened it again"), "{status}");
    assert!(said.contains("bay abandon"), "{status}");
    assert!(!said.contains("next pass"), "{status}");
    let operation = &status["detail"]["changes"][0]["operation"];
    assert_eq!(operation["state"], "failed", "{status}");
    assert_eq!(operation["retry_when"], "after_fix", "{status}");
    assert_eq!(operation["asked_again"], false, "{status}");
    let next = operation["next_step"].as_str().unwrap_or_default();
    assert!(
        next.contains("bay merge") && next.contains("bay abandon"),
        "{status}"
    );

    // AND its author merges it again, and a runner lands it, once
    let (code, merged) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{merged}");
    let e2 = test_box.clone_of(&remote, "e2");
    test_box.git_ok(&e2, &["config", "bay.producerName", "e2-checks"]);
    for _ in 0..4 {
        let (code, ran) = result_json(test_box.bay(&e2).args(["runner", "run", "--once"]));
        assert_eq!(code, 0, "{ran}");
        if on_main(&test_box, &remote, &id) > 0 {
            break;
        }
    }
    assert_eq!(on_main(&test_box, &remote, &id), 1);
    assert_eq!(chain(&remote_git, &id)["state"], "landed");
}

#[test]
fn a_young_landing_main_lacks_left_waiting_is_left_as_it_is() {
    // GIVEN a change whose chain said a moment ago that it landed, with its operation put back
    // on the line, which main does not hold yet
    let (test_box, remote, id, _view, _candidate) = put_back_phantom(0);
    let remote_git = |args: &[&str]| test_box.git_bare(&remote, args);
    let name = format!("refs/bay/changes/{id}");
    let tip = remote_git(&["rev-parse", &name]);

    // WHEN a runner makes an idle pass
    let executor = test_box.clone_of(&remote, "executor");
    let ran = test_box.bay_ok(&executor, &["runner", "run", "--once"]);

    // THEN the change is left as it is: a landing may still be under way
    assert!(rows(&ran, &id, "reopened_left").is_empty(), "{ran}");
    assert_eq!(remote_git(&["rev-parse", &name]), tip);
    assert_eq!(chain(&remote_git, &id)["state"], "landed");
}
