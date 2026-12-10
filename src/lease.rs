//! A runner's lease on the operation it holds, `refs/bay/lease/<change>` (G787; owner ruling
//! 2026-11-18, "own lease ref").
//!
//! A holder renews its lease while a check runs: at most once a heartbeat (`[runner] heartbeat_s`),
//! and only when its record changed or its last beat is `crate::publish::beat_every` old (G856). Each
//! beat used to be a commit on the change's history, pushed: on one fleet a change's history held
//! about 4,300 of them, every store that fetched the history took them all, and an agent's own
//! write to its change lost "fetch first" to a beat. A beat now replaces the lease ref in place:
//! one parentless commit whose tree is `lease.json` alone, a `bay.lease/1` record naming the
//! change, the operation, the epoch of its claim and its holder. The beat's time is the commit's.
//! Each beat is pushed alone, by compare-and-swap on the lease the holder last saw, so a holder
//! taken over never writes over its successor's lease. The history moves only on real state, and
//! the claims stay on it: a takeover is still one compare-and-swap of the history (§ 9a).
//!
//! A reader honours a lease only while it is the current holder's: the history names its
//! operation, at its epoch, held by its holder ([`Lease::holds`]). Any other lease is an old one,
//! and reads as none. A holder on a bay before G787 beats the history instead, and its last beat
//! is the history's last state, so one rule reads both: the newer of the two.
//!
//! The holder releases its lease when its visit of the operation ends (`crate::publish`): the ref
//! is deleted, as a lock is. A claimer that never beat deletes an older holder's lease it finds,
//! so a holder that died mid-check leaves its lease only until the next claim of the change. G1114:
//! once its change ended and its chain moved into its shard no claim comes, and a runner's idle
//! pass releases it ([`ended_leases`]).
//!
//! G845 (a fleet finding, 2026-11-21: a head was checked alone for 954 s while nine changes
//! joined the line behind it, and the line's other runner checked nothing): a holder's lease also
//! names the operations its check covers, its own first, and its own alone when it checks alone
//! ([`Holding::checks`]). A runner that does not hold the head plans the next batch on the main
//! that batch predicts ([`batch_of`]), not on a batch the head would form from the line as it
//! stands now. A lease from a holder before G845 names none, and is read as before.
//!
//! BACKLOG 437 (a fleet finding, 2026-12-02: a runner restarted while it checked the line's head;
//! its new process honoured the lease its dead one had left, as every other runner did, and the
//! head stood 7.5 minutes on a dead holder until the 450 s lease lapsed): a lease also names its
//! holder's process ([`process`]), and a runner takes over at once a claim its own earlier
//! process holds ([`earlier_process`]).
//!
//! A fetch that judges a holder's liveness brings the leases in the same round trip, pruned, so a
//! store's copy is the remote's ([`refspec`], [`refspec_of`]). Under a key registry a beat is
//! signed by the holder's runner key, and the host takes it only from the runner the history names
//! as the holder (`crate::hook`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::change::{OpState, Operation};
use crate::git::{Git, GitError};
use crate::repo::Repo;
use crate::signing::Signer;

pub const LEASE_PREFIX: &str = crate::names::LEASE;
pub const LEASE_SCHEMA: &str = "bay.lease/1";
pub const LEASE_FILE: &str = "lease.json";
/// The largest `lease.json` the host accepts.
pub const LEASE_MAX_BYTES: u64 = 1024;

#[must_use]
pub fn lease_ref(change: &str) -> String {
    format!("{LEASE_PREFIX}{change}")
}

/// Every lease, forced. A fetch carries it with `--prune`, so the store holds the remote's leases
/// and none the remote released.
#[must_use]
pub fn refspec() -> String {
    format!("+{LEASE_PREFIX}*:{LEASE_PREFIX}*")
}

/// [`refspec`] for `change`'s lease alone: change ids have one length, so the pattern names that
/// one ref, and matches nothing when the remote holds none.
#[must_use]
pub fn refspec_of(change: &str) -> String {
    format!("+{LEASE_PREFIX}{change}*:{LEASE_PREFIX}{change}*")
}

