//! G1040 (BACKLOG 443; a finding, 2026-12-02: the hook judged a push against the trunk of the
//! session's cwd, also when `git -C <dir>` pushed another repository, so from a tree whose trunk
//! is `dev` a push of another repository's `main` ran). A push is judged in the repository it
//! runs in: the cwd, moved by `git -C <dir>` and by a literal `cd <dir>` earlier in the line.
//!
//! Guard to mutate: in `src/deny.rs` `denied_git`, the `-C` join (keep the directory the line
//! stood in).

// Each case runs the hook as a process, with Git, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

use support::TestBox;

fn pre_tool(test_box: &TestBox, cwd: &Path, command: &str) -> (Option<i32>, String) {
    let payload = serde_json::json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command},
        "cwd": cwd,
    });
    let mut child = test_box
        .bay_process(cwd)
        .args(["hook", "tool.before"])
        .stdin(Stdio::piped())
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
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_push_is_judged_against_the_trunk_of_the_repository_it_runs_in() {
    // GIVEN two repositories: one whose trunk is `dev`, one whose trunk is `main`
    let test_box = TestBox::new();
    let on_dev = test_box.repo_any("on-dev");
    test_box.git_ok(&on_dev, &["config", "bay.main", "dev"]);
    let on_main = test_box.repo_any("on-main");
    for repo in [&on_dev, &on_main] {
        test_box.seed_trunk(repo, &[("src/a.rs", "fn a() {}\n")]);
    }
    let cases = [
        (&on_dev, &on_main, "dev", "main"),
        (&on_main, &on_dev, "main", "dev"),
    ];
    for (cwd, other, cwd_trunk, other_trunk) in cases {
        let other = other.display();
        // WHEN the agent in one pushes the other's trunk there, or its own trunk here
        // THEN each push is denied
        for command in [
            format!("git -C '{other}' push origin HEAD:{other_trunk}"),
            format!("cd '{other}' && git push origin HEAD:{other_trunk}"),
            format!(
                "mkdir '{other}/new' && cd '{other}/new' && git push origin HEAD:{other_trunk}"
            ),
            format!("bash -c \"git -C '{other}' push origin HEAD:{other_trunk}\""),
            format!("git push origin HEAD:{cwd_trunk}"),
        ] {
            let (code, reason) = pre_tool(&test_box, cwd, &command);
            assert_eq!(code, Some(2), "{command} was allowed");
            assert!(
                reason.contains("bay denies a push of main"),
                "{command}: {reason}"
            );
        }
        // WHEN it pushes, in the other, a branch named as its own trunk is
        // THEN the push runs: it is not the other's trunk
        for command in [
            format!("git -C '{other}' push origin HEAD:{cwd_trunk}"),
            format!("cd '{other}' && git push origin HEAD:{cwd_trunk}"),
        ] {
            let (code, reason) = pre_tool(&test_box, cwd, &command);
            assert_eq!(code, Some(0), "{command}: {reason}");
        }
    }
}
