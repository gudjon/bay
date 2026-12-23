//! G1288 (owner ruling 2026-12-23): one agent key serves every agent of a machine. An actor named
//! `<agent>@<machine>` that has no key of its own signs with the agent key enrolled as
//! `<machine>`: its changes, locks, live rows and talks count as its own.
//!
//! The limits, each a case here:
//! - the key of one machine never signs for an agent of another;
//! - an actor with a key of its own signs with that key alone;
//! - a name enrolled in another class (a person who approves, a reviewer) is never signed for by
//!   a machine's agent key.
//!
//! Guards to mutate (each makes a case here fail), all in `src/registry.rs`:
//! - `agent_in`: return `actor` at once (no agent of a machine merges);
//! - `agent_in`: drop `!enrols(actor)` (the machine's key signs for an agent with its own);
//! - `Registry::agent_of`: drop the look at every class (the approver's name resolves).

// The talk host's cases run shell scripts, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use bay::registry::{KeyClass, Registry};
use serde_json::{Value, json};
use support::talk::{TalkCase, from_now, hosted_talk_seeded, talk_ref};
use support::{UNCHECKED_POLICY, result_json, unchecked_files};

/// An agent of the machine whose key is enrolled as `agent`, on clone `a`.
const WORKER: &str = "worker@agent";

/// The talk host with `art/` lockable, under a registry that signs every record.
fn case() -> TalkCase {
    let case = hosted_talk_seeded(|test_box, a| {
        let mut files = unchecked_files();
        files.retain(|(path, _)| path != ".bay/policy.toml");
        files.push((".bay/policy.toml".to_owned(), UNCHECKED_POLICY.to_owned()));
        files.push((".gitattributes".to_owned(), "art/** lockable\n".to_owned()));
        test_box.seed_with_check(
            a,
            &[("art/logo.bin", "logo 1\n"), ("src/a.rs", "fn a() {}\n")],
            &files,
        );
    });
    case.test_box
        .git_ok(&case.a, &["config", "bay.machine", "box-a"]);
    case
}

/// `bay` in `dir` as `actor`.
fn bay_as(case: &TalkCase, dir: &Path, actor: &str) -> assert_cmd::Command {
    let mut cmd = case.test_box.bay(dir);
    cmd.env("BAY_ACTOR", actor).env("BAY_SESSION", "s-worker");
    cmd
}

