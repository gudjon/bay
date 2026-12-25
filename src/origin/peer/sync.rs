//! G1167b: the holder copies each landing to its peer before it takes it, so what
//! a holder acks is on both origins and a takeover loses none of it.
//!
//! - The holder's hook ([`send`]) pushes the refs a push moves to the peer, all or none, by
//!   compare-and-swap on the values they replace, with the push option `bay.peerCopy=<epoch>`, after
//!   the forward to the hosted remote and before the origin takes the push. When refs moved on the
//!   peer only, it sends them once more on the peer's values. A peer that read a newer epoch
//!   refuses the copy with `ORIGIN_NOT_HOLDER`, and so does the hook.
//! - The follower's hook ([`take_copy`]) takes a copy of the epoch it follows once it made its first
//!   copy, and runs none of bay's checks on it: the holder judged the push. A push option is a word
//!   the pusher writes, not a proof of who pushed: whoever can push to the follower's store can
//!   write its refs with or without it.
//! - A hook whose peer did not take the copy moves the epoch to a commit of the same number that
//!   says `alone`, by compare-and-swap on the hosted remote, and takes the push. While the epoch says
//!   `alone`, the holder's hooks send no copy.
//! - The holder's serve ([`tend`]) compares the peer with itself every sweep (`bay.sweepS`) and
//!   sends each ref that differs and that no push moves now, and its tail state each round it
//!   moved. While alone it asks every sweep whether the peer answers. Once a comparison sends all,
//!   its hooks copy again ([`RESUMING_FILE`]); once each push that read the state before then has
//!   ended and a comparison sends all again, it moves the epoch to a commit that does not say
//!   `alone`. A hook whose copy fails meanwhile moves the epoch to `alone` again, by
//!   compare-and-swap, so of the two the later one stands.
//! - A takeover from an epoch that says `alone`, or by a follower that never copied, is refused
//!   (`PEER_COPY_STALE`) unless `--accept-loss` ([`super::takeover`]).
//! - G1181: the holder records each comparison in [`COMPARED_FILE`]. Its doctor says the peer has
//!   DIVERGED when no comparison sent all for [`DIVERGED_SWEEPS`] sweeps ([`compared`]). Writers that
//!   move the holder's refs and send the peer no copy: the tail's adoption of what another writer
//!   put on the hosted remote (`adopted::take`), its intake of the hosted trunk (`intake::intake`),
//!   the hook's take of the hosted values after the forward was refused as stale (`mirror`), and
//!   the serve's poll of the hosted branches (`mirror`). A copy that a hook past its bound started
//!   can still reach the peer when the hook took nothing: the peer then holds a value the holder
//!   lacks, and the comparison sends the holder's over it. Only the comparison sees all of them, so
//!   the doctor reads it, not each writer.
//!
//! What this accepts: a copy the peer took of a push the holder then refused stays on the peer
//! until the next comparison sends the holder's value; a client push that is not atomic can be
//! taken in part, and its copy with it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::{
    FORWARD_MARGIN, FORWARDING, HEADS, Mark, Pushed, SAYS, SWEEP_KEY, UPSTREAM_KEY, Update, absent,
    collateral, held, mark_commit, marks, push, push_with, seconds, trunk_ref, unix_now, updates,
};
use super::{
    COPIED_FILE, DEMOTED_FILE, Epoch, PEER_KEY, Peering, RESUMING_FILE, Role, SENDING, answers,
    config, fence_of, handing, own_url, read_epoch, read_stored, role, settle, write_file,
};
use crate::git::Git;
use crate::names;
use crate::result::{GIT_NETWORK_TIMEOUT, Reason};

/// The push option a holder's copy says its epoch in: `bay.peerCopy=<number>`.
const COPY_OPTION: &str = "bay.peerCopy";
/// How long a hook waits for its peer to take a copy.
const SEND_WITHIN: Duration = Duration::from_secs(10);
/// The refs a copy carries: those a follower copies of its holder.
const SCOPE: [&str; 3] = [HEADS, names::BAY, names::NOTES];
/// G1204: how many comparisons a handover makes for one that sends all ([`send_all`]).
const COMPARISONS: usize = 3;
/// How many refs one push of a comparison sends.
const REPAIR_BATCH: usize = 500;
/// G1181: the holder's record of its comparisons with its peer in its epoch ([`Compared`]).
const COMPARED_FILE: &str = "bay/peer-compared";
/// G1181: how many sweeps with no comparison that sent all make the doctor say the peer diverged.
const DIVERGED_SWEEPS: u64 = 3;