/// One `bay.lease/1` record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub schema: String,
    pub change: String,
    pub op_id: String,
    pub epoch: u64,
    pub holder: String,
    /// G845: the operations the holder's check covers, its own first; its own alone when it
    /// checks alone. `None` until it decides, and from a holder before G845.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<Vec<String>>,
    /// BACKLOG 437: the holder's process ([`process`]). `None` from a holder before 437.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// BACKLOG 431 (b): the step of a red batch's search that the holder's check is. `None` when
    /// its check is no such step, and from a holder before 431.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bisect: Option<Search>,
}

/// BACKLOG 431 (b; a fleet reading, 2026-12-02: a head's batch of 11 went red and its search ran
/// four checks of 15-17 min each, and no read named the search, so a peer read the head as a dead
/// check): where a holder's search of a red batch stands while it checks one prefix.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Search {
    /// The members of the batch that went red.
    pub of: usize,
    /// The check under way covers the first `prefix` members.
    pub prefix: usize,
    /// The prefixes the search judged before this one.
    pub done: usize,
    /// The most checks the search may still run, this one included.
    pub left: usize,
}

impl Lease {
    #[must_use]
    pub fn new(change: &str, op_id: &str, epoch: u64, holder: &str) -> Self {
        Self {
            schema: LEASE_SCHEMA.to_owned(),
            change: change.to_owned(),
            op_id: op_id.to_owned(),
            epoch,
            holder: holder.to_owned(),
            batch: None,
            process: Some(process().to_owned()),
            bisect: None,
        }
    }

    /// Whether this is the lease of `op`'s current holder: the history names this operation, at
    /// this epoch, held by this holder.
    #[must_use]
    pub fn holds(&self, op: &Operation) -> bool {
        self.op_id == op.op_id
            && self.epoch == op.epoch
            && op.owner.as_deref() == Some(self.holder.as_str())
            && matches!(op.state, OpState::Running | OpState::Checked)
    }

    /// Whether this lease is later than `other`: of a later operation of the change, or of the
    /// same one at a later epoch, so its holder took over from `other`'s.
    fn after(&self, other: &Self) -> bool {
        (number(&self.op_id), self.epoch) > (number(&other.op_id), other.epoch)
    }
}

/// BACKLOG 437: this process as a lease names it, `<boot>/<pid>.<nanos>`: the running kernel's boot
/// id, the process id, and the Unix time, in nanoseconds, it first named itself, which a runner does
/// as it starts (`crate::executor::run`). A process that execs a new binary names itself again. A
/// system with no boot id (no `/proc`) names `<pid>.<nanos>`.
#[must_use]
pub fn process() -> &'static str {
    static PROCESS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PROCESS.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let pid = std::process::id();
        match std::fs::read_to_string(BOOT_ID) {
            Ok(boot) if !boot.trim().is_empty() => format!("{}/{pid}.{nanos}", boot.trim()),
            _ => format!("{pid}.{nanos}"),
        }
    })
}

/// The running kernel's boot id: one value per machine and boot.
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

/// BACKLOG 437: whether `op`'s current holder, by this store's lease of `change`, is an ended
/// process of runner `me`: the lease holds `op` for `me` and names a process that ended
/// ([`ended`]). This process takes such a claim over at once, and a takeover costs a repeated
/// check, never a second landing (§ 9a). A live process under the same runner name keeps its
/// claim: two processes may serve one name, and each would otherwise take the other's head
/// in turn (G1024). A change's own run is never judged so: every clone that is no runner shares
/// bay's default name. A lease that names no process (a holder before 437), or one this machine
/// cannot judge, is judged by its age, as before.
#[must_use]
pub fn earlier_process(git: &Git, change: &str, op: &Operation, me: &str) -> bool {
    if me == crate::signing::UNNAMED {
        return false;
    }
    tip(git, change)
        .and_then(|tip| read(git, &tip).ok().flatten())
        .is_some_and(|lease| {
            lease.holder == me
                && lease.holds(op)
                && lease
                    .process
                    .as_deref()
                    .is_some_and(|other| ended(other, process(), Path::new("/proc")))
        })
}

