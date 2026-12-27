//! G1306 (seen 2026-12-24, bay 0.7.171): a change waited first in the line while another change
//! merged the same generation of its intent. The remote refused each push that held it, alone or
//! in a batch, and each time it kept its place and led the next batch, so no change merged for
//! an hour. A change whose generation merged as another change ends `CHANGE_SUPERSEDED`, gives up
//! its place, and the changes behind it merge. `bay start` takes its work up again.
//!
//! Guards to mutate: `src/publish.rs` `end_superseded` not ending the operation; `batch` not
//! calling it after a refused push; `batch` not setting such a member apart; `src/hook.rs`
//! `intent` taking a claim only with a change it creates (the start that takes it up is refused);
//! `src/awaiting.rs` or `src/status.rs` reading `Reason::retry_when` for an operation (G1336).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::PRODUCER;
use support::queued::{Check, Held, host, ran_for};
use support::result_json;

/// A host whose check passes every candidate, with batches of up to `max` changes.
fn line(max: u32) -> Held {
    host(&Check {
        config: &format!(
            "[runner]\nlease_s = 30\nheartbeat_s = 1\nbatch = {{ min = 1, max = {max} }}\n"
        ),
        policy: None,
        seed: &[("src/a.rs", "fn a() {}\n")],
        hold_first: false,
        fails: "false",
    })
}

