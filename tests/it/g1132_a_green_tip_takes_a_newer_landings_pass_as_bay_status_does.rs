//! G1132 (a fleet finding, 2026-12-11: `bay status --green-tip` named no tip for an hour while
//! `bay status` showed every post check of a landing in its window passed): a runner runs a post
//! check on main's newest tip, and that run answers every landing since the check's previous run
//! (G439). The green-tip read now takes that answer as `bay status` does: a landing that requires
//! a check and holds no answer of its own is green when the first newer landing with an answer
//! passed, past each landing that did not require the check, and never when that answer failed.
//!
//! Guards to mutate, in `src/red.rs` `Answers::carried`: read no newer landing (the tip falls
//! back to the seed), stop at a landing that did not require the check, or carry a failure.

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;

use support::{TestBox, check_files, passing_result, result_json};

/// Post checks `a` on `src/**` and `b` on `lib/**`.
const POST: &str = "\n[[check]]\nid = \"a\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"src/**\"]\n\n[[check]]\nid = \"b\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"lib/**\"]\n";

/// `a` answers nothing while `conf/a-skip` exists; `b` answers nothing until `conf/b-ready`
/// exists and fails once `conf/b-bad` exists; every other run passes.
const BEFORE: &str = r#"how=pass; case "$req" in *'"plan":{"id":"a"'*) [ -f conf/a-skip ] && how=none ;; *'"plan":{"id":"b"'*) if [ ! -f conf/b-ready ]; then how=none; elif [ -f conf/b-bad ]; then how=fail; fi ;; esac"#;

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

/// The landings [`line`] makes that the cases read, and the change that landed `x`.
struct Landed {
    seed: String,
    m: String,
    y: String,
    x_change: String,
}

/// GIVEN `x` landed on `src/` and `lib/`, and its post run passed `a` and answered nothing for
/// `b`; then `m` landed off both paths, and `y` landed on both with `y_conf` too, its post run
/// answering nothing for `a`.
fn line(test_box: &TestBox, repo: &Path, y_conf: &[&str]) -> Landed {
    let remote = test_box.path().join("repo-remote.git");
    let pass = passing_result(1);
    let fail = pass.replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    assert_ne!(pass, fail, "the failing result must differ: {fail}");
    let none = passing_result(0);
    let result = format!("case $how in none) {none} ;; fail) {fail} ;; *) {pass} ;; esac");
    let mut files = check_files(BEFORE, &result, 1, 60);
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str(POST);
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\npost = true\nbisect_post = false\n".to_owned(),
    ));
    test_box.seed_with_check(
        repo,
        &[
            ("src/a.rs", "fn a() {}\n"),
            ("lib/a.rs", "fn a() {}\n"),
            ("conf/readme", "conf\n"),
        ],
        &files,
    );
    let seed = main_tip(test_box, &remote);
    let submit = |name: &str, paths: &[&str]| -> (String, String) {
        let mut dirs: Vec<&str> = paths
            .iter()
            .map(|path| path.split('/').next().unwrap())
            .collect();
        dirs.dedup();
        let mut args = vec!["start", name, "--paths"];
        args.extend(dirs);
        let started = test_box.bay_ok(repo, &args);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        for path in paths {
            std::fs::write(view.join(path), "x\n").unwrap();
        }
        let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{merged}");
        let change = started["change"].as_str().unwrap().to_owned();
        (main_tip(test_box, &remote), change)
    };
    // A pass plans one post check an environment (#123): run each by name on main's tip.
    let run_both = || {
        for check in ["a", "b"] {
            test_box.bay_ok(repo, &["runner", "run", "--once", "--check", check]);
        }
    };
    let (x, x_change) = submit("x", &["src/x.rs", "lib/x.rs"]);
    run_both();
    let (m, _) = submit("m", &["conf/b-ready"]);
    let mut y_paths = vec!["src/y.rs", "lib/y.rs", "conf/a-skip"];
    y_paths.extend(y_conf);
    let (y, _) = submit("y", &y_paths);
    run_both();
    assert!(seed != x && x != m && m != y, "four landings");
    Landed {
        seed,
        m,
        y,
        x_change,
    }
}

/// `bay status`'s answer row of `check` on `change`.
fn post_row(test_box: &TestBox, repo: &Path, change: &str, check: &str) -> Value {
    let status = test_box.bay_ok(repo, &["status", change]);
    status["detail"]["changes"][0]["post_checks"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["check"] == check))
        .cloned()
        .unwrap_or_else(|| panic!("no {check} row: {status}"))
}

#[test]
fn a_green_tip_takes_a_newer_landings_pass_as_bay_status_does() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let landed = line(&test_box, &repo, &[]);

    // THEN `bay status` reads b on x as passed by y's run, past m, which did not require it
    let b = post_row(&test_box, &repo, &landed.x_change, "b");
    assert_eq!(b["state"], "pass", "{b}");
    assert_eq!(b["answered_on"], landed.y.as_str(), "{b}");
    // AND the green tip is m: a passed on x below it, y's pass of b answers x, and y owes a
    let tip = green_tip(&test_box, &repo);
    assert_eq!(tip["commit"], landed.m.as_str(), "{tip}");
    assert_eq!(tip["above"], 1, "{tip}");
}

#[test]
fn a_newer_landings_failure_never_makes_a_green_tip() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    // WHEN y's run of b fails
    let landed = line(&test_box, &repo, &["conf/b-bad"]);

    // THEN `bay status` leaves b on x unanswered
    let b = post_row(&test_box, &repo, &landed.x_change, "b");
    assert_eq!(b["state"], "unknown", "{b}");
    assert!(b["answered_on"].is_null(), "{b}");
    // AND no landing above the seed is green
    let tip = green_tip(&test_box, &repo);
    assert_eq!(tip["commit"], landed.seed.as_str(), "{tip}");
    assert_eq!(tip["above"], 3, "{tip}");
}