/// G1024: whether process `other` ([`process`]) ended, as process `mine` sees it with `proc`
/// as the kernel's process table. Only a process of this machine's running kernel (the same
/// boot id) is judged: it ended when it is not `mine` and either had this process's id (this
/// process exec'd over it) or the kernel lists no such id. A process of another machine or an
/// earlier boot, or a name with no boot id, is never judged ended.
fn ended(other: &str, mine: &str, proc: &Path) -> bool {
    let parts = |id: &str| -> Option<(String, String)> {
        let (boot, rest) = id.split_once('/')?;
        let (pid, nanos) = rest.rsplit_once('.')?;
        (!boot.is_empty() && pid.parse::<u32>().is_ok() && nanos.parse::<u128>().is_ok())
            .then(|| (boot.to_owned(), pid.to_owned()))
    };
    let (Some((boot, pid)), Some((my_boot, my_pid))) = (parts(other), parts(mine)) else {
        return false;
    };
    other != mine && boot == my_boot && (pid == my_pid || !proc.join(&pid).exists())
}

/// The number of operation `op_id` (`<change>.<n>`) in its change.
fn number(op_id: &str) -> u64 {
    op_id
        .rsplit_once('.')
        .and_then(|(_, number)| number.parse().ok())
        .unwrap_or(0)
}

/// The record a lease commit holds; `None` where its tree holds no `bay.lease/1` record.
///
/// # Errors
///
/// The tree names `lease.json` and it cannot be read.
pub fn read(git: &Git, commit: &str) -> Result<Option<Lease>, String> {
    match git.file_at(commit, LEASE_FILE) {
        Ok(text) => Ok(text
            .and_then(|text| serde_json::from_str::<Lease>(&text).ok())
            .filter(|lease| lease.schema == LEASE_SCHEMA)),
        Err(GitError::NotUtf8 { .. }) => Ok(None),
        Err(error) => Err(error.message()),
    }
}

/// The tip of `change`'s lease in this store, if it holds one.
#[must_use]
pub fn tip(git: &Git, change: &str) -> Option<String> {
    git.ref_target(&lease_ref(change)).ok().flatten()
}

/// G845: the operations `op`'s current holder checks together, as its lease of `change` names
/// them in this store: `op` first, and `op` alone when it checks alone. `None` when this store
/// holds no lease of that holder, or the lease names none (a holder still planning, or one
/// before G845).
#[must_use]
pub fn batch_of(git: &Git, change: &str, op: &Operation) -> Option<Vec<String>> {
    let lease = read(git, &tip(git, change)?).ok().flatten()?;
    if !lease.holds(op) {
        return None;
    }
    lease
        .batch
        .filter(|members| members.first() == Some(&op.op_id))
}

/// BACKLOG 431 (b): the step of a red batch's search that `op`'s current holder checks now, as
/// its lease of `change` names it in this store. `None` when this store holds no lease of that
/// holder, or its check is no such step (or the holder is before 431).
#[must_use]
pub fn bisect_of(git: &Git, change: &str, op: &Operation) -> Option<Search> {
    read(git, &tip(git, change)?)
        .ok()
        .flatten()
        .filter(|lease| lease.holds(op))?
        .bisect
}

/// What a watcher of `change`'s holder sees move (§ 9a): the history's `head` and the lease, as
/// this store holds them. Either one moving shows the holder alive.
#[must_use]
pub fn watched(git: &Git, change: &str, head: &str) -> String {
    match tip(git, change) {
        Some(lease) => format!("{head} {lease}"),
        None => head.to_owned(),
    }
}

/// When `op`'s current holder last beat its lease of `change`, as this store holds it: the lease
/// commit's time, in Unix seconds, read from the commit object (G855: never by `git show`, which
/// runs its diff). `None` when this store holds no lease of that holder.
#[must_use]
pub fn beat_at(git: &Git, change: &str, op: &Operation) -> Option<u64> {
    let tip = tip(git, change)?;
    if !read(git, &tip).ok().flatten()?.holds(op) {
        return None;
    }
    let commit = git.objects(&[tip]).ok()?.pop()??;
    crate::flow::committer_time(&String::from_utf8(commit).ok()?)
}

/// Brings `change`'s lease from the remote, pruned: the store then holds the remote's.
fn fetch(repo: &Repo, change: &str) {
    let _ = repo.git.run(&[
        "fetch",
        "-q",
        "--prune",
        "--no-tags",
        repo.remote(),
        &refspec_of(change),
    ]);
}