/// [`RESUMING_FILE`]: the holder of `epoch`, which says `alone`, copies to its peer again.
#[derive(serde::Serialize, serde::Deserialize)]
struct Resuming {
    epoch: u64,
}

fn read_resuming(dir: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(dir.join(RESUMING_FILE)).ok()?;
    serde_json::from_str::<Resuming>(&text)
        .ok()
        .map(|resuming| resuming.epoch)
}

/// Whether a copy carries the ref `name`: under [`SCOPE`], as the follower's own copy fetches.
fn copied(name: &str) -> bool {
    SCOPE.iter().any(|prefix| name.starts_with(prefix))
}

/// The refs the peer at `peer` lists, read within `within`.
fn listed(git: &Git, peer: &str, within: Duration) -> Result<BTreeMap<String, String>, String> {
    let (code, out, err) = git
        .run_status_for(&["ls-remote", "--refs", peer], within)
        .map_err(|error| error.message())?;
    if code != 0 {
        return Err(format!("the peer did not list its refs: {}", err.trim()));
    }
    Ok(out
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(oid, name)| (name.to_owned(), oid.to_owned()))
        .collect())
}

/// G1167b: the holder's hook copies the refs `input` moves to its peer before the origin takes
/// them (module docs). `within` is what is left of the hook's bound.
///
/// # Errors
///
/// The refusal: the peer read a newer epoch, a ref moved on the peer and here, or neither the
/// peer nor the hosted remote took the push.
pub fn send(git: &Git, dir: &Path, input: &str, within: Duration) -> Result<(), String> {
    if config(git, PEER_KEY)?.is_none()
        || !matches!(role(git, dir)?, Role::Holder(epoch) if epoch.sync)
    {
        return Ok(());
    }
    let sent: Vec<Update> = updates(input)
        .into_iter()
        .filter(|update| copied(&update.name))
        .collect();
    if sent.is_empty() {
        return Ok(());
    }
    let deadline = Instant::now() + within;
    // The mark first, then the state: a holder that copies again waits for each push whose mark
    // it finds once it wrote the state ([`resume`]).
    let mark = Mark::write(dir, SENDING, &sent)?;
    let resuming = read_resuming(dir);
    let (Some(peer), Role::Holder(epoch)) = (config(git, PEER_KEY)?, role(git, dir)?) else {
        mark.remove();
        return Ok(());
    };
    let resumes = resuming == Some(epoch.number);
    if epoch.alone && !resumes {
        // The mark stays until the origin takes the push, so the holder waits for it.
        return Ok(());
    }
    let started = Instant::now();
    let why = match copy(git, dir, &peer, &epoch, &sent, deadline) {
        Ok(()) => return Ok(()),
        Err(Failed::Refused(refused)) => {
            mark.remove();
            return Err(refused);
        }
        Err(Failed::Down(why)) => {
            format!("after {:.1} s: {why}", started.elapsed().as_secs_f64())
        }
    };
    if resumes {
        // Before the epoch moves: a holder that read the state then waits for this push.
        let _ = std::fs::remove_file(dir.join(RESUMING_FILE));
    }
    alone(git, dir, &epoch, &why, deadline).inspect_err(|_| mark.remove())
}

/// Why the peer did not take a copy.
enum Failed {
    /// The push is refused, for these words.
    Refused(String),
    /// The peer did not take it or did not answer.
    Down(String),
}

