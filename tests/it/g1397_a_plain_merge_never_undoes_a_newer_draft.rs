//! G1397 (found 2026-12-30: one author's two machines held a view of one change; an edit submitted
//! on one was undone by a plain `bay merge` or `bay start` on the other, with no word): a view that
//! is behind its change takes the newer draft in before anything of it is submitted.
//!
//! Guards to mutate: `src/publish.rs` `submit_land`, no `catch_up` (a merge undoes the newer
//! draft); `src/start.rs` `resume`, no `catch_up` (a start does), `checkpoint_here`, no look at
//! `behind::drafts` (the session's end does); `src/behind.rs` `catch_up`, `set_draft` left out (a
//! resolved conflict conflicts again), no look for ignored files in the way (one is written over);
//! `src/change.rs` `newest_draft`, the head's draft (a mend is lost once a refusal is recorded
//! after it); `submit`, no `set_next` (a killed merge's text cannot be put back).
use crate::g1389_merge_from_takes_the_branchs_newer_commits::Machines;
use crate::support::*;

pub(crate) fn behind() -> (Machines, String) {
    let team = Machines::new();
    team.push("pushed\n");
    let change = team.submit(&team.first);
    team.submit(&team.second);
    team.test_box.bay_ok(&team.second, &["start", &change]);
    team.edit(&team.second, &change, "edited there\n");
    team.submit(&team.second);
    (team, change)
}

pub(crate) fn on_main(team: &Machines) -> String {
    team.test_box
        .git_bare(&team.remote, &["show", "main:src/a.rs"])
}

pub(crate) fn view_of(team: &Machines, change: &str) -> std::path::PathBuf {
    let status = team.test_box.bay_ok(&team.first, &["status", change]);
    let view = status["detail"]["leftovers"][0]["view"].as_str();
    view.unwrap_or_else(|| panic!("{status}")).into()
}

#[test]
fn a_merge_from_an_unedited_view_that_is_behind_merges_the_newest_draft() {
    // GIVEN a change edited and submitted on another machine, and this one's view as it was
    let (team, change) = behind();

    // WHEN it is merged here
    // THEN the newest draft merges
    let (code, merged) = result_json(
        team.test_box
            .bay(&team.first)
            .args(["merge", &change, "--wait"]),
    );
    assert_eq!(code, 0, "{merged}");
    assert_eq!(on_main(&team), "edited there", "{merged}");
}

#[test]
fn a_start_then_a_merge_from_a_view_that_is_behind_merges_the_newest_draft() {
    let (team, change) = behind();
    let started = team.test_box.bay_ok(&team.first, &["start", &change]);
    let (code, merged) = result_json(
        team.test_box
            .bay(&team.first)
            .args(["merge", &change, "--wait"]),
    );
    assert_eq!(code, 0, "{merged}");
    assert_eq!(on_main(&team), "edited there", "{started} {merged}");
}

#[test]
fn a_checkpoint_of_a_view_that_is_behind_records_nothing() {
    let (team, change) = behind();
    let view = view_of(&team, &change);
    std::fs::write(view.join("src/a.rs"), "edited here\n").unwrap();
    let chain = format!("refs/bay/changes/{change}");
    let fetch = ["fetch", "-q", "origin", &format!("{chain}:{chain}")];
    team.test_box.git_ok(&team.first, &fetch);

    // WHEN the session's end checkpoints the view
    let answer = team
        .test_box
        .bay_ok(&team.first, &["live", "checkpoint", &change]);

    // THEN the older files are no draft, and the view keeps the edit
    assert_eq!(answer["detail"]["checkpointed"], false, "{answer}");
    let text = std::fs::read_to_string(view.join("src/a.rs")).unwrap();
    assert_eq!(text, "edited here\n");
}

#[test]
fn an_edit_checkpointed_before_the_newer_draft_was_seen_merges_with_it() {
    let (team, change) = behind();
    let view = view_of(&team, &change);
    std::fs::write(view.join("src/c.rs"), "added here\n").unwrap();

    // GIVEN a session's end that checkpointed the view, with the newer draft not fetched
    let chain = format!("refs/bay/changes/{change}");
    let git = |args: &[&str]| team.test_box.git_ok(&team.first, args);
    git(&["update-ref", &chain, &format!("{chain}^1")]);
    let answer = team
        .test_box
        .bay_ok(&team.first, &["live", "checkpoint", &change]);
    assert_eq!(answer["detail"]["checkpointed"], true, "{answer}");
    assert_eq!(answer["detail"]["pushed"], false, "{answer}");

    // WHEN the change is merged here
    let args = ["merge", &change, "--wait"];
    let (code, merged) = result_json(team.test_box.bay(&team.first).args(args));

    // THEN both edits merge
    assert_eq!(code, 0, "{merged}");
    assert_eq!(on_main(&team), "edited there", "{merged}");
    let added = &["show", "main:src/c.rs"];
    assert_eq!(team.test_box.git_bare(&team.remote, added), "added here");
}

