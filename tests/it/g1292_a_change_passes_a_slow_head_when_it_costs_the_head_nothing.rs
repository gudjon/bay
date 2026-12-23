//! G1292 (owner ruling 2026-12-23, "a ready change passes a slow head"; a fleet measurement the
//! same week: while a half-hour check headed the line, changes of other files waited behind it
//! for its whole length). G791 holds every change behind a head under a long check, since a merge
//! past it used to cost that head its check. A head whose checks all declare `footprint = true` on
//! files a change leaves alone loses nothing by it (G1224): its check goes on and its record
//! carries. So such a change merges past it, however long the check has run and however many went
//! before it, and a change the check does read keeps its place.
//!
//! Guards to mutate, in `src/publish.rs`: `costs_nothing` returning `false` (nothing passes the
//! head), or reading `carried_across` as every check (the change of `src/` passes and the head
//! checks again); `predicted_reads` leaving out a declared read set (only the documents pass).

#![cfg(unix)]

use crate::support;

use std::time::Duration;

use support::PRODUCER;
use support::queued::{Check, OTHER_PRODUCER, Trust, finished, host_under};

fn check(id: &str, glob: &str) -> String {
    format!(
        "[[check]]\nid = \"{id}\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check {id}\"\n\
         adapter = [\"scripts/bay-check\"]\nwhen_paths = [\"{glob}\"]\nfootprint = true\n\
         expected_minimum = 1\ntimeout_s = 1800\n\n"
    )
}

/// GIVEN a head under a long check of `src/`, and behind it three documents, two changes of
/// `api/` with a check of their own, and one more change of `src/`
/// WHEN another runner makes its passes
/// THEN all five that the head's check does not read merge past it, the change of `src/` waits,
/// and the head merges on its first check
#[test]
fn changes_the_heads_check_does_not_read_pass_it_and_cost_it_no_check() {
    let policy = format!(
        "revision = 1\n\n[policy]\nsigning = \"approvals\"\nreuse_unsigned = true\n\n{}{}",
        check("code", "src/**"),
        check("api", "api/**")
    );
    let host = Check {
        config: "[policy]\nevidence_reuse = \"exact-inputs\"\n\n[runner]\nlease_s = 60\nheartbeat_s = 1\nahead = 8\n",
        policy: Some(&policy),
        seed: &[
            ("src/a.rs", "fn a() {}\n"),
            ("api/a.rs", "fn a() {}\n"),
            ("docs/a.md", "a\n"),
        ],
        hold_first: true,
        fails: "false",
    };
    let held = host_under(&host, Trust::Approvals);
    let slow = held.queue("slow", "src");
    let same = held.queue("same", "src");
    let mut unread = vec![held.queue("one", "api"), held.queue("two", "api")];
    for name in ["doc1", "doc2", "doc3"] {
        let path = format!("docs/{name}.md");
        unread.push(held.queue_with(name, &["docs"], &[(path.as_str(), "doc\n")]));
    }
    let a = held.executor("exec-a", PRODUCER);
    let b = held.executor("exec-b", OTHER_PRODUCER);
    for clone in [&a, &b] {
        held.test_box
            .git_ok(clone, &["config", "bay.testPasserHoldS", "0"]);
    }
    let runner_a = held.spawn(&a);
    held.wait_held();
    std::thread::sleep(Duration::from_secs(1));

    let mut passes = Vec::new();
    for _ in 0..3 {
        passes.push(held.pass(&b).to_string());
    }
    let merged = held.test_box.trunk_change_ids(&held.remote);
    for id in &unread {
        assert!(merged.contains(id), "{id} waits for the head: {passes:#?}");
    }
    assert!(
        !merged.contains(&same),
        "a change the head's check reads passed it: {passes:#?}"
    );
    assert!(!merged.contains(&slow), "the head merged unchecked");

    held.go();
    let ran = finished(runner_a);
    // The head may give way once for main's move and merge later in the same pass.
    let merged = held.test_box.trunk_change_ids(&held.remote);
    assert!(merged.contains(&slow), "the head did not merge: {ran}");
    let of_slow = held
        .requests()
        .iter()
        .filter(|request| request.to_string().contains(&slow))
        .count();
    assert_eq!(
        of_slow,
        1,
        "the head's check runs: {:?} {ran}",
        held.requests()
    );
}
