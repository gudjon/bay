//! G1034: the closed talks a compaction pass moves into their shards
//! (`crate::compact`).
//!
//! No seat deletes a talk, and a closed talk takes no entry and no successor, so before G1034 each
//! talk stayed on the remote for good: one fleet's remote held 1,618 talks on 2026-12-03, 1,432 of
//! them closed and 1,310 older than a week, each one more ref that every push and fetch lists. A
//! closed talk whose tip is older than its [`window`] now moves as a cut chain does: its shard records
//! its tip, its `talk.json`, its step log and each of its entries, and the host deletes its ref in
//! the same push (`crate::hook`). A pass reads each talk once per tip. The listing names each
//! talk's tip, and the state file `compaction-talks` keeps what the passes read ([`Seen`]), so a
//! pass fetches and reads only the tips it has not read, at most [`UNSEEN_MAX`] of them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use super::{Entry, TALK_FILE, Talk, batch, entry_name};
use crate::compact::{LOG_FILE, TARGET_FILE};
use crate::git::Git;
use crate::names::{LANDED_INDEX, TALK};
use crate::repo::Repo;

/// The most talk tips one pass fetches and reads for the first time, so the first pass over a
/// remote of many talks stays bounded; the passes after it read the rest.
pub(crate) const UNSEEN_MAX: usize = 512;

/// The state file that keeps what the passes read of each talk ([`Seen`]).
pub(crate) const SEEN_FILE: &str = "compaction-talks";

/// G1333: how long a closed talk that owed no reply stays on the remote: a day. Its sender waits for
/// nothing, and git walks every ref of the remote at each send, so 54,000 kept talks made a send
/// take 1.7 s where 8,000 took 0.45 s (2026-12-27).
pub const NOTE_S: u64 = 24 * 3600;

/// How long a closed talk stays on the remote after its tip was written: [`NOTE_S`] for a `note`,
/// a talk that owed no reply; else the retention window, and never less than
/// [`super::replies::RECENT_S`], the time `bay talk` shows a closed talk among those a seat follows.
#[must_use]
pub fn window(config: &crate::config::Config, note: bool) -> u64 {
    if note {
        return NOTE_S;
    }
    config
        .retention_window()
        .as_secs()
        .max(super::replies::RECENT_S)
}

/// The committer time of each of `tips` (commits this store holds), from its step log
/// ([`crate::compact::logs`]).
///
/// # Errors
///
/// A git fault, or a tip that is not a commit.
pub fn tip_times(git: &Git, tips: &[String]) -> Result<HashMap<String, u64>, String> {
    crate::compact::logs(git, tips)?
        .into_iter()
        .map(|(tip, log)| {
            let time = log
                .split(' ')
                .next()
                .and_then(|time| time.parse().ok())
                .ok_or_else(|| format!("{tip} has no committer time"))?;
            Ok((tip, time))
        })
        .collect()
}

/// What a pass read of a talk at its tip: whether it is closed, whether it is closed and owed no
/// reply (a note), and the tip's committer time.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    tip: String,
    closed: bool,
    note: bool,
    time: u64,
}

impl Seen {
    /// Whether a pass at `now` moves the talk: closed, with its tip [`window`] old or older.
    fn due(&self, window: u64, now: u64) -> bool {
        self.closed && self.time.saturating_add(window) <= now
    }
}

/// The state file's lines, `<name> <tip> <0|1|2> <time>`: open, closed, or closed and a note. A
/// line that does not parse is left out,
/// so its talk is read again.
fn parse(text: &str) -> BTreeMap<String, Seen> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let (name, tip, closed, time) = (
                fields.next()?,
                fields.next()?,
                fields.next()?,
                fields.next()?,
            );
            if fields.next().is_some()
                || !name.starts_with(TALK)
                || !crate::compact::is_object_id(tip)
            {
                return None;
            }
            let (closed, note) = match closed {
                "2" => (true, true),
                "1" => (true, false),
                "0" => (false, false),
                _ => return None,
            };
            let seen = Seen {
                tip: tip.to_owned(),
                closed,
                note,
                time: time.parse().ok()?,
            };
            Some((name.to_owned(), seen))
        })
        .collect()
}

/// G1074: the open talks the state file `seen_file` holds at the tips `remote`
/// lists whose last entry is `lapse` or more before `now` (`super::lapse::lapsed`, with no
/// reply time read yet), oldest first: each name, its tip and that entry's time.
pub(crate) fn quiet(
    seen_file: &Path,
    remote: &HashMap<String, String>,
    lapse: u64,
    now: u64,
) -> Vec<(String, String, u64)> {
    let seen = std::fs::read_to_string(seen_file)
        .map(|text| parse(&text))
        .unwrap_or_default();
    let mut quiet: Vec<(String, String, u64)> = seen
        .into_iter()
        .filter(|(name, seen)| {
            !seen.closed
                && remote.get(name) == Some(&seen.tip)
                && super::lapse::lapsed(seen.time, None, lapse, now)
        })
        .map(|(name, seen)| (name, seen.tip, seen.time))
        .collect();
    quiet.sort_by_key(|(_, _, time)| *time);
    quiet
}

