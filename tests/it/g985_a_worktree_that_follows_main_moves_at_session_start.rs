//! G985. A worktree that follows main moves to it at a session's start.
//!
//! A session runs for days in its worktree while main moves on, and reads old instruction files
//! and old code. `bay follow` in a worktree marks it and moves it to the newest main the clone
//! has fetched; each later `SessionStart` there moves it again, when the move loses and disturbs
//! nothing: HEAD detached, tracked files unchanged, main contains HEAD, no other process in it.
//! Otherwise it stays, and the session is told why in one line (`follow_held` on its line). The
//! main worktree never follows.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/follow.rs` `judge`: drop the tracked-files check (a changed file is carried along).
//! - `src/agent_pid.rs` `others_in`: return an empty list (a process in the tree is disturbed).
//! - `src/session.rs` `notices`: drop the `follow::at_start` call (the worktree stays behind).
//! - `src/follow.rs` `judge`: drop the filter of bay's own processes (a waiting bay holds the
//!   worktree).
//! - `src/agent_pid.rs` `others_in`: own what runs below an agent's process no hook named (G992:
//!   a terminal multiplexer's job moves a worktree another pane works in).
//! - `src/follow.rs` `judge`: know bay's own processes by their name (G992: a program only named
//!   bay is let through).
//! - `src/agent_pid.rs` `is_ssh`: always false (G1373: a kept SSH connection holds the worktree).
//! - `src/result.rs` `follow_say`: always none (G1373: a held follow says "Done").
//! - `src/follow.rs` `move_to_main`: keep only Git's first line (G992: the held line names no
//!   path).
//! - `src/git.rs` `output`: keep the ref reads past a command that may move a ref (the session's
//!   start reads HEAD from before the move and is told its instruction files are behind).

// The process listing is Unix only.
#![cfg(unix)]

use crate::support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{Value, json};
use support::TestBox;

