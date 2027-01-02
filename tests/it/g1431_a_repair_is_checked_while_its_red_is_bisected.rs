//! G1431 (seen 2027-01-01: the repair of a red post check landed while one runner bisected the
//! red for 657 s. The other runner of the environment ran nothing, and the check never ran on the
//! repair; main stayed red until a later change ran the check before its merge). A bisect runs the
//! check on older landings. A runner that bisects a check does not hold its run on main's tip: a
//! runner free in the environment runs it there at once.
//!
//! G1433: once the check passed on the repair, the bisect stops before its next step. It names no
//! culprit: the red is over.
//!
//! Guards to mutate, in `src/bisect.rs`: in `tip_runs`, the `bisects` test; drop it and the free
//! runner leaves the repair to the runner that bisects. In `bisect`, each `over`; drop them and the
//! bisect runs on. In `stands`, each list it reads (the unit test there).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::g822_a_post_check_runs_on_one_live_runner::{land, ran_post};
use crate::g981_a_check_elected_to_a_busy_runner_runs_on_a_free_one::{
    Reaped, Release, owner_of, runs_of, within,
};
use crate::support;

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use support::{EXECUTOR, TestBox, check_files, passing_result, result_json};

/// The post check `suite`, and a runner that bisects its reds.
const POST: &str = "\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\n\
                    command = \"scripts/bay-check suite\"\nadapter = [\"scripts/bay-check\"]\n\
                    expected_minimum = 1\ntimeout_s = 300\n";

#[test]
fn a_free_runner_checks_a_repair_while_another_bisects_the_red() {
    // GIVEN two runners of one environment, and a post check `suite` that fails on a tree with
    // `src/bad.rs` and no `src/repair.rs`, and waits there while `hold` stands
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let runs = test_box.path().join("runs");
    let hold = test_box.path().join("hold");
    let go = test_box.path().join("go");
    let ran = test_box.relay(&format!(
        "echo suite >> '{runs}'; if [ -e '{hold}' ]; then i=0; until [ -e '{go}' ] || \
         [ ! -e '{runs}' ] || [ $i -ge 6000 ]; do sleep 0.05; i=$((i+1)); done; fi",
        runs = runs.display(),
        hold = hold.display(),
        go = go.display()
    ));
    let pass = passing_result(1);
    let fail = pass.replace("\\\"pass\\\"", "\\\"product_failure\\\"");
    assert_ne!(pass, fail);
    let mut files = check_files(
        // A relay call ends in its here-document, so each `fi` starts a line of its own.
        &format!(
            "if [ \"$1\" = suite ] && [ ! -e src/repair.rs ]; then\n{ran}if [ -e src/bad.rs ]; then\n{fail}\nexit 0\nfi\nfi"
        ),
        &pass,
        1,
        60,
    );
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str(POST);
        }
    }
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\npost = true\nbisect_post = true\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    test_box.git_ok(&repo, &["config", "bay.runnerName", EXECUTOR]);
    let peer = test_box.clone_of(&remote, "other");
    test_box.git_ok(&peer, &["config", "bay.runnerName", "other"]);
    test_box.git_ok(&peer, &["config", "bay.producerName", "other-checks"]);
    let (owner, other) = if owner_of("suite") == EXECUTOR {
        (repo, peer)
    } else {
        (peer, repo)
    };

    // AND a red on main's tip, with a range to bisect
    land(&test_box, &owner, "src", "src/s0.rs");
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    for path in ["src/s1.rs", "src/bad.rs", "src/s2.rs", "src/s3.rs"] {
        land(&test_box, &owner, "src", path);
    }
    assert_eq!(ran_post(&test_box, &owner, 0), "suite");
    assert_eq!(runs_of(&runs, "suite"), 2);

    // WHEN the owner's loop bisects the red, and its repair lands meanwhile
    std::fs::write(&hold, "").unwrap();
    let log = test_box.path().join("runner.log");
    let _child = Reaped(
        test_box
            .bay_process(&owner)
            .args(["--json", "runner", "run", "--interval-s", "1"])
            .env("BAY_DISABLE_AUTOUPDATE", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let release = Release(go);
    let said = || std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        within(Duration::from_secs(90), || runs_of(&runs, "suite") >= 3),
        "the owner never bisected the red: {}",
        said()
    );
    // named as its repair, so it merges with no run of the check before (G677)
    let started = test_box.bay_ok(
        &owner,
        &["start", "repair", "--paths", "src", "--fixes", "suite"],
    );
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/repair.rs"), "repair\n").unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");

    // THEN the free runner runs the check on the repair, while the bisect still runs
    assert!(
        within(Duration::from_secs(180), || ran_post(&test_box, &other, 0)
            == "suite"),
        "the repair waited on the runner that bisects the red: {}",
        said()
    );
    // AND the one step of the bisect is still the owner's
    assert_eq!(runs_of(&runs, "suite"), 3, "{}", said());

    // WHEN that step ends THEN the bisect ends with it: main's tip passes the check
    drop(release);
    assert!(
        within(Duration::from_secs(90), || said()
            .contains("bisect suite: ended in 1 run")),
        "the bisect of an ended red went on: {}",
        said()
    );
    assert_eq!(runs_of(&runs, "suite"), 3, "{}", said());
}
