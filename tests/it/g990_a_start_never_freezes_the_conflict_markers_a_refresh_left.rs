//! G990 (BACKLOG 408, a fleet finding 2026-11-29). A start never freezes the conflict markers a
//! refresh left.
//!
//! A refresh that conflicts moves the view onto main with the markers in the listed paths (G440).
//! The next `bay start <change>`, before the markers were resolved, froze the view into a
//! checkpoint, pushed it and answered ok ("your edits so far were kept"), so a draft with the
//! markers stood in the chain and the agent read the change as ready. Now that start is the
//! `MERGE_CONFLICT` refusal with the paths, and nothing is frozen; the hook's checkpoint
//! leaves the chain as it is and names the paths.
//!
//! The guard to mutate: in `src/start.rs` `checkpoint_view`, drop the `Checkpoint::Marked`
//! return (the second start answers ok and the chain holds the markers).

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::{TestBox, check_files, passing_result, result_json};

/// The commits the chain of change `id` reaches in `dir` whose `path` holds a conflict marker.
fn marked_in_chain(test_box: &TestBox, dir: &Path, id: &str, path: &str) -> Vec<String> {
    let chain = format!("refs/bay/changes/{id}");
    test_box
        .git_ok(dir, &["rev-list", &chain])
        .lines()
        .filter(|commit| {
            let shown = test_box
                .git(dir)
                .args(["show", &format!("{commit}:{path}")])
                .output()
                .unwrap();
            String::from_utf8_lossy(&shown.stdout).contains("<<<<<<<")
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_start_on_unresolved_markers_is_refused_and_freezes_nothing() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(
        &repo,
        &[("tests/list.txt", "a\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    // Two changes append a line in the same place; the second one lands first.
    let mine = test_box.bay_ok(&repo, &["start", "CARD-1", "--paths", "tests/"]);
    let id = mine["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(mine["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("tests/list.txt"), "a\nmine\n").unwrap();
    let theirs = test_box.bay_ok(&repo, &["start", "CARD-2", "--paths", "tests/"]);
    let their_view = PathBuf::from(theirs["detail"]["view"].as_str().unwrap());
    std::fs::write(their_view.join("tests/list.txt"), "a\ntheirs\n").unwrap();
    let (code, landed) = result_json(test_box.bay(&their_view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    // GIVEN a refresh that conflicted, so the view is on main with the markers (G440)
    let (code, refused) = result_json(test_box.bay(&repo).args(["start", &id]));
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "MERGE_CONFLICT", "{refused}");
    let chain = format!("refs/bay/changes/{id}");
    let local = test_box.git_ok(&repo, &["rev-parse", &chain]);

    // WHEN the change is started again before the markers are resolved
    let (code, again) = result_json(test_box.bay(&repo).args(["start", &id]));

    // THEN it is refused with the path, and the chain holds no draft with the markers
    assert_eq!(code, 10, "{again}");
    assert_eq!(again["reason"], "MERGE_CONFLICT", "{again}");
    assert_eq!(again["detail"]["conflicts"][0], "tests/list.txt", "{again}");
    assert_eq!(test_box.git_ok(&repo, &["rev-parse", &chain]), local);
    assert_eq!(
        marked_in_chain(&test_box, &repo, &id, "tests/list.txt"),
        Vec::<String>::new()
    );
    assert!(
        std::fs::read_to_string(view.join("tests/list.txt"))
            .unwrap()
            .contains("<<<<<<<"),
        "the view keeps the markers for the repair"
    );

    // AND the hook's checkpoint leaves the chain as it is and names the path
    let (code, hooked) = result_json(test_box.bay(&repo).args(["live", "checkpoint", &id]));
    assert_eq!(code, 0, "{hooked}");
    assert_eq!(hooked["detail"]["checkpointed"], false, "{hooked}");
    assert_eq!(
        hooked["detail"]["conflicts"][0], "tests/list.txt",
        "{hooked}"
    );
    assert_eq!(test_box.git_ok(&repo, &["rev-parse", &chain]), local);

    // AND once the repair is made in the view, the start keeps it and the change lands
    std::fs::write(view.join("tests/list.txt"), "a\ntheirs\nmine\n").unwrap();
    let (code, kept) = result_json(test_box.bay(&repo).args(["start", &id]));
    assert_eq!(code, 0, "{kept}");
    assert_eq!(kept["detail"]["checkpointed"], true, "{kept}");
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    assert_eq!(
        test_box.git_bare(&remote, &["show", "main:tests/list.txt"]),
        "a\ntheirs\nmine",
        "git_bare trims its output"
    );
}