/// `bay hook session.start` for `session` in `cwd`; returns its stdout.
fn start(test_box: &TestBox, cwd: &Path, session: &str) -> String {
    let payload = json!({"session_id": session, "hook_event_name": "SessionStart",
        "source": "startup", "cwd": cwd});
    let mut child = test_box
        .bay_process(cwd)
        .args(["hook", "session.start"])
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
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// The session's last line, in the common directory of `repo`.
fn last_line(repo: &Path, session: &str) -> Value {
    let path = repo.join(format!(".git/bay/sessions/{session}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap();
    serde_json::from_str(text.lines().last().unwrap()).unwrap()
}

fn head(test_box: &TestBox, tree: &Path) -> String {
    test_box
        .git_ok(tree, &["rev-parse", "HEAD"])
        .trim()
        .to_owned()
}

/// A repository, a worktree detached at main's first commit, and main one commit ahead on
/// `AGENTS.md`: the repository, the worktree and main's tip.
fn behind() -> (TestBox, PathBuf, PathBuf, String) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let base = test_box.seed_trunk(
        &repo,
        &[("AGENTS.md", "rule one\n"), ("src/a.rs", "fn a() {}\n")],
    );
    let tree = repo.with_file_name("tree");
    test_box.git_ok(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            tree.to_str().unwrap(),
            base.trim(),
        ],
    );
    let tip = test_box.seed_trunk(&repo, &[("AGENTS.md", "rule one\nrule two\n")]);
    (test_box, repo, tree, tip.trim().to_owned())
}

/// A process started in `dir` whose parent is gone, so no session owns it; killed on drop.
struct Stranger(u32);

impl Stranger {
    fn start(dir: &Path) -> Self {
        Self::run(dir, "sleep")
    }

    /// A process the system names `name` (a copy of `sleep` in `folder`): `bay`, as a runner or a
    /// waiting `bay merge` is named, or `ssh`, as a kept connection is.
    fn named(dir: &Path, folder: &Path, name: &str) -> Self {
        std::fs::create_dir_all(folder).unwrap();
        let copy = folder.join(name);
        let out = std::process::Command::new("sh")
            .args([
                "-c",
                "cp \"$(command -v sleep)\" \"$0\"",
                copy.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        Self::run(dir, copy.to_str().unwrap())
    }

    fn run(dir: &Path, program: &str) -> Self {
        let out = std::process::Command::new("sh")
            .current_dir(dir)
            .args([
                "-c",
                "\"$0\" 120 >/dev/null 2>&1 </dev/null & echo $!",
                program,
            ])
            .output()
            .unwrap();
        Self(
            String::from_utf8(out.stdout)
                .unwrap()
                .trim()
                .parse()
                .unwrap(),
        )
    }
}

impl Drop for Stranger {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .arg(self.0.to_string())
            .status();
    }
}

/// A child of this test, stopped on drop.
struct Kept(std::process::Child);

impl Kept {
    /// A `bay` of this build that waits in `dir`: a hook reading a payload that never comes.
    fn bay(test_box: &TestBox, dir: &Path) -> Self {
        Self(
            test_box
                .bay_process(dir)
                .current_dir(dir)
                .args(["hook", "session.start"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    /// `sleep` in `dir`.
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

#[test]
fn a_following_worktree_moves_now_and_at_each_session_start() {
    let (test_box, repo, tree, tip) = behind();
    let result = test_box.bay_ok(&tree, &["follow"]);
    assert_eq!(result["detail"]["following"], true, "{result}");
    assert_eq!(result["detail"]["followed"]["to"], tip.as_str(), "{result}");
    assert_eq!(head(&test_box, &tree), tip);

    // Main moves on, on an instruction file: the next session's start moves the worktree and
    // names the file to read again, and the G155 notice has nothing left to say.
    let next = test_box.seed_trunk(&repo, &[("AGENTS.md", "rule one\nrule two\nrule three\n")]);
    let next = next.trim();
    let out = start(&test_box, &tree, "s-1");
    assert!(
        out.contains("bay: this worktree followed main from"),
        "{out}"
    );
    assert!(
        out.contains("(1 commit); it changed AGENTS.md: read it again"),
        "{out}"
    );
    assert!(!out.contains("behind main"), "{out}");
    assert_eq!(head(&test_box, &tree), next);
    let line = last_line(&repo, "s-1");
    assert_eq!(line["followed"]["from"], tip.as_str(), "{line}");
    assert_eq!(line["followed"]["to"], next, "{line}");
    assert_eq!(
        line["followed"]["instructions_changed"],
        json!(["AGENTS.md"]),
        "{line}"
    );

    // At main, a session is told nothing.
    let again = start(&test_box, &tree, "s-2");
    assert!(!again.contains("follow"), "{again}");
    assert!(last_line(&repo, "s-2").get("followed").is_none());

    // Stopped, the worktree stays where it is.
    let stopped = test_box.bay_ok(&tree, &["follow", "--stop"]);
    assert_eq!(stopped["detail"]["following"], false, "{stopped}");
    test_box.seed_trunk(&repo, &[("src/a.rs", "fn a() { }\n")]);
    let out = start(&test_box, &tree, "s-3");
    assert!(!out.contains("follow"), "{out}");
    assert_eq!(head(&test_box, &tree), next);
}

#[test]
fn a_worktree_that_would_lose_something_stays_and_says_why() {
    let (test_box, repo, tree, tip) = behind();
    // A tracked file changed here, on a path main did not change: a checkout would carry it.
    std::fs::write(tree.join("src/a.rs"), "fn a() { /* mine */ }\n").unwrap();
    let result = test_box.bay_ok(&tree, &["follow"]);
    assert_eq!(result["detail"]["following"], true, "{result}");
    assert_eq!(
        result["detail"]["follow_held"], "1 tracked file is changed here",
        "{result}"
    );
    assert_ne!(head(&test_box, &tree), tip);
    let out = start(&test_box, &tree, "s-1");
    assert!(
        out.contains("bay: this worktree did not follow main: 1 tracked file is changed here"),
        "{out}"
    );
    assert_eq!(
        last_line(&repo, "s-1")["follow_held"],
        "1 tracked file is changed here"
    );

    // A commit of its own, which main does not contain.
    test_box.git_ok(&tree, &["checkout", "-q", "--", "src/a.rs"]);
    test_box.git_ok(&tree, &["commit", "-q", "--allow-empty", "-m", "mine"]);
    let out = start(&test_box, &tree, "s-2");
    assert!(out.contains("HEAD has commits main does not"), "{out}");

    // A branch: a follow moves no branch.
    test_box.git_ok(&tree, &["switch", "-q", "-c", "work"]);
    let out = start(&test_box, &tree, "s-3");
    assert!(out.contains("HEAD is on branch work"), "{out}");
    assert_ne!(head(&test_box, &tree), tip);
}

#[test]
fn a_process_no_session_owns_holds_the_worktree_until_it_ends() {
    let (test_box, _repo, tree, tip) = behind();
    let stranger = Stranger::start(&tree);
    let result = test_box.bay_ok(&tree, &["follow"]);
    let held = result["detail"]["follow_held"].as_str().unwrap_or_default();
    assert!(held.starts_with("1 other process runs here"), "{result}");
    assert!(held.contains(&stranger.0.to_string()), "{result}");
    assert_ne!(head(&test_box, &tree), tip);
    // G1373: what it says is that nothing moved, and why.
    let say = result["say"].as_str().unwrap();
    assert!(
        say.starts_with("Not moved to the newest main: 1 other process"),
        "{say}"
    );

    drop(stranger);
    // The process ends a moment after its kill.
    let mut out = String::new();
    for attempt in 0..50 {
        out = start(&test_box, &tree, &format!("s-{attempt}"));
        if !out.contains("other process") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(out.contains("bay: this worktree followed main"), "{out}");
    assert_eq!(head(&test_box, &tree), tip);
}

#[test]
fn a_process_of_bay_itself_does_not_hold_the_worktree() {
    let (test_box, _repo, tree, tip) = behind();
    let bay = Kept::bay(&test_box, &tree);
    let result = test_box.bay_ok(&tree, &["follow"]);
    assert_eq!(result["detail"]["followed"]["to"], tip.as_str(), "{result}");
    assert_eq!(head(&test_box, &tree), tip);
    drop(bay);
}

/// G992 (T5): bay's own processes are known by the file they run. Any program may take the name.
#[cfg(target_os = "linux")]
#[test]
fn a_program_only_named_bay_holds_the_worktree() {
    let (test_box, _repo, tree, tip) = behind();
    let named = Stranger::named(&tree, &tree.with_file_name("programs"), "bay");
    let result = test_box.bay_ok(&tree, &["follow"]);
    let held = result["detail"]["follow_held"].as_str().unwrap_or_default();
    assert!(held.starts_with("1 other process runs here"), "{result}");
    assert!(held.contains(&format!("{} bay", named.0)), "{result}");
    assert_ne!(head(&test_box, &tree), tip);
}

/// G1373: Git opens an SSH connection in the folder of the command it runs for, and SSH may keep it
/// there for the next ones (`ControlPersist`). It works in no tree, so it holds none.
#[test]
fn a_kept_ssh_connection_does_not_hold_the_worktree() {
    let (test_box, _repo, tree, tip) = behind();
    let ssh = Stranger::named(&tree, &tree.with_file_name("programs"), "ssh");
    let result = test_box.bay_ok(&tree, &["follow"]);
    assert_eq!(result["detail"]["followed"]["to"], tip.as_str(), "{result}");
    assert_eq!(head(&test_box, &tree), tip);
    drop(ssh);
}

/// G992 (T6): from a terminal multiplexer's job, the nearest ancestor that is no shell is the
/// multiplexer, and the other panes' processes are below it. Here this test is that ancestor:
/// until a hook names it as an agent's process, what runs below it is not the command's own.
#[test]
fn a_process_below_an_ancestor_no_hook_named_holds_the_worktree() {
    let (test_box, _repo, tree, tip) = behind();
    let pane = Kept::sleep(&tree);
    let result = test_box.bay_ok(&tree, &["follow"]);
    let held = result["detail"]["follow_held"].as_str().unwrap_or_default();
    assert!(held.starts_with("1 other process runs here"), "{result}");
    assert!(held.contains(&pane.0.id().to_string()), "{result}");
    assert_ne!(head(&test_box, &tree), tip);

    // A session's hook names this test as its agent's process: what runs below it is the
    // session's own, and the session's start moves the worktree.
    let out = start(&test_box, &tree, "s-1");
    assert!(out.contains("bay: this worktree followed main"), "{out}");
    assert_eq!(head(&test_box, &tree), tip);
    drop(pane);
}

/// G992 (T2c): the held line says how many paths Git would overwrite, and the first.
#[test]
fn a_move_git_refuses_says_which_paths_are_in_the_way() {
    let (test_box, repo, tree, _tip) = behind();
    let tip = test_box.seed_trunk(
        &repo,
        &[("src/b.rs", "fn b() {}\n"), ("src/c.rs", "fn c() {}\n")],
    );
    std::fs::write(tree.join("src/b.rs"), "mine\n").unwrap();
    std::fs::write(tree.join("src/c.rs"), "mine\n").unwrap();
    let result = test_box.bay_ok(&tree, &["follow"]);
    let held = result["detail"]["follow_held"].as_str().unwrap_or_default();
    assert!(held.starts_with("Git refused the move: "), "{result}");
    assert!(held.ends_with(": 2 paths (first: src/b.rs)"), "{result}");
    assert_ne!(head(&test_box, &tree), tip.trim());
}

#[test]
fn the_main_worktree_never_follows() {
    let (test_box, repo, _tree, _tip) = behind();
    let (code, result) = support::result_json(test_box.bay(&repo).args(["follow"]));
    assert_ne!(code, 0, "{result}");
    assert!(
        result["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("the main worktree"),
        "{result}"
    );
    assert!(!repo.join(".git/bay-follow").exists());
}
