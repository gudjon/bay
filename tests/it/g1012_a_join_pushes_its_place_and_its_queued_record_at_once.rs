//! G1012 (BACKLOG 434; a fleet measurement, 2026-12-02: a push to the fleet's host took about 7 s
//! whatever it carried, and a runner's join of the line made two pushes, the place and then the
//! change's `queued` record): a join's new place and its change's `queued` record go in one atomic
//! push. A host that refuses that push leaves the join to push the place alone and the record
//! after it, as before, and the record names the place the join got.
//!
//! Guards to mutate: `src/publish.rs` `join_with_record`: ride nothing (`rides` false), and the
//! record goes in a push of its own; `src/queue.rs` `push_place`: leave out the riders'
//! refspecs, and the host never gets the record from the pass.

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;

use support::queued::{Check, Held, host, ran_for};
use support::{PRODUCER, result_json, write_executable};

/// The head's runner places no arrival before its first beat (S1), and the second runner's pass
/// joins the change well before that, so that pass is the one that places it. The pass, a
/// `runner run --once`, then watches the held head until its holder's next beat (`lease_expired`
/// in `publish.rs`), so a case lasts about one beat: the beat stays at 120 s, and the lease holds
/// more than three. The host's check outlasts any case (`CHECK_TIMEOUT_S`), so the held head
/// never ends mid-case (G1059). A beat of 1800 s held each case for 30 minutes.
const CONFIG: &str = "[runner]\nlease_s = 450\nheartbeat_s = 120\n";

