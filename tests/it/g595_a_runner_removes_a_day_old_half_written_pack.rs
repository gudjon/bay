//! G595 (BACKLOG 150; a fleet finding, 2026-10-30: one runner's clone held 244 half-written
//! packs, 591 MB). Git's index-pack writes a fetched pack as `objects/pack/tmp_pack_*` and
//! leaves it when the fetch fails or is stopped at its time bound, whatever the signal. A
//! runner's pass removes each `objects/pack/tmp_*` file of its own repository that nothing has
//! touched for a day, read-only as Git leaves it. A recent one is kept, as are the packs
//! themselves, however old, and the files of every other repository.
//!
//! G1274 (a fleet finding, 2026-12-22: 54 whole copies of one history, 17 GB, in one clone): a
//! fetch stopped later leaves its pack whole with a `.keep` file, which no repack merges. The
//! same pass removes that file a day on, and never the pack or a `.keep` file a person made.
//!
//! Guards to mutate: `src/executor.rs` `pass`: drop the `sweep_tmp_packs` call;
//! `sweep_tmp_packs`: drop its `tmp_` prefix test, its age test, or its `is_fetch_keep` test;
//! `is_fetch_keep`: drop its text test.

#![cfg(unix)]

use crate::support;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use support::{TestBox, result_json, unchecked_files};

/// A half-written pack file `name` in `repo`'s pack directory, read-only as Git leaves it,
/// last touched `ago` (a `touch -d` date).
fn left(repo: &Path, name: &str, ago: &str) -> PathBuf {
    let file = repo.join("objects/pack").join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "PACK").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
    age(&file, ago);
    file
}

fn age(path: &Path, ago: &str) {
    let status = std::process::Command::new("touch")
        .args(["-d", ago])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_pass_removes_a_day_old_half_written_pack_of_its_own_clone_only() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let runner = test_box.clone_of(&remote, "runner");
    // A real pack of the clone, made old: it is never a half-written one.
    test_box.git_ok(&runner, &["repack", "-a", "-d", "-q"]);
    let git = runner.join(".git");
    let packs: Vec<PathBuf> = std::fs::read_dir(git.join("objects/pack"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert!(!packs.is_empty(), "the clone holds a pack");
    for pack in &packs {
        age(pack, "2 days ago");
    }
    let stale = left(&git, "tmp_pack_aB3dE9", "2 days ago");
    let index = left(&git, "tmp_idx_aB3dE9", "2 days ago");
    let recent = left(&git, "tmp_pack_fetching", "1 hour ago");
    let other = left(&remote, "tmp_pack_other", "2 days ago");
    let agent = left(&repo.join(".git"), "tmp_pack_agent", "2 days ago");

    let (code, pass) = result_json(test_box.bay(&runner).args(["runner", "run", "--once"]));
    assert_eq!(code, 0, "{pass}");
    assert!(
        !stale.exists(),
        "a day-old half-written pack is removed: {pass}"
    );
    assert!(
        !index.exists(),
        "a day-old half-written index is removed: {pass}"
    );
    assert!(recent.exists(), "a pack a fetch writes now is kept: {pass}");
    for pack in &packs {
        assert!(
            pack.exists(),
            "a pack is kept however old: {}",
            pack.display()
        );
    }
    assert!(other.exists(), "the remote's files are kept");
    assert!(agent.exists(), "another clone's files are kept");
    test_box.git_ok(&runner, &["fsck", "--no-progress"]);
}

#[test]
fn a_pass_removes_the_keep_file_a_stopped_fetch_left_a_day_ago() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let runner = test_box.clone_of(&remote, "runner");
    test_box.git_ok(&runner, &["repack", "-a", "-d", "-q"]);
    let git = runner.join(".git");
    let pack = std::fs::read_dir(git.join("objects/pack"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|kind| kind == "pack"))
        .expect("the clone holds a pack");
    let keep = |name: &str, text: &str, ago: &str| {
        let file = left(&git, name, "now");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&file, text).unwrap();
        age(&file, ago);
        file
    };
    let own = pack.with_extension("keep");
    let own = own.file_name().unwrap().to_str().unwrap();
    // GIVEN the file a stopped fetch and a stopped push left two days ago, one a fetch holds
    // now, and one a person made
    let fetched = keep(own, "fetch-pack 4190355 on box\n", "2 days ago");
    let pushed = keep("pack-1.keep", "receive-pack 41 on box\n", "2 days ago");
    let recent = keep("pack-2.keep", "fetch-pack 42 on box\n", "1 hour ago");
    let made = keep("pack-3.keep", "", "2 days ago");

    // WHEN a runner passes
    let (code, pass) = result_json(test_box.bay(&runner).args(["runner", "run", "--once"]));

    // THEN only the first two are gone, and the pack stays
    assert_eq!(code, 0, "{pass}");
    assert!(
        !fetched.exists(),
        "a stopped fetch's file is removed: {pass}"
    );
    assert!(!pushed.exists(), "a stopped push's file is removed: {pass}");
    assert!(recent.exists(), "a file a fetch holds now is kept: {pass}");
    assert!(made.exists(), "a file a person made is kept: {pass}");
    assert!(pack.exists(), "the pack is kept: {pass}");
    test_box.git_ok(&runner, &["fsck", "--no-progress"]);
}
