//! G980 (BACKLOG 404, a fleet finding, 2026-11-29: `bay runner drain` asked to take a runner out
//! of service returned ok, and its service started the runner again 15 s later). `bay runner
//! drain --hold` keeps the drain file: the runner stops passes at the drain point and stays
//! stopped, and a runner started on a clone that holds the file runs no pass from its start, until
//! `bay runner drain --cancel` takes the file away.
//!
//! Guards to mutate: in `src/executor/drain.rs`, `Drain::holds` always false (the runner lands
//! while held, or stops and takes the file away), and the wait loop of `Drain::hold` (it goes on
//! at once).

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use support::{TestBox, result_json};

/// What a runner says once it holds.
const HELD: &str = "bay runner: held";

/// One pre check `tests`.
const POLICY: &str = "revision = 1\n\n[[check]]\nid = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\n";

/// The adapter: one unit, a pass.
const ADAPTER: &str = r#"#!/bin/sh
req=$(cat)
commit=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\1/p')
tree=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\2/p')
printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"selected":1,"completed":1},"checks":[{"id":"t1","verdict":"pass"}]}' "$commit" "$tree"
"#;

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Whether `done` holds within `limit`.
fn within(limit: Duration, done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// Starts change `name` on `src`, adds a file there, and queues it without waiting: the
/// change's id.
fn queue(test_box: &TestBox, repo: &Path, name: &str) -> String {
    let started = test_box.bay_ok(repo, &["start", name, "--paths", "src"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src").join(name), "x\n").unwrap();
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");
    started["change"].as_str().unwrap().to_owned()
}

#[test]
fn a_held_runner_stays_stopped_across_a_restart_until_the_hold_is_taken_back() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let files = vec![
        ("scripts/bay-check".to_owned(), ADAPTER.to_owned()),
        (".bay/policy.toml".to_owned(), POLICY.to_owned()),
    ];
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let executor = test_box.clone_of(&remote, "executor");

    // A hold asked before the runner starts: the file names it.
    let asked = test_box.bay_ok(&executor, &["runner", "drain", "--hold"]);
    assert_eq!(asked["detail"]["drain"]["asked"]["hold"], true, "{asked}");
    assert!(
        asked["say"].as_str().unwrap().contains("stays stopped"),
        "{asked}"
    );
    let file = PathBuf::from(asked["detail"]["drain"]["path"].as_str().unwrap());
    let one = queue(&test_box, &repo, "one");

    // A runner started on the held clone runs no pass: it lives, lands nothing and keeps the file.
    let log = test_box.path().join("runner.log");
    let mut child = Reaped(
        test_box
            .bay_process(&executor)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let said = || std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        within(Duration::from_secs(30), || said().contains(HELD)),
        "{}",
        said()
    );
    std::thread::sleep(Duration::from_secs(4));
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "the held runner ended: {}",
        said()
    );
    assert!(
        !test_box.trunk_change_ids(&remote).contains(&one),
        "{}",
        said()
    );
    assert!(file.exists(), "{}", said());

    // The hold taken back: the same runner goes on and lands `one`.
    let taken = test_box.bay_ok(&executor, &["runner", "drain", "--cancel"]);
    assert_eq!(taken["detail"]["cancelled"], true, "{taken}");
    assert!(
        within(Duration::from_secs(90), || test_box
            .trunk_change_ids(&remote)
            .contains(&one)),
        "one never lands once the hold is taken back: {}",
        said()
    );

    // A hold asked of the running runner: it stops passes at its drain point and stays alive.
    test_box.bay_ok(&executor, &["runner", "drain", "--hold"]);
    assert!(
        within(Duration::from_secs(60), || said().matches(HELD).count()
            >= 2),
        "{}",
        said()
    );
    let two = queue(&test_box, &repo, "two");
    std::thread::sleep(Duration::from_secs(5));
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "the held runner ended: {}",
        said()
    );
    assert!(
        !test_box.trunk_change_ids(&remote).contains(&two),
        "{}",
        said()
    );
    assert!(file.exists(), "{}", said());
}
