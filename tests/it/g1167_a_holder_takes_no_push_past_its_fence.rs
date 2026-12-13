//! G1167 (BACKLOG 523, G1167a). A holder takes no push past its fence.
//!
//! An origin that holds the epoch (`refs/bay-origin/epoch`, G1166) takes a push only while a read
//! of the epoch that found it holding it started within the epoch's fence: `FENCE_POLLS` polls
//! of the origin that took it, which the takeover writes into the epoch and then waits out, one
//! poll more, before its holder takes a push. The hook judges it when a push starts, and again
//! when it ends, after the forward; an in-place landing judges it again before its ref
//! transaction. So an origin its clients still reach while it cannot read the epoch, or one
//! whose push was in flight when a takeover moved the epoch, acks no landing after the takeover.
//!
//! Found 2026-12-13 (OE-26-12-01, a red-team of G1166): a holder that reached its clients but not
//! the hosted remote read itself as holder from its own file and took landings, while its peer
//! took main over: two mains.
//!
//! The guards to mutate, in `src/origin/peer.rs`: `judge` (let a holder through unread, and a
//! holder past its fence takes a push); `read_within` (count a read of any age, the same);
//! `round`'s `write_read` (drop it, and each push reads the epoch itself: slower, not wrong);
//! `run_takeover`'s sleep (drop it, and a push the old holder judged just before is taken
//! after the takeover). In `src/host.rs`: `pre_receive_bounded`'s second judge (drop it, and a
//! push in flight across a takeover from a holder alone is taken: while the peer takes copies, its
//! refusal of the copy refuses the push as well, G1167b).

#![cfg(unix)]

use std::path::Path;
use std::time::{Duration, Instant};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring;
use crate::g1166_a_peer_origin_takes_main_over_while_its_holder_is_down::{
    MAIN, ORIGIN, PEER, down, land, pair, peered, takeover, up,
};
use crate::support;

use support::TestBox;

/// `bay.pollS` 1, so the fence of an epoch these tests take is 3 s.
const FENCE: Duration = Duration::from_secs(3);

/// Moves the hosted remote out of reach, as a forge that does not answer; back with [`back`].
fn away(hosted: &Path) {
    std::fs::rename(hosted, hosted.with_extension("away")).unwrap();
}

fn back(hosted: &Path) {
    std::fs::rename(hosted.with_extension("away"), hosted).unwrap();
}

/// A push of `commit` from `repo` to `refname` on the origin `bare`, by its path: whether it
/// went, and the words it met.
fn pushed(
    test_box: &TestBox,
    repo: &Path,
    bare: &Path,
    commit: &str,
    refname: &str,
) -> (bool, String) {
    let out = test_box
        .git(repo)
        .args([
            "push",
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
fn a_holder_that_cannot_read_the_epoch_past_its_fence_takes_no_push_until_it_reads_it_again() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    peered(
        &test_box,
        &origin,
        origin.to_str().unwrap(),
        "ssh://peer.test/nowhere.git",
    );
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    let (code, took) = takeover(&test_box, &origin, false);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 1, "{took}");
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["peer"]["role"], "holder", "{served}");

    // The hosted remote is out of its reach past the fence: its clients still reach it, and
    // it takes no push.
    away(&hosted);
    std::thread::sleep(FENCE + Duration::from_secs(1));
    let (went, said) = pushed(&test_box, &repo, &origin, &trunk, "refs/heads/g1167-away");
    assert!(!went, "{said}");
    assert!(said.contains("ORIGIN_NOT_HOLDER"), "{said}");
    assert_eq!(value(&test_box, &origin, "refs/heads/g1167-away"), None);

    // Back, the push reads the epoch itself, finds the origin holding it, and goes.
    back(&hosted);
    let (went, said) = pushed(&test_box, &repo, &origin, &trunk, "refs/heads/g1167-back");
    assert!(went, "{said}");
    assert!(!said.contains("ORIGIN_NOT_HOLDER"), "{said}");
    assert_eq!(
        value(&test_box, &origin, "refs/heads/g1167-back"),
        Some(trunk)
    );
}

#[test]
fn a_push_in_flight_across_a_takeover_is_not_taken_nor_one_after_it_while_the_old_holder_is_cut_off()
 {
    let test_box = TestBox::new();
    let (hosted, origin, peer, repo) = pair(&test_box, true);
    let first = value(&test_box, &origin, MAIN).unwrap();

    // A push to the origin passes its first judge, and its forward takes 6 s.
    let mut slow = test_box.git(&repo);
    slow.env("BAY_TEST_HOOK_FORWARD_MS", "6000").args([
        "push",
        origin.to_str().unwrap(),
        &format!("{first}:refs/heads/g1167-late"),
    ]);
    let started = Instant::now();
    let pushing = std::thread::spawn(move || slow.output().unwrap());
    std::thread::sleep(Duration::from_millis(1500));

    // Meanwhile the origin stops answering, and its peer takes main over: it waits out the
    // origin's fence, 3 s, and one poll more.
    down(&test_box, ORIGIN);
    let (code, took) = takeover(&test_box, &peer, false);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 2, "{took}");
    assert_eq!(took["detail"]["fenced_s"], 4, "{took}");

    // The push in flight read the epoch again as it ended, and was not taken.
    let out = pushing.join().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(started.elapsed() >= Duration::from_secs(6), "{said}");
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("ORIGIN_NOT_HOLDER"), "{said}");
    assert_eq!(value(&test_box, &origin, "refs/heads/g1167-late"), None);

    // Cut off from the hosted remote, the old origin still reads itself as holder, and its
    // clients still reach it: it takes no push.
    away(&hosted);
    let (went, said) = pushed(&test_box, &repo, &origin, &first, "refs/heads/g1167-split");
    assert!(!went, "{said}");
    assert!(said.contains("ORIGIN_NOT_HOLDER"), "{said}");
    assert_eq!(value(&test_box, &origin, "refs/heads/g1167-split"), None);

    // The next landing goes to the peer, and the old origin's main stays where it was.
    back(&hosted);
    up(&test_box, ORIGIN);
    let second = land(&test_box, &repo);
    assert_eq!(value(&test_box, &peer, MAIN), Some(second));
    assert_eq!(value(&test_box, &origin, MAIN), Some(first));
}

#[test]
fn a_push_in_flight_across_a_takeover_from_a_holder_alone_is_not_taken() {
    let test_box = TestBox::new();
    let (_, origin, peer, repo) = pair(&test_box, true);

    // The peer does not answer, so the origin takes a landing alone; then it copies nothing.
    down(&test_box, PEER);
    let first = land(&test_box, &repo);
    up(&test_box, PEER);
    assert_eq!(value(&test_box, &origin, MAIN), Some(first.clone()));

    // A push to the origin passes its first judge, and its forward takes 6 s.
    let mut slow = test_box.git(&repo);
    slow.env("BAY_TEST_HOOK_FORWARD_MS", "6000").args([
        "push",
        origin.to_str().unwrap(),
        &format!("{first}:refs/heads/g1167-alone"),
    ]);
    let pushing = std::thread::spawn(move || slow.output().unwrap());
    std::thread::sleep(Duration::from_millis(1500));

    // Meanwhile the origin stops answering, and its peer takes main over, accepting the loss.
    down(&test_box, ORIGIN);
    let (code, took) = takeover(&test_box, &peer, true);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 2, "{took}");

    // No copy refused the push in flight: its second judge did.
    let out = pushing.join().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("ORIGIN_NOT_HOLDER"), "{said}");
    assert_eq!(value(&test_box, &origin, "refs/heads/g1167-alone"), None);
}
