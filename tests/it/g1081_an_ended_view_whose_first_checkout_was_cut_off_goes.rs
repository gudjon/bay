//! G1081 (BACKLOG 512, a fleet finding, 2026-12-06: the view of an abandoned change stayed 27
//! days after its end, 2.7 GB of a shared store). Its first checkout was cut off before Git wrote
//! its index (G636's case), so cleanup read each file of the view as deleted and again as
//! untracked: the view held "something newer", and its save, which copies the view's index,
//! failed each day. Cleanup now gives such a view the index of its `HEAD` first, each file the
//! view lacks marked skip-worktree as a sparse checkout marks it: a view whose files are its
//! commit's goes, and one with work of its own has that work saved, then goes.
//!
//! Guards to mutate: `src/view.rs` `indexed`: return at once, and both views stay; drop the
//! skip-worktree marking, and the files the first view lacks are saved as its deletions.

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

/// A change started on `src/` and abandoned, its view then left as a first checkout cut off
/// before Git wrote its index: the index gone and the journal back at `creating`. The change's
/// id and view.
fn cut_off(test_box: &TestBox, repo: &Path) -> (String, PathBuf) {
    let started = test_box.bay_ok(repo, &["start", "CARD-1", "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    assert!(!view.join("docs/b.md").exists(), "the view is not sparse");
    test_box.bay_ok(repo, &["abandon", &id, "--why", "not needed"]);
    let index = test_box.git_ok(&view, &["rev-parse", "--git-path", "index"]);
    let index = view.join(index.trim());
    assert!(index.exists(), "{}", index.display());
    std::fs::remove_file(&index).unwrap();
    let journal = test_box.views_dir(repo).join(format!("{id}.journal"));
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    state["state"] = "creating".into();
    std::fs::write(&journal, state.to_string()).unwrap();
    (id, view)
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
fn an_ended_view_with_no_index_and_no_work_goes() {
    let test_box = TestBox::new();
    let repo = seeded(&test_box);
    let (id, view) = cut_off(&test_box, &repo);

    // WHEN the next change starts, which releases views of ended changes
    let _ = test_box.bay_ok(&repo, &["start", "CARD-NEXT", "--paths", "src/"]);

    // THEN the view is gone, and nothing was saved: its files were its commit's
    assert!(!view.exists(), "the view of {id} stayed");
    assert_eq!(kept(&test_box, &repo, &id), None);
}

#[test]
fn an_ended_view_with_no_index_has_its_work_saved_then_goes() {
    let test_box = TestBox::new();
    let repo = seeded(&test_box);
    let (id, view) = cut_off(&test_box, &repo);
    std::fs::write(view.join("src/a.rs"), "fn a() { edited }\n").unwrap();
    std::fs::write(view.join("src/new.rs"), "fn new() {}\n").unwrap();

    // WHEN the next change starts
    let _ = test_box.bay_ok(&repo, &["start", "CARD-NEXT", "--paths", "src/"]);

    // THEN the view is gone, and its edit and its new file are kept by a ref of bay's
    assert!(!view.exists(), "the view of {id} stayed");
    let saved = kept(&test_box, &repo, &id).unwrap_or_else(|| panic!("no save of {id}"));
    let edited = test_box.git_ok(&repo, &["show", &format!("{saved}:src/a.rs")]);
    assert_eq!(edited.trim(), "fn a() { edited }");
    let new = test_box.git_ok(&repo, &["show", &format!("{saved}:src/new.rs")]);
    assert_eq!(new.trim(), "fn new() {}");
    // AND a file outside the view's paths, which the view lacks, is no deletion of its
    let lacked = test_box.git_ok(&repo, &["show", &format!("{saved}:docs/b.md")]);
    assert_eq!(lacked.trim(), "b");
}
