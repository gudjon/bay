//! G1399 (found 2026-12-30 by a review of G1397): the rare ways a view that is behind its change
//! still lost a text. A change that was cut and opened again linked none of the older drafts, so an
//! older view undid the newest one; a killed merge's text came back over the author's; and a
//! file Git ignores was written over by a rename, a new folder, or a large file of the newer draft.
//!
//! Guards to mutate: `src/behind.rs` `drafts`, `None` with no shared draft (the older view undoes the
//! newest one), `unshared`, no `held` (an edit taken back here goes), `src/merge.rs` `merge_unshared`, the
//! base as it is (a text the newest draft took out comes back), `merge_tree_by`, no `-z` (a name outside
//! ASCII is shown in no view); no `set_draft` (the killed merge's text is not known); `in_the_way`, no `--no-renames`, only
//! `file == path`, or no manifest paths (each has its case); `catch_up`, always fill from
//! `caught` (a manifest in conflict is a raw error), or all of it (the bytes put here go), or no `show_conflicts` (it is not in the view), and
//! none in `src/start.rs` `bring_in_trunk` (nor after a refresh); `src/start.rs` `resume`, no `retention_cut = false`
//! (a change opened again reads as cut); G1404: `unshared`, only `held`, or `src/repo.rs` `settle_chain`, no `view::held`
//! (each: a text taken back here returns), or
//! `Chain::joined_from`, never `linked_since_cut` (so for a change opened by `bay start`), or
//! `linked_since_cut`, no `retention_cut` (a state is given as a draft); `before_parting`, no `newer`
//! (a conflict where nobody here changed a thing); G1427: `src/status.rs` `settle_held`, no `view::held`
//! (the same, after a list read the end and then the cut); `src/change.rs` `is_cut`, only the mark (one an older bay
//! opened again shows a state as its draft); `src/publish.rs` `abandoned_keeps`, the head's draft (the
//! cut drops the newest one).
#![cfg(unix)]

use crate::g340_a_large_file_saved_never_enters_git::{
    STORE_PLUGIN, sha256_hex, trunk_with, video,
};
use crate::g1389_merge_from_takes_the_branchs_newer_commits::Machines;
use crate::g1397_a_plain_merge_never_undoes_a_newer_draft::{behind, on_main, view_of};
use crate::support::*;
use std::path::{Path, PathBuf};

#[test]
fn a_view_from_before_a_change_was_cut_and_opened_again_never_undoes_it() {
    // GIVEN a change whose newer draft came from another machine, abandoned there, and cut
    let team = Machines::new();
    team.test_box
        .commit_config(&team.first, "[retention]\nwindow_s = 0\n");
    team.push("pushed\n");
    let change = team.submit(&team.first);
    team.submit(&team.second);
    let on_second = |args: &[&str]| team.test_box.bay_ok(&team.second, args);
    on_second(&["start", &change]);
    team.edit(&team.second, &change, "edited there\n");
    on_second(&["merge", &change]);
    on_second(&["abandon", &change]);
    let runner = team.test_box.clone_of(&team.remote, "runner");
    let ran = team.test_box.bay_ok(&runner, &["runner", "run", "--once"]);
    assert!(ran.to_string().contains("retention_cut"), "{ran}");
    // AND opened again there, no longer a cut one, with one more edit
    on_second(&["start", &change]);
    let status = on_second(&["status", &change]);
    let shown = &status["detail"]["changes"][0];
    assert_ne!(shown["retention_cut"], true, "{status}");
    team.edit(&team.second, &change, "opened again\n");
    on_second(&["merge", &change]);

    // WHEN it is merged from the first machine, whose view holds the oldest draft
    let (_, refused) = merge(&team, &change);

    // THEN both texts are shown, and the resolved one merges
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let here = view_of(&team, &change).join("src/a.rs");
    let both = std::fs::read_to_string(&here).unwrap();
    assert!(both.contains("opened again"), "{both}");
    std::fs::write(&here, "opened again\n").unwrap();
    let (code, merged) = merge(&team, &change);
    assert_eq!(code, 0, "{merged}");
    assert_eq!(on_main(&team), "opened again", "{merged}");
}