/// Pushes `sent` to `peer` as a copy of `epoch`, all or none, by compare-and-swap on the values it
/// replaces; once more on the peer's values when refs moved there only ([`leased_again`]).
fn copy(
    git: &Git,
    dir: &Path,
    peer: &str,
    epoch: &Epoch,
    sent: &[Update],
    deadline: Instant,
) -> Result<(), Failed> {
    let within = deadline
        .saturating_duration_since(Instant::now())
        .saturating_sub(FORWARD_MARGIN)
        .min(SEND_WITHIN);
    if within < Duration::from_secs(1) {
        return Err(Failed::Refused(format!(
            "{SAYS} the hook's bound left no time to copy the push to the peer"
        )));
    }
    let until = Instant::now() + within;
    let option = format!("{COPY_OPTION}={}", epoch.number);
    let reading = git.reading_quarantine();
    let pushed = push_with(&reading, peer, sent, true, &[&option], within).map_err(Failed::Down)?;
    if pushed.rejected.is_empty() {
        return Ok(());
    }
    heard(&pushed)?;
    let left = until.saturating_duration_since(Instant::now());
    let again = leased_again(git, dir, peer, sent, left)?;
    let moved = again
        .iter()
        .zip(sent)
        .any(|(now, before)| now.old != before.old && !(absent(&now.old) && absent(&before.old)));
    let left = until
        .saturating_duration_since(Instant::now())
        .max(Duration::from_secs(1));
    let pushed = push_with(&reading, peer, &again, true, &[&option], left).map_err(Failed::Down)?;
    if pushed.rejected.is_empty() {
        return Ok(());
    }
    heard(&pushed)?;
    if !moved && !says_moved(&pushed) {
        // No ref moved there, so the peer cannot write one: a lock no push holds, for example.
        return Err(Failed::Down(pushed.refusals()));
    }
    Err(Failed::Refused(format!(
        "{SAYS} moved on the peer (stale info): {}",
        pushed.refusals()
    )))
}

/// What the peer's refusal of a copy means: `Ok` when only refs that moved there refused it.
fn heard(pushed: &Pushed) -> Result<(), Failed> {
    let code = Reason::OriginNotHolder.code();
    if pushed.said.iter().any(|line| line.contains(code)) {
        return Err(Failed::Refused(format!(
            "{SAYS} {code} the peer read a newer epoch than this origin holds: {}",
            pushed.refusals()
        )));
    }
    // G1310: a ref that moves after the peer listed it fails the whole transaction: each ref is then
    // refused as `atomic transaction failed`, and only a `remote:` line says why.
    let raced = pushed.said.iter().any(|line| crate::git::ref_moved(line));
    let collateral =
        |why: &str| collateral(why) || (raced && why.contains("atomic transaction failed"));
    let mut rejected = pushed.rejected.iter().map(|(_, why)| why.as_str());
    if (raced || says_moved(pushed))
        && rejected.all(|why| crate::git::ref_moved(why) || collateral(why))
    {
        return Ok(());
    }
    Err(Failed::Down(pushed.refusals()))
}

/// Whether a refused ref's own words say it moved.
fn says_moved(pushed: &Pushed) -> bool {
    pushed
        .rejected
        .iter()
        .any(|(_, why)| crate::git::ref_moved(why))
}

/// The updates of `sent` again, each on the peer's value of its ref: only when here each ref still
/// holds the value the push replaces and no other push moves it, so it moved on the peer alone.
fn leased_again(
    git: &Git,
    dir: &Path,
    peer: &str,
    sent: &[Update],
    within: Duration,
) -> Result<Vec<Update>, Failed> {
    let theirs = listed(git, peer, within.max(Duration::from_secs(1))).map_err(Failed::Down)?;
    let refs: Vec<&str> = sent.iter().map(|update| update.name.as_str()).collect();
    let here = held(git, &refs).map_err(Failed::Down)?;
    let mine: HashSet<(&str, &str)> = sent
        .iter()
        .map(|update| (update.name.as_str(), update.new.as_str()))
        .collect();
    let busy: HashSet<String> = marks(dir, SENDING)
        .into_iter()
        .chain(marks(dir, FORWARDING))
        .filter(|(name, new)| !mine.contains(&(name.as_str(), new.as_str())))
        .map(|(name, _)| name)
        .collect();
    sent.iter()
        .map(|update| {
            let replaced = (!absent(&update.old)).then_some(update.old.as_str());
            if busy.contains(&update.name) || here.get(&update.name).map(String::as_str) != replaced
            {
                return Err(Failed::Refused(format!(
                    "{SAYS} {} moved on the peer (stale info), and another push moves it here",
                    update.name
                )));
            }
            Ok(Update {
                name: update.name.clone(),
                old: theirs.get(&update.name).cloned().unwrap_or_default(),
                new: update.new.clone(),
            })
        })
        .collect()
}