/// The state file's text for `seen` ([`parse`]).
fn render(seen: &BTreeMap<String, Seen>) -> String {
    let mut text = String::new();
    for (name, seen) in seen {
        let _ = writeln!(
            text,
            "{name} {} {} {}",
            seen.tip,
            u8::from(seen.closed) + u8::from(seen.note),
            seen.time
        );
    }
    text
}

/// The talks `remote` lists that a pass may move at `now`, each with its tip: closed, with a tip
/// older than its [`window`]. What the state file `seen_file` holds of a talk at the tip the remote
/// lists stands. Each other tip, at most [`UNSEEN_MAX`], is fetched by its id when this store
/// lacks it and read from its trees ([`super::shapes_each`]), with no blob but the `talk.json` of a
/// closed talk nobody answered ([`notes`]). The file then keeps
/// the talks the remote lists, at their tips. A tip that does not read as a talk is not kept, so
/// the next pass reads it again; no pass moves it. Each talk it answers is in this store: a tip
/// read on an earlier pass that left it is fetched again.
///
/// # Errors
///
/// The tips cannot be fetched, or a git fault reading them.
pub(crate) fn movable(
    repo: &Repo,
    remote: &HashMap<String, String>,
    now: u64,
    seen_file: Option<&Path>,
) -> Result<Vec<(String, String)>, String> {
    let listed: BTreeMap<&str, &str> = remote
        .iter()
        .filter(|(name, _)| name.starts_with(TALK))
        .map(|(name, tip)| (name.as_str(), tip.as_str()))
        .collect();
    let mut seen = seen_file
        .and_then(|file| std::fs::read_to_string(file).ok())
        .map(|text| parse(&text))
        .unwrap_or_default();
    let before = seen.len();
    seen.retain(|name, seen| listed.get(name.as_str()) == Some(&seen.tip.as_str()));
    let unseen: Vec<(String, String)> = listed
        .iter()
        .filter(|(name, _)| !seen.contains_key(**name))
        .take(UNSEEN_MAX)
        .map(|(name, tip)| ((*name).to_owned(), (*tip).to_owned()))
        .collect();
    if !unseen.is_empty() {
        fetch_tips(repo, &unseen)?;
        seen.extend(read(repo, &unseen)?);
    }
    if (!unseen.is_empty() || seen.len() != before)
        && let Some(file) = seen_file
        && let Some(dir) = file.parent()
        && std::fs::create_dir_all(dir).is_ok()
    {
        let _ = std::fs::write(file, render(&seen));
    }
    let moving: Vec<(String, String)> = seen
        .into_iter()
        .filter(|(_, seen)| seen.due(window(&repo.config, seen.note), now))
        .map(|(name, seen)| (name, seen.tip))
        .collect();
    // A tip read on an earlier pass may since have left this store (`git gc` prunes an object no
    // ref holds), and a talk's record is written from its tip's tree.
    if !moving.is_empty() {
        fetch_tips(repo, &moving)?;
    }
    Ok(moving)
}

/// Each of `talks` (a name and its tip, both here) that reads as a talk, as [`Seen`].
fn read(repo: &Repo, talks: &[(String, String)]) -> Result<Vec<(String, Seen)>, String> {
    let git = &repo.git;
    let shapes = super::shapes_each(git, talks)?;
    let tips: Vec<String> = talks
        .iter()
        .zip(&shapes)
        .filter(|(_, shape)| shape.is_ok())
        .map(|((_, tip), _)| tip.clone())
        .collect();
    let times = tip_times(git, &tips)?;
    let notes = notes(repo, &shapes);
    Ok(talks
        .iter()
        .zip(shapes)
        .filter_map(|((name, tip), shape)| {
            let shape = shape.ok()?;
            let seen = Seen {
                tip: tip.clone(),
                closed: shape.closed(),
                note: notes.contains(&shape.body_blob),
                time: *times.get(tip)?,
            };
            Some((name.clone(), seen))
        })
        .collect())
}

