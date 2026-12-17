//! G1223 (BACKLOG 2026-12-17, the owner's ask: measure the flow of work of a whole fleet, as
//! OpenTelemetry measures software): the W3C trace context
//! (<https://www.w3.org/TR/trace-context/>) bay gives each check process in `TRACEPARENT`, the
//! environment carrier OpenTelemetry names, so the spans a test tool exports join the trace of
//! the change it checks.
//!
//! Nothing is stored: each id is derived from what the records already hold. A change's trace
//! id is the first 16 bytes of SHA-256 of its id; a check run's span id is the first 8 bytes of
//! SHA-256 of its candidate, the candidate's commit, its check and its retry. A run that checks
//! no single change (a batch, a step of a bisection, a test of the adapter) is a trace of its
//! own, named by its candidate id. A change id is unique in its repository, not across all: two
//! repositories' changes of one id share a trace id, and a collector that reads both draws them
//! as one trace.

use sha2::{Digest, Sha256};

use crate::agent_settings::hex;

/// SHA-256 of `parts`, each ended by a NUL.
fn digest(parts: &[&str]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher.finalize().to_vec()
}

/// The trace id of the change `change`, or of a run's own trace: 32 lowercase hex digits.
#[must_use]
pub fn trace_id(change: &str) -> String {
    hex(&digest(&["bay trace", change])[..16])
}

/// The span id of one run of a check: 16 lowercase hex digits. `run` names the run: its
/// candidate id, the candidate's commit, the check's id and environment, and its retry.
#[must_use]
pub fn span_id(run: &[&str]) -> String {
    let mut parts = vec!["bay span"];
    parts.extend_from_slice(run);
    hex(&digest(&parts)[..8])
}

/// The `TRACEPARENT` of a span: version `00`, the trace, the span, and the sampled flag, so a
/// tool that samples by its parent records its spans.
#[must_use]
pub fn parent(trace: &str, span: &str) -> String {
    format!("00-{trace}-{span}-01")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GIVEN one change and two runs of its checks
    /// WHEN their contexts are derived
    /// THEN each is a valid W3C `traceparent`, the trace is the change's, and each run its own
    /// span.
    #[test]
    fn a_change_is_one_trace_and_each_run_its_own_span() {
        let trace = trace_id("abc12345");
        assert_eq!(trace.len(), 32);
        assert_eq!(trace, trace_id("abc12345"));
        assert_ne!(trace, trace_id("abc12346"));
        let first = span_id(&["abc12345.1.1", "c0ffee", "lint", "local", "0"]);
        let retry = span_id(&["abc12345.1.1", "c0ffee", "lint", "local", "1"]);
        assert_eq!(first.len(), 16);
        assert_ne!(first, retry);
        let traceparent = parent(&trace, &first);
        let fields: Vec<&str> = traceparent.split('-').collect();
        assert_eq!(fields, ["00", trace.as_str(), first.as_str(), "01"]);
        assert!(
            traceparent
                .chars()
                .all(|c| c == '-' || c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{traceparent}"
        );
    }
}
