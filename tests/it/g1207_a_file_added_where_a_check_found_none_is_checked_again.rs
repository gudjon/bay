//! G1207 (a strategy review, 2026-12-17: an access time shows a read, never a lookup that found
//! nothing). A file added where a check looked and found none is checked again.
//!
//! A check with `footprint = "observed"` is reused on what it was seen to read and list (G374).
//! A lookup that finds nothing moves no access time, so a check that searches `inc/local/`
//! before `inc/shared/` reads only `inc/shared/x.h`. A change that adds `inc/local/x.h` then
//! changes what the check would read, and the stamp must not hold: a name added in the
//! directory of a read file, or in a directory above one, breaks it.
//!
//! The head adds `ui/one.rs` (and `inc/local/x.h` when `adds_local`); the second change adds
//! `api/two.rs`. On a tree with `api/two.rs`, the `api` check reads `api/a.rs` and the first
//! `x.h` it finds, and fails when that one says `cents`.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/throughput.rs` `observed_digest`: leave the parents out of the digest (the stamp
//!   holds, and the second change lands on a pass its check would not give).

#![cfg(unix)]

use crate::support;

use support::PRODUCER;
use support::queued::{Check, Held, OTHER_PRODUCER, finished, host, ran_for};

const CONFIG: &str = "[runner]\nlease_s = 30\nheartbeat_s = 1\nfootprint_lanes = true\n";

/// The policy: check `ui` on `ui/` (declared), and check `api` on `api/`, observed.
fn policy() -> String {
    let check = |id: &str, extra: &str| {
        format!(
            "\n[[check]]\nid = \"{id}\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 120\nwhen_paths = [\"{id}/\"]\n{extra}"
        )
    };
    format!(
        "revision = 1\n{}{}",
        check("ui", "footprint = true\n"),
        check("api", "footprint = \"observed\"\n")
    )
}

/// The search: `inc/local/x.h` first, then `inc/shared/x.h`; only a tree with `api/two.rs`
/// runs it.
const SEARCH: &str = "[ -e api/two.rs ] && { cat api/a.rs >/dev/null; if [ -f inc/local/x.h ]; then grep -q cents inc/local/x.h; else cat inc/shared/x.h >/dev/null; false; fi; }";

/// The second change is pre-checked on trunk's tip while the head's run holds, then the head
/// lands and the runner takes the second. Returns the host and the outcome of that pass.
fn queue(adds_local: bool) -> (Held, serde_json::Value, String, String) {
    let policy = policy();
    let held = host(&Check {
        config: CONFIG,
        policy: Some(&policy),
        seed: &[
            ("ui/a.rs", "fn a() {}\n"),
            ("api/a.rs", "fn a() {}\n"),
            ("inc/shared/x.h", "dollars\n"),
        ],
        hold_first: true,
        fails: SEARCH,
    });
    let mut files = vec![("ui/one.rs", "fn one() {}\n")];
    if adds_local {
        files.push(("inc/local/x.h", "cents\n"));
    }
    let one = held.queue_with("one", &["ui", "inc"], &files);
    let two = held.queue("two", "api");
    let a = held.executor("exec-a", PRODUCER);
    let b = held.executor("exec-b", OTHER_PRODUCER);
    let child = held.spawn(&a);
    held.wait_held();
    let ahead = held.pass(&b);
    assert_eq!(
        ran_for(&ahead, &two)["detail"]["precheck"]["on"],
        "tip",
        "{ahead}"
    );
    held.go();
    let outcome = finished(child);
    assert_eq!(ran_for(&outcome, &one)["decision"], "merged", "{outcome}");
    (held, outcome, one, two)
}

#[test]
fn a_file_added_where_the_check_found_none_is_checked_again() {
    let (held, outcome, _, two) = queue(true);
    let requests = held.requests();
    assert_eq!(
        requests.len(),
        3,
        "checked again, not carried: {requests:?}"
    );
    assert_ne!(
        ran_for(&outcome, &two)["decision"],
        "merged",
        "it landed on a pass its check would not give: {outcome}"
    );
}

#[test]
fn with_no_name_added_there_the_record_is_carried() {
    if !support::observes_reads(&support::TestBox::new()) {
        eprintln!("g1207: this box observes no reads; the case does not apply");
        return;
    }
    let (held, outcome, _, two) = queue(false);
    assert_eq!(ran_for(&outcome, &two)["decision"], "merged", "{outcome}");
    let requests = held.requests();
    assert_eq!(
        requests.len(),
        2,
        "carried, not checked again: {requests:?}"
    );
}
