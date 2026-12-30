//! G1396 (seen 2026-12-30: an install's last word to another agent was dropped, as another writer
//! held the one lock of the store the talks live in): the host's refusal said nothing of the talk,
//! but `bay talk` read it as one, and removed the talk here too.
//!
//! The push runs again a second later. A lock held longer leaves the talk here, and a later call
//! sends it.
//!
//! Guards to mutate: in `src/git.rs`, no `push_locked` in `tried_again` (the first talk is not
//! sent at once); in
//! `src/talk/send.rs` `push`, no `store_locked` (the second one is dropped as refused).

#![cfg(unix)]

use crate::support::plain_talk::Plain;
use crate::support::write_executable;

/// Makes the store of `case`'s remote refuse its next `times` pushes as locked.
fn lock(case: &Plain, times: usize) {
    let left = case.test_box.path().join("left");
    std::fs::write(&left, "x\n".repeat(times)).unwrap();
    write_executable(
        &case.remote.join("hooks/pre-receive"),
        &format!(
            "#!/bin/sh\ncat > /dev/null\n[ -s '{0}' ] || exit 0\nsed -i.old 1d '{0}'\necho 'error: cannot lock references' >&2\nexit 1\n",
            left.display()
        ),
    );
}

#[test]
fn a_talk_sent_while_the_hosts_store_is_locked_arrives() {
    let case = Plain::approvals();

    // GIVEN a host whose store another writer holds for a moment
    lock(&case, 1);
    // WHEN a talk is sent
    let (code, sent) = case.talk("agent", &["agent-b", "Pick the codec"]);
    // THEN it is there
    assert_eq!(code, 0, "{sent}");
    assert_eq!(sent["state"], "sent", "{sent}");
    assert_eq!(case.remote_talks().len(), 1);

    // GIVEN a host whose store stays locked
    lock(&case, 1000);
    // WHEN a talk is sent
    let (code, kept) = case.talk("agent", &["agent-b", "Pick the port"]);
    // THEN it is kept, not refused
    assert_eq!(code, 0, "{kept}");
    assert_eq!(kept["state"], "not_pushed", "{kept}");
    // AND the sender's next command, once the lock is gone, sends it
    lock(&case, 0);
    let (code, status) = case.bay("agent", &["status"]);
    assert_eq!(code, 0, "{status}");
    assert_eq!(case.remote_talks().len(), 2, "{status}");
}