fn merge(team: &Machines, change: &str) -> (i32, serde_json::Value) {
    let args = ["merge", change, "--wait"];
    result_json(team.test_box.bay(&team.first).args(args))
}

#[test]
fn a_killed_merges_draft_is_known_as_held_before_the_next_one_is_recorded() {
    // GIVEN a merge killed once this machine's chain held its request
    let team = Machines::new();
    team.push("pushed\n");
    let change = team.submit(&team.first);
    let journal = view_of(&team, &change).with_extension("journal");
    let draft = || {
        let text = std::fs::read_to_string(&journal).unwrap();
        let journal: serde_json::Value = serde_json::from_str(&text).unwrap();
        journal["draft"].as_str().unwrap().to_owned()
    };
    let first = draft();
    let killed = |text: &str| {
        team.edit(&team.first, &change, text);
        let mut bay = team.test_box.bay(&team.first);
        bay.args(["merge", &change]);
        bay.env("BAY_TEST_KILL_AT", "before-request-push");
        assert!(!bay.output().unwrap().status.success());
    };
    killed("edited\n");
    assert_eq!(draft(), first);

    // WHEN the text is put back, and that merge is killed too
    killed("pushed\n");

    // THEN the view is known to have held the first one's draft
    assert_ne!(draft(), first);
}

/// A newer draft from the second machine that `there` made in its view, and this machine's view,
/// in which `here` put files that Git ignores by `ignored`.
fn ignored_here(
    ignored: &str,
    there: impl Fn(&Path),
    here: impl Fn(&Path),
) -> (Machines, String, PathBuf) {
    let team = Machines::new();
    team.push("pushed\n");
    let change = team.submit(&team.first);
    team.submit(&team.second);
    let start = ["start", &change, "--paths", "src/", "large/"];
    let started = team.test_box.bay_ok(&team.second, &start);
    there(Path::new(started["detail"]["view"].as_str().unwrap()));
    team.submit(&team.second);
    let view = view_of(&team, &change);
    std::fs::write(team.first.join(".git/info/exclude"), ignored).unwrap();
    here(&view);
    (team, change, view)
}

fn refused_over(team: &Machines, change: &str, file: &str) {
    let (_, refused) = merge(team, change);
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let named = serde_json::json!([file]);
    assert_eq!(refused["detail"]["conflicts"], named, "{refused}");
}

#[test]
fn an_ignored_file_where_the_newer_draft_moves_one_to_is_kept() {
    let there = |view: &Path| {
        std::fs::rename(view.join("src/a.rs"), view.join("src/local.rs")).unwrap();
    };
    let here = |view: &Path| std::fs::write(view.join("src/local.rs"), "mine\n").unwrap();
    let (team, change, view) = ignored_here("local.rs\n", there, here);
    refused_over(&team, &change, "src/local.rs");
    let kept = std::fs::read_to_string(view.join("src/local.rs")).unwrap();
    assert_eq!(kept, "mine\n");
}

#[test]
fn an_ignored_file_where_the_newer_draft_has_a_folder_is_kept() {
    let there = |view: &Path| {
        std::fs::create_dir(view.join("src/local")).unwrap();
        std::fs::write(view.join("src/local/b.rs"), "there\n").unwrap();
    };
    let here = |view: &Path| std::fs::write(view.join("src/local"), "mine\n").unwrap();
    let (team, change, view) = ignored_here("/src/local\n", there, here);
    refused_over(&team, &change, "src/local");
    let kept = std::fs::read_to_string(view.join("src/local")).unwrap();
    assert_eq!(kept, "mine\n");
}

#[test]
fn an_ignored_file_elsewhere_is_in_nobodys_way() {
    let there = |view: &Path| std::fs::write(view.join("src/new.rs"), "there\n").unwrap();
    let here = |view: &Path| std::fs::write(view.join("src/local.rs"), "mine\n").unwrap();
    let (team, change, _) = ignored_here("local.rs\n", there, here);
    let (code, merged) = merge(&team, &change);
    assert_eq!(code, 0, "{merged}");
}

#[test]
fn a_file_in_conflict_with_a_name_outside_ascii_is_named_as_it_is() {
    let there = |view: &Path| std::fs::write(view.join("src/é.rs"), "there\n").unwrap();
    let here = |view: &Path| std::fs::write(view.join("src/é.rs"), "here\n").unwrap();
    let (team, change, _) = ignored_here("\n", there, here);
    refused_over(&team, &change, "src/é.rs");
}

