//! G1202 (a fleet finding, 2026-12-16: a post check whose adapter picks its units by the changed
//! paths passed on a merge that changed none of a unit's paths, so it never ran that unit. The
//! unit had failed on every tree for hours below that merge, and failed on the next merge, which
//! changed its paths. The red read the pass below as its pass and named the next merge its
//! culprit, so `[red] undo_after_s` could undo a change that broke nothing). A pass that gave no
//! unit the red's failing merges failed a pass is no pass of it: the walk reads past it, and names
//! it in `suspect.unran`. A bisect runs such a merge, and asks the units.
//!
//! Guards to mutate: in `src/red.rs`, `suspect`'s `unpassed` always empty (`next` is the
//! culprit); `fails_units` always `false` (the bisect's failures at `quiet` and `breaks` make them
//! flaky, the walk reads past them, and the red names no culprit); in `src/bisect.rs`,
//! `asked_or_ran` back to a record that ran any unit (the bisect runs neither, and stops
//! `undecided`).

#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use serde_json::{Value, json};
use support::{TestBox, result_json};

/// A pre check `tests` that always passes, and a post check `lint` on `conf/**`.
const POLICY: &str = "revision = 1\n\n[[check]]\nid = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\n\n[[check]]\nid = \"lint\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"conf/**\"]\n";

/// The post check a landing adds, on `src/**` and `lib/**`.
const SUITE: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"src/**\", \"lib/**\"]\n";

/// The adapter. `suite`'s units are the files under `units/`; a unit fails when its file says
/// `fail`. A change under `src/` reaches t1, and one under `lib/` reaches t2; the request's
/// `rerun` adds the units it names.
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
case "$changed" in *'"src/'*) wanted="$wanted t1" ;; esac
case "$changed" in *'"lib/'*) wanted="$wanted t2" ;; esac
units=
n=0
seen=" "
for u in $wanted $rerun; do
  case "$seen" in *" $u "*) continue ;; esac
  seen="$seen$u "
  verdict=pass
  [ "$(cat "units/$u")" = fail ] && verdict=product_failure
  units="$units${units:+,}{\"id\":\"$u\",\"verdict\":\"$verdict\"}"
  n=$((n + 1))
done
printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"selected":%s,"completed":%s},"checks":[%s]}' "$commit" "$tree" "$n" "$n" "$units"
"#;

pub(crate) struct Trunk {
    pub(crate) test_box: TestBox,
    pub(crate) repo: PathBuf,
}

/// A trunk with `[runner] post`, and `bisect_post` when `bisect`, whose units t1 and t2 pass.
pub(crate) fn trunk(bisect: bool) -> Trunk {
    trunk_with(bisect, ADAPTER)
}

/// [`trunk`], whose checks run `adapter`.
pub(crate) fn trunk_with(bisect: bool, adapter: &str) -> Trunk {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let config = format!("[runner]\npost = true\nbisect_post = {bisect}\n");
    let files = vec![
        ("scripts/bay-check".to_owned(), adapter.to_owned()),
        (".bay/policy.toml".to_owned(), POLICY.to_owned()),
        (".bay/config.toml".to_owned(), config),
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
    Trunk { test_box, repo }
}

impl Trunk {
    /// Lands a change named `name` that writes each of `files`: its change id and its commit on
    /// main.
    pub(crate) fn land(&self, name: &str, files: &[(&str, &str)]) -> (String, String) {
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
    pub(crate) fn add_suite(&self) -> (String, String) {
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
    pub(crate) fn red(&self) -> Vec<Value> {
        let red = self.test_box.bay_ok(&self.repo, &["status"])["detail"]["red"].clone();
        red.as_array()
            .unwrap()
            .iter()
            .filter(|row| row["check"] == "suite")
            .cloned()
            .collect()
    }

    /// One runner pass on the trunk's box: its whole result.
    pub(crate) fn pass(&self) -> Value {
        self.test_box
            .bay_ok(&self.repo, &["runner", "run", "--once"])
    }

    /// Runner passes on the trunk's box, each with no `bisect` rows, until one runs `suite` on
    /// the tip: a pass runs one post check an environment, and `lint` may go first.
    pub(crate) fn suite_pass(&self) {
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
                return;
            }
        }
        panic!("three passes ran no suite on the tip");
    }

    /// Lands `name` with `files` and runs `suite` on it.
    pub(crate) fn land_and_run(&self, name: &str, files: &[(&str, &str)]) -> (String, String) {
        let landed = self.land(name, files);
        self.suite_pass();
        landed
    }

    /// `suite` passes t1 on `good`; `breaks` sets t1 to fail and `quiet` follows it, each on
    /// `lib/` alone, so each passes t2 and never runs t1; `next` changes `src/`, and its run
    /// fails t1. The four merges, oldest first.
    fn scenario(&self) -> [(String, String); 4] {
        self.add_suite();
        let good = self.land_and_run("good", &[("src/one.rs", "fn one() {}\n")]);
        let breaks = self.land_and_run(
            "breaks",
            &[("units/t1", "fail\n"), ("lib/x.rs", "fn x() {}\n")],
        );
        let quiet = self.land_and_run("quiet", &[("lib/y.rs", "fn y() {}\n")]);
        let next = self.land_and_run("next", &[("src/two.rs", "fn two() {}\n")]);
        [good, breaks, quiet, next]
    }
}

/// The `bisect` rows of runner pass `ran`, when it made any.
pub(crate) fn bisect_rows(ran: &Value) -> Option<Value> {
    ran["detail"]["ran"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|entry| entry.get("bisect").cloned())
}

pub(crate) fn mark((change, commit): &(String, String)) -> Value {
    json!({"merge": commit, "change": change})
}

#[test]
fn a_pass_that_never_ran_the_failing_unit_is_read_past() {
    // GIVEN t1 fails on `next`, and the passes on `breaks` and `quiet` ran t2 alone
    let trunk = trunk(false);
    let [good, breaks, quiet, next] = trunk.scenario();

    // WHEN the red is read THEN its pass is `good`, the last run that passed t1, and it names no
    // culprit: `next` is where t1 was seen failing, not the cause
    let red = trunk.red();
    assert_eq!(red.len(), 1, "{red:?}");
    let suspect = &red[0]["suspect"];
    assert_eq!(red[0]["culprit"], Value::Null, "{red:?}");
    assert_eq!(suspect["last_passed"], mark(&good), "{red:?}");
    assert_eq!(
        suspect["merges"],
        json!([mark(&breaks), mark(&quiet), mark(&next)]),
        "{red:?}"
    );

    // AND it names the newest pass it read past, with the unit no run there passed
    assert_eq!(
        suspect["unran"],
        json!({"merge": quiet.1, "change": quiet.0, "units": ["t1"]}),
        "{red:?}"
    );
    let said = red[0]["say"].as_str().unwrap();
    assert!(said.contains("no run there passed t1"), "{said}");
}

#[test]
fn a_bisect_runs_a_pass_that_never_ran_the_failing_unit() {
    // GIVEN the same red, on a trunk that bisects its post checks
    let trunk = trunk(true);
    let [good, breaks, _, _] = trunk.scenario();

    // WHEN a runner pass bisects THEN it runs `quiet` and `breaks`, asks t1 at each, and names
    // `breaks`, which set t1 to fail
    let report = bisect_rows(&trunk.pass()).expect("the runner bisects");
    assert_eq!(report[0]["outcome"], "culprit", "{report}");
    assert_eq!(report[0]["culprit"], mark(&breaks), "{report}");

    // AND the red names it, right above `good`
    let red = trunk.red();
    assert_eq!(red.len(), 1, "{red:?}");
    assert_eq!(red[0]["culprit"]["merge"], breaks.1.as_str(), "{red:?}");
    assert_eq!(red[0]["suspect"]["last_passed"], mark(&good), "{red:?}");
    assert_eq!(red[0]["suspect"]["unran"], Value::Null, "{red:?}");
}