#[test]
fn edits_of_different_lines_on_both_machines_both_merge() {
    let (team, change) = behind();
    let view = view_of(&team, &change);
    std::fs::write(view.join("src/c.rs"), "added here\n").unwrap();
    let (code, merged) = result_json(
        team.test_box
            .bay(&team.first)
            .args(["merge", &change, "--wait"]),
    );
    assert_eq!(code, 0, "{merged}");
    assert_eq!(on_main(&team), "edited there", "{merged}");
    let added = &["show", "main:src/c.rs"];
    assert_eq!(team.test_box.git_bare(&team.remote, added), "added here");
}

#[test]
fn edits_of_the_same_line_on_both_machines_are_named_and_the_resolved_text_merges() {
    let (team, change) = behind();
    let view = view_of(&team, &change);
    std::fs::write(view.join("src/a.rs"), "edited here\n").unwrap();
    let merge = || {
        result_json(
            team.test_box
                .bay(&team.first)
                .args(["merge", &change, "--wait"]),
        )
    };

    // WHEN it is merged here
    let (_, refused) = merge();

    // THEN the file is named, and the view holds both texts
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    assert_eq!(
        refused["detail"]["conflicts"],
        serde_json::json!(["src/a.rs"])
    );
    let both = std::fs::read_to_string(view.join("src/a.rs")).unwrap();
    assert!(
        both.contains("edited here") && both.contains("edited there"),
        "{both}"
    );

    // AND a merge that still holds the markers is refused, and the resolved text merges
    let (_, marked) = merge();
    assert_eq!(marked["decision"], "blocked", "{marked}");
    std::fs::write(view.join("src/a.rs"), "edited here and there\n").unwrap();
    let (code, merged) = merge();
    assert_eq!(code, 0, "{merged}");
    assert_eq!(on_main(&team), "edited here and there");
}

/// A change whose first submit a runner refuses only after the author's mend was checkpointed: the
/// runner's record links the refused draft again, after the mend. Returns the machines, the change
/// and the author's view, which still holds the mend.
pub(crate) fn refused_after_a_checkpoint() -> (Machines, String, std::path::PathBuf) {
    let failed = passing_result(1).replace("pass", "product_failure");
    let team = Machines::checked_by(&format!(
        "if grep -q broken src/a.rs; then\n{failed}\nexit 0\nfi"
    ));
    team.push("broken\n");
    let change = team.submit(&team.first);
    let view = view_of(&team, &change);
    std::fs::write(view.join("src/a.rs"), "mended\n").unwrap();
    let saved = team
        .test_box
        .bay_ok(&team.first, &["live", "checkpoint", &change]);
    assert_eq!(saved["detail"]["pushed"], true, "{saved}");
    let git = |args: &[&str]| team.test_box.git_bare(&team.remote, args);
    let chain = format!("refs/bay/changes/{change}");
    assert_eq!(git(&["show", &format!("{chain}^2:src/a.rs")]), "mended");
    let runner = team.test_box.clone_of(&team.remote, "runner");
    let name = ["config", "bay.producerName", "runner"];
    team.test_box.git_ok(&runner, &name);
    result_json(team.test_box.bay(&runner).args(["runner", "run", "--once"]));
    // The runner's record names the draft it judged, so the head no longer shows the mend.
    assert_eq!(git(&["show", &format!("{chain}^2:src/a.rs")]), "broken");
    (team, change, view)
}

