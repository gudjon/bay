//! G1223 (BACKLOG 2026-12-17, the owner's 11:06Z ask: measure the flow of work as
//! OpenTelemetry measures software). Each check process starts with the W3C trace context of
//! the change it checks in `TRACEPARENT`, the environment carrier OpenTelemetry names, so the
//! spans a test tool exports join the change's trace. The trace id is derived from the change
//! id ([`bay::trace`]), and a policy that declares `TRACEPARENT` in `env` is invalid: the
//! executor's own trace never overrides it.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/check.rs` `run_one`: `.env("TRACEPARENT", traceparent(entry, candidate))` (drop it:
//!   the check sees no context and ends unknown);
//! - `src/check.rs` `traceparent`: `candidate.change.map_or(candidate.id, |change| &change.id)`
//!   (make it `candidate.id`: the trace is not the change's);
//! - `src/policy.rs` `BASELINE_VARIABLES`: `"TRACEPARENT"` (drop it: the policy is valid).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use support::{TestBox, check_files, passing_result, result_json};

/// Each failed condition exits without a result, so the check is unknown, never a pass. Only a
/// tree that names the trace it wants is judged: the change's candidate.
const BEFORE: &str = "if [ -f src/trace-id ]; then\n\
     want=$(cat src/trace-id)\n\
     case \"$TRACEPARENT\" in\n\
     00-\"$want\"-????????????????-01) ;;\n\
     *) echo \"TRACEPARENT is $TRACEPARENT, want the trace $want\" >&2; exit 3 ;;\n\
     esac\n\
     fi";

#[test]
fn a_check_runs_in_the_trace_of_the_change_it_checks() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = check_files(BEFORE, &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let (change, view) = test_box.start_and_edit(&repo);
    std::fs::write(view.join("src/trace-id"), bay::trace::trace_id(&change)).unwrap();

    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");
}

#[test]
fn a_policy_that_declares_traceparent_is_invalid() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files: Vec<(String, String)> = check_files("true", &passing_result(1), 1, 60)
        .into_iter()
        .map(|(path, text)| {
            if path == ".bay/policy.toml" {
                (path, format!("{text}env = [\"TRACEPARENT\"]\n"))
            } else {
                (path, text)
            }
        })
        .collect();
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let (_, view) = test_box.start_and_edit(&repo);

    let (code, refused) = result_json(
        test_box
            .bay(&view)
            .env(
                "TRACEPARENT",
                "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01",
            )
            .args(["merge", "--wait"]),
    );
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "POLICY_INVALID", "{refused}");
}
