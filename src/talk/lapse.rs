//! G1074 (BACKLOG 506, 468b): an open talk nobody writes to closes as `lapsed`, so a compaction
//! pass (G1034, [`super::compact`]) can move it. On 2026-12-06 one fleet's remote held 306 talks,
//! 172 of them open with no entry for two weeks past their reply time: no close ever came, so they
//! stayed refs for good.
//!
//! A talk is quiet once its last entry and its reply time (`follow_up`, as its latest backbrief
//! sets it, else its own) are both `[retention] talk_lapse_s` or more behind the reader's clock
//! ([`lapsed`]). A runner's idle pass over the ref budget closes at most [`LAPSE_MAX`] quiet talks
//! of the shards it owns, oldest first, each by a `lapsed` close it signs with its runner key. The
//! close stands on the quiet, not on its writer: the host takes it from any agent or runner, and
//! only past the lapse (`super::judge`). A talk closed so moves a window later, as any closed talk
//! does. A close the host refuses is not tried again for a day (`crate::compact::refused`).
//!
//! G1084: a close's tree lists every entry its talk holds, and a runner's store is blob-less, so a
//! pass fetches the entries of the talks it closes ([`fetch_entries`]): one fetch, else one a
//! talk. A talk whose close the store still cannot write stays open a day, named in
//! [`Lapsed::left_out`], and the rest close.

use std::collections::HashMap;

use serde_json::json;

use super::{Known, TALK_SCHEMA, Talk};
use crate::clock::{rfc3339_of, unix_of};
use crate::git::Git;
use crate::policy::Signing;
use crate::repo::Repo;
use crate::signing::Signer;

/// The most talks one pass closes as lapsed.
pub const LAPSE_MAX: usize = 50;
/// The session a runner's close names.
const SESSION: &str = "runner";
/// The state file of the closes the host refused, each with its time.
const REFUSED_FILE: &str = "lapse-refused";

/// One pass's lapsed closes.
#[derive(Debug, Default)]
pub(crate) struct Lapsed {
    /// The talk refs it closed.
    pub(crate) closed: Vec<String>,
    /// G1084: each quiet talk whose close this store could not write, as `<ref>: <why>`. It
    /// stays open, and out of the passes of the next day.
    pub(crate) left_out: Vec<String>,
}

/// Whether a talk whose last entry is at `last`, with reply time `follow_up`, is quiet at `now`:
/// both are `lapse` or more before it. A `lapse` of 0 lapses nothing.
#[must_use]
pub fn lapsed(last: u64, follow_up: Option<u64>, lapse: u64, now: u64) -> bool {
    lapse > 0
        && std::iter::once(last)
            .chain(follow_up)
            .all(|time| time.saturating_add(lapse) <= now)
}

/// The lapse of the host at `git`: `[retention] talk_lapse_s` of main's config, or of the last
/// valid one while main's newest does not load, as the hook reads its window (spec 05).
///
/// # Errors
///
/// No config loads.
pub(crate) fn host_lapse_s(git: &Git) -> Result<u64, String> {
    let config = crate::config::Config::load_or_committed(git.dir(), git)
        .or_else(|_| crate::config::Config::at(git, "HEAD"))?;
    Ok(config.talk_lapse_s())
}

