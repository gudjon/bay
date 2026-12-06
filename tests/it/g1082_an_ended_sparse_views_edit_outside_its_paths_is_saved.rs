//! G1082 (BACKLOG 513, a fleet finding, 2026-12-06: the view of an abandoned change stayed 23
//! days after its end). The view was sparse, and its one edit was to a file outside its sparse
//! paths. Cleanup's save stages the view's files through an index of bay's own, and `add`
//! without `--sparse` left that file out, so the save's read-back found it differing and the
//! save failed each day. The file is now staged: the edit is saved and the view goes.
//!
//! Guard to mutate: `src/view.rs` `save_tree`: drop `--sparse`, and the view stays unsaved.

use std::path::{Path, PathBuf};

use crate::support;

use support::{TestBox, check_files, passing_result};

fn seeded(test_box: &TestBox) -> PathBuf {
    let repo = test_box.repo_any("repo");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[retention]\nwindow_s = 0\n".to_owned(),
    ));
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n"), ("docs/b.md", "b\n")],
        &files,
    );
    repo
}

/// The commit `refs/bay/view-kept/<id>` names in `repo`, if any.
fn kept(test_box: &TestBox, repo: &Path, id: &str) -> Option<String> {
    let out = test_box
        .git(repo)
        .args([
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/bay/view-kept/{id}"),
        ])
        .output()
        .unwrap();
    let kept = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!kept.is_empty()).then_some(kept)
}

#[test]
fn an_ended_sparse_views_edit_outside_its_paths_is_saved_then_the_view_goes() {
    let test_box = TestBox::new();
    let repo = seeded(&test_box);
    let started = test_box.bay_ok(&repo, &["start", "CARD-1", "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    assert!(!view.join("docs/b.md").exists(), "the view is not sparse");
    test_box.bay_ok(&repo, &["abandon", &id, "--why", "not needed"]);

    // GIVEN the abandoned change's view, which checks out src/ only, holds an edit to docs/b.md
    std::fs::create_dir_all(view.join("docs")).unwrap();
    std::fs::write(view.join("docs/b.md"), "edited\n").unwrap();
    let status = test_box.git_ok(&view, &["status", "--porcelain"]);
    assert_eq!(status.trim(), "M docs/b.md");

    // WHEN the next change starts, which releases views of ended changes
    let _ = test_box.bay_ok(&repo, &["start", "CARD-NEXT", "--paths", "src/"]);

    // THEN the edit is kept by a ref of bay's, and the view is gone
    let saved = kept(&test_box, &repo, &id).unwrap_or_else(|| panic!("no save of {id}"));
    let edited = test_box.git_ok(&repo, &["show", &format!("{saved}:docs/b.md")]);
    assert_eq!(edited.trim(), "edited");
    assert!(!view.exists(), "the view of {id} stayed");
}
