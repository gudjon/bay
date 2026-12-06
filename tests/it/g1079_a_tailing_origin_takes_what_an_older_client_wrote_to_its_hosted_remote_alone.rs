//! G1079. A tailing origin takes what an older client wrote to its hosted remote alone.
//!
//! A client older than the relay writes bay's refs to the hosted remote, not to its origin. In
//! `tail` mode each sweep of `bay host serve` lists the hosted remote. A create there, or a
//! fast-forward of a ref the origin still holds as the tail last saw it there, the origin takes. A
//! move that is no fast-forward, a move of a claim and a delete are strays: the origin keeps the
//! hosted value apart and sends its own value over it.

// The origin's hooks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, fleet, serve_once, value,
};
use crate::support::{self, TestBox, result_json};

#[test]
fn a_tailing_origin_takes_a_create_or_a_fast_forward_and_keeps_any_other_write_apart() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "tail"]);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "tail", "{served}");
    let to = |remote: &std::path::Path, spec: &str| {
        test_box.git_ok(&repo, &["push", "-q", "-f", remote.to_str().unwrap(), spec]);
    };
    let (chain, place, made) = (
        "refs/bay/test/chain",
        "refs/bay/queue/9",
        "refs/bay/test/made",
    );

    // The origin holds a chain and a place in line, and the tail sends them.
    let first = commit_on(&test_box, &repo, &trunk, "first");
    to(&origin, &format!("{first}:{chain}"));
    test_box.git_bare(&origin, &["update-ref", place, &first]);
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, chain), Some(first.clone()));
    assert_eq!(value(&test_box, &hosted, place), Some(first.clone()));

    // Another writer creates a ref and moves the chain forward on the hosted remote alone: the
    // origin takes both, and the hosted remote keeps them.
    let next = commit_on(&test_box, &repo, &first, "next");
    let other = commit_on(&test_box, &repo, &trunk, "other");
    to(&hosted, &format!("{next}:{chain}"));
    to(&hosted, &format!("{other}:{made}"));
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["adopted"], 2, "{served}");
    assert_eq!(tailed["strays"], 0, "{served}");
    assert_eq!(value(&test_box, &origin, chain), Some(next.clone()));
    assert_eq!(value(&test_box, &origin, made), Some(other.clone()));
    assert_eq!(value(&test_box, &hosted, chain), Some(next.clone()));
    assert_eq!(value(&test_box, &hosted, made), Some(other.clone()));

    // A move that is no fast-forward, a fast-forward of a place in line, and a delete: the origin
    // keeps its own values and the hosted ones apart, and sends its own over them.
    let beside = commit_on(&test_box, &repo, &trunk, "beside");
    let claimed = commit_on(&test_box, &repo, &first, "claimed");
    to(&hosted, &format!("{beside}:{chain}"));
    to(&hosted, &format!("{claimed}:{place}"));
    to(&hosted, &format!(":{made}"));
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["adopted"], 0, "{served}");
    assert_eq!(tailed["strays"], 3, "{served}");
    assert_eq!(tailed["quarantined"], 2, "{served}");
    assert_eq!(value(&test_box, &origin, chain), Some(next.clone()));
    assert_eq!(value(&test_box, &origin, place), Some(first.clone()));
    assert_eq!(value(&test_box, &origin, made), Some(other.clone()));
    for kept in [&beside, &claimed] {
        let at = format!("refs/bay-origin/stray/{kept}");
        assert_eq!(value(&test_box, &origin, &at), Some(kept.clone()));
        assert_eq!(value(&test_box, &hosted, &at), None);
    }
    assert_eq!(value(&test_box, &hosted, chain), Some(next));
    assert_eq!(value(&test_box, &hosted, place), Some(first));
    assert_eq!(value(&test_box, &hosted, made), Some(other));
    let (code, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    assert_ne!(code, 0, "{doctor}");
    assert_eq!(
        support::row(&doctor, "origin")["quarantined"],
        2,
        "{doctor}"
    );
}
