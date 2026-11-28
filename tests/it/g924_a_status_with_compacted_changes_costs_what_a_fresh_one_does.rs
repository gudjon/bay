//! G924 (plan S4: `bay status` on a store with 50,000 compacted changes within 10 % of a fresh
//! store). A listing reads live refs only, and a status of an old change reads one shard, so a
//! store's status costs what a fresh store's does, however many changes moved into the shard
//! indexes before it.
//!
//! The fresh store's host holds every ref the compacted host holds but its shard indexes: the
//! same main, evidence and registry, so the two differ by compaction alone. G968 (BACKLOG 387): a
//! host with no change ever made has no landing and no evidence to read either, so a bound of a
//! tenth measured that history, and failed under load (14 % in a release gate, 4 more git calls).
//!
//! The case of a few changes compares what each status asks Git, not how long it takes. G970
//! (BACKLOG 387, a measurement, 2026-11-28): the two stores' statuses make the same calls, 80 a
//! status, and beside the full suite at load 44 the median of 21 paired runs of one store against
//! itself was 0.91, so a time bound of a tenth there measured the load (a release gate read 1.36
//! at load 74). A status of the compacted store makes no call a fresh store's does not, and no
//! more calls than the most a fresh store's status made. Each run has its own sweep
//! (`BAY_TEST_SWEPT_S=0`).
//!
//! The time bound is the case of 50,000 changes: the median of paired runs, one status of each
//! store back to back, so each pair shares the load of its moment. It writes their records into the
//! host's shards directly, as old compactions left them, and is ignored by default: run it with
//! `cargo test --test it g924 -- --ignored` on a box at rest.
//!
//! Guard to mutate: in `src/status.rs`, `Plan::of` asking for the shard indexes in the sweep
//! (`crate::compact::refspec()`): a listing in a store that holds no shard index brings in their
//! objects, and as a sweep writes no ref of them, each listing brings them again. Time does not
//! show it: a store that holds the shards fetches nothing new.

#![cfg(unix)]

use crate::support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use support::shards::{TwoRunners, index, pass, path, remaining, shard, two_runners, write_shards};
use support::{TestBox, result_json};

/// Pairs of runs; the median ratio counts. G968: under load, the least times of 11 runs of two
/// like stores were from 10 % below to 8 % above each other.
const RUNS: usize = 21;

/// A store of a host holding every ref `host` holds but its shard indexes: the same main,
/// evidence and registry, and no compacted change.
fn fresh_store(test_box: &TestBox, host: &Path) -> PathBuf {
    let fresh = test_box.path().join("fresh.git");
    test_box.host_init(&fresh);
    test_box.git_bare(
        &fresh,
        &["fetch", "-q", host.to_str().unwrap(), "+refs/*:refs/*"],
    );
    let shards = test_box.git_bare(
        &fresh,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/bay/landed-index/",
        ],
    );
    assert!(!shards.is_empty(), "the host compacted no change");
    for shard in shards.lines() {
        test_box.git_bare(&fresh, &["update-ref", "-d", shard]);
    }
    test_box.clone_of(&fresh, "fresh-store")
}

/// Merged and abandoned changes on [`two_runners`]'s host, moved into its shards by its first
/// runner until the host holds no ref of them.
fn compacted(test_box: &TestBox) -> TwoRunners {
    let runners = two_runners(test_box, 3, 1);
    for _ in 0..24 {
        if remaining(test_box, &runners.host, &runners.changes).is_empty() {
            break;
        }
        pass(test_box, &runners.runners[0]);
    }
    assert!(remaining(test_box, &runners.host, &runners.changes).is_empty());
    runners
}

/// A store of `host` holding a copy of each of its shard indexes, as a store that started a
/// change holds them.
fn old_store(test_box: &TestBox, host: &Path) -> PathBuf {
    let old = test_box.clone_of(host, "old-store");
    test_box.git_ok(
        &old,
        &[
            "fetch",
            "-q",
            "origin",
            "+refs/bay/landed-index/*:refs/bay/landed-index/*",
        ],
    );
    old
}

/// Statuses of each store traced for their Git calls.
const TRACED: usize = 5;

