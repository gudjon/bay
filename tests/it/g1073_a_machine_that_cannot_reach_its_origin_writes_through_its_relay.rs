//! G1073. A machine that cannot reach its origin writes through its relay.
//!
//! A machine whose origin does not answer writes its push to the hosted remote as a request,
//! `refs/bay-relay/<machine>/<id>`: a commit of the empty tree whose parents are the commits it
//! writes and whose message lists the writes. `bay host serve` applies each request to the
//! origin as one atomic push of its writes and its answer, so the origin's hook judges it as it
//! judges any push, and sends the answer, `refs/bay-relay-done/<machine>/<id>`, to the hosted
//! remote once the hosted remote holds what the request wrote; then it removes the request. A
//! request is applied once, a request the origin refuses is answered with why, and no one but
//! the origin's serve writes an answer or a mark to the origin.

// The origin's hooks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use std::path::Path;

use serde_json::{Value, json};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, fleet, serve_once, value,
};
use crate::support::{TestBox, result_json};

/// Writes to the hosted remote `hosted`, from `repo`, a request of the relay from `machine`
/// whose message is `message` and whose parents are `parents`: returns its id.
fn request_of(
    test_box: &TestBox,
    repo: &Path,
    hosted: &Path,
    machine: &str,
    parents: &[&str],
    message: &str,
) -> String {
    let tree = test_box.git_ok(repo, &["hash-object", "-w", "-t", "tree", "/dev/null"]);
    let mut args = vec!["commit-tree", tree.as_str()];
    for &parent in parents {
        args.extend(["-p", parent]);
    }
    args.extend(["-m", message]);
    let id = test_box.git_ok(repo, &args);
    let name = format!("{id}:refs/bay-relay/{machine}/{id}");
    test_box.git_ok(repo, &["push", "-q", hosted.to_str().unwrap(), &name]);
    id
}

/// [`request_of`] for `writes`, each (name, old, new) with an empty id for no ref.
fn request(
    test_box: &TestBox,
    repo: &Path,
    hosted: &Path,
    machine: &str,
    writes: &[(&str, &str, &str)],
) -> String {
    let listed: Vec<Value> = writes
        .iter()
        .map(|(name, old, new)| json!({"name": name, "old": old, "new": new}))
        .collect();
    let message = json!({"schema": "bay.relay/1", "writes": listed}).to_string();
    let parents: Vec<&str> = writes
        .iter()
        .map(|(_, _, new)| *new)
        .filter(|new| !new.is_empty())
        .collect();
    request_of(test_box, repo, hosted, machine, &parents, &message)
}

/// What the answer in `bare` to the request `id` from `machine` says, `None` while it has
/// none. An answer's first parent is its request.
fn answer(test_box: &TestBox, bare: &Path, machine: &str, id: &str) -> Option<Value> {
    let at = value(
        test_box,
        bare,
        &format!("refs/bay-relay-done/{machine}/{id}"),
    )?;
    assert_eq!(
        value(test_box, bare, &format!("{at}^1")).as_deref(),
        Some(id)
    );
    let commit = test_box.git_bare(bare, &["cat-file", "commit", &at]);
    let (_, message) = commit.split_once("\n\n").unwrap();
    Some(serde_json::from_str(message).unwrap())
}

fn requested(test_box: &TestBox, hosted: &Path, machine: &str, id: &str) -> Option<String> {
    value(test_box, hosted, &format!("refs/bay-relay/{machine}/{id}"))
}

