//! G1117 (a fleet finding, 2026-12-10: one remote listed 6 landed claims and 4 claims of landed
//! changes whose chains had moved into their shards, each at the target its shard records, after
//! its sweep took them back, and no pass moved them). A store moves a change's claims with its cut
//! chain, and no store holds that chain once it moved. A runner now also moves a landed claim the
//! remote lists whose publication names a change whose chain it does not list, and that claim's
//! claim, once its shard records each at that target, so the push only deletes them (G966), and
//! the chain's shard keeps the change as landed, cut and holding the claim. A claim at a target
//! its shard does not record stays, while its landed claim moves; the pass reports no fault.
//!
//! Guards to mutate: in `src/compact.rs` `strays`, `landed_claims` left empty: no landed claim
//! moves; in `landed_movable`, the recorded-target filter dropped: the claim at a target its shard
//! does not record is taken, the host refuses the push, and the second case fails; in
//! `landed_of`, the listed-chain filter dropped: the unit case
//! `a_landed_claim_of_an_unlisted_chain_goes_with_its_claim` fails.

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::collections::BTreeSet;

use support::TestBox;
use support::shards::{TwoRunners, compacted, index, listed, moved, pass, recorded};

/// The claim of change `n` of `runners`.
fn claim_of(runners: &TwoRunners, n: usize) -> String {
    runners.changes[n]
        .iter()
        .find(|name| name.starts_with("refs/bay/intent/"))
        .unwrap()
        .clone()
}

/// The landed claim of the claim `claim`.
fn landed(claim: &str) -> String {
    claim.replace("refs/bay/intent/", "refs/bay/landed-intent/")
}

/// Passes each runner of `runners` in turn until the host lists none of `names`, at most six
/// rounds: the names the passes moved.
fn pass_until_gone(test_box: &TestBox, runners: &TwoRunners, names: &[String]) -> BTreeSet<String> {
    let mut moved_names = BTreeSet::new();
    for _ in 0..6 {
        if !names
            .iter()
            .any(|name| listed(test_box, &runners.host, name))
        {
            break;
        }
        for runner in &runners.runners {
            let (more, errors) = moved(&pass(test_box, runner));
            assert!(errors.is_empty(), "{errors:?}");
            moved_names.extend(more);
        }
    }
    moved_names
}

#[test]
fn a_landed_claim_and_its_claim_left_after_their_chain_moved_go() {
    let test_box = TestBox::new();
    let runners = compacted(&test_box, 2, 0);
    let host = &runners.host;
    let first = claim_of(&runners, 0);
    let names = [landed(&first), first, landed(&claim_of(&runners, 1))];
    // GIVEN the landed claim and the claim of one change whose chain moved, and the landed claim
    // alone of another, are on the host again, at the targets their shards record, and neither
    // chain is
    let mut tips = Vec::new();
    for name in &names {
        let target = recorded(&test_box, host, name);
        test_box.git_bare(host, &["update-ref", name, &target]);
        tips.push(test_box.git_bare(host, &["rev-parse", &index(name)]));
    }
    for change in &runners.changes {
        assert!(!listed(&test_box, host, &change[0]));
    }

    // WHEN the runners pass until the host lists none of them
    let moved_names = pass_until_gone(&test_box, &runners, &names);

    // THEN each moved with no new shard commit
    for (name, tip) in names.iter().zip(&tips) {
        assert!(moved_names.contains(name), "{moved_names:?}");
        assert!(!listed(&test_box, host, name));
        assert_eq!(&test_box.git_bare(host, &["rev-parse", &index(name)]), tip);
    }
}

#[test]
fn a_claim_at_a_target_its_shard_does_not_record_stays_and_its_landed_claim_goes() {
    let test_box = TestBox::new();
    let runners = compacted(&test_box, 1, 0);
    let host = &runners.host;
    let claim = claim_of(&runners, 0);
    let landed_claim = landed(&claim);
    // GIVEN the landed claim of a change whose chain moved is on the host again at the target its
    // shard records, and its claim at a commit its shard does not record
    let target = recorded(&test_box, host, &landed_claim);
    test_box.git_bare(host, &["update-ref", &landed_claim, &target]);
    let other = test_box.git_bare(host, &["rev-parse", "HEAD"]);
    assert_ne!(other, recorded(&test_box, host, &claim));
    test_box.git_bare(host, &["update-ref", &claim, &other]);

    // WHEN the runners pass until the host no longer lists the landed claim, and once more
    let mut moved_names = pass_until_gone(&test_box, &runners, std::slice::from_ref(&landed_claim));
    for runner in &runners.runners {
        let (more, errors) = moved(&pass(&test_box, runner));
        assert!(errors.is_empty(), "{errors:?}");
        moved_names.extend(more);
    }

    // THEN the landed claim moved and the claim stays, and no pass reported a fault
    assert!(moved_names.contains(&landed_claim), "{moved_names:?}");
    assert!(!listed(&test_box, host, &landed_claim));
    assert!(!moved_names.contains(&claim), "{moved_names:?}");
    assert!(listed(&test_box, host, &claim));
}
