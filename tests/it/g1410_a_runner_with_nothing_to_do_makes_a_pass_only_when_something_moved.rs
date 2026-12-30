//! G1410 (a reading of one server, 2026-12-30: a looping runner made a whole pass each interval,
//! about 37,000 Git calls an hour for one repository, 322 passes in a row that ran nothing). After
//! a pass that ran nothing over an empty line, a looping runner lists once an interval the refs a
//! pass acts on, and makes the next pass when one moved, or at the latest every sixth interval. Its
//! presence goes on meanwhile, and a change submitted then is taken within an interval or two.
//!
//! Guards to mutate: in `src/executor.rs`, `idle` always false (a pass each interval); in
//! `src/executor/quiet.rs` `wait`, the comparison with `before` left out (the change waits out the
//! longest wait), `publish_beside` left out (the presence stands still), `ends` left out (a
//! drain waits for the interval's end), `room` left out (a post check the box's load held back
//! waits out the longest wait), or `most` left out (no pass comes by the clock); in `src/executor.rs`, `leaves` left out of the
//! wait for the line (a drain that comes just after a pass waits out the interval), or `seen_here`
//! left out of `leaves` (passes with no pause while a drain waits for a post check); in `idle` again,
//! `parked.2` or `untaken` left out (a ref the pass could not read waits as long); in `listed`, main named with every other branch (Git asks the hosted remote, which an origin keeps
//! bay's refs off), or the branches left out (one waits out the longest wait).

#![cfg(unix)]

use crate::g822_a_post_check_runs_on_one_live_runner::{land, runs_of, two_runners_with};
use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::serve_once;
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring_with;
use crate::support;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// The runner's config: it merges the branches of these names (G1390).
const BRANCHES: &str = "[runner]\nmerge_branches = [\"merge/*\"]\n";

/// Long before a minute, the longest quiet wait, is over. It bounds when a runner begins, never when
/// it is done: a merge that takes 2 s took 30 s more on a box whose disk was busy (2026-12-30).
const SOON: Duration = Duration::from_secs(45);

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Whether `done` holds within `limit`.
fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// Every pass the runner of the clone at `executor` counted in its timing lines (G1062).
fn passes(executor: &Path) -> u64 {
    let Ok(days) = std::fs::read_dir(executor.join(".git/bay/spent")) else {
        return 0;
    };
    days.flatten()
        .flat_map(|day| {
            std::fs::read_to_string(day.path())
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .collect::<Vec<Value>>()
        })
        .filter(|line| line["command"] == "runner")
        .filter_map(|line| line["parts"]["passes"].as_u64())
        .sum()
}

