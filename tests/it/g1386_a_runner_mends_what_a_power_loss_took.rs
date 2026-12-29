//! G1386, G1387, G1388 (seen 2026-12-29: two machines lost power). A runner's clone came back with
//! its newest ref tables and objects empty, and its service started it 1,373 times in four hours
//! on files its remote still held. A Git that ended with the machine leaves its locks too, and
//! each later write finds them taken for good.
//!
//! Guards to mutate, all in `mend`: `runner_clone` returns at once (the clone stays damaged);
//! `drop_hollow_refs` as none (a ref whose object no remote holds stays, and each read of it fails); the
//! fetch by id in `mend` (a lost object behind a whole ref stays lost); `unlock` as none, or without
//! its bound (a lock since the start goes too), or `LOCKED` as every name (another tool's lock goes);
//! `sync_writes` in `install`, and `core.fsync` in `host::run_init`.

#![cfg(target_os = "linux")]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};

use serde_json::json;

use crate::support::{TestBox, formats, result_json, unchecked_files};

/// This machine started just now, as far as bay can tell.
const BOOTED_NOW: (&str, &str) = ("BAY_TEST_LOOK_BOOTED_NOW", "1");

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Leaves a lock file at `lock`, last written ten minutes ago.
fn leave(lock: &Path) {
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::File::create(lock)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_mins(10))
        .unwrap();
}

/// The lock a write of `name` takes in the Git folder `git_dir`.
fn lock_of(git_dir: &Path, name: &str) -> PathBuf {
    if git_dir.join("reftable").is_dir() {
        git_dir.join("reftable/tables.list.lock")
    } else {
        git_dir.join(format!("{name}.lock"))
    }
}

fn empty(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(path, "").unwrap();
}

/// The loose object `id` of the Git folder `git_dir`.
fn object(git_dir: &Path, id: &str) -> PathBuf {
    git_dir.join("objects").join(&id[..2]).join(&id[2..])
}