/// Two machines on a repository that keeps large files outside Git, with one change both hold a
/// view of: the test box, the first clone, the change, and the two views.
fn large() -> (TestBox, PathBuf, String, PathBuf, PathBuf) {
    let mut files = check_files("true", &passing_result(1), 1, 60);
    let policy = files
        .iter_mut()
        .find(|(path, _)| path == ".bay/policy.toml");
    policy.unwrap().1.push_str("\n[limits]\nmax_file_mib = 1\n");
    let (test_box, first, remote) = trunk_with(STORE_PLUGIN, Some("offload"), &files);
    let second = test_box.clone_of(&remote, "second");
    let started = test_box.bay_ok(&first, &["start", "LARGE", "--paths", "src/", "large/"]);
    let change = started["change"].as_str().unwrap().to_owned();
    let here = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    let started = test_box.bay_ok(&second, &["start", &change]);
    let there = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::create_dir_all(here.join("large")).unwrap();
    std::fs::create_dir_all(there.join("large")).unwrap();
    std::fs::write(there.join("large/clip.mov"), video()).unwrap();
    let args = ["merge", &change];
    let (_, queued) = result_json(test_box.bay(&second).args(args));
    assert_eq!(queued["decision"], "queued", "{queued}");
    (test_box, first, change, here, there)
}

#[test]
fn an_ignored_file_where_the_newer_draft_has_a_large_one_is_kept() {
    let (test_box, first, change, here, _) = large();
    let exclude = first.join(".git/info/exclude");
    std::fs::write(exclude, "clip.mov\n").unwrap();
    std::fs::write(here.join("large/clip.mov"), "mine\n").unwrap();
    let args = ["merge", &change, "--wait"];
    let (_, refused) = result_json(test_box.bay(&first).args(args));
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let kept = std::fs::read_to_string(here.join("large/clip.mov")).unwrap();
    assert_eq!(kept, "mine\n");
}

#[test]
fn a_large_file_changed_on_both_machines_is_named_and_the_chosen_line_merges() {
    // GIVEN two machines that each put their own bytes at one large file's path
    let (test_box, first, change, here, _) = large();
    let mut mine = video();
    mine.extend(b"one frame more");
    std::fs::write(here.join("large/clip.mov"), &mine).unwrap();
    let merge = || result_json(test_box.bay(&first).args(["merge", &change, "--wait"]));

    // WHEN it is merged here, THEN the list of large files is named
    let (_, refused) = merge();
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let named = serde_json::json!([".bay-assets"]);
    assert_eq!(refused["detail"]["conflicts"], named, "{refused}");
    let stays = std::fs::read(here.join("large/clip.mov")).unwrap() == mine;
    assert!(stays, "the bytes put here are gone from the view");

    // AND with one line kept, it merges
    let list = here.join(".bay-assets");
    let text = std::fs::read_to_string(&list).unwrap();
    let line = text.lines().rfind(|line| line.starts_with("sha256:"));
    std::fs::write(&list, format!("{}\n", line.unwrap())).unwrap();
    let (code, merged) = merge();
    assert_eq!(code, 0, "{merged}");
}

#[test]
fn a_folder_the_newer_draft_made_a_file_is_no_ignored_file() {
    // GIVEN a draft with a folder, on both machines, that the newer one made a file
    let (team, change) = behind();
    let started = team
        .test_box
        .bay_ok(&team.first, &["start", &change, "--paths", "src/"]);
    let here = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::create_dir(here.join("src/part")).unwrap();
    std::fs::write(here.join("src/part/b.rs"), "folder\n").unwrap();
    team.submit(&team.first);
    let started = team.test_box.bay_ok(&team.second, &["start", &change]);
    let there = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::remove_dir_all(there.join("src/part")).unwrap();
    std::fs::write(there.join("src/part"), "file\n").unwrap();
    team.submit(&team.second);

    // WHEN the older view is merged, THEN the newer draft does
    let (code, merged) = merge(&team, &change);
    assert_eq!(code, 0, "{merged}");
    let on_main = ["show", "main:src/part"];
    assert_eq!(team.test_box.git_bare(&team.remote, &on_main), "file");
}

