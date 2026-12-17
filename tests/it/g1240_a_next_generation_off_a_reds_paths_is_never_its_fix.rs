//! G1240 (a fleet finding, 2026-12-17). A red post check was named fixed by the next generation
//! of an intent whose last landing was one of the red's own names: `bay start` gives the new
//! change that landing in its `Supersedes:` (G293), and a `Supersedes:` that named one of a
//! red's own names made its landing the fix, though it changed no file on the check's paths.
//! Status then said a fix was on main and only its run decides, so seats waited for that run, and
//! no undo was offered. That name claims no repair (G977): the landing is the red's fix only when
//! it changed a file on the red's paths or changed the check.
//!
//! Guard to mutate, in `src/red.rs`: the `touched` test on the `followed_by` branch of
//! `fix_of` (the next generation off the red's paths is named its fix).

#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use serde_json::{Value, json};
use support::queued::{Check, Held, Trust, host_under};
use support::{PRODUCER, check_files, passing_result, result_json};

const POST: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"src/**\"]\n";

/// A host whose post check `suite` on `src/**` is answered by records the test writes, and an
/// executor clone that runs no post check.
struct Suite {
    held: Held,
    exec: PathBuf,
    broad: PathBuf,
}

impl Suite {
    fn new() -> Self {
        let policy = check_files("x", &passing_result(1), 1, 120)
            .into_iter()
            .find(|(path, _)| path == ".bay/policy.toml")
            .map(|(_, text)| format!("{text}{POST}"))
            .unwrap();
        let held = host_under(
            &Check {
                config: "[runner]\nlease_s = 30\nheartbeat_s = 1\n",
                policy: Some(&policy),
                seed: &[("src/a.rs", "fn a() {}\n"), ("docs/a.md", "a\n")],
                hold_first: false,
                fails: "false",
            },
            // Unsigned, so the post records the suite box writes count.
            Trust::Unsigned,
        );
        let exec = held.executor("exec-a", PRODUCER);
        let broad = held.test_box.clone_of(&held.remote, "suite-box");
        let key = support::talk::fresh_key(&held.test_box, "suite-1");
        held.test_box
            .git_ok(&broad, &["config", "bay.producerName", "suite-1"]);
        held.test_box.git_ok(
            &broad,
            &["config", "bay.producerKey", key.to_str().unwrap()],
        );
        Self { held, exec, broad }
    }

    /// The suite answers `verdict` on main's tip.
    fn answer(&self, verdict: &str) {
        let test_box = &self.held.test_box;
        test_box.git_ok(&self.broad, &["fetch", "-q", "origin"]);
        let tip = test_box.git_bare(&self.held.remote, &["rev-parse", "main"]);
        let (code, written) = result_json(test_box.bay(&self.broad).args([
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
            &tip,
        ]));
        assert_eq!(code, 0, "{written}");
    }

    /// Runs one pass and asserts that `id` is on main.
    fn landed(&self, id: &str) {
        let pass = self.held.pass(&self.exec);
        assert!(
            self.held
                .test_box
                .trunk_change_ids(&self.held.remote)
                .contains(&id.to_owned()),
            "{id} did not land: {pass}"
        );
    }

    fn status(&self) -> Value {
        self.held.test_box.bay_ok(&self.held.repo, &["status"])
    }

    /// The suite passes on `base` and fails on `broke`, which it pins as the culprit: main is
    /// red, and `broke` is the name its fix gives. Returns `broke`.
    fn red_on_broke(&self) -> String {
        let base = self
            .held
            .queue_with("base", &["docs"], &[("docs/base.md", "x\n")]);
        self.landed(&base);
        self.answer("pass");
        let broke = self.held.queue("broke", "src");
        self.landed(&broke);
        self.answer("product_failure");
        let red = self.status()["detail"]["red"][0].clone();
        assert_eq!(red["fixes"], broke.as_str(), "{red}");
        broke
    }

    /// Queues the next generation of `broke`'s intent, which names `broke` in its
    /// `Supersedes:`, writing `file`, and lands it.
    fn next_generation(&self, broke: &str, dir: &str, file: &str) -> String {
        let next = self
            .held
            .queue_with("broke", &[dir], &[(file, "fn next() {}\n")]);
        let chain = self.held.test_box.git_bare(
            &self.held.remote,
            &["show", &format!("refs/bay/changes/{next}:change.json")],
        );
        let record: Value = serde_json::from_str(&chain).unwrap();
        assert_eq!(record["supersedes"].as_str(), Some(broke), "{record}");
        self.landed(&next);
        next
    }
}

/// The `suite` rows of `status`'s `detail.red_pending`.
fn pending(status: &Value) -> Vec<Value> {
    status["detail"]["red_pending"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["check"] == "suite")
        .cloned()
        .collect()
}

#[test]
fn the_next_generation_off_the_reds_paths_is_not_its_fix() {
    // GIVEN main is red on the suite, and `broke` is one of the red's own names
    let suite = Suite::new();
    let broke = suite.red_on_broke();

    // WHEN the next generation of `broke`'s intent lands off the suite's paths
    suite.next_generation(&broke, "docs", "docs/next.md");

    // THEN main is red on the suite still, and no fix is named
    let status = suite.status();
    let red = &status["detail"]["red"];
    assert_eq!(
        red.as_array().map(Vec::len),
        Some(1),
        "the next generation off the red's paths was named its fix: {status}"
    );
    assert_eq!(red[0]["check"], "suite", "{status}");
    assert!(pending(&status).is_empty(), "{status}");
}

#[test]
fn the_next_generation_on_the_reds_paths_is_its_fix() {
    // GIVEN main is red on the suite, and `broke` is one of the red's own names
    let suite = Suite::new();
    let broke = suite.red_on_broke();

    // WHEN the next generation of `broke`'s intent lands on the suite's paths
    let next = suite.next_generation(&broke, "src", "src/next.rs");

    // THEN it is the red's fix, and the suite waits for a run on it
    let status = suite.status();
    assert_eq!(status["detail"]["red"], json!([]), "{status}");
    let rows = pending(&status);
    assert_eq!(rows.len(), 1, "{status}");
    assert_eq!(rows[0]["state"], "pending_fix", "{status}");
    assert_eq!(rows[0]["fix"]["change"], next.as_str(), "{status}");
}
