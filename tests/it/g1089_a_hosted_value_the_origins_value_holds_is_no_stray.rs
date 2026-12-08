//! G1089. A hosted value the origin's value holds is no stray.
//!
//! In `tail` mode the origin sends each of bay's refs to the hosted remote by compare-and-swap on
//! the value the tail last saw there. A push whose answer did not come can leave the hosted remote
//! at a value the tail never noted. When the origin's value holds that value (the same commit or
//! an ancestor of it), the tail names no STRAY and keeps nothing: the origin's value that goes
//! over it next pass loses nothing. A value the origin's does not hold is still a stray, kept in
//! the origin before its value goes over it (G1073).

// The origin's hooks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, fleet, serve_once, value,
};
use crate::support::TestBox;

#[test]
fn a_hosted_value_the_origins_value_holds_is_written_over_and_not_kept() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "tail"]);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "tail", "{served}");
    let to = |remote: &std::path::Path, spec: &str| {
        test_box.git_ok(&repo, &["push", "-q", "-f", remote.to_str().unwrap(), spec]);
    };
    let name = "refs/bay/test/log";
    let at = |commit: &str| format!("{commit}:{name}");

    // The tail sends the first value and notes it.
    let first = commit_on(&test_box, &repo, &trunk, "first");
    to(&origin, &at(&first));
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, name), Some(first.clone()));

    // A push whose answer did not come: the hosted remote took the next value and the tail did
    // not note it, while the origin's value moved past it.
    let next = commit_on(&test_box, &repo, &first, "next");
    let last = commit_on(&test_box, &repo, &next, "last");
    to(&hosted, &at(&next));
    to(&origin, &at(&last));
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["strays"], 0, "{served}");
    assert_eq!(tailed["quarantined"], 0, "{served}");
    let unkept = format!("refs/bay-origin/stray/{next}");
    assert_eq!(value(&test_box, &origin, &unkept), None);
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, name), Some(last.clone()));

    // A value the origin's does not hold is a stray: the origin keeps it, then goes over it.
    let theirs = commit_on(&test_box, &repo, &trunk, "theirs");
    let mine = commit_on(&test_box, &repo, &last, "mine");
    to(&hosted, &at(&theirs));
    to(&origin, &at(&mine));
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["strays"], 1, "{served}");
    assert_eq!(tailed["quarantined"], 1, "{served}");
    let kept = format!("refs/bay-origin/stray/{theirs}");
    assert_eq!(value(&test_box, &origin, &kept), Some(theirs));
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, name), Some(mine));
}