/// G1333: the `talk.json` blobs of the closed talks among `shapes` that owed no reply. Only a closed
/// talk nobody answered may be one, so only its blob is fetched. One that cannot be read here is
/// no note, so its talk stays the longer time.
fn notes(repo: &Repo, shapes: &[Result<super::Shape, String>]) -> HashSet<String> {
    let bodies: Vec<String> = shapes
        .iter()
        .flatten()
        .filter(|shape| shape.closed() && shape.entries.iter().all(|entry| entry.kind != "answer"))
        .map(|shape| shape.body_blob.clone())
        .collect();
    if bodies.is_empty() || fetch_objects(repo, &bodies).is_err() {
        return HashSet::new();
    }
    let read = batch(&repo.git, &bodies).unwrap_or_default();
    bodies
        .into_iter()
        .zip(read)
        .filter(|(_, object)| object.as_ref().is_some_and(|(_, data)| is_note(data)))
        .map(|(blob, _)| blob)
        .collect()
}

/// Whether `body`, a `talk.json`, is a talk that owes no reply.
pub(crate) fn is_note(body: &[u8]) -> bool {
    serde_json::from_slice(body).is_ok_and(|body| super::owes_no_reply(&body))
}

/// Brings in the tips of `talks` this store lacks, found with no lazy fetch, by their ids in one
/// fetch that sends no tip of its own (`fetch.negotiationAlgorithm=noop`). A partial clone takes
/// their commits and trees and no blob (`--filter=blob:none`); a full clone takes them whole, a
/// talk's few small blobs, and is never made partial by a filter.
fn fetch_tips(repo: &Repo, talks: &[(String, String)]) -> Result<(), String> {
    let tips: Vec<String> = talks.iter().map(|(_, tip)| tip.clone()).collect();
    fetch_objects(repo, &tips)
}

