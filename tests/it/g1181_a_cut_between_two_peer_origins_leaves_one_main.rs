//! G1181 (the red-team's SHOULDs). A cut between two peer origins leaves one main.
//!
//! The link between the holder and its peer is cut while their clients and the hosted remote
//! still reach both. The holder lands alone and its tail sends main to the hosted remote. A
//! takeover on the peer is refused (`PEER_COPY_STALE`) unless `--accept-loss`; with it, the peer
//! moves its trunk to the hosted remote's before it takes a push, so the next landing goes on the
//! one the old holder took alone, and main stays one line. The old holder, which its clients
//! still reach, takes no push. A holder whose peer lacks what it holds, though no landing went
//! alone, says in its doctor that the peer DIVERGED once no comparison sent all for three sweeps,
//! and stops once one does.
//!
//! Asked 2026-12-13 (red-team): each writer that moves a holder's refs and sends its
//! peer no copy ends in a state, not a retry loop; a takeover first moves the new holder's trunk
//! to the hosted remote's; a test cuts the link between the origins while clients reach both.
//!
//! The guards to mutate, in `src/origin/peer.rs`: `run_takeover`'s `catch_up` (drop it, and the
//! landing after the takeover goes beside the one the old holder took alone, so the tail merges
//! two lines); `doctor`'s `diverged` (drop it, and a holder whose peer lacks a ref reads healthy).
//! In `src/origin/peer/sync.rs`: `repair`'s `record` (record a comparison that did not send all as
//! one that did, and the doctor names nothing).

#![cfg(unix)]

use std::path::Path;
use std::time::{Duration, Instant};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1166_a_peer_origin_takes_main_over_while_its_holder_is_down::{
    MAIN, ORIGIN, PEER, cut, down, land, mend, pair, up,
};
use crate::support;

use support::{TestBox, result_json, row};

/// Whether `ancestor` is an ancestor of `descendant` in the store `bare`.
fn holds(test_box: &TestBox, bare: &Path, descendant: &str, ancestor: &str) -> bool {
    test_box
        .git(bare)
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .status()
        .unwrap()
        .success()
}

/// The origin row of `bay doctor` on the origin `bare`.
fn origin_row(test_box: &TestBox, bare: &Path) -> serde_json::Value {
    let (_, doctor) = result_json(test_box.bay(bare).arg("doctor"));
    row(&doctor, "origin").clone()
}

/// One serve pass of the origin `bare`, run in its store as on its own machine: the box's ssh
/// cuts a call by the directory it is made from, and bay's Git calls are made from bay's own
/// directory (`--git-dir` and bay's `-C` move none).
fn serve_in(test_box: &TestBox, bare: &Path) -> serde_json::Value {
    let (code, served) = result_json(test_box.bay(bare).current_dir(bare).args([
        "host",
        "serve",
        bare.to_str().unwrap(),
        "--once",
    ]));
    assert_eq!(code, 0, "{served}");
    served
}

/// `bay host takeover` of the origin `bare`, run in its store as on its own machine.
fn takeover_in(test_box: &TestBox, bare: &Path, accept_loss: bool) -> (i32, serde_json::Value) {
    let mut cmd = test_box.bay(bare);
    cmd.current_dir(bare)
        .args(["host", "takeover", bare.to_str().unwrap()]);
    if accept_loss {
        cmd.arg("--accept-loss");
    }
    result_json(&mut cmd)
}