/// G1029 (BACKLOG 463; a fleet finding, 2026-12-03: a runner's presence named the first
/// operation of the line that waited, one another runner held or none did, so a reader counted
/// a runner busy on the head while it ran nothing): the operations this process holds a lease
/// on now, one entry a holding, from its claim until a later holder takes it, a push releases
/// it, or its visit ends ([`holds`]).
static HELD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// G1029: whether this process holds the lease of operation `op_id` now ([`HELD`]): what a
/// runner's presence names (`crate::presence`).
#[must_use]
pub fn holds(op_id: &str) -> bool {
    HELD.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|held| held == op_id)
}

/// What a holder keeps between its beats, from its claim until its visit ends.
pub struct Holding {
    lease: Lease,
    /// The lease tree, written at the first beat: every beat of one claim holds the same record,
    /// until the holder names the batch it checks (G845).
    tree: Option<String>,
    /// The lease commit this holder last pushed.
    pushed: Option<String>,
    /// G856: when this holder last pushed a beat, and the lease tree that beat carried.
    beaten: Option<(Instant, String)>,
    /// A beat found a later holder's lease: another runner took this claim, and this holder
    /// beats no more (G910: [`Self::taken`]).
    taken: bool,
    /// The push that ended this visit released this lease ([`Self::released_riding`]): this
    /// holder beats no more.
    released: bool,
    /// G1029: the operation is in [`HELD`] for this holding.
    listed: bool,
}

impl Holding {
    /// A holding of `lease`, which this process claimed: its operation is in [`HELD`] until
    /// the holding ends.
    #[must_use]
    pub fn new(lease: Lease) -> Self {
        HELD.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(lease.op_id.clone());
        Self {
            lease,
            tree: None,
            pushed: None,
            beaten: None,
            taken: false,
            released: false,
            listed: true,
        }
    }

    /// G1029: this holding's operation leaves [`HELD`], once: another runner took the claim, a
    /// push released the lease, or the visit ended.
    fn unlist(&mut self) {
        if std::mem::take(&mut self.listed) {
            let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(at) = held.iter().position(|op| *op == self.lease.op_id) {
                held.swap_remove(at);
            }
        }
    }

    /// Whether this is the holding of operation `op_id`.
    #[must_use]
    pub fn of(&self, op_id: &str) -> bool {
        self.lease.op_id == op_id
    }

    /// G910: whether a beat found a later holder's lease: another runner took this claim.
    #[must_use]
    pub const fn taken(&self) -> bool {
        self.taken
    }

    /// G845: this holder's check covers `members` (operation ids, its own first), and its next
    /// beat says so ([`batch_of`]); BACKLOG 431 (b): with `bisect`, the step of a red batch's
    /// search that check is ([`bisect_of`]). A record that would pass [`LEASE_MAX_BYTES`] names
    /// no step; if it is still too long, it names the step and no batch.
    pub fn checks(&mut self, members: Vec<String>, bisect: Option<Search>) {
        let limit = usize::try_from(LEASE_MAX_BYTES).unwrap_or(usize::MAX);
        // The record is written with a newline after it.
        let fits = |lease: &Lease| {
            serde_json::to_string_pretty(lease).is_ok_and(|text| text.len() < limit)
        };
        let mut lease = self.lease.clone();
        lease.batch = Some(members);
        lease.bisect = bisect;
        if !fits(&lease) {
            let step = lease.bisect.take();
            if !fits(&lease) {
                lease.batch = None;
                lease.bisect = step;
            }
        }
        if lease != self.lease {
            self.lease = lease;
            self.tree = None;
        }
    }

    /// One beat: a new lease commit, pushed alone by compare-and-swap on the lease this store
    /// holds. A lease of a later holder there means this holder was taken over: it beats no
    /// more. A push the remote refused brings the remote's lease, for the next beat to judge.
    /// Best effort: a holder that lost its claim learns it from the history (§ 9a). G856: only a
    /// beat that is due goes out ([`Self::due`]).
    pub fn beat(&mut self, repo: &Repo, signer: Option<&Signer>, every: Duration) {
        if self.taken || self.released || !self.due(every) {
            return;
        }
        let git = &repo.git;
        let name = lease_ref(&self.lease.change);
        let seen = tip(git, &self.lease.change);
        if let Some(seen) = &seen
            && self.pushed.as_ref() != Some(seen)
            && read(git, seen)
                .ok()
                .flatten()
                .is_some_and(|other| other.after(&self.lease))
        {
            self.taken = true;
            self.unlist();
            return;
        }
        let Ok(commit) = self.commit(git, signer) else {
            return;
        };
        let expected = format!("--force-with-lease={name}:{}", seen.unwrap_or_default());
        if git
            .run(&[
                "push",
                "-q",
                &expected,
                repo.remote(),
                &format!("+{commit}:{name}"),
            ])
            .is_ok()
        {
            let _ = git.run(&["update-ref", &name, &commit]);
            self.pushed = Some(commit);
            self.beaten = self.tree.clone().map(|tree| (Instant::now(), tree));
        } else {
            fetch(repo, &self.lease.change);
        }
    }