/// The Git calls of [`TRACED`] statuses in `dir`, each with its own sweep, after one status
/// not traced (a store's first status made about 20 calls more, as it saved its first listing):
/// every call's arguments, with the test's directory and the store's name taken out, and how many
/// calls and how many lines of input each status made.
fn calls(test_box: &TestBox, dir: &Path) -> (BTreeSet<String>, Vec<[u64; 2]>) {
    let root = test_box.path().to_str().unwrap().to_owned();
    let store = dir.file_name().unwrap().to_str().unwrap().to_owned();
    let mut shapes = BTreeSet::new();
    let mut counts = Vec::with_capacity(TRACED);
    status_time(test_box, dir);
    support::sweeps_ended(dir);
    for run in 0..TRACED {
        let trace = test_box.path().join(format!("calls-{store}-{run}.jsonl"));
        let (code, status) = result_json(
            test_box
                .bay(dir)
                .arg("status")
                .env("BAY_TEST_SWEPT_S", "0")
                .env("BAY_TEST_GIT_TRACE", &trace),
        );
        assert_eq!(code, 0, "{status}");
        // The sweep runs on to save the listing it built (G714): its calls are this status's.
        support::sweeps_ended(dir);
        let text = std::fs::read_to_string(&trace).unwrap();
        let mut input = 0;
        for line in text.lines() {
            let call: serde_json::Value = serde_json::from_str(line).unwrap();
            input += call["input"]["lines"].as_u64().unwrap_or(0);
            shapes.insert(
                call["args"]
                    .to_string()
                    .replace(&root, "~")
                    .replace(&store, "STORE"),
            );
        }
        counts.push([u64::try_from(text.lines().count()).unwrap(), input]);
    }
    (shapes, counts)
}

/// Asserts a status of `old` makes no Git call a status of `fresh` does not, and that its
/// fewest calls and fewest lines of input (the objects a batch read) are no more than the most of
/// `fresh`'s: the threads of one status may race for a read the other kept, so the count of
/// either may be one more from run to run.
fn same_calls(test_box: &TestBox, fresh: &Path, old: &Path) {
    let (fresh_shapes, fresh_counts) = calls(test_box, fresh);
    let (old_shapes, old_counts) = calls(test_box, old);
    eprintln!("G970: calls a status, compacted {old_counts:?}, fresh {fresh_counts:?}");
    let only_old: Vec<&String> = old_shapes.difference(&fresh_shapes).collect();
    assert!(
        only_old.is_empty(),
        "a status of the compacted store made calls a fresh store's does not: {only_old:?}"
    );
    for (at, what) in ["calls", "lines of input"].into_iter().enumerate() {
        let fewest_old = old_counts.iter().map(|count| count[at]).min().unwrap();
        let most_fresh = fresh_counts.iter().map(|count| count[at]).max().unwrap();
        assert!(
            fewest_old <= most_fresh,
            "a status of the compacted store made more {what} than a fresh store's (calls, lines of input): {old_counts:?} against {fresh_counts:?}"
        );
    }
}

/// How long one `bay status` in `dir` takes, with its own sweep.
fn status_time(test_box: &TestBox, dir: &Path) -> Duration {
    let began = Instant::now();
    let (code, status) = result_json(test_box.bay(dir).arg("status").env("BAY_TEST_SWEPT_S", "0"));
    let took = began.elapsed();
    assert_eq!(code, 0, "{status}");
    took
}

/// The median of `old`'s status time over `fresh`'s in [`RUNS`] pairs, each store warmed by
/// one run first and each pair's first store in turn, with the least time of each.
fn paired(test_box: &TestBox, fresh: &Path, old: &Path) -> (f64, Duration, Duration) {
    status_time(test_box, fresh);
    status_time(test_box, old);
    let (mut least_fresh, mut least_old) = (Duration::MAX, Duration::MAX);
    let mut ratios = Vec::with_capacity(RUNS);
    for run in 0..RUNS {
        let (fresh_time, old_time) = if run % 2 == 0 {
            let fresh_time = status_time(test_box, fresh);
            (fresh_time, status_time(test_box, old))
        } else {
            let old_time = status_time(test_box, old);
            (status_time(test_box, fresh), old_time)
        };
        least_fresh = least_fresh.min(fresh_time);
        least_old = least_old.min(old_time);
        ratios.push(old_time.as_secs_f64() / fresh_time.as_secs_f64());
    }
    ratios.sort_by(f64::total_cmp);
    (ratios[RUNS / 2], least_fresh, least_old)
}