#[test]
fn an_origin_applies_a_request_once_answers_it_and_removes_it() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    // The first serve said on the hosted remote that this origin serves the relay.
    assert!(value(&test_box, &hosted, "refs/bay-origin/relay").is_some());
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();

    // A request for a new branch: the origin takes it, and its hook sends it on.
    let topic = commit_on(&test_box, &repo, &trunk, "topic");
    let writes = [("refs/heads/topic", "", topic.as_str())];
    let id = request(&test_box, &repo, &hosted, "laptop-a", &writes);
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["requests"], 1, "{served}");
    assert_eq!(relay["taken"], 1, "{served}");
    assert_eq!(relay["answered"], 1, "{served}");
    assert_eq!(relay["deleted"], 1, "{served}");
    for bare in [&origin, &hosted] {
        let held = value(&test_box, bare, "refs/heads/topic");
        assert_eq!(held.as_deref(), Some(topic.as_str()));
    }
    let said = answer(&test_box, &hosted, "laptop-a", &id).unwrap();
    assert_eq!(said["taken"], true, "{said}");
    assert_eq!(requested(&test_box, &hosted, "laptop-a", &id), None);

    // The same request again is never applied again: its answer stands, and it is removed.
    let again = format!("{id}:refs/bay-relay/laptop-a/{id}");
    test_box.git_ok(&repo, &["push", "-q", hosted.to_str().unwrap(), &again]);
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["replayed"], 1, "{served}");
    assert_eq!(relay["taken"], 0, "{served}");
    assert_eq!(relay["deleted"], 1, "{served}");
    assert_eq!(requested(&test_box, &hosted, "laptop-a", &id), None);

    // A request whose lease is stale is refused, and its answer says why.
    let other = commit_on(&test_box, &repo, &trunk, "other");
    let writes = [("refs/heads/topic", "", other.as_str())];
    let stale = request(&test_box, &repo, &hosted, "laptop-a", &writes);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["relay"]["refused"], 1, "{served}");
    let held = value(&test_box, &hosted, "refs/heads/topic");
    assert_eq!(held.as_deref(), Some(topic.as_str()));
    let said = answer(&test_box, &hosted, "laptop-a", &stale).unwrap();
    assert_eq!(said["taken"], false, "{said}");
    assert_eq!(said["rejected"][0][0], "refs/heads/topic", "{said}");
    let why = said["rejected"][0][1].as_str().unwrap();
    assert!(why.contains("stale info"), "{said}");
}

#[test]
fn a_serve_stopped_after_it_applied_a_request_answers_it_on_its_next_pass() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    let topic = commit_on(&test_box, &repo, &trunk, "topic");
    let writes = [("refs/heads/topic", "", topic.as_str())];
    let id = request(&test_box, &repo, &hosted, "laptop-a", &writes);

    // The serve stops between the apply and the answer: the origin holds the answer alone.
    let (code, stopped) = result_json(
        test_box
            .bay(test_box.path())
            .env("BAY_TEST_RELAY_STOP", "applied")
            .args(["host", "serve", origin.to_str().unwrap(), "--once"]),
    );
    assert_ne!(code, 0, "{stopped}");
    assert!(answer(&test_box, &origin, "laptop-a", &id).is_some());
    assert_eq!(answer(&test_box, &hosted, "laptop-a", &id), None);
    let held = value(&test_box, &hosted, "refs/heads/topic");
    assert_eq!(held.as_deref(), Some(topic.as_str()));

    // The next pass applies nothing again and sends the answer it holds.
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["replayed"], 1, "{served}");
    assert_eq!(relay["taken"], 0, "{served}");
    assert_eq!(relay["answered"], 1, "{served}");
    assert_eq!(relay["deleted"], 1, "{served}");
    let said = answer(&test_box, &hosted, "laptop-a", &id).unwrap();
    assert_eq!(said["taken"], true, "{said}");
    assert_eq!(requested(&test_box, &hosted, "laptop-a", &id), None);
}

#[test]
fn no_one_but_the_origins_serve_writes_an_answer_or_a_mark_to_the_origin() {
    let test_box = TestBox::new();
    let (_hosted, origin, repo) = fleet(&test_box);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    let made = commit_on(&test_box, &repo, &trunk, "made");
    for name in [
        format!("refs/bay-relay-done/laptop-a/{made}"),
        format!("refs/bay-relay/laptop-a/{made}"),
        "refs/bay-origin/relay".to_owned(),
    ] {
        let out = test_box
            .git(&repo)
            .args(["push", origin.to_str().unwrap(), &format!("{made}:{name}")])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: {said}");
        assert!(
            said.contains("is written only by the origin's own serve"),
            "{name}: {said}"
        );
        assert_eq!(value(&test_box, &origin, &name), None, "{name}");
    }
}

