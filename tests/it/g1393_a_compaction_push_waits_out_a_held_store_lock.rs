//! G1393 (seen 2026-12-23 to -30: another writer held the one lock of an origin's reftable store,
//! and a runner's whole compaction push was given up with "cannot lock references"). The refusal
//! moved no ref, so the push runs again a second later.
//!
//! Guard to mutate: in `src/git.rs`, no `push_locked` in `tried_again` (the pass reports the
//! refusal).

#![cfg(unix)]

use crate::support;

use support::shards::{TwoRunners, moved, pass, two_runners};
use support::{TestBox, write_executable};

#[test]
fn a_compaction_push_the_host_could_not_lock_for_runs_again_in_the_same_pass() {
    let test_box = TestBox::new();
    let TwoRunners {
        host,
        runners: [first, second],
        ..
    } = two_runners(&test_box, 3, 1);
    // GIVEN a pass that cuts every chain, whose refs the next ones move
    for runner in [&first, &second] {
        let (_, errors) = moved(&pass(&test_box, runner));
        assert!(errors.is_empty(), "{errors:?}");
    }
    // AND a host whose store is locked when the first compaction push arrives
    let seen = test_box.path().join("refused");
    write_executable(
        &host.join("hooks/reference-transaction"),
        &format!(
            "#!/bin/sh\nrefs=$(cat)\n[ \"$1\" = prepared ] || exit 0\ncase $refs in *refs/bay/landed-index/*) ;; *) exit 0 ;; esac\n[ -e '{0}' ] && exit 0\n: > '{0}'\necho 'error: cannot lock references' >&2\nexit 1\n",
            seen.display()
        ),
    );

    // WHEN a runner passes
    let (names, errors) = moved(&pass(&test_box, &first));

    // THEN it met the lock, and its names moved all the same
    assert!(seen.exists(), "no compaction push reached the host");
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!names.is_empty());
}
