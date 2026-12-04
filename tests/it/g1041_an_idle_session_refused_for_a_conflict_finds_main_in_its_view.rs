//! G1041: an idle session whose queued operation was refused for a conflict finds main in its
//! view, with the conflicts marked (BACKLOG 450).
//!
//! With `[view] refresh_on_conflict = true`, the idle wait that tells a session its operation
//! was refused `MERGE_CONFLICT` also runs the step the agent would run next,
//! `bay start <change>`, when the session is idle and the view is the actor's: the view moves
//! onto main with the markers in the paths that conflict, and a second line says where. The key
//! is off by default. A session that started a turn is not refreshed, and a write that reached
//! the view after its checkpoint stops the refresh before the view moves.
//!
//! The guards to mutate: the idle test in `awaiting::refreshed` (`src/awaiting.rs`; a session that
//! started a turn has its view moved) and the second freeze before the checkout in
//! `start::bring_in_trunk` (`src/start.rs`; the checkout overwrites the write made during the
//! refresh).

// Each case runs a shell adapter and the hook as a process, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

const SESSION: &str = "s-g1041-seat";
const REFRESH: &str = "[view]\nrefresh_on_conflict = true\n";

/// Runs `bay hook <event>` in `dir` with fixture `name` as the session's payload.
fn hook(test_box: &TestBox, dir: &Path, event: &str, name: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude-code-2.1.302")
        .join(name);
    let mut payload: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    payload["session_id"] = Value::from(SESSION);
    payload["cwd"] = Value::from(dir.display().to_string());
    if payload["hook_event_name"] == "Stop" {
        payload["stop_hook_active"] = Value::from(true);
    }
    let mut child = test_box
        .bay_process(dir)
        .args(["hook", event])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{event}: {output:?}");
}