    /// G856: whether a beat is due: none went out yet, the record changed since the last one
    /// (G845's batch), or the last one is `every` old. A beat the remote refused is due again.
    fn due(&self, every: Duration) -> bool {
        self.beaten
            .as_ref()
            .is_none_or(|(at, tree)| self.tree.as_ref() != Some(tree) || at.elapsed() >= every)
    }

    /// The lease commit of this beat: the record's tree, written once, and no parent.
    fn commit(&mut self, git: &Git, signer: Option<&Signer>) -> Result<String, String> {
        let tree = if let Some(tree) = &self.tree {
            tree.clone()
        } else {
            let mut text =
                serde_json::to_string_pretty(&self.lease).map_err(|error| error.to_string())?;
            text.push('\n');
            let blob = git
                .run_with(
                    &["hash-object", "-w", "--stdin"],
                    &[],
                    Some(text.as_bytes()),
                )
                .map_err(|error| error.message())?;
            let entry = format!("100644 blob {blob}\t{LEASE_FILE}\n");
            let tree = git
                .run_with(&["mktree"], &[], Some(entry.as_bytes()))
                .map_err(|error| error.message())?;
            self.tree.insert(tree).clone()
        };
        let mut args: Vec<String> = signer.map(Signer::config_args).unwrap_or_default();
        args.extend(["commit-tree".to_owned(), tree]);
        args.push(
            if signer.is_some() {
                "-S"
            } else {
                "--no-gpg-sign"
            }
            .to_owned(),
        );
        args.extend([
            "-m".to_owned(),
            format!(
                "lease {} epoch {} by {}",
                self.lease.op_id, self.lease.epoch, self.lease.holder
            ),
        ]);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        // Unsigned, the committer names the holder.
        let holder = self.lease.holder.as_str();
        let email = format!("{holder}@bay.invalid");
        let envs = [
            ("GIT_AUTHOR_NAME", holder),
            ("GIT_AUTHOR_EMAIL", email.as_str()),
            ("GIT_COMMITTER_NAME", holder),
            ("GIT_COMMITTER_EMAIL", email.as_str()),
        ];
        git.run_with(&args, &envs, None)
            .map_err(|error| error.message())
    }

    /// BACKLOG 431 (b): the search this holder's check was a step of ended, and its next beat
    /// names none.
    pub fn searched(&mut self) {
        if self.lease.bisect.take().is_some() {
            self.tree = None;
        }
    }

    /// G867: the release of this holder's own last beat, to ride the push that ends its visit:
    /// the lease that push expects, and the refspec that deletes it. None when this store's lease
    /// is not the one this holder last pushed: [`Self::release`] then judges it apart.
    #[must_use]
    pub fn riding_release(&self, git: &Git) -> Option<(String, String)> {
        let name = lease_ref(&self.lease.change);
        let seen = tip(git, &self.lease.change)?;
        (self.pushed.as_ref() == Some(&seen)).then(|| {
            (
                format!("--force-with-lease={name}:{seen}"),
                format!(":{name}"),
            )
        })
    }

    /// G867: the push that ended this holder's visit took its release
    /// ([`Self::riding_release`]), so this store's lease goes too, and the visit's end releases
    /// nothing more.
    pub fn released_riding(&mut self, git: &Git) {
        if let Some(pushed) = self.pushed.take() {
            let _ = git.run(&["update-ref", "-d", &lease_ref(&self.lease.change), &pushed]);
        }
        self.released = true;
        self.unlist();
    }

