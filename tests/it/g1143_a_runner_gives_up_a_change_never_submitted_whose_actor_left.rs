//! G1143 (a fleet ask, 2026-12-11: an open change its actor never submitted and then left stood
//! until a person gave it up by hand). With `[runner] abandon_idle_days`, a runner's idle pass
//! gives up each open change that was never submitted and shows no work of its actor in that
//! many days, as the runner, with the reason in its signed request. A change that holds newer
//! work stays open.
//!
//! Guards to mutate, in `src/idle_abandon.rs`: `never_submitted` as true for every open change
//! (its unit test); the wait read as zero (the change with today's work goes); the `sweep` call
//! in `src/executor.rs` dropped (the idle change stays open).

// Each case runs a shell script (the check's adapter), so these run on Unix only.
#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::support;

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

#[test]
fn a_runner_gives_up_a_change_never_submitted_and_idle_past_the_set_days() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\nabandon_idle_days = 1\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);

    // GIVEN two changes their actor opened two days ago and never submitted
    let two_days_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 2 * 86_400;
    let date = format!("@{two_days_ago} +0000");
    let open_left = |intent: &str| -> (String, PathBuf) {
        let (code, started) = result_json(
            test_box
                .bay(&repo)
                .env("GIT_COMMITTER_DATE", &date)
                .env("GIT_AUTHOR_DATE", &date)
                .args(["start", intent, "--paths", "src/"]),
        );
        assert_eq!(code, 0, "{started}");
        (
            started["change"].as_str().unwrap().to_owned(),
            PathBuf::from(started["detail"]["view"].as_str().unwrap()),
        )
    };
    let (idle_id, _) = open_left("CARD-IDLE");
    let (worked_id, worked_view) = open_left("CARD-WORKED");
    // AND the second one holds work of today
    std::fs::write(worked_view.join("src/b.rs"), "fn b() {}\n").unwrap();
    test_box.bay_ok(&repo, &["live", "checkpoint", &worked_id]);

    // WHEN a runner makes an idle pass
    let ran = test_box.bay_ok(&repo, &["runner", "run", "--once"]);

    // THEN it gave up the idle change, as the runner, and named it
    let given: Vec<&Value> = ran["detail"]["ran"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| step.get("given_up"))
        .flat_map(|given| given.as_array().into_iter().flatten())
        .collect();
    assert_eq!(given.len(), 1, "{ran}");
    assert_eq!(given[0]["change"], idle_id.as_str(), "{ran}");
    assert_eq!(given[0]["from"], "agent", "{ran}");
    assert_eq!(state(&test_box, &repo, &idle_id), "abandoned", "{ran}");
    let request = request_of(&test_box, &remote, given[0]["request"].as_str().unwrap());
    // The runner signs as its clone's `bay.runnerName`; this clone names none, so `local`.
    assert_eq!(request["actor"]["name"], "local", "{request}");
    assert_eq!(
        request["actor"]["session"], "local-idle-abandon",
        "{request}"
    );
    let why = request["why"].as_str().unwrap_or_default();
    assert!(why.contains("abandon_idle_days"), "{request}");

    // AND the change with today's work stays open
    assert_eq!(state(&test_box, &repo, &worked_id), "open", "{ran}");
}

/// The state `bay status` names for change `id`.
fn state(test_box: &TestBox, repo: &Path, id: &str) -> Value {
    test_box.bay_ok(repo, &["status", id])["detail"]["changes"][0]["state"].clone()
}

/// The signed request of state commit `request`, as the remote holds it.
fn request_of(test_box: &TestBox, remote: &Path, request: &str) -> Value {
    let text = test_box.git_bare(remote, &["show", &format!("{request}:request.json")]);
    serde_json::from_str(&text).unwrap()
}
