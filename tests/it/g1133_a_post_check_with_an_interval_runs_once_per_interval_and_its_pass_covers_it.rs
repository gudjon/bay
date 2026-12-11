//! G1133 (a fleet finding, 2026-12-11: a promotion waited about 2 h on a post check that one
//! box runs at most once per 2 h, because `bay status --green-tip` waited for its answer on each
//! landing): a post check with `every_s` runs on main's tip at most once per `every_s` seconds,
//! counted from the landing it last answered on, unless it is red. A landing that landed less than
//! `every_s` after that landing is judged by that answer, so the green tip does not wait for it.
//!
//! Guards to mutate: in `src/bisect.rs` `tips`, run a check inside its interval, or skip a red
//! one; in `src/red.rs` `Answers::green_at` and `covers`, judge a landing past the interval by
//! the older pass, or read no landing past at all; in `Answers::newer_answer`, let an older pass
//! cover a landing that a newer failed run answers.

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;

use support::{TestBox, check_files, passing_result, result_json};

/// Post check `a` on `src/**`, run at most once per `{every}` seconds.
fn post(every: u64) -> String {
    format!(
        "\n[[check]]\nid = \"a\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"src/**\"]\nevery_s = {every}\n"
    )
}

/// `a` fails while `conf/a-bad` exists and `conf/a-fixed` does not; every other run passes,
/// and so does each run of the merge check `tests`, which shares the adapter: the request names
/// the check it runs in `plan.id`.
const BEFORE: &str = r#"how=pass; case "$req" in *'"plan":{"id":"a"'*) [ -f conf/a-bad ] && [ ! -f conf/a-fixed ] && how=fail ;; esac"#;

/// Main's tip on `remote`.
fn main_tip(test_box: &TestBox, remote: &Path) -> String {
    test_box
        .git_bare(remote, &["rev-parse", "refs/heads/main"])
        .trim()
        .to_owned()
}

/// What `bay status --green-tip` names: its `detail.green_tip`.
fn green_tip(test_box: &TestBox, repo: &Path) -> Value {
    let read = test_box.bay_ok(repo, &["status", "--green-tip"]);
    read["detail"]["green_tip"].clone()
}

/// `bay status`'s answer row of `a` on `change`.
fn post_row(test_box: &TestBox, repo: &Path, change: &str) -> Value {
    let status = test_box.bay_ok(repo, &["status", change]);
    status["detail"]["changes"][0]["post_checks"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["check"] == "a"))
        .cloned()
        .unwrap_or_else(|| panic!("no a row: {status}"))
}

/// One runner pass, with the runner's clock `skew` seconds ahead.
fn run(test_box: &TestBox, repo: &Path, skew: u64) {
    let (code, ran) = result_json(
        test_box
            .bay(repo)
            .env("BAY_TEST_PRESENCE_CLOCK_SKEW_S", skew.to_string())
            .args(["runner", "run", "--once"]),
    );
    assert_eq!(code, 0, "{ran}");
}

/// A repository whose policy holds `a` with `every`, and a submit that lands `paths` and
/// returns main's new tip and the change.
struct Line {
    repo: PathBuf,
    remote: PathBuf,
}

impl Line {
    fn new(test_box: &TestBox, every: u64) -> Self {
        let repo = test_box.repo_any("repo");
        let remote = test_box.path().join("repo-remote.git");
        let pass = passing_result(1);
        let fail = pass.replace("\\\"pass\\\"", "\\\"product_failure\\\"");
        assert_ne!(pass, fail, "the failing result must differ: {fail}");
        let result = format!("case $how in fail) {fail} ;; *) {pass} ;; esac");
        let mut files = check_files(BEFORE, &result, 1, 60);
        for (path, text) in &mut files {
            if path == ".bay/policy.toml" {
                text.push_str(&post(every));
            }
        }
        files.push((
            ".bay/config.toml".to_owned(),
            "[runner]\npost = true\nbisect_post = false\n".to_owned(),
        ));
        test_box.seed_with_check(
            &repo,
            &[("src/a.rs", "fn a() {}\n"), ("conf/readme", "conf\n")],
            &files,
        );
        Self { repo, remote }
    }

    fn tip(&self, test_box: &TestBox) -> String {
        main_tip(test_box, &self.remote)
    }

    fn submit(&self, test_box: &TestBox, name: &str, paths: &[&str]) -> (String, String) {
        let mut dirs: Vec<&str> = paths
            .iter()
            .map(|path| path.split('/').next().unwrap())
            .collect();
        dirs.dedup();
        let mut args = vec!["start", name, "--paths"];
        args.extend(dirs);
        let started = test_box.bay_ok(&self.repo, &args);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        for path in paths {
            std::fs::write(view.join(path), "x\n").unwrap();
        }
        let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{merged}");
        let change = started["change"].as_str().unwrap().to_owned();
        (self.tip(test_box), change)
    }
}

#[test]
fn a_check_with_an_interval_waits_it_out_and_its_pass_covers_the_landings_inside_it() {
    let test_box = TestBox::new();
    // GIVEN a runs at most once an hour, and passed on x
    let line = Line::new(&test_box, 3600);
    let (x, x_change) = line.submit(&test_box, "x", &["src/x.rs"]);
    run(&test_box, &line.repo, 0);
    let a = post_row(&test_box, &line.repo, &x_change);
    assert_eq!(a["state"], "pass", "{a}");
    // WHEN y lands on its paths inside the hour
    let (y, y_change) = line.submit(&test_box, "y", &["src/y.rs"]);
    assert_ne!(x, y, "two landings");

    // THEN the green tip is y, judged by x's pass, before any run on y
    let tip = green_tip(&test_box, &line.repo);
    assert_eq!(tip["commit"], y.as_str(), "{tip}");
    assert_eq!(tip["above"], 0, "{tip}");
    // AND a runner pass inside the hour does not run a on y
    run(&test_box, &line.repo, 0);
    let a = post_row(&test_box, &line.repo, &y_change);
    assert_ne!(a["state"], "pass", "{a}");
    // AND a pass after the hour runs it there
    run(&test_box, &line.repo, 7200);
    let a = post_row(&test_box, &line.repo, &y_change);
    assert_eq!(a["state"], "pass", "{a}");
    assert!(a["answered_on"].is_null(), "y's own run answers it: {a}");
}

#[test]
fn a_landing_past_the_interval_waits_for_its_own_answer() {
    let test_box = TestBox::new();
    // GIVEN a runs at most once a second, and passed on x
    let line = Line::new(&test_box, 1);
    let (x, _) = line.submit(&test_box, "x", &["src/x.rs"]);
    run(&test_box, &line.repo, 0);
    // WHEN y lands on its paths more than a second after x
    std::thread::sleep(std::time::Duration::from_secs(2));
    let (y, _) = line.submit(&test_box, "y", &["src/y.rs"]);
    assert_ne!(x, y, "two landings");

    // THEN x's pass does not cover y: the green tip is x until a runs on y
    let tip = green_tip(&test_box, &line.repo);
    assert_eq!(tip["commit"], x.as_str(), "{tip}");
    assert_eq!(tip["above"], 1, "{tip}");
    run(&test_box, &line.repo, 0);
    let tip = green_tip(&test_box, &line.repo);
    assert_eq!(tip["commit"], y.as_str(), "{tip}");
}

#[test]
fn a_red_check_runs_on_each_new_tip_inside_its_interval() {
    let test_box = TestBox::new();
    // GIVEN a runs at most once an hour, and is red on x
    let line = Line::new(&test_box, 3600);
    let (x, _) = line.submit(&test_box, "x", &["src/x.rs", "conf/a-bad"]);
    run(&test_box, &line.repo, 0);
    let status = test_box.bay_ok(&line.repo, &["status"]);
    assert_eq!(
        status["detail"]["red"][0]["check"], "a",
        "a is red: {status}"
    );
    // WHEN y lands its fix inside the hour, off a's paths, which the red holds (G492)
    let (y, y_change) = line.submit(&test_box, "y", &["conf/a-fixed"]);
    assert_ne!(x, y, "two landings");
    // AND no landing above the seed is green before a runs on y
    let tip = green_tip(&test_box, &line.repo);
    assert_eq!(tip["above"], 2, "{tip}");

    // THEN a runner pass runs a on y at once: main is no longer red, and y is the green tip
    run(&test_box, &line.repo, 0);
    let status = test_box.bay_ok(&line.repo, &["status"]);
    assert_eq!(status["detail"]["red"], serde_json::json!([]), "{status}");
    let tip = green_tip(&test_box, &line.repo);
    assert_eq!(tip["commit"], y.as_str(), "{tip}");
    // AND y's tree holds a's pass, while y's own row names a not required: y's diff changed no
    // path of a's (G146), and the run that answered it was the red's
    let tree = test_box.git_bare(&line.remote, &["rev-parse", &format!("{y}^{{tree}}")]);
    let notes = test_box.git_bare(
        &line.remote,
        &[
            "notes",
            "--ref=refs/notes/bay/evidence/local",
            "show",
            tree.trim(),
        ],
    );
    let records: Vec<Value> = serde_json::from_str(&notes).unwrap();
    assert!(
        records
            .iter()
            .any(|record| record["check"]["id"] == "a" && record["verdict"] == "pass"),
        "{notes}"
    );
    let a = post_row(&test_box, &line.repo, &y_change);
    assert_eq!(a["state"], "not_required", "{a}");
}

#[test]
fn a_newer_failure_ends_the_cover_of_an_interval() {
    let test_box = TestBox::new();
    // GIVEN a runs at most once an hour, passed on x, and y landed inside the hour
    let line = Line::new(&test_box, 3600);
    let (x, _) = line.submit(&test_box, "x", &["src/x.rs"]);
    run(&test_box, &line.repo, 0);
    let (y, _) = line.submit(&test_box, "y", &["src/y.rs"]);
    // WHEN z lands, and a fails on z after the hour
    let (z, _) = line.submit(&test_box, "z", &["src/z.rs", "conf/a-bad"]);
    assert!(x != y && y != z, "three landings");
    run(&test_box, &line.repo, 7200);
    let status = test_box.bay_ok(&line.repo, &["status"]);
    assert_eq!(
        status["detail"]["red"][0]["check"], "a",
        "a is red: {status}"
    );

    // THEN x's pass no longer covers y, which z's run answers: the green tip is x
    let tip = green_tip(&test_box, &line.repo);
    assert_eq!(tip["commit"], x.as_str(), "{tip}");
    assert_eq!(tip["above"], 2, "{tip}");
}
