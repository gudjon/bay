//! G1129 (a fleet origin, 2026-12-11: the answers it kept a week stood as 2,751 refs on the hosted
//! remote; a lower keep would have removed some thousand of them in one push, and the hosted
//! remote takes no push that long). An origin removes relay requests and answers at most 64 to a
//! push, so each removal a pass owes goes in that pass.
//!
//! Guards to mutate: `src/origin/relayed.rs` `answer`: send every delete in one push (the hosted
//! remote refuses it whole, and the pass fails); `DELETE_BATCH` above what the hosted remote takes.

// The hosted remote's hook is a shell script, so this runs on Unix only.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, fleet, serve_once, value,
};
use crate::g1073_a_machine_that_cannot_reach_its_origin_writes_through_its_relay::{
    answer, request,
};
use crate::support::TestBox;

/// Makes `script` the `pre-receive` hook of the hosted remote `hosted`.
fn hook(hosted: &Path, script: &str) {
    let hook = hosted.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn requests_and_answers_go_at_most_sixty_four_deletes_to_a_push() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    // The hosted remote refuses whole each push that deletes more than 64 refs.
    hook(
        &hosted,
        "#!/bin/sh\nn=0\nwhile read old new ref; do case \"$new\" in *[!0]*) ;; *) n=$((n + 1));; esac; done\nif [ \"$n\" -gt 64 ]; then echo 'too many deletes' >&2; exit 1; fi\nexit 0\n",
    );
    let asked: Vec<(String, String)> = (0..65)
        .map(|at| {
            let machine = format!("laptop-{at:02}");
            let topic = commit_on(&test_box, &repo, &trunk, &machine);
            let name = format!("refs/heads/{machine}");
            let writes = [(name.as_str(), "", topic.as_str())];
            let id = request(&test_box, &repo, &hosted, &machine, &writes);
            (machine, id)
        })
        .collect();

    // The pass applies the 65 requests, sends their answers, then removes the 65 requests.
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["taken"], 65, "{served}");
    assert_eq!(relay["answered"], 65, "{served}");
    assert_eq!(relay["deleted"], 65, "{served}");
    for (machine, id) in &asked {
        assert!(
            value(
                &test_box,
                &hosted,
                &format!("refs/bay-relay/{machine}/{id}")
            )
            .is_none(),
            "{served}"
        );
        assert_eq!(
            answer(&test_box, &hosted, machine, id).unwrap()["taken"],
            true
        );
    }

    // Kept a second, each answer is past its keep two seconds on: the next pass removes all 65.
    test_box.git_bare(&origin, &["config", "bay.relayKeepS", "1"]);
    std::thread::sleep(std::time::Duration::from_secs(2));
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["relay"]["expired"], 65, "{served}");
    for (machine, id) in &asked {
        assert_eq!(answer(&test_box, &hosted, machine, id), None, "{served}");
        assert_eq!(answer(&test_box, &origin, machine, id), None, "{served}");
    }
}
