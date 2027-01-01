//! G1421. A post check that a landing changed is asked about that landing again in its new form.
//!
//! Seen 2027-01-01 in a fleet: a landing changed a post check's adapter, and its own run passed, as
//! the check was before. The new check then ran on the next landing (G1409), asked what changed after
//! the first one. No path there was the check's, so its adapter picked no test and answered nothing,
//! and as no answer ends the wait, it did so on every landing after. A path one landing changed and
//! a later one put back did the same: the two ends of the range showed no change.
//!
//! The guard to mutate: `range_start` in `src/bisect.rs`, always `since`: the new check answers
//! nothing. `changed_since`, comparing the two ends alone: what was put back answers nothing.

// Each case runs a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// A shell line that prints a `bay.check.result/1` whose units are the words of `$units`: a file that
/// holds `fail` fails.
const RESULT: &str = r#"checks=""; n=0; for unit in $units; do n=$((n+1)); [ -n "$checks" ] && checks="$checks,"; verdict=pass; grep -q fail "$unit" 2>/dev/null && verdict=product_failure; checks="$checks{\"id\":\"$unit\",\"verdict\":\"$verdict\"}"; done; printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"discovered":%d,"selected":%d,"completed":%d},"checks":[%s]}' "$commit" "$tree" "$n" "$n" "$n" "$checks""#;

/// A post check `suite` that wakes on `edge/**`, names `suite.txt` as an adapter file, and runs one
/// unit for each of those paths in the request's `changed_paths` and `rerun`, and none for any other.
const POST: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\", \"suite.txt\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"edge/**\"]\n";

/// A trunk with the pre check `tests` and the post check `suite`, answered at its tip.
fn trunk() -> (TestBox, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let suite = format!(
        r#"if [ "$1" = suite ]; then units=$(printf '%s' "$req" | grep -oE '"(changed_paths|rerun)":\[[^]]*\]' | grep -oE '"(edge/[^"]*|suite.txt)"' | tr -d '"' | sort -u); {RESULT}; exit 0; fi"#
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
        &[("edge/a.py", "a = 1\n"), ("suite.txt", "1\n")],
        &files,
    );
    land(&test_box, &repo, "edge/first.py", "1\n");
    assert_eq!(answers(&test_box, &repo), ["pass: edge/first.py"]);
    (test_box, repo)
}

/// Lands a change that writes `text` to `path`.
fn land(test_box: &TestBox, repo: &Path, path: &str, text: &str) {
    let started = test_box.bay_ok(repo, &["start", path, "--paths", path]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    let file = view.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
}

/// What `suite` answered on main's tip after two passes of the runner: each record's verdict and
/// its units.
fn answers(test_box: &TestBox, repo: &Path) -> Vec<String> {
    for _ in 0..2 {
        let _ = test_box.bay_ok(repo, &["runner", "run", "--once"]);
    }
    answered(test_box)
}

/// What `suite` answered on main's tip.
fn answered(test_box: &TestBox) -> Vec<String> {
    suite_records(test_box)
        .iter()
        .map(|record| {
            let units: Vec<&str> = record["units"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|unit| unit["id"].as_str())
                .collect();
            format!(
                "{}: {}",
                record["verdict"].as_str().unwrap_or("none"),
                units.join(" ")
            )
        })
        .collect()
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
fn the_new_form_of_a_check_is_asked_about_the_landing_that_changed_it() {
    let (test_box, repo) = trunk();
    land(&test_box, &repo, "suite.txt", "2\n");
    assert_eq!(answers(&test_box, &repo), ["pass: suite.txt"]);
    land(&test_box, &repo, "docs/a.md", "1\n");
    assert_eq!(
        answers(&test_box, &repo),
        ["pass: suite.txt"],
        "the new check ran nowhere yet"
    );
    land(&test_box, &repo, "docs/a.md", "2\n");
    assert_eq!(answers(&test_box, &repo), Vec::<String>::new());
}

#[test]
fn a_run_of_a_red_check_by_name_is_asked_about_the_landing_that_changed_it() {
    let (test_box, repo) = trunk();
    land(&test_box, &repo, "edge/red.py", "fail\n");
    assert_eq!(answers(&test_box, &repo), ["product_failure: edge/red.py"]);
    // No pass holds the failed unit, so the old check is asked about the whole span. It answers that
    // unit here, so the next range starts at this landing (G629).
    land(&test_box, &repo, "suite.txt", "2\n");
    assert_eq!(
        answers(&test_box, &repo),
        ["product_failure: edge/first.py edge/red.py suite.txt"]
    );
    land(&test_box, &repo, "docs/a.md", "1\n");
    let _ = test_box
        .bay(&repo)
        .args(["runner", "run", "--once", "--check", "suite"])
        .output()
        .unwrap();
    assert_eq!(
        answered(&test_box),
        ["product_failure: edge/red.py suite.txt"]
    );
}

#[test]
fn a_path_a_later_landing_put_back_is_named() {
    for (path, was) in [("edge/a.py", "a = 1\n"), ("suite.txt", "1\n")] {
        let (test_box, repo) = trunk();
        land(&test_box, &repo, path, "other\n");
        // So main's tree is no earlier one, whose record would answer.
        land(&test_box, &repo, "docs/a.md", "1\n");
        land(&test_box, &repo, path, was);
        assert_eq!(
            answers(&test_box, &repo).first(),
            Some(&format!("pass: {path}"))
        );
    }
}