/// The hook's answer when its peer did not take the copy (`why`): the holder moves its epoch to a
/// commit that says `alone` and takes the push, unless the epoch moved past it.
fn alone(git: &Git, dir: &Path, epoch: &Epoch, why: &str, deadline: Instant) -> Result<(), String> {
    let outside = git.outside_quarantine();
    let url =
        config(git, UPSTREAM_KEY)?.ok_or_else(|| format!("{SAYS} {UPSTREAM_KEY} is not set"))?;
    let me = own_url(git)?;
    let mut base = epoch.clone();
    for _ in 0..2 {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(2));
        match rewrite(&outside, dir, &url, &me, &base, Some(why), left) {
            Ok(_) => return Ok(()),
            Err(Rewrite::Failed(hosted)) => {
                return Err(format!(
                    "{SAYS} neither the peer nor the hosted remote took the push: {why}; {hosted}"
                ));
            }
            Err(Rewrite::Moved) => match read_epoch(&outside, &url, None) {
                Ok(Some(now)) if now.holder == me && now.number == epoch.number => {
                    if now.alone {
                        settle(&outside, dir, &me, read_stored(dir).as_ref(), Some(now))?;
                        return Ok(());
                    }
                    base = now;
                }
                _ => break,
            },
        }
    }
    Err(format!(
        "{SAYS} {} the epoch moved on the hosted remote while the peer did not take the push: {why}",
        Reason::OriginNotHolder.code()
    ))
}

/// Why a [`rewrite`] did not move the epoch.
enum Rewrite {
    /// The epoch on the hosted remote is not the one it read.
    Moved,
    Failed(String),
}

/// Moves the epoch `base`, which this origin `me` holds, to a commit of the same epoch that says
/// whether its holder took a landing `alone` and why, by compare-and-swap on the hosted remote
/// `url`, and stores it.
fn rewrite(
    git: &Git,
    dir: &Path,
    url: &str,
    me: &str,
    base: &Epoch,
    alone: Option<&str>,
    within: Duration,
) -> Result<Epoch, Rewrite> {
    let fence = fence_of(git, base);
    let message = Epoch::message(base.number, me, fence, base.sync, alone);
    let commit = mark_commit(git, &[base.oid.as_str()], &message).map_err(Rewrite::Failed)?;
    let update = Update {
        name: names::ORIGIN_EPOCH.to_owned(),
        old: base.oid.clone(),
        new: commit.clone(),
    };
    let pushed = push(git, url, &[update], false, within).map_err(Rewrite::Failed)?;
    if pushed
        .rejected
        .iter()
        .any(|(_, why)| crate::git::ref_moved(why))
    {
        return Err(Rewrite::Moved);
    }
    if !pushed.rejected.is_empty() {
        return Err(Rewrite::Failed(pushed.refusals()));
    }
    let epoch = Epoch {
        oid: commit,
        fence_s: Some(fence.as_secs()),
        alone: alone.is_some(),
        ..base.clone()
    };
    settle(git, dir, me, read_stored(dir).as_ref(), Some(epoch.clone()))
        .map_err(Rewrite::Failed)?;
    Ok(epoch)
}

/// G1167b: the follower's hook takes a holder's copy (module docs). `None` for a push whose options
/// say no `bay.peerCopy`, which bay judges as any push; else whether it takes it, or why not.
#[must_use]
pub fn take_copy(git: &Git, dir: &Path) -> Option<Result<(), String>> {
    let count: usize = std::env::var("GIT_PUSH_OPTION_COUNT")
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let options = (0..count).filter_map(|at| std::env::var(format!("GIT_PUSH_OPTION_{at}")).ok());
    let number = copy_number(options)?;
    Some(accept(git, dir, number))
}

/// The epoch a push's options say it is a copy of.
fn copy_number(mut options: impl Iterator<Item = String>) -> Option<u64> {
    options.find_map(|option| {
        option
            .strip_prefix(COPY_OPTION)?
            .strip_prefix('=')?
            .trim()
            .parse()
            .ok()
    })
}

/// Whether the origin at `dir` takes a copy of epoch `number`: only as the follower of that epoch,
/// once it made its first copy of the holder.
fn accept(git: &Git, dir: &Path, number: u64) -> Result<(), String> {
    let role = role(git, dir)?;
    let ready = dir.join(COPIED_FILE).exists() && !dir.join(DEMOTED_FILE).exists();
    match role.epoch() {
        Some(epoch) if epoch.number > number => Err(format!(
            "{SAYS} {} this origin read epoch {}, which is past the copy's epoch {number}",
            Reason::OriginNotHolder.code(),
            epoch.number
        )),
        Some(epoch) if matches!(role, Role::Follower(_)) && epoch.number == number && ready => {
            Ok(())
        }
        _ => Err(format!(
            "{SAYS} this origin takes no copy of epoch {number} now: its role is {}{}",
            role.name(),
            if ready { "" } else { ", before its first copy" }
        )),
    }
}

