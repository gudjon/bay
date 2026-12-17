//! G169. A hook entry never denies on a box without bay.
//!
//! `.claude/settings.json` is tracked, so it reaches every box that checks the repository out,
//! with or without bay. Under `onFailure: "block"` a hook command that cannot start denies, so a
//! bare `bay hook tool.before` would deny every Edit, Write and Bash on a box without bay. bay's
//! guarantee never rests on the client hook (land and the host hook judge again), and a box
//! without bay runs no bay session to guard, so the entry bay installs exits 0 when `bay` does
//! not resolve on `PATH`. Where bay resolves, the entry is bay's: bay's deny (exit 2) still
//! denies. A re-install replaces the bare entry an earlier bay wrote, and doctor still
//! recognises both forms as bay's.

// Each case runs shell scripts (the hook entry, a fake bay on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use support::{TestBox, result_json, row, write_executable};

const CLAUDE_ADAPTER: &str = "main = \"main\"\n\n[agent]\nproduct = \"claude\"\n";

fn settings(repo: &Path) -> Value {
    let text = std::fs::read_to_string(repo.join(".claude/settings.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Every hook command under `event`.
fn commands(settings: &Value, event: &str) -> Vec<String> {
    settings["hooks"][event]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .filter_map(|hook| hook["command"].as_str().map(str::to_owned))
        .collect()
}

/// bay's `PreToolUse` command as `bay install` wrote it.
fn pre_tool_command(repo: &Path) -> String {
    commands(&settings(repo), "PreToolUse")
        .into_iter()
        .find(|command| command.ends_with("bay hook tool.before"))
        .expect("bay's pre-tool entry")
}

fn installed(test_box: &TestBox) -> std::path::PathBuf {
    let repo = test_box.repo_any("repo");
    test_box.commit_config(&repo, CLAUDE_ADAPTER);
    test_box.fake_claude(Some("2.1.302"));
    test_box.bay_ok(&repo, &["install"]);
    repo
}

/// Runs `command` the way the product runs a hook command, `sh -c`, from `repo` with `path` as
/// `PATH` and a Bash call of `shell` on stdin. Returns its exit code.
fn run_entry(
    test_box: &TestBox,
    repo: &Path,
    command: &str,
    path: &str,
    shell: &str,
) -> Option<i32> {
    let payload = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
        "tool_input": {"command": shell}, "cwd": repo, "session_id": "s-g169"});
    let mut child = Command::new("/bin/sh")
        .args(["-c", command])
        .current_dir(repo)
        .env_clear()
        .env("PATH", path)
        .env("HOME", &test_box.home)
        .env("GIT_CONFIG_GLOBAL", &test_box.global_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", test_box.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The entry need not read its payload: on a box without bay it exits 0 at once, so the
    // write may meet a closed pipe. Only the exit code is the answer.
    let written = child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes());
    if let Err(error) = written {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    child.wait_with_output().unwrap().status.code()
}

#[test]
fn the_entry_exits_zero_without_bay_and_is_bays_where_bay_resolves() {
    let test_box = TestBox::new();
    let repo = installed(&test_box);
    let command = pre_tool_command(&repo);

    // A box without bay: nothing named bay on PATH. The entry allows.
    let empty = test_box.path().join("no-bay-bin");
    std::fs::create_dir_all(&empty).unwrap();
    let no_bay = empty.display().to_string();
    assert_eq!(
        run_entry(&test_box, &repo, &command, &no_bay, "git reset --hard"),
        Some(0),
        "{command}"
    );

    // A bay that fails: its exit is the entry's, so the product denies.
    let failing = test_box.path().join("failing-bay-bin");
    std::fs::create_dir_all(&failing).unwrap();
    write_executable(&failing.join("bay"), "#!/bin/sh\nexit 2\n");
    assert_eq!(
        run_entry(
            &test_box,
            &repo,
            &command,
            &failing.display().to_string(),
            "ls"
        ),
        Some(2),
        "{command}"
    );

    // The real bay, as installed, and a command on its deny list: bay's deny exit.
    let real = format!(
        "{}:{}:/bin:/usr/bin",
        test_box.fakebin.display(),
        test_box.local_bin().display()
    );
    assert!(test_box.local_bin().join("bay").is_file());
    assert_eq!(
        run_entry(&test_box, &repo, &command, &real, "git reset --hard"),
        Some(2),
        "{command}"
    );
    assert_eq!(
        run_entry(&test_box, &repo, &command, &real, "git status"),
        Some(0),
        "{command}"
    );
}

#[test]
fn every_event_entry_tests_for_bay_and_keeps_its_timeout_and_on_failure() {
    let test_box = TestBox::new();
    let repo = installed(&test_box);
    let all = settings(&repo);
    for (event, bay_event) in [
        ("PreToolUse", "tool.before"),
        ("Stop", "turn.end"),
        ("SessionEnd", "session.end"),
    ] {
        let wanted = format!("command -v bay >/dev/null 2>&1 || exit 0; exec bay hook {bay_event}");
        assert!(commands(&all, event).contains(&wanted), "{event}: {all}");
    }
    // G1231: the session's first entry says, on a box without bay, that bay's guards are off.
    let session = commands(&all, "SessionStart");
    assert!(
        session.iter().any(|command| command
            .starts_with("command -v bay >/dev/null 2>&1 || { echo 'bay is not on PATH.")
            && command.ends_with("'; exit 0; }; exec bay hook session.start")),
        "{all}"
    );
    let hook = &all["hooks"]["PreToolUse"][0]["hooks"][0];
    assert_eq!(hook["timeout"], 30, "{hook}");
    assert_eq!(hook["onFailure"], "continue", "{hook}");
}

/// G1231 (ws-oe, after the Open Factory Spec: a runtime that cannot enforce a strict hook must
/// say so). On a box without bay the `SessionStart` entry still exits 0, and its stdout, which
/// the product adds to the session's context, says that no bay hook guards the session. Where
/// bay resolves it says nothing of the kind.
#[test]
fn the_session_start_entry_says_the_guards_are_off_on_a_box_without_bay() {
    let test_box = TestBox::new();
    let repo = installed(&test_box);
    let command = commands(&settings(&repo), "SessionStart")
        .into_iter()
        .find(|command| command.ends_with("bay hook session.start"))
        .expect("bay's session-start entry");
    let empty = test_box.path().join("no-bay-bin");
    std::fs::create_dir_all(&empty).unwrap();
    let run = |path: &str| {
        Command::new("/bin/sh")
            .args(["-c", &command])
            .current_dir(&repo)
            .env_clear()
            .env("PATH", path)
            .env("HOME", &test_box.home)
            .env("GIT_CONFIG_GLOBAL", &test_box.global_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", test_box.path())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };

    let without = run(&empty.display().to_string());
    assert_eq!(without.status.code(), Some(0), "{without:?}");
    let said = String::from_utf8_lossy(&without.stdout);
    assert!(said.starts_with("bay is not on PATH."), "{said}");
    assert!(said.contains("a force push or git reset --hard"), "{said}");

    let quiet = test_box.path().join("quiet-bay-bin");
    std::fs::create_dir_all(&quiet).unwrap();
    write_executable(&quiet.join("bay"), "#!/bin/sh\nexit 0\n");
    let resolved = run(&quiet.display().to_string());
    assert_eq!(resolved.status.code(), Some(0), "{resolved:?}");
    assert!(
        !String::from_utf8_lossy(&resolved.stdout).contains("not on PATH"),
        "{resolved:?}"
    );
}

#[test]
fn a_reinstall_replaces_the_bare_entry_an_earlier_bay_wrote() {
    let test_box = TestBox::new();
    let repo = installed(&test_box);
    // The entries as an earlier bay wrote them: bare `bay hook <event>`.
    let path = repo.join(".claude/settings.json");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("command -v bay >/dev/null 2>&1 || exit 0; exec ", "");
    std::fs::write(&path, &text).unwrap();
    assert_eq!(
        commands(&settings(&repo), "PreToolUse"),
        ["bay hook tool.before", "bay hook tool.ask"]
    );

    // Doctor recognises the bare entries as bay's and names them.
    let (code, result) = result_json(test_box.bay(&repo).arg("doctor"));
    assert_eq!(code, 0, "{result}");
    let hooks = row(&result, "hooks");
    assert_eq!(hooks["state"], "green", "{hooks}");
    assert_eq!(hooks["pre_tool_timeout_s"], 30, "{hooks}");
    assert!(
        hooks["outdated"]
            .as_array()
            .is_some_and(|events| events.contains(&json!("PreToolUse"))),
        "{hooks}"
    );

    // A re-install replaces them, one entry per event, and doctor has nothing to name.
    test_box.bay_ok(&repo, &["install"]);
    let commands = commands(&settings(&repo), "PreToolUse");
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert!(
        commands
            .iter()
            .all(|command| command.starts_with("command -v bay ")),
        "{commands:?}"
    );
    let (code, result) = result_json(test_box.bay(&repo).arg("doctor"));
    assert_eq!(code, 0, "{result}");
    let hooks = row(&result, "hooks");
    assert_eq!(hooks["state"], "green", "{hooks}");
    assert!(hooks.get("outdated").is_none(), "{hooks}");
}
