//! G1205. A serving origin waits while its directory is gone, and does not exit.
//!
//! In drill 2 of the peer takeover (2026-12-17) an origin's directory was renamed for 10 min.
//! `bay host serve` read no repository there, exited, and its supervisor started it again each
//! few seconds: 116 restarts on one box, 10 in 51 s on the other. Now a serve whose directory
//! is gone says so once, waits, and on the directory's return says so and begins again, as a
//! new serve would: its first pass after the return takes main again.
//!
//! G1206: a ref write that runs when the directory goes away leaves its lock there, and after the
//! return git takes no ref write that lock covers. bay unlinks no lock (G128), so the serve names
//! each one that is older than the moment the directory went.
//!
//! Mutations that fail it: drop the `path.exists()` wait in `origin::run_serve` (the serve
//! exits while the directory is gone); make `origin::locks_from_before` find no lock.

#![cfg(unix)]

use std::io::BufRead as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::release_fixture::RetryBusy as _;
use crate::support::{TestBox, check_files, formats, passing_result};

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn eventually(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "never: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Removes each lock file a git write left in the repository `dir`: at its top, in `refs/` and in
/// `reftable/`. The locks bay keeps in `bay/` stay.
fn remove_git_locks(dir: &Path) {
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let top = folder == dir;
            if path.is_dir() {
                if !top || path.ends_with("refs") || path.ends_with("reftable") {
                    folders.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "lock") {
                std::fs::remove_file(&path).unwrap();
            }
        }
    }
}

/// What `child` says on its stderr, read as it says it, and the thread that reads it.
fn listen(child: &mut Reaped) -> (Arc<Mutex<String>>, std::thread::JoinHandle<()>) {
    let said = Arc::new(Mutex::new(String::new()));
    let heard = Arc::clone(&said);
    let stderr = child.0.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            let mut heard = heard.lock().unwrap();
            heard.push_str(&line);
            heard.push('\n');
        }
    });
    (said, reader)
}

/// The value of `name` in the bare repository `bare`, `None` when it has none.
fn value(test_box: &TestBox, bare: &Path, name: &str) -> Option<String> {
    let out = test_box
        .git(test_box.path())
        .arg(format!("--git-dir={}", bare.display()))
        .args(["rev-parse", "--verify", "-q", name])
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap().trim().to_owned())
}

#[test]
fn a_serve_waits_for_its_directory_and_begins_again_when_it_is_back() {
    let test_box = TestBox::new();
    let hosted = test_box.bare_any("hosted.git");
    let origin = test_box.path().join("origin.git");
    let cut = test_box.path().join("origin.git.cut");
    let (object_format, _) = formats();
    test_box.bay_ok(
        test_box.path(),
        &[
            "host",
            origin.to_str().unwrap(),
            "--object-format",
            &object_format,
            "--upstream",
            hosted.to_str().unwrap(),
        ],
    );
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &hosted);
    let trunk = test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );

    let path = format!("{}:/bin:/usr/bin", test_box.fakebin.display());
    let mut child = Reaped(
        Command::new(env!("CARGO_BIN_EXE_bay"))
            .arg("-C")
            .arg(test_box.path())
            .args(["host", "serve", origin.to_str().unwrap()])
            .env_clear()
            .env("PATH", path)
            .env("HOME", &test_box.home)
            .env("GIT_CONFIG_GLOBAL", &test_box.global_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", test_box.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn_busy(),
    );
    let (said, reader) = listen(&mut child);
    let says = |what: &str| said.lock().unwrap().contains(what);
    eventually("the origin's first pass takes main", || {
        value(&test_box, &origin, "refs/heads/main").as_deref() == Some(trunk.as_str())
    });

    // The directory goes away, as in a drill's cut. While it is gone, the serve runs on.
    std::fs::rename(&origin, &cut).unwrap();
    eventually("the serve says its directory is gone", || {
        says("is gone: serve waits for it (G1205)")
    });
    std::thread::sleep(Duration::from_secs(4));
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "the serve exited while its directory was gone"
    );

    // A ref write that ran at the rename failed, and its lock stays in the moved directory: git
    // removes no lock it did not take, and bay unlinks none (G128). The serve now only waits and
    // runs no git, so each such lock is stale, and the cut's owner removes it, as a drill's would.
    remove_git_locks(&cut);
    // While it is gone, its main is removed, so only a new pass after the return takes it.
    let removed = test_box
        .git(test_box.path())
        .arg(format!("--git-dir={}", cut.display()))
        .args(["update-ref", "-d", "refs/heads/main"])
        .status()
        .unwrap();
    assert!(removed.success());
    // G1206: on the return the serve names a lock left from before the cut. This one stands in
    // for the write a cut can catch; it is an hour old, so the line names it whatever the race did.
    std::fs::File::create(cut.join("reftable/tables.list.lock"))
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    std::fs::rename(&cut, &origin).unwrap();
    eventually("the serve names the lock left from before the cut", || {
        says("reftable/tables.list.lock is from before the directory went away")
    });
    std::fs::remove_file(origin.join("reftable/tables.list.lock")).unwrap();
    eventually(
        "the serve's first pass after the return takes main again",
        || value(&test_box, &origin, "refs/heads/main").as_deref() == Some(trunk.as_str()),
    );
    assert!(child.0.try_wait().unwrap().is_none(), "the serve exited");

    let _ = child.0.kill();
    let _ = child.0.wait();
    reader.join().unwrap();
    let said = said.lock().unwrap().clone();
    assert_eq!(
        said.matches("is gone: serve waits for it (G1205)").count(),
        1,
        "the serve says once that its directory is gone: {said}"
    );
    assert!(
        said.contains("is back after") && said.contains("serve begins again (G1205)"),
        "{said}"
    );
}