/// G1167b: the holder's part of each serve round that finds it holding an epoch that says
/// `sync` (module docs): what it says of the copy. It says on stderr when that changes.
pub(super) fn tend(
    git: &Git,
    dir: &Path,
    peer: &str,
    epoch: &Epoch,
    peering: &mut Peering,
    once: bool,
) -> Value {
    let said = tended(git, dir, peer, epoch, peering, once)
        .unwrap_or_else(|why| json!({"state": "unread", "why": why}));
    let state = said["state"].as_str().unwrap_or_default().to_owned();
    if peering.copy_said.as_deref() != Some(state.as_str()) {
        if peering.copy_said.is_some() || state != "synced" {
            crate::stderr_line!("bay origin: the copy to the peer is {state}: {said}");
        }
        peering.copy_said = Some(state);
    }
    said
}

fn tended(
    git: &Git,
    dir: &Path,
    peer: &str,
    epoch: &Epoch,
    peering: &mut Peering,
    once: bool,
) -> Result<Value, String> {
    // G1204: a holder that hands main leaves the epoch and its peer to the handover.
    if handing(dir).is_some() {
        return Ok(json!({"state": "handing"}));
    }
    let sweep = seconds(git, SWEEP_KEY, 60);
    let due = |at: Option<Instant>| once || at.is_none_or(|at| at.elapsed() >= sweep);
    // The epoch was read before the state, as a hook reads them the other way round ([`send`]).
    let resuming = read_resuming(dir);
    if resuming.is_some_and(|number| number != epoch.number || !epoch.alone) {
        let _ = std::fs::remove_file(dir.join(RESUMING_FILE));
    }
    if !epoch.alone {
        peering.waiting = None;
        let due = due(peering.repaired);
        return synced(git, dir, peer, epoch, peering, due);
    }
    if resuming != Some(epoch.number) {
        peering.waiting = None;
        if !due(peering.probed) {
            return Ok(json!({"state": "alone"}));
        }
        peering.probed = Some(Instant::now());
        if !answers(git, peer, &trunk_ref(git)) {
            return Ok(json!({"state": "alone", "answers": false}));
        }
        let repaired = repair(git, dir, peer, epoch.number)?;
        if !repaired.clean() {
            return Ok(json!({"state": "alone", "repair": repaired.row()}));
        }
        let text = serde_json::to_string(&Resuming {
            epoch: epoch.number,
        })
        .map_err(|error| error.to_string())?;
        write_file(dir, RESUMING_FILE, &text)?;
    }
    resume(git, dir, peer, epoch, peering)
}

/// The marks in `folder` by file name, past their age removed: of the copies in flight
/// ([`SENDING`]), and (G1204) of what a handover waits for.
pub(super) fn mark_names(dir: &Path, folder: &str) -> BTreeSet<String> {
    let _ = marks(dir, folder);
    std::fs::read_dir(dir.join(folder))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                // A mark being written has an extension.
                .filter(|name| !name.contains('.'))
                .collect()
        })
        .unwrap_or_default()
}

/// The holder of an epoch that says `alone` copies again ([`RESUMING_FILE`]): once each push it
/// found marked after it wrote that has ended, and a comparison sends all, it moves the epoch to
/// a commit that does not say `alone`.
fn resume(
    git: &Git,
    dir: &Path,
    peer: &str,
    epoch: &Epoch,
    peering: &mut Peering,
) -> Result<Value, String> {
    let now = mark_names(dir, SENDING);
    let waiting: BTreeSet<String> = match peering.waiting.take() {
        Some((number, waiting)) if number == epoch.number => {
            waiting.intersection(&now).cloned().collect()
        }
        _ => now,
    };
    if !waiting.is_empty() {
        let count = waiting.len();
        peering.waiting = Some((epoch.number, waiting));
        return Ok(json!({"state": "resuming", "waiting": count}));
    }
    peering.waiting = Some((epoch.number, waiting));
    let repaired = repair(git, dir, peer, epoch.number)?;
    if !repaired.clean() {
        let _ = std::fs::remove_file(dir.join(RESUMING_FILE));
        peering.waiting = None;
        return Ok(json!({"state": "alone", "repair": repaired.row()}));
    }
    let url = config(git, UPSTREAM_KEY)?.ok_or_else(|| format!("{UPSTREAM_KEY} is not set"))?;
    let me = own_url(git)?;
    match rewrite(git, dir, &url, &me, epoch, None, GIT_NETWORK_TIMEOUT) {
        Ok(_) => {
            let _ = std::fs::remove_file(dir.join(RESUMING_FILE));
            peering.waiting = None;
            peering.repaired = Some(Instant::now());
            peering.tail_sent.clone_from(&repaired.tail);
            Ok(json!({"state": "synced", "resumed": true, "repair": repaired.row()}))
        }
        Err(Rewrite::Moved) => Ok(json!({"state": "resuming",
            "why": "the epoch moved on the hosted remote"})),
        Err(Rewrite::Failed(why)) => Ok(json!({"state": "resuming", "why": why})),
    }
}

