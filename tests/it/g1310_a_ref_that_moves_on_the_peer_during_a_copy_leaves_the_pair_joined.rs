//! G1310. A ref that moves on the peer while a copy is on its way leaves the pair joined.
//!
//! A holder copies each push to its peer by compare-and-swap. When the ref moves after the peer
//! listed its refs, Git fails the whole transaction there: each ref is refused as `atomic
//! transaction failed`, and only a `remote:` line says `cannot lock ref`. The holder read the refs'
//! own words only, so it took the peer for one that does not answer, and its epoch said `alone`
//! until the mark of that push aged out, two minutes later. A takeover in that time is refused.
//!
//! Found 2026-12-25 in a takeover drill of a fleet, whose epoch had said `alone` 72 times the day
//! before: 5 times after a copy past its bound, else after a quick refusal, mostly beside another
//! push of the same records.
//!
//! G1311: an epoch that says `alone` says why in its commit, so the next such spell names its cause.
//!
//! The guards to mutate, in `src/origin/peer/sync.rs`: `heard`'s `raced` (drop it, and the first
//! test's holder says `alone`); `copy`'s `moved` (drop it, and the second test's push is refused).

#![cfg(unix)]

use std::path::Path;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::value;
use crate::g1166_a_peer_origin_takes_main_over_while_its_holder_is_down::{MAIN, pair};
use crate::support;

use support::{TestBox, result_json, row};

const INDEX: &str = "refs/bay/g1310/index";

/// Pushes `spec` from `repo` to the origin `bare`: whether it went, and the words it met.
fn push(test_box: &TestBox, repo: &Path, bare: &Path, spec: &str) -> (bool, String) {
    let out = test_box
        .git(repo)
        .args(["push", bare.to_str().unwrap(), spec])
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Whether the doctor of `origin` reads that its epoch says `alone`.
fn alone(test_box: &TestBox, origin: &Path) -> bool {
    let (_, doctor) = result_json(test_box.bay(origin).arg("doctor"));
    row(&doctor, "origin")["peer"]["alone"] == true
}

#[test]
fn a_ref_that_moves_on_the_peer_during_a_copy_is_copied_again() {
    let test_box = TestBox::new();
    let (_, origin, peer, repo) = pair(&test_box, true);
    let first = value(&test_box, &origin, MAIN).unwrap();
    let (went, said) = push(&test_box, &repo, &origin, &format!("{first}:{INDEX}"));
    assert!(went, "{said}");
    assert_eq!(value(&test_box, &peer, INDEX), Some(first.clone()));

    // Another writer moves the ref on the peer once, after the holder's push read the peer's refs
    // and before the peer writes them.
    let tree = format!("{first}^{{tree}}");
    let theirs = test_box.git_bare(&peer, &["commit-tree", &tree, "-m", "theirs"]);
    let once = test_box.path().join("moved-once");
    let race = test_box.path().join("race.sh");
    let once_at = once.display();
    std::fs::write(
        &race,
        format!(
            "[ -e '{once_at}' ] && exit 0\nunset GIT_QUARANTINE_PATH\ngit update-ref {INDEX} {theirs} && : > '{once_at}'\n"
        ),
    )
    .unwrap();
    let command = format!("sh '{}'", race.display());
    test_box.git_bare(&peer, &["config", "hook.race.command", &command]);
    test_box.git_bare(&peer, &["config", "hook.race.event", "pre-receive"]);

    let ours = test_box.git_ok(&repo, &["commit-tree", &tree, "-m", "ours"]);
    let (went, said) = push(&test_box, &repo, &origin, &format!("+{ours}:{INDEX}"));
    assert!(went, "{said}");
    assert!(once.exists(), "the peer's ref never moved: {said}");
    assert_eq!(value(&test_box, &origin, INDEX), Some(ours.clone()));
    assert_eq!(value(&test_box, &peer, INDEX), Some(ours));
    assert!(!alone(&test_box, &origin), "{said}");
}

#[test]
fn a_peer_that_cannot_write_a_ref_leaves_the_holder_to_take_the_push_alone() {
    let test_box = TestBox::new();
    let (hosted, origin, peer, repo) = pair(&test_box, true);
    let first = value(&test_box, &origin, MAIN).unwrap();

    // A lock no process holds: the peer writes no ref, and none moved there.
    test_box.git_bare(&peer, &["config", "reftable.lockTimeout", "100"]);
    let lock = peer.join("reftable/tables.list.lock");
    std::fs::write(&lock, "").unwrap();
    let (went, said) = push(&test_box, &repo, &origin, &format!("{first}:{INDEX}"));
    std::fs::remove_file(&lock).unwrap();
    assert!(went, "{said}");
    assert_eq!(value(&test_box, &origin, INDEX), Some(first));
    assert_eq!(value(&test_box, &peer, INDEX), None);
    assert!(alone(&test_box, &origin), "{said}");
    let epoch = test_box.git_bare(
        &hosted,
        &["log", "-1", "--format=%B", "refs/bay-origin/epoch"],
    );
    let why = epoch
        .lines()
        .find_map(|line| line.strip_prefix("why after "));
    assert!(why.is_some_and(|why| why.contains(INDEX)), "{epoch}");
}
