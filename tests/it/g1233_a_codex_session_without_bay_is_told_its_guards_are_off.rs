//! G1233. A Codex session without bay is told that bay's guards are off.
//!
//! Codex runs a hook's command through the user's shell, `$SHELL -lc` on Unix and `%COMSPEC% /C`
//! on Windows (`codex-rs/hooks/src/engine/command_runner.rs` `build_command`, rust-v0.164.0),
//! and adds a `SessionStart` hook's plain stdout to the session's context (probed on Codex
//! 0.164.0). So bay's Codex `SessionStart` entry is `bay hook session.start || echo <line>`,
//! which reads alike in both shells: where bay does not start, or fails, the entry exits 0 and its
//! stdout says that nothing refuses a push of main in the session; where bay runs, that line is
//! not there. A re-install replaces the bare entry an earlier bay wrote and adds no second one,
//! and doctor recognises both forms as bay's.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/agent_settings.rs` `codex_group`: `"{BAY_COMMAND_PREFIX}{bay_event}{fallback}"` (drop
//!   `{fallback}`): the entry says nothing on a box without bay.
//! - `src/agent_settings.rs` `bay_event_of`: `.strip_suffix(CODEX_SESSION_FALLBACK)` (make it
//!   `.strip_suffix(PRESENCE_GUARD)`): bay does not know its own entry, and a re-install adds a
//!   second one.

// Each case runs shell scripts (the hook entry, a fake bay on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use support::{TestBox, result_json, row, write_executable};

const CODEX_ADAPTER: &str = "main = \"main\"\n\n[agent]\nproduct = \"codex\"\n";

/// The line bay's entry prints where bay does not start, or fails.
const SAYS: &str = "bay did not start: it is not on PATH, or it failed. In this session, nothing \
    refuses a push of the main branch, a force push or git reset --hard.";

/// A repository whose config at trunk names the Codex adapter, with bay's entries installed.
fn installed(test_box: &TestBox) -> std::path::PathBuf {
    let repo = test_box.repo_any("repo");
    test_box.seed_trunk(&repo, &[("src/a.rs", "fn a() {}\n")]);
    test_box.commit_config(&repo, CODEX_ADAPTER);
    // The doctor is red where the configured agent is absent, whatever this host holds.
    write_executable(
        &test_box.fakebin.join("codex"),
        "#!/bin/sh\necho codex-cli 0.153.2\n",
    );
    let result = test_box.bay_ok(&repo, &["install"]);
    assert!(
        result["detail"]["trust_note"]
            .as_str()
            .is_some_and(|note| note.contains("/hooks")),
        "{result}"
    );
    repo
}

fn hooks(repo: &Path) -> Value {
    let text = std::fs::read_to_string(repo.join(".codex/hooks.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// The commands of `event`'s entries, in order.
fn commands(hooks: &Value, event: &str) -> Vec<String> {
    hooks["hooks"][event]
        .as_array()
        .map(|groups| {
            groups
                .iter()
                .flat_map(|group| group["hooks"].as_array().unwrap())
                .filter_map(|hook| hook["command"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Runs `command` in `repo` through `/bin/sh -c`, with only `path` on PATH. Codex adds `-l`; a
/// login shell reads the box's profile, which can put the box's own bay on PATH, so no case
/// here uses one.
fn run(test_box: &TestBox, repo: &Path, command: &str, path: &Path) -> Output {
    Command::new("/bin/sh")
        .args(["-c", command])
        .current_dir(repo)
        .env_clear()
        .env("PATH", path)
        .env("HOME", &test_box.home)
        .env("GIT_CONFIG_GLOBAL", &test_box.global_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", test_box.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn the_session_entry_says_the_guards_are_off_where_bay_does_not_start_or_fails() {
    let test_box = TestBox::new();
    let repo = installed(&test_box);
    let session = commands(&hooks(&repo), "SessionStart");
    assert_eq!(
        session,
        [format!("bay hook session.start || echo {SAYS}")],
        "{session:?}"
    );
    let command = &session[0];

    let empty = test_box.path().join("no-bay-bin");
    std::fs::create_dir_all(&empty).unwrap();
    let without = run(&test_box, &repo, command, &empty);
    assert_eq!(without.status.code(), Some(0), "{without:?}");
    assert_eq!(
        String::from_utf8_lossy(&without.stdout),
        format!("{SAYS}\n")
    );

    let failing = test_box.path().join("failing-bay-bin");
    std::fs::create_dir_all(&failing).unwrap();
    write_executable(
        &failing.join("bay"),
        "#!/bin/sh\necho 'bay half-said'\nexit 1\n",
    );
    let failed = run(&test_box, &repo, command, &failing);
    assert_eq!(failed.status.code(), Some(0), "{failed:?}");
    assert_eq!(
        String::from_utf8_lossy(&failed.stdout),
        format!("bay half-said\n{SAYS}\n")
    );

    let working = test_box.path().join("working-bay-bin");
    std::fs::create_dir_all(&working).unwrap();
    write_executable(&working.join("bay"), "#!/bin/sh\necho 'session context'\n");
    let ran = run(&test_box, &repo, command, &working);
    assert_eq!(ran.status.code(), Some(0), "{ran:?}");
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "session context\n");
}

#[test]
fn a_reinstall_replaces_the_bare_session_entry_an_earlier_bay_wrote() {
    let test_box = TestBox::new();
    let repo = installed(&test_box);
    // The entry as an earlier bay wrote it: a bare `bay hook session.start`.
    let path = repo.join(".codex/hooks.json");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace(&format!(" || echo {SAYS}"), "");
    std::fs::write(&path, &text).unwrap();
    assert_eq!(
        commands(&hooks(&repo), "SessionStart"),
        ["bay hook session.start"]
    );
    let (code, result) = result_json(test_box.bay(&repo).arg("doctor"));
    assert_eq!(code, 0, "{result}");
    assert_eq!(row(&result, "hooks")["state"], "green", "{result}");

    test_box.bay_ok(&repo, &["install"]);
    test_box.bay_ok(&repo, &["install"]);
    assert_eq!(
        commands(&hooks(&repo), "SessionStart"),
        [format!("bay hook session.start || echo {SAYS}")]
    );
    let (code, result) = result_json(test_box.bay(&repo).arg("doctor"));
    assert_eq!(code, 0, "{result}");
    let hooks_row = row(&result, "hooks");
    assert_eq!(hooks_row["state"], "green", "{result}");
    assert!(
        hooks_row["trust_note"]
            .as_str()
            .is_some_and(|note| note.contains("/hooks")),
        "{hooks_row}"
    );
}
