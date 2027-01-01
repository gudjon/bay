//! G936 (a load test, 2026-11-27: with the line empty, two runners each published a
//! different change free of the line on one main; the second landing push was refused and its
//! change checked again, twelve times in a row in one minute, each runner losing to the other). A
//! change in an empty line published free, beside the line, so a second runner that took another
//! change meanwhile built on the same main and lost the push. Now, with another runner live, a
//! change takes a place even in an empty line: a change that comes while it runs waits behind it,
//! is checked ahead on the main the head predicts, as a batch of one, and lands on that record at
//! its turn. A runner that comes while a change runs free, before its runner read the newcomer's
//! presence, gives that change the place, and the change's runner takes it when the host refuses
//! its push free of it.
//!
//! Guards to mutate, in `src/publish.rs`: `races_free` (answer `false`: the second change
//! publishes free, its push or the first's is refused, and one is checked again),
//! `next_to_head` in `speculate_batch` (answer `false`: the change behind the head is screened
//! alone on trunk, and checked again at its turn), and `placed_meanwhile` (answer `None`: the
//! first change's push, free of the place another runner gave it, fails, and both are checked
//! again together).
//!
//! Seen 2026-12-29: a runner took a place for a change, another runner landed the change from that
//! place before the first read the line, and the first logged the merged change as failed. It
//! visits the change again with fresh reads. Guards to mutate: the `PLACE_GONE` arms of
//! `execute` (keep the reads: the merged change is reported as superseded; begin no new visit: a
//! released place is reported as failed) and of `run_own` (drop it: `bay merge --wait` says
//! failed).
//!
//! G1426: a pass that read main before another runner merged a change, and the change's record
//! after, said `CHANGE_SUPERSEDED` of the merged change. Guard to mutate: `merged_since`.

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::queued::{Check, Held, OTHER_PRODUCER, finished, host};
use support::{AGENT, EXECUTOR, PRODUCER, REGISTRAR, key_line, result_json};

/// Runner B's name, which the registry enrolls beside the host's own runner.
const RUNNER_B: &str = "exec-b";

const CONFIG: &str =
    "[runner]\nlease_s = 30\nheartbeat_s = 1\nahead = 4\nbatch = { min = 2, max = 4 }\n";

/// A host whose first check waits, seeded with `ui/a.rs`, and runners A and B in clones of their
/// own. Each clone runs as the registry's one runner unless told otherwise; B runs as a runner of
/// its own, enrolled under its own key, so each runner reads the other's presence.
fn two_runners() -> (Held, PathBuf, PathBuf) {
    let seed = [("ui/a.rs", "fn a() {}\n")];
    let held = host(&Check {
        config: CONFIG,
        policy: None,
        seed: &seed,
        hold_first: true,
        fails: "false",
    });
    let keys = &held.keys;
    let key_b = runner_key(&held);
    held.test_box.enroll_files(
        &held.repo,
        keys,
        &[
            ("agent", key_line(AGENT, &keys.agent)),
            (
                "runner",
                key_line(EXECUTOR, &keys.executor) + &key_line(RUNNER_B, &key_b),
            ),
            (
                "producer",
                key_line(PRODUCER, &keys.producer) + &key_line(OTHER_PRODUCER, &keys.rogue),
            ),
            ("registry", key_line(REGISTRAR, &keys.registry)),
        ],
    );
    let a = held.executor("exec-a", PRODUCER);
    let b = held.executor("exec-b", OTHER_PRODUCER);
    for (key, value) in [
        ("bay.runnerKey", key_b.to_str().unwrap()),
        ("bay.runnerName", RUNNER_B),
    ] {
        held.test_box.git_ok(&b, &["config", key, value]);
    }
    (held, a, b)
}

/// A new key for runner B, which no other class or principal holds.
fn runner_key(held: &Held) -> PathBuf {
    let path = held.test_box.path().join("keys").join(RUNNER_B);
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", RUNNER_B, "-f"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    path
}

