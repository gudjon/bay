//! G1435 (seen 2027-01-02, the first whole Codex session with bay): an agent's own sandbox stops
//! bay. Codex runs each shell command with no network, most folders read-only and no right to
//! make a sandbox inside its own, so bay reaches no remote, writes no state and runs no check.
//! bay then blamed the network, or the machine, and named a setting that turns check sandboxes
//! off for good. In such a shell a result that fails for one of those causes says instead what
//! helps: the same command outside that sandbox, as the user approves it. bay itself never
//! leaves the sandbox, and a result of any other cause keeps its own words.

use serde_json::Value;

use crate::result::{BayResult, Decision, Reason};

/// What Codex sets in the shells it starts. It sets the last two outside its sandbox too, so on
/// Linux they count only beside [`held`]; on macOS the first is set inside it alone.
const MARKS: [&str; 3] = [
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "CODEX_THREAD_ID",
];

/// Why no check runs here, in place of [`crate::check::NO_SANDBOX`].
pub const NO_CHECK: &str = "this shell is in Codex's own sandbox, where bay can make no check \
     sandbox, so the check did not run; the same command outside Codex's sandbox runs it";

const SAY: &str = "Not finished: Codex's sandbox around this shell stops bay. Run the same \
     command outside that sandbox, if the user approves.";

const NEXT: &str = "Ask the user's approval to run this same command outside Codex's sandbox; \
     change no sandbox setting of bay or Codex.";

/// How the system says that a write or a call is not allowed in the sandbox.
const DENIED: [&str; 2] = ["Read-only file system", "Operation not permitted"];

/// Whether this process runs in an agent's sandbox. Once the user approves a command outside it,
/// this is false, though Codex's variables stay.
#[must_use]
pub fn here() -> bool {
    let set = |mark: &str| std::env::var_os(mark).is_some_and(|value| !value.is_empty());
    if cfg!(target_os = "linux") {
        MARKS.iter().any(|mark| set(mark)) && held()
    } else {
        set(MARKS[0])
    }
}

/// Whether Linux says that this process can gain no rights (`no_new_privs`), as each process in
/// Codex's sandbox is: a command approved outside it is not.
fn held() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|status| {
        status
            .lines()
            .filter_map(|line| line.strip_prefix("NoNewPrivs:"))
            .any(|value| value.trim() == "1")
    })
}

/// Puts the sandbox's own way out in `result`, in an agent's sandbox, when the sandbox stopped it.
pub fn explain(result: &mut BayResult) {
    if stopped(result) && here() {
        result.next = Some(NEXT.to_owned());
        // Work saved here is not lost, so its own sentence stays.
        if result.decision == Decision::Queued {
            return;
        }
        result.human = result.human.take().map(|human| format!("{SAY}\n\n{human}"));
        result.told = Some(SAY.to_owned());
    }
}

/// Whether a sandbox can be the cause of `result`: no remote, no check sandbox, or a write
/// refused. Work that is saved and waits for a runner is not stopped.
fn stopped(result: &BayResult) -> bool {
    match result.decision {
        Decision::Ok | Decision::Landed => return false,
        Decision::Queued => return result.waiting_for.as_deref() == Some("remote"),
        _ => {}
    }
    let detail = result.detail.as_ref();
    match result.reason {
        Some(Reason::SandboxAbsent) => true,
        Some(Reason::RemoteUnreachable) => !detail.is_some_and(remote_not_set),
        Some(_) => {
            own_words(detail, |text| text.contains(NO_CHECK) || away(text))
                || detail.is_some_and(no_check_ran)
        }
        None => own_words(detail, |text| {
            text.contains(NO_CHECK)
                || away(text)
                || DENIED.iter().any(|denied| text.contains(denied))
        }),
    }
}

/// Whether a check of a merge did not run for want of a sandbox: each names its own reason.
fn no_check_ran(detail: &Value) -> bool {
    detail["checks"].as_array().is_some_and(|checks| {
        checks
            .iter()
            .filter_map(|check| check["why"].as_str())
            .any(|why| why.contains(NO_CHECK))
    })
}

fn away(text: &str) -> bool {
    crate::git::never_connected(text)
}

/// Whether `bay doctor` found no remote set, which no sandbox causes.
fn remote_not_set(detail: &Value) -> bool {
    detail["rows"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["name"] == "remote" && row["state"] == "not configured")
    })
}

/// Whether `holds` is true of the reason `detail` gives, never of a check's `output`.
fn own_words(detail: Option<&Value>, holds: impl Fn(&str) -> bool) -> bool {
    detail.is_some_and(|detail| {
        detail.as_str().is_some_and(&holds)
            || ["why", "error", "message", "fetch_error"]
                .iter()
                .filter_map(|field| detail[*field].as_str())
                .any(&holds)
    })
}

#[cfg(test)]
mod tests {
    use super::{NO_CHECK, stopped};
    use crate::result::{BayResult, Decision, Reason};
    use serde_json::json;

    #[test]
    fn only_what_a_sandbox_stops_is_its_fault() {
        for theirs in [
            BayResult::blocked(Reason::RemoteUnreachable),
            BayResult::failed("cannot write /h/x: Read-only file system (os error 30)"),
            BayResult::failed(NO_CHECK),
            BayResult::failed("git fetch failed: fatal: Could not resolve host: h"),
            BayResult::blocked(Reason::ConfigMissing)
                .with_detail(json!({"fetch_error": "ssh: Could not resolve hostname h"})),
            BayResult::blocked(Reason::CheckUnknown)
                .with_detail(json!({"checks": [{"id": "suite", "why": NO_CHECK}]})),
        ] {
            assert!(stopped(&theirs), "{theirs:?}");
        }
        for own in [
            BayResult::ok(json!({"note": "Read-only file system"})),
            BayResult::failed("no such change"),
            BayResult::blocked(Reason::MergeConflict),
            BayResult::blocked(Reason::CheckFailed)
                .with_detail(json!({"why": "a test says Read-only file system"})),
            BayResult::new(Decision::Failed)
                .with_detail(json!({"why": "exit 1", "output": "Read-only file system"})),
            BayResult::new(Decision::Queued).with_detail(json!({"sandbox": NO_CHECK})),
            BayResult::blocked(Reason::RemoteUnreachable)
                .with_detail(json!({"rows": [{"name": "remote", "state": "not configured"}]})),
        ] {
            assert!(!stopped(&own), "{own:?}");
        }
    }
}
