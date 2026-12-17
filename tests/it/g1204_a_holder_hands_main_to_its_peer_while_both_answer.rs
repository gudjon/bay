//! G1204. The origin that holds main hands it to its peer while both answer.
//!
//! A takeover is refused while the holder answers (`PEER_ANSWERS`, G1166), so moving main to the
//! peer took stopping the holder's machine. `bay host handover <path>` in the holder admits no new
//! push (`ORIGIN_NOT_HOLDER`), waits for each in flight, sends the peer every ref that differs, and
//! names the epoch it hands (`refs/bay-origin/handed`). The peer's takeover reads that name, and
//! takes main while the holder answers. A takeover in the holder before then takes main back.
//!
//! Found 2026-12-17 (OE-26-12-13, drill 2): main came back to the first origin only by a 51 s cut
//! of its peer.
//!
//! The guards to mutate, in `src/origin/peer.rs`: `admit`'s read of the handover's state (drop it,
//! and the holder takes a push the peer may never get); `run_takeover`'s `Heard::Handed` arm (drop
//! it, and the peer's takeover is refused while the holder answers); its call of `keep` (drop it,
//! and a takeover in the holder that hands main leaves it taking no push).

#![cfg(unix)]

use std::path::Path;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1166_a_peer_origin_takes_main_over_while_its_holder_is_down::{
    MAIN, PEER, down, land, pair, takeover, up,
};
use crate::support;

use support::{TestBox, result_json, row};

fn handover(test_box: &TestBox, origin: &Path) -> (i32, serde_json::Value) {
    let mut cmd = test_box.bay(test_box.path());
    cmd.args(["host", "handover", origin.to_str().unwrap()]);
    result_json(&mut cmd)
}

/// The words a push of `commit` from `repo` to the origin `bare` met.
fn refusal(test_box: &TestBox, repo: &Path, bare: &Path, commit: &str) -> String {
    let out = test_box
        .git(repo)
        .args([
            "push",
            bare.to_str().unwrap(),
            &format!("{commit}:refs/heads/g1204"),
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_holder_hands_main_to_its_peer_and_the_peer_takes_it_while_both_answer() {
    let test_box = TestBox::new();
    let (hosted, origin, peer, repo) = pair(&test_box, true);
    let first = land(&test_box, &repo);
    serve_once(&test_box, &peer);
    assert_eq!(value(&test_box, &peer, MAIN), Some(first.clone()));

    // While the holder answers, a takeover alone is refused.
    let (code, answered) = takeover(&test_box, &peer, false);
    assert_eq!(code, 10, "{answered}");
    assert_eq!(answered["reason"], "PEER_ANSWERS", "{answered}");

    // The holder hands main over, and from then on takes no push.
    let (code, handed) = handover(&test_box, &origin);
    assert_eq!(code, 0, "{handed}");
    assert_eq!(handed["detail"]["epoch"], 1, "{handed}");
    let said = refusal(&test_box, &repo, &origin, &first);
    assert!(said.contains("ORIGIN_NOT_HOLDER"), "{said}");
    let (_, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    assert_eq!(row(&doctor, "origin")["peer"]["handing"], 1, "{doctor}");

    // The peer takes main at once, while the holder answers.
    let (code, took) = takeover(&test_box, &peer, false);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 2, "{took}");
    assert_eq!(took["detail"]["handed"], true, "{took}");

    // The old holder follows, and the next change lands on the peer.
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["peer"]["role"], "follower", "{served}");
    assert_eq!(served["detail"]["peer"]["epoch"], 2, "{served}");
    let (_, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    assert!(
        row(&doctor, "origin")["peer"]["handing"].is_null(),
        "{doctor}"
    );
    let second = land(&test_box, &repo);
    assert_eq!(value(&test_box, &peer, MAIN), Some(second.clone()));
    serve_once(&test_box, &peer);
    assert_eq!(value(&test_box, &hosted, MAIN), Some(second));
}

#[test]
fn a_takeover_in_the_holder_that_hands_main_takes_it_back() {
    let test_box = TestBox::new();
    let (_, origin, peer, repo) = pair(&test_box, true);
    let (code, handed) = handover(&test_box, &origin);
    assert_eq!(code, 0, "{handed}");

    let (code, kept) = takeover(&test_box, &origin, false);
    assert_eq!(code, 0, "{kept}");
    assert_eq!(kept["detail"]["epoch"], 2, "{kept}");
    assert_eq!(kept["detail"]["kept_from"], 1, "{kept}");

    // The holder takes pushes again, and its peer no longer reads a handover.
    let landed = land(&test_box, &repo);
    assert_eq!(value(&test_box, &origin, MAIN), Some(landed));
    let (code, answered) = takeover(&test_box, &peer, false);
    assert_eq!(code, 10, "{answered}");
    assert_eq!(answered["reason"], "PEER_ANSWERS", "{answered}");
}

#[test]
fn a_handover_to_a_peer_that_does_not_answer_is_refused_and_the_holder_takes_pushes() {
    let test_box = TestBox::new();
    let (_, origin, _, repo) = pair(&test_box, true);
    down(&test_box, PEER);
    let (code, refused) = handover(&test_box, &origin);
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "REMOTE_UNREACHABLE", "{refused}");
    up(&test_box, PEER);

    let landed = land(&test_box, &repo);
    assert_eq!(value(&test_box, &origin, MAIN), Some(landed));
}
