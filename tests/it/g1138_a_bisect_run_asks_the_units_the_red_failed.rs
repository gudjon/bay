//! G1138 (a fleet finding, 2026-12-11: a red post check had no pass below its first failure, so
//! its bisect ran the check once on its range's base, as a change of nothing on it. The adapter
//! picks units by the changed paths, the run changed none, and it ran no unit: `unknown`,
//! "collected 0 of the policy's `expected_minimum` 1". The runner read that run as one that decided
//! nothing and never ran there again, so the red stood with no culprit). Each run of a bisect asks
//! again the units the red failed (the request's `rerun`, as a post run on main's tip does,
//! G540), and its record names them (`bisect.rerun`). A run that asked no unit and ran none, as
//! an older bay's run did, is not one the box ran: the next pass runs there again, and asks them.
//!
//! Guards to mutate: in `src/bisect.rs`, `bisect`'s `asked` always empty (the base run runs no
//! unit and decides nothing, and so do the bisect steps on landings off the adapter's paths);
//! `asked_or_ran` always `true` (an older bay's record stops the bisect: "decided nothing"); `run_at`
//! not naming `rerun` in a bisect record (the record has no `bisect.rerun`).

#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use serde_json::{Value, json};
use support::talk::fresh_key;
use support::{TestBox, result_json};

/// A pre check `tests` that always passes, and a post check `lint` on `conf/**`: the seed policy
/// lists a post check, and not `suite`. No box has answered `lint`, so the first pass asks it about
/// the whole span, its adapter's path wakes it, and it runs once, before `suite` (one post check an
/// environment a pass); `Trunk::suite_pass` passes it by.
const POLICY: &str = "revision = 1\n\n[[check]]\nid = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\n\n[[check]]\nid = \"lint\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"conf/**\"]\n";

/// The post check a landing adds, on `src/**`.
const SUITE: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"src/**\"]\n";

/// The adapter. `suite`'s units are the files under `units/`; a unit fails when its file says
/// `fail`. A change under `src/` reaches every unit, and no other path reaches one; the request's
/// `rerun` adds the units it names, and one the tree does not have is named in `plan.gone`.
const ADAPTER: &str = r#"#!/bin/sh
req=$(cat)
commit=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\1/p')
tree=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\2/p')
case "$req" in
*'"plan":{"id":"suite"'*) ;;
*) printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"selected":1,"completed":1},"checks":[{"id":"t0","verdict":"pass"}]}' "$commit" "$tree"; exit 0 ;;
esac
changed=$(printf '%s' "$req" | sed -n 's/.*"changed_paths":\[\([^]]*\)\].*/\1/p')
rerun=$(printf '%s' "$req" | sed -n 's/.*"rerun":\[\([^]]*\)\].*/\1/p' | tr -d '"' | tr ',' ' ')
wanted=
case "$changed" in *'"src/'*) wanted=$(ls units) ;; esac
units=
gone=
n=0
seen=" "
for u in $wanted $rerun; do
  case "$seen" in *" $u "*) continue ;; esac
  seen="$seen$u "
  if [ -f "units/$u" ]; then
    verdict=pass
    [ "$(cat "units/$u")" = fail ] && verdict=product_failure
    units="$units${units:+,}{\"id\":\"$u\",\"verdict\":\"$verdict\"}"
    n=$((n + 1))
  else
    gone="$gone${gone:+,}\"$u\""
  fi
done
printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"selected":%s,"completed":%s,"gone":[%s]},"checks":[%s]}' "$commit" "$tree" "$n" "$n" "$gone" "$units"
"#;

struct Trunk {
    test_box: TestBox,
    repo: PathBuf,
    remote: PathBuf,
}

/// A trunk with `[runner] post` and `bisect_post`, whose units t1 and t2 pass.
fn trunk() -> Trunk {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let files = vec![
        ("scripts/bay-check".to_owned(), ADAPTER.to_owned()),
        (".bay/policy.toml".to_owned(), POLICY.to_owned()),
        (
            ".bay/config.toml".to_owned(),
            "[runner]\npost = true\nbisect_post = true\n".to_owned(),
        ),
    ];
    test_box.seed_with_check(
        &repo,
        &[
            ("src/a.rs", "fn a() {}\n"),
            ("units/t1", "pass\n"),
            ("units/t2", "pass\n"),
        ],
        &files,
    );
    Trunk {
        test_box,
        repo,
        remote,
    }
}

