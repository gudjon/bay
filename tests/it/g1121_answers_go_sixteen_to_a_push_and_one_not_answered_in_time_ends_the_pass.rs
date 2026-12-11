//! G1121 (a fleet origin, 2026-12-11 from 02:32Z: the hosted remote answered no push of 103
//! answers or more within the push's time and refused smaller ones whole, so no answer went, and
//! each round waited out the push before its tail went again). Answers go sixteen to a push, and
//! a push the hosted remote does not answer in time ends the pass's pushes of answers: its answers
//! wait as refused ones, and the pass goes on.
//!
//! Guards to mutate: `src/origin/relayed.rs` `answer`: send the fresh answers in one push (the
//! hosted remote refuses it whole, so it goes in halves); `send_answers`: give each push the whole
//! network time (the pass waits out the hosted remote), or end the pass with an error on a push
//! the hosted remote does not answer (no answer waits).

// The hosted remote's hook is a shell script, so this runs on Unix only.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, fleet, serve_once, value,
};
use crate::g1073_a_machine_that_cannot_reach_its_origin_writes_through_its_relay::{
    answer, request,
};
use crate::support::{TestBox, result_json};

/// Makes `script` the `pre-receive` hook of the hosted remote `hosted`.
fn hook(hosted: &Path, script: &str) {
    let hook = hosted.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// One request through the relay from each of `count` machines, each writing a branch of its own
/// on `trunk`: (machine, request id), in the order of their answers' names.
fn requests(
    test_box: &TestBox,
    repo: &Path,
    hosted: &Path,
    trunk: &str,
    count: usize,
) -> Vec<(String, String)> {
    (0..count)
        .map(|at| {
            let machine = format!("laptop-{at:02}");
            let topic = commit_on(test_box, repo, trunk, &machine);
            let name = format!("refs/heads/{machine}");
            let writes = [(name.as_str(), "", topic.as_str())];
            let id = request(test_box, repo, hosted, &machine, &writes);
            (machine, id)
        })
        .collect()
}

#[test]
fn answers_go_sixteen_to_a_push() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    // The hosted remote refuses whole each push of more than sixteen answers.
    hook(
        &hosted,
        "#!/bin/sh\nn=0\nwhile read old new ref; do case \"$ref\" in refs/bay-relay-done/*) n=$((n + 1));; esac; done\nif [ \"$n\" -gt 16 ]; then echo 'too many answers' >&2; exit 1; fi\nexit 0\n",
    );
    let asked = requests(&test_box, &repo, &hosted, &trunk, 20);

    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["taken"], 20, "{served}");
    assert_eq!(relay["answered"], 20, "{served}");
    assert_eq!(relay["split"], 0, "{served}");
    assert_eq!(relay["declined"], 0, "{served}");
    assert_eq!(relay["unsent"], 0, "{served}");
    assert_eq!(relay["deleted"], 20, "{served}");
    for (machine, id) in &asked {
        let said = answer(&test_box, &hosted, machine, id).unwrap();
        assert_eq!(said["taken"], true, "{said}");
    }
}

#[test]
fn a_push_of_answers_not_answered_in_time_ends_the_pass_and_its_answers_wait() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    // The hosted remote answers a push that holds the answer to laptop-01 only after a minute,
    // and then refuses it.
    hook(
        &hosted,
        "#!/bin/sh\nwhile read old new ref; do case \"$ref\" in refs/bay-relay-done/laptop-01/*) sleep 60; exit 1;; esac; done\nexit 0\n",
    );
    let asked = requests(&test_box, &repo, &hosted, &trunk, 18);

    // The pass gives its pushes of answers six seconds. The hosted remote does not answer the
    // first push, of sixteen answers, in that time, so those wait, and the last two go the next
    // pass.
    let began = Instant::now();
    let (code, served) = result_json(
        test_box
            .bay(test_box.path())
            .env("BAY_TEST_RELAY_ANSWER_S", "6")
            .args(["host", "serve", origin.to_str().unwrap(), "--once"]),
    );
    assert_eq!(code, 0, "{served}");
    assert!(began.elapsed() < Duration::from_secs(40), "{served}");
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["taken"], 18, "{served}");
    assert_eq!(relay["answered"], 0, "{served}");
    assert_eq!(relay["declined"], 16, "{served}");
    assert_eq!(relay["unsent"], 2, "{served}");
    assert_eq!(relay["deleted"], 0, "{served}");
    for (machine, id) in &asked {
        assert_eq!(answer(&test_box, &hosted, machine, id), None, "{served}");
        // The origin holds each answer, so it never applies a request again.
        let kept = answer(&test_box, &origin, machine, id).unwrap();
        assert_eq!(kept["taken"], true, "{kept}");
    }
}
