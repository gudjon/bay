//! G1086 (a fleet reading, 2026-12-06: a runner checked an operation for 27 minutes after its
//! author asked again and another runner took the new request; it built the old one again when
//! main moved, and learned only at its record's write that the chain had moved). A runner whose
//! beat finds that the remote's chain ended the operation it checks (its author asked again)
//! stops its checks at once, records nothing of them, ends its visit as the chain reads, and
//! never builds that operation again. Its place passes to the newer request, which lands from
//! it (G402: a release gate of 0.7.91 found the place released and the request sent to the back).
//!
//! Guards to mutate, in `src/publish.rs`: `ChainWatch::look` answering `None`; `pass_place_on`
//! releasing the place when the operation has a successor.

#![cfg(unix)]

use crate::support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;

use support::queued::{Check, finished, host, ran_for};
use support::{EXECUTOR, PRODUCER, result_json};

const CONFIG: &str = "[runner]\nlease_s = 60\nheartbeat_s = 1\n";

/// Whether the adapter request `request` checked a candidate that carries `path`.
fn carries(request: &Value, path: &str) -> bool {
    request["changed_paths"]
        .as_array()
        .is_some_and(|paths| paths.iter().any(|changed| changed == path))
}

#[test]
fn a_check_whose_author_asked_again_stops_and_is_not_built_again() {
    let held = host(&Check {
        config: CONFIG,
        policy: None,
        seed: &[("src/a.rs", "fn a() {}\n")],
        hold_first: true,
        fails: "false",
    });
    let started = held
        .test_box
        .bay_ok(&held.repo, &["start", "one", "--paths", "src/"]);
    let one = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/one.rs"), "fn one() {}\n").unwrap();
    let (code, submitted) = result_json(held.test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{submitted}");
    let first = submitted["op_id"].as_str().unwrap().to_owned();
    let opened = bay::repo::Repo::open(&held.repo).unwrap();
    let signer = bay::signing::Signer {
        key: held.keys.executor.clone(),
        name: EXECUTOR.to_owned(),
    };
    bay::queue::join(&opened, Some(&signer), &first, &one).unwrap();

    // GIVEN a runner checks the change's first request, and its check holds
    let runner = held.executor("exec", PRODUCER);
    let pass = held.spawn(&runner);
    held.wait_held();

    // WHEN the author asks again with newer edits
    std::fs::write(view.join("src/later.rs"), "fn later() {}\n").unwrap();
    let (code, again) = result_json(held.test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{again}");
    assert_ne!(again["op_id"], first.as_str(), "{again}");

    // THEN the old request's check stops and its visit ends, though nobody lets the check go
    let start = Instant::now();
    let mut pass = pass;
    while pass.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(30) {
            held.go();
            let ended = finished(pass);
            panic!("the runner still checked a request its author replaced: {ended}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let pass = finished(pass);
    let ran = ran_for(&pass, &one);
    assert_eq!(ran["op_id"], first.as_str(), "{pass}");
    assert_eq!(ran["detail"]["superseded"], true, "{pass}");

    // AND its place passes to the newer request: none waits at the back
    let place = held
        .test_box
        .git_bare(&held.remote, &["show", "refs/bay/queue/1:entry.json"]);
    assert!(
        place.contains(again["op_id"].as_str().unwrap()),
        "the place names the newer request: {place}\n{pass}"
    );
    let places = held.test_box.git_bare(
        &held.remote,
        &["for-each-ref", "--format=%(refname)", "refs/bay/queue/"],
    );
    assert!(
        !places.contains("refs/bay/queue/2"),
        "no place at the back: {places}"
    );

    // AND the newer request lands, and the old one was never built again
    let mut passes = vec![pass];
    for _ in 0..3 {
        let tree = held
            .test_box
            .git_bare(&held.remote, &["ls-tree", "-r", "--name-only", "main"]);
        if tree.contains("src/later.rs") {
            break;
        }
        passes.push(held.pass(&runner));
    }
    let tree = held
        .test_box
        .git_bare(&held.remote, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(
        tree.contains("src/one.rs") && tree.contains("src/later.rs"),
        "the newer request did not land: {tree}\n{passes:#?}"
    );
    let requests = held.requests();
    assert!(
        requests
            .iter()
            .skip(1)
            .all(|request| carries(request, "src/later.rs")),
        "the replaced request was built again: {requests:#?}"
    );
}