/// One pass's lapsed closes by the runner `name` (its presence ref `me`), with its `signer` under
/// `signing = "all"`, of the quiet talks `remote` lists in the shards it owns: the talk refs it
/// closed, and those it could not close (G1084). A talk whose reply time is still inside the lapse
/// stays open.
///
/// # Errors
///
/// A git or signing fault, no runner key under `signing = "all"`, or a push the remote refused
/// for every talk.
pub(crate) fn run(
    repo: &Repo,
    (signer, name): (Option<&Signer>, &str),
    me: &str,
    remote: &HashMap<String, String>,
) -> Result<Lapsed, String> {
    let lapse = repo.config.talk_lapse_s();
    let now = super::standing::reader_now();
    let (Some(seen), Some(refusals)) = (
        crate::compact::state_file(repo, super::compact::SEEN_FILE),
        crate::compact::state_file(repo, REFUSED_FILE),
    ) else {
        return Ok(Lapsed::default());
    };
    let quiet = super::compact::quiet(&seen, remote, lapse, now);
    if quiet.is_empty() {
        return Ok(Lapsed::default());
    }
    let held = crate::compact::refused(&refusals, crate::live::unix_now());
    let mine = crate::compact::owned_by(&repo.git, remote, me);
    let quiet: Vec<(String, String, u64)> = quiet
        .into_iter()
        .filter(|(talk, _, _)| {
            mine[usize::from(crate::compact::shard(talk))] && !held.contains_key(talk)
        })
        .take(super::compact::UNSEEN_MAX)
        .collect();
    if quiet.is_empty() {
        return Ok(Lapsed::default());
    }
    let (key, name) = match crate::registry::signing_mode(&repo.git)? {
        Signing::Approvals => (None, name),
        Signing::All => {
            let signer = signer
                .ok_or("a lapsed close is signed by a runner key, and this runner holds none")?;
            (Some(signer.key.as_path()), signer.name.as_str())
        }
    };
    let last: HashMap<&str, u64> = quiet
        .iter()
        .map(|(talk, _, time)| (talk.as_str(), *time))
        .collect();
    let talks = read(repo, &quiet)?;
    let known = backbriefs(&repo.git, &talks)?;
    let due: Vec<&Talk> = talks
        .iter()
        .filter(|talk| {
            // A reply time that cannot be read leaves its talk open.
            let Ok(follow_up) = talk.follow_up_known(&repo.git, &known) else {
                return false;
            };
            let follow_up = follow_up.as_deref().and_then(unix_of);
            last.get(talk.name.as_str())
                .is_some_and(|&last| lapsed(last, follow_up, lapse, now))
        })
        .take(LAPSE_MAX)
        .collect();
    let fetched = fetch_entries(repo, &due).is_ok();
    let mut closes = Vec::new();
    let mut unwritten = Vec::new();
    for talk in due {
        let entry = json!({"schema": TALK_SCHEMA, "entry": "close", "talk": talk.id,
            "actor": {"name": name, "session": SESSION}, "state": "lapsed",
            "at": rfc3339_of(crate::live::unix_now())});
        // One fetch failed whole: the remote lacks a blob of one talk, so each asks alone.
        let entries = if fetched {
            Ok(())
        } else {
            fetch_entries(repo, &[talk])
        };
        match entries.and_then(|()| super::entry_commit_as(&repo.git, &talk.tip, &entry, key, name))
        {
            Ok(commit) => closes.push((talk.name.clone(), format!("{commit}:{}", talk.name))),
            Err(error) => unwritten.push((talk.name.as_str(), error)),
        }
    }
    let held: Vec<&str> = unwritten.iter().map(|(talk, _)| *talk).collect();
    if !held.is_empty() {
        crate::compact::refuse(&refusals, &held, crate::live::unix_now());
    }
    let left_out = unwritten
        .into_iter()
        .map(|(talk, why)| format!("{talk}: {why}"))
        .collect();
    Ok(Lapsed {
        closed: push(repo, &closes, &refusals)?,
        left_out,
    })
}

/// G1084 (BACKLOG 515, a fleet finding, 2026-12-07: from 2026-12-06 17:59Z each lapse pass of the
/// two runner stores of one machine failed at `git mktree`, `entry '0001-ack.json' object <blob>
/// is unavailable`, so no talk closed): the blob of each entry of `talks`, fetched by its id when
/// this store lacks it. A close's tree lists every entry its talk holds
/// (`super::entry_commit_as`), and [`read`] fetched a quiet talk's body and backbriefs alone.
///
/// # Errors
///
/// The fetch failed: it fails whole when the remote lacks one of the blobs.
fn fetch_entries(repo: &Repo, talks: &[&Talk]) -> Result<(), String> {
    let blobs: Vec<String> = talks
        .iter()
        .flat_map(|talk| &talk.entries)
        .map(|entry| entry.blob.clone())
        .collect();
    super::compact::fetch_objects(repo, &blobs)
}