/// A runner's clone that holds main's first commit in a pack, and the two after it loose, as a
/// small fetch leaves them. Returns the remote, the clone, and the ids of the middle commit and of
/// a file only it has.
fn clone_with_loose_tail(test_box: &TestBox) -> (PathBuf, PathBuf, [String; 2]) {
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let remote = test_box.path().join("repo-remote.git");
    let clone = test_box.path().join("runner");
    test_box.git_ok(
        test_box.path(),
        &[
            "clone",
            "-q",
            "--no-local",
            &format!("--ref-format={}", formats().1),
            remote.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    std::fs::write(repo.join("middle.txt"), "only here\n").unwrap();
    test_box.git_ok(&repo, &["add", "middle.txt"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "middle"]);
    let middle = [
        test_box.git_ok(&repo, &["rev-parse", "HEAD"]),
        test_box.git_ok(&repo, &["rev-parse", "HEAD:middle.txt"]),
    ];
    test_box.git_ok(&repo, &["rm", "-q", "middle.txt"]);
    test_box.git_ok(&repo, &["commit", "-q", "-m", "last"]);
    test_box.git_ok(&repo, &["push", "-q", "origin", "main"]);
    test_box.git_ok(&clone, &["fetch", "-q", "origin"]);
    (remote, clone, middle)
}

/// Runs a looping runner in `clone` on a machine that has just started, until its first pass has
/// published its presence; returns what it said.
fn first_pass(test_box: &TestBox, remote: &Path, clone: &Path) -> String {
    let log = test_box.path().join("runner.log");
    let to = std::fs::File::create(&log).unwrap();
    let mut child = Reaped(
        test_box
            .bay_process(clone)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .env(BOOTED_NOW.0, BOOTED_NOW.1)
            .stdout(to.try_clone().unwrap())
            .stderr(to)
            .spawn()
            .unwrap(),
    );
    let said = || std::fs::read_to_string(&log).unwrap_or_default();
    let start = Instant::now();
    while test_box
        .git_ok(remote, &["for-each-ref", "refs/bay/executor"])
        .is_empty()
    {
        assert!(
            start.elapsed() < Duration::from_mins(1) && child.0.try_wait().unwrap().is_none(),
            "the runner made no pass: {}",
            said()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(child);
    said()
}

/// Every object main reaches is in the clone: nothing here may ask the remote.
fn assert_whole(test_box: &TestBox, remote: &Path, clone: &Path, said: &str) {
    let main = test_box.git_ok(remote, &["rev-parse", "refs/heads/main"]);
    let out = test_box
        .git(clone)
        .args(["rev-list", "--objects", "refs/remotes/origin/main"])
        .output()
        .unwrap();
    let listed = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && listed.starts_with(&main),
        "{listed}{}: {said}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_runner_starts_on_a_clone_whose_newest_refs_and_objects_are_empty() {
    let test_box = TestBox::new();
    let (remote, clone, [middle, _]) = clone_with_loose_tail(&test_box);
    let git_dir = clone.join(".git");

    // GIVEN every loose object, the newest table or loose refs empty, and a ref lock left
    let mut lost = 0;
    for dir in std::fs::read_dir(git_dir.join("objects"))
        .unwrap()
        .flatten()
    {
        if dir.file_name().len() == 2 {
            for file in std::fs::read_dir(dir.path()).unwrap().flatten() {
                empty(&file.path());
                lost += 1;
            }
        }
    }
    assert!(lost > 3 && object(&git_dir, &middle).is_file(), "{lost}");
    if formats().1 == "reftable" {
        let tables = git_dir.join("reftable");
        let listing = std::fs::read_to_string(tables.join("tables.list")).unwrap();
        empty(&tables.join(listing.lines().last().unwrap()));
    } else {
        empty(&git_dir.join("refs/remotes/origin/main"));
    }
    let lock = lock_of(&git_dir, "refs/remotes/origin/main");
    leave(&lock);

    // WHEN the runner starts THEN it makes its pass on a whole clone, and says what it did
    let said = first_pass(&test_box, &remote, &clone);
    assert!(said.contains("mended this clone"), "{said}");
    assert!(said.contains(lock.to_str().unwrap()), "{said}");
    assert_whole(&test_box, &remote, &clone, &said);

    // AND it deleted nothing: the lost files are aside
    let aside = std::fs::read_dir(git_dir.join("bay/lost")).unwrap().count();
    assert!(aside > 0, "{said}");
}

#[test]
fn a_runner_fetches_a_lost_object_behind_a_whole_ref() {
    let test_box = TestBox::new();
    let (remote, clone, middle) = clone_with_loose_tail(&test_box);
    let git_dir = clone.join(".git");
    for id in &middle {
        empty(&object(&git_dir, id));
    }
    // A ref of the clone's own to a commit that no remote holds: nothing can bring it back.
    let own = test_box.git_ok(&clone, &["commit-tree", "-m", "own", "origin/main^{tree}"]);
    test_box.git_ok(&clone, &["update-ref", "refs/own/unsent", &own]);
    empty(&object(&git_dir, &own));

    let said = first_pass(&test_box, &remote, &clone);
    assert!(said.contains("mended this clone"), "{said}");
    assert_whole(&test_box, &remote, &clone, &said);
    let left = test_box.git_ok(&clone, &["for-each-ref", "--format=%(refname)", "refs/own"]);
    assert!(left.is_empty(), "{left}: {said}");
}

#[test]
fn a_runner_leaves_a_whole_clone_as_it_is() {
    let test_box = TestBox::new();
    let (remote, clone, _) = clone_with_loose_tail(&test_box);
    let said = first_pass(&test_box, &remote, &clone);
    assert!(
        !said.contains("mended") && !said.contains("took away"),
        "{said}"
    );
    assert!(!clone.join(".git/bay/lost").exists(), "{said}");
}

#[test]
fn an_origin_takes_away_a_lock_from_before_the_machine_started() {
    let test_box = TestBox::new();
    let hosted = test_box.bare_any("hosted.git");
    let origin = test_box.path().join("origin.git");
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
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let lock = lock_of(&origin, "refs/heads/main");
    let foreign = origin.join("site.lock");
    leave(&lock);
    leave(&foreign);

    // WHEN it serves on a machine that started after the lock was written
    let (code, said) = result_json(
        test_box
            .bay(test_box.path())
            .args(["host", "serve", origin.to_str().unwrap(), "--once"])
            .env(BOOTED_NOW.0, BOOTED_NOW.1),
    );

    // THEN it takes the hosted main in, and leaves a lock that is not Git's
    assert_eq!(code, 0, "{said}");
    assert!(!lock.exists() && foreign.exists(), "{said}");
    assert_eq!(
        test_box.git_bare(&origin, &["rev-parse", "refs/heads/main"]),
        test_box.git_ok(&repo, &["rev-parse", "HEAD"])
    );
}

/// What `bay hook session.start` says in `dir`, with `envs`.
fn session_start(test_box: &TestBox, dir: &Path, envs: &[(&str, &str)]) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude-code-2.1.302/01-SessionStart.json");
    let mut payload: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    payload["session_id"] = json!("s-a");
    payload["cwd"] = json!(dir);
    let mut child = test_box
        .bay_process(dir)
        .args(["hook", "session.start"])
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(payload.to_string().as_bytes()).unwrap();
    drop(stdin);
    String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned()
}

#[test]
fn a_session_starts_without_the_locks_of_before_the_machine_started() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let home = test_box.path().join("home");
    test_box.git_ok(
        &repo,
        &["worktree", "add", "-q", "--detach", home.to_str().unwrap()],
    );
    let lock = repo.join(".git/worktrees/home/index.lock");
    leave(&lock);

    // One written since the machine started may be a live write's: it stays.
    let said = session_start(&test_box, &home, &[]);
    assert!(lock.exists() && !said.contains("took away"), "{said}");

    let said = session_start(&test_box, &home, &[BOOTED_NOW]);
    assert!(!lock.exists(), "{said}");
    assert!(said.contains("took away 1 Git lock file"), "{said}");
}

#[test]
fn a_host_and_an_installed_clone_sync_what_they_write() {
    let test_box = TestBox::new();
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    assert_eq!(
        test_box.git_bare(&host, &["config", "core.fsync"]),
        "committed"
    );
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    test_box.bay_ok(&repo, &["install"]);
    assert_eq!(
        test_box.git_ok(&repo, &["config", "--local", "core.fsync"]),
        "committed"
    );
}