/// Starts change `file` on `<dir>/`, adds `<dir>/<file>.rs` in its view and submits it, leaving
/// its place to a runner. Returns its change id.
fn submitted(held: &Held, file: &str, dir: &str) -> String {
    let paths = format!("{dir}/");
    let started = held
        .test_box
        .bay_ok(&held.repo, &["start", file, "--paths", paths.as_str()]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    let full = view.join(format!("{dir}/{file}.rs"));
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, format!("fn {file}() {{}}\n")).unwrap();
    let (code, result) = result_json(held.test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{result}");
    id
}

/// The paths a check request names as changed, sorted.
fn changed(request: &Value) -> Vec<String> {
    let mut paths: Vec<String> = request["changed_paths"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|path| path.as_str().map(str::to_owned))
        .collect();
    paths.sort_unstable();
    paths
}

/// While one is checked, two is submitted and runner B takes it: B checks two ahead, alone, on
/// the main one predicts, and publishes nothing. Then one's check goes, A lands one, and A's next
/// pass lands two on its record, with no check of its own and no push left refused. Returns B's
/// pass.
fn two_lands_behind_one(
    held: &Held,
    a: &Path,
    b: &Path,
    one: &str,
    runner_a: std::process::Child,
) -> Value {
    // A's check of one starts before its lease names one alone (G845): the next heartbeat pushes
    // that lease. B reads the line once the host holds it, or B plans one's batch itself, with two
    // in it, and does not check two ahead.
    support::wait_lease_names(&held.remote, one, &[format!("{one}.1")]);
    let two = submitted(held, "two", "ui");
    let beside = held.pass(b);
    let runs: Vec<Vec<String>> = held.requests().iter().map(changed).collect();
    assert_eq!(
        runs,
        [vec!["ui/one.rs".to_owned()], vec!["ui/two.rs".to_owned()]],
        "{beside}"
    );
    let landed = held.test_box.trunk_change_ids(&held.remote);
    assert!(!landed.contains(&two), "two published beside one: {beside}");
    held.go();
    let first = finished(runner_a);
    let after = held.pass(a);
    let landed = held.test_box.trunk_change_ids(&held.remote);
    for id in [one, two.as_str()] {
        assert!(
            landed.iter().any(|it| it == id),
            "{id} did not land: {first} {after}"
        );
    }
    assert_eq!(
        held.requests().len(),
        2,
        "a change was checked again: {first} {after}"
    );
    for pass in [&first, &after] {
        assert!(!pass.to_string().contains("refused"), "{pass}");
    }
    beside
}

#[test]
fn two_runners_on_an_empty_line_land_two_changes_one_behind_the_other_with_one_check_each() {
    // GIVEN two runners on one host, B live, and an empty line
    let (held, a, b) = two_runners();
    let idle = held.pass(&b);
    assert_eq!(idle["detail"]["presence"]["pushed"], true, "{idle}");
    // WHEN one is submitted, and runner A takes it and checks it, its check waiting
    let one = submitted(&held, "one", "ui");
    let runner_a = held.spawn(&a);
    held.wait_held();
    // THEN two, submitted meanwhile, is checked ahead behind it and lands on its record
    let beside = two_lands_behind_one(&held, &a, &b, &one, runner_a);
    assert!(!beside.to_string().contains("refused"), "{beside}");
}

#[test]
fn a_change_another_runner_placed_while_it_ran_free_lands_from_that_place() {
    // GIVEN two runners on one host, B not yet live, and an empty line
    let (held, a, b) = two_runners();
    // WHEN one is submitted, and runner A takes it free of the line and checks it, its check
    // waiting
    let one = submitted(&held, "one", "ui");
    let runner_a = held.spawn(&a);
    held.wait_held();
    // THEN B, live now, gives one a place, checks two ahead behind it, and two lands on one's
    // record once A lands one from that place
    two_lands_behind_one(&held, &a, &b, &one, runner_a);
}

/// Starts one pass of the runner in `clone` and waits until it stops at `boundary`. Returns the
/// process and the file that lets it go on.
fn stopped_at(held: &Held, clone: &Path, boundary: &str) -> (std::process::Child, PathBuf) {
    command_stopped_at(held, clone, boundary, &["runner", "run", "--once"])
}

/// [`stopped_at`], for the bay command `args`.
fn command_stopped_at(
    held: &Held,
    clone: &Path,
    boundary: &str,
    args: &[&str],
) -> (std::process::Child, PathBuf) {
    let release = held.test_box.path().join(boundary);
    let mut runner = held
        .test_box
        .bay_process(clone)
        .env("BAY_TEST_PAUSE_AT", boundary)
        .env("BAY_TEST_PAUSE_FILE", &release)
        .arg("--json")
        .args(args)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let paused = held.test_box.path().join(format!("{boundary}.paused"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !paused.exists() {
        let ended = runner.try_wait().unwrap().is_some();
        assert!(!ended, "it ended before {boundary}: {}", finished(runner));
        assert!(
            std::time::Instant::now() < deadline,
            "the runner never reached {boundary}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    (runner, release)
}

/// Releases the place of the change `id` in the line, read in `clone`. Returns its operation.
fn released(held: &Held, clone: &Path, id: &str) -> String {
    let opened = bay::repo::Repo::open(clone).unwrap();
    let place = bay::queue::Queue::read(&opened)
        .unwrap()
        .of_change(id)
        .cloned()
        .unwrap();
    let signer = bay::signing::Signer {
        key: held.keys.executor.clone(),
        name: EXECUTOR.to_owned(),
    };
    bay::queue::release(&opened, Some(&signer), place.seq, &place.op_id, "deadline").unwrap();
    place.op_id
}

/// Lets the stopped runner A go on once `id` is on main: its pass, and its next one, report no
/// failure, and nothing is checked again.
fn goes_on_with_no_failure(
    held: &Held,
    a: &Path,
    id: &str,
    (runner, release): (std::process::Child, PathBuf),
) {
    let on_main = held.test_box.trunk_change_ids(&held.remote);
    assert!(on_main.iter().any(|it| it == id), "{on_main:?}");
    let checks = held.requests().len();
    std::fs::write(release, "go").unwrap();
    let ran = finished(runner);
    assert_eq!(
        support::queued::ran_for(&ran, id)["decision"],
        "merged",
        "{ran}"
    );
    let after = held.pass(a);
    for pass in [&ran, &after] {
        assert!(!pass.to_string().contains("failed"), "{pass}");
    }
    assert_eq!(
        held.requests().len(),
        checks,
        "checked again: {ran} {after}"
    );
}

#[test]
fn a_place_in_an_empty_line_that_another_runner_ran_first_is_no_failure() {
    // GIVEN two live runners, and A stopped just after it took a place for one in an empty line
    let (held, a, b) = two_runners();
    let _ = held.pass(&b);
    held.go();
    let one = submitted(&held, "one", "ui");
    let stopped = stopped_at(&held, &a, "joined-empty-line");
    // WHEN B lands one from that place before A reads the line
    let _ = held.pass(&b);
    // THEN A sees that one is done
    goes_on_with_no_failure(&held, &a, &one, stopped);
}

#[test]
fn a_place_behind_a_head_that_another_runner_ran_first_is_no_failure() {
    // GIVEN B with its claim on one, the head, and A stopped just after it took a place for two
    let (held, a, b) = two_runners();
    let _ = held.pass(&a);
    held.go();
    // Both are there before B's pass begins: a runner at work places what arrives meanwhile.
    submitted(&held, "one", "ui");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let two = submitted(&held, "two", "ui");
    let (runner_b, release_b) = stopped_at(&held, &b, "after-claim");
    let stopped = stopped_at(&held, &a, "place-pushed");
    // WHEN B lands one, then two from that place, before A reads the line
    std::fs::write(release_b, "go").unwrap();
    let _ = finished(runner_b);
    let _ = held.pass(&b);
    // THEN A sees that two is done
    goes_on_with_no_failure(&held, &a, &two, stopped);
}

#[test]
fn a_place_released_as_it_was_taken_is_taken_again_in_the_same_pass() {
    // GIVEN two live runners, and A stopped just after it took a place for one in an empty line
    let (held, a, b) = two_runners();
    let _ = held.pass(&b);
    held.go();
    let one = submitted(&held, "one", "ui");
    let (runner, release) = stopped_at(&held, &a, "joined-empty-line");
    // WHEN that place is released, and one has not merged
    released(&held, &b, &one);
    std::fs::write(release, "go").unwrap();
    // THEN A takes another place, and merges one in that pass
    let ran = finished(runner);
    assert_eq!(
        support::queued::ran_for(&ran, &one)["decision"],
        "merged",
        "{ran}"
    );
}

#[test]
fn a_merge_that_waits_reports_the_merge_another_runner_made_from_its_place() {
    // GIVEN B live, and a waiting merge of one, stopped just after it took a place for it
    let (held, _, b) = two_runners();
    let _ = held.pass(&b);
    held.go();
    let one = submitted(&held, "one", "ui");
    // The author's store knows of B, as any read of the fleet leaves it.
    let presences = "+refs/bay/executor/*:refs/bay/executor/*";
    held.test_box
        .git_ok(&held.repo, &["fetch", "-q", "origin", presences]);
    let (merge, release) = command_stopped_at(
        &held,
        &held.repo,
        "joined-empty-line",
        &["merge", &one, "--wait"],
    );
    // WHEN B lands one from that place before the merge reads the line
    let _ = held.pass(&b);
    assert!(held.test_box.trunk_change_ids(&held.remote).contains(&one));
    std::fs::write(release, "go").unwrap();
    // THEN the merge says that one is merged
    let said = finished(merge);
    assert_eq!(said["decision"], "merged", "{said}");
}

#[test]
fn a_merge_whose_place_was_released_goes_on_with_the_same_operation() {
    // GIVEN B live, and a waiting merge of one, stopped just after it took a place for it
    let (held, _, b) = two_runners();
    let _ = held.pass(&b);
    held.go();
    let one = submitted(&held, "one", "ui");
    let presences = "+refs/bay/executor/*:refs/bay/executor/*";
    held.test_box
        .git_ok(&held.repo, &["fetch", "-q", "origin", presences]);
    let (merge, release) = command_stopped_at(
        &held,
        &held.repo,
        "joined-empty-line",
        &["merge", &one, "--wait"],
    );
    // WHEN that place is released, and one has not merged
    let place = released(&held, &b, &one);
    std::fs::write(release, "go").unwrap();
    // THEN the merge takes another place for the same operation, and merges it: a second submission
    // would supersede a newer draft's, and lose the approvals of the first
    let said = finished(merge);
    assert_eq!(said["decision"], "merged", "{said}");
    assert_eq!(said["op_id"], place, "{said}");
}

#[test]
fn a_visit_that_reads_a_merge_before_main_says_merged() {
    // GIVEN two live runners, and a pass of A that read main and stopped before it visits one
    let (held, a, b) = two_runners();
    let _ = held.pass(&b);
    held.go();
    let one = submitted(&held, "one", "ui");
    let (runner, release) = stopped_at(&held, &a, "visit-begins");
    // WHEN B merges one, and the record of one reaches A's store before the new main does
    let _ = held.pass(&b);
    assert!(held.test_box.trunk_change_ids(&held.remote).contains(&one));
    let chains = "+refs/bay/changes/*:refs/bay/changes/*";
    held.test_box
        .git_ok(&a, &["fetch", "-q", "--no-tags", "origin", chains]);
    std::fs::write(release, "go").unwrap();
    // THEN A says that one is merged, not that another change took its place
    let ran = finished(runner);
    let said = support::queued::ran_for(&ran, &one);
    assert_eq!(said["decision"], "merged", "{ran}");
    assert!(!ran.to_string().contains("CHANGE_SUPERSEDED"), "{ran}");
}
