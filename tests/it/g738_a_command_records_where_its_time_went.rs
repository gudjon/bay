//! G738 (a measurement, 2026-11-15: where agents wait on bay could be read only from their own
//! transcripts, and never said where a command's time went). A command run in a repository
//! appends one line to `bay/spent/<day>.jsonl` in the store's common directory: its command, its
//! decision, its wall time, its time in Git and on the network, and its slowest Git commands. A
//! command run in a view records in the store it shares. G893: the line also says what the
//! command wrote: how it chose its output, and its bytes on stdout and stderr. G1001 (a reader,
//! 2026-11-30: how stale each status read was could be read only by joining saved answers to
//! sweep times): the line also carries the answer's `stale_s`. G1015 (BACKLOG 436: 17 of 23
//! status lines a day named no age, each a `bay status --all`): the fleet map names its age as
//! `fetch_age_s`, and its line carries that as `stale_s`. BACKLOG 434 part B (a reading,
//! 2026-12-02: a merged `bay merge` made p50 10 fetches, and no line said which refs they read):
//! the line names its network Git time by command and the ref families each call named
//! (`network_by_refs`). BACKLOG 447 (cache tiers, each over 99 % hits; no tier was counted): the
//! line also names that time by the tier each call went to (`network_by_tier`): `origin` when its
//! store's bay origin served it, `direct` when it went to the store's own remote, and
//! `origin-down` when it was sent to an origin that never answered (G894's test reads that one).
//! G1042 (BACKLOG 445; a reading, 2026-12-04: a push through an origin in `through` mode took
//! about 10 s, and nothing said whether the origin's judgement or its forward took the time): a
//! push an origin judges leaves one line in the origin's own `bay/spent`, whose `parts` name its
//! judgement (`judge_ms`) and its forward to the hosted remote (`forward_ms`).
//!
//! Guard to mutate: in `src/main.rs`, drop the call of `spent` before the result is rendered, and
//! no line is written. Mutate `stale_s` to `None` in `spent`, and the `stale_s` test fails. Drop
//! the `fetch_age_s` arm of `stale_of` in `src/spent.rs`, and the fleet map test fails. Drop the
//! `PROCESS_FAMILIES` count in `record_time` (`src/git.rs`), and the first test fails. Make
//! `tier_of` (`src/git.rs`) name every call `direct`, and the origin test fails; name every call
//! `origin`, and the first test fails. Drop the call of `record_parts` in `pre_receive_bounded`
//! (`src/host.rs`), or the bare-repository arm of `common_of` (`src/spent.rs`), and the origin's
//! judgement test fails.

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, unchecked_files};

/// Every line recorded in the store at `common`.
pub fn lines(common: &Path) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(common.join("bay").join("spent")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .flat_map(|entry| {
            std::fs::read_to_string(entry.path())
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect::<Vec<Value>>()
        })
        .collect()
}

#[test]
fn a_status_and_a_start_in_a_view_each_record_one_line_in_the_store() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let common = repo.join(".git");
    let before = lines(&common).len();

    // WHEN a status runs in the repository and a status runs in a view
    test_box.bay_ok(&repo, &["status"]);
    let started = test_box.bay_ok(&repo, &["start", "CARD-1", "--paths", "src/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    test_box.bay_ok(&view, &["status"]);

    // THEN each recorded its line in the store's common directory
    let recorded = lines(&common);
    let new: Vec<&Value> = recorded.iter().skip(before).collect();
    let commands: Vec<&str> = new
        .iter()
        .filter_map(|line| line["command"].as_str())
        .collect();
    assert_eq!(commands, ["status", "start", "status"], "{new:?}");
    for line in &new {
        assert_eq!(line["decision"], "ok", "{line}");
        assert!(line["ms"].is_u64() && line["git_ms"].is_u64(), "{line}");
        assert!(
            line["git_calls"].as_u64().is_some_and(|calls| calls > 0),
            "{line}"
        );
        assert!(line["slowest"].is_array(), "{line}");
        assert_eq!(line["retried"], serde_json::json!([]), "{line}");
        for call in line["network_by_refs"].as_array().unwrap() {
            let named = call[0].as_str().unwrap();
            assert!(
                ["fetch ", "push ", "ls-remote "]
                    .iter()
                    .any(|command| named.starts_with(command)),
                "{line}"
            );
            assert!(call[1].is_u64() && call[2].as_u64() > Some(0), "{line}");
        }
        // BACKLOG 447: a store with no origin sends every call to its own remote
        assert_eq!(tier(line, "origin"), 0, "{line}");
        assert_eq!(tier(line, "origin-down"), 0, "{line}");
    }
    // AND the start, which fetched trunk in its own process, names its fetches by the refs they
    // read (a status leaves its sweep to a child process, whose fetches are not on its line)
    let fetched = new.iter().any(|line| {
        line["network_by_refs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|call| {
                call[0]
                    .as_str()
                    .is_some_and(|named| named.starts_with("fetch "))
            })
    });
    assert!(fetched, "{new:#?}");
    assert!(new.iter().any(|line| tier(line, "direct") > 0), "{new:#?}");
}

/// BACKLOG 447: how many network calls the line `line` counts under `name`.
pub fn tier(line: &Value, name: &str) -> u64 {
    line["network_by_tier"]
        .as_array()
        .unwrap_or_else(|| panic!("no network_by_tier: {line}"))
        .iter()
        .filter(|row| row[0] == name)
        .map(|row| {
            assert!(row[1].is_u64(), "{line}");
            row[2].as_u64().unwrap()
        })
        .sum()
}

