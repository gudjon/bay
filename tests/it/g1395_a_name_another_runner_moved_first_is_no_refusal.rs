//! G1395 (seen 2026-12-29 and -30 on an origin with two runners): another runner's compaction push
//! deleted a name between this runner's listing and its push, and the host said "cannot lock ref
//! '<name>': unable to resolve reference". That lost race was told as a host that cannot lock the
//! name, with ten lines of Git errors, and the name was held out for a day (G959).
//!
//! Guard to mutate, in `src/compact.rs`: `moved_first` saying `false`. With `true` for every name
//! the host names, G959's test is red.

#![cfg(unix)]

use crate::support;

use support::shards::{
    TwoRunners, listed_runners, movable, moved, name_order, pass, remaining, shard, two_runners,
};
use support::{EXECUTOR, TestBox};

#[test]
fn a_name_another_runner_moved_first_is_a_lost_race_and_the_rest_moves() {
    let test_box = TestBox::new();
    let TwoRunners {
        host,
        runners: [first, _],
        changes,
        ..
    } = two_runners(&test_box, 3, 0);
    // GIVEN a pass that cut the chains, and another runner that moves one name of the shard
    // this one moves next, while its push is on the way
    let ran = pass(&test_box, &first);
    let (_, errors) = moved(&ran);
    assert!(errors.is_empty(), "{errors:?}");
    let before = movable(&changes, &remaining(&test_box, &host, &changes));
    let listed = listed_runners(&test_box, &host);
    let runners: Vec<&str> = listed.iter().map(String::as_str).collect();
    let next = name_order(&before, EXECUTOR, &runners)[0];
    let gone = before
        .iter()
        .find(|name| shard(name) == next)
        .unwrap()
        .clone();
    let held = test_box.git_bare(&host, &["rev-parse", &gone]);
    let refusal = format!(
        "#!/bin/sh\nwhile read old new ref; do if [ \"$ref\" = '{gone}' ]; then env -u GIT_QUARANTINE_PATH git update-ref -d '{gone}'; echo \"error: cannot lock ref '{gone}': unable to resolve reference '{gone}'\" >&2; exit 1; fi; done\nexit 0\n"
    );
    let script = test_box.path().join("moved-first");
    std::fs::write(&script, refusal).unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    test_box.git_bare(&host, &["config", "hook.moved-first.event", "pre-receive"]);
    test_box.git_bare(
        &host,
        &[
            "config",
            "hook.moved-first.command",
            script.to_str().unwrap(),
        ],
    );

    // WHEN the runner passes
    let (taken, errors) = moved(&pass(&test_box, &first));

    // THEN it says that it lost a race, and no name is one the host cannot lock
    assert!(taken.is_empty(), "{taken:?}");
    let said = serde_json::to_string(&errors).unwrap();
    assert!(said.contains("nothing is lost"), "{said}");
    assert!(!said.contains("lock"), "{said}");

    // AND the name is not held out: listed again, it moves with every other one. (A runner that
    // moves a name records it in the index too; this one only deleted it, so it is put back.)
    test_box.git_bare(&host, &["config", "--unset", "hook.moved-first.event"]);
    test_box.git_bare(&host, &["update-ref", &gone, &held]);
    for _ in 0..32 {
        if remaining(&test_box, &host, &changes).is_empty() {
            break;
        }
        let (_, errors) = moved(&pass(&test_box, &first));
        assert!(errors.is_empty(), "{errors:?}");
    }
    let left = remaining(&test_box, &host, &changes);
    assert!(left.is_empty(), "{left:?}");
}