/// A looping runner of the clone at `executor`; each pass writes its timing line at once.
fn looping(test_box: &TestBox, executor: &Path, interval_s: &str) -> Reaped {
    Reaped(
        test_box
            .bay_process(executor)
            .args(["--json", "runner", "run", "--interval-s", interval_s])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .env("BAY_TEST_SPENT_EVERY_S", "0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

/// A repository with one check, whose runner merges `merge/*`, and a looping runner of it with no
/// work: the test box, the repository, the runner's clone and the runner.
fn idle_runner(interval_s: &str) -> (TestBox, PathBuf, PathBuf, Reaped) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let mut files = check_files("", &passing_result(1), 1, 60);
    files.push((".bay/config.toml".to_owned(), BRANCHES.to_owned()));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let executor = test_box.clone_of(&test_box.path().join("repo-remote.git"), "executor");
    let child = looping(&test_box, &executor, interval_s);
    (test_box, repo, executor, child)
}

/// Whether the runner begins `change`, just submitted to `bare`, long before a minute, the
/// longest quiet wait, is over: its take is the next commit of the change's record.
fn begins_soon(test_box: &TestBox, bare: &Path, change: &str) -> bool {
    let record = format!("refs/bay/changes/{change}");
    let head = || test_box.git_bare(bare, &["for-each-ref", "--format=%(objectname)", &record]);
    let submitted = head();
    within(SOON, || {
        head() != submitted || test_box.trunk_change_ids(bare).contains(&change.to_owned())
    })
}

/// The runner's presence as the remote holds it now.
fn presence(test_box: &TestBox) -> String {
    let remote = test_box.path().join("repo-remote.git");
    test_box.git_bare(
        &remote,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/bay/executor/",
        ],
    )
}

/// Waits until the runner is in its quiet wait: its first pass does the work of a start, the second
/// runs nothing, and a listing of the remote goes before the third.
fn settled(executor: &Path) -> u64 {
    assert!(
        within(Duration::from_secs(150), || passes(executor) >= 3),
        "the runner makes no passes"
    );
    passes(executor)
}

#[test]
fn an_idle_runner_makes_a_pass_every_sixth_interval() {
    let (_test_box, _repo, executor, _child) = idle_runner("2");
    let before = settled(&executor);
    let began = Instant::now();
    // One pass by the clock comes, and soon after it another.
    assert!(
        within(Duration::from_secs(60), || passes(&executor) >= before + 2),
        "no pass comes by the clock"
    );
    let took = began.elapsed();
    assert!(
        took >= Duration::from_secs(16),
        "two more passes in {took:?}, not twelve seconds apart"
    );
}

#[test]
fn an_idle_runners_presence_goes_on_with_no_pass() {
    // GIVEN a runner in its quiet wait, which lasts a minute
    let (test_box, _repo, executor, _child) = idle_runner("10");
    let before = settled(&executor);
    // THEN its presence goes on, with no pass, at every second look (G1413): the first change may
    // be that pass's own write
    for _ in 0..2 {
        let said = presence(&test_box);
        assert!(
            within(Duration::from_secs(28), || presence(&test_box) != said),
            "its presence stands still"
        );
    }
    assert_eq!(
        passes(&executor),
        before,
        "it made a pass with nothing to do"
    );
}

#[test]
fn a_change_submitted_to_an_idle_runner_is_taken_at_once() {
    // GIVEN a runner in its quiet wait, which would last a minute
    let (test_box, repo, executor, _child) = idle_runner("10");
    settled(&executor);
    // WHEN a change is submitted, THEN the runner begins it long before that minute is over
    let (one, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");
    let remote = test_box.path().join("repo-remote.git");
    assert!(
        begins_soon(&test_box, &remote, &one),
        "the change waits out the quiet wait"
    );
}

/// An origin in `main` mode keeps bay's refs off its hosted remote: the listing must ask it.
#[test]
fn a_change_an_origin_alone_holds_is_taken_at_once() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring_with(&test_box, BRANCHES, None);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "main"]);
    test_box.git_bare(&origin, &["config", "bay.mainQuietS", "0"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "main", "{served}");
    let executor = test_box.clone_of(&hosted, "executor");
    let _child = looping(&test_box, &executor, "10");
    settled(&executor);
    let (one, view) = test_box.start_and_edit(&repo);
    let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{queued}");
    assert!(
        begins_soon(&test_box, &origin, &one),
        "the change waits out the quiet wait"
    );
}

/// A branch plain Git pushed moves none of bay's refs.
#[test]
fn a_branch_pushed_to_an_idle_runner_is_taken_at_once() {
    let (test_box, _repo, executor, _child) = idle_runner("10");
    let remote = test_box.path().join("repo-remote.git");
    let cloud = test_box.clone_of(&remote, "cloud");
    settled(&executor);
    let git = |args: &[&str]| test_box.git_ok(&cloud, args);
    git(&["switch", "-q", "-c", "merge/one"]);
    std::fs::write(cloud.join("src/new.rs"), "fn new() {}\n").unwrap();
    git(&["add", "--all"]);
    git(&["commit", "-q", "-m", "a new file"]);
    git(&["push", "-q", "origin", "merge/one"]);
    assert!(
        within(SOON, || {
            let taken = ["for-each-ref", "refs/bay/branch/merge/one"];
            !test_box.git_bare(&remote, &taken).trim().is_empty()
        }),
        "the branch waits out the quiet wait"
    );
}

/// The load of the box moves no ref.
#[test]
fn a_post_check_the_load_held_back_starts_soon_after_the_load_ends() {
    let test_box = TestBox::new();
    let (owner, _other, runs) = two_runners_with(&test_box, 60, "", "");
    land(&test_box, &owner, "src", "src/one.rs");
    // GIVEN a box at its load limit, and a post check due on main's tip
    test_box.git_ok(&owner, &["config", "bay.checkStartLoad1", "0"]);
    let _child = looping(&test_box, &owner, "10");
    settled(&owner);
    assert_eq!(runs_of(&runs), 0, "the check ran on a busy box");
    // WHEN the box has room, THEN the check starts long before a minute is over
    test_box.git_ok(&owner, &["config", "--unset", "bay.checkStartLoad1"]);
    assert!(
        within(SOON, || runs_of(&runs) > 0),
        "the check waits out the quiet wait"
    );
}

