//! G1195 (an operator finding, 2026-12-16: a `staging` target that requires the post checks
//! named no commit promotable): a runner runs a post check on main's newest tip only, over the
//! paths changed since its last run (G439), and a check with `every_s` once per interval
//! (G1133), so most landings hold no answer of their own. A target's required post check is
//! judged at a landing as the green tip judges it (`crate::red::GreenLine`): a pass below
//! inside the interval answers a landing with no record, and a red below holds a landing whose
//! paths miss the check, which its own records would call `not_required`. A target with
//! `green = true` requires each post check that judgement reads, with no id named.
//!
//! Guards to mutate: in `src/target.rs` `checks`, drop the `verdict` match (the landing
//! inside the interval reads `pending`, and the landing above the red `not_required`); in
//! `green_line`, return `Ok(None)` (the same); in `src/red.rs` `GreenLine::green`, return
//! `Ok(Some(true))` (the landing above the red is promotable); in `required`, drop the
//! posts (the green target requires nothing, so the landing above the red is promotable); in
//! `undeclared`, return the unknown row only (the landing that adds a post check is held).

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;

use support::{TestBox, check_files, passing_result, result_json};

/// Post check `a` on `src/**`, run at most once an hour.
const POST: &str = "\n[[check]]\nid = \"a\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"src/**\"]\nevery_s = 3600\n";

/// A runner that runs post checks, and the target `staging`, which requires `a`.
const CONFIG: &str = "[runner]\npost = true\nbisect_post = false\n\n[[target]]\nname = \"staging\"\nrequires = [\"a\"]\n";

/// The same runner, and the target `staging`, which requires the green tip.
const GREEN: &str =
    "[runner]\npost = true\nbisect_post = false\n\n[[target]]\nname = \"staging\"\ngreen = true\n";

/// Post check `b` on `conf/**`, which a landing adds to the policy.
const ADDED: &str = "\n[[check]]\nid = \"b\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"conf/**\"]\n";

/// `a` fails while `conf/a-bad` exists; every other run passes, and so does each run of the
/// merge check `tests`, which shares the adapter: the request names the check in `plan.id`.
const BEFORE: &str =
    r#"how=pass; case "$req" in *'"plan":{"id":"a"'*) [ -f conf/a-bad ] && how=fail ;; esac"#;

struct Line {
    test_box: TestBox,
    repo: PathBuf,
    remote: PathBuf,
}

impl Line {
    fn new(config: &str) -> Self {
        let test_box = TestBox::new();
        let repo = test_box.repo_any("repo");
        let remote = test_box.path().join("repo-remote.git");
        let pass = passing_result(1);
        let fail = pass.replace("\\\"pass\\\"", "\\\"product_failure\\\"");
        assert_ne!(pass, fail, "the failing result must differ: {fail}");
        let result = format!("case $how in fail) {fail} ;; *) {pass} ;; esac");
        let mut files = check_files(BEFORE, &result, 1, 60);
        for (path, text) in &mut files {
            if path == ".bay/policy.toml" {
                text.push_str(POST);
            }
        }
        files.push((".bay/config.toml".to_owned(), config.to_owned()));
        test_box.seed_with_check(
            &repo,
            &[("src/a.rs", "fn a() {}\n"), ("conf/readme", "conf\n")],
            &files,
        );
        Self {
            test_box,
            repo,
            remote,
        }
    }

    /// Lands a change that writes `paths`, and returns main's new tip.
    fn land(&self, name: &str, paths: &[&str]) -> String {
        let mut dirs: Vec<&str> = paths
            .iter()
            .map(|path| path.split('/').next().unwrap())
            .collect();
        dirs.dedup();
        let mut args = vec!["start", name, "--paths"];
        args.extend(dirs);
        let started = self.test_box.bay_ok(&self.repo, &args);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        for path in paths {
            std::fs::write(view.join(path), "x\n").unwrap();
        }
        let (code, merged) = result_json(self.test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{merged}");
        main_tip(&self.test_box, &self.remote)
    }

    /// Lands a change that appends `check` to main's policy, and returns main's new tip.
    fn add_check(&self, check: &str) -> String {
        let started = self
            .test_box
            .bay_ok(&self.repo, &["start", "z", "--paths", ".bay/policy.toml"]);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        let policy = std::fs::read_to_string(view.join(".bay/policy.toml")).unwrap();
        std::fs::write(view.join(".bay/policy.toml"), format!("{policy}{check}")).unwrap();
        let (code, merged) = result_json(self.test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{merged}");
        main_tip(&self.test_box, &self.remote)
    }

    /// One runner pass.
    fn run(&self) {
        let (code, ran) = result_json(
            self.test_box
                .bay(&self.repo)
                .args(["runner", "run", "--once"]),
        );
        assert_eq!(code, 0, "{ran}");
    }

    /// `bay status`'s `detail.targets` row of `staging`.
    fn staging(&self) -> Value {
        let status = self.test_box.bay_ok(&self.repo, &["status"]);
        status["detail"]["targets"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["name"] == "staging"))
            .cloned()
            .unwrap_or_else(|| panic!("no staging row: {status}"))
    }
}

/// Main's tip on `remote`.
fn main_tip(test_box: &TestBox, remote: &Path) -> String {
    test_box
        .git_bare(remote, &["rev-parse", "refs/heads/main"])
        .trim()
        .to_owned()
}

#[test]
fn a_landing_inside_the_interval_of_a_pass_below_it_is_promotable() {
    // GIVEN a passed on x
    let line = Line::new(CONFIG);
    let x = line.land("x", &["src/x.rs"]);
    line.run();
    assert_eq!(line.staging()["promotable"]["commit"], x.as_str());
    // WHEN y lands on a's paths inside the hour, and a does not run on it
    let y = line.land("y", &["src/y.rs"]);
    assert_ne!(x, y, "two landings");

    // THEN y is promotable to staging, judged by x's pass
    let row = line.staging();
    assert_eq!(row["promotable"]["commit"], y.as_str(), "{row}");
    assert_eq!(row["promotable"]["behind_from"], 0, "{row}");
}

#[test]
fn a_landing_off_the_checks_paths_above_a_red_is_not_promotable() {
    // GIVEN a is red on x
    let line = Line::new(CONFIG);
    let x = line.land("x", &["src/x.rs", "conf/a-bad"]);
    line.run();
    // WHEN y lands off a's paths, which its own diff does not wake
    let y = line.land("y", &["conf/note"]);
    assert_ne!(x, y, "two landings");

    // THEN no commit is promotable to staging: the red on x holds y
    let row = line.staging();
    assert_eq!(row["promotable"]["commit"], Value::Null, "{row}");
    let blocked = &row["promotable"]["blocked_by"][0];
    assert_eq!(blocked["rule"], "check", "{row}");
    assert_eq!(blocked["check"], "a", "{row}");
    assert_eq!(blocked["state"], "not_green", "{row}");
}

#[test]
fn a_green_target_holds_a_landing_above_a_red_post_check_it_does_not_name() {
    // GIVEN staging requires the green tip and names no check, and a is red on x
    let line = Line::new(GREEN);
    let x = line.land("x", &["src/x.rs", "conf/a-bad"]);
    line.run();
    // WHEN y lands off a's paths
    let y = line.land("y", &["conf/note"]);
    assert_ne!(x, y, "two landings");

    // THEN the red on x holds y, as it holds the green tip
    let row = line.staging();
    assert_eq!(row["green"], true, "{row}");
    assert_eq!(row["promotable"]["commit"], Value::Null, "{row}");
    let blocked = &row["promotable"]["blocked_by"][0];
    assert_eq!(blocked["check"], "a", "{row}");
    assert_eq!(blocked["state"], "not_green", "{row}");
}

#[test]
fn a_green_target_promotes_the_landing_that_adds_a_post_check_as_the_green_tip_does() {
    // GIVEN staging requires the green tip, and a passed on x
    let line = Line::new(GREEN);
    let x = line.land("x", &["src/x.rs"]);
    line.run();
    // WHEN z adds the post check b to the policy, which the policy below z does not list
    let z = line.add_check(ADDED);
    assert_ne!(x, z, "two landings");

    // THEN z is the green tip, and staging takes it: b owes nothing below the landing that
    // added it, which its own policy below does not list
    let tip = line.test_box.bay_ok(&line.repo, &["status", "--green-tip"]);
    assert_eq!(tip["detail"]["green_tip"]["commit"], z.as_str(), "{tip}");
    let row = line.staging();
    assert_eq!(row["promotable"]["commit"], z.as_str(), "{row}");
}