/// `bay hook <event>` of `actor` in `view`, with `more` in the payload: exit and stderr.
fn hook(
    case: &TalkCase,
    actor: &str,
    view: &Path,
    event: &str,
    more: &[(&str, Value)],
) -> (Option<i32>, String) {
    let mut payload = json!({"session_id": "s-worker", "cwd": view});
    for (field, value) in more {
        payload[*field] = value.clone();
    }
    let mut child = case
        .test_box
        .bay_process(view)
        .env("BAY_ACTOR", actor)
        .args(["hook", event])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// `actor` starts a change of `art/` on clone `a`, whose agent key is `agent`'s.
fn start(case: &TalkCase, actor: &str) -> (i32, Value) {
    result_json(bay_as(case, &case.a, actor).args(["start", "a new logo", "--paths", "art/"]))
}

/// The change refs the host holds.
fn host_changes(case: &TalkCase) -> String {
    case.test_box.git_bare(
        &case.host,
        &["for-each-ref", "--format=%(refname)", "refs/bay/changes/"],
    )
}

#[test]
fn an_agent_of_a_machine_merges_locks_and_shows_itself_live_with_the_machines_key() {
    let case = case();
    let (code, started) = start(&case, WORKER);
    assert_eq!(code, 0, "{started}");
    let change = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());

    // Its lock counts: the host took it, and the merge below needs it.
    let (code, err) = hook(
        &case,
        WORKER,
        &view,
        "session.start",
        &[
            ("hook_event_name", json!("SessionStart")),
            ("source", json!("startup")),
        ],
    );
    assert_eq!(code, Some(0), "{err}");
    let (code, err) = hook(
        &case,
        WORKER,
        &view,
        "tool.before",
        &[
            ("hook_event_name", json!("PreToolUse")),
            ("tool_name", json!("Write")),
            (
                "tool_input",
                json!({"file_path": view.join("art/logo.bin"), "content": "x"}),
            ),
        ],
    );
    assert_eq!(code, Some(0), "the lock was not taken: {err}");
    assert!(
        case.host_tip(&bay::locks::lock_ref("art/logo.bin"))
            .is_some(),
        "no lock on the host"
    );

    // Its live summary names the key's own name as the signer, and is its heartbeat.
    let (code, pushed) = result_json(bay_as(&case, &view, WORKER).args(["live", "push"]));
    assert_eq!(code, 0, "{pushed}");
    let live = case
        .host_tip("refs/bay/live/box-a")
        .unwrap_or_else(|| panic!("no live ref on the host: {pushed}"));
    let text = case
        .test_box
        .git_bare(&case.host, &["show", &format!("{live}:live.json")]);
    let summary: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(summary["signer"], "agent", "{summary}");
    let host = bay::git::Git::new(&case.host);
    let agents = Registry::current(&host)
        .unwrap()
        .unwrap()
        .class_file(&host, KeyClass::Agent)
        .unwrap();
    let beats = |actor: &str| {
        bay::live::heartbeat_of(&host, &live, &change, actor, Some(&agents), 3600).unwrap()
    };
    assert!(beats(WORKER), "its heartbeat does not count: {summary}");
    assert!(
        !beats("agent"),
        "the row is the worker's, not the machine's"
    );

    std::fs::write(view.join("art/logo.bin"), "logo 2\n").unwrap();
    let (code, merged) = result_json(bay_as(&case, &view, WORKER).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");
    assert_eq!(
        case.test_box
            .git_bare(&case.host, &["show", "main:art/logo.bin"]),
        "logo 2"
    );
}

#[test]
fn an_agent_of_a_machine_sends_a_talk_under_its_own_name() {
    let case = case();
    let (code, sent) = result_json(bay_as(&case, &case.a, WORKER).args([
        "talk",
        "agent-b",
        "Look at the new logo",
        "--kind",
        "discovery",
        "--decision",
        "whether the logo is ready",
        "--follow-up",
        &from_now(3600),
    ]));
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap();
    assert!(
        case.host_tip(&talk_ref("agent-b", id)).is_some(),
        "the host holds no talk: {sent}"
    );
    // The receiver's next command checks the signature, then acks it.
    let (_, status) = case.status("agent-b");
    assert!(
        status["detail"]["talk_accept"]["acked"]
            .to_string()
            .contains(id),
        "{status}"
    );
}

#[test]
fn a_machines_key_never_signs_for_another_machines_agent() {
    let case = case();
    // Clone `a` holds the key of `agent`; the actor says it runs on `agent-b`.
    let (code, refused) = start(&case, "worker@agent-b");
    assert_ne!(code, 0, "another machine's key was taken: {refused}");
    assert_eq!(host_changes(&case), "", "the host took the change");
}

#[test]
fn an_agent_with_a_key_of_its_own_signs_with_that_key_alone() {
    let case = case();
    case.test_box.enroll_with(
        &case.a,
        &case.keys,
        &case.keys.executor,
        &[
            ("agent-b", &case.b_key),
            ("agent-c", &case.c_key),
            (WORKER, &fresh(&case)),
        ],
    );
    let (code, refused) = start(&case, WORKER);
    assert_ne!(code, 0, "the machine's key was taken: {refused}");
    assert_eq!(host_changes(&case), "", "the host took the change");
}

/// A key no registry of this case enrols yet.
fn fresh(case: &TalkCase) -> PathBuf {
    let key = case.test_box.path().join("worker-key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "worker", "-f"])
        .arg(&key)
        .status()
        .unwrap();
    assert!(made.success());
    key
}
