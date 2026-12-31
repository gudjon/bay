//! G1418 (a person asked, 2026-12-31: a server that starts a session for each thread gives them all
//! its own environment, so thirty sessions were one actor, and each could write in another's view):
//! with `BAY_ACTOR=<name>-*` each session acts as `<name>-<six digits>` of its own, in its hooks and
//! its shell, and as the same one when it is resumed.
//!
//! Guards to mutate:
//! - `src/session.rs` `act_as_kept`: drop `or_else(named)` (no session is named).
//! - `src/change.rs` `named_actor`: drop the filter on `shared` (all act as `<name>-*`), the read of
//!   `BAY_SESSION` (a shell with no env file has no name), or `Default` to `Env` (a name no session has
//!   passes a policy that asks for one).
//! - `src/change.rs` `name_of_session`: digest a constant (two sessions are one).

// The hooks read files a shell sources, so these run on Unix only.
#![cfg(unix)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{Value, json};

use crate::support::{TestBox, result_json, unchecked_files};

const SERVER: (&str, &str) = ("BAY_ACTOR", "ada-*");

fn hook(
    test_box: &TestBox,
    dir: &Path,
    event: &str,
    payload: &Value,
    env: &[(&str, &str)],
) -> bool {
    let mut child = test_box
        .bay_process(dir)
        .envs([SERVER, ("USER", "ada")])
        .envs(env.iter().copied())
        .args(["hook", event])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(payload.to_string().as_bytes()).unwrap();
    drop(input);
    child.wait().unwrap().success()
}

/// Starts session `id` as the server does: the name its shell gets from the product's env file.
fn start(test_box: &TestBox, repo: &Path, id: &str) -> String {
    let file = test_box.path().join(format!("{id}.sh"));
    let _ = std::fs::remove_file(&file);
    let payload = json!({"session_id": id, "hook_event_name": "SessionStart", "cwd": repo});
    let env = [("CLAUDE_ENV_FILE", file.to_str().unwrap())];
    assert!(hook(test_box, repo, "session.start", &payload, &env));
    let text = std::fs::read_to_string(&file).unwrap();
    text.lines()
        .find_map(|line| line.strip_prefix("export BAY_ACTOR='")?.strip_suffix('\''))
        .unwrap_or_else(|| panic!("no name: {text}"))
        .to_owned()
}

/// Whether session `id` may write in `view`.
fn writes(test_box: &TestBox, view: &Path, id: &str) -> bool {
    let payload = json!({
        "session_id": id, "hook_event_name": "PreToolUse", "tool_name": "Write", "cwd": view,
        "tool_input": {"file_path": view.join("src/a.rs"), "content": "x"},
    });
    hook(test_box, view, "tool.before", &payload, &[])
}

fn seeded(more: &str) -> (TestBox, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let mut files = unchecked_files();
    if let Some((_, policy)) = files
        .iter_mut()
        .find(|(path, _)| path == ".bay/policy.toml")
    {
        policy.push_str(more);
    }
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    (test_box, repo)
}

#[test]
fn two_sessions_of_one_server_are_two_actors_and_a_resumed_one_is_itself() {
    let (test_box, repo) = seeded("");
    let (one, two) = (
        start(&test_box, &repo, "s-1"),
        start(&test_box, &repo, "s-2"),
    );
    assert_ne!(one, two);
    for name in [&one, &two] {
        let digits = name.strip_prefix("ada-").unwrap();
        assert!(
            digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()),
            "{name}"
        );
    }
    assert_eq!(start(&test_box, &repo, "s-1"), one);

    // Its shell, with the env file's lines, opens a change: only that session writes in its view.
    let mut bay = test_box.bay(&repo);
    let env = [("BAY_ACTOR", one.as_str()), ("BAY_SESSION", "s-1")];
    let (code, started) = result_json(bay.envs(env).args(["start", "CARD-1", "--paths", "src/"]));
    assert_eq!(code, 0, "{started}");
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    assert!(writes(&test_box, &view, "s-1"));
    assert!(!writes(&test_box, &view, "s-2"));
}

#[test]
fn a_shell_that_knows_its_session_has_its_name_and_one_that_does_not_has_none() {
    let (test_box, repo) = seeded("\n[agent]\nrequire_actor = true\n");
    let one = start(&test_box, &repo, "s-1");
    let begin = |env: &[(&str, &str)], intent: &str| {
        let mut bay = test_box.bay(&repo);
        bay.envs([SERVER, ("USER", "ada")])
            .envs(env.iter().copied());
        result_json(bay.args(["start", intent, "--paths", "src/"]))
    };
    let (code, started) = begin(&[("BAY_SESSION", "s-1")], "CARD-1");
    assert_eq!(code, 0, "{started}");
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    let named = [("BAY_ACTOR", one.as_str())];
    let mut bay = test_box.bay(&view);
    let (code, saved) = result_json(bay.envs(named).args(["save", "-m", "x"]));
    assert_ne!(saved["reason"], "VIEW_NOT_YOURS", "{code} {saved}");

    let (_, refused) = begin(&[], "CARD-2");
    assert_eq!(refused["reason"], "ACTOR_UNNAMED", "{refused}");
}
