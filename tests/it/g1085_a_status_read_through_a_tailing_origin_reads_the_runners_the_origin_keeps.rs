//! G1085 (a fleet finding, 2026-12-07: once a fleet's origin tailed, every status read of its
//! stores said no runner was running while seven served). A status read sweeps bay's refs and each
//! promotion target in one fetch, and a target is a branch the origin does not serve, so the whole
//! sweep went to the hosted remote. A tailing origin keeps a runner's presence, the leases and the
//! live refs to itself, so the hosted remote's copies stopped at the switch. A read through such an
//! origin asks the origin for bay's refs and the hosted remote for the targets alone.
//!
//! Guard to mutate: in `src/git.rs` `origin_split`, answer `None` always, and the read takes the
//! runner's presence from the hosted remote, which lacks it.

// The origin's hooks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use crate::g617_a_listings_sweep_serves_the_reads_in_its_window::{OPEN, status};
use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::support::{TestBox, check_files, formats, passing_result};

#[test]
fn a_status_read_through_a_tailing_origin_reads_the_runners_the_origin_keeps() {
    // GIVEN a repository whose config names an origin and a promotion target, and an origin that
    // tails its hosted remote
    let test_box = TestBox::new();
    let hosted = test_box.bare_any("hosted.git");
    let origin = test_box.path().join("origin.git");
    let (object_format, _) = formats();
    test_box.bay_ok(
        test_box.path(),
        &[
            "host",
            origin.to_str().unwrap(),
            "--object-format",
            &object_format,
            "--upstream",
            hosted.to_str().unwrap(),
        ],
    );
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &hosted);
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        format!(
            "[origin]\nurl = \"{}\"\n\n[[target]]\nname = \"staging\"\n",
            origin.display()
        ),
    ));
    let trunk = test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    serve_once(&test_box, &origin);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "tail"]);
    assert_eq!(serve_once(&test_box, &origin)["detail"]["mode"], "tail");
    test_box.git_ok(
        &repo,
        &[
            "push",
            "-q",
            hosted.to_str().unwrap(),
            &format!("{trunk}:refs/heads/staging"),
        ],
    );

    // AND a runner's presence that the origin alone holds
    let presence = "refs/bay/executor/far-box";
    let tree = format!("{trunk}^{{tree}}");
    let seen = test_box.git_bare(&origin, &["commit-tree", &tree, "-m", "far box"]);
    let seen = seen.trim().to_owned();
    test_box.git_bare(&origin, &["update-ref", presence, &seen]);
    assert_eq!(value(&test_box, &hosted, presence), None);

    // WHEN the repository reads its status
    status(&test_box, &repo, None, OPEN, "read");

    // THEN its copy of the runner's presence is the origin's, and its copy of the target is the
    // hosted remote's
    let copy = |name: &str| {
        test_box
            .git_ok(&repo, &["rev-parse", "--verify", "-q", name])
            .trim()
            .to_owned()
    };
    assert_eq!(copy("refs/bay/fleet-executor/far-box"), seen);
    assert_eq!(copy("refs/bay/target/staging"), trunk);
}