#[test]
fn a_mend_checkpointed_before_the_refusal_was_recorded_is_kept_and_merges() {
    // GIVEN a mend the session's end saved, and then the refusal of the draft before it
    // WHEN the author goes on: a start, a merge, or a merge of the branch
    for steps in [
        &[&["merge", "<change>", "--wait"][..]][..],
        &[
            &["start", "<change>"][..],
            &["merge", "<change>", "--wait"][..],
        ][..],
        &[&["merge", "--from", "origin/outside", "--wait"][..]][..],
    ] {
        let (team, change, view) = refused_after_a_checkpoint();
        let mut last = serde_json::Value::Null;
        for step in steps {
            let args = step.iter().map(|arg| arg.replace("<change>", &change));
            last = result_json(team.test_box.bay(&team.first).args(args)).1;
        }

        // THEN the mend merges
        assert_eq!(on_main(&team), "mended", "{steps:?} {last}");
        drop(view);
    }
}

#[test]
fn a_mend_saved_on_a_gone_machine_is_in_the_view_another_one_makes() {
    // GIVEN a mend the session's end saved, and then the refusal of the draft before it
    let (team, change, _) = refused_after_a_checkpoint();

    // WHEN the author picks the change up on another machine
    let started = team.test_box.bay_ok(&team.second, &["start", &change]);

    // THEN its view holds the mend
    let view = std::path::Path::new(started["detail"]["view"].as_str().unwrap());
    let text = std::fs::read_to_string(view.join("src/a.rs")).unwrap();
    assert_eq!(text, "mended\n", "{started}");
}

#[test]
fn a_binary_file_changed_on_both_machines_keeps_both_versions() {
    // GIVEN a file with no lines, changed on both machines
    let team = Machines::new();
    team.push("pushed\n");
    let change = team.submit(&team.first);
    team.submit(&team.second);
    team.edit(&team.second, &change, "there\0\n");
    team.submit(&team.second);
    team.edit(&team.first, &change, "here\0\n");

    // WHEN it is merged here
    let args = ["merge", &change, "--wait"];
    let (_, refused) = result_json(team.test_box.bay(&team.first).args(args));

    // THEN the refusal names the commit that keeps this machine's version
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let mine = refused["detail"]["mine"].as_str().unwrap();
    let kept = team
        .test_box
        .git(&team.first)
        .args(["show", &format!("{mine}:src/a.rs")])
        .output()
        .unwrap();
    assert_eq!(kept.stdout, b"here\0\n", "{refused}");
}

#[test]
fn a_text_put_back_after_a_killed_merge_merges() {
    // GIVEN a merge killed once this machine's chain held its request, before its push
    let team = Machines::new();
    team.push("pushed\n");
    let change = team.submit(&team.first);
    team.edit(&team.first, &change, "edited\n");
    let killed = team
        .test_box
        .bay(&team.first)
        .args(["merge", &change])
        .env("BAY_TEST_KILL_AT", "before-request-push")
        .output()
        .unwrap();
    assert!(!killed.status.success(), "{killed:?}");

    // WHEN the author puts the text before that edit back, and merges
    team.edit(&team.first, &change, "pushed\n");
    let args = ["merge", &change, "--wait"];
    let (code, merged) = result_json(team.test_box.bay(&team.first).args(args));

    // THEN that text merges
    assert_eq!(code, 0, "{merged}");
    assert_eq!(on_main(&team), "pushed", "{merged}");
}

#[test]
fn an_ignored_file_in_the_way_of_the_newer_draft_is_never_written_over() {
    // GIVEN an ignored file in this machine's view, and a newer draft that adds one of its name
    let team = Machines::new();
    team.push("pushed\n");
    let change = team.submit(&team.first);
    team.submit(&team.second);
    let start = ["start", &change, "--paths", "src/local.rs"];
    let started = team.test_box.bay_ok(&team.second, &start);
    let there = std::path::Path::new(started["detail"]["view"].as_str().unwrap());
    std::fs::write(there.join("src/local.rs"), "there\n").unwrap();
    team.submit(&team.second);
    let here = view_of(&team, &change).join("src/local.rs");
    let ignored = team.first.join(".git/info/exclude");
    std::fs::write(ignored, "local.rs\n").unwrap();
    std::fs::write(&here, "mine\n").unwrap();

    // WHEN the change is merged here
    let args = ["merge", &change, "--wait"];
    let (_, refused) = result_json(team.test_box.bay(&team.first).args(args));

    // THEN the file is named, and kept
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let named = serde_json::json!(["src/local.rs"]);
    assert_eq!(refused["detail"]["conflicts"], named, "{refused}");
    assert_eq!(std::fs::read_to_string(&here).unwrap(), "mine\n");
}
