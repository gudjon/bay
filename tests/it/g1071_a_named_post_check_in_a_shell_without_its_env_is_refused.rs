//! G1071 (BACKLOG 501, a fleet finding, 2026-12-06: `bay runner run --once --check <id>` from a
//! seat's shell, which lacks the variables the runner's service sets, ran the check without them
//! and wrote an infrastructure failure for main's tip). A named post check whose policy entry
//! declares a variable in `env` that the shell does not set is refused before it runs, with the
//! variable named, and writes no record; the same ask with the variable set runs it.
//!
//! Guard to mutate: the `unset` test in `bisect::named` (`src/bisect.rs`); drop it and the
//! refused ask runs and writes an infrastructure-failure record.

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::g822_a_post_check_runs_on_one_live_runner::{land, runs_of, two_runners_with};
use crate::support;

use std::path::Path;

use support::{TestBox, result_json};

/// `bay runner run --once --check suite` in `repo`, with `SUITE_TOKEN` set when `token` is given.
fn ask(test_box: &TestBox, repo: &Path, token: Option<&str>) -> (i32, serde_json::Value) {
    let mut bay = test_box.bay(repo);
    bay.args(["runner", "run", "--once", "--check", "suite"]);
    if let Some(token) = token {
        bay.env("SUITE_TOKEN", token);
    }
    result_json(&mut bay)
}

/// The notes refs on the remote, one `<sha> <ref>` line each.
fn notes(test_box: &TestBox, repo: &Path) -> String {
    test_box.git_ok(repo, &["ls-remote", "origin", "refs/notes/*"])
}

#[test]
fn a_named_post_check_in_a_shell_without_its_env_is_refused_and_writes_no_record() {
    // GIVEN two runners, and the post check `suite`, whose policy entry declares SUITE_TOKEN in env
    let test_box = TestBox::new();
    let (owner, other, runs) = two_runners_with(&test_box, 600, "", "env = [\"SUITE_TOKEN\"]\n");
    land(&test_box, &owner, "src", "src/s0.rs");
    let before = notes(&test_box, &other);

    // WHEN the other runner is asked to run it from a shell that does not set SUITE_TOKEN
    let (code, ran) = ask(&test_box, &other, None);

    // THEN it is refused, with the variable named
    assert_ne!(code, 0, "{ran}");
    assert_eq!(ran["decision"], "failed", "{ran}");
    let why = ran["detail"].as_str().unwrap_or_default();
    assert!(why.contains("does not set SUITE_TOKEN"), "{why}");
    // AND the check did not run, and no record was written
    assert_eq!(runs_of(&runs), 0, "a refused ask ran the check");
    assert_eq!(
        notes(&test_box, &other),
        before,
        "a refused ask wrote a record"
    );

    // WHEN it is asked from a shell that sets SUITE_TOKEN
    let (code, ran) = ask(&test_box, &other, Some("token"));

    // THEN it runs the check once, and the check passes
    assert_eq!(code, 0, "{ran}");
    assert_eq!(
        ran["detail"]["ran"][0]["post"][0]["verdict"], "pass",
        "{ran}"
    );
    assert_eq!(runs_of(&runs), 1);
}
