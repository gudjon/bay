//! G1105: a runner whose binary an update replaced before the runner looked at it moves to the
//! new binary.
//!
//! A looping runner takes the file it runs as its own as it starts (`Binary::now`) and moves
//! when the file at that path changes. An update that renamed a release over the install path
//! before then left the runner naming the file that was gone (Linux names it `<path>
//! (deleted)`), which never changes: the runner stayed on its version, silent, until it was
//! restarted. G998's case met it on a loaded machine. Now such a runner watches the path it was
//! started from, and the file there is a change.
//!
//! Guard to mutate: `src/executor.rs` `Binary::of`: keep the running file's name (the runner
//! stays, and says nothing).

// The running file's name is Linux's, the new binary is a shell script, and the move is an
// `exec`.
#![cfg(target_os = "linux")]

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
fn a_runner_whose_binary_an_update_replaced_before_it_looked_moves_to_it() {
    // GIVEN a looping runner run from the install path, held at its first Git call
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
    // Only the runner's Git waits, and for at most a minute, so none outlives the test.
    test_box.wrap_git(
        "n=0\nwhile [ -n \"$G1105_HOLD\" ] && [ ! -e \"$G1105_HOLD\" ] && [ $n -lt 1200 ]; do sleep 0.05; n=$((n + 1)); done",
    );
    let go = test_box.path().join("go");
    let mut child = looping(&test_box, &installed, &runner, &go);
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

    // WHEN `bay update --version` installs a newer release before the runner looks at its
    // binary, and the runner then goes on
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
    std::fs::write(&go, "").unwrap();

    // THEN the runner moves to it after its first pass
    let ran = test_box.home.join(format!("ran-{NEWER}"));
    let start = Instant::now();
    let mut said = Vec::new();
    while !std::fs::read_to_string(&ran).is_ok_and(|args| args.contains("runner run")) {
        if let Some(status) = child.0.try_wait().unwrap() {
            panic!(
                "the runner ended ({status}) before it moved; it said:\n{}",
                said.join("\n")
            );
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the runner never moved to the release that replaced its binary; it said:\n{}",
            said.join("\n")
        );
        if let Ok(line) = receive.recv_timeout(Duration::from_millis(200)) {
            said.push(line);
        }
    }
}

/// The installed bay running a runner loop on `runner`, whose Git calls wait until `go` is
/// there.
fn looping(test_box: &TestBox, installed: &Path, runner: &Path, go: &Path) -> Reaped {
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
            .env("G1105_HOLD", go)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn_busy(),
    )
}
