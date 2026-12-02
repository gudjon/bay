//! G1010 (BACKLOG 432; a rate run, 2026-12-02: a head ran a post check on its base 4.5 s after
//! another runner's post run of that check on the base was recorded, and the line's p90 lead
//! time stayed above its target). A check judged against the base reads the base's records
//! again before it runs on the base, when those read before its run hold no answer; and a post
//! producer's run of the check on the base answers it.
//!
//! main is red on `suite`, a post check on `src/` that fails while `src/bad.rs` exists. A commit
//! made outside bay moves main to a tip no check ran on. The head checks a change on `src/`, and
//! while its run of `suite` waits for the test, the other runner's post run of `suite` on that tip
//! is recorded.
//!
//! Guards to mutate, in `src/check.rs`: `base_answer` reading the base's records again (drop the
//! `base_again` call: the head runs `suite` on the base), and `answers_on_base` taking a post run
//! (drop `post_run`: the record read again answers nothing, and the head runs the base).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// `suite`: a post check on `src/`.
const SUITE: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 120\nwhen_paths = [\"src/**\"]\n";

/// Post runs, no bisection, and a lease that outlasts the check the test holds.
const CONFIG: &str = "[runner]\npost = true\nbisect_post = false\nlease_s = 120\nheartbeat_s = 5\n";

/// A repository and its remote. Its `suite` fails while `src/bad.rs` exists; on a tree that holds
/// `src/d.rs` it first writes `STARTED` in the test's folder and waits until the test writes
/// `GO` there (90 s at most).
fn setup(test_box: &TestBox) -> (PathBuf, PathBuf) {
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let held = test_box.relay(
        ": > STARTED; i=0; while [ ! -e GO ] && [ \"$i\" -lt 900 ]; do sleep 0.1; i=$((i + 1)); done",
    );
    let failure = passing_result(1).replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    let before = format!(
        "if [ \"$1\" = suite ] && [ -e src/d.rs ]; then\n{held}fi\nif [ \"$1\" = suite ] && [ -e src/bad.rs ]; then {failure}; exit 0; fi"
    );
    let mut files = check_files(&before, &passing_result(1), 1, 120);
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str(SUITE);
        }
    }
    files.push((".bay/config.toml".to_owned(), CONFIG.to_owned()));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    (repo, remote)
}

/// A runner's clone of `remote` named `name` on machine `machine`; its producer is
/// `<name>-checks`.
fn runner(test_box: &TestBox, remote: &Path, name: &str, machine: &str) -> PathBuf {
    let clone = test_box.clone_of(remote, name);
    test_box.git_ok(&clone, &["config", "bay.runnerName", name]);
    test_box.git_ok(
        &clone,
        &["config", "bay.producerName", &format!("{name}-checks")],
    );
    test_box.git_ok(&clone, &["config", "bay.machine", machine]);
    clone
}

/// One pass of the runner in `clone`.
fn pass(test_box: &TestBox, clone: &Path) -> Value {
    result_json(
        test_box
            .bay(clone)
            .args(["runner", "run", "--once", "--interval-s", "300"]),
    )
    .1
}

/// A change that writes `path`, in a view of `repo`, submitted and left to the runners.
/// Returns its id.
fn submitted(test_box: &TestBox, repo: &Path, path: &str) -> String {
    let (id, view) = test_box.start_and_edit(repo);
    std::fs::write(view.join(path), "fn x() {}\n").unwrap();
    let (code, queued) = result_json(
        test_box
            .bay(&view)
            .env("BAY_TEST_LEAVE_TO_RUNNER", "1")
            .arg("merge"),
    );
    assert_eq!(code, 0, "{queued}");
    id
}

/// The `suite` records `producer` keeps on `tree` in `remote`; none when it keeps no note there.
fn records_of(test_box: &TestBox, remote: &Path, producer: &str, tree: &str) -> Vec<Value> {
    let out = test_box
        .git(test_box.path())
        .arg(format!("--git-dir={}", remote.display()))
        .args([
            "notes",
            &format!("--ref=refs/notes/bay/evidence/{producer}"),
            "show",
            tree,
        ])
        .output()
        .unwrap();
    if !out.status.success() {
        return Vec::new();
    }
    let records: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    records
        .into_iter()
        .filter(|record| record["check"]["id"] == "suite")
        .collect()
}

/// The tree of main on `remote`.
fn main_tree(test_box: &TestBox, remote: &Path) -> String {
    test_box.git_bare(remote, &["rev-parse", "main^{tree}"])
}

/// The check main is red on first, as the runner's clone `clone` judges it.
fn red_on(test_box: &TestBox, clone: &Path) -> Option<String> {
    test_box.bay_ok(clone, &["status"])["detail"]["red"][0]["check"]
        .as_str()
        .map(str::to_owned)
}

