//! G1091 (BACKLOG 398). A post run that answered nothing is not its check's last answer.
//!
//! A runner runs each post check once on main's newest tip and asks it what changed since the
//! newest landing this box holds a record of the check on (G439). On 2026-11-28 a runner had no
//! node kit: its post run on one tip was an `infra_failure` and ran no unit, yet that record
//! counted as the check's last run, so the run on the next tip was asked only what changed after
//! that tip. An adapter that picks its units by changed paths then never ran the units of the
//! tip that tested nothing, and a tip off the check's paths did not run it at all. Now a record
//! that answered nothing is no answer: the next run is asked what changed since the check's last
//! answer, and no further back. It is still a run: the order of post checks counts it (G433,
//! g373's `a_post_check_that_never_answers_starves_no_other`).
//!
//! The guards to mutate, in `bisect::last_runs` (`src/bisect.rs`): count a record that answered
//! nothing as an answer, and the tip after it is not run; drop the read of an older answer, and
//! the run is asked about the whole span, the path of the landing it last answered on included.

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// A shell line that prints a `bay.check.result/1` whose passing units are the words of `$units`.
const RESULT: &str = r#"checks=""; n=0; for unit in $units; do n=$((n+1)); [ -n "$checks" ] && checks="$checks,"; checks="$checks{\"id\":\"$unit\",\"verdict\":\"pass\"}"; done; printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"discovered":%d,"selected":%d,"completed":%d},"checks":[%s]}' "$commit" "$tree" "$n" "$n" "$n" "$checks""#;

/// A shell line that prints a `bay.check.result/1` of a machine with no kit: its one unit is an
/// `infra_failure`, so the run answers nothing.
const NO_KIT: &str = r#"printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"discovered":1,"selected":1,"completed":1},"checks":[{"id":"kit","verdict":"infra_failure","reason":"this machine has no kit"}]}' "$commit" "$tree""#;

/// A post check `suite` that wakes on `edge/**` and, like a suite that picks its tests by the
/// changed paths, runs one unit per changed path under `edge/` and none for any other change.
const POST: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"edge/**\"]\n";

/// A trunk with the pre check `tests` and the post check `suite`, which answers as a machine with
/// no kit while the returned marker file exists (it asks the test, as a check sees nothing of the
/// box, G62); returns the box, the repo and the marker.
fn trunk() -> (TestBox, PathBuf, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let marker = test_box.path().join("no-kit");
    let marked = test_box.relay(&format!("[ -e '{}' ]", marker.display()));
    let suite = format!(
        r#"if [ "$1" = suite ]; then {marked}if [ $? = 0 ]; then {NO_KIT}; exit 0; fi; units=$(printf '%s' "$req" | grep -o '"edge/[^"]*"' | tr -d '"' | sort -u); {RESULT}; exit 0; fi"#
    );
    let mut files = check_files(&suite, &passing_result(1), 1, 60);
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str(POST);
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\npost = true\n".to_owned(),
    ));
    test_box.seed_with_check(
        &repo,
        &[("edge/a.py", "a = 1\n"), ("docs/readme.md", "readme\n")],
        &files,
    );
    (test_box, repo, marker)
}

/// Lands a change that writes `path`.
fn land(test_box: &TestBox, repo: &Path, path: &str) {
    let dir = path.split('/').next().unwrap();
    let started = test_box.bay_ok(repo, &["start", path, "--paths", dir]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(path), format!("{path}\n")).unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
}

/// One runner pass in `repo`.
fn pass(test_box: &TestBox, repo: &Path) -> Value {
    test_box.bay_ok(repo, &["runner", "run", "--once"])
}

/// This box's records of `suite` on main's tip tree.
fn suite_records(test_box: &TestBox) -> Vec<Value> {
    let remote = test_box.path().join("repo-remote.git");
    let tree = test_box.git_bare(&remote, &["rev-parse", "main^{tree}"]);
    let notes = test_box
        .git(&remote)
        .args([
            "--git-dir",
            remote.to_str().unwrap(),
            "notes",
            "--ref=refs/notes/bay/evidence/local",
            "show",
            tree.trim(),
        ])
        .output()
        .unwrap();
    if !notes.status.success() {
        return Vec::new();
    }
    serde_json::from_slice::<Vec<Value>>(&notes.stdout)
        .unwrap_or_default()
        .into_iter()
        .filter(|record| record["check"]["id"] == "suite")
        .collect()
}

#[test]
fn the_run_after_one_that_answered_nothing_is_asked_since_the_last_answer() {
    // GIVEN suite answered on the first tip, and answered nothing on the next (no kit)
    let (test_box, repo, marker) = trunk();
    land(&test_box, &repo, "edge/a.py");
    let _ = pass(&test_box, &repo);
    assert_eq!(
        suite_records(&test_box).len(),
        1,
        "suite ran on the first tip"
    );
    std::fs::write(&marker, "").unwrap();
    land(&test_box, &repo, "edge/b.py");
    let none = pass(&test_box, &repo);
    let records = suite_records(&test_box);
    assert_eq!(
        records.first().map(|record| record["verdict"].clone()),
        Some(Value::from("infra_failure")),
        "suite did not answer nothing on the second tip: {none}"
    );
    std::fs::remove_file(&marker).unwrap();
    // WHEN a tip off suite's paths lands, and the runner passes
    land(&test_box, &repo, "docs/c.md");
    let ran = pass(&test_box, &repo);
    // THEN suite runs there, asked since its last answer: the path of the tip that answered
    // nothing is in its range
    let records = suite_records(&test_box);
    let record = records
        .first()
        .unwrap_or_else(|| panic!("suite did not run after a run that answered nothing: {ran}"));
    assert_eq!(record["verdict"], "pass", "{record}");
    let units: Vec<&str> = record["units"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|unit| unit["id"].as_str())
        .collect();
    assert!(units.contains(&"edge/b.py"), "{record}");
    assert!(
        !units.contains(&"edge/a.py"),
        "the run was asked about landings before its last answer: {record}"
    );
}