#[test]
fn a_request_with_no_answer_is_removed_and_a_relay_turned_off_takes_its_mark_away() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    let made = commit_on(&test_box, &repo, &trunk, "made");
    let other = commit_on(&test_box, &repo, &trunk, "other");

    // A request is named by its own id: a name that names another value, or no id, can be
    // given no answer.
    let unanswerable = [
        format!("refs/bay-relay/laptop-a/{other}"),
        "refs/bay-relay/laptop-a/not-an-id".to_owned(),
    ];
    for name in &unanswerable {
        let push = format!("{made}:{name}");
        test_box.git_ok(&repo, &["push", "-q", hosted.to_str().unwrap(), &push]);
    }
    // A request whose message is no request is refused, and its answer says why.
    let words = request_of(
        &test_box,
        &repo,
        &hosted,
        "laptop-a",
        &[],
        "a person's words",
    );
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["requests"], 3, "{served}");
    assert_eq!(relay["refused"], 1, "{served}");
    assert_eq!(relay["taken"], 0, "{served}");
    assert_eq!(relay["deleted"], 3, "{served}");
    for name in &unanswerable {
        assert_eq!(value(&test_box, &hosted, name), None, "{name}");
    }
    let said = answer(&test_box, &hosted, "laptop-a", &words).unwrap();
    assert_eq!(said["taken"], false, "{said}");
    let why = said["said"][0].as_str().unwrap();
    assert!(why.contains("no JSON"), "{said}");

    // An origin whose relay is off takes its mark away and reads no request.
    test_box.git_bare(&origin, &["config", "bay.relay", "false"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["relay_mark"], "removed", "{served}");
    assert_eq!(served["detail"]["relay"], Value::Null, "{served}");
    assert_eq!(value(&test_box, &hosted, "refs/bay-origin/relay"), None);
}

#[test]
fn a_tailing_origin_answers_once_the_hosted_remote_holds_what_the_request_wrote() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "tail"]);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "tail", "{served}");

    // Another writer holds the ref on the hosted remote, so the tail cannot send the origin's
    // value this pass, and the answer waits.
    let mine = commit_on(&test_box, &repo, &trunk, "mine");
    let theirs = commit_on(&test_box, &repo, &trunk, "theirs");
    let at = format!("{theirs}:refs/bay/test/x");
    test_box.git_ok(&repo, &["push", "-q", hosted.to_str().unwrap(), &at]);
    let writes = [("refs/bay/test/x", "", mine.as_str())];
    let id = request(&test_box, &repo, &hosted, "laptop-a", &writes);
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["taken"], 1, "{served}");
    assert_eq!(relay["answered"], 0, "{served}");
    assert_eq!(relay["deleted"], 0, "{served}");
    assert_eq!(served["detail"]["tailed"]["strays"], 1, "{served}");
    assert_eq!(
        value(&test_box, &origin, "refs/bay/test/x"),
        Some(mine.clone())
    );
    assert_eq!(answer(&test_box, &hosted, "laptop-a", &id), None);
    assert!(requested(&test_box, &hosted, "laptop-a", &id).is_some());

    // The next pass writes the origin's value over it, and the answer follows.
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["replayed"], 1, "{served}");
    assert_eq!(relay["answered"], 1, "{served}");
    assert_eq!(relay["deleted"], 1, "{served}");
    assert_eq!(value(&test_box, &hosted, "refs/bay/test/x"), Some(mine));
    let said = answer(&test_box, &hosted, "laptop-a", &id).unwrap();
    assert_eq!(said["taken"], true, "{said}");
    assert_eq!(requested(&test_box, &hosted, "laptop-a", &id), None);
}
