//! G978. A check `path` directory the sandbox hides refuses the check by name.
//!
//! A policy's `path` lists the directories a check's `PATH` searches (ruling 8b). The sandbox
//! shows only its system part and the box's read paths (`bay.checkReadPath`, G285), so a lookup
//! skips a directory outside both, and a program of the same name further on `PATH` runs in
//! its place: an older tool, with no word that the policy's one was never reached. A `path`
//! directory this box has and the sandbox does not show makes the check `infra_failure`,
//! before anything of it runs, and the reason names the directory and the line that lets checks
//! read it. A directory the box lacks is no refusal: a lookup finds there what it would find
//! outside the sandbox. With the read path set, the program there runs.
//!
//! The guards to mutate: in `src/check.rs`, the refusal's `sandbox::unseen_on_path` call (drop
//! it, and the check runs without the directory and fails as a product failure);
//! `src/check/sandbox.rs` `shows` reads `read_only.iter().any(...)` (drop it, and the configured
//! case is refused); `unseen_on_path` keeps `dir.is_dir() &&` (drop it, and a directory the box
//! lacks refuses the check). The cases need the check sandbox; on a machine without one they
//! are skipped.

#![cfg(unix)]

use crate::support;

use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use support::{TestBox, check_files, passing_result, result_json};

/// A tools directory in the executor's `HOME` holding `probe`, which prints `ours`.
fn tools(test_box: &TestBox) -> PathBuf {
    let tools = test_box.home.join(".tools");
    std::fs::create_dir_all(&tools).unwrap();
    let probe = tools.join("probe");
    std::fs::write(&probe, "#!/bin/sh\necho ours\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    tools
}

/// A trunk whose one check searches `dir` first. With `probe`, the check passes only when
/// `probe` on `PATH` prints `ours`; without it, the check passes. Returns the view.
fn submitted(test_box: &TestBox, dir: &Path, probe: bool) -> PathBuf {
    let pass = passing_result(1);
    let (before, result) = if probe {
        let fail = pass.replace("\\\"pass\\\"", "\\\"product_failure\\\"");
        (
            "if [ \"$(probe 2>/dev/null)\" = ours ]; then found=yes; else found=no; fi".to_owned(),
            format!("if [ \"$found\" = yes ]; then {pass}; else {fail}; fi"),
        )
    } else {
        (String::new(), pass)
    };
    let mut files = check_files(&before, &result, 1, 60);
    let policy = files
        .iter_mut()
        .find(|(name, _)| name == ".bay/policy.toml")
        .unwrap();
    writeln!(
        policy.1,
        "path = [\"{}\", \"/usr/bin\", \"/bin\"]",
        dir.display()
    )
    .unwrap();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    test_box.start_and_edit(&repo).1
}

#[test]
fn a_path_directory_the_sandbox_hides_refuses_the_check_by_name() {
    if support::sandbox().is_none() {
        eprintln!("no check sandbox on this machine; G978 cannot run");
        return;
    }
    let test_box = TestBox::new();
    let tools = tools(&test_box);
    let view = submitted(&test_box, &tools, true);
    let (code, refused) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 10, "{refused}");
    assert_eq!(
        refused["reason"], "CHECK_UNKNOWN",
        "the check ran without its path directory: {refused}"
    );
    assert_eq!(
        refused["detail"]["checks"][0]["verdict"], "infra_failure",
        "{refused}"
    );
    let text = refused.to_string();
    assert!(
        text.contains(&tools.display().to_string()) && text.contains("bay.checkReadPath"),
        "the refusal does not name the directory and the read path: {refused}"
    );
}

#[test]
fn with_the_read_path_set_the_program_there_runs() {
    if support::sandbox().is_none() {
        eprintln!("no check sandbox on this machine; G978 cannot run");
        return;
    }
    let test_box = TestBox::new();
    let tools = tools(&test_box);
    test_box.git_ok(
        test_box.path(),
        &[
            "config",
            "--global",
            "--add",
            "bay.checkReadPath",
            &tools.display().to_string(),
        ],
    );
    let view = submitted(&test_box, &tools, true);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(
        code, 0,
        "the program on the read path did not run: {landed}"
    );
    assert_eq!(landed["decision"], "merged", "{landed}");
}

#[test]
fn a_path_directory_the_box_lacks_is_no_refusal() {
    if support::sandbox().is_none() {
        eprintln!("no check sandbox on this machine; G978 cannot run");
        return;
    }
    let test_box = TestBox::new();
    let absent = test_box.home.join(".absent");
    let view = submitted(&test_box, &absent, false);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(
        code, 0,
        "a missing path directory refused the check: {landed}"
    );
    assert_eq!(landed["decision"], "merged", "{landed}");
}
