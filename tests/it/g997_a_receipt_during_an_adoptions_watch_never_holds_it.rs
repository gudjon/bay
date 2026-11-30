//! G997 (BACKLOG 414, the part G994 left without a test of its own): a receipt written on a
//! change's chain while an adoption watches the takeover window is no work of the change's
//! actor. Another actor's refused `bay abandon` writes one there; the adoption that watches
//! the change of an actor who worked on it moments ago still takes it when the window ends,
//! and never answers that its actor is working on it.
//!
//! Guard to mutate: in `src/start.rs` `holder_works`, the watch loop's read of the moved
//! chain's newest state that is not a receipt (count any move: the receipt reads as its actor
//! working, and the adoption is refused `CHANGE_SUPERSEDED`).

#![cfg(unix)]

use crate::support;

use std::io::BufRead as _;
use std::process::Stdio;
use std::time::{Duration, Instant};

use support::{TestBox, check_files, passing_result, result_json};

/// The takeover window: long enough for a refused abandon to land inside the watch of it.
const TAKEOVER_S: u64 = 15;

#[test]
fn a_receipt_written_during_the_watch_never_holds_the_adoption() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        format!("[runner]\nlease_s = 5\ntakeover_s = {TAKEOVER_S}\n"),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);

    // GIVEN a change its actor opened just now
    let started = test_box.bay_ok(&repo, &["start", "CARD-RECENT", "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();

    // AND another actor's adoption of it, which watches the window
    let other = test_box.clone_of(&remote, "other");
    let began = Instant::now();
    let mut adoption = test_box
        .bay_process(&other)
        .env("BAY_ACTOR", "agent-b")
        .args(["start", &id, "--adopt", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = adoption.stderr.take().unwrap();
    let (lines, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut all = String::new();
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            let _ = lines.send(line.clone());
            all.push_str(&line);
            all.push('\n');
        }
        all
    });
    let watching = loop {
        match receive.recv_timeout(Duration::from_secs(TAKEOVER_S)) {
            Ok(line) if line.contains("watching it for up to") => break line,
            Ok(_) => {}
            Err(error) => {
                let _ = adoption.kill();
                panic!("the adoption never said it watches the change: {error}");
            }
        }
    };

    // WHEN a third actor's abandon of it is refused, and its receipt lands on the chain
    let third = test_box.clone_of(&remote, "third");
    let (code, refused) = result_json(
        test_box
            .bay(&third)
            .env("BAY_ACTOR", "agent-c")
            .args(["abandon", &id]),
    );
    assert_ne!(code, 0, "{refused}");
    assert_eq!(refused["reason"], "ABANDON_REFUSED", "{refused}");
    let chain = format!("refs/bay/changes/{id}");
    let head = test_box.git_bare(&remote, &["log", "-1", "--format=%s", &chain]);
    assert!(head.starts_with("receipt "), "{head}");
    assert!(
        adoption.try_wait().unwrap().is_none(),
        "the adoption ended before the receipt was written: {watching}"
    );

    // THEN the adoption takes the change when the window ends, on top of the receipt
    let out = adoption.wait_with_output().unwrap();
    let said = reader.join().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let adopted: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("not JSON ({error}): {text}\nstderr: {said}"));
    assert_eq!(out.status.code(), Some(0), "{adopted}\nstderr: {said}");
    assert_eq!(adopted["detail"]["adopted"], true, "{adopted}");
    assert!(
        began.elapsed() >= Duration::from_secs(TAKEOVER_S - 1),
        "the adoption took {:?}, so it never watched the window",
        began.elapsed()
    );
    let subjects = test_box.git_bare(&remote, &["log", "-2", "--format=%s", &chain]);
    let mut below = subjects.lines();
    assert!(
        below.next().unwrap_or_default().starts_with("adopt "),
        "{subjects}"
    );
    assert!(
        below.next().unwrap_or_default().starts_with("receipt "),
        "{subjects}"
    );
}
