//! G1364 (a review of another build system's cache keys, 2026-12-28: bay's observed footprint
//! kept each read file's object id and dropped its mode). A check with `footprint = "observed"`
//! is reused only where the files it read have the same modes, and every symbolic link the same
//! target.
//!
//! A change that only takes a script's executable bit, or only points a link at another file,
//! leaves every object the check read as it was. Its old pass must not hold there.
//!
//! Guards to mutate (each makes a case here fail), all in `src/throughput.rs` `observed_digest`:
//! - leave the mode out of a read file's row and of its directory's entries;
//! - leave the links out of the digest.

use crate::support;

/// The digest of a check that read `read`, on a tree of `rows` (mode, path, text).
fn digest(
    case: &support::TestBox,
    dir: &std::path::Path,
    rows: &[(&str, &str, &str)],
    read: &str,
) -> String {
    let git = bay::git::Git::new(dir);
    case.git_ok(dir, &["read-tree", "--empty"]);
    for (mode, path, text) in rows {
        let file = dir.join("blob");
        std::fs::write(&file, text).unwrap();
        let id = case.git_ok(dir, &["hash-object", "-w", "blob"]);
        std::fs::remove_file(&file).unwrap();
        let entry = format!("{mode},{},{path}", id.trim());
        case.git_ok(dir, &["update-index", "--add", "--cacheinfo", &entry]);
    }
    let tree = case.git_ok(dir, &["write-tree"]);
    let tree = tree.trim();
    let stamp =
        bay::throughput::observed_stamp(&git, (tree, tree), &[read.to_owned()], &[]).unwrap();
    stamp["tree"].as_str().unwrap().to_owned()
}

fn repo() -> (support::TestBox, std::path::PathBuf) {
    let case = support::TestBox::new();
    let dir = case.path().join("modes");
    std::fs::create_dir_all(&dir).unwrap();
    case.git_ok(&dir, &["init", "-q"]);
    (case, dir)
}

#[test]
fn a_read_file_that_lost_its_executable_bit_breaks_the_stamp() {
    let (case, dir) = repo();
    let on = digest(
        &case,
        &dir,
        &[("100755", "tools/run", "echo\n")],
        "tools/run",
    );
    let off = digest(
        &case,
        &dir,
        &[("100644", "tools/run", "echo\n")],
        "tools/run",
    );
    assert_ne!(on, off, "the check read a file that no longer runs");
}

#[test]
fn a_link_with_another_target_breaks_the_stamp() {
    let (case, dir) = repo();
    let tree = |target: &str| {
        let rows = [
            ("100644", "lib/a", "a\n"),
            ("100644", "lib/b", "b\n"),
            ("120000", "inc/current", target),
        ];
        // A read through `inc/current` shows as a read of `lib/a` alone.
        digest(&case, &dir, &rows, "lib/a")
    };
    assert_ne!(
        tree("../lib/a"),
        tree("../lib/b"),
        "the link leads elsewhere"
    );
}

#[test]
fn a_change_to_a_file_it_never_met_keeps_the_stamp() {
    let (case, dir) = repo();
    let tree = |text: &str| {
        let rows = [
            ("100755", "tools/run", "echo\n"),
            ("100644", "docs/a", text),
        ];
        digest(&case, &dir, &rows, "tools/run")
    };
    assert_eq!(tree("one\n"), tree("two\n"));
}
