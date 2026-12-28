//! G1371 (a review of another tool's messages to agents, 2026-12-28): a mistyped command or flag
//! under `--json` printed nothing on stdout, so an agent, told to read the document there, had no
//! answer. It now has one, and the exit code stays 2.
//!
//! Guards to mutate, in `src/main.rs`: `parse` without the `json_asked` branch (stdout is empty);
//! `json_asked` without its `take_while` (a value after `--` asks for the document).

use crate::support;

use support::TestBox;

/// `bay <words>`: its exit code, stdout and stderr.
fn run(case: &TestBox, words: &[&str]) -> (Option<i32>, String, String) {
    let out = case.bay(case.path()).args(words).output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn a_mistyped_command_line_under_json_is_a_document() {
    let case = TestBox::new();
    for (words, why, tip) in [
        (&["status", "--jsn", "--json"][..], "--jsn", "--json"),
        (&["--json", "mrege"], "mrege", "merge"),
        (&["land", "--json"], "`bay merge`", ""),
        (&["status", "--json", "--actor"], "--actor", ""),
        (&["start", "--json"], "not provided: <INTENT>", ""),
    ] {
        let (code, out, err) = run(&case, words);
        assert_eq!(code, Some(2), "{words:?}: {out}{err}");
        let result: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(result["schema"], "bay.result/1", "{result}");
        assert_eq!(result["decision"], "blocked", "{result}");
        assert_eq!(result["reason"], "COMMAND_INVALID", "{result}");
        let detail = &result["detail"];
        assert!(detail["why"].as_str().unwrap().contains(why), "{result}");
        assert!(
            detail["tip"].as_str().unwrap_or("").contains(tip),
            "{result}"
        );
        // A log that keeps stderr alone still names the cause.
        let word = why.split(' ').next_back().unwrap();
        assert!(err.contains(word), "{err}");
    }
}

#[test]
fn without_json_stdout_stays_empty() {
    let case = TestBox::new();
    for words in [
        &["status", "--jsn"][..],
        &["merge", "--bogus", "--", "--json"],
    ] {
        let (code, out, err) = run(&case, words);
        assert_eq!(code, Some(2), "{err}");
        assert_eq!(out, "", "{words:?}");
    }
}

#[test]
fn a_help_page_is_no_error() {
    let case = TestBox::new();
    let (code, out, _) = run(&case, &["merge", "--json", "--help"]);
    assert_eq!(code, Some(0));
    assert!(!out.contains("COMMAND_INVALID"), "{out}");
}