/// The holder's round while its peer holds every landing: it compares the peer with itself when
/// `due`, else sends its tail state when that moved.
fn synced(
    git: &Git,
    dir: &Path,
    peer: &str,
    epoch: &Epoch,
    peering: &mut Peering,
    due: bool,
) -> Result<Value, String> {
    if due {
        peering.repaired = Some(Instant::now());
        let repaired = match repair(git, dir, peer, epoch.number) {
            Ok(repaired) => repaired,
            Err(why) => {
                peering.tail_sent = None;
                return Ok(json!({"state": "synced", "answers": false, "why": why}));
            }
        };
        peering.tail_sent.clone_from(&repaired.tail);
        return Ok(json!({"state": "synced", "repair": repaired.row()}));
    }
    let tail = held(git, &[names::ORIGIN_TAILED])?.remove(names::ORIGIN_TAILED);
    if let (Some(tail), Some(sent)) = (tail, peering.tail_sent.clone())
        && tail != sent
    {
        let update = Update {
            name: names::ORIGIN_PEER_TAILED.to_owned(),
            old: sent,
            new: tail.clone(),
        };
        let option = format!("{COPY_OPTION}={}", epoch.number);
        let took = push_with(git, peer, &[update], false, &[&option], GIT_NETWORK_TIMEOUT)
            .is_ok_and(|pushed| pushed.rejected.is_empty());
        // A tail state the peer did not take goes with the next comparison, due now.
        peering.tail_sent = took.then_some(tail);
        if !took {
            peering.repaired = None;
        }
    }
    Ok(json!({"state": "synced"}))
}

/// What a comparison of the peer with the holder did.
#[derive(Default)]
struct Repaired {
    /// Refs whose values differed; of them, those sent, those a push moves now, those the peer
    /// did not take.
    differed: usize,
    sent: usize,
    busy: usize,
    failed: usize,
    why: Option<String>,
    /// The holder's tail state, when the peer holds it now.
    tail: Option<String>,
}

impl Repaired {
    fn clean(&self) -> bool {
        self.failed == 0
    }

    fn row(&self) -> Value {
        json!({"differed": self.differed, "sent": self.sent, "busy": self.busy,
            "failed": self.failed, "why": self.why})
    }
}

/// Compares the peer `peer` with the holder: sends it each ref under [`SCOPE`] whose value differs and
/// that no push moves now, by compare-and-swap on the peer's value, and the holder's tail state as
/// the peer's copy of it, as copies of epoch `number`. G1181: records what it found
/// ([`COMPARED_FILE`]).
///
/// # Errors
///
/// The peer did not list its refs, or the holder's could not be read.
fn repair(git: &Git, dir: &Path, peer: &str, number: u64) -> Result<Repaired, String> {
    let repaired = compare(git, dir, peer, number);
    let why = match &repaired {
        Ok(repaired) if repaired.clean() => None,
        Ok(repaired) => Some(
            repaired
                .why
                .clone()
                .unwrap_or_else(|| "the peer did not take every ref that differed".to_owned()),
        ),
        Err(why) => Some(why.clone()),
    };
    record(dir, number, unix_now(), why);
    repaired
}

/// G1204: a handover's comparison: compares the peer `peer` with the holder until one comparison
/// sends it every ref that differs, as copies of epoch `number`, at most [`COMPARISONS`] times.
/// The row of the one that did.
///
/// # Errors
///
/// No comparison sent all, and why the last did not.
pub(super) fn send_all(git: &Git, dir: &Path, peer: &str, number: u64) -> Result<Value, String> {
    let mut why = String::new();
    for _ in 0..COMPARISONS {
        match repair(git, dir, peer, number) {
            Ok(repaired) if repaired.clean() && repaired.busy == 0 => return Ok(repaired.row()),
            Ok(repaired) => {
                why = repaired
                    .why
                    .unwrap_or_else(|| format!("{} refs moved while it compared", repaired.busy));
            }
            Err(error) => why = error,
        }
    }
    Err(format!(
        "{SAYS} the peer did not take every ref that differs: {why}"
    ))
}

