//! G1090. An origin whose name does not resolve is asked once for every process of the store.
//!
//! A machine away from its origin's network (a laptop) cannot resolve the origin's host name.
//! The first bay process that finds so records it in the store (`bay/origin-down`), and every
//! bay process of the store reads the record and goes past the origin until the record is five
//! minutes old: none asks the name again. An origin that refused a connection (a restart) says
//! nothing of this machine, so each process asks it again.
//!
//! The guard to mutate: in `src/git.rs` `past_origin`, `shared` false for every answer; the
//! second process asks the origin again.

// Each case runs shell scripts (the check adapter and an ssh), so these run on Unix only.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::value;
use crate::g894_a_peer_whose_origin_does_not_answer_goes_to_the_hosted_remote_while_the_origin_works_through_it::{
    ORIGIN, fleet, merge,
};
use crate::support::TestBox;

/// What ssh says on a machine that cannot resolve the origin's name.
const UNRESOLVED: &str =
    "ssh: Could not resolve hostname origin.invalid: Name or service not known";
/// What ssh says when the origin's machine refused the connection.
const REFUSED: &str = "ssh: connect to host origin.invalid port 22: Connection refused";

/// Names [`ORIGIN`] as the store's origin, reached by an ssh that says `said` and fails: returns
/// the file in which it counts its calls.
fn origin_says(test_box: &TestBox, repo: &Path, said: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let calls = test_box.path().join("ssh-calls");
    let ssh = test_box.path().join("counting-ssh");
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\necho call >> '{}'\necho '{said}' >&2\nexit 255\n",
            calls.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    test_box.git_ok(repo, &["config", "core.sshCommand", ssh.to_str().unwrap()]);
    test_box.git_ok(repo, &["config", "bay.origin", ORIGIN]);
    calls
}

/// How many calls the ssh counted in `calls`.
fn calls(calls: &Path) -> usize {
    std::fs::read_to_string(calls).map_or(0, |text| text.lines().count())
}

#[test]
fn a_process_after_the_first_never_asks_a_name_that_did_not_resolve() {
    let test_box = TestBox::new();
    let (hosted, repo) = fleet(&test_box);
    let counted = origin_says(&test_box, &repo, UNRESOLVED);

    // The first process asks the origin and records for the store where its calls go.
    let (_, view) = test_box.start_and_edit(&repo);
    let asked = calls(&counted);
    assert!(asked > 0, "the first process asks the origin");
    let record = repo.join(".git").join("bay").join("origin-down");
    assert_eq!(
        std::fs::read_to_string(&record).unwrap(),
        format!("hosted {ORIGIN}\n")
    );

    // The next process goes past the origin without asking, and lands on the hosted remote.
    let (code, landed, stderr) = merge(&test_box, &view);
    assert_eq!(code, Some(0), "{landed}\n{stderr}");
    assert_eq!(calls(&counted), asked, "{stderr}");
    assert!(!stderr.contains("ORIGIN_UNREACHABLE"), "{stderr}");
    let commit = landed["detail"]["commit"].as_str().unwrap().to_owned();
    assert_eq!(value(&test_box, &hosted, "refs/heads/main"), Some(commit));

    // A record older than five minutes holds no more: the next process asks again.
    let old = SystemTime::now() - Duration::from_secs(600);
    std::fs::File::options()
        .write(true)
        .open(&record)
        .unwrap()
        .set_modified(old)
        .unwrap();
    test_box.start_and_edit(&repo);
    assert!(calls(&counted) > asked);
}

#[test]
fn each_process_asks_again_an_origin_that_refused_it() {
    let test_box = TestBox::new();
    let (_, repo) = fleet(&test_box);
    let counted = origin_says(&test_box, &repo, REFUSED);

    let (_, view) = test_box.start_and_edit(&repo);
    let asked = calls(&counted);
    assert!(asked > 0, "the first process asks the origin");
    assert!(!repo.join(".git").join("bay").join("origin-down").exists());

    let (code, landed, stderr) = merge(&test_box, &view);
    assert_eq!(code, Some(0), "{landed}\n{stderr}");
    assert!(calls(&counted) > asked, "{stderr}");
}
