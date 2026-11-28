//! G972 (BACKLOG 384, a peer's finding, 2026-11-28: a change that deleted three offloaded files
//! merged with their lines): a pinned file deleted in a view leaves the manifest.
//!
//! Git tracks no file the manifest `.bay-assets` names, so no status lists its delete. A view's
//! freeze drops the line of each pinned file the view held and no longer holds. Unknown is never
//! a delete: a file the view's record does not name keeps its line, and so does one that a sparse
//! set narrowed by hand took away. A main checkout drops no line: a save there gets a file it
//! lacks back.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/assets.rs` `offload_view`: pass no deletes (the deleted file keeps its line).
//! - `src/assets.rs` `deleted_in`: drop the record check (a view with no record drops a line).
//! - `src/assets.rs` `deleted_in`: drop the sparse-set check (a narrowed set drops a line).
//! - `src/save.rs` `offload`: pass the folder's deletes (a main checkout's save drops a line).

// Each case runs shell scripts (a plugin), so these run on Unix only.
#![cfg(unix)]

use crate::g340_a_large_file_saved_never_enters_git::{STORE_PLUGIN, sha256_hex, trunk, video};
use crate::support;

use std::path::{Path, PathBuf};

use support::{TestBox, result_json};

/// `video()` with every byte changed: other bytes of the same size.
fn other_video() -> Vec<u8> {
    video().iter().map(|byte| byte ^ 9).collect()
}

/// The manifest main holds.
fn main_manifest(test_box: &TestBox, remote: &Path) -> String {
    test_box.git_bare(remote, &["show", "main:.bay-assets"])
}

fn line_of(bytes: &[u8], path: &str) -> String {
    format!("sha256:{} {} {path}", sha256_hex(bytes), bytes.len())
}

/// A trunk whose main checkout saved two pinned files through the plugin.
fn saved_videos() -> (TestBox, PathBuf, PathBuf) {
    let (test_box, repo, remote) = trunk(STORE_PLUGIN, Some("offload"));
    std::fs::create_dir_all(repo.join("video")).unwrap();
    std::fs::write(repo.join("video/clip.mov"), video()).unwrap();
    std::fs::write(repo.join("video/keep.mov"), other_video()).unwrap();
    let (code, saved) = result_json(test_box.bay(&repo).args(["save", "add the videos"]));
    assert_eq!(saved["decision"], "merged", "{code} {saved}");
    let manifest = main_manifest(&test_box, &remote);
    assert!(
        manifest.contains(&line_of(&video(), "video/clip.mov")),
        "{manifest}"
    );
    (test_box, repo, remote)
}

/// A view of a new change over `paths`, holding both pinned files.
fn view_over(test_box: &TestBox, repo: &Path, paths: &[&str]) -> PathBuf {
    let mut args = vec!["start", "cut the videos", "--paths"];
    args.extend(paths);
    let started = test_box.bay_ok(repo, &args);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    assert_eq!(std::fs::read(view.join("video/clip.mov")).unwrap(), video());
    view
}

fn merged(test_box: &TestBox, view: &Path) {
    let (code, merged) = result_json(test_box.bay(view).args(["merge", "--wait"]));
    assert_eq!(merged["decision"], "merged", "{code} {merged}");
}

/// The view's own Git directory, which keeps its record of the pinned files.
fn git_dir(view: &Path) -> PathBuf {
    let link = std::fs::read_to_string(view.join(".git")).unwrap();
    view.join(link.trim().strip_prefix("gitdir:").unwrap().trim())
}

/// The site's repro: a view over the pinned files deletes one and merges. Main's manifest no
/// longer names it, and the file the view kept keeps its line.
#[test]
fn a_pinned_file_deleted_in_a_view_leaves_the_manifest() {
    let (test_box, repo, remote) = saved_videos();
    let view = view_over(&test_box, &repo, &["video/"]);
    std::fs::remove_file(view.join("video/clip.mov")).unwrap();
    merged(&test_box, &view);
    let manifest = main_manifest(&test_box, &remote);
    assert!(!manifest.contains(" video/clip.mov"), "{manifest}");
    assert!(
        manifest.contains(&line_of(&other_video(), "video/keep.mov")),
        "{manifest}"
    );
}