/// The pushes a pass traced in `trace`, each as its arguments joined.
fn pushes(trace: &Path) -> Vec<String> {
    std::fs::read_to_string(trace)
        .unwrap()
        .lines()
        .filter_map(|line| {
            let call: Value = serde_json::from_str(line).unwrap();
            let args: Vec<&str> = call["args"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            args.contains(&"push").then(|| args.join(" "))
        })
        .collect()
}

/// Starts change `intent` on `<dir>/`, writes one file in its view and submits it, leaving its
/// place to a runner. Returns its change id.
fn submitted(held: &Held, intent: &str, dir: &str) -> String {
    let paths = format!("{dir}/");
    let started = held
        .test_box
        .bay_ok(&held.repo, &["start", intent, "--paths", paths.as_str()]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    let full = view.join(format!("{dir}/{intent}.rs"));
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, format!("fn {intent}() {{}}\n")).unwrap();
    let (code, merged) = result_json(held.test_box.bay(&view).arg("merge"));
    assert_eq!(code, 0, "{merged}");
    id
}

/// A host whose head holds its check in a runner, and a change submitted behind it with no
/// place: the host, the head's runner, a second runner's clone and the change behind.
fn behind_a_held_head() -> (Held, std::process::Child, PathBuf, String) {
    let held = host(&Check {
        config: CONFIG,
        policy: None,
        seed: &[("src/a.rs", "fn a() {}\n")],
        hold_first: true,
        fails: "false",
    });
    let _first = held.queue("first", "src");
    let head_runner = held.executor("head-runner", PRODUCER);
    let holder = held.spawn(&head_runner);
    held.wait_held();
    let second = submitted(&held, "second", "lib");
    let other = held.executor("other-runner", PRODUCER);
    (held, holder, other, second)
}

/// One pass of the runner in `clone`, its git calls traced: the pass's result and its pushes.
fn traced_pass(held: &Held, clone: &Path) -> (Value, Vec<String>) {
    let trace = held.test_box.path().join("trace.jsonl");
    let (code, ran) = result_json(
        held.test_box
            .bay(clone)
            .env("BAY_TEST_GIT_TRACE", &trace)
            .args(["runner", "run", "--once"]),
    );
    assert_eq!(code, 0, "{ran}");
    (ran, pushes(&trace))
}

/// The commit a traced `push` sent to change `id`'s chain: the source of its refspec.
fn carried_head(push: &str, id: &str) -> String {
    let name = format!(":refs/bay/changes/{id}");
    let spec = push
        .split(' ')
        .find(|word| word.ends_with(&name) && !word.starts_with("--"))
        .unwrap_or_else(|| panic!("no refspec of {id} in {push}"));
    spec.trim_start_matches('+')
        .strip_suffix(&name)
        .unwrap()
        .to_owned()
}

/// The record at commit `at` on the host, and that commit's subject. The pass goes on to claim
/// the change it joined, so the chain's tip is a later record.
fn host_record_at(held: &Held, at: &str) -> (Value, String) {
    let record = held
        .test_box
        .git_bare(&held.remote, &["show", &format!("{at}:change.json")]);
    let subject = held
        .test_box
        .git_bare(&held.remote, &["log", "-1", "--format=%s", at]);
    (
        serde_json::from_str(&record).unwrap(),
        subject.trim().to_owned(),
    )
}

/// The commits of change `id`'s chain on the host, and their subjects, newest first.
fn host_chain(held: &Held, id: &str) -> Vec<(String, String)> {
    let name = format!("refs/bay/changes/{id}");
    held.test_box
        .git_bare(&held.remote, &["log", "--format=%H %s", &name])
        .lines()
        .map(|line| {
            let (sha, subject) = line.split_once(' ').unwrap_or((line, ""));
            (sha.to_owned(), subject.to_owned())
        })
        .collect()
}

/// Whether the host's record of `id` says its operation `op_id` waits in line, held by no one.
fn waits_in_line(record: &Value, op_id: &str) -> bool {
    record["operations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|op| op["op_id"] == op_id && op["state"] == "admitted" && op["owner"].is_null())
}

#[test]
fn a_join_pushes_its_place_and_its_queued_record_in_one_push() {
    // GIVEN a head that holds its check, and a change submitted behind it with no place
    let (held, mut holder, other, second) = behind_a_held_head();
    let op_id = format!("{second}.1");

    // WHEN a second runner's pass joins it to the line
    let (ran, pushes) = traced_pass(&held, &other);
    assert_eq!(ran_for(&ran, &second)["decision"], "queued", "{ran}");

    // THEN one push takes its place, atomically, and that push carries its chain
    let chain = format!(":refs/bay/changes/{second}");
    let places: Vec<&String> = pushes
        .iter()
        .filter(|push| push.contains(":refs/bay/queue/"))
        .collect();
    assert_eq!(places.len(), 1, "{pushes:#?}");
    assert!(places[0].contains("--atomic"), "{pushes:#?}");
    assert!(places[0].contains(&chain), "{pushes:#?}");

    // AND no other push of the pass carries its chain
    assert_eq!(
        pushes.iter().filter(|push| push.contains(&chain)).count(),
        1,
        "{pushes:#?}"
    );

    // AND the record that push carried says it waits in line, at the place it took, and the
    // host's chain holds it
    let carried = carried_head(places[0], &second);
    let (record, subject) = host_record_at(&held, &carried);
    let chain_on_host = host_chain(&held, &second);
    assert!(
        waits_in_line(&record, &op_id),
        "{record:#} {chain_on_host:#?}"
    );
    assert_eq!(
        subject,
        format!("queued {op_id} at 2"),
        "{chain_on_host:#?}"
    );
    assert!(
        chain_on_host.iter().any(|(sha, _)| *sha == carried),
        "{carried} {chain_on_host:#?}"
    );

    held.go();
    let _ = holder.wait();
}

#[test]
fn a_refused_join_push_takes_the_place_alone_and_writes_the_record_after() {
    // GIVEN a head that holds its check, a change submitted behind it with no place, and a host
    // that refuses each push that makes a new place and carries a record with it (Git's own
    // retry of a refused push of records, `git::host_refused`, sends the same push again)
    let (held, mut holder, other, second) = behind_a_held_head();
    let op_id = format!("{second}.1");
    let refused = held.test_box.path().join("refused");
    write_executable(
        &held.remote.join("hooks/pre-receive"),
        &format!(
            "#!/bin/sh\nplace=0\nchain=0\nwhile read old new name; do\n  case \"$name\" in\n    refs/bay/queue/*) case \"$old\" in *[!0]*) ;; *) place=1 ;; esac ;;\n    refs/bay/changes/*) chain=1 ;;\n  esac\ndone\nif [ $place = 1 ] && [ $chain = 1 ]; then\n  : > '{refused}'\n  echo 'the test refuses a new place and a record in one push' >&2\n  exit 1\nfi\nexit 0\n",
            refused = refused.display()
        ),
    );

    // WHEN a second runner's pass joins it to the line
    let (ran, pushes) = traced_pass(&held, &other);
    assert!(refused.exists(), "{pushes:#?}");
    assert_eq!(ran_for(&ran, &second)["decision"], "queued", "{ran}");

    // THEN each refused push carried the place and the chain, the last took the place alone,
    // and a later push carried the chain
    let chain = format!(":refs/bay/changes/{second}");
    let places: Vec<usize> = pushes
        .iter()
        .enumerate()
        .filter(|(_, push)| push.contains(":refs/bay/queue/"))
        .map(|(at, _)| at)
        .collect();
    let Some((&alone, refused_places)) = places.split_last() else {
        panic!("{pushes:#?}");
    };
    assert!(!refused_places.is_empty(), "{pushes:#?}");
    for &at in refused_places {
        assert!(pushes[at].contains(&chain), "{pushes:#?}");
    }
    assert!(!pushes[alone].contains(&chain), "{pushes:#?}");
    let Some(record_push) = pushes[alone + 1..]
        .iter()
        .find(|push| push.contains(&chain))
    else {
        panic!("{pushes:#?}");
    };

    // AND the record that push carried says it waits in line, at the place it took, and the
    // host's chain holds one queued record
    let carried = carried_head(record_push, &second);
    let (record, subject) = host_record_at(&held, &carried);
    let chain_on_host = host_chain(&held, &second);
    assert!(
        waits_in_line(&record, &op_id),
        "{record:#} {chain_on_host:#?}"
    );
    assert_eq!(
        subject,
        format!("queued {op_id} at 2"),
        "{chain_on_host:#?}"
    );
    let queued: Vec<&str> = chain_on_host
        .iter()
        .filter(|(_, subject)| subject.starts_with("queued "))
        .map(|(_, subject)| subject.as_str())
        .collect();
    assert_eq!(
        queued,
        [format!("queued {op_id} at 2")],
        "{chain_on_host:#?}"
    );

    held.go();
    let _ = holder.wait();
}
