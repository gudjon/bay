//! G1238 (a fleet finding, 2026-12-17: an agent submitted a change and watched it with
//! `bay merge <change> --wait=3600`; its `bay abandon` answered "Given up", the abandon ended the
//! watched operation, and the watch read the outcome again through the merge's submit, which
//! wrote a new operation: the abandoned change was back in line, `ready`, until a second
//! abandon). A merge of an abandoned change is refused `CHANGE_ABANDONED` before it writes
//! anything, with or without a wait: the change stays abandoned, with no new operation.
//! `bay start <change>` takes it up again (G745).
//!
//! Guard to mutate: in `src/publish.rs` `submit_land`, drop the arm
//! `ChangeState::Abandoned => Some(Reason::ChangeAbandoned)`: the merge after the abandon is
//! queued as a new operation, and the change reads `ready`.

// The check runs a shell script (an adapter), so this runs on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::Path;

use support::{TestBox, check_files, passing_result, result_json};

/// The state of change `id` and its last operation, as `bay status` reads them.
fn recorded(test_box: &TestBox, repo: &Path, id: &str) -> (String, String) {
    let read = test_box.bay_ok(repo, &["status", id]);
    let row = &read["detail"]["changes"][0];
    (
        row["state"].as_str().unwrap_or_default().to_owned(),
        row["operation"]["op_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

#[test]
fn a_merge_after_the_abandon_is_refused_and_writes_no_operation() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    // A check needs a runner, and none runs here: the merge stays in line.
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    // GIVEN a change in line that its own actor then gave up
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");
    assert_eq!(queued["decision"], "queued", "{queued}");
    test_box.bay_ok(&view, &["abandon"]);
    let abandoned = recorded(&test_box, &repo, &id);
    assert_eq!(abandoned.0, "abandoned", "{abandoned:?}");

    // WHEN the change is merged again: as a wait that watched it reads its outcome, and with a
    // bounded wait
    for args in [
        vec!["merge", id.as_str()],
        vec!["merge", id.as_str(), "--wait=5"],
    ] {
        let (code, refused) = result_json(test_box.bay(&repo).args(&args));

        // THEN each is refused CHANGE_ABANDONED, and the change stays abandoned with no new
        // operation
        assert_ne!(code, 0, "{args:?}: {refused}");
        assert_eq!(refused["reason"], "CHANGE_ABANDONED", "{args:?}: {refused}");
        assert_eq!(
            recorded(&test_box, &repo, &id),
            abandoned,
            "{args:?}: {refused}"
        );
    }
}