/// Whether the runner makes a pass each interval while the remote holds `name`, a ref whose commit
/// it cannot fetch: that ref does not move again once the remote can be read.
fn tries_again(name: &str) -> bool {
    let (test_box, _repo, executor, _child) = idle_runner("5");
    let remote = test_box.path().join("repo-remote.git");
    settled(&executor);
    let commit = test_box.path().join("commit");
    // A tree no store holds, its id as long as this store's: 40 digits, or 64 under sha256.
    let main = test_box.git_bare(&remote, &["rev-parse", "main"]);
    let tree = "1".repeat(main.trim().len());
    let text = format!("tree {tree}\nauthor a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n\nx\n");
    std::fs::write(&commit, text).unwrap();
    let commit = commit.to_str().unwrap();
    let id = test_box.git_bare(&remote, &["hash-object", "-w", "-t", "commit", commit]);
    test_box.git_bare(&remote, &["update-ref", name, id.trim()]);
    let before = passes(&executor);
    // By the clock alone, one pass comes as the ref appears, and the third a minute after it.
    within(SOON, || passes(&executor) >= before + 3)
}

#[test]
fn a_change_that_could_not_be_read_is_asked_for_again_an_interval_later() {
    assert!(tries_again("refs/bay/changes/abcd2345"));
}

#[test]
fn a_branch_that_could_not_be_read_is_asked_for_again_an_interval_later() {
    assert!(tries_again("refs/heads/merge/broken"));
}

/// Whether a drain asked once the runner made `after` passes stops it well inside its interval.
fn drains_after(after: u64) -> bool {
    let (test_box, _repo, executor, mut child) = idle_runner("30");
    assert!(
        within(Duration::from_secs(150), || passes(&executor) >= after),
        "the runner makes no passes"
    );
    // The pass is over, and the runner waits.
    std::thread::sleep(Duration::from_secs(4));
    let asked = test_box.bay_ok(&executor, &["runner", "drain"]);
    assert_eq!(asked["decision"], "ok", "{asked}");
    within(Duration::from_secs(20), || {
        child.0.try_wait().unwrap().is_some()
    })
}

#[test]
fn a_drain_stops_a_runner_in_its_quiet_wait_before_the_interval_is_over() {
    assert!(drains_after(3), "the runner does not stop");
}

/// A runner asked to stop while a post check runs keeps its interval: a pass that saw the drain
/// and had to leave it ends no wait after it, or passes would follow each other with no pause.
#[test]
fn a_drain_a_pass_saw_ends_no_wait_while_a_post_check_runs() {
    // GIVEN a looping runner whose post check runs for 40 s
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let began = test_box.path().join("began");
    let log = test_box.relay(&format!("echo suite >> '{}'", began.display()));
    let slow = format!("if [ \"$1\" = suite ]; then\n{log}\nsleep 40\nfi");
    let mut files = check_files(&slow, &passing_result(1), 1, 60);
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str("\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 150\n");
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\npost = true\nbisect_post = false\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    land(&test_box, &repo, "src", "src/one.rs");
    let mut child = looping(&test_box, &repo, "5");
    assert!(
        within(Duration::from_secs(60), || runs_of(&began) > 0),
        "the post check does not start"
    );
    // WHEN a drain is asked, THEN the runner makes a pass an interval, not one after another
    let asked = test_box.bay_ok(&repo, &["runner", "drain"]);
    assert_eq!(asked["decision"], "ok", "{asked}");
    let before = passes(&repo);
    std::thread::sleep(Duration::from_secs(20));
    let made = passes(&repo) - before;
    assert!(made <= 6, "{made} passes in 20 s, at an interval of 5 s");
    // AND it stops once the check ends
    assert!(
        within(Duration::from_secs(60), || {
            child.0.try_wait().unwrap().is_some()
        }),
        "the runner does not stop"
    );
}

/// The wait after a runner's first pass is the one after any pass with work.
#[test]
fn a_drain_stops_a_runner_in_any_wait_before_the_interval_is_over() {
    assert!(drains_after(1), "the runner does not stop");
}
