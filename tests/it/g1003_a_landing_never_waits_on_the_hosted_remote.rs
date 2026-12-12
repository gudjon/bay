//! G1003. An origin that mirrors never waits on its hosted remote to land a change.
//!
//! In `mirror` mode (`git config bay.upstreamMode mirror` on the origin) the origin is the
//! authority for its trunk as well as bay's refs: its hook sends the hosted remote only the refs
//! that are neither, so a landing pushes to the origin alone, and `bay host serve` sends the trunk
//! after it, as a fast-forward with no lease and no force. A commit another writer put on the
//! hosted trunk that the origin cannot take (G1099: here, one that conflicts with the origin's
//! trunk) is a STRAY: it is never written over, and `bay doctor` on the origin is red,
//! `UPSTREAM_BEHIND`, naming the commit. A hosted trunk that lags is degraded past
//! `bay.lagDegradedS` and red past `bay.lagRedS`; a serve that stopped reads as a lag that grows.
//!
//! Asked 2026-12-01: the hosted remote must never be on a landing's path; three landings that day
//! were refused by the hosted remote's own rules.
//!
//! The guards to mutate, in `src/origin.rs`: `forward` leaves out the trunk in `Mode::Mirror`
//! (send it, and a landing with the hosted remote away is refused); `Tail::send_trunk` pushes with
//! `fast_forward` (push with a lease, and a stray is written over); `serve_round`'s poll leaves
//! out the trunk in `mirror` mode (take it, and the origin's landing is undone); `Tail::pass`
//! keeps only sent refs in its state (keep all, and leaving `mirror` deletes the hosted trunk).
//!
//! G1028 (Landingbay B7): the serve publishes the trunk's lag at `refs/bay/origin/lag` on the
//! origin, and a clone's `bay status` shows it as `detail.origin.main`, so no reader needs a
//! process on the origin's box. The guards: `LOCAL` keeps the record from the tail (leave it out,
//! and the hosted remote takes it); `Tail::publish_lag` (publish nothing, and the clone reads
//! `unread`); `Plan::of` asks for the record (leave it out, and the clone reads `unread`);
//! `Tail::clear_lag` (keep the record, and an origin back in `tail` still shows a lag).

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    fleet_with, serve_once, value,
};
use crate::g1099_a_mirroring_origin_takes_in_a_trunk_another_writer_moved::commit_writing;
use crate::support;

use support::{TestBox, result_json, row};

const MAIN: &str = "refs/heads/main";
/// G1028: the origin's published record of the trunk's lag.
const LAG: &str = "refs/bay/origin/lag";

/// A fleet whose origin mirrors: (hosted, origin, repository).
pub fn mirroring(test_box: &TestBox) -> (PathBuf, PathBuf, PathBuf) {
    mirroring_with(test_box, "", None)
}

/// [`mirroring`] on [`fleet_with`] `config` and `policy`.
pub fn mirroring_with(
    test_box: &TestBox,
    config: &str,
    policy: Option<&str>,
) -> (PathBuf, PathBuf, PathBuf) {
    let (hosted, origin, repo) = fleet_with(test_box, config, policy);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "mirror"]);
    let served = serve_once(test_box, &origin);
    assert_eq!(served["detail"]["mode"], "mirror", "{served}");
    assert_eq!(served["detail"]["tails_mark"], "written", "{served}");
    assert_eq!(served["detail"]["tailed"]["trunk_lag_s"], 0, "{served}");
    assert!(origin.join("bay/mirror").exists());
    (hosted, origin, repo)
}

/// Moves the hosted remote out of reach, as a forge that does not answer.
fn away(hosted: &Path) -> PathBuf {
    let gone = hosted.with_extension("away");
    std::fs::rename(hosted, &gone).unwrap();
    gone
}

fn doctor(test_box: &TestBox, origin: &Path) -> (i32, serde_json::Value) {
    result_json(test_box.bay(origin).arg("doctor"))
}

/// G1028: the trunk's lag as a status read in the clone `repo` shows it.
fn published(test_box: &TestBox, repo: &Path) -> serde_json::Value {
    let (code, status) = result_json(test_box.bay(repo).arg("status"));
    assert_eq!(code, 0, "{status}");
    status["detail"]["origin"]["main"].clone()
}

#[test]
fn a_mirroring_origin_lands_with_its_hosted_remote_away_and_sends_main_after() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    let (id, view) = test_box.start_and_edit(&repo);

    // The hosted remote does not answer, and the change lands on the origin all the same.
    let gone = away(&hosted);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    let commit = landed["detail"]["commit"].as_str().unwrap().to_owned();
    assert_eq!(value(&test_box, &origin, MAIN), Some(commit.clone()));
    assert_eq!(value(&test_box, &gone, MAIN), Some(trunk));

    // Back, it takes main and the change's record from the serve's next pass.
    std::fs::rename(&gone, &hosted).unwrap();
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["tailed"]["trunk_lag_s"], 0, "{served}");
    assert_eq!(served["detail"]["tailed"]["strays"], 0, "{served}");
    assert_eq!(value(&test_box, &hosted, MAIN), Some(commit.clone()));
    let record = format!("refs/bay/changes/{id}");
    assert_eq!(
        value(&test_box, &hosted, &record),
        value(&test_box, &origin, &record)
    );
    // The poll never takes the hosted trunk back over the origin's.
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &origin, MAIN), Some(commit));
}

