//! G1034 (BACKLOG 468). No seat deletes a talk, so each talk stayed on the remote for good: one
//! more ref that every push and fetch lists. A runner's compaction pass now moves a closed talk
//! whose tip is older than its window (the retention window, and never less than a week) into
//! its shard, as it moves a cut chain: the record keeps the talk's tip, its `talk.json`, its step
//! log and each of its entries. The host takes the delete of a talk's ref only in a push that
//! appends that whole record, only for a closed talk, and only past its window. `bay talk
//! --show` still reads the talk, from the record.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/compact.rs` `Seen::due`: the window check dropped (the talk moves on today's clock).
//! - `src/talk/compact.rs` `Seen::due`: the closed check dropped (the open talk moves).
//! - `src/hook.rs` `talk_ended`: answering `Ok` (the open and the young talk are deleted).
//! - `src/hook.rs` `read_appended`: the entries check dropped (a record short of an entry is taken).
//! - `src/talk/show.rs` `show_talk`: the fall back to `compact::kept` dropped (the show refuses).

#![cfg(unix)]

use crate::support;

use std::path::Path;

use serde_json::Value;
use support::shards::{blob, forge, index, path, push, step};
use support::talk::{TalkCase, from_now, hosted_talk_seeded, talk_ref};
use support::{result_json, unchecked_files};

/// The test build's talk clock skew: a pass or a hook with it set to [`past_the_window`] reads a
/// talk closed now as closed eight days ago.
pub(crate) const SKEW: &str = "BAY_TEST_TALK_CLOCK_SKEW_S";

/// A week and an hour, in seconds.
pub(crate) fn past_the_window() -> String {
    (bay::talk::replies::RECENT_S + 3600).to_string()
}

/// The talk host, with trunk under an unchecked policy whose retention cuts a change at once, so
/// a talk's window is a week.
pub(crate) fn host() -> TalkCase {
    hosted_talk_seeded(|test_box, a| {
        let mut files = unchecked_files();
        files.push((
            ".bay/config.toml".to_owned(),
            "[retention]\nwindow_s = 0\n".to_owned(),
        ));
        test_box.seed_with_check(a, &[("src/a.rs", "fn a() {}\n")], &files);
    })
}

/// A discovery talk from `agent` to `agent-b` about `decision`: its id.
fn sent(case: &TalkCase, what: &str, decision: &str) -> String {
    let follow_up = from_now(3600);
    let (code, sent) = case.talk(
        "agent",
        &[
            "agent-b",
            what,
            "--kind",
            "discovery",
            "--decision",
            decision,
            "--follow-up",
            &follow_up,
        ],
    );
    assert_eq!(code, 0, "{sent}");
    sent["detail"]["talk"].as_str().unwrap().to_owned()
}

/// [`sent`], then acked and answered by `agent-b`, so closed: its id.
pub(crate) fn answered(case: &TalkCase, what: &str, decision: &str) -> String {
    let id = sent(case, what, decision);
    let (code, status) = case.status("agent-b");
    assert_eq!(code, 0, "{status}");
    let (code, answer) = case.talk("agent-b", &["--answer", &id, "--value", "json"]);
    assert_eq!(code, 0, "{answer}");
    id
}

