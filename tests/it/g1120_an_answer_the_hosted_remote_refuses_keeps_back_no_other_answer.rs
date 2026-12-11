//! G1120 (a fleet origin, 2026-12-11 from 00:15Z: the hosted remote refused whole each push of
//! the ready answers, for two answers its push rules refused, so it took no answer, and each
//! machine that wrote through the relay read UNKNOWN though the origin took its writes). A push of
//! answers the hosted remote refuses whole goes again in halves, so an answer it cannot take keeps
//! back no other answer.
//!
//! Guard to mutate: `src/origin/relayed.rs` `send_answers`: never halve a push (the hosted remote
//! takes none of the answers).

// The hosted remote's hook is a shell script, so this runs on Unix only.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, fleet, serve_once, value,
};
use crate::g1073_a_machine_that_cannot_reach_its_origin_writes_through_its_relay::{
    answer, request,
};
use crate::support::TestBox;

#[test]
fn an_answer_the_hosted_remote_refuses_keeps_back_no_other_answer() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();

    // The hosted remote declines each push that holds an answer to one machine, as GitHub's push
    // rules refused each push that held one of two answers.
    let hook = hosted.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\nwhile read old new ref; do case \"$ref\" in refs/bay-relay-done/laptop-c/*) echo 'Repository rule violations found' >&2; exit 1;; esac; done\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let machines = ["laptop-a", "laptop-b", "laptop-c"];
    let mut ids = Vec::new();
    for machine in machines {
        let topic = commit_on(&test_box, &repo, &trunk, machine);
        let name = format!("refs/heads/{machine}");
        let writes = [(name.as_str(), "", topic.as_str())];
        ids.push(request(&test_box, &repo, &hosted, machine, &writes));
    }

    // One pass: the push of the three answers is refused whole, then its halves go, the second
    // in halves again, down to the one answer.
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["taken"], 3, "{served}");
    assert_eq!(relay["answered"], 2, "{served}");
    assert_eq!(relay["declined"], 1, "{served}");
    assert_eq!(relay["split"], 4, "{served}");
    assert_eq!(relay["deleted"], 2, "{served}");
    for (machine, id) in machines.iter().zip(&ids) {
        let said = answer(&test_box, &hosted, machine, id);
        if *machine == "laptop-c" {
            assert_eq!(said, None, "{served}");
            // The origin holds the answer, so it never applies the request again.
            let kept = answer(&test_box, &origin, machine, id).unwrap();
            assert_eq!(kept["taken"], true, "{kept}");
        } else {
            assert_eq!(said.unwrap()["taken"], true, "{served}");
        }
    }

    // The next pass sends the refused answer in a push of its own, and halves nothing.
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["replayed"], 1, "{served}");
    assert_eq!(relay["answered"], 0, "{served}");
    assert_eq!(relay["declined"], 1, "{served}");
    assert_eq!(relay["split"], 0, "{served}");
}