#[test]
fn a_large_file_changed_on_main_too_is_named_in_a_file_the_view_holds() {
    // GIVEN a change with a large file, and main with other bytes at its path
    let (test_box, first, change, _, there) = large();
    std::fs::create_dir_all(first.join("large")).unwrap();
    let mine: Vec<u8> = video().iter().map(|byte| byte ^ 1).collect();
    let line = format!(
        "sha256:{} {} large/clip.mov\n",
        sha256_hex(&mine),
        mine.len()
    );
    std::fs::write(first.join(".bay-assets"), line).unwrap();
    for args in [
        &["add", ".bay-assets"][..],
        &["commit", "-q", "-m", "main moves"],
        &["push", "-q", "origin", "main"],
    ] {
        test_box.git_ok(&first, args);
    }

    // WHEN the change is brought onto main
    let (_, refused) = result_json(test_box.bay(&there).args(["start", &change]));

    // THEN the list of large files is named, and the view holds it
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let named = serde_json::json!([".bay-assets"]);
    assert_eq!(refused["detail"]["conflicts"], named, "{refused}");
    let list = std::fs::read_to_string(there.join(".bay-assets")).unwrap();
    assert!(list.contains("<<<<<<<"), "{list}");
}

/// A change cut and opened again on the second machine, whose newest draft `there` made there, after
/// the first machine's view `here` submitted what it then held.
fn cut_and_opened_again(
    here: impl Fn(&Path),
    there: impl Fn(&Path),
) -> (Machines, String, PathBuf) {
    cut_and_opened_again_after(
        here,
        (|_: &Machines, _: &str, _: &Path| (), Seen::Nothing),
        there,
    )
}

/// [`cut_and_opened_again`], where the first machine does `alone` before the cut, and
/// reaches nobody. It reads the change when `seen` says.
fn cut_and_opened_again_after(
    here: impl Fn(&Path),
    (alone, seen): (impl Fn(&Machines, &str, &Path), Seen),
    there: impl Fn(&Path),
) -> (Machines, String, PathBuf) {
    let team = Machines::new();
    // Files that take both sides' lines: with no known common text, a conflict is still named.
    std::fs::write(team.first.join(".gitattributes"), "*.rs merge=union\n").unwrap();
    for args in [
        &["add", ".gitattributes"][..],
        &["commit", "-q", "-m", "attributes"],
        &["push", "-q", "origin", "main"],
    ] {
        team.test_box.git_ok(&team.first, args);
    }
    team.test_box
        .commit_config(&team.first, "[retention]\nwindow_s = 0\n");
    team.push("pushed\n");
    let change = team.submit(&team.first);
    let started = team
        .test_box
        .bay_ok(&team.first, &["start", &change, "--paths", "src/"]);
    let first = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    here(&first);
    team.submit(&team.first);
    alone(&team, &change, &first);
    team.submit(&team.second);
    cut_there(&team, &change, seen, there);
    (team, change, first)
}

/// What the first machine reads of what the second one does.
#[derive(Clone, Copy, PartialEq)]
enum Seen {
    Nothing,
    Draft,
    Cut,
    /// Its end, and then its cut, each in a list of every change.
    EndThenCut,
}

