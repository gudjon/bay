//! G1115 (a fleet origin, 2026-12-08 to 12-10: the hosted remote refused a tail push of 200 refs whole,
//! `Internal Server Error`, on each pass for three days, while all but a few of those refs went
//! in a smaller push, so it lagged the origin by some 400 refs). A tail push the hosted remote
//! refuses whole goes again in halves, so a ref it cannot take keeps back no other ref.
//!
//! Guard to mutate: `src/origin.rs` `refused_whole`: return `false` (the whole batch waits its
//! backoff, and the hosted remote takes none of it).

// The hosted remote's hook is a shell script, so this runs on Unix only.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, fleet, serve_once, value,
};
use crate::support::TestBox;

#[test]
fn a_tail_push_refused_whole_goes_again_in_halves_until_each_ref_it_can_take_went() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "tail"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "tail", "{served}");
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["tailed"]["pending"], 0, "{served}");

    // The hosted remote declines each push that names one ref, as GitHub's fault refused each
    // push that held one of a few refs.
    let hook = hosted.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\nwhile read old new ref; do case \"$ref\" in refs/bay/test/poison) echo 'Internal Server Error' >&2; exit 1;; esac; done\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    let names = ["a", "b", "c", "d", "e", "poison"];
    for name in names {
        let commit = commit_on(&test_box, &repo, &trunk, name);
        let spec = format!("{commit}:refs/bay/test/{name}");
        test_box.git_ok(&repo, &["push", "-q", origin.to_str().unwrap(), &spec]);
    }

    // One pass: the batch of six is refused whole, then its halves go, down to the one ref.
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["sent"], 5, "{served}");
    assert_eq!(tailed["refused"], 1, "{served}");
    assert_eq!(tailed["split"], 6, "{served}");
    for name in names {
        let at = format!("refs/bay/test/{name}");
        let there = value(&test_box, &hosted, &at);
        if name == "poison" {
            assert_eq!(there, None, "{served}");
        } else {
            assert_eq!(there, value(&test_box, &origin, &at), "{served}");
        }
    }
}