    /// Releases the lease as the holder's visit ends: its own last beat, or an older holder's
    /// lease this store holds, is deleted from the remote by compare-and-swap, and from this
    /// store. A later holder's lease is left alone.
    pub fn release(&mut self, repo: &Repo) {
        self.unlist();
        let git = &repo.git;
        let name = lease_ref(&self.lease.change);
        let Some(seen) = tip(git, &self.lease.change) else {
            return;
        };
        let own = self.pushed.take().is_some_and(|pushed| pushed == seen);
        if !own
            && read(git, &seen)
                .ok()
                .flatten()
                .is_none_or(|other| other.after(&self.lease))
        {
            return;
        }
        let _ = git.run(&[
            "push",
            "-q",
            &format!("--force-with-lease={name}:{seen}"),
            repo.remote(),
            &format!(":{name}"),
        ]);
        let _ = git.run(&["update-ref", "-d", &name, &seen]);
    }
}

/// G1029: a holding dropped on any path leaves [`HELD`].
impl Drop for Holding {
    fn drop(&mut self) {
        self.unlist();
    }
}

/// G1114 (a fleet finding, 2026-12-10: one remote listed 8 leases of changes that had landed 15
/// to 21 days before and whose chains had moved into their shards, each left by a holder whose
/// visit ended with no release): the leases `remote` lists, each with its target, of changes whose
/// chain it no longer lists, in the shards `me`, a runner's presence ref, owns
/// (`crate::compact::owned_by`), that the chain's shard keeps as ended and cut by retention, as
/// this store fetches the shards then. No claim of an ended change comes to delete one.
///
/// # Errors
///
/// The shards cannot be fetched, a git fault reading them, or a record that does not parse.
pub(crate) fn ended_leases(
    repo: &Repo,
    remote: &HashMap<String, String>,
    me: &str,
) -> Result<Vec<(String, String)>, String> {
    let git = &repo.git;
    let mut leases: Vec<(&str, &String)> = remote
        .iter()
        .filter_map(|(name, target)| {
            let change = name.strip_prefix(LEASE_PREFIX)?;
            (!remote.contains_key(&format!("{}{change}", crate::names::CHANGES)))
                .then_some((change, target))
        })
        .collect();
    if leases.is_empty() {
        return Ok(Vec::new());
    }
    let owned = crate::compact::owned_by(git, remote, me);
    leases.retain(|(change, _)| crate::compact::chain_owned(&owned, change));
    if leases.is_empty() {
        return Ok(Vec::new());
    }
    crate::compact::fetch(repo)?;
    leases.sort_unstable();
    let changes: Vec<&str> = leases.iter().map(|(change, _)| *change).collect();
    let records = crate::compact::kept_records(git, &changes)?;
    Ok(leases
        .into_iter()
        .zip(records)
        .filter_map(|((change, target), record)| {
            let record = record?;
            (record.id == change && crate::compact::moves(&record))
                .then(|| (lease_ref(change), target.clone()))
        })
        .collect())
}

