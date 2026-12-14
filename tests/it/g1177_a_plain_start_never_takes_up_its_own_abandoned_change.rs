//! G1177 (a fleet finding, 2026-12-14: after `bay abandon`, its own actor's `bay start` of the
//! same intent answered ok with the abandoned change in its old view; the reopen's checkpoint
//! took the view's abandoned edits into the change, and its merge landed them beside the one file
//! meant). A plain start by intent never takes up its own actor's abandoned change: it is refused
//! `CHANGE_ABANDONED`, naming the change, its view and the paths it holds work in, and the change
//! and its view stay as they were. `bay start <intent> --new` opens a fresh change without that
//! work (G272); `bay start <change>` takes it up with it (G745).
//!
//! Guard to mutate: in `src/start.rs` `own_abandoned`, `record.actor.name != me.name` (make it
//! `true`): the plain start reopens the abandoned change.

use crate::support;

use std::path::{Path, PathBuf};

use support::{TestBox, result_json, unchecked_files};

fn state(test_box: &TestBox, repo: &Path, id: &str) -> String {
    test_box.bay_ok(repo, &["status", id])["detail"]["changes"][0]["state"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// The paths a refusal's detail lists under `key`.
fn listed(detail: &serde_json::Value, key: &str) -> Vec<String> {
    detail[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|path| path.as_str().map(str::to_owned))
        .collect()
}

#[test]
fn a_plain_start_after_its_own_abandon_is_refused_and_names_the_work() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    // GIVEN a change its own actor abandoned, with an edit made before the abandon and one after
    let first = test_box.bay_ok(&repo, &["start", "CARD-1177", "--paths", "src/"]);
    let id = first["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(first["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/half.rs"), "fn half() {}\n").unwrap();
    test_box.bay_ok(&view, &["abandon"]);
    std::fs::write(view.join("src/late.rs"), "fn late() {}\n").unwrap();

    // WHEN the same actor starts the same intent again, without --new
    let (code, refused) =
        result_json(
            test_box
                .bay(&repo)
                .args(["start", "CARD-1177", "--paths", "src/"]),
        );

    // THEN it is refused, naming the change, its view and the work it holds
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "CHANGE_ABANDONED", "{refused}");
    assert_eq!(refused["change"], id.as_str(), "{refused}");
    assert_eq!(
        refused["detail"]["view"], first["detail"]["view"],
        "{refused}"
    );
    let unsaved = listed(&refused["detail"], "unsaved");
    assert!(unsaved.contains(&"src/late.rs".to_owned()), "{refused}");
    let work = [listed(&refused["detail"], "drafted"), unsaved].concat();
    assert!(work.contains(&"src/half.rs".to_owned()), "{refused}");
    let next_step = refused["next_step"].as_str().unwrap_or_default();
    assert!(next_step.contains("--new"), "{refused}");

    // AND nothing moved: the change is still abandoned, and its view keeps both edits
    assert_eq!(state(&test_box, &repo, &id), "abandoned");
    assert!(view.join("src/half.rs").is_file(), "{refused}");
    assert!(view.join("src/late.rs").is_file(), "{refused}");

    // AND --new opens a fresh change whose view holds none of that work
    let fresh = test_box.bay_ok(&repo, &["start", "CARD-1177", "--new", "--paths", "src/"]);
    assert_ne!(fresh["change"], id.as_str(), "{fresh}");
    let fresh_view = PathBuf::from(fresh["detail"]["view"].as_str().unwrap());
    assert!(!fresh_view.join("src/half.rs").exists(), "{fresh}");
    assert!(!fresh_view.join("src/late.rs").exists(), "{fresh}");
}