/// G1181: what the holder found when it compared its peer with itself in an epoch.
#[derive(serde::Serialize, serde::Deserialize)]
struct Compared {
    epoch: u64,
    /// Unix seconds: the epoch's first comparison, its last, and its last that sent all.
    since_s: u64,
    at_s: u64,
    synced_s: Option<u64>,
    /// Why the last comparison did not send all.
    why: Option<String>,
}

fn read_compared(dir: &Path) -> Option<Compared> {
    let text = std::fs::read_to_string(dir.join(COMPARED_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Records a comparison of epoch `number` at Unix second `now` that sent all, or did not, for
/// `why`. A record it cannot write leaves the doctor's read to age: it says DIVERGED, as it does for
/// a serve that stopped.
fn record(dir: &Path, number: u64, now: u64, why: Option<String>) {
    let before = read_compared(dir).filter(|before| before.epoch == number);
    let compared = Compared {
        epoch: number,
        since_s: before.as_ref().map_or(now, |before| before.since_s),
        at_s: now,
        synced_s: if why.is_none() {
            Some(now)
        } else {
            before.and_then(|before| before.synced_s)
        },
        why,
    };
    if let Ok(text) = serde_json::to_string(&compared) {
        let _ = write_file(dir, COMPARED_FILE, &text);
    }
}

/// G1181: the doctor's read of [`COMPARED_FILE`] on the holder of epoch `number` at Unix second
/// `now`, the sweep being `sweep_s`: how long ago it last compared its peer with itself and last
/// sent it all, and whether its peer has DIVERGED: no comparison sent all for [`DIVERGED_SWEEPS`]
/// sweeps, so the peer may lack what the holder holds. `None` before the epoch's first comparison.
pub(super) fn compared(dir: &Path, number: u64, now: u64, sweep_s: u64) -> Option<(Value, bool)> {
    let compared = read_compared(dir).filter(|compared| compared.epoch == number)?;
    Some(judge_compared(&compared, now, sweep_s))
}

fn judge_compared(compared: &Compared, now: u64, sweep_s: u64) -> (Value, bool) {
    let for_s = now.saturating_sub(compared.synced_s.unwrap_or(compared.since_s));
    let diverged = for_s > sweep_s.saturating_mul(DIVERGED_SWEEPS);
    let mut row = json!({
        "compared_s_ago": now.saturating_sub(compared.at_s),
        "synced_s_ago": compared.synced_s.map(|at| now.saturating_sub(at)),
    });
    if diverged {
        row["diverged"] = json!({"for_s": for_s, "why": compared.why});
    }
    (row, diverged)
}

/// [`repair`]'s comparison.
fn compare(git: &Git, dir: &Path, peer: &str, number: u64) -> Result<Repaired, String> {
    let theirs = listed(git, peer, GIT_NETWORK_TIMEOUT)?;
    let before = held(git, &SCOPE)?;
    let busy: HashSet<String> = marks(dir, SENDING)
        .into_iter()
        .chain(marks(dir, FORWARDING))
        .map(|(name, _)| name)
        .collect();
    let after = held(git, &SCOPE)?;
    let tail = held(git, &[names::ORIGIN_TAILED])?.remove(names::ORIGIN_TAILED);
    let mut repaired = Repaired::default();
    let mut sending = Vec::new();
    let refs: BTreeSet<&String> = theirs
        .keys()
        .chain(before.keys())
        .filter(|name| copied(name))
        .collect();
    for name in refs {
        let (here, there) = (before.get(name), theirs.get(name));
        if here == there {
            continue;
        }
        repaired.differed += 1;
        if busy.contains(name) || after.get(name) != here {
            repaired.busy += 1;
            continue;
        }
        sending.push(Update {
            name: name.clone(),
            old: there.cloned().unwrap_or_default(),
            new: here.cloned().unwrap_or_default(),
        });
    }
    let peer_tail = theirs.get(names::ORIGIN_PEER_TAILED);
    if let Some(tail) = &tail
        && peer_tail != Some(tail)
    {
        sending.push(Update {
            name: names::ORIGIN_PEER_TAILED.to_owned(),
            old: peer_tail.cloned().unwrap_or_default(),
            new: tail.clone(),
        });
    }
    let option = format!("{COPY_OPTION}={number}");
    let mut refused: HashSet<String> = HashSet::new();
    for batch in sending.chunks(REPAIR_BATCH) {
        match push_with(git, peer, batch, false, &[&option], GIT_NETWORK_TIMEOUT) {
            Ok(pushed) => {
                repaired.sent += pushed.taken.len();
                for (name, why) in &pushed.rejected {
                    if crate::git::ref_moved(why) {
                        repaired.busy += 1;
                    } else {
                        repaired.failed += 1;
                    }
                    refused.insert(name.clone());
                }
                if !pushed.rejected.is_empty() {
                    repaired.why.get_or_insert_with(|| pushed.refusals());
                }
            }
            Err(why) => {
                repaired.failed += batch.len();
                refused.extend(batch.iter().map(|update| update.name.clone()));
                repaired.why.get_or_insert(why);
            }
        }
    }
    repaired.tail = tail.filter(|_| !refused.contains(names::ORIGIN_PEER_TAILED));
    Ok(repaired)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// G1167b: a copy says its epoch in one push option; any other option says nothing of it.
    #[test]
    fn a_copy_says_its_epoch_in_a_push_option() {
        let options = |given: &[&str]| copy_number(given.iter().map(|option| (*option).to_owned()));
        assert_eq!(options(&["bay.peerCopy=7"]), Some(7));
        assert_eq!(options(&["other=1", "bay.peerCopy=12"]), Some(12));
        assert_eq!(options(&["bay.peerCopyX=7"]), None);
        assert_eq!(options(&["bay.peerCopy=x"]), None);
        assert_eq!(options(&[]), None);
    }

    /// G1167b: only branches, bay's refs and its notes go to the peer.
    #[test]
    fn a_copy_carries_branches_and_bays_refs_only() {
        assert!(copied("refs/heads/main"));
        assert!(copied("refs/bay/landed/x"));
        assert!(copied("refs/notes/bay/runs"));
        assert!(!copied("refs/tags/v1"));
        assert!(!copied(names::ORIGIN_EPOCH));
        assert!(
            copied(names::ORIGIN_LAG),
            "as the follower's own copy fetches it"
        );
    }

    /// G1167b: a holder waits for the marks of copies in flight, never for one being written.
    #[test]
    fn a_mark_being_written_is_not_waited_for() {
        let dir = std::env::temp_dir().join(format!("bay-g1167b-marks-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(SENDING)).unwrap();
        std::fs::write(dir.join(SENDING).join("12-34"), "refs/heads/main a\n").unwrap();
        std::fs::write(dir.join(SENDING).join("12-35.new"), "refs/heads/main b\n").unwrap();
        assert_eq!(
            mark_names(&dir, SENDING).into_iter().collect::<Vec<_>>(),
            vec!["12-34".to_owned()]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// G1181: a peer has diverged once no comparison of the epoch sent all for three sweeps; a
    /// comparison that did not send all keeps the last one that did.
    #[test]
    fn a_peer_diverges_when_no_comparison_sent_all_for_three_sweeps() {
        let dir = std::env::temp_dir().join(format!("bay-g1181-compared-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bay")).unwrap();
        assert!(compared(&dir, 4, 1_000, 60).is_none());
        record(&dir, 4, 1_000, None);
        let (row, diverged) = compared(&dir, 4, 1_180, 60).unwrap();
        assert!(!diverged, "{row}");
        assert_eq!(row["synced_s_ago"], 180);
        let (row, diverged) = compared(&dir, 4, 1_181, 60).unwrap();
        assert!(diverged, "{row}");
        record(&dir, 4, 1_100, Some("the peer did not answer".to_owned()));
        let (row, diverged) = compared(&dir, 4, 1_181, 60).unwrap();
        assert!(diverged, "{row}");
        assert_eq!(row["compared_s_ago"], 81);
        assert_eq!(row["diverged"]["for_s"], 181);
        assert_eq!(row["diverged"]["why"], "the peer did not answer");
        assert!(
            compared(&dir, 5, 1_181, 60).is_none(),
            "another epoch's record"
        );
        // A new epoch counts from its first comparison.
        record(&dir, 5, 1_200, Some("the peer did not answer".to_owned()));
        let (row, diverged) = compared(&dir, 5, 1_380, 60).unwrap();
        assert!(!diverged, "{row}");
        assert!(row["synced_s_ago"].is_null(), "{row}");
        assert!(compared(&dir, 5, 1_381, 60).unwrap().1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