/// The second machine's draft of `change`, its end there and its cut, and `there` in it opened again.
fn cut_there(team: &Machines, change: &str, seen: Seen, there: impl Fn(&Path)) {
    let on_second = |args: &[&str]| team.test_box.bay_ok(&team.second, args);
    // A draft between the two, the one the cut keeps.
    let started = on_second(&["start", change]);
    let view = Path::new(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/between.rs"), "between\n").unwrap();
    on_second(&["merge", change]);
    if seen == Seen::Draft {
        team.test_box.bay_ok(&team.first, &["status", change]);
    }
    on_second(&["abandon", change]);
    if seen == Seen::EndThenCut {
        team.test_box.bay_ok(&team.first, &["status"]);
    }
    let runner = team.test_box.clone_of(&team.remote, "runner");
    let ran = team.test_box.bay_ok(&runner, &["runner", "run", "--once"]);
    assert!(ran.to_string().contains("retention_cut"), "{ran}");
    if seen == Seen::Cut {
        team.test_box.bay_ok(&team.first, &["status", change]);
    }
    if seen == Seen::EndThenCut {
        team.test_box.bay_ok(&team.first, &["status"]);
    }
    let started = on_second(&["start", change]);
    there(Path::new(started["detail"]["view"].as_str().unwrap()));
    on_second(&["merge", change]);
}

#[test]
fn a_text_the_newer_draft_took_out_never_comes_back_with_no_word() {
    // GIVEN an older view with a file more and a new text, which the newer draft took out again
    let here = |view: &Path| {
        std::fs::write(view.join("src/a.rs"), "first text\n").unwrap();
        std::fs::write(view.join("src/more.rs"), "more\n").unwrap();
    };
    let there = |view: &Path| {
        std::fs::write(view.join("src/a.rs"), "main\n").unwrap();
        std::fs::remove_file(view.join("src/more.rs")).unwrap();
        std::fs::write(view.join("src/new.rs"), "new\n").unwrap();
    };
    let (team, change, view) = cut_and_opened_again(here, there);

    // WHEN the older view is merged, THEN both files are named, and the new one is there
    let (_, refused) = merge(&team, &change);
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let named = serde_json::json!(["src/a.rs", "src/more.rs"]);
    assert_eq!(refused["detail"]["conflicts"], named, "{refused}");
    assert_eq!(
        std::fs::read_to_string(view.join("src/new.rs")).unwrap(),
        "new\n"
    );
}

#[test]
fn an_edit_taken_back_in_an_older_view_is_named_too() {
    // GIVEN an older view whose submitted edit was put back to main's text since
    let here = |view: &Path| std::fs::write(view.join("src/a.rs"), "first text\n").unwrap();
    let there = |view: &Path| std::fs::write(view.join("src/a.rs"), "newer\n").unwrap();
    let (team, change, view) = cut_and_opened_again(here, there);
    std::fs::write(view.join("src/a.rs"), "main\n").unwrap();
    let (_, refused) = merge(&team, &change);
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let both = std::fs::read_to_string(view.join("src/a.rs")).unwrap();
    assert!(both.contains("main") && both.contains("newer"), "{both}");
}

#[test]
fn a_file_only_main_changed_since_is_in_no_conflict() {
    // GIVEN a change opened again on a newer main, and a view that stands on the older one
    let here = |view: &Path| std::fs::write(view.join("src/a.rs"), "first text\n").unwrap();
    let there = |view: &Path| std::fs::write(view.join("src/new.rs"), "new\n").unwrap();
    let (team, change, view) = cut_and_opened_again(here, there);
    team.test_box
        .git_ok(&team.first, &["pull", "-q", "--ff-only", "origin", "main"]);
    team.push_main("main moved\n");
    let on_second = |args: &[&str]| team.test_box.bay_ok(&team.second, args);
    on_second(&["start", &change]);
    team.edit(&team.second, &change, "newer\n");
    on_second(&["merge", &change]);

    // WHEN the older view is merged, THEN only the file both changed is named
    let (_, refused) = merge(&team, &change);
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let named = serde_json::json!(["src/a.rs"]);
    assert_eq!(refused["detail"]["conflicts"], named, "{refused}");
    let moved = std::fs::read_to_string(view.join("src/b.rs")).unwrap();
    assert_eq!(moved, "main moved\n");
}

#[test]
fn a_file_one_side_emptied_is_named_too() {
    // G1402: Git merges two files with no common one as from an empty file, so the empty side read
    // as unchanged. GIVEN a file emptied here or there, and text in it on the other side
    for (here, there) in [("", "newer\n"), ("first text\n", "")] {
        let put = |text: &'static str| {
            move |view: &Path| std::fs::write(view.join("src/a.rs"), text).unwrap()
        };
        let there = |view: &Path| {
            put(there)(view);
            std::fs::write(view.join("src/new.rs"), "new\n").unwrap();
        };

        // WHEN the older view is merged, THEN the file is named
        let (team, change, _) = cut_and_opened_again(put(here), there);
        refused_over(&team, &change, "src/a.rs");
    }
}

