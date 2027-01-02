//! G1435 (seen 2027-01-02, the first whole Codex session with bay): in the shell Codex confines,
//! bay reaches no remote and makes no check sandbox. It blamed the network and the machine, and
//! named a setting that turns check sandboxes off. Now it names that sandbox and the way out.
//!
//! Guards to mutate: in `src/agent_sandbox.rs`, `&& here()` (drop it, and a shell outside Codex is
//! told of Codex's sandbox), `&& held()` (drop it, and so is a command the user approved outside
//! it) and, for a result with a reason, `away(text)` (drop it, and `bay start` blames the config); in `no_sandbox`
//! (`src/check.rs`) and `sandbox_row` (`src/doctor.rs`), `agent_sandbox::here()` (drop it, and bay
//! names the setting that turns sandboxes off).

// The fake sandbox program is a shell script, and macOS has its own, so these run on Linux only.
#![cfg(target_os = "linux")]

use crate::support;

use std::path::Path;

use assert_cmd::Command;
use support::{TestBox, result_json, row, write_executable};

/// Where a command of bay runs.
#[derive(Clone, Copy, PartialEq)]
enum Shell {
    /// No Codex here.
    Plain,
    /// Codex started it outside its sandbox, as the user approved: its variables are set.
    Approved,
    /// Codex's sandbox: its variables, and a process that can gain no rights.
    Confined,
}

/// `bay -C <dir>` in `shell`.
fn bay(test_box: &TestBox, dir: &Path, shell: Shell) -> Command {
    let plain = test_box.bay(dir);
    let mut command = if shell == Shell::Confined {
        let mut held = Command::new("/usr/bin/setpriv");
        held.arg("--no-new-privs").arg(plain.get_program());
        held
    } else {
        Command::new(plain.get_program())
    };
    command.args(plain.get_args()).env_clear();
    for (name, value) in plain.get_envs() {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    if shell != Shell::Plain {
        command.env("CODEX_SANDBOX_NETWORK_DISABLED", "1");
    }
    command
}

#[test]
fn a_remote_out_of_reach_is_the_sandboxs_doing_only_inside_it() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.git_ok(&repo, &["remote", "set-url", "origin", "/nowhere/gone.git"]);
    let doctor = |shell| {
        let (code, told) = result_json(bay(&test_box, &repo, shell).arg("doctor"));
        assert_eq!(code, 10, "{told}");
        assert_eq!(told["reason"], "REMOTE_UNREACHABLE", "{told}");
        told["say"].as_str().unwrap().to_owned() + told["next_step"].as_str().unwrap()
    };
    // WHEN a plain shell, or a command approved outside it, cannot reach main THEN nothing names
    // Codex
    for outside in [Shell::Plain, Shell::Approved] {
        let told = doctor(outside);
        assert!(!told.contains("Codex"), "{told}");
    }
    // WHEN Codex confines the shell THEN the sentence and the next step name the way out
    let told = doctor(Shell::Confined);
    assert!(told.contains("Codex's sandbox around this shell"), "{told}");
    assert!(told.contains("outside Codex's sandbox"), "{told}");
    assert!(!told.contains("Check the network"), "{told}");
    // AND a start that resolves no host says so too
    test_box.git_ok(
        &repo,
        &["remote", "set-url", "origin", "https://gone.invalid/r.git"],
    );
    let start = |shell| {
        let (_, told) =
            result_json(bay(&test_box, &repo, shell).args(["start", "work", "--paths", "a.txt"]));
        told
    };
    assert!(!start(Shell::Approved).to_string().contains("Codex"));
    let told = start(Shell::Confined);
    assert!(told["say"].as_str().unwrap().contains("Codex"), "{told}");
    // AND a project with no remote set is not the sandbox's doing
    test_box.git_ok(&repo, &["remote", "remove", "origin"]);
    let told = doctor(Shell::Confined);
    assert!(!told.contains("Codex"), "{told}");
}

#[test]
fn a_setup_that_can_make_no_check_sandbox_never_says_to_turn_sandboxes_off() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    std::fs::remove_dir_all(repo.join(".bay")).unwrap();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    test_box.git_ok(&repo, &["add", "a.txt"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "the project"]);
    // GIVEN a machine whose sandbox program cannot make one, and that chose nothing
    write_executable(&test_box.fakebin.join("bwrap"), "#!/bin/sh\nexit 1\n");
    test_box.git_ok(
        &repo,
        &["config", "--global", "--unset", "bay.runnerSandbox"],
    );
    let setup = |shell| {
        let (code, told) =
            result_json(bay(&test_box, &repo, shell).args(["setup", "--check", "true", "--yes"]));
        assert_eq!(code, 20, "{told}");
        told
    };
    // THEN a plain shell is told of the machine's choice, as before
    assert!(
        setup(Shell::Plain)
            .to_string()
            .contains("bay.runnerSandbox")
    );
    // AND a shell Codex confines is told the way out, never that choice
    let told = setup(Shell::Confined);
    assert!(!told.to_string().contains("runnerSandbox"), "{told}");
    let next = told["next_step"].as_str().unwrap();
    assert!(next.contains("outside Codex's sandbox"), "{told}");
    // AND so does the doctor of a runner
    let (_, told) =
        result_json(bay(&test_box, &repo, Shell::Confined).args(["doctor", "--role", "runner"]));
    let sandbox = row(&told, "sandbox").to_string();
    assert!(!sandbox.contains("runnerSandbox"), "{sandbox}");
    assert!(sandbox.contains("outside Codex's sandbox"), "{sandbox}");
}