#[test]
fn a_trunk_another_writer_moved_on_the_hosted_remote_is_a_stray_never_written_over() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();

    // A writer that reads no origin puts on the hosted trunk a commit that writes the file the
    // landing writes, with other words, so the origin cannot merge it.
    let theirs = commit_writing(&test_box, &repo, &trunk, "src/new.rs", "fn theirs() {}\n");
    test_box.git_ok(
        &repo,
        &[
            "push",
            "-q",
            hosted.to_str().unwrap(),
            &format!("{theirs}:{MAIN}"),
        ],
    );
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    let commit = landed["detail"]["commit"].as_str().unwrap().to_owned();

    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["tailed"]["strays"], 1, "{served}");
    assert_eq!(served["detail"]["tailed"]["trunk_merged"], 0, "{served}");
    assert_eq!(value(&test_box, &hosted, MAIN), Some(theirs.clone()));
    assert_eq!(value(&test_box, &origin, MAIN), Some(commit));

    let (code, result) = doctor(&test_box, &origin);
    assert_ne!(code, 0, "{result}");
    assert_eq!(result["reason"], "UPSTREAM_BEHIND", "{result}");
    let origin_row = row(&result, "origin");
    assert_eq!(origin_row["state"], "red", "{result}");
    assert_eq!(origin_row["main"]["stray"], theirs.as_str(), "{result}");
    assert!(
        origin_row["recovery"]
            .as_str()
            .is_some_and(|recovery| recovery.contains("through bay")),
        "{result}"
    );
}

#[test]
fn a_mirroring_origins_doctor_reads_the_hosted_trunks_lag() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let (code, result) = doctor(&test_box, &origin);
    let origin_row = row(&result, "origin");
    assert_eq!(origin_row["state"], "green", "{code} {result}");
    assert_eq!(origin_row["mode"], "mirror", "{result}");
    assert_eq!(origin_row["main"]["lag_s"], 0, "{result}");

    // A landing the hosted remote has not taken lags from the serve's last pass on.
    let (_, view) = test_box.start_and_edit(&repo);
    let gone = away(&hosted);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    std::thread::sleep(std::time::Duration::from_secs(2));
    test_box.git_bare(&origin, &["config", "bay.lagDegradedS", "1"]);
    let (_, result) = doctor(&test_box, &origin);
    let origin_row = row(&result, "origin");
    assert_eq!(origin_row["state"], "degraded", "{result}");
    assert!(
        origin_row["main"]["lag_s"].as_u64().unwrap() >= 2,
        "{result}"
    );
    test_box.git_bare(&origin, &["config", "bay.lagRedS", "1"]);
    let (code, result) = doctor(&test_box, &origin);
    assert_ne!(code, 0, "{result}");
    assert_eq!(result["reason"], "UPSTREAM_BEHIND", "{result}");
    assert_eq!(row(&result, "origin")["state"], "red", "{result}");

    // Sent, the lag is 0 again.
    std::fs::rename(&gone, &hosted).unwrap();
    serve_once(&test_box, &origin);
    test_box.git_bare(&origin, &["config", "--unset", "bay.lagDegradedS"]);
    test_box.git_bare(&origin, &["config", "--unset", "bay.lagRedS"]);
    let (_, result) = doctor(&test_box, &origin);
    let origin_row = row(&result, "origin");
    assert_eq!(origin_row["state"], "green", "{result}");
    assert_eq!(origin_row["main"]["lag_s"], 0, "{result}");
}

#[test]
fn a_clone_reads_the_lag_its_mirroring_origin_published() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    // The record stays on the origin: the tail never sends it.
    assert!(value(&test_box, &origin, LAG).is_some());
    assert_eq!(value(&test_box, &hosted, LAG), None);
    let read = published(&test_box, &repo);
    assert_eq!(read["name"], MAIN, "{read}");
    assert_eq!(read["lag_s"], 0, "{read}");
    assert!(read["stray"].is_null(), "{read}");

    // A landing the hosted remote has not taken lags from the serve's last pass on.
    let (_, view) = test_box.start_and_edit(&repo);
    let gone = away(&hosted);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    std::thread::sleep(std::time::Duration::from_secs(2));
    let read = published(&test_box, &repo);
    assert!(read["lag_s"].as_u64().is_some_and(|lag| lag >= 2), "{read}");

    // Sent, the origin publishes the lag at 0 again.
    std::fs::rename(&gone, &hosted).unwrap();
    serve_once(&test_box, &origin);
    let read = published(&test_box, &repo);
    assert_eq!(read["lag_s"], 0, "{read}");
    assert_eq!(value(&test_box, &hosted, LAG), None);
}

#[test]
fn an_origin_a_person_moves_back_to_tail_keeps_the_hosted_trunk() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();

    // The marker is what keeps it mirroring: the config alone does not move it back.
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "tail"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "mirror", "{served}");
    std::fs::remove_file(origin.join("bay/mirror")).unwrap();
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "tail", "{served}");
    // G1028: an origin that no longer mirrors publishes no lag.
    assert_eq!(value(&test_box, &origin, LAG), None);
    // The tail no longer sends the trunk, and never as a deletion.
    assert_eq!(value(&test_box, &hosted, MAIN), Some(trunk));

    // Main goes to the hosted remote before the origin takes it again.
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    let commit = landed["detail"]["commit"].as_str().unwrap().to_owned();
    assert_eq!(value(&test_box, &hosted, MAIN), Some(commit));
}
