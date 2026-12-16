//! G1196. A client whose origin's path holds no repository goes to the origin that holds main.
//!
//! An origin drill (2026-12-16) moved the directory of the origin that held main away, and its
//! peer took main over. Git at the origin's host answered that the path "does not appear to be a
//! git repository", and bay did not read that as an origin that took nothing: for four minutes
//! the runners that sent their calls there failed, and a client on the origin's own machine
//! waited. Such a call now goes past the origin as a call that reached no host does (BACKLOG 290,
//! G1166): the store reads the epoch on the hosted remote and goes to the holder.
//!
//! The guard to mutate, in `src/git.rs`: `unreached_by`'s `repository_missing` (drop it, and
//! the landing after the takeover waits for the origin that is gone).

#![cfg(unix)]

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1166_a_peer_origin_takes_main_over_while_its_holder_is_down::{
    MAIN, ORIGIN, PEER, land, pair, takeover,
};
use crate::support::TestBox;

#[test]
fn a_client_whose_origin_path_holds_no_repository_lands_on_the_peer_that_holds_main() {
    let test_box = TestBox::new();
    let (_hosted, origin, peer, repo) = pair(&test_box, true);
    let first = land(&test_box, &repo);
    serve_once(&test_box, &peer);
    assert_eq!(value(&test_box, &peer, MAIN), Some(first));

    // The origin's directory moves away; its host still answers, with no repository there.
    let moved = origin.with_extension("moved");
    std::fs::rename(&origin, &moved).unwrap();
    let (code, took) = takeover(&test_box, &peer, false);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 2, "{took}");

    // The next change lands on the peer: the store goes past the missing origin to the holder.
    let second = land(&test_box, &repo);
    assert_eq!(value(&test_box, &peer, MAIN), Some(second));
    let recorded = std::fs::read_to_string(repo.join(".git/bay/origin-down")).unwrap();
    assert_eq!(
        recorded,
        format!(
            "peer ssh://{ORIGIN}{}\nssh://{PEER}{}\n",
            origin.display(),
            peer.display()
        )
    );

    // So does a store whose origin is a local path that holds no repository.
    std::fs::remove_file(repo.join(".git/bay/origin-down")).unwrap();
    test_box.git_ok(&repo, &["config", "bay.origin", origin.to_str().unwrap()]);
    let third = land(&test_box, &repo);
    assert_eq!(value(&test_box, &peer, MAIN), Some(third.clone()));

    // Moved back, the old origin follows the peer and copies main from it.
    std::fs::rename(&moved, &origin).unwrap();
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["peer"]["role"], "follower", "{served}");
    assert_eq!(served["detail"]["peer"]["epoch"], 2, "{served}");
    assert_eq!(value(&test_box, &origin, MAIN), Some(third));
}
