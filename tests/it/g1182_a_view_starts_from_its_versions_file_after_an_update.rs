//! G1182 (a fleet finding, 2026-12-14 00:51:55Z: the view shadow of a check on one commit read
//! "taskset: failed to execute <home>/.local/bin/bay (deleted)", exit 127, while its runner
//! waited to move to 0.7.120): a runner whose binary an update replaced starts a check's view
//! with the file its version kept, never with the running file's name. Linux names a replaced
//! running file `<path> (deleted)`, and that name no longer opens, so every view and view shadow
//! the runner started before it moved came out unknown. Every child bay a process starts is the
//! file [`bay::update::own_binary`] names, and the second test keeps it so.
//!
//! Guards to mutate: in `src/check/view_shadow.rs` `View::at`, name the running file
//! (`std::env::current_exe()`) as the view's program (the view does not start, and the shadow
//! differs); put `std::env::current_exe()` back at any site that starts a child bay, as
//! `src/sweeper.rs` `start` (the second test names the file).

// The running file's name is Linux's, and a view is FUSE in a user namespace.
#![cfg(target_os = "linux")]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::release_fixture::RetryBusy as _;
use crate::support::{self, TestBox, check_files, passing_result};

/// Whether this machine serves a view to a sandboxed check: `/dev/fuse`, `unshare -Urm` and
/// `bwrap` as the check sandbox.
fn views() -> bool {
    Path::new("/dev/fuse").exists()
        && Command::new("unshare")
            .args(["-Urm", "true"])
            .status()
            .is_ok_and(|status| status.success())
        && support::sandbox() == Some("bwrap")
}

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_runner_whose_binary_an_update_replaced_starts_a_view_from_its_versions_file() {
    if !views() {
        eprintln!("skipped: no /dev/fuse, no user namespace or no bwrap");
        return;
    }
    // GIVEN a box that shadows the check `tests` on a view, a change in the queue, and a runner
    // run once from the install path, held at its first Git call
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 120),
    );
    test_box.git_ok(
        test_box.path(),
        &["config", "--global", "bay.viewShadow", "tests"],
    );
    let runner = test_box.clone_of(&remote, "runner");
    let (_, view) = test_box.start_and_edit(&repo);
    let queued = test_box.bay_ok(&view, &["merge"]);
    assert_eq!(queued["decision"], "queued", "{queued}");
    std::fs::create_dir_all(test_box.local_bin()).unwrap();
    let installed = test_box.local_bin().join("bay");
    std::fs::copy(env!("CARGO_BIN_EXE_bay"), &installed).unwrap();
    // Only the runner's Git waits, and for at most a minute, so none outlives the test.
    test_box.wrap_git(
        "[ -n \"$G1182_HOLD\" ] && : > \"$G1182_HOLD.at\"\nn=0\nwhile [ -n \"$G1182_HOLD\" ] && [ ! -e \"$G1182_HOLD\" ] && [ $n -lt 1200 ]; do sleep 0.05; n=$((n + 1)); done",
    );
    let go = test_box.path().join("go");
    let said = test_box.path().join("runner.err");
    let mut child = once(&test_box, &installed, &runner, &go, &said);
    held(&go.with_extension("at"), &mut child, &said);

    // WHEN an update renames a new file over the install path, and the runner goes on
    let new = test_box.local_bin().join(".bay.new");
    std::fs::copy(env!("CARGO_BIN_EXE_bay"), &new).unwrap();
    std::fs::rename(&new, &installed).unwrap();
    std::fs::write(&go, "").unwrap();
    let start = Instant::now();
    while child.0.try_wait().unwrap().is_none() {
        assert!(
            start.elapsed() < Duration::from_secs(600),
            "the runner's pass did not end: {}",
            read(&said)
        );
        std::thread::sleep(Duration::from_millis(200));
    }

    // THEN its check ran again on a view, started from the file its version kept: the same
    // verdict, and no program named "(deleted)"
    let stderr = read(&said);
    let line = stderr
        .lines()
        .find(|line| line.contains("bay: check tests on ") && line.contains(" view shadow: "))
        .unwrap_or_else(|| panic!("no view shadow line: {stderr}"));
    assert!(
        line.contains("view shadow: same (verdict pass/pass;"),
        "{line}"
    );
    assert!(!stderr.contains("(deleted)"), "{stderr}");
}

/// Every place that starts a child bay names `update::own_binary`. The running file's name is
/// read only where bay means that file, or the install path: to watch it, to install from it, to
/// write it in a hook or a service, to know a process by it.
#[test]
fn every_child_bay_is_started_from_its_versions_file() {
    const NAMES_THE_RUNNING_FILE: &[&str] = &[
        "src/agent_pid.rs",
        "src/executor.rs",
        "src/git.rs",
        "src/host.rs",
        "src/install.rs",
        "src/service.rs",
        "src/update.rs",
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut named = Vec::new();
    let mut dirs = vec![root.join("src")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().map(Result::unwrap) {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let file = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if path.extension().is_some_and(|ext| ext == "rs")
                && !NAMES_THE_RUNNING_FILE.contains(&file.as_str())
                && std::fs::read_to_string(&path)
                    .unwrap()
                    .contains("current_exe()")
            {
                named.push(file);
            }
        }
    }
    named.sort();
    assert_eq!(
        named,
        Vec::<String>::new(),
        "these files name the running file; a child bay starts from update::own_binary()"
    );
}

/// `bay runner run --once` on `runner`, run from `installed` with this box's environment, its
/// Git calls held until `go` is there, its stderr in `said`.
fn once(test_box: &TestBox, installed: &Path, runner: &Path, go: &Path, said: &Path) -> Reaped {
    let base = test_box.bay(runner);
    let mut cmd = Command::new(installed);
    cmd.env_clear();
    for (key, value) in base.get_envs() {
        match value {
            Some(value) => cmd.env(key, value),
            None => cmd.env_remove(key),
        };
    }
    cmd.args(base.get_args())
        .args(["--json", "runner", "run", "--once"])
        .env("G1182_HOLD", go)
        .stdout(Stdio::null())
        .stderr(Stdio::from(File::create(said).unwrap()));
    Reaped(cmd.spawn_busy())
}

/// Waits until the runner's Git is held (`at` is there), for at most a minute.
fn held(at: &PathBuf, child: &mut Reaped, said: &Path) {
    let start = Instant::now();
    while !at.exists() {
        if let Some(status) = child.0.try_wait().unwrap() {
            panic!(
                "the runner ended ({status}) before its first Git call: {}",
                read(said)
            );
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the runner made no Git call: {}",
            read(said)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}
