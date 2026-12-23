//! G1290 (a team asked what to make faster first): `bay status --waits` ranks what the changes
//! merged in the last 7 days waited for, from submit until each place ran them. A deploy tool
//! says what a place runs with `bay evidence record --kind running`.
//!
//! Guards to mutate: in `src/outside.rs`, leave the environment out of a `running` record's id,
//! or drop `said_last`; in `src/evidence.rs`, write a `running` record under bay's own author, or
//! take no lock file in `writing`; in `src/waits.rs` `ran_of`, count a record of any verdict as
//! running.

// The box's check is a shell adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use support::{TestBox, check_files, passing_result, result_json};

/// Lands one change and returns its commit on main.
fn land(test_box: &TestBox, repo: &Path, name: &str) -> String {
    let started = test_box.bay_ok(repo, &["start", name, "--paths", "src"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(format!("src/{name}.rs")), "fn f() {}\n").unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    landed["detail"]["commit"].as_str().unwrap().to_owned()
}

/// Records that `place` runs `commit`, or with `why` that it is held, one second after the
/// record before it, since a record's time is in whole seconds.
fn record(test_box: &TestBox, repo: &Path, place: &str, commit: &str, why: Option<&str>) -> Value {
    std::thread::sleep(Duration::from_millis(1100));
    let mut args = vec![
        "evidence", "record", "--kind", "running", "--commit", commit,
    ];
    args.extend(["--environment", place]);
    match why {
        Some(why) => args.extend(["--verdict", "unknown", "--why", why]),
        None => args.extend(["--verdict", "pass"]),
    }
    test_box.bay_ok(repo, &args)
}

/// The `to_running` row of `place`.
fn row(test_box: &TestBox, repo: &Path, place: &str) -> Value {
    let read = test_box.bay_ok(repo, &["status", "--waits"]);
    read["detail"]["waits"]
        .as_array()
        .unwrap_or_else(|| panic!("no waits: {read}"))
        .iter()
        .find(|row| row["wait"] == "to_running" && row["place"] == place)
        .unwrap_or_else(|| panic!("no row for {place}: {read}"))
        .clone()
}

fn a_box(enroll: bool) -> (TestBox, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = check_files("true", &passing_result(1), 1, 60);
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    if enroll {
        let keys = test_box.keys();
        test_box.enroll(&repo, &keys);
        test_box.use_keys(&repo, &keys);
    }
    (test_box, repo)
}

/// GIVEN three landings and two places that ran the first
/// WHEN one place runs the third, goes back to the first, then says what holds it
/// THEN the read says which landings wait there, and why, each place on its own
#[test]
fn a_place_that_goes_back_waits_again_and_names_what_holds_it() {
    let (test_box, repo) = a_box(true);
    let first = land(&test_box, &repo, "one");
    // One commit runs at two places under one producer: two records.
    record(&test_box, &repo, "east", &first, None);
    record(&test_box, &repo, "west", &first, None);
    land(&test_box, &repo, "two");
    let third = land(&test_box, &repo, "three");

    let east = row(&test_box, &repo, "east");
    assert_eq!((&east["waiting"], &east["merged"]), (&2.into(), &2.into()));
    record(&test_box, &repo, "east", &third, None);
    let east = row(&test_box, &repo, "east");
    assert_eq!((&east["waiting"], &east["merged"]), (&0.into(), &2.into()));
    assert_eq!(east["running"]["commit"], third.as_str());
    assert_eq!(row(&test_box, &repo, "west")["waiting"], 2);

    // Saying the same again writes nothing; saying it after another commit ran is a new record.
    let again = record(&test_box, &repo, "east", &third, None);
    assert!(again.to_string().contains("\"written\":0"), "{again}");
    record(&test_box, &repo, "east", &first, None);
    let east = row(&test_box, &repo, "east");
    assert_eq!(east["running"]["commit"], first.as_str());
    assert_eq!(east["waiting"], 2);

    record(&test_box, &repo, "east", &third, Some("a match is on"));
    let east = row(&test_box, &repo, "east");
    assert_eq!(east["held"]["why"], "a match is on");
    assert_eq!(east["waiting"], 2, "a hold is not running: {east}");
    let (code, said) = result_json(test_box.bay(&repo).args(["status", "--waits"]));
    assert_eq!(code, 0);
    let said = said["say"].as_str().unwrap().to_owned();
    assert!(said.ends_with("east is held: a match is on."), "{said}");
}

/// GIVEN a repository with no key registry
/// WHEN a deploy tool records what a place runs
/// THEN the record counts, as every unsigned record there does, and the waits before main have
/// the landing's own times
#[test]
fn a_repository_without_a_registry_reads_its_waits_too() {
    let (test_box, repo) = a_box(false);
    let read = test_box.bay_ok(&repo, &["status", "--waits"]);
    assert_eq!(read["detail"]["merged"], 0, "{read}");
    assert_eq!(read["detail"]["waits"], serde_json::json!([]), "{read}");
    let first = land(&test_box, &repo, "one");
    record(&test_box, &repo, "east", &first, None);
    land(&test_box, &repo, "two");
    assert_eq!(row(&test_box, &repo, "east")["waiting"], 1);
    let read = test_box.bay_ok(&repo, &["status", "--waits"]);
    assert_eq!(read["detail"]["merged"], 2, "{read}");
    assert_eq!(read["detail"]["before_submit"]["merged"], 2, "{read}");
}

/// GIVEN several deploy tools that share one clone and its producer
/// WHEN they record what their places run at the same time
/// THEN every record is kept and pushed
#[test]
fn deploy_tools_that_record_at_once_in_one_clone_lose_no_record() {
    let (test_box, repo) = a_box(false);
    let commit = land(&test_box, &repo, "one");
    let places: Vec<String> = (0..8).map(|at| format!("place-{at}")).collect();
    let tools: Vec<_> = places
        .iter()
        .map(|place| {
            let mut tool = test_box.bay_process(&repo);
            tool.args([
                "evidence",
                "record",
                "--kind",
                "running",
                "--verdict",
                "pass",
            ]);
            tool.args(["--commit", &commit, "--environment", place]);
            tool.stdout(std::process::Stdio::piped()).spawn().unwrap()
        })
        .collect();
    for tool in tools {
        let out = tool.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let remote = test_box.path().join("repo-remote.git");
    let reader = test_box.clone_of(&remote, "reader");
    // A clone never fetches the notes of its own producer name, so the reader has another.
    test_box.git_ok(&reader, &["config", "bay.producerName", "reader"]);
    for place in &places {
        assert_eq!(
            row(&test_box, &reader, place)["running"]["commit"],
            commit.as_str()
        );
    }
}
