//! G1063 (BACKLOG 492, a fleet finding, 2026-12-05: from 06:07Z every compaction pass of the two
//! runner stores of one machine failed at `git write-tree`, `could not fetch <blob> from promisor
//! remote`, so neither store moved a ref). A runner's store is blob-less: it fetches a closed
//! talk's tip with its commits and trees and no blob (G1034), and the talk's record in its shard
//! names the blob of each of its entries, which no read had fetched. A compaction now asks for
//! those blobs in one `cat-file --batch-check` before it writes a tree, so the store fetches the
//! ones it lacks in one fetch by id. That fetch fails whole when the host lacks one of them, so
//! the store asks again in halves until each blob the host lacks is the only one its ask lacked. A
//! name whose record the store still cannot write (here, a talk whose entry the host no longer
//! holds) stays a ref on the remote, and the rest of the push moves.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/compact.rs` `absent_blobs`: the `object_ids` ask of the entry blobs dropped (the pass
//!   fails at `write-tree`, and no name moves).
//! - `src/compact.rs` `absent_of`: the halves dropped, each blob a failed fetch lacked counted as
//!   absent (the talk whose entries the host holds stays, and the pass names the talk's ack).
//! - `src/compact.rs` `append`: `kept` answering true (the tree names a blob the store lacks).
//! - `src/compact.rs` `to_move`: the left-out filter of `moved` dropped (the push deletes a talk
//!   whose record it does not append, the host refuses it, and no name moves).

#![cfg(unix)]

use crate::g1034_a_closed_talk_past_its_window_moves_into_its_shard::{
    SKEW, answered, host, land, past_the_window,
};
use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::result_json;
use support::shards::{index, path};
use support::talk::{TalkCase, talk_ref};

/// A blob-less clone of the host, as a runner's store is, with the runner's keys.
pub(crate) fn blob_less_runner(case: &TalkCase) -> PathBuf {
    let test_box = &case.test_box;
    test_box.git_bare(&case.host, &["config", "uploadpack.allowFilter", "true"]);
    let dir = test_box.path().join("blob-less-runner");
    test_box.git_ok(
        test_box.path(),
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            &format!("file://{}", case.host.display()),
            dir.to_str().unwrap(),
        ],
    );
    test_box.use_keys(&dir, &case.keys);
    dir
}

/// Each entry of the talk at `tip`, as its path and its blob, read on the host.
pub(crate) fn entry_blobs(case: &TalkCase, tip: &str) -> Vec<(String, String)> {
    case.files(None, tip)
        .into_iter()
        .filter(|file| file.starts_with("entries/"))
        .map(|file| {
            let blob = case
                .test_box
                .git_bare(&case.host, &["rev-parse", &format!("{tip}:{file}")]);
            (file, blob)
        })
        .collect()
}

/// Whether `store` holds `oid`, asked without fetching it.
pub(crate) fn holds(case: &TalkCase, store: &Path, oid: &str) -> bool {
    case.test_box
        .git(store)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["cat-file", "-e", oid])
        .output()
        .unwrap()
        .status
        .success()
}

/// Runner passes in `executor`, its talk clock a week and an hour on, until the host holds no
/// `gone`, at most 12: the result of each.
fn passes_until(case: &TalkCase, executor: &Path, gone: &str) -> Vec<Value> {
    let skew = past_the_window();
    let mut results = Vec::new();
    for _ in 0..12 {
        if case.host_tip(gone).is_none() {
            return results;
        }
        let (code, ran) = result_json(
            case.test_box
                .bay(executor)
                .env(SKEW, &skew)
                .args(["runner", "run", "--once"]),
        );
        assert_eq!(code, 0, "{ran}");
        for entry in ran["detail"]["ran"].as_array().into_iter().flatten() {
            assert!(entry.get("error").is_none(), "{ran}");
        }
        results.push(ran);
    }
    panic!("{gone} is still on the host after 12 passes: {results:#?}");
}

#[test]
fn a_blob_less_runner_fetches_the_entries_of_a_talk_it_moves() {
    let case = host();
    let closed = answered(&case, "Pick the wire format", "wire-format");
    let closed_ref = talk_ref("agent-b", &closed);
    let tip = case
        .host_tip(&closed_ref)
        .expect("the closed talk is on the host");
    let entries = entry_blobs(&case, &tip);
    assert_eq!(entries.len(), 2, "an ack and an answer: {entries:?}");
    let executor = blob_less_runner(&case);
    for (file, blob) in &entries {
        assert!(
            !holds(&case, &executor, blob),
            "{file} is in the runner's store"
        );
    }

    // WHEN a cut chain moves a week and an hour on, in the blob-less store
    let landed = land(&case, "first.rs");
    passes_until(&case, &executor, &closed_ref);
    passes_until(&case, &executor, &format!("refs/bay/changes/{landed}"));

    // THEN the talk's shard holds each of its entries, at the blob the talk held
    let shard = case
        .host_tip(&index(&closed_ref))
        .expect("the shard of the closed talk");
    let at = path(&closed_ref);
    for (file, blob) in &entries {
        let kept = case
            .test_box
            .git_bare(&case.host, &["rev-parse", &format!("{shard}:{at}/{file}")]);
        assert_eq!(&kept, blob, "{file}");
        // AND the runner's store fetched it to write the record
        assert!(holds(&case, &executor, blob), "{file}");
    }
}

#[test]
fn a_talk_whose_entry_no_remote_holds_stays_and_the_rest_of_the_push_moves() {
    let case = host();
    let closed = answered(&case, "Pick the wire format", "wire-format");
    let closed_ref = talk_ref("agent-b", &closed);
    let tip = case
        .host_tip(&closed_ref)
        .expect("the closed talk is on the host");
    let whole = answered(&case, "Pick the log format", "log-format");
    let whole_ref = talk_ref("agent-b", &whole);
    // The host loses the blob of the talk's answer: a loose object, as a push this small leaves it.
    let (file, blob) = entry_blobs(&case, &tip)
        .into_iter()
        .find(|(file, _)| file.ends_with("-answer.json"))
        .expect("the talk's answer");
    let loose = case.host.join("objects").join(&blob[..2]).join(&blob[2..]);
    std::fs::remove_file(&loose).unwrap_or_else(|error| panic!("{}: {error}", loose.display()));
    let executor = blob_less_runner(&case);

    // WHEN a cut chain moves a week and an hour on, in the blob-less store
    let landed = land(&case, "first.rs");
    let chain = format!("refs/bay/changes/{landed}");
    let results = passes_until(&case, &executor, &chain);

    // THEN the chain moved into its shard, and the talk is still on the host at its tip
    assert!(case.host_tip(&index(&chain)).is_some(), "{results:#?}");
    assert_eq!(case.host_tip(&closed_ref).as_deref(), Some(tip.as_str()));
    // AND the talk whose entries the host holds moved with the chain, though the one fetch of all
    // the entries failed
    assert_eq!(case.host_tip(&whole_ref), None, "{results:#?}");
    assert!(case.host_tip(&index(&whole_ref)).is_some(), "{results:#?}");
    // AND the pass that moved the chain names the talk it left, with the entry it lacks
    let said = results.last().map(Value::to_string).unwrap_or_default();
    assert!(said.contains("left_out"), "{said}");
    assert!(said.contains(&closed_ref), "{said}");
    assert!(said.contains(&file) && said.contains(&blob), "{said}");
}
