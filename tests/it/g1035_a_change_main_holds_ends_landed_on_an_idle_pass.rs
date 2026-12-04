//! G1035 (BACKLOG 469; a fleet finding, 2026-12-04: two changes stayed `ready` for five weeks).
//! A runner older than G790 refused the newest operation of each `CHANGE_ALREADY_MERGED` and left
//! its record live, and no runner visits a blocked operation, so no visit ended it: status read
//! it as not live (G701), but retention never cut it and compaction never moved its refs. An
//! idle runner pass now ends such a change as landed once main holds its publication, with the
//! operation of the revision that landed published, as G790 ends one at its visit.
//!
//! Guards to mutate: in `src/executor.rs` `pass`, the loop over the `refused_as_merged` records
//! dropped (the record stays `ready`); in `src/publish.rs` `end_landed`, the published
//! operation left blocked (the record names no landing).

#![cfg(unix)]

use crate::support;

use serde_json::Value;
use support::{TestBox, result_json, unchecked_files};

#[test]
fn a_change_main_holds_whose_record_stayed_live_ends_landed_on_an_idle_pass() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    let landed = test_box.git_bare(&remote, &["rev-parse", "main"]);

    // GIVEN the merged change's record set back to ready, its operation blocked as already merged
    let handle = bay::repo::Repo::open(&repo).unwrap();
    let chain = bay::change::Chain::new(&handle.git);
    let (head, mut record) = chain.read(&id).unwrap();
    record.state = bay::change::ChangeState::Ready;
    let op = record.operations.last_mut().unwrap();
    op.state = bay::change::OpState::Blocked;
    op.outcome = Some("CHANGE_ALREADY_MERGED".to_owned());
    let op_id = op.op_id.clone();
    let draft = chain.latest_draft(&id).unwrap();
    let state = chain
        .append(&head, &record, &draft, "refused as already merged")
        .unwrap();
    let name = format!("refs/bay/changes/{id}");
    test_box.git_ok(&repo, &["update-ref", &name, &state]);
    test_box.git_ok(
        &repo,
        &["push", "-q", "-f", "origin", &format!("{state}:{name}")],
    );
    let read = || -> Value {
        let text = test_box.git_bare(&remote, &["show", &format!("{name}:change.json")]);
        serde_json::from_str(&text).unwrap_or_else(|error| panic!("{error}: {text}"))
    };
    assert_eq!(read()["state"], "ready");

    // WHEN a runner makes an idle pass
    let executor = test_box.clone_of(&remote, "executor");
    let ran = test_box.bay_ok(&executor, &["runner", "run", "--once"]);

    // THEN the pass names the change ended as landed, at main's publication of it
    let rows = ran["detail"]["ran"].as_array().cloned().unwrap_or_default();
    let ended: Vec<&Value> = rows
        .iter()
        .filter(|row| row["change"] == id.as_str() && row.get("ended_landed").is_some())
        .collect();
    assert_eq!(ended.len(), 1, "{ran}");
    assert_eq!(ended[0]["ended_landed"], landed.as_str(), "{ran}");

    // AND the record says landed, with its operation published
    let record = read();
    assert_eq!(record["state"], "landed", "{record}");
    let op = record["operations"]
        .as_array()
        .and_then(|ops| ops.iter().find(|op| op["op_id"] == op_id.as_str()))
        .unwrap_or_else(|| panic!("{record}"));
    assert_eq!(op["state"], "published", "{record}");
    assert!(op["outcome"].is_null(), "{record}");

    // AND the next pass leaves it as it is
    let tip = test_box.git_bare(&remote, &["rev-parse", &name]);
    let again = test_box.bay_ok(&executor, &["runner", "run", "--once"]);
    assert!(!again.to_string().contains("ended_landed"), "{again}");
    assert_eq!(test_box.git_bare(&remote, &["rev-parse", &name]), tip);
}