/// G1114: releases each lease of `ended` ([`ended_leases`]) from the remote by compare-and-swap,
/// all in one push, and then from this store. Returns their names.
///
/// # Errors
///
/// The push was refused.
pub fn release_ended(repo: &Repo, ended: &[(String, String)]) -> Result<Vec<String>, String> {
    if ended.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["push".to_owned(), "-q".to_owned(), "--atomic".to_owned()];
    args.extend(
        ended
            .iter()
            .map(|(name, seen)| format!("--force-with-lease={name}:{seen}")),
    );
    args.push(repo.remote().to_owned());
    args.extend(ended.iter().map(|(name, _)| format!(":{name}")));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    repo.git.run(&args).map_err(|error| error.message())?;
    for (name, seen) in ended {
        let _ = repo.git.run(&["update-ref", "-d", name, seen]);
    }
    Ok(ended.iter().map(|(name, _)| name.clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::{Holding, Lease, Search};

    #[test]
    fn a_later_operation_or_epoch_is_a_later_holder() {
        let lease = Lease::new("c", "c.2", 3, "a");
        assert!(Lease::new("c", "c.2", 4, "b").after(&lease));
        assert!(Lease::new("c", "c.3", 1, "b").after(&lease));
        assert!(!Lease::new("c", "c.2", 3, "a").after(&lease));
        assert!(!Lease::new("c", "c.1", 9, "b").after(&lease));
        assert!(!Lease::new("c", "c.10", 1, "b").after(&Lease::new("c", "c.11", 1, "a")));
    }

    #[test]
    fn a_holder_names_its_batch_unless_the_record_would_be_too_long() {
        let mut holding = Holding::new(Lease::new("c", "c.1", 1, "a"));
        holding.checks(vec!["c.1".to_owned(), "d.1".to_owned()], None);
        assert_eq!(
            holding.lease.batch,
            Some(vec!["c.1".to_owned(), "d.1".to_owned()])
        );
        holding.checks((0..200).map(|n| format!("m{n:07}.1")).collect(), None);
        assert_eq!(holding.lease.batch, None);
    }

    /// BACKLOG 431 (b): a holder names the step of a red batch's search with its batch. A record
    /// too long for both keeps the batch and drops the step; one too long for the batch keeps the
    /// step. The search's end clears the step, and its next beat is due.
    #[test]
    fn a_holder_names_its_search_step_after_its_batch() {
        let step = Search {
            of: 6,
            prefix: 3,
            done: 1,
            left: 2,
        };
        let members =
            |count: usize| -> Vec<String> { (0..count).map(|n| format!("m{n:07}.1")).collect() };
        let mut holding = Holding::new(Lease::new("c", "c.1", 1, "a"));
        holding.checks(members(3), Some(step.clone()));
        assert_eq!(holding.lease.batch, Some(members(3)));
        assert_eq!(holding.lease.bisect, Some(step.clone()));
        let fits_alone = (1..200)
            .find(|&count| {
                let mut lease = Lease::new("c", "c.1", 1, "a");
                lease.batch = Some(members(count));
                lease.bisect = Some(step.clone());
                serde_json::to_string_pretty(&lease).unwrap().len() >= 1024
            })
            .unwrap();
        holding.checks(members(fits_alone), Some(step.clone()));
        assert_eq!(holding.lease.batch, Some(members(fits_alone)));
        assert_eq!(holding.lease.bisect, None);
        holding.checks(members(200), Some(step.clone()));
        assert_eq!(holding.lease.batch, None);
        assert_eq!(holding.lease.bisect, Some(step));
        holding.tree = Some("t1".to_owned());
        holding.searched();
        assert_eq!(
            (holding.lease.bisect.clone(), holding.tree.clone()),
            (None, None)
        );
    }

    #[test]
    fn a_beat_is_due_first_then_when_its_record_changes_or_its_interval_passes() {
        let mut holding = Holding::new(Lease::new("c", "c.1", 1, "a"));
        let hour = std::time::Duration::from_secs(3600);
        assert!(holding.due(hour));
        holding.tree = Some("t1".to_owned());
        holding.beaten = Some((std::time::Instant::now(), "t1".to_owned()));
        assert!(!holding.due(hour));
        assert!(holding.due(std::time::Duration::ZERO));
        holding.checks(vec!["c.1".to_owned(), "d.1".to_owned()], None);
        assert!(holding.due(hour));
    }

    /// G1024: a lease's process ended only when this kernel lists it no more, or this process
    /// exec'd over it; a live process, another machine's, or a name with no boot is not judged.
    #[test]
    fn a_process_ended_only_when_this_kernel_lists_it_no_more() {
        let proc = tempfile::tempdir().unwrap();
        std::fs::create_dir(proc.path().join("7")).unwrap();
        let ended = |other: &str, mine: &str| super::ended(other, mine, proc.path());
        assert!(
            ended("b/5.100", "b/9.200"),
            "a process the kernel lists no more"
        );
        assert!(ended("b/9.100", "b/9.200"), "this process before its exec");
        assert!(
            !ended("b/7.100", "b/9.200"),
            "a live process under the same name"
        );
        assert!(!ended("b/9.200", "b/9.200"), "this process");
        assert!(
            !ended("a/5.100", "b/9.200"),
            "another machine or an earlier boot"
        );
        assert!(!ended("5.100", "b/9.200"), "a name with no boot");
        assert!(!ended("b/5.100", "9.200"), "this process has no boot");
        assert!(!ended("b/x.100", "b/9.200"), "a name with no process id");
    }

    #[test]
    fn a_record_from_before_g845_reads_with_no_batch_and_writes_none() {
        let text = r#"{"schema":"bay.lease/1","change":"c","op_id":"c.1","epoch":1,"holder":"a"}"#;
        let lease: Lease = serde_json::from_str(text).unwrap();
        assert_eq!((lease.batch.clone(), lease.bisect.clone()), (None, None));
        let written = serde_json::to_string(&lease).unwrap();
        assert!(!written.contains("batch") && !written.contains("bisect"));
    }
}
