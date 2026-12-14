//! G1178 (a fleet finding, 2026-12-14: a clone that read bay from the hosted remote listed every
//! runner retired, its last pass three days before, while four runners served). A tailing origin
//! kept each runner's presence to itself, so the hosted remote held the copies the runners wrote
//! there before the origin tailed. The tail now sends a presence too, at most once every half
//! minute. A presence holds only its runner's last pass, so a hosted copy the tail did not note
//! is no stray: the origin's value goes over it and nothing keeps it.
//!
//! Guard to mutate: in `src/origin.rs` `tailed`, leave out `names::EXECUTOR` again, and the
//! hosted remote keeps the old presence.

// The origin's hooks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{fleet, serve_once, value};
use crate::support::TestBox;

#[test]
fn a_tailing_origin_sends_a_runners_presence_over_an_old_hosted_copy() {
    // GIVEN a tailing origin, and a runner's presence the hosted remote holds from before it
    // tailed
    let test_box = TestBox::new();
    let (hosted, origin, _repo) = fleet(&test_box);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "tail"]);
    assert_eq!(serve_once(&test_box, &origin)["detail"]["mode"], "tail");
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    let tree = format!("{trunk}^{{tree}}");
    let presence = "refs/bay/executor/far-box";
    let old = test_box.git_bare(&hosted, &["commit-tree", &tree, "-m", "far box, before"]);
    let old = old.trim().to_owned();
    test_box.git_bare(&hosted, &["update-ref", presence, &old]);

    // WHEN the runner's presence moves on the origin, and the tail runs
    let now = test_box.git_bare(&origin, &["commit-tree", &tree, "-m", "far box, now"]);
    let now = now.trim().to_owned();
    test_box.git_bare(&origin, &["update-ref", presence, &now]);
    let served = serve_once(&test_box, &origin);

    // THEN the old hosted copy is no stray, and nothing keeps it
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["strays"], 0, "{served}");
    assert_eq!(tailed["quarantined"], 0, "{served}");
    let unkept = format!("refs/bay-origin/stray/{old}");
    assert_eq!(value(&test_box, &origin, &unkept), None);

    // AND the next pass sends the origin's presence over it
    assert_eq!(value(&test_box, &hosted, presence), Some(old));
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, presence), Some(now));
}
