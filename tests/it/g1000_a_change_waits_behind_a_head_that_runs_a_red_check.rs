//! G1000 (BACKLOG 418, a reading of the passing rule: `predicted_reads` skipped every post
//! check, but a head on the paths of a red post check runs that check before its merge (G677),
//! judged against its base, and that check may read anything). A change runs from its own place
//! past a head only when no red check of main blocks the head's paths: otherwise it waits, as it
//! waits behind a head whose check may read anything. A red check on other paths stops no pass.
//!
//! Guard to mutate: in `src/publish.rs` `predicted_reads`, the `crate::red::blocking` stop
//! (runner B runs the notes change past the head on `src/` while the head's check runs).

// Each case runs shell scripts (the check's adapter, the relay), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use support::queued::{Check, Held, OTHER_PRODUCER, finished, host, ran_for};
use support::{PRODUCER, wait_lease_names};

/// Evidence reuse on, so a runner may pass a head (as `batch` turns it on in G846).
const CONFIG: &str = "[policy]\nevidence_reuse = \"exact-inputs\"\n\n[runner]\nlease_s = 30\nheartbeat_s = 1\nahead = 4\npost = true\n";

/// `suite` fails while `src/bad.rs` exists.
const FAILS: &str = "[ \"$1\" = suite ] && [ -e src/bad.rs ]";

/// The policy: check `code` on `src/**` and check `notes` on `notes/**`, each on what it
/// observed, and the post check `suite` on `src/**`.
fn policy() -> String {
    let check = |id: &str, glob: &str| {
        format!(
            "\n[[check]]\nid = \"{id}\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check {id}\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 120\nwhen_paths = [\"{glob}\"]\nfootprint = \"observed\"\n"
        )
    };
    format!(
        "revision = 1\n{}{}\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 120\nwhen_paths = [\"src/**\"]\n",
        check("code", "src/**"),
        check("notes", "notes/**")
    )
}

/// A host whose main is red on `suite` (the change `bad` landed `src/bad.rs`, and runner A
/// ran the post check on it), with runner A's and runner B's clones, and the change id of `bad`.
fn red_main() -> (Held, PathBuf, PathBuf, String) {
    let policy = policy();
    let seed = [("src/a.rs", "fn a() {}\n"), ("notes/a.rs", "fn a() {}\n")];
    let held = host(&Check {
        config: CONFIG,
        policy: Some(&policy),
        seed: &seed,
        hold_first: false,
        fails: FAILS,
    });
    let a = held.executor("exec-a", PRODUCER);
    let b = held.executor("exec-b", OTHER_PRODUCER);
    let bad = held.queue("bad", "src");
    // Passes until one runs nothing more: the landing, and the post work on main after it.
    let mut runs = usize::MAX;
    for _ in 0..6 {
        if held.requests().len() == runs {
            break;
        }
        runs = held.requests().len();
        let _ = held.pass(&a);
    }
    assert_eq!(held.test_box.trunk_change_ids(&held.remote), [bad.clone()]);
    let red = held.test_box.bay_ok(&a, &["status"])["detail"]["red"].clone();
    assert_eq!(red[0]["check"], "suite", "main is not red on suite: {red}");
    (held, a, b, bad)
}

/// Runner A in the background, its next run held once it starts, holding `head`'s lease for
/// `head` alone.
fn checking(held: &Held, a: &Path, head: &str) -> (std::process::Child, u32) {
    let next = u32::try_from(held.requests().len()).unwrap() + 1;
    held.hold_run(next);
    let runner = held.spawn(a);
    held.wait_held_run(next);
    wait_lease_names(&held.remote, head, &[format!("{head}.1")]);
    (runner, next)
}

#[test]
fn a_change_waits_behind_a_head_that_runs_a_red_check() {
    // GIVEN main red on `suite`, a code change at the head, and a notes change behind it that no
    // check of the head's paths but `suite` reads
    let (held, a, b, bad) = red_main();
    let head = held.queue("head", "src");
    let passer = held.queue("passer", "notes");
    // AND runner A checks the head, whose check waits
    let (runner_a, run) = checking(&held, &a, &head);

    // WHEN runner B makes a pass
    let during = held.pass(&b);

    // THEN the notes change keeps its place: the head runs `suite` before its merge, and
    // `suite` may read it
    assert_eq!(ran_for(&during, &passer)["decision"], "queued", "{during}");
    assert_eq!(held.test_box.trunk_change_ids(&held.remote), [bad.clone()]);
    // AND it lands after the head
    held.go_run(run);
    let first = finished(runner_a);
    let mut after = Vec::new();
    for _ in 0..2 {
        after.push(held.pass(&a));
    }
    assert_eq!(
        held.test_box.trunk_change_ids(&held.remote),
        [bad, head, passer],
        "{first} {after:?}"
    );
}

#[test]
fn a_red_check_on_other_paths_stops_no_pass() {
    // GIVEN main red on `suite`, a notes change at the head, and a code change behind it
    let (held, a, b, bad) = red_main();
    let head = held.queue("head", "notes");
    let passer = held.queue("passer", "src");
    // AND runner A checks the head, whose check waits
    let (runner_a, run) = checking(&held, &a, &head);

    // WHEN runner B makes a pass
    let during = held.pass(&b);

    // THEN the code change lands past the head: no check of the head's paths reads it, and
    // `suite`, red on its own paths, adds no failure there
    assert_eq!(ran_for(&during, &passer)["decision"], "merged", "{during}");
    assert_eq!(
        held.test_box.trunk_change_ids(&held.remote),
        [bad.clone(), passer.clone()]
    );
    // AND the head lands after it
    held.go_run(run);
    let first = finished(runner_a);
    let mut after = Vec::new();
    for _ in 0..2 {
        after.push(held.pass(&a));
    }
    assert_eq!(
        held.test_box.trunk_change_ids(&held.remote),
        [bad, passer, head],
        "{first} {after:?}"
    );
}
