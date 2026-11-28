//! G966 (BACKLOG 385, a fleet finding 2026-11-28: refs a store pushed back to a host with no bay
//! hook, before 0.7.56 stopped that, stay listed while their shard records them at the same
//! target). A runner that moves such a ref only deletes it: it appends no record again, so no
//! shard commit has its parent's tree, and the host's hook takes the delete of a ref its shard
//! records at that target. A delete at a target the shard does not record is still refused.
//!
//! Guards to mutate: in `src/compact.rs` `unrecorded`, every moved name appended again (it
//! returns all of `moved`): the shard gains a commit with its parent's tree; in `src/hook.rs`
//! `compacted_delete`, the shard's own record left unread (`kept` false when this push appends
//! none): the host refuses the delete and the ref stays.

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;
use std::path::Path;

use support::TestBox;
use support::shards::{TwoRunners, index, moved, pass, path, remaining, two_runners};

/// A host whose first runner moved every ref the cut changes left into the shards, with the
/// second runner's clone; and the chain of the first change, and the target its shard records.
fn compacted(test_box: &TestBox) -> (TwoRunners, String, String) {
    let runners = two_runners(test_box, 2, 1);
    for _ in 0..40 {
        if remaining(test_box, &runners.host, &runners.changes).is_empty() {
            break;
        }
        let (_, errors) = moved(&pass(test_box, &runners.runners[0]));
        assert!(errors.is_empty(), "{errors:?}");
    }
    assert_eq!(
        remaining(test_box, &runners.host, &runners.changes),
        BTreeSet::new()
    );
    let chain = runners.changes[0][0].clone();
    let target = recorded(test_box, &runners.host, &chain);
    (runners, chain, target)
}

/// The target the host's shard of `name` records for it.
fn recorded(test_box: &TestBox, host: &Path, name: &str) -> String {
    test_box.git_bare(
        host,
        &[
            "cat-file",
            "-p",
            &format!("{}:{}/target", index(name), path(name)),
        ],
    )
}

#[test]
fn a_ref_listed_again_at_its_recorded_target_goes_with_no_new_shard_commit() {
    let test_box = TestBox::new();
    let (runners, chain, target) = compacted(&test_box);
    let (host, second) = (&runners.host, &runners.runners[1]);
    // GIVEN the chain is on the host again at the target its shard records, as a host with no
    // bay hook took it back
    test_box.git_bare(host, &["update-ref", &chain, &target]);
    let tip = test_box.git_bare(host, &["rev-parse", &index(&chain)]);
    // AND the second runner's store holds the chain
    test_box.git_ok(
        second,
        &["fetch", "-q", "origin", &format!("+{chain}:{chain}")],
    );

    // WHEN the second runner passes
    let (names, errors) = moved(&pass(&test_box, second));

    // THEN it moved the chain, the host holds it no more, and its shard has no new commit
    assert!(errors.is_empty(), "{errors:?}");
    assert!(names.contains(&chain), "{names:?}");
    assert_eq!(
        remaining(&test_box, host, &runners.changes),
        BTreeSet::new()
    );
    assert_eq!(test_box.git_bare(host, &["rev-parse", &index(&chain)]), tip);
}

#[test]
fn a_delete_at_a_target_its_shard_does_not_record_is_refused() {
    let test_box = TestBox::new();
    let (runners, chain, target) = compacted(&test_box);
    let (host, second) = (&runners.host, &runners.runners[1]);
    // GIVEN the chain is on the host again at a commit its shard does not record
    let other = test_box.git_bare(host, &["rev-parse", "HEAD"]);
    assert_ne!(other, target);
    test_box.git_bare(host, &["update-ref", &chain, &other]);

    // WHEN a store pushes its delete with no shard append
    let out = test_box
        .git(second)
        .args(["push", "-q", "--no-verify", "origin", &format!(":{chain}")])
        .output()
        .unwrap();

    // THEN the host refuses it and keeps the ref
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains("is never deleted, except by its compaction"),
        "{said}"
    );
    assert_eq!(test_box.git_bare(host, &["rev-parse", &chain]), other);
}
