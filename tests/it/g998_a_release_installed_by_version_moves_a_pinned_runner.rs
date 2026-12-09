//! G998 (BACKLOG 417): a release installed by `bay update --version` moves a pinned runner.
//!
//! A pinned box runs a newer version only when it is the newest release the box recorded
//! (G996). Only a check of the release list recorded one: `bay update --version V` downloaded
//! and verified V but recorded nothing, so a pinned box's runners said they keep running their
//! version until its pin allows V, and moved only after their own hourly check. Now a release
//! `--version` verified is recorded as the newest when it is newer than the one recorded, and
//! when the last check ran stays as it was.
//!
//! Guard to mutate: `src/update.rs` `run`: drop the call of `State::raise_newest` (the runner
//! says it keeps running its version, and stays).

// The new binary is a shell script, and the move is an `exec`: Unix only.
#![cfg(unix)]

use std::io::BufRead as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::release_fixture::{Fixture, RetryBusy as _};
use crate::support::{TestBox, check_files, passing_result, result_json};

const NEWER: &str = "9.0.0";

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_pinned_runner_moves_to_the_release_bay_update_version_installed() {
    // GIVEN a box pinned far below the release, whose last check (now) recorded an older newest
    // release, and a looping runner run from the install path
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let runner = test_box.clone_of(&remote, "runner");
    let pinned = Command::new("git")
        .args(["config", "--file"])
        .arg(&test_box.global_config)
        .args(["bay.updateVersion", "0.0.1"])
        .status()
        .unwrap();
    assert!(pinned.success());
    std::fs::create_dir_all(test_box.local_bin()).unwrap();
    let installed = test_box.local_bin().join("bay");
    std::fs::copy(env!("CARGO_BIN_EXE_bay"), &installed).unwrap();
    let state_dir = test_box.home.join(".local/state/bay");
    let checked_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    record(&state_dir, checked_at, "8.9.0");
    let mut child = looping(&test_box, &installed, &runner);
    let (lines, receive) = std::sync::mpsc::channel();
    let stderr = child.0.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            let _ = lines.send(line);
        }
    });

    // WHEN `bay update --version` installs a newer release
    let fixture = Fixture::new();
    fixture.release(NEWER, NEWER, None);
    let key = Fixture::public_line(&fixture.path().join("keys/release"));
    let (code, updated) = result_json(
        test_box
            .bay(&repo)
            .args(["update", "--version", NEWER])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .env(
                "BAY_TEST_RELEASE_URL",
                format!("file://{}", fixture.path().join("release").display()),
            )
            .env("BAY_TEST_RELEASE_KEY", key),
    );
    assert_eq!(code, 0, "{updated}");

    // THEN the pinned runner moves to it in the pass its binary changes
    let ran = test_box.home.join(format!("ran-{NEWER}"));
    let start = Instant::now();
    // What the runner said, so a runner that stays says why.
    let mut said = Vec::new();
    while !std::fs::read_to_string(&ran).is_ok_and(|args| args.contains("runner run")) {
        if let Some(status) = child.0.try_wait().unwrap() {
            panic!(
                "the pinned runner ended ({status}) before it moved; it said:\n{}",
                said.join("\n")
            );
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the pinned runner never moved to the release bay update installed; it said:\n{}",
            said.join("\n")
        );
        if let Ok(line) = receive.recv_timeout(Duration::from_millis(200)) {
            assert!(
                !line.contains("keeps running bay"),
                "the pinned runner waits for its own check: {line}"
            );
            said.push(line);
        }
    }

    // AND the box records it as the newest release, its last check unchanged
    let state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(state_dir.join("update.json")).unwrap())
            .unwrap();
    assert_eq!(state["newest"], NEWER, "{state}");
    assert_eq!(state["checked_at"], checked_at, "{state}");
}

#[test]
fn a_release_older_than_the_recorded_newest_leaves_the_record() {
    // GIVEN a box whose last check recorded a release newer than the one asked for
    let fixture = Fixture::new();
    fixture.release(NEWER, NEWER, None);
    let checked_at = fixture.checked_ago(600);
    record(fixture.state_file().parent().unwrap(), checked_at, "9.5.0");

    // WHEN `bay update --version` installs the older release
    let (code, result) = fixture.update(fixture.path(), &["--version", NEWER]);
    assert_eq!(code, 0, "{result}");

    // THEN the record still names the newer release and the same check
    let state = fixture.state().unwrap();
    assert_eq!(state["newest"], "9.5.0", "{state}");
    assert_eq!(state["checked_at"], checked_at, "{state}");
}

/// A check's record in `dir`: when it ran and the newest release it saw.
fn record(dir: &Path, at: u64, newest: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("update.json"),
        format!(r#"{{"checked_at":{at},"newest":"{newest}"}}"#),
    )
    .unwrap();
}

/// The installed bay running a runner loop on `runner` with the box's default state, as a
/// pinned box's runner service runs it.
fn looping(test_box: &TestBox, installed: &Path, runner: &Path) -> Reaped {
    let path = format!(
        "{}:{}:/bin:/usr/bin",
        test_box.fakebin.display(),
        test_box.local_bin().display()
    );
    Reaped(
        Command::new(installed)
            .arg("-C")
            .arg(runner)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env_clear()
            .env("PATH", path)
            .env("HOME", &test_box.home)
            .env("GIT_CONFIG_GLOBAL", &test_box.global_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", test_box.path())
            .env(
                "BAY_TEST_USERNS_RESTRICT",
                test_box.path().join("userns-restrict"),
            )
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn_busy(),
    )
}