/// A change `agent` lands, so retention cuts its chain and a runner pass compacts.
pub(crate) fn land(case: &TalkCase, file: &str) -> String {
    let (id, view) = case.test_box.start_and_edit(&case.a);
    std::fs::write(view.join("src").join(file), "fn landed() {}\n").unwrap();
    let (code, landed) = result_json(case.test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    id
}

/// Runner passes in `executor`, its talk clock skewed by `skew`, until the host holds no `gone`,
/// at most 12. A pass that read no talk fails the case.
fn pass_until(case: &TalkCase, executor: &Path, skew: Option<&str>, gone: &str) {
    for _ in 0..12 {
        if case.host_tip(gone).is_none() {
            return;
        }
        let mut cmd = case.test_box.bay(executor);
        cmd.args(["runner", "run", "--once"]);
        if let Some(skew) = skew {
            cmd.env(SKEW, skew);
        }
        let (code, ran) = result_json(&mut cmd);
        assert_eq!(code, 0, "{ran}");
        for entry in ran["detail"]["ran"].as_array().into_iter().flatten() {
            assert!(entry.get("error").is_none(), "{ran}");
        }
        assert!(!ran.to_string().contains("no talk moved"), "{ran}");
    }
    assert_eq!(case.host_tip(gone), None, "{gone} is still on the host");
}

#[test]
fn a_closed_talk_past_its_window_moves_into_its_shard_and_still_shows() {
    let case = host();
    let closed = answered(&case, "Pick the wire format", "wire-format");
    let open = sent(&case, "Pick the log format", "log-format");
    let (closed_ref, open_ref) = (talk_ref("agent-b", &closed), talk_ref("agent-b", &open));
    let tip = case
        .host_tip(&closed_ref)
        .expect("the closed talk is on the host");
    let mut held = case.files(None, &tip);
    held.extend(["log".to_owned(), "target".to_owned()]);
    held.sort();
    let executor = case.test_box.clone_of(&case.host, "executor");
    case.test_box.use_keys(&executor, &case.keys);

    // WHEN a cut chain moves on today's clock: the closed talk is in its window, and stays
    let first = land(&case, "first.rs");
    pass_until(&case, &executor, None, &format!("refs/bay/changes/{first}"));
    assert_eq!(case.host_tip(&closed_ref).as_deref(), Some(tip.as_str()));
    assert!(case.host_tip(&open_ref).is_some(), "the open talk moved");

    // WHEN a cut chain moves a week and an hour on
    let skew = past_the_window();
    let second = land(&case, "second.rs");
    pass_until(&case, &executor, Some(&skew), &closed_ref);
    pass_until(
        &case,
        &executor,
        Some(&skew),
        &format!("refs/bay/changes/{second}"),
    );

    // THEN the closed talk left the host, and its shard holds its whole record
    assert_eq!(case.host_tip(&closed_ref), None);
    assert!(case.host_tip(&open_ref).is_some(), "the open talk moved");
    let shard = case
        .host_tip(&index(&closed_ref))
        .expect("the shard of the closed talk");
    let prefix = format!("{}/", path(&closed_ref));
    let mut kept: Vec<String> = case
        .files(None, &shard)
        .iter()
        .filter_map(|file| file.strip_prefix(&prefix).map(str::to_owned))
        .collect();
    kept.sort();
    assert_eq!(kept, held);

    // AND a clone that never fetched it shows it, from the record
    let (code, shown) = result_json(case.bay_as("agent-c").args(["talk", "--show", &closed]));
    assert_eq!(code, 0, "{shown}");
    assert_eq!(shown["state"], "shown", "{shown}");
    let detail = &shown["detail"];
    assert_eq!(detail["talk"], closed.as_str(), "{shown}");
    assert_eq!(detail["ref"], closed_ref.as_str(), "{shown}");
    assert_eq!(detail["kept"], shard.as_str(), "{shown}");
    assert_eq!(detail["signed"], Value::Null, "{shown}");
    assert_eq!(detail["closed"], "answered", "{shown}");
    assert_eq!(detail["what"], "Pick the wire format", "{shown}");
    let kinds: Vec<&Value> = detail["entries"]
        .as_array()
        .unwrap_or_else(|| panic!("{shown}"))
        .iter()
        .map(|entry| &entry["kind"])
        .collect();
    assert_eq!(kinds, ["ack", "answer"], "{shown}");
    assert_eq!(detail["entries"][1]["value"], "json", "{shown}");

    // AND an id no talk and no shard holds is refused
    let (code, missing) =
        result_json(
            case.bay_as("agent-c")
                .args(["talk", "--show", "aaaaaaaaaaaaaaaa"]),
        );
    assert_ne!(code, 0, "{missing}");
    assert!(
        missing.to_string().contains("in the remote's shards"),
        "{missing}"
    );
}

/// The record of talk `name` at `tip` in `agent`'s clone, as compaction writes it: each path and
/// its blob, its target and its step log first.
fn record(case: &TalkCase, name: &str, tip: &str) -> Vec<(String, String)> {
    let (test_box, repo) = (&case.test_box, case.a.as_path());
    let at = path(name);
    let mut record = vec![
        (
            format!("{at}/target"),
            blob(test_box, repo, &format!("{tip}\n")),
        ),
        (
            format!("{at}/log"),
            blob(test_box, repo, &step(test_box, repo, tip)),
        ),
    ];
    for file in case.files(Some(repo), tip) {
        let held = test_box.git_ok(repo, &["rev-parse", &format!("{tip}:{file}")]);
        record.push((format!("{at}/{file}"), held));
    }
    record
}

#[test]
fn the_host_deletes_a_talk_only_closed_past_its_window_with_its_whole_record() {
    let case = host();
    let closed = answered(&case, "Pick the wire format", "wire-format");
    let open = sent(&case, "Pick the log format", "log-format");
    let (closed_ref, open_ref) = (talk_ref("agent-b", &closed), talk_ref("agent-b", &open));
    let (test_box, repo) = (&case.test_box, case.a.as_path());
    for name in [&closed_ref, &open_ref] {
        test_box.git_ok(repo, &["fetch", "-q", "origin", &format!("+{name}:{name}")]);
    }
    let tip = |name: &str| case.host_tip(name).expect("the talk is on the host");
    let skew = past_the_window();
    let refused = |name: &str, entries: &[(String, String)], envs: &[(&str, &str)], why: &str| {
        let forged = forge(test_box, repo, &case.keys, name, entries);
        let refspecs = [format!("{forged}:{}", index(name)), format!(":{name}")];
        let (pushed, stderr) = push(test_box, repo, &refspecs, envs);
        assert!(!pushed, "{name} was deleted, though {why}");
        assert!(stderr.contains(why), "{why}: {stderr}");
    };
    let past = [(SKEW, skew.as_str())];

    // An open talk, past its window with its whole record.
    refused(
        &open_ref,
        &record(&case, &open_ref, &tip(&open_ref)),
        &past,
        "a talk is compacted only once it is closed",
    );
    // A closed talk with its whole record, on today's clock.
    let whole = record(&case, &closed_ref, &tip(&closed_ref));
    refused(
        &closed_ref,
        &whole,
        &[],
        &format!(
            "a closed talk is compacted only {} days after its last entry",
            bay::talk::replies::RECENT_S / 86_400
        ),
    );
    // A closed talk past its window, its record short of its answer.
    let short: Vec<(String, String)> = whole
        .iter()
        .filter(|(at, _)| !at.ends_with("-answer.json"))
        .cloned()
        .collect();
    assert_eq!(short.len() + 1, whole.len());
    refused(
        &closed_ref,
        &short,
        &past,
        &format!("the record of {closed_ref} does not hold the entries"),
    );
    assert!(case.host_tip(&open_ref).is_some());
    assert!(case.host_tip(&closed_ref).is_some());

    // AND the closed talk past its window, with its whole record, is deleted
    let forged = forge(test_box, repo, &case.keys, &closed_ref, &whole);
    let (pushed, stderr) = push(
        test_box,
        repo,
        &[
            format!("{forged}:{}", index(&closed_ref)),
            format!(":{closed_ref}"),
        ],
        &past,
    );
    assert!(pushed, "{stderr}");
    assert_eq!(case.host_tip(&closed_ref), None);
}