/// The claims the remote holds.
fn claims(held: &Held) -> Vec<String> {
    held.test_box
        .git_bare(
            &held.remote,
            &["for-each-ref", "--format=%(refname)", "refs/bay/intent/"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Queues a change on `dir` that another change's claim beat to its generation, which then
/// merged: the first change main holds is that other change. Returns its id.
fn queue_superseded(held: &Held, file: &str, dir: &str) -> String {
    let before = claims(held);
    let id = held.queue(file, dir);
    let new: Vec<String> = claims(held)
        .into_iter()
        .filter(|claim| !before.contains(claim))
        .collect();
    assert_eq!(new.len(), 1, "the start claimed one generation: {new:?}");
    let host = |args: &[&str]| held.test_box.git_bare(&held.remote, args);
    host(&["update-ref", &new[0], &before[0]]);
    let merged = new[0].replacen("refs/bay/intent/", "refs/bay/landed-intent/", 1);
    host(&["update-ref", &merged, "refs/heads/main"]);
    id
}

/// Whether main holds `path`.
fn on_main(held: &Held, path: &str) -> bool {
    !held
        .test_box
        .git_bare(
            &held.remote,
            &["ls-tree", "--name-only", "main", "--", path],
        )
        .trim()
        .is_empty()
}

/// Whether change `id` holds a place in the line.
fn in_line(held: &Held, id: &str) -> bool {
    let repo = bay::repo::Repo::open(&held.repo).unwrap();
    bay::queue::Queue::read(&repo)
        .unwrap()
        .of(&format!("{id}.1"))
        .is_some()
}

/// Merges one change, so that main holds a merge of bay's: the runner's clone.
fn first_merge(held: &Held) -> PathBuf {
    let _ = held.queue("first", "first");
    let clone = held.executor("exec-a", PRODUCER);
    let _ = held.pass(&clone);
    assert!(on_main(held, "first/first.rs"));
    clone
}

/// Takes `id` up again and merges it.
fn take_up_and_merge(held: &Held, clone: &Path, id: &str) {
    let started = held.test_box.bay_ok(&held.repo, &["start", id]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    let (code, merged) = result_json(held.test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{merged}");
    let _ = held.pass(clone);
}

/// GIVEN a superseded change first in the line and two changes behind it
/// WHEN a runner makes its passes
/// THEN the first ends `CHANGE_SUPERSEDED` and leaves the line, the two merge, and the first
/// merges once its author takes it up again.
#[test]
fn a_superseded_head_leaves_the_line_and_the_changes_behind_it_merge() {
    let held = line(8);
    let clone = first_merge(&held);
    let first = queue_superseded(&held, "one", "one");
    let _ = held.queue("two", "two");
    let _ = held.queue("three", "three");
    let pass = held.pass(&clone);
    assert_eq!(
        ran_for(&pass, &first)["reason"],
        "CHANGE_SUPERSEDED",
        "{pass}"
    );
    assert!(!in_line(&held, &first), "it gave up its place");
    // G1336: nothing is left to wait for, so its author is told to act.
    let (_, status) = result_json(held.test_box.bay(&held.repo).args(["status", &first]));
    let operation = &status["detail"]["changes"][0]["operation"];
    assert_eq!(operation["outcome"], "CHANGE_SUPERSEDED", "{status}");
    assert_eq!(operation["retry_when"], "after_fix", "{status}");
    let _ = held.pass(&clone);
    assert!(on_main(&held, "two/two.rs") && on_main(&held, "three/three.rs"));
    assert!(!on_main(&held, "one/one.rs"));
    take_up_and_merge(&held, &clone, &first);
    assert!(on_main(&held, "one/one.rs"), "its work was kept");
}

/// GIVEN a superseded change second in the line
/// WHEN a runner makes its passes
/// THEN the changes before and behind it merge, and it leaves the line.
#[test]
fn a_superseded_member_does_not_stop_its_batch_again() {
    let held = line(8);
    let clone = first_merge(&held);
    let _ = held.queue("one", "one");
    let member = queue_superseded(&held, "two", "two");
    let _ = held.queue("three", "three");
    for _ in 0..3 {
        let _ = held.pass(&clone);
    }
    assert!(on_main(&held, "one/one.rs") && on_main(&held, "three/three.rs"));
    assert!(!on_main(&held, "two/two.rs"));
    assert!(!in_line(&held, &member));
}

/// GIVEN a runner that merges one change at a time, and a superseded change first in the line
/// WHEN the runner makes its passes
/// THEN the change leaves the line and the one behind it merges.
#[test]
fn a_superseded_change_that_merges_alone_leaves_the_line() {
    let held = line(1);
    let clone = first_merge(&held);
    let first = queue_superseded(&held, "one", "one");
    let _ = held.queue("two", "two");
    for _ in 0..2 {
        let _ = held.pass(&clone);
    }
    assert!(!in_line(&held, &first));
    assert!(on_main(&held, "two/two.rs"));
}

/// G1336: its reason read as one that lifts by waiting, so an idle session was never told.
///
/// GIVEN a session that left a change in the line, whose intent then merged as another change
/// WHEN a runner ends the change's operation and the session goes idle
/// THEN the session wakes with the refusal, and a second idle wait has nothing to say.
#[test]
fn an_idle_session_wakes_when_its_change_is_superseded() {
    const SESSION: &str = "s-g1336-seat";
    let held = line(8);
    let clone = first_merge(&held);
    let id = queue_superseded(&held, "one", "one");
    let (_, queued) = result_json(
        held.test_box
            .bay(&held.repo)
            .env("BAY_SESSION", SESSION)
            .args(["merge", &id]),
    );
    assert_eq!(queued["decision"], "queued", "{queued}");
    let _ = held.pass(&clone);
    let wait = || {
        let out = held
            .test_box
            .bay(&held.repo)
            .env("BAY_SESSION", SESSION)
            .env("BAY_TEST_TALK_POLL_MS", "20")
            .args(["hook", "talk-wait"])
            .write_stdin(format!(
                "{{\"session_id\": \"{SESSION}\", \"hook_event_name\": \"Stop\"}}"
            ))
            .timeout(std::time::Duration::from_secs(40))
            .output()
            .unwrap();
        let told = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.code(), told)
    };
    let (code, told) = wait();
    assert_eq!(code, Some(2), "{told}");
    assert!(
        told.contains(&id) && told.contains("CHANGE_SUPERSEDED"),
        "{told}"
    );
    assert_eq!(wait(), (Some(0), String::new()));
}