/// Moves main outside bay: one commit that adds `src/t.rs`, pushed from a plain clone.
fn moved_outside(test_box: &TestBox, remote: &Path) {
    let clone = test_box.clone_of(remote, "plain");
    std::fs::write(clone.join("src/t.rs"), "fn t() {}\n").unwrap();
    test_box.git_ok(&clone, &["add", "src/t.rs"]);
    test_box.git_ok(
        &clone,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "outside",
        ],
    );
    test_box.git_ok(&clone, &["push", "-q", "origin", "HEAD:main"]);
}

/// A runner's pass in the background, stopped if the test ends first; its output is read as it
/// comes, so a full pipe never holds it.
struct Background {
    child: Child,
    out: Option<std::thread::JoinHandle<String>>,
}

impl Background {
    fn spawn(test_box: &TestBox, clone: &Path) -> Self {
        let mut child = test_box
            .bay_process(clone)
            .args(["--json", "runner", "run", "--once", "--interval-s", "300"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut pipe = child.stdout.take().unwrap();
        let out = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = std::io::Read::read_to_string(&mut pipe, &mut text);
            text
        });
        Self {
            child,
            out: Some(out),
        }
    }

    fn ended(&mut self) -> bool {
        self.child.try_wait().unwrap().is_some()
    }

    /// Waits up to `limit` for the pass to end; its output.
    fn finish(&mut self, limit: Duration) -> String {
        let start = Instant::now();
        while !self.ended() {
            assert!(start.elapsed() < limit, "the head's pass never ended");
            std::thread::sleep(Duration::from_millis(50));
        }
        self.out.take().unwrap().join().unwrap()
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_post_run_on_the_base_recorded_while_the_head_checked_answers_its_base() {
    let test_box = TestBox::new();
    let (repo, remote) = setup(&test_box);
    let head = runner(&test_box, &remote, "exec-a", "machine-a");
    // exec-b weighs more than exec-a for suite in local, so it runs suite's post runs
    // (`crate::bisect::owner_of`, G822).
    let post = runner(&test_box, &remote, "exec-b", "machine-b");

    // GIVEN main red on suite, where it passed before
    let good = submitted(&test_box, &repo, "src/good.rs");
    let _ = pass(&test_box, &post);
    assert!(test_box.trunk_change_ids(&remote).contains(&good));
    let _bad = submitted(&test_box, &repo, "src/bad.rs");
    for _ in 0..5 {
        let _ = pass(&test_box, &post);
        if red_on(&test_box, &post).as_deref() == Some("suite") {
            break;
        }
    }
    assert_eq!(red_on(&test_box, &post).as_deref(), Some("suite"));
    // AND main moved outside bay, to a tip no check ran on
    moved_outside(&test_box, &remote);
    let base = main_tree(&test_box, &remote);
    assert_eq!(
        records_of(&test_box, &remote, "exec-b-checks", &base),
        Vec::<Value>::new()
    );

    // WHEN the head checks a change on suite's paths, and while its run of suite waits, the
    // other runner runs suite on main's tip
    let id = submitted(&test_box, &repo, "src/d.rs");
    let mut checking = Background::spawn(&test_box, &head);
    let started = test_box.path().join("STARTED");
    let since = Instant::now();
    while !started.exists() {
        assert!(
            !checking.ended(),
            "the head's pass ended before it ran suite"
        );
        assert!(
            since.elapsed() < Duration::from_secs(90),
            "the head never ran suite"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let posted = pass(&test_box, &post);
    let theirs = records_of(&test_box, &remote, "exec-b-checks", &base);
    assert_eq!(theirs.len(), 1, "{posted}");
    assert!(theirs[0].get("post").is_some(), "{theirs:#?}");
    std::fs::write(test_box.path().join("GO"), "").unwrap();
    let ran = checking.finish(Duration::from_secs(120));

    // THEN the change merged, judged against that record, and the head never ran suite on the base
    assert!(test_box.trunk_change_ids(&remote).contains(&id), "{ran}");
    let ours: Vec<Value> = records_of(&test_box, &remote, "exec-a-checks", &base)
        .into_iter()
        .filter(|record| record.get("baseline_for").is_some())
        .collect();
    assert!(ours.is_empty(), "the head ran suite on the base: {ours:#?}");
    let judged: Vec<Value> = records_of(
        &test_box,
        &remote,
        "exec-a-checks",
        &main_tree(&test_box, &remote),
    )
    .into_iter()
    .filter(|record| record.get("baseline").is_some())
    .collect();
    assert_eq!(judged.len(), 1, "{ran}");
    assert_eq!(
        judged[0]["baseline"]["record"], theirs[0]["id"],
        "{judged:#?}"
    );
}
