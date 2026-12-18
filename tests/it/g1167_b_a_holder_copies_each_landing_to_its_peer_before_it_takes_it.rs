//! G1167 (BACKLOG 523, G1167b). A holder copies each landing to its peer before it takes it.
//!
//! The holder's hook pushes the refs a push moves to its peer, all or none, with the push option
//! `bay.peerCopy=<epoch>`, after the forward and before it takes the push. The follower of that epoch
//! takes the copy once it made its first copy of the holder; it refuses a copy of an older epoch
//! with `ORIGIN_NOT_HOLDER`, and so does the holder's push. A hook whose peer does not take the copy
//! moves the epoch to a commit that says `alone`, by compare-and-swap on the hosted remote, and
//! takes the push; a takeover from it is refused (`PEER_COPY_STALE`) unless `--accept-loss`. Once the
//! peer answers, the holder's serve sends it every ref that differs and moves the epoch back.
//!
//! Found 2026-12-13 (OE-26-12-01, G1166's note): the peer copied its holder once a poll, so a
//! takeover lost each landing the holder acked after the peer's last copy.
//!
//! The guards to mutate, in `src/origin/peer/sync.rs`: `send` (copy nothing, and a landing is on the
//! holder alone); `accept`'s epoch number (drop it, and a follower takes a copy of an epoch it does
//! not follow); `alone` (move no epoch, and a takeover loses the landings its peer lacks). In
//! `src/origin/peer.rs`: `run_takeover`'s `held.alone` (drop it, the same).
//!
//! G1245 (2026-12-18): a copy left no line in the follower's `bay/spent`, so the time a peer took
//! over its part of each copy could not be read. The guard to mutate, in `src/host.rs`: the
//! `record_hook` of `host pre-receive copy` (drop it, and no copy leaves a line).

#![cfg(unix)]

use std::path::Path;

use crate::g738_a_command_records_where_its_time_went::lines;
use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1166_a_peer_origin_takes_main_over_while_its_holder_is_down::{
    MAIN, ORIGIN, PEER, down, land, pair, takeover, up,
};
use crate::support;

use support::{TestBox, result_json, row};

/// A push of `commit` from `repo` to `refname` on the origin `bare` that says it is a copy of
/// epoch `epoch`: whether it went, and the words it met.
fn copy(
    test_box: &TestBox,
    repo: &Path,
    bare: &Path,
    (commit, refname): (&str, &str),
    epoch: u64,
) -> (bool, String) {
    let out = test_box
        .git(repo)
        .args([
            "push",
            "-o",
            &format!("bay.peerCopy={epoch}"),
            bare.to_str().unwrap(),
            &format!("{commit}:{refname}"),
        ])
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_landing_is_on_the_peer_before_the_push_that_lands_it_returns() {
    let test_box = TestBox::new();
    let (_, origin, peer, repo) = pair(&test_box, true);

    // The peer holds the landing as the merge returns, before any round of its own.
    let first = land(&test_box, &repo);
    assert_eq!(value(&test_box, &origin, MAIN), Some(first.clone()));
    assert_eq!(value(&test_box, &peer, MAIN), Some(first));
    let served = serve_once(&test_box, &peer);
    assert_eq!(served["detail"]["peer"]["role"], "follower", "{served}");
    assert_eq!(served["detail"]["peer"]["synced"], true, "{served}");
    let served = serve_once(&test_box, &origin);
    assert_eq!(
        served["detail"]["peer"]["copy"]["state"], "synced",
        "{served}"
    );

    // So its takeover loses nothing, and needs no --accept-loss.
    down(&test_box, ORIGIN);
    let (code, took) = takeover(&test_box, &peer, false);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 2, "{took}");
}