/// Each of `objects` (commits or blobs) this store lacks, fetched from its remote by its id in
/// one fetch: a partial store takes a commit's trees with no blob, and a blob named by its id.
///
/// # Errors
///
/// A git fault, or the fetch failed.
pub(crate) fn fetch_objects(repo: &Repo, objects: &[String]) -> Result<(), String> {
    let git = &repo.git;
    let mut wanted = String::new();
    for object in objects {
        let _ = writeln!(wanted, "{object}");
    }
    let checked = git
        .run_with(
            &["cat-file", "--batch-check=%(objectname)"],
            &[("GIT_NO_LAZY_FETCH", "1")],
            Some(wanted.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let mut absent = String::new();
    for tip in checked
        .lines()
        .filter_map(|line| line.strip_suffix(" missing"))
    {
        let _ = writeln!(absent, "{tip}");
    }
    if absent.is_empty() {
        return Ok(());
    }
    let mut args = vec![
        "-c",
        "fetch.negotiationAlgorithm=noop",
        "fetch",
        "-q",
        "--no-tags",
        "--recurse-submodules=no",
    ];
    if git.is_partial() {
        args.push("--filter=blob:none");
    }
    args.extend(["--stdin", repo.remote()]);
    git.run_with(&args, &[], Some(absent.as_bytes()))
        .map(|_| ())
        .map_err(|error| format!("the talk objects cannot be fetched: {}", error.message()))
}

/// G1034: talk `id` as its shard records it once a pass moved it off its ref; `None` when no
/// shard records it. The id does not name the talk's `who`, so it names neither the talk's ref
/// nor its shard: one fetch of the shards, then one `git grep` of every shard's tree for the
/// talk file of a record of `id`. The talk reads from the files its record keeps, and
/// [`Talk::kept`] names the shard commit.
///
/// # Errors
///
/// The shards cannot be fetched or searched, or the record is not a talk's.
pub(crate) fn kept(repo: &Repo, id: &str) -> Result<Option<Talk>, String> {
    crate::compact::fetch(repo)?;
    let git = &repo.git;
    let listed = git
        .run(&["for-each-ref", "--format=%(objectname)", LANDED_INDEX])
        .map_err(|error| error.message())?;
    let shards: Vec<&str> = listed.split_whitespace().collect();
    // With no tree named, `git grep` would search the working tree.
    if shards.is_empty() {
        return Ok(None);
    }
    let pathspec = format!(
        ":(top,glob)*/{}*%2F{id}/{TALK_FILE}",
        TALK.replace('/', "%2F")
    );
    let mut args = vec!["grep", "-l", "-e", ""];
    args.extend(&shards);
    args.extend(["--", pathspec.as_str()]);
    let (code, out, err) = git.run_status(&args).map_err(|error| error.message())?;
    match code {
        0 => {}
        1 if err.is_empty() => return Ok(None),
        _ => {
            return Err(format!(
                "the shards cannot be searched for talk {id}: {err}"
            ));
        }
    }
    let Some((shard, file)) = out.lines().next().and_then(|line| line.split_once(':')) else {
        return Ok(None);
    };
    let at = file.strip_suffix(&format!("/{TALK_FILE}")).unwrap_or(file);
    let name = crate::compact::name_of(at)
        .filter(|name| name.starts_with(TALK) && name.ends_with(&format!("/{id}")))
        .ok_or_else(|| format!("{shard} records talk {id} at {at}, which names no talk"))?;
    read_kept(git, shard, at, &name).map(Some)
}

/// The talk `name` from its record at `at` in the shard commit `shard`: its tip from the record's
/// target file, its body and its entries from the files the record keeps of them.
fn read_kept(git: &Git, shard: &str, at: &str, name: &str) -> Result<Talk, String> {
    let unread = |why: &str| format!("the record of {name} in {shard} {why}");
    let listed = git
        .run(&["ls-tree", "-r", &format!("{shard}:{at}")])
        .map_err(|error| unread(&format!("cannot be listed: {}", error.message())))?;
    let (mut target, mut body_blob, mut entries) = (None, None, Vec::new());
    for line in listed.lines() {
        let Some((blob, file)) = line
            .split_once('\t')
            .and_then(|(head, file)| Some((head.split_whitespace().nth(2)?, file)))
        else {
            return Err(unread("does not list"));
        };
        match file {
            TARGET_FILE => target = Some(blob.to_owned()),
            TALK_FILE => body_blob = Some(blob.to_owned()),
            LOG_FILE => {}
            _ => {
                let (_, kind) = entry_name(file).ok_or_else(|| unread(&format!("holds {file}")))?;
                entries.push(Entry {
                    path: file.to_owned(),
                    kind: kind.to_owned(),
                    blob: blob.to_owned(),
                });
            }
        }
    }
    let target = target.ok_or_else(|| unread(&format!("holds no {TARGET_FILE}")))?;
    let body_blob = body_blob.ok_or_else(|| unread(&format!("holds no {TALK_FILE}")))?;
    let mut read = batch(git, &[target, body_blob.clone()])?.into_iter();
    let mut data = |file: &str| {
        read.next()
            .flatten()
            .map(|(_, data)| data)
            .ok_or_else(|| unread(&format!("misses its {file}")))
    };
    let tip = String::from_utf8(data(TARGET_FILE)?)
        .ok()
        .map(|tip| tip.trim().to_owned())
        .filter(|tip| crate::compact::is_object_id(tip))
        .ok_or_else(|| unread(&format!("holds a {TARGET_FILE} that is no object id")))?;
    let body = serde_json::from_slice(&data(TALK_FILE)?)
        .map_err(|error| unread(&format!("holds a {TALK_FILE} that is not JSON: {error}")))?;
    let (who, id) = name
        .strip_prefix(TALK)
        .and_then(|rest| rest.split_once('/'))
        .ok_or_else(|| format!("{name} is not a talk ref"))?;
    Ok(Talk {
        name: name.to_owned(),
        id: id.to_owned(),
        who: who.to_owned(),
        tip,
        body,
        body_blob,
        entries,
        kept: Some(shard.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::{Seen, parse, render};

    #[test]
    fn the_state_file_reads_back_what_it_wrote_and_drops_a_line_it_cannot_read() {
        // GIVEN three talks a pass read, and lines that do not parse
        let tip = "a".repeat(40);
        let mut seen = std::collections::BTreeMap::new();
        seen.insert(
            "refs/bay/talk/one/aaaa".to_owned(),
            Seen {
                tip: tip.clone(),
                closed: true,
                note: false,
                time: 5,
            },
        );
        seen.insert(
            "refs/bay/talk/two/bbbb".to_owned(),
            Seen {
                tip: tip.clone(),
                closed: false,
                note: false,
                time: 7,
            },
        );
        seen.insert(
            "refs/bay/talk/two/cccc".to_owned(),
            Seen {
                tip: tip.clone(),
                closed: true,
                note: true,
                time: 9,
            },
        );
        let text = format!(
            "{}refs/bay/talk/x/y {tip} 3 1\nrefs/bay/changes/c {tip} 1 1\nrefs/bay/talk/x/z short 1 1\n",
            render(&seen)
        );
        // WHEN the file is read
        // THEN the three talks read back, and no other line does
        assert_eq!(parse(&text), seen);
    }

    #[test]
    fn a_pass_moves_a_talk_only_closed_and_only_once_its_window_has_passed() {
        // GIVEN a talk whose tip was written at 1000, and a window of 100
        let read = |closed| Seen {
            tip: "a".repeat(40),
            closed,
            note: false,
            time: 1000,
        };
        // WHEN a pass reads it at each time
        // THEN only the closed talk moves, and only from 1100 on
        assert!(!read(true).due(100, 1099));
        assert!(read(true).due(100, 1100));
        assert!(read(true).due(100, 9000));
        assert!(!read(false).due(100, 9000));
        // AND a tip time near the end of the clock moves nothing
        let late = Seen {
            time: u64::MAX - 1,
            ..read(true)
        };
        assert!(!late.due(100, u64::MAX - 1));
    }
}