/// `bay hook talk-wait` in `dir` as the session, with `write` as the file of the view that gets
/// one more line during a refresh: its exit code and its stderr, the wake's text.
fn wait(test_box: &TestBox, dir: &Path, write: Option<&str>) -> (i32, String) {
    let mut command = test_box.bay(dir);
    command
        .env("BAY_SESSION", SESSION)
        .env("BAY_TEST_TALK_POLL_MS", "20")
        .args(["hook", "talk-wait"])
        .write_stdin(format!(
            "{{\"session_id\": \"{SESSION}\", \"hook_event_name\": \"Stop\"}}"
        ));
    if let Some(file) = write {
        command.env("BAY_TEST_REFRESH_WRITE", file);
    }
    let out = command.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// A repository whose `tests/list.txt` reads `a`, with `config` in its bay config, and the
/// session's change that adds `mine` there, queued by `bay merge`. Main then adds `theirs` in the
/// same place, and a runner refuses the operation `MERGE_CONFLICT`. Returns the change, the
/// repository, the remote and the change's view.
fn refused(test_box: &TestBox, config: &str) -> (String, PathBuf, PathBuf, PathBuf) {
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((".bay/config.toml".to_owned(), config.to_owned()));
    test_box.seed_with_check(&repo, &[("tests/list.txt", "a\n")], &files);
    let mine = test_box.bay_ok(&repo, &["start", "CARD-1", "--paths", "tests/"]);
    let id = mine["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(mine["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("tests/list.txt"), "a\nmine\n").unwrap();
    let (code, queued) = result_json(test_box.bay(&view).env("BAY_SESSION", SESSION).arg("merge"));
    assert_eq!(code, 0, "{queued}");
    assert_eq!(queued["decision"], "queued", "{queued}");
    let other = test_box.clone_of(&remote, "other");
    std::fs::write(other.join("tests/list.txt"), "a\ntheirs\n").unwrap();
    test_box.git_ok(&other, &["commit", "-q", "-am", "theirs"]);
    test_box.git_ok(&other, &["push", "-q", "origin", "HEAD:main"]);
    let executor = test_box.clone_of(&remote, "executor");
    let ran = test_box.bay_ok(&executor, &["runner", "run", "--once"]);
    assert_eq!(ran["detail"]["ran"][0]["reason"], "MERGE_CONFLICT", "{ran}");
    (id, repo, remote, view)
}

fn list(view: &Path) -> String {
    std::fs::read_to_string(view.join("tests/list.txt")).unwrap()
}

#[test]
fn with_the_key_off_a_conflict_wakes_the_session_with_its_line_only() {
    let test_box = TestBox::new();
    let (id, repo, _, view) = refused(&test_box, "");
    // GIVEN the session is idle, and its repository does not set the key
    hook(&test_box, &repo, "turn.end", "15-Stop.json");
    // WHEN the wait tells it the conflict
    let (code, told) = wait(&test_box, &repo, None);
    // THEN one line names the refusal, and the view is as the agent left it
    assert_eq!(code, 2, "{told}");
    assert!(
        told.contains(&format!(
            "bay: change {id}: refused MERGE_CONFLICT on {id}.1"
        )),
        "{told}"
    );
    assert_eq!(told.lines().count(), 1, "{told}");
    assert_eq!(list(&view), "a\nmine\n");
}

#[test]
fn an_idle_session_finds_main_in_its_view_with_the_conflict_marked() {
    let test_box = TestBox::new();
    let (id, repo, remote, view) = refused(&test_box, REFRESH);
    // GIVEN the session is idle
    hook(&test_box, &repo, "turn.end", "15-Stop.json");
    // WHEN the wait tells it the conflict
    let (code, told) = wait(&test_box, &repo, None);
    // THEN a second line says bay moved the view onto main, and where the markers are
    assert_eq!(code, 2, "{told}");
    let lines: Vec<&str> = told.lines().collect();
    assert_eq!(lines.len(), 2, "{told}");
    assert!(
        lines[0].contains(&format!(
            "bay: change {id}: refused MERGE_CONFLICT on {id}.1"
        )),
        "{told}"
    );
    let main = test_box.git_bare(&remote, &["rev-parse", "main"]);
    assert!(
        lines[1].starts_with(&format!(
            "bay: change {id}: bay ran `bay start {id}`: main {} is in its view ",
            &main[..12]
        )),
        "{told}"
    );
    assert!(lines[1].ends_with("markers in tests/list.txt"), "{told}");
    // AND the view holds main's line and the change's, with the markers bay wrote
    let text = list(&view);
    assert!(
        text.contains("<<<<<<<") && text.contains("theirs") && text.contains("mine"),
        "the view was left on its old base: {text}"
    );
    // AND a second wait has nothing to say
    let (code, again) = wait(&test_box, &repo, None);
    assert_eq!(code, 0, "{again}");
    assert_eq!(again, "", "a second wake with no new outcome");
}

#[test]
fn a_session_that_started_a_turn_keeps_its_view() {
    let test_box = TestBox::new();
    let (id, repo, _, view) = refused(&test_box, REFRESH);
    // GIVEN the session stopped, then started a new turn
    hook(&test_box, &repo, "turn.end", "15-Stop.json");
    hook(&test_box, &repo, "turn.start", "02-UserPromptSubmit.json");
    // WHEN the wait tells it the conflict
    let (code, told) = wait(&test_box, &repo, None);
    // THEN only the refusal is told, and bay does not move the view under the turn
    assert_eq!(code, 2, "{told}");
    assert!(
        told.contains(&format!(
            "bay: change {id}: refused MERGE_CONFLICT on {id}.1"
        )),
        "{told}"
    );
    assert_eq!(told.lines().count(), 1, "{told}");
    assert_eq!(list(&view), "a\nmine\n");
}

#[test]
fn a_write_made_during_the_refresh_stops_it_before_the_view_moves() {
    let test_box = TestBox::new();
    let (id, repo, _, view) = refused(&test_box, REFRESH);
    // GIVEN the session is idle
    hook(&test_box, &repo, "turn.end", "15-Stop.json");
    // WHEN a write reaches the view after its checkpoint, during the refresh
    let (code, told) = wait(&test_box, &repo, Some("tests/list.txt"));
    // THEN the second line says bay did not refresh the view, and why
    assert_eq!(code, 2, "{told}");
    let lines: Vec<&str> = told.lines().collect();
    assert_eq!(lines.len(), 2, "{told}");
    assert_eq!(
        lines[1],
        format!(
            "bay: change {id}: bay did not refresh its view: the view holds a write made during the refresh; run bay start {id} yourself"
        ),
        "{told}"
    );
    // AND the view keeps the write, with no markers
    assert_eq!(list(&view), "a\nmine\nwritten during the refresh\n");
}