impl Trunk {
    /// Lands a change named `name` that writes each of `files`: its change id and its commit on
    /// main.
    fn land(&self, name: &str, files: &[(&str, &str)]) -> (String, String) {
        let mut start = vec!["start", name, "--paths"];
        start.extend(files.iter().map(|(path, _)| *path));
        let started = self.test_box.bay_ok(&self.repo, &start);
        let id = started["change"].as_str().unwrap().to_owned();
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        for (path, text) in files {
            let file = view.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let (code, landed) = result_json(self.test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{landed}");
        (id, landed["detail"]["commit"].as_str().unwrap().to_owned())
    }

    /// Lands the change that adds `suite` to main's policy.
    fn add_suite(&self) -> (String, String) {
        let policy = self
            .test_box
            .git_ok(
                &self.repo,
                &["show", "refs/remotes/origin/main:.bay/policy.toml"],
            )
            .replacen("revision = 1", "revision = 2", 1);
        self.land(
            "suite",
            &[(".bay/policy.toml", &format!("{policy}{SUITE}"))],
        )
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

    /// One runner pass on the trunk's box: its whole result.
    fn pass(&self) -> Value {
        self.test_box
            .bay_ok(&self.repo, &["runner", "run", "--once"])
    }

    /// One runner pass on the trunk's box; its `bisect` rows, when it made any.
    fn runner_pass(&self) -> Option<Value> {
        bisect_rows(&self.pass())
    }

    /// Runner passes on the trunk's box, each with no `bisect` rows, until one runs `suite` on
    /// the tip: a pass runs one post check an environment, and `lint` may go first. That pass.
    fn suite_pass(&self) -> Value {
        for _ in 0..3 {
            let pass = self.pass();
            assert_eq!(bisect_rows(&pass), None, "{pass}");
            let ran_suite = pass["detail"]["ran"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|entry| entry["post"].as_array())
                .flatten()
                .any(|run| run["check"] == "suite");
            if ran_suite {
                return pass;
            }
        }
        panic!("three passes ran no suite on the tip");
    }

    /// The `suite` records this box's producer (`local`) holds on `commit`'s tree, as the remote
    /// holds them.
    fn recorded(&self, commit: &str) -> Vec<Value> {
        let tree = self
            .test_box
            .git_bare(&self.remote, &["rev-parse", &format!("{commit}^{{tree}}")]);
        let notes = self.test_box.git_bare(
            &self.remote,
            &[
                "notes",
                "--ref=refs/notes/bay/evidence/local",
                "show",
                tree.trim(),
            ],
        );
        let records: Vec<Value> = serde_json::from_str(&notes).unwrap();
        records
            .into_iter()
            .filter(|record| record["check"]["id"] == "suite")
            .collect()
    }

    /// Adds `suite` and lands a change that sets t1 to fail and touches `src/`: the post run on
    /// it fails t1, and `suite` is red with no pass below it. The change that added `suite`.
    fn broken(&self) -> (String, String) {
        let added = self.add_suite();
        self.land(
            "break",
            &[("units/t1", "fail\n"), ("src/b.rs", "fn b() {}\n")],
        );
        let pass = self.suite_pass();
        let red = self.red();
        assert_eq!(red.len(), 1, "{red:?}; the pass: {pass}");
        assert_eq!(red[0]["suspect"]["last_passed"], Value::Null, "{red:?}");
        added
    }
}

/// The `bisect` rows of runner pass `ran`, when it made any.
fn bisect_rows(ran: &Value) -> Option<Value> {
    ran["detail"]["ran"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|entry| entry.get("bisect").cloned())
}

fn mark((change, commit): &(String, String)) -> Value {
    json!({"merge": commit, "change": change})
}

fn tested((change, commit): &(String, String), verdict: &str) -> Value {
    json!({"merge": commit, "change": change, "verdict": verdict})
}

fn unit_ids(record: &Value) -> Vec<String> {
    record["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| unit["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn the_run_on_a_reds_base_asks_the_units_the_red_failed() {
    // GIVEN a red with no pass below its first failure, which failed t1
    let trunk = trunk();
    let added = trunk.broken();

    // WHEN a runner pass bisects THEN its run on the merge that added the check, which changes
    // no path, asks t1 and passes
    let report = trunk.runner_pass().expect("the runner runs the base");
    assert_eq!(report[0]["outcome"], "base_passed", "{report}");
    assert_eq!(
        report[0]["tested"],
        json!([tested(&added, "pass")]),
        "{report}"
    );
    let records = trunk.recorded(&added.1);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(
        records[0]["bisect"]["rerun"],
        json!(["t1"]),
        "{}",
        records[0]
    );
    assert_eq!(unit_ids(&records[0]), ["t1"], "{}", records[0]);

    // AND that pass is the range's good end
    let red = trunk.red();
    assert_eq!(red[0]["suspect"]["last_passed"], mark(&added), "{red:?}");
}

#[test]
fn a_base_run_that_asked_no_unit_and_ran_none_is_run_again() {
    // GIVEN a red with no pass below its first failure, and this box's record of an older bay's
    // run on its base: `unknown`, with no unit asked or run (the record command signs with a
    // producer key, given to that command alone, so the runner's own records stay as they are).
    // The record command judges a commit under its first parent's policy, and only a run under
    // the base landing's own policy counts (G947), so it records a commit of nothing on the
    // landing: the same tree, under the landing's policy, as the bisect's run there.
    let trunk = trunk();
    let added = trunk.broken();
    let tree = format!("{}^{{tree}}", added.1);
    let on_landing = trunk.test_box.git_ok(
        &trunk.repo,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=x@bay.invalid",
            "commit-tree",
            &tree,
            "-p",
            &added.1,
            "-m",
            "an older bay's run on the landing",
        ],
    );
    let key = fresh_key(&trunk.test_box, "local");
    let (code, written) = result_json(
        trunk
            .test_box
            .bay(&trunk.repo)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "bay.producerKey")
            .env("GIT_CONFIG_VALUE_0", &key)
            .args([
                "evidence",
                "record",
                "--kind",
                "check",
                "--check",
                "suite",
                "--environment",
                "local",
                "--verdict",
                "unknown",
                "--commit",
                &on_landing,
            ]),
    );
    assert_eq!(code, 0, "{written}");
    assert_eq!(trunk.recorded(&added.1).len(), 1);

    // WHEN a runner pass bisects THEN it runs the base again, asks t1, and passes
    let report = trunk.runner_pass().expect("the runner runs the base");
    assert_eq!(report[0]["outcome"], "base_passed", "{report}");
    let records = trunk.recorded(&added.1);
    assert_eq!(records.len(), 2, "{records:?}");
    // The older run was one under the base's own policy, so only what it asked and ran tells
    // it from a run that answers the red.
    assert_eq!(
        records[0]["manifest_digest"], records[1]["manifest_digest"],
        "{records:?}"
    );
    let ran = records
        .iter()
        .find(|record| record["verdict"] == "pass")
        .expect("the run on the base passed");
    assert_eq!(ran["bisect"]["rerun"], json!(["t1"]), "{ran}");
    let red = trunk.red();
    assert_eq!(red[0]["suspect"]["last_passed"], mark(&added), "{red:?}");
}

#[test]
fn a_bisect_step_on_a_landing_off_the_adapters_paths_asks_the_units_the_red_failed() {
    // GIVEN suite passes after `one`; then t1 is set to fail, a doc changes, and a change on src/
    // makes the post run fail t1
    let trunk = trunk();
    trunk.add_suite();
    trunk.land("one", &[("src/one.rs", "fn one() {}\n")]);
    let first = trunk.suite_pass();
    let fail = trunk.land("t1", &[("units/t1", "fail\n")]);
    let doc = trunk.land("doc", &[("docs/x", "x\n")]);
    trunk.land("two", &[("src/two.rs", "fn two() {}\n")]);
    trunk.suite_pass();
    let red = trunk.red();
    assert_eq!(red.len(), 1, "{red:?}");

    // WHEN a runner pass bisects THEN each step asks t1, though no landing it runs changed src/,
    // and the bisect names the landing that set t1 to fail
    let report = trunk.runner_pass().expect("the runner bisects");
    assert_eq!(
        report[0]["outcome"], "culprit",
        "{report}; the pass on one: {first}"
    );
    assert_eq!(report[0]["culprit"], mark(&fail), "{report}");
    let records = trunk.recorded(&doc.1);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(
        records[0]["bisect"]["rerun"],
        json!(["t1"]),
        "{}",
        records[0]
    );
    assert_eq!(records[0]["verdict"], "product_failure", "{}", records[0]);
}