#[test]
fn a_holder_whose_peer_was_down_copies_to_it_again_once_it_answers() {
    let test_box = TestBox::new();
    let (_, origin, peer, repo) = pair(&test_box, true);

    // The peer does not answer: the origin takes the landing alone and says so.
    down(&test_box, PEER);
    let commit = land(&test_box, &repo);
    assert_eq!(value(&test_box, &origin, MAIN), Some(commit.clone()));
    assert_ne!(value(&test_box, &peer, MAIN), Some(commit.clone()));
    let served = serve_once(&test_box, &origin);
    assert_eq!(
        served["detail"]["peer"]["copy"]["state"], "alone",
        "{served}"
    );
    let (_, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    assert_eq!(row(&doctor, "origin")["peer"]["alone"], true, "{doctor}");

    // It answers again: the origin sends it what it lacks, and the epoch no longer says alone.
    up(&test_box, PEER);
    let served = serve_once(&test_box, &origin);
    assert_eq!(
        served["detail"]["peer"]["copy"]["state"], "synced",
        "{served}"
    );
    assert_eq!(
        served["detail"]["peer"]["copy"]["resumed"], true,
        "{served}"
    );
    assert_eq!(value(&test_box, &peer, MAIN), Some(commit.clone()));
    assert!(!origin.join("bay/peer-resuming").exists());
    let (_, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    assert!(
        row(&doctor, "origin")["peer"]["alone"].is_null(),
        "{doctor}"
    );

    // So a takeover needs no --accept-loss.
    down(&test_box, ORIGIN);
    let (code, took) = takeover(&test_box, &peer, false);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 2, "{took}");
    let served = serve_once(&test_box, &peer);
    assert_eq!(served["detail"]["peer"]["role"], "holder", "{served}");
    assert_eq!(value(&test_box, &peer, MAIN), Some(commit));
}

#[test]
fn a_follower_takes_a_copy_of_the_epoch_it_follows_and_of_no_other() {
    let test_box = TestBox::new();
    let (_, origin, peer, repo) = pair(&test_box, true);
    let first = value(&test_box, &origin, MAIN).unwrap();
    let before = lines(&peer).len();

    // A copy of an epoch the peer does not follow is refused; one of epoch 1 is taken as it is.
    let (went, said) = copy(&test_box, &repo, &peer, (&first, "refs/heads/g1167-7"), 7);
    assert!(!went, "{said}");
    assert!(said.contains("takes no copy of epoch 7"), "{said}");
    assert_eq!(value(&test_box, &peer, "refs/heads/g1167-7"), None);
    let (went, said) = copy(&test_box, &repo, &peer, (&first, "refs/heads/g1167-1"), 1);
    assert!(went, "{said}");
    assert_eq!(
        value(&test_box, &peer, "refs/heads/g1167-1"),
        Some(first.clone())
    );
    // Each copy leaves its own line in the follower's `bay/spent`, as the hook decided it.
    let recorded = lines(&peer);
    let copies: Vec<&serde_json::Value> = recorded
        .iter()
        .skip(before)
        .filter(|line| line["command"] == "host pre-receive copy")
        .collect();
    let [refused, taken] = copies.as_slice() else {
        panic!("{recorded:#?}");
    };
    assert_eq!(refused["decision"], "refused", "{refused}");
    assert!(
        refused["parts"]["said"]
            .as_str()
            .is_some_and(|said| said.contains("takes no copy of epoch 7")),
        "{refused}"
    );
    assert_eq!(taken["decision"], "accepted", "{taken}");
    assert_eq!(taken["shown"]["as"], "hook", "{taken}");

    // Once the peer holds epoch 2, a copy of epoch 1 is the old holder's: it is refused.
    down(&test_box, ORIGIN);
    let (code, took) = takeover(&test_box, &peer, false);
    assert_eq!(code, 0, "{took}");
    let (went, said) = copy(&test_box, &repo, &peer, (&first, "refs/heads/g1167-old"), 1);
    assert!(!went, "{said}");
    assert!(said.contains("ORIGIN_NOT_HOLDER"), "{said}");
    assert_eq!(value(&test_box, &peer, "refs/heads/g1167-old"), None);
}
