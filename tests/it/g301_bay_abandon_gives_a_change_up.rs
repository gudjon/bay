//! G301. `bay abandon` gives a change up.
//!
//! `bay abandon` submits the abandon request `bay abandon` submits, by one code path:
//! with no argument, the change of the view it runs in; with an argument, that change, from
//! anywhere in the repository. The change's state becomes `abandoned`, in the result and in
//! `bay status`. `bay abandon` still works.
//!
//! Guards to mutate (each makes a case here fail):
//!
//! - `src/main.rs` `fn abandon`: pass `None` as the last argument of
//!   `bay::publish::land(dir, change, false, None, Some(why))`:
//!   `bay_abandon_in_a_view_abandons_its_change` and
//!   `bay_abandon_names_a_change_from_the_repository` fail (a landing is submitted instead).
//! - `src/main.rs` `fn abandon`: pass `None` for `change`:
//!   `bay_abandon_names_a_change_from_the_repository` fails (no view, so no change).
//! - `src/publish.rs` `land`: drop the `if let Some(why) = abandon { ... }` branch:
//!   `bay_land_abandon_still_works` fails, with every case above.
//! - G1142, `src/start.rs` `adopt_or_refuse`: drop `!request.give_up` before `adopt_limit`
//!   (the actor at its limit is refused), or before the view's `create` (a view is made where
//!   there was none), or the return of an ended change (it is adopted and given up again):
//!   `bay_abandon_adopt_takes_over_and_gives_up_in_one_step` fails.
//! - G1180, `src/result.rs` `ok_say`: drop the arm of an `abandoned` event (the give-up that
//!   took the view here over says "Ready; make your edits"): every case here fails; or of
//!   `already_ended`: `bay_abandon_adopt_takes_over_and_gives_up_in_one_step` fails.

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

fn setup() -> (TestBox, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    (test_box, repo)
}

/// A started change, with work in its view: its id and its view.
fn started(test_box: &TestBox, repo: &Path, intent: &str) -> (String, PathBuf) {
    let started = test_box.bay_ok(repo, &["start", intent, "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/half.rs"), "fn half() {}\n").unwrap();
    (id, view)
}

/// G1180: the say of a give-up, and of a give-up of a change that already ended.
const GIVEN_UP: &str = "Given up; nothing more happens to this change.";
const ENDED: &str = "This change had already ended; nothing was written.";

/// Asserts `abandoned` gave change `id` up, and `bay status` says so.
fn assert_abandoned(test_box: &TestBox, repo: &Path, id: &str, abandoned: &serde_json::Value) {
    assert_eq!(abandoned["change"], id, "{abandoned}");
    assert_eq!(abandoned["detail"]["state"], "abandoned", "{abandoned}");
    assert_eq!(abandoned["say"], GIVEN_UP, "{abandoned}");
    let status = test_box.bay_ok(repo, &["status", id]);
    let change = &status["detail"]["changes"][0];
    assert_eq!(change["state"], "abandoned", "{status}");
}

#[test]
fn bay_abandon_in_a_view_abandons_its_change() {
    let (test_box, repo) = setup();
    let (id, view) = started(&test_box, &repo, "CARD-310");
    let (code, abandoned) = result_json(test_box.bay(&view).arg("abandon"));
    assert_eq!(code, 0, "{abandoned}");
    assert_abandoned(&test_box, &repo, &id, &abandoned);
    assert!(view.join("src/half.rs").is_file(), "the view remains");
}

#[test]
fn bay_abandon_names_a_change_from_the_repository() {
    let (test_box, repo) = setup();
    let (id, _view) = started(&test_box, &repo, "CARD-311");
    let (code, abandoned) = result_json(test_box.bay(&repo).args(["abandon", &id]));
    assert_eq!(code, 0, "{abandoned}");
    assert_abandoned(&test_box, &repo, &id, &abandoned);
}

#[test]
fn bay_land_abandon_still_works() {
    let (test_box, repo) = setup();
    let (id, view) = started(&test_box, &repo, "CARD-312");
    let (code, abandoned) = result_json(test_box.bay(&view).args(["abandon"]));
    assert_eq!(code, 0, "{abandoned}");
    assert_abandoned(&test_box, &repo, &id, &abandoned);
}

/// A fleet finding (2026-10-26): an audit could say who gave a change up, never why.
/// `bay abandon --why <text>` keeps the reason in the signed abandon request.
#[test]
fn bay_abandon_keeps_its_reason_in_the_request() {
    let (test_box, repo) = setup();
    let (id, view) = started(&test_box, &repo, "CARD-why");
    let (code, abandoned) =
        result_json(
            test_box
                .bay(&view)
                .args(["abandon", "--why", "landed another way as abc123"]),
        );
    assert_eq!(code, 0, "{abandoned}");
    assert_abandoned(&test_box, &repo, &id, &abandoned);
    let request = abandoned["detail"]["request"].as_str().unwrap();
    let remote = test_box.path().join("repo-remote.git");
    let text = test_box.git_bare(&remote, &["show", &format!("{request}:request.json")]);
    assert!(text.contains("landed another way as abc123"), "{text}");
}

