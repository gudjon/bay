//! G1398 (seen 2026-12-30, under a load test): another writer held the one lock of a host's
//! reftable store, and a submit failed with "cannot lock references". Those words hold "cannot lock
//! ref", so the push was read as one that lost a ref, and was not tried again. It moved no ref, so
//! the same push runs again a second later, whichever command makes it.
//!
//! Guard to mutate: in `src/git.rs` `tried_again`, no `push_locked` (the submit fails).

#![cfg(unix)]

use crate::g1389_merge_from_takes_the_branchs_newer_commits::Machines;
use crate::support::{result_json, write_executable};

#[test]
fn a_submit_that_meets_a_locked_host_store_goes_through() {
    let team = Machines::new();
    team.push("pushed\n");
    // GIVEN a host whose store is locked when the first submit arrives
    let seen = team.test_box.path().join("refused");
    write_executable(
        &team.remote.join("hooks/pre-receive"),
        &format!(
            "#!/bin/sh\nrefs=$(cat)\ncase $refs in *refs/bay/requests/*) ;; *) exit 0 ;; esac\n[ -e '{0}' ] && exit 0\n: > '{0}'\necho 'error: cannot lock references' >&2\nexit 1\n",
            seen.display()
        ),
    );

    // WHEN a change is submitted
    let args = ["merge", "--from", "origin/outside"];
    let (code, submitted) = result_json(team.test_box.bay(&team.first).args(args));

    // THEN it met the lock, and is in line all the same
    assert!(seen.exists(), "no submit reached the host: {submitted}");
    assert_eq!(code, 0, "{submitted}");
    assert_eq!(submitted["decision"], "queued", "{submitted}");
}
