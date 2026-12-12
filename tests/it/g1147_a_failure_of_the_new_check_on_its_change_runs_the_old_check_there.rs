//! G1147 (BACKLOG 402, a fleet finding, 2026-12-12: a merge changed every post check's adapter, a
//! check failed above it, a run of the new check on it failed as well, and the red called itself
//! the check's own, while the merge that broke the code sat below the change with no run of its
//! own). When the new check fails on the merge that changed it (BACKLOG 348) and merges lie
//! between it and the old check's pass, a runner that bisects runs the old check there once, a
//! bisect step under its first parent's policy. A failure there is a failure of the check that
//! passed below, so the range moves below the change and the bisect names the culprit among the
//! merges there. A pass there leaves the red with the change, as before.
//!
//! Guards to mutate: in `src/red.rs`, `old_unrun` always `None` (the red stays the check's
//! own and nothing runs); in `src/bisect.rs`, the old check run `Under::Itself` (its record is the
//! new check's, so the range never moves).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use serde_json::{Value, json};
use support::talk::fresh_key;
use support::{TestBox, check_files, passing_result, result_json};

/// The post check `suite` on `src/**`, whose adapter holds its mode file.
const SUITE: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\", \"scripts/suite-mode\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"src/**\"]\n";

struct Trunk {
    test_box: TestBox,
    repo: PathBuf,
}

/// A trunk with a pre check `tests`, the post check `suite` and `[runner] bisect_post`. `suite`
/// fails a tree that holds `src/broken.rs`, and every tree while the mode file of its own
/// adapter says `new`. Its producer, `trunk-1`, has a key, so it can record `suite` answers.
fn trunk() -> Trunk {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let failing = passing_result(1).replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    let mut files = check_files(
        &format!(
            "[ \"$1\" = suite ] && {{ [ -e src/broken.rs ] || [ \"$(cat \"$BAY_ADAPTER_DIR/scripts/suite-mode\")\" = new ]; }} && {{ {failing}; exit 0; }}"
        ),
        &passing_result(1),
        1,
        60,
    );
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str(SUITE);
        }
    }
    files.push(("scripts/suite-mode".to_owned(), "old\n".to_owned()));
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\nbisect_post = true\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    // One producer name for the records this test writes and the runner's own, so a pass and a
    // failure never read as two machines' (G1014).
    let key = fresh_key(&test_box, "trunk-1");
    test_box.git_ok(&repo, &["config", "bay.producerName", "trunk-1"]);
    test_box.git_ok(&repo, &["config", "bay.producerKey", key.to_str().unwrap()]);
    Trunk { test_box, repo }
}

impl Trunk {
    /// Lands change `name`, which writes `written`: its change id and its commit on main.
    fn land(&self, name: &str, written: &[(&str, &str)]) -> (String, String) {
        let mut args = vec!["start", name, "--paths"];
        args.extend(written.iter().map(|(path, _)| *path));
        let started = self.test_box.bay_ok(&self.repo, &args);
        let id = started["change"].as_str().unwrap().to_owned();
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        for (path, text) in written {
            let file = view.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let (code, landed) = result_json(self.test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{landed}");
        (id, landed["detail"]["commit"].as_str().unwrap().to_owned())
    }

    /// Lands the change that sets the mode file of `suite`'s adapter to `mode`, and so changes the
    /// check.
    fn change_suite(&self, mode: &str) -> (String, String) {
        let policy = self
            .test_box
            .git_ok(
                &self.repo,
                &["show", "refs/remotes/origin/main:.bay/policy.toml"],
            )
            .replacen("revision = 1", "revision = 2", 1);
        self.land(
            "suite-mode",
            &[
                (".bay/policy.toml", policy.as_str()),
                ("scripts/suite-mode", &format!("{mode}\n")),
            ],
        )
    }

    /// Records `verdict` of `suite` on `landing`, as this box's producer.
    fn suite(&self, landing: &str, verdict: &str) {
        let (code, written) = result_json(self.test_box.bay(&self.repo).args([
            "evidence",
            "record",
            "--kind",
            "check",
            "--check",
            "suite",
            "--environment",
            "local",
            "--verdict",
            verdict,
            "--commit",
            landing,
        ]));
        assert_eq!(code, 0, "{written}");
    }

    /// The red rows of `suite`.
    fn red(&self) -> Vec<Value> {
        let red = self.test_box.bay_ok(&self.repo, &["status"])["detail"]["red"].clone();
        red.as_array()
            .unwrap()
            .iter()
            .filter(|row| row["check"] == "suite")
            .cloned()
            .collect()
    }

    /// One runner pass on the trunk's box; its `bisect` rows, when it made any.
    fn runner_pass(&self) -> Option<Value> {
        let ran = self
            .test_box
            .bay_ok(&self.repo, &["runner", "run", "--once"]);
        ran["detail"]["ran"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|entry| entry.get("bisect").cloned())
    }

    /// A pass of `suite` on `good`, then `src` with no run of its own, the change of the check to
    /// `mode`, and a failure on `next`, judged by the new check: the landings of `good`, `src`, the
    /// change and `next`.
    fn changed_above(&self, src: &str, mode: &str) -> [(String, String); 4] {
        let good = self.land("good", &[("src/good.rs", "fn good() {}\n")]);
        self.suite(&good.1, "pass");
        let src = self.land("src", &[(src, "fn src() {}\n")]);
        let change = self.change_suite(mode);
        let next = self.land("next", &[("src/next.rs", "fn next() {}\n")]);
        self.suite(&next.1, "product_failure");

        // A runner pass runs the new check on the change, and it fails there too.
        let report = self.runner_pass().expect("the runner runs the change");
        assert_eq!(report[0]["outcome"], "base_failed", "{report}");
        assert_eq!(
            report[0]["tested"],
            json!([tested(&change, "product_failure")]),
            "{report}"
        );
        [good, src, change, next]
    }
}

fn mark((change, commit): &(String, String)) -> Value {
    json!({"merge": commit, "change": change})
}

fn tested((change, commit): &(String, String), verdict: &str) -> Value {
    json!({"merge": commit, "change": change, "verdict": verdict})
}

#[test]
fn a_failure_of_the_old_check_on_the_change_moves_the_range_below_it() {
    // GIVEN a pass of the old check, the merge that breaks it with no run of its own, a change of
    // the check that keeps what it fails, and a failure of the new check above it
    let trunk = trunk();
    let [good, broke, change, _] = trunk.changed_above("src/broken.rs", "kept");

    // THEN the red is not yet the check's own: the old check has not run on the change
    let red = trunk.red();
    assert_eq!(red.len(), 1, "{red:?}");
    let suspect = &red[0]["suspect"];
    assert_eq!(suspect["check_changed"], mark(&change), "{red:?}");
    assert_eq!(suspect["base_failed"], mark(&change), "{red:?}");
    assert_eq!(suspect["old_check_unrun"], mark(&change), "{red:?}");
    let say = red[0]["say"].as_str().unwrap_or_default();
    assert!(
        say.contains("the old check has not run there"),
        "status says so: {red:?}"
    );

    // WHEN the next pass bisects THEN it runs the old check on the change, once, and it fails
    let report = trunk.runner_pass().expect("the runner runs the old check");
    assert_eq!(report[0]["outcome"], "old_check_failed", "{report}");
    assert_eq!(
        report[0]["tested"],
        json!([tested(&change, "product_failure")]),
        "{report}"
    );
    assert_eq!(report[0]["runs"], 1, "{report}");

    // THEN the old check's pass is the range's good end, and the range is below the change
    let red = trunk.red();
    let suspect = &red[0]["suspect"];
    assert_eq!(suspect["last_passed"], mark(&good), "{red:?}");
    assert_eq!(suspect["first_failed"], mark(&change), "{red:?}");
    assert_eq!(suspect["check_changed"], Value::Null, "{red:?}");
    assert_eq!(suspect["base_failed"], Value::Null, "{red:?}");
    assert_eq!(suspect["old_check_unrun"], Value::Null, "{red:?}");
    assert_eq!(
        suspect["merges"],
        json!([mark(&broke), mark(&change)]),
        "{red:?}"
    );

    // AND the next pass bisects it and names the merge that broke the code, which owns the red
    let report = trunk.runner_pass().expect("the runner bisects");
    assert_eq!(report[0]["outcome"], "culprit", "{report}");
    assert_eq!(report[0]["culprit"], mark(&broke), "{report}");
    let red = trunk.red();
    assert_eq!(red[0]["merge"], json!(broke.1), "{red:?}");
    assert_eq!(red[0]["culprit"]["change"], json!(broke.0), "{red:?}");
}

#[test]
fn a_pass_of_the_old_check_on_the_change_leaves_the_red_with_it() {
    // GIVEN a pass of the old check, a merge that breaks nothing, a change of the check that fails
    // every tree, and a failure of the new check above it
    let trunk = trunk();
    let [_, _, change, _] = trunk.changed_above("src/fine.rs", "new");
    assert_eq!(trunk.red()[0]["suspect"]["old_check_unrun"], mark(&change));

    // WHEN the next pass bisects THEN it runs the old check on the change, and it passes
    let report = trunk.runner_pass().expect("the runner runs the old check");
    assert_eq!(report[0]["outcome"], "old_check_passed", "{report}");
    assert_eq!(
        report[0]["tested"],
        json!([tested(&change, "pass")]),
        "{report}"
    );

    // THEN the change of the check owns the red, which is the check's own, and nothing runs again
    let red = trunk.red();
    let row = &red[0];
    assert_eq!(row["merge"], json!(change.1), "{row}");
    assert_eq!(row["culprit"], Value::Null, "{row}");
    assert_eq!(row["suspect"]["check_changed"], mark(&change), "{row}");
    assert_eq!(row["suspect"]["base_failed"], mark(&change), "{row}");
    assert_eq!(row["suspect"]["old_check_unrun"], Value::Null, "{row}");
    let say = row["say"].as_str().unwrap_or_default();
    assert!(say.contains("so the red is the check's own"), "{row}");
    let report = trunk.runner_pass().expect("the bisect row");
    assert_eq!(report[0]["outcome"], "not_run", "{report}");
    let why = report[0]["why"].as_str().unwrap_or_default();
    assert!(why.contains("so the red is the check's own"), "{report}");
}