/// BACKLOG 447: a store whose origin serves it counts the calls the origin served.
#[cfg(unix)]
#[test]
fn a_line_counts_the_calls_its_origin_served() {
    let test_box = TestBox::new();
    // GIVEN a store whose config sends bay's traffic to its origin
    let (_, _, repo) =
        crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::fleet(&test_box);

    // WHEN a start runs there
    test_box.bay_ok(&repo, &["start", "CARD-1", "--paths", "src/"]);

    // THEN its line counts calls under `origin`, and none under `origin-down`
    let recorded = lines(&repo.join(".git"));
    let [.., start_line] = recorded.as_slice() else {
        panic!("{recorded:?}");
    };
    assert_eq!(start_line["command"], "start", "{start_line}");
    assert!(tier(start_line, "origin") > 0, "{start_line}");
    assert_eq!(tier(start_line, "origin-down"), 0, "{start_line}");
}

/// G1042: a push an origin judges records, in the origin, its judgement and its forward apart.
#[cfg(unix)]
#[test]
fn a_push_an_origin_judges_records_its_judgement_and_its_forward_in_the_origin() {
    let test_box = TestBox::new();
    // GIVEN a store whose origin sends each push it takes to its hosted remote first
    let (_, origin, repo) =
        crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::fleet(&test_box);
    let before = lines(&origin).len();

    // WHEN a start pushes its change through the origin
    test_box.bay_ok(&repo, &["start", "CARD-1", "--paths", "src/"]);

    // THEN the origin's own store holds a line for the push it took, with the time of each part
    let recorded = lines(&origin);
    let judged: Vec<&Value> = recorded
        .iter()
        .skip(before)
        .filter(|line| line["command"] == "host pre-receive")
        .collect();
    assert!(!judged.is_empty(), "{recorded:#?}");
    for line in &judged {
        assert_eq!(line["decision"], "accepted", "{line}");
        assert!(line["parts"]["judge_ms"].is_u64(), "{line}");
        assert!(line["parts"]["forward_ms"].is_u64(), "{line}");
        assert_eq!(line["shown"]["as"], "hook", "{line}");
    }
    // AND the forward of the change is named by the refs it pushed
    let forwarded = judged.iter().any(|line| {
        line["network_by_refs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|call| {
                call[0]
                    .as_str()
                    .is_some_and(|named| named.starts_with("push ") && named.contains("changes"))
            })
    });
    assert!(forwarded, "{judged:#?}");
}

#[test]
fn a_line_says_how_its_command_wrote_and_how_many_bytes() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let common = repo.join(".git");

    // WHEN a status runs through a pipe to a person who reads stderr (G961), then with `--json`
    let piped = test_box
        .bay(&repo)
        .env("BAY_TEST_STDERR_TERMINAL", "1")
        .arg("status")
        .output()
        .unwrap();
    let json = test_box
        .bay(&repo)
        .args(["--json", "status"])
        .output()
        .unwrap();

    // THEN each line names its output and counts what went to each stream
    let recorded = lines(&common);
    let shown: Vec<&Value> = recorded.iter().map(|line| &line["shown"]).collect();
    let [.., piped_line, json_line] = shown.as_slice() else {
        panic!("{recorded:?}");
    };
    assert_eq!(piped_line["as"], "pipe", "{piped_line}");
    assert_eq!(piped_line["stdout"], piped.stdout.len(), "{piped_line}");
    let err = piped_line["stderr"].as_u64().unwrap();
    assert!(
        err > 0 && usize::try_from(err).unwrap() <= piped.stderr.len(),
        "{piped_line}"
    );
    assert_eq!(piped_line["stderr_terminal"], false, "{piped_line}");
    assert_eq!(json_line["as"], "json", "{json_line}");
    assert_eq!(json_line["stdout"], json.stdout.len(), "{json_line}");
    assert_eq!(json_line["stderr"], 0, "{json_line}");
}

#[test]
fn a_status_line_carries_the_age_of_the_view_its_answer_was_read_from() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let common = repo.join(".git");

    // WHEN a status answers with how old its view of the remote is, and a start answers with none
    let status = test_box.bay_ok(&repo, &["status"]);
    let started = test_box.bay_ok(&repo, &["start", "CARD-1", "--paths", "src/"]);

    // THEN the status line carries the answer's own stale_s, and the start line carries null
    let stale = &status["detail"]["stale_s"];
    assert!(stale.is_u64(), "{status}");
    assert!(started["detail"].get("stale_s").is_none(), "{started}");
    let recorded = lines(&common);
    let [.., status_line, start_line] = recorded.as_slice() else {
        panic!("{recorded:?}");
    };
    assert_eq!(status_line["command"], "status", "{status_line}");
    assert_eq!(&status_line["stale_s"], stale, "{status_line}");
    assert_eq!(start_line["command"], "start", "{start_line}");
    assert!(start_line["stale_s"].is_null(), "{start_line}");
}

#[test]
fn a_fleet_map_line_carries_the_age_of_its_fetch() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let common = repo.join(".git");
    // GIVEN a store whose status fetched the fleet's refs
    test_box.bay_ok(&repo, &["status"]);

    // WHEN the fleet map reads the store as that fetch left it
    let map = test_box.bay_ok(&repo, &["status", "--all"]);

    // THEN its line carries the map's age of its fetch as stale_s
    let age = &map["detail"]["fetch_age_s"];
    assert!(age.is_u64(), "{map}");
    let recorded = lines(&common);
    let [.., map_line] = recorded.as_slice() else {
        panic!("{recorded:?}");
    };
    assert_eq!(map_line["command"], "status", "{map_line}");
    assert_eq!(&map_line["stale_s"], age, "{map_line}");
}
