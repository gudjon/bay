//! G1183 (a fleet finding, 2026-12-15: pid 483171, a paced `bay live push` a hook started at 00:23Z,
//! and its `git cat-file` child kept their working directory in a seat home after the seat's
//! terminal ended, so the seat tool could not release the home; the pusher's successor took
//! the same home): the pusher a hook starts runs in the store's main work tree, as its `-C` and
//! as its working directory, never in the home of the session whose hook started it.
//!
//! Guard to mutate: in `src/live.rs` `start_pusher`, drop `.current_dir(work_root)` (the
//! pusher works in the hook's directory, the session's home).

// A process's working directory is read in `/proc`.
#![cfg(target_os = "linux")]

use crate::support;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{TestBox, UNCHECKED_POLICY};

#[test]
fn a_hooks_pusher_runs_in_the_main_work_tree_and_not_in_the_sessions_home() {
    // GIVEN a store whose session works in a linked worktree, its home
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &[
            (".bay/policy.toml".to_owned(), UNCHECKED_POLICY.to_owned()),
            (
                ".bay/config.toml".to_owned(),
                "[runner]\nlease_s = 2\nheartbeat_s = 1\ntakeover_s = 60\n".to_owned(),
            ),
        ],
    );
    test_box.git_ok(&repo, &["config", "bay.machine", "box-a"]);
    let home = test_box.path().join("seat-home");
    test_box.git_ok(
        &repo,
        &["worktree", "add", "--detach", home.to_str().unwrap()],
    );

    // WHEN its session starts: the hook runs in the home, as an agent product runs it
    hook(
        &test_box,
        &home,
        "session.start",
        "01-SessionStart.json",
        "s-a",
    );

    // THEN the pusher the hook started names the main work tree as its `-C` and works there
    let main = std::fs::canonicalize(&repo).unwrap();
    let root = std::fs::canonicalize(test_box.path()).unwrap();
    let start = Instant::now();
    let seen = loop {
        let seen = pushers(&root);
        if !seen.is_empty() {
            break seen;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the hook started no pusher"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    for (pid, dir, cwd) in &seen {
        assert_eq!(
            std::fs::canonicalize(dir).ok().as_ref(),
            Some(&main),
            "pusher {pid}'s -C"
        );
        assert_eq!(cwd, &main, "pusher {pid}'s working directory");
    }
    // AND it ends by itself
    let start = Instant::now();
    while !pushers(&root).is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "the pusher did not end"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// `bay hook <event>` of the recorded Claude Code payload `name`, for `session`, run in `dir`.
fn hook(test_box: &TestBox, dir: &Path, event: &str, name: &str, session: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude-code-2.1.302")
        .join(name);
    let mut payload: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    payload["session_id"] = json!(session);
    payload["cwd"] = json!(dir);
    let mut child = test_box
        .bay_process(dir)
        .args(["hook", event])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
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
}

/// The paced pushers alive whose `-C` is under `root`: each one's pid, `-C` and working
/// directory.
fn pushers(root: &Path) -> Vec<(u32, PathBuf, PathBuf)> {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let args: Vec<String> = line
                .split(|byte| *byte == 0)
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect();
            let at = args.iter().position(|arg| arg == "-C")?;
            let dir = PathBuf::from(args.get(at + 1)?);
            let paced = args
                .windows(3)
                .any(|three| three[0] == "live" && three[1] == "push" && three[2] == "--paced");
            if !paced || !std::fs::canonicalize(&dir).is_ok_and(|dir| dir.starts_with(root)) {
                return None;
            }
            let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
            Some((pid, dir, cwd))
        })
        .collect()
}
