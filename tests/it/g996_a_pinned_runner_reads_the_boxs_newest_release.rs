//! G996 (BACKLOG 415): a pinned runner reads the newest release the box recorded.
//!
//! A pinned box runs a newer version only when it is the newest release a check recorded. A
//! runner whose service sets its own `XDG_STATE_HOME` read only its own state, so a `bay update`
//! that recorded the new release in the box's default state (`~/.local/state/bay`) did not move
//! it: it said it keeps running its version until its pin allows the new one, and moved only
//! after its own hourly check, up to an hour after every other process on the box. Now the
//! newest of both states counts, and the runner moves in the pass its binary changes.
//!
//! Guard to mutate: `src/update.rs` `newest_recorded`: read only this process's state (the
//! runner says it keeps running its version, and stays).

// The new binary is a shell script, and the move is an `exec`: Unix only.
#![cfg(unix)]

use std::io::BufRead as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::release_fixture::RetryBusy as _;
use crate::support::{TestBox, check_files, passing_result};

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The release the box's default state names: a bay that answers this version, takes every
/// command and exits at once, so a runner that moved to it ends.
const NEW_RELEASE: &str = "#!/bin/sh\nfor a in \"$@\"; do\n  [ \"$a\" = --version ] && { echo 'bay 9.0.0'; exit 0; }\ndone\nexit 0\n";

#[test]
fn a_pinned_runner_with_its_own_state_moves_to_the_release_the_box_recorded() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let runner = test_box.clone_of(&remote, "runner");
    std::fs::create_dir_all(test_box.local_bin()).unwrap();
    let installed = test_box.local_bin().join("bay");
    std::fs::copy(env!("CARGO_BIN_EXE_bay"), &installed).unwrap();
    // The runner's own state saw an older release an hour ago; `bay update` on the box just
    // recorded 9.0.0 in the default state. Both checks are recent, so neither starts another.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let own_state = test_box.path().join("runner-state");
    record(&own_state.join("bay"), now, "8.9.0");
    record(&test_box.home.join(".local/state/bay"), now, "9.0.0");
    let mut child = looping(&test_box, &installed, &runner, &own_state);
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
    // Let the first pass start on the build, then put the new release in under it.
    std::thread::sleep(Duration::from_secs(2));
    let swapped = test_box.path().join("bay-new-release");
    std::fs::write(&swapped, NEW_RELEASE).unwrap();
    std::fs::set_permissions(
        &swapped,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    std::fs::rename(&swapped, &installed).unwrap();

    let start = Instant::now();
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success(), "the runner moved but ended {status}");
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the runner never moved to the release the box recorded"
        );
        if let Ok(line) = receive.recv_timeout(Duration::from_millis(200)) {
            assert!(
                !line.contains("keeps running bay"),
                "the pinned runner read only its own state: {line}"
            );
        }
    }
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

/// The installed bay running a runner loop on `runner` with its own state in `state`, pinned
/// far below the release, as a pinned box's runner service runs it.
fn looping(test_box: &TestBox, installed: &Path, runner: &Path, state: &Path) -> Reaped {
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
            .env("XDG_STATE_HOME", state)
            .env("GIT_CONFIG_GLOBAL", &test_box.global_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", test_box.path())
            .env(
                "BAY_TEST_USERNS_RESTRICT",
                test_box.path().join("userns-restrict"),
            )
            .env("BAY_UPDATE_VERSION", "0.0.1")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn_busy(),
    )
}