#[test]
fn a_file_mode_the_newer_draft_took_back_is_named_too() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: PathBuf, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let here = |view: &Path| mode(view.join("src/a.rs"), 0o755);
    let there = |view: &Path| {
        mode(view.join("src/a.rs"), 0o644);
        std::fs::write(view.join("src/new.rs"), "new\n").unwrap();
    };
    let (team, change, _) = cut_and_opened_again(here, there);
    refused_over(&team, &change, "src/a.rs");
}

/// The state of `change` that this machine's chain has after `edit` of its record, linked to `draft`,
/// as an older bay wrote one. Gives the chain's head.
fn written_by_an_older_bay(
    team: &Machines,
    change: &str,
    draft: &str,
    edit: impl Fn(&mut bay::change::ChangeRecord),
) -> String {
    let git = bay::git::Git::new(&team.first);
    let chain = bay::change::Chain::new(&git);
    let head = chain.head(change).unwrap().unwrap();
    let mut record = chain.record_at(&head).unwrap();
    edit(&mut record);
    chain.append(&head, &record, draft, "older").unwrap()
}

#[test]
fn a_change_an_older_bay_opened_again_after_a_cut_shows_its_drafts() {
    let (team, change) = behind();
    team.test_box.bay_ok(&team.first, &["status", &change]);
    let git = bay::git::Git::new(&team.first);
    let chain = bay::change::Chain::new(&git);
    let newest = chain.joined(&change).unwrap()[0].clone();
    // GIVEN a state that kept the mark of a cut, with a state before it
    written_by_an_older_bay(&team, &change, &newest, |record| {
        record.retention_cut = true;
    });

    // THEN its draft is the change's newest, not the state before it
    assert_eq!(chain.latest_draft(&change).unwrap(), newest);
    assert_eq!(chain.joined(&change).unwrap()[0], newest);
}

#[test]
fn a_cut_keeps_the_newest_draft_not_the_one_the_last_state_links() {
    // GIVEN an abandoned change whose last state links an older draft again
    let (team, change) = behind();
    team.test_box
        .commit_config(&team.first, "[retention]\nwindow_s = 0\n");
    team.test_box.bay_ok(&team.first, &["status", &change]);
    let git = bay::git::Git::new(&team.first);
    let chain = bay::change::Chain::new(&git);
    let drafts = chain.joined(&change).unwrap();
    let oldest = drafts.last().unwrap();
    assert_ne!(*oldest, drafts[0]);
    written_by_an_older_bay(&team, &change, oldest, |record| {
        record.state = bay::change::ChangeState::Abandoned;
        for op in &mut record.operations {
            op.state = bay::change::OpState::Superseded;
        }
    });
    let name = bay::change::change_ref(&change);
    team.test_box
        .git_ok(&team.first, &["push", "-q", "origin", &name]);

    // WHEN a runner cuts it
    let runner = team.test_box.clone_of(&team.remote, "runner");
    let ran = team.test_box.bay_ok(&runner, &["runner", "run", "--once"]);
    assert!(ran.to_string().contains("retention_cut"), "{ran}");

    // THEN the cut holds the newest draft
    let git = bay::git::Git::new(&runner);
    let chain = bay::change::Chain::new(&git);
    assert_eq!(chain.latest_draft(&change).unwrap(), drafts[0]);
}

#[test]
fn an_edit_taken_back_before_the_cut_never_comes_back_with_no_word() {
    // GIVEN a submitted edit that was put back to main's text here, in a draft that reached nobody
    let here = |view: &Path| std::fs::write(view.join("src/a.rs"), "first text\n").unwrap();
    let alone = |team: &Machines, change: &str, view: &Path| {
        std::fs::write(view.join("src/a.rs"), "main\n").unwrap();
        merge_alone(team, change);
    };
    let there = |view: &Path| std::fs::write(view.join("src/new.rs"), "new\n").unwrap();
    for seen in [Seen::Nothing, Seen::Cut] {
        let (team, change, _) = cut_and_opened_again_after(here, (alone, seen), there);

        // WHEN the older view is merged, THEN the older text is shown, not taken
        refused_over(&team, &change, "src/a.rs");
    }
}