/// The commit change `id`'s chain stands at on the remote.
fn chain_head(test_box: &TestBox, remote: &Path, id: &str) -> String {
    test_box.git_bare(remote, &["rev-parse", &format!("refs/bay/changes/{id}")])
}

/// G1142 (a fleet ask, 2026-12-11: giving up a change its actor left took `bay start <CHANGE>
/// --adopt`, which made a view, then `bay abandon`): `bay abandon <CHANGE> --adopt --why`
/// takes the change over and gives it up in one step, as its new actor, with the reason in the
/// signed request. A view of it on this machine is taken over, and none is made where there is
/// none. The actor's `max_live_changes` refuses it nothing, as the change ends at once. A
/// change that already ended is given up by nothing, and `--adopt` names a change and a reason.
#[test]
fn bay_abandon_adopt_takes_over_and_gives_up_in_one_step() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files
        .iter_mut()
        .find(|(path, _)| path == ".bay/policy.toml")
        .unwrap()
        .1
        .push_str("\n[agent]\nmax_live_changes = 1\n");
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\ntakeover_s = 3600\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);

    // GIVEN two changes their actor opened a day ago and left: one with its view here, one
    // with its view in another clone
    let day_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 86_400;
    let date = format!("@{day_ago} +0000");
    let left = test_box.clone_of(&remote, "left");
    let open_left = |dir: &Path, intent: &str| -> Value {
        let (code, started) = result_json(
            test_box
                .bay(dir)
                .env("GIT_COMMITTER_DATE", &date)
                .env("GIT_AUTHOR_DATE", &date)
                .args(["start", intent, "--paths", "src/"]),
        );
        assert_eq!(code, 0, "{started}");
        started
    };
    let here = open_left(&repo, "CARD-HERE");
    let here_id = here["change"].as_str().unwrap().to_owned();
    let here_view = here["detail"]["view"].as_str().unwrap().to_owned();
    let elsewhere = open_left(&left, "CARD-ELSEWHERE");
    let elsewhere_id = elsewhere["change"].as_str().unwrap().to_owned();
    // AND an actor at its limit of one live change
    let (code, own) = result_json(
        test_box
            .bay(&repo)
            .env("BAY_ACTOR", "agent-b")
            .args(["start", "CARD-OWN", "--paths", "src/"]),
    );
    assert_eq!(code, 0, "{own}");

    // WHEN that actor gives up the change whose view is here
    let give_up = |id: &str, why: &str| {
        result_json(
            test_box
                .bay(&repo)
                .env("BAY_ACTOR", "agent-b")
                .args(["abandon", id, "--adopt", "--why", why]),
        )
    };
    let began = std::time::Instant::now();
    let (code, abandoned) = give_up(&here_id, "its actor left a day ago");

    // THEN it is theirs and given up in one step, the view here taken over
    assert_eq!(code, 0, "{abandoned}");
    assert!(
        began.elapsed() < std::time::Duration::from_secs(600),
        "the give-up watched the takeover window: {:?}",
        began.elapsed()
    );
    assert_abandoned(&test_box, &repo, &here_id, &abandoned);
    let detail = &abandoned["detail"];
    assert_eq!(detail["adopted_from"]["name"], "agent", "{abandoned}");
    assert_eq!(detail["view"], here_view.as_str(), "{abandoned}");
    assert_eq!(detail["view_adopted_from"], "agent", "{abandoned}");
    let request = detail["request"].as_str().unwrap();
    let text = test_box.git_bare(&remote, &["show", &format!("{request}:request.json")]);
    let request: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(request["actor"]["name"], "agent-b", "{text}");
    assert_eq!(request["why"], "its actor left a day ago", "{text}");
    let views = test_box.views_dir(&repo);
    assert_eq!(Path::new(&here_view), views.join(&here_id), "{abandoned}");
    assert!(views.join(&here_id).is_dir(), "the view here stays");

    // WHEN it gives up the change whose view is in the other clone
    let (code, abandoned) = give_up(&elsewhere_id, "its actor left a day ago");

    // THEN no view of it is made here
    assert_eq!(code, 0, "{abandoned}");
    assert_abandoned(&test_box, &repo, &elsewhere_id, &abandoned);
    assert!(abandoned["detail"]["view"].is_null(), "{abandoned}");
    assert_eq!(
        abandoned["detail"]["adopted_from"]["name"], "agent",
        "{abandoned}"
    );
    assert!(!views.join(&elsewhere_id).exists(), "a give-up made a view");

    // WHEN a change already given up is given up again
    let before = chain_head(&test_box, &remote, &here_id);
    let (code, again) = give_up(&here_id, "again");

    // THEN nothing is written
    assert_eq!(code, 0, "{again}");
    assert_eq!(again["detail"]["event"], "already_ended", "{again}");
    assert_eq!(again["say"], ENDED, "{again}");
    assert_eq!(chain_head(&test_box, &remote, &here_id), before);

    // AND --adopt with no reason is refused before anything is read
    let output = test_box
        .bay(&repo)
        .env("BAY_ACTOR", "agent-b")
        .args(["abandon", &here_id, "--adopt"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(chain_head(&test_box, &remote, &here_id), before);
}