#[test]
fn a_cut_between_the_origins_leaves_one_main_after_a_takeover() {
    let test_box = TestBox::new();
    let (hosted, origin, peer, repo) = pair(&test_box, true);
    let first = land(&test_box, &repo);
    assert_eq!(value(&test_box, &peer, MAIN), Some(first.clone()));

    // The origins no longer reach each other; their clients and the hosted remote reach both.
    cut(&test_box, PEER, &origin);
    cut(&test_box, ORIGIN, &peer);

    // The holder lands alone, and its tail sends main.
    let alone = land(&test_box, &repo);
    assert_eq!(value(&test_box, &origin, MAIN), Some(alone.clone()));
    assert_eq!(value(&test_box, &peer, MAIN), Some(first.clone()));
    serve_in(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, MAIN), Some(alone.clone()));
    assert_eq!(value(&test_box, &peer, MAIN), Some(first.clone()));

    // The peer does not reach the holder. The epoch says the holder landed alone, so the takeover
    // is refused unless the loss is accepted.
    let (code, stale) = takeover_in(&test_box, &peer, false);
    assert_eq!(code, 10, "{stale}");
    assert_eq!(stale["reason"], "PEER_COPY_STALE", "{stale}");
    assert_eq!(stale["detail"]["alone"], true, "{stale}");

    // With --accept-loss the peer holds main as the hosted remote has it before it takes a push.
    let (code, took) = takeover_in(&test_box, &peer, true);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 2, "{took}");
    assert_eq!(
        took["detail"]["caught_up"]["from"],
        first.as_str(),
        "{took}"
    );
    assert_eq!(took["detail"]["caught_up"]["to"], alone.as_str(), "{took}");
    assert_eq!(value(&test_box, &peer, MAIN), Some(alone.clone()));

    // The client still reaches the old holder, which takes no push; the landing goes to the peer,
    // on the one the old holder took alone.
    let next = land(&test_box, &repo);
    assert_eq!(value(&test_box, &peer, MAIN), Some(next.clone()));
    assert_eq!(value(&test_box, &origin, MAIN), Some(alone.clone()));
    assert!(holds(&test_box, &peer, &next, &alone));

    // The peer's tail sends main as a fast-forward: one line, and no merge of two.
    serve_in(&test_box, &peer);
    assert_eq!(value(&test_box, &hosted, MAIN), Some(next.clone()));

    // Mended, the old holder follows, takes main from the peer and keeps nothing apart.
    mend(&test_box, PEER);
    mend(&test_box, ORIGIN);
    let served = serve_in(&test_box, &origin);
    assert_eq!(served["detail"]["peer"]["role"], "follower", "{served}");
    assert_eq!(served["detail"]["peer"]["epoch"], 2, "{served}");
    assert_eq!(value(&test_box, &origin, MAIN), Some(next.clone()));
    assert_eq!(value(&test_box, &hosted, MAIN), Some(next));
}

#[test]
fn a_holder_says_its_peer_diverged_while_no_comparison_sends_it_all() {
    let test_box = TestBox::new();
    let (hosted, origin, peer, _) = pair(&test_box, true);

    // A comparison sent all. Read under the default sweep: under one of 1 s a slow machine reads
    // the doctor more than three sweeps after it, and a healthy pair as diverged.
    serve_once(&test_box, &origin);
    let healthy = origin_row(&test_box, &origin);
    assert_eq!(healthy["state"], "green", "{healthy}");
    assert!(healthy["peer"]["synced_s_ago"].is_u64(), "{healthy}");
    assert!(healthy["peer"]["diverged"].is_null(), "{healthy}");

    test_box.git_bare(&origin, &["config", "bay.sweepS", "1"]);
    // Another writer puts a branch on the hosted remote while the peer does not answer: the
    // holder's tail takes it, and no copy goes with it.
    down(&test_box, PEER);
    let main = value(&test_box, &hosted, MAIN).unwrap();
    test_box.git_bare(&hosted, &["update-ref", "refs/heads/other", &main]);
    serve_once(&test_box, &origin);
    assert_eq!(
        value(&test_box, &origin, "refs/heads/other"),
        Some(main.clone())
    );
    assert_eq!(value(&test_box, &peer, "refs/heads/other"), None);

    // Past three sweeps with no comparison that sent all, the doctor says so.
    std::thread::sleep(Duration::from_secs(4));
    serve_once(&test_box, &origin);
    let diverged = origin_row(&test_box, &origin);
    assert_eq!(diverged["state"], "degraded", "{diverged}");
    assert!(diverged["peer"]["alone"].is_null(), "{diverged}");
    assert!(
        diverged["peer"]["diverged"]["for_s"].as_u64().unwrap() > 3,
        "{diverged}"
    );
    assert!(
        diverged["peer"]["diverged"]["why"].is_string(),
        "{diverged}"
    );

    // The peer answers: the next comparison sends it the branch, and the doctor is healthy.
    up(&test_box, PEER);
    let answers = Instant::now();
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &peer, "refs/heads/other"), Some(main));
    test_box.git_bare(&origin, &["config", "bay.sweepS", "60"]);
    let mended = origin_row(&test_box, &origin);
    assert_eq!(mended["state"], "green", "{mended}");
    // The sweep is long again, so the age says that this comparison sent all, not an older one.
    assert!(
        mended["peer"]["synced_s_ago"].as_u64().unwrap() <= answers.elapsed().as_secs() + 1,
        "{mended}"
    );
    assert!(mended["peer"]["diverged"].is_null(), "{mended}");
}