/// Each of `quiet` read whole: its commit, its `talk.json` and its backbriefs, fetched first when
/// this store lacks them. A tip that does not read as a talk is left out.
fn read(repo: &Repo, quiet: &[(String, String, u64)]) -> Result<Vec<Talk>, String> {
    let git = &repo.git;
    let refs: Vec<(String, String)> = quiet
        .iter()
        .map(|(talk, tip, _)| (talk.clone(), tip.clone()))
        .collect();
    let tips: Vec<String> = refs.iter().map(|(_, tip)| tip.clone()).collect();
    super::compact::fetch_objects(repo, &tips)?;
    let shapes = super::shapes_each(git, &refs)?;
    let mut blobs = Vec::new();
    let mut talks = Vec::new();
    for (talk, shape) in refs.into_iter().zip(shapes) {
        let Ok(shape) = shape else { continue };
        blobs.push(shape.body_blob);
        blobs.extend(
            shape
                .entries
                .into_iter()
                .filter(|entry| entry.kind == "backbrief")
                .map(|entry| entry.blob),
        );
        talks.push(talk);
    }
    super::compact::fetch_objects(repo, &blobs)?;
    super::read_all(git, &talks)
}

/// The backbriefs of `talks`, read in one `git cat-file --batch`, as [`Talk::follow_up_known`]
/// reads them. One that is not JSON is left out, so its read fails there.
fn backbriefs(git: &Git, talks: &[Talk]) -> Result<Known, String> {
    let blobs: Vec<String> = talks
        .iter()
        .flat_map(|talk| &talk.entries)
        .filter(|entry| entry.kind == "backbrief")
        .map(|entry| entry.blob.clone())
        .collect();
    let mut known = Known::new();
    for (blob, object) in blobs.iter().zip(super::batch(git, &blobs)?) {
        if let Some((_, data)) = object
            && let Ok(value) = serde_json::from_slice(&data)
        {
            known.insert(blob.clone(), (String::new(), value));
        }
    }
    Ok(known)
}

/// Pushes `closes` (each talk and its refspec): the talks closed. A host's hook judges a push
/// whole, so a refused push of several is pushed again one by one, and each close the host
/// refuses goes into `refusals`, which keeps it out of the passes of the next day.
fn push(
    repo: &Repo,
    closes: &[(String, String)],
    refusals: &std::path::Path,
) -> Result<Vec<String>, String> {
    let pushed = |closes: &[(String, String)]| {
        let mut args = vec!["push", "-q", repo.remote()];
        args.extend(closes.iter().map(|(_, refspec)| refspec.as_str()));
        repo.git.run(&args).map_err(|error| error.message())
    };
    let first = match closes {
        [] => return Ok(Vec::new()),
        [_, _, ..] => match pushed(closes) {
            Ok(_) => return Ok(closes.iter().map(|(talk, _)| talk.clone()).collect()),
            Err(error) => error,
        },
        [_] => String::new(),
    };
    let mut taken = Vec::new();
    let mut refused = Vec::new();
    let mut said = first;
    for one in closes {
        match pushed(std::slice::from_ref(one)) {
            Ok(_) => taken.push(one.0.clone()),
            Err(error) => {
                refused.push(one.0.as_str());
                said = error;
            }
        }
    }
    crate::compact::refuse(refusals, &refused, crate::live::unix_now());
    if taken.is_empty() {
        return Err(format!(
            "no talk closed as lapsed: the remote refused {}: {said}",
            refused.join(", ")
        ));
    }
    Ok(taken)
}

#[cfg(test)]
mod tests {
    use super::lapsed;

    const DAY: u64 = 86_400;

    #[test]
    fn a_talk_lapses_once_its_last_entry_and_its_reply_time_are_both_past_the_lapse() {
        // GIVEN a two-week lapse and a talk last written on day 0
        let lapse = 14 * DAY;
        // WHEN its reply time is day 1 THEN it lapses on day 15 and not a second before
        assert!(lapsed(0, Some(DAY), lapse, 15 * DAY));
        assert!(!lapsed(0, Some(DAY), lapse, 15 * DAY - 1));
        // WHEN it names no reply time THEN its last entry alone decides
        assert!(lapsed(0, None, lapse, 14 * DAY));
        assert!(!lapsed(0, None, lapse, 14 * DAY - 1));
        // WHEN its reply time is day 30 THEN day 40 is too early, whatever its last entry
        assert!(!lapsed(0, Some(30 * DAY), lapse, 40 * DAY));
        // WHEN its last entry came after its reply time THEN that entry decides
        assert!(!lapsed(20 * DAY, Some(DAY), lapse, 30 * DAY));
        // WHEN the lapse is 0 THEN nothing lapses
        assert!(!lapsed(0, None, 0, u64::MAX));
    }
}
