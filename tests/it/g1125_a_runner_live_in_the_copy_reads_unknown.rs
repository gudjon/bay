//! G1125 (a fleet finding, 2026-12-08: `bay status` said a change's lease looked expired and that
//! no live runner served its environment, and to tell the user, while seven did; 4 min later it
//! read the lease held). A runner row is judged from the copy of the presences this store
//! fetched: a row that reads stale now but was live when that copy was fetched is unknown, since a
//! pass after the fetch is not in the copy. Only a row already stale in the copy reads stale.
//!
//! Guard to mutate, in `src/fleet.rs`: `executor_rows` with no branch for `live_in_copy`.

use crate::support;

use std::path::Path;

use serde_json::Value;
use support::{TestBox, result_json, unchecked_files};

/// The first runner row `bay status --all` lists in `repo`, with the reader's clock moved
/// `skew_s` seconds on.
fn runner_row(test_box: &TestBox, repo: &Path, skew_s: u64) -> Value {
    let (code, fleet) = result_json(
        test_box
            .bay(repo)
            .args(["status", "--all"])
            .env("BAY_TEST_PRESENCE_CLOCK_SKEW_S", skew_s.to_string()),
    );
    assert_eq!(code, 0, "{fleet}");
    fleet["detail"]["runners"][0].clone()
}

#[test]
fn a_runner_live_when_the_copy_was_fetched_is_unknown_never_stale() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let executor = test_box.clone_of(&remote, "executor");
    let (code, ran) = result_json(test_box.bay(&executor).args(["runner", "run", "--once"]));
    assert_eq!(code, 0, "{ran}");
    let (code, fetched) = result_json(test_box.bay(&repo).arg("status"));
    assert_eq!(code, 0, "{fetched}");
    support::sweeps_ended(&repo);
    let fresh = runner_row(&test_box, &repo, 0);
    assert_eq!(fresh["stale"], false, "{fresh}");
    let after = fresh["stale_after_s"].as_u64().unwrap();

    // GIVEN the store's copy of the runners' presences fetched half a stale window ago
    let common = test_box.git_ok(&repo, &["rev-parse", "--git-common-dir"]);
    let record = repo.join(common.trim()).join("bay/fleet/fetched.json");
    let mut copy: Value = serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    let at = bay::clock::unix_of(copy["at"].as_str().unwrap()).unwrap() - after / 2;
    copy["at"] = Value::from(bay::clock::rfc3339_of(at));
    std::fs::write(&record, copy.to_string()).unwrap();

    // WHEN it is read a whole stale window after the runner's pass
    let later = runner_row(&test_box, &repo, after);
    // THEN the runner, live in the copy, is unknown now, and says why
    assert_eq!(later["stale"], Value::Null, "{later}");
    assert!(
        later["stale_why"]
            .as_str()
            .is_some_and(|why| why.contains("was live when") && why.contains("bay status")),
        "{later}"
    );

    // WHEN it is read long enough after the pass that the runner was stale in the copy too
    let gone = runner_row(&test_box, &repo, after + after / 2 + 60);
    // THEN it reads stale
    assert_eq!(gone["stale"], true, "{gone}");
    assert!(gone.get("stale_why").is_none(), "{gone}");
}
