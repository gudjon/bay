//! G986. A look is a read-only tree of one commit, with no change.
//!
//! A grade, a review or a reading of main at a named commit needs its files, not a change: no
//! draft, no place in the live-change limit. `bay look [<commit>]` writes the commit's tree once
//! on this machine (files linked from the check tree store, every file and folder read-only),
//! shares it with every later look of the same commit, and answers with its folder, its commit
//! and its Git tree. It ends by `bay look <commit> --end`, or once unused for a day while no
//! process works in it; a look a process works in never ends.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/look.rs` `make`: drop the `set_writable(&making, false)` (a look takes writes).
//! - `src/look.rs` `sweep`: drop the `idle` check of a used look (a look a process works in is
//!   removed under it).
//! - `src/look.rs` `end_look`: drop the process check (`--end` removes a look a process works
//!   in).

// The process listing is Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::json;
use support::{TestBox, result_json};

/// Whether this test runs as the superuser, whom no file mode stops.
fn superuser() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "0")
}

/// Makes every folder of the test box writable on drop, so the box's own removal also removes
/// the read-only looks in it.
struct Unseal(PathBuf);

impl Drop for Unseal {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt as _;
        fn open(dir: &Path) {
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    open(&entry.path());
                }
            }
        }
        open(&self.0);
    }
}

/// `sleep` in `dir`, stopped on drop.
struct Kept(std::process::Child);

impl Kept {
    fn sleep(dir: &Path) -> Self {
        Self(
            std::process::Command::new("sleep")
                .arg("120")
                .current_dir(dir)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn folder(result: &serde_json::Value) -> PathBuf {
    PathBuf::from(result["detail"]["look"].as_str().unwrap())
}

#[test]
fn a_look_is_a_read_only_tree_of_a_commit_and_opens_no_change() {
    let test_box = TestBox::new();
    let _unseal = Unseal(test_box.path().to_path_buf());
    let repo = test_box.repo_any("repo");
    let base = test_box.seed_trunk(
        &repo,
        &[("README.md", "one\n"), ("src/a.rs", "fn a() {}\n")],
    );
    let base = base.trim();
    let tip = test_box.seed_trunk(&repo, &[("README.md", "two\n")]);
    let tip = tip.trim();

    // No commit named: main's tip, with its Git tree.
    let result = test_box.bay_ok(&repo, &["look"]);
    let detail = &result["detail"];
    assert_eq!(detail["commit"], tip, "{result}");
    let tree = test_box.git_ok(&repo, &["rev-parse", &format!("{tip}^{{tree}}")]);
    assert_eq!(detail["tree"], tree.trim(), "{result}");
    assert_eq!(detail["on_main"], true, "{result}");
    assert_eq!(detail["made"], true, "{result}");
    let look = folder(&result);
    assert_eq!(
        std::fs::read_to_string(look.join("README.md")).unwrap(),
        "two\n"
    );
    assert_eq!(
        std::fs::read_to_string(look.join("src/a.rs")).unwrap(),
        "fn a() {}\n"
    );
    assert!(!look.join(".git").exists());
    if superuser() {
        eprintln!("skipped: the superuser writes past any file mode");
    } else {
        assert!(std::fs::write(look.join("README.md"), "mine\n").is_err());
        assert!(std::fs::write(look.join("new.txt"), "mine\n").is_err());
        assert!(std::fs::write(look.join("src/new.rs"), "mine\n").is_err());
    }
    // No change was opened.
    let changes = test_box.git_ok(&repo, &["for-each-ref", "refs/bay/changes"]);
    assert_eq!(changes.trim(), "");

    // A second look at the same commit is the same folder, not written again.
    let again = test_box.bay_ok(&repo, &["look", tip]);
    assert_eq!(again["detail"]["look"], detail["look"], "{again}");
    assert_eq!(again["detail"]["made"], false, "{again}");

    // A look written before the system last started is written again: a crash can leave its
    // files empty.
    let (code, booted) = result_json(
        test_box
            .bay(&repo)
            .env("BAY_TEST_LOOK_BOOTED_NOW", "1")
            .args(["look", tip]),
    );
    assert_eq!(code, 0, "{booted}");
    assert_eq!(booted["detail"]["look"], detail["look"], "{booted}");
    assert_eq!(booted["detail"]["made"], true, "{booted}");
    assert_eq!(
        std::fs::read_to_string(look.join("README.md")).unwrap(),
        "two\n"
    );

    // An older commit is another folder, with that commit's files.
    let old = test_box.bay_ok(&repo, &["look", base]);
    let old_look = folder(&old);
    assert_ne!(old_look, look);
    assert_eq!(
        std::fs::read_to_string(old_look.join("README.md")).unwrap(),
        "one\n"
    );
    assert_eq!(old["detail"]["on_main"], true, "{old}");

    // Some paths only.
    let some = test_box.bay_ok(&repo, &["look", tip, "--paths", "src/"]);
    let some_look = folder(&some);
    assert!(some_look.join("src/a.rs").is_file(), "{some}");
    assert!(!some_look.join("README.md").exists(), "{some}");
    assert_eq!(some["detail"]["paths"], json!(["src/"]), "{some}");
}

#[test]
fn a_look_ends_by_its_verb_or_unused_and_never_while_a_process_works_in_it() {
    let test_box = TestBox::new();
    let _unseal = Unseal(test_box.path().to_path_buf());
    let repo = test_box.repo_any("repo");
    let one = test_box.seed_trunk(&repo, &[("README.md", "one\n")]);
    let two = test_box.seed_trunk(&repo, &[("README.md", "two\n")]);
    let three = test_box.seed_trunk(&repo, &[("README.md", "three\n")]);
    let (one, two, three) = (one.trim(), two.trim(), three.trim());
    let first = folder(&test_box.bay_ok(&repo, &["look", one]));
    let second = folder(&test_box.bay_ok(&repo, &["look", two]));

    // A process works in the first: --end leaves it, and says so.
    let worker = Kept::sleep(&first);
    let (code, refused) = result_json(test_box.bay(&repo).args(["look", one, "--end"]));
    assert_ne!(code, 0, "{refused}");
    assert!(refused.to_string().contains("work in it"), "{refused}");
    assert!(first.is_dir());

    // Unused for the policy's time (no time here): the next look ends every other look no
    // process works in.
    let (code, swept) = result_json(
        test_box
            .bay(&repo)
            .env("BAY_TEST_LOOK_UNUSED_S", "0")
            .args(["look", three]),
    );
    assert_eq!(code, 0, "{swept}");
    assert_eq!(swept["detail"]["ended_looks"], json!([two]), "{swept}");
    assert!(first.is_dir(), "a look a process works in stays: {swept}");
    assert!(!second.exists(), "{swept}");
    drop(worker);

    // --end ends it now.
    let ended = test_box.bay_ok(&repo, &["look", one, "--end"]);
    assert_eq!(ended["detail"]["ended"], true, "{ended}");
    assert!(!first.exists(), "{ended}");
}
