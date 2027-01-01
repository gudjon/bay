//! G1424. A post check woken by its policy entry alone is asked about the landing that last woke it.
//!
//! An edit of only a check's policy entry (its time limit, say) owes the check a run in its new
//! form. No path in that range was the check's, so an adapter that picks its tests by changed paths
//! picked none and answered nothing, and as no answer ends the wait, it did so on every landing
//! after: the check had no verdict until someone touched its paths.
//!
//! The guard to mutate: `last_woken` in `src/bisect.rs`, always `from`: the check answers nothing.
//! No older landings read: a check no landing woke in 64 is red. An adapter path that always counts: the
//! adapter case is red. Without the `rerun` test: a red check is asked its culprit's paths again on every tip (G629).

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
        r#"if [ "$1" = suite ]; then units=$(printf '%s' "$req" | grep -oE '"(changed_paths|rerun)":\[[^]]*\]' | grep -oE '"(edge/[^"]*[.]py|suite.txt)"' | tr -d '"' | sort -u); {RESULT}; exit 0; fi"#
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

/// Lands a policy that gives `suite` the time limit `seconds`, and nothing else.
fn land_limit(test_box: &TestBox, repo: &Path, seconds: u32) {
    let remote = test_box.path().join("repo-remote.git");
    let policy = test_box.git_bare(&remote, &["show", "main:.bay/policy.toml"]);
    let (before, suite) = policy.split_once("id = \"suite\"").unwrap();
    let suite: Vec<String> = suite
        .lines()
        .map(|line| {
            if line.starts_with("timeout_s") {
                format!("timeout_s = {seconds}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    let text = format!("{before}id = \"suite\"{}\n", suite.join("\n"));
    land(test_box, repo, ".bay/policy.toml", &text);
}

#[test]
fn a_check_whose_policy_entry_alone_changed_is_asked_what_last_woke_it() {
    let (test_box, repo) = trunk();
    land(&test_box, &repo, "docs/a.md", "1\n");
    land_limit(&test_box, &repo, 90);
    assert_eq!(answers(&test_box, &repo), ["pass: edge/first.py"]);
    land(&test_box, &repo, "docs/a.md", "2\n");
    assert_eq!(
        answers(&test_box, &repo),
        ["pass: edge/first.py"],
        "the new entry ran nowhere yet"
    );
    land(&test_box, &repo, "docs/a.md", "3\n");
    assert_eq!(answers(&test_box, &repo), Vec::<String>::new());
}

/// Pushes `count` commits to main that each change `docs/far.md` alone.
fn push_docs(test_box: &TestBox, repo: &Path, count: usize) {
    test_box.git_ok(repo, &["fetch", "-q", "origin", "main"]);
    test_box.git_ok(repo, &["checkout", "-q", "--detach", "FETCH_HEAD"]);
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    for at in 0..count {
        std::fs::write(repo.join("docs/far.md"), format!("{at}\n")).unwrap();
        test_box.git_ok(repo, &["add", "docs/far.md"]);
        test_box.git_ok(repo, &["commit", "-qm", "docs"]);
    }
    test_box.git_ok(repo, &["push", "-q", "origin", "HEAD:main"]);
}

#[test]
fn a_check_last_woken_before_the_line_of_a_pass_is_asked_that_landing() {
    let (test_box, repo) = trunk();
    push_docs(&test_box, &repo, 70);
    land_limit(&test_box, &repo, 90);
    assert_eq!(answers(&test_box, &repo), ["pass: edge/first.py"]);
}

#[test]
fn an_adapter_that_picks_nothing_for_its_own_edit_is_asked_further_back_next() {
    let (test_box, repo) = trunk();
    let remote = test_box.path().join("repo-remote.git");
    let adapter = test_box.git_bare(&remote, &["show", "main:scripts/bay-check"]);
    land(
        &test_box,
        &repo,
        "scripts/bay-check",
        &format!("{adapter}\n# edited\n"),
    );
    assert!(!answers(&test_box, &repo).contains(&"pass: edge/first.py".to_owned()));
    land(&test_box, &repo, "docs/a.md", "1\n");
    assert_eq!(answers(&test_box, &repo), ["pass: edge/first.py"]);
}

#[test]
fn a_check_last_woken_by_a_path_with_no_test_is_asked_the_whole_line_next() {
    let (test_box, repo) = trunk();
    land(&test_box, &repo, "edge/second.py", "1\n");
    land(&test_box, &repo, "edge/notes.md", "1\n");
    assert_eq!(answers(&test_box, &repo), ["pass: edge/second.py"]);
    land_limit(&test_box, &repo, 90);
    assert!(
        !answers(&test_box, &repo)
            .iter()
            .any(|answer| answer.starts_with("pass"))
    );
    land(&test_box, &repo, "docs/a.md", "1\n");
    assert!(answers(&test_box, &repo)[0].contains("edge/second.py"));
}

#[test]
fn a_red_check_is_asked_its_failed_units_alone() {
    let (test_box, repo) = trunk();
    land(&test_box, &repo, "edge/red.py", "fail\n");
    land(&test_box, &repo, "edge/good.py", "1\n");
    assert_eq!(
        answers(&test_box, &repo),
        ["product_failure: edge/good.py edge/red.py"]
    );
    for text in ["1\n", "2\n"] {
        land(&test_box, &repo, "docs/a.md", text);
        let _ = answers(&test_box, &repo);
    }
    assert_eq!(answered(&test_box), ["product_failure: edge/red.py"]);
}