/// Asserts `old`'s status time is within 10 % of `fresh`'s, as the median of paired runs.
fn within_a_tenth(test_box: &TestBox, fresh: &Path, old: &Path, changes: usize) {
    let (ratio, fresh_time, old_time) = paired(test_box, fresh, old);
    eprintln!(
        "G924: status of a store with {changes} compacted changes over a fresh one's, median of {RUNS} pairs {ratio:.3} (least {old_time:?}, {fresh_time:?})"
    );
    assert!(
        ratio <= 1.10,
        "with {changes} compacted changes status took {ratio:.3} times a fresh store's (least {old_time:?}, {fresh_time:?})"
    );
}

#[test]
fn a_status_with_compacted_changes_costs_what_a_fresh_one_does() {
    let test_box = TestBox::new();
    let runners = compacted(&test_box);
    let fresh = fresh_store(&test_box, &runners.host);
    let old = old_store(&test_box, &runners.host);
    same_calls(&test_box, &fresh, &old);
    // AND a listing in a store of the compacted host that holds no shard index brings in none
    let plain = test_box.clone_of(&runners.host, "plain-store");
    status_time(&test_box, &plain);
    let shards = test_box.git_bare(
        &runners.host,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/bay/landed-index/",
        ],
    );
    for shard in shards.lines() {
        let held = test_box
            .git(&plain)
            .args(["cat-file", "-e", shard])
            .status()
            .unwrap();
        assert!(
            !held.success(),
            "a listing brought in the shard index {shard}"
        );
    }
}

/// The base-32 change id of `n`.
fn id_of(n: usize) -> String {
    let alphabet = b"abcdefghijklmnopqrstuvwxyz234567";
    (0..8)
        .map(|place| char::from(alphabet[(n >> (5 * place)) & 31]))
        .collect()
}

#[test]
#[ignore = "writes 50,000 compacted changes; run with --ignored"]
fn a_status_with_50000_compacted_changes_costs_what_a_fresh_one_does() {
    const CHANGES: usize = 50_000;
    let test_box = TestBox::new();
    let runners = compacted(&test_box);
    let host = &runners.host;
    let fresh = fresh_store(&test_box, host);
    // Each old change keeps the records of a compacted change of this host, under its own names.
    let like = &runners.changes[0];
    let entries_of = |prefix: &str| -> Vec<(String, String)> {
        let name = like.iter().find(|name| name.starts_with(prefix)).unwrap();
        let at = format!("{}:{}", index(name), path(name));
        if test_box.git_bare(host, &["cat-file", "-t", &at]) == "blob" {
            return vec![(String::new(), test_box.git_bare(host, &["rev-parse", &at]))];
        }
        test_box
            .git_bare(host, &["ls-tree", &at])
            .lines()
            .map(|line| {
                let (meta, file) = line.split_once('\t').unwrap();
                (
                    format!("/{file}"),
                    meta.split(' ').nth(2).unwrap().to_owned(),
                )
            })
            .collect()
    };
    let kept: Vec<(&str, Vec<(String, String)>)> = [
        "refs/bay/changes/",
        "refs/bay/requests/",
        "refs/bay/landed/",
    ]
    .into_iter()
    .map(|prefix| (prefix, entries_of(prefix)))
    .collect();
    let mut shards: BTreeMap<u8, Vec<(String, String)>> = BTreeMap::new();
    for n in 0..CHANGES {
        let id = id_of(n + (1 << 30));
        for (prefix, files) in &kept {
            let name = format!("{prefix}{id}");
            let list = shards.entry(shard(&name)).or_default();
            for (file, blob) in files {
                list.push((format!("{}{file}", path(&name)), blob.clone()));
            }
        }
    }
    write_shards(&test_box, host, &shards);
    let old = old_store(&test_box, host);
    same_calls(&test_box, &fresh, &old);
    within_a_tenth(&test_box, &fresh, &old, CHANGES + runners.changes.len());
    // AND a status of an old change still answers, from its one shard
    let id = like[0].trim_start_matches("refs/bay/changes/");
    let status = test_box.bay_ok(&old, &["status", id]);
    assert_eq!(
        status["detail"]["changes"][0]["state"], "merged",
        "{status}"
    );
}