/// A view with no record of what it holds (made before the record, or one whose record was
/// lost) cannot tell a delete from a file it never had: the file keeps its line.
#[test]
fn a_view_with_no_record_keeps_a_missing_files_line() {
    let (test_box, repo, remote) = saved_videos();
    let view = view_over(&test_box, &repo, &["video/", "src/"]);
    let record = git_dir(&view).join("bay-assets-known");
    assert!(record.exists(), "the view keeps no record");
    std::fs::remove_file(&record).unwrap();
    std::fs::remove_file(view.join("video/clip.mov")).unwrap();
    std::fs::write(view.join("src/a.rs"), "fn a() { 1 }\n").unwrap();
    merged(&test_box, &view);
    let manifest = main_manifest(&test_box, &remote);
    assert!(
        manifest.contains(&line_of(&video(), "video/clip.mov")),
        "{manifest}"
    );
}

/// A sparse set narrowed by hand takes its files away (Git's cone mode removes a folder that
/// holds only ignored files): a file the set no longer holds keeps its line.
#[test]
fn a_file_a_narrowed_sparse_set_took_away_keeps_its_line() {
    let (test_box, repo, remote) = saved_videos();
    let view = view_over(&test_box, &repo, &["video/", "src/"]);
    test_box.git_ok(&view, &["sparse-checkout", "set", "--no-cone", "/src/"]);
    let _ = std::fs::remove_file(view.join("video/clip.mov"));
    std::fs::write(view.join("src/a.rs"), "fn a() { 2 }\n").unwrap();
    merged(&test_box, &view);
    let manifest = main_manifest(&test_box, &remote);
    assert!(
        manifest.contains(&line_of(&video(), "video/clip.mov")),
        "{manifest}"
    );
}

/// A main checkout that lacks a pinned file (its disk was freed) deletes nothing at a save, even
/// one that offloads another file and so writes the manifest: the line stays, and the save that
/// moves it to the merge gets the file back. In the second round the folder's record names the
/// file (the first save's fill wrote it), so only the save's own rule keeps the line.
#[test]
fn a_main_checkout_that_lacks_a_pinned_file_keeps_its_line() {
    let (test_box, repo, remote) = saved_videos();
    for round in 1..=2u8 {
        std::fs::remove_file(repo.join("video/clip.mov")).unwrap();
        let new_video: Vec<u8> = video().iter().map(|byte| byte ^ (round + 4)).collect();
        let new_path = format!("video/new{round}.mov");
        std::fs::write(repo.join(&new_path), &new_video).unwrap();
        std::fs::write(repo.join("src/a.rs"), format!("fn a() {{ {round} }}\n")).unwrap();
        let (code, saved) = result_json(test_box.bay(&repo).args(["save", "edit the code"]));
        assert_eq!(saved["decision"], "merged", "round {round}: {code} {saved}");
        let manifest = main_manifest(&test_box, &remote);
        assert!(
            manifest.contains(&line_of(&video(), "video/clip.mov")),
            "round {round}: {manifest}"
        );
        assert!(
            manifest.contains(&line_of(&new_video, &new_path)),
            "round {round}: {manifest}"
        );
        assert_eq!(
            std::fs::read(repo.join("video/clip.mov")).unwrap(),
            video(),
            "round {round}"
        );
        // The folder's own manifest keeps the line too: a save there never rewrites it to drop one.
        let folder = std::fs::read_to_string(repo.join(".bay-assets")).unwrap();
        assert!(
            folder.contains(&line_of(&video(), "video/clip.mov")),
            "round {round}: {folder}"
        );
    }
}