#[test]
fn an_older_text_of_a_change_opened_here_never_comes_back_after_a_cut() {
    // GIVEN a change opened on main itself, whose edit was put back to main's text here, in a draft
    // that reached nobody, or by the newer draft
    let put = |text: &'static str| {
        move |view: &Path| std::fs::write(view.join("src/a.rs"), text).unwrap()
    };
    for (alone, seen) in [
        (true, Seen::Nothing),
        (true, Seen::Cut),
        (false, Seen::Nothing),
        (false, Seen::Cut),
    ] {
        let team = Machines::new();
        team.test_box
            .commit_config(&team.first, "[retention]\nwindow_s = 0\n");
        let on_first = |args: &[&str]| team.test_box.bay_ok(&team.first, args);
        let started = on_first(&["start", "OPENED", "--paths", "src/"]);
        let change = started["change"].as_str().unwrap().to_owned();
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        put("first text\n")(&view);
        on_first(&["merge", &change]);
        if alone {
            put("main\n")(&view);
            merge_alone(&team, &change);
        }
        cut_there(&team, &change, seen, |view| {
            std::fs::write(view.join("src/new.rs"), "new\n").unwrap();
            if !alone {
                put("main\n")(view);
            }
        });

        // THEN its chain gives only drafts: no request, and no commit of main
        let git = bay::git::Git::new(&team.second);
        let joined = bay::change::Chain::new(&git).joined(&change).unwrap();
        for draft in &joined {
            let files = team
                .test_box
                .git_bare(&team.remote, &["ls-tree", "-r", "--name-only", draft]);
            assert!(files.contains("src/between.rs"), "{draft} of {joined:?}");
        }

        // AND when the older view is merged, the file is named
        refused_over(&team, &change, "src/a.rs");
    }
}

/// A merge from the first machine while it reaches nobody.
fn merge_alone(team: &Machines, change: &str) {
    let away = team.remote.with_extension("away");
    std::fs::rename(&team.remote, &away).unwrap();
    let (code, offline) = merge(team, change);
    std::fs::rename(&away, &team.remote).unwrap();
    assert_eq!(offline["waiting_for"], "remote", "{code} {offline}");
}

#[test]
fn a_view_with_no_edit_since_a_draft_the_cut_one_came_after_is_in_no_conflict() {
    // GIVEN a view with no edit since its draft, and a chain read here that says the draft the cut
    // kept came after that one
    let here = |view: &Path| std::fs::write(view.join("src/a.rs"), "first text\n").unwrap();
    let there = |view: &Path| std::fs::write(view.join("src/a.rs"), "newer\n").unwrap();
    let nobody = |_: &Machines, _: &str, _: &Path| ();
    for seen in [Seen::Draft, Seen::EndThenCut] {
        let (team, change, _) = cut_and_opened_again_after(here, (nobody, seen), there);
        let (code, merged) = merge(&team, &change);
        assert_eq!(code, 0, "{merged}");
        assert_eq!(on_main(&team), "newer", "{merged}");
    }
}

#[test]
fn a_first_state_that_cannot_be_read_is_no_cut() {
    // GIVEN a chain of two drafts whose first state holds a record nobody can read
    let team = Machines::new();
    team.push("pushed\n");
    let change = team.submit(&team.first);
    let git = bay::git::Git::new(&team.first);
    let chain = bay::change::Chain::new(&git);
    let head = chain.head(&change).unwrap().unwrap();
    let draft = chain.newest_draft(&change).unwrap();
    let blob = git
        .run_with(&["hash-object", "-w", "--stdin"], &[], Some(b"{"))
        .unwrap();
    let entry = format!("100644 blob {blob}\tchange.json\n");
    let bad = git
        .run_with(&["mktree"], &[], Some(entry.as_bytes()))
        .unwrap();
    let commit = |tree: &str, parents: &[&str]| {
        let mut args = vec!["commit-tree", tree, "-m", "state"];
        for parent in parents {
            args.extend(["-p", parent]);
        }
        git.run(&args).unwrap()
    };
    let newer = commit(&format!("{draft}^{{tree}}"), &[&draft]);
    let first = commit(&bad, &[&draft]);
    let last = commit(&format!("{head}^{{tree}}"), &[&first, &newer]);

    // THEN its drafts are given, never a state in their place
    assert_eq!(chain.joined_from(&last).unwrap(), [newer, draft]);
}
