//! G1166: a peer origin. Two origins of one hosted remote, each on its own machine,
//! so the fleet still lands while one machine is down. One holds the authority at a time and
//! works as any origin does ([`super`]); the other copies it.
//!
//! The authority is an epoch: [`names::ORIGIN_EPOCH`] on the hosted remote, a commit whose message
//! names its number and the URL of the origin that holds it (that origin's `bay.originUrl`).
//! Only `bay host takeover` gives it to an origin, with a new number, by compare-and-swap on the
//! value it read, so two origins that take over at once cannot both hold it. The holder marks it
//! `alone` and clears that in place, by compare-and-swap with the same number (G1167b, [`sync`]).
//! An origin with a peer (`bay.peer`) reads the epoch every poll (`bay.pollS`):
//!
//! - The holder serves. It keeps its tail state at [`names::ORIGIN_TAILED`], so its peer knows
//!   what the hosted remote held of each ref. A holder whose last read of the epoch is older than
//!   the epoch's fence ([`FENCE_POLLS`] polls of the origin that took it) sends nothing to the
//!   hosted remote and takes no push (`ORIGIN_NOT_HOLDER`, G1167): it may no longer hold it.
//!   When the serve's last read is that old, its hook reads the epoch itself ([`judge`]).
//! - The follower takes no push (`ORIGIN_NOT_HOLDER`): a client then reads the epoch on the hosted
//!   remote and sends its calls to the holder (`crate::git`). It takes the holder's copy of each
//!   push the holder takes (G1167b, [`sync`]). It copies the holder's branches, bay's refs and
//!   notes, and that tail state itself for its first copy, once demoted, and under an epoch
//!   written before G1167b: whenever the holder's tail state or trunk moved, and every sweep
//!   (`bay.sweepS`).
//! - An origin whose machine started again since it last read the epoch takes no push
//!   (`ORIGIN_NOT_HOLDER`) until it reads it: on the hosted remote, else from its peer, whose own
//!   copy of the epoch is the one it last read only when nothing moved since.
//! - A holder that reads an epoch another origin holds follows from then on. Before its first
//!   copy it keeps each of its refs whose value the holder lacks at
//!   [`names::ORIGIN_KEPT`]`<epoch>/<name>`.
//!
//! `bay host takeover` makes an origin the holder ([`takeover`]). It refuses while the holder
//! answers (`PEER_ANSWERS`), and while its copy may lack a landing (`PEER_COPY_STALE`): it never
//! copied, or the epoch says its holder took one alone (G1167b), or, under an epoch written before
//! G1167b, the copy is older than `bay.lagRedS`; unless `--accept-loss` says to lose it. It moves
//! the epoch, waits out the old holder's fence and one poll more, so the old holder sends and takes
//! no more, takes from the hosted remote each of bay's refs the old holder sent after the copy
//! ([`reconcile`]), and tails from there. While it still takes no push, it moves its trunk to the
//! hosted remote's when that holds it (G1181, [`catch_up`]): the old holder's tail sent what it
//! took after the copy, so the first landing here goes on it and not beside it. Else its tail reads
//! the trunk as the old holder last said it sent it, so a hosted trunk past that goes through
//! [`super::intake`], as one another writer moved does.
//!
//! `bay host handover` hands the authority to the peer while both answer ([`handover()`]): the
//! holder admits no new push ([`admit`]), waits for each in flight, sends its peer every ref that
//! differs and names the epoch it hands ([`names::ORIGIN_HANDED`]), so the peer's takeover need not
//! wait for it to stop answering. A takeover in the holder before then takes main back.
//!
//! What the takeover can lose (red-team, 2026-12-13): what the old holder took and had not sent
//! when it stopped. It is in the old holder's kept refs once that machine is back. A holder copies
//! each landing to its peer before it takes it (G1167b, [`sync`]), so that is only what it took
//! alone, and the epoch says so. A holder its clients still reach while it
//! cannot read the epoch takes no push past its fence (G1167): its hook judges the fence when a
//! push starts and again when it ends, and the in-place landing before its ref transaction, so
//! it acks no landing after the takeover. A holder that still reaches the hosted remote while it
//! cannot read the epoch for longer than the fence sends at most the push it was in: its trunk
//! goes as a fast-forward only, so the new holder takes it through [`super::intake`], and a bay
//! ref it sends is a stray.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{
    ADVERTISE_OPTIONS, HEADS, LAG_RED_KEY, LARGE_FETCH_TIMEOUT, LOCAL, MODE_KEY, Mode, OWNED,
    POLL_KEY, SWEEP_KEY, TAIL_STATE, UPSTREAM_KEY, Update,
};
use crate::git::Git;
use crate::names;
use crate::result::{BayResult, Decision, GIT_CALL_TIMEOUT, GIT_NETWORK_TIMEOUT, Reason};

mod handover;
mod sync;

pub use handover::handover;
pub use sync::{send, take_copy};

/// The peer's URL, as this origin reaches it.
pub const PEER_KEY: &str = "bay.peer";
/// This origin's URL, as its clients and its peer reach it: its name in the epoch.
pub const SELF_KEY: &str = "bay.originUrl";
/// The epoch this origin last read, and on which boot of its machine ([`Stored`]).
const ROLE_FILE: &str = "bay/peer-role";
/// The number of the epoch whose takeover this origin finished.
const TAKEN_FILE: &str = "bay/peer-taken";
/// The number of the epoch that made this origin a follower, until its first copy.
const DEMOTED_FILE: &str = "bay/peer-demoted";
/// When (Unix seconds) the follower's copy last matched the holder.
const COPIED_FILE: &str = "bay/peer-copied";
/// G1167: when a read of the epoch last found this origin holding it ([`Read`]), for its hook.
const READ_FILE: &str = "bay/peer-read";
/// G1167b: the in-flight marks of the copies a holder's hooks send its peer, as
/// [`super::forward`]'s marks are of what it sends the hosted remote.
pub(super) const SENDING: &str = "bay/peer-sending";
/// G1167b: the holder of an epoch that says `alone` copies to its peer again ([`sync`]).
const RESUMING_FILE: &str = "bay/peer-resuming";
/// G1204: the number of the epoch this holder hands its peer ([`handover()`]): it admits no push.
const HANDING_FILE: &str = "bay/peer-handing";
/// G1204: the marks of the pushes the origin admitted ([`admit`]), each until the push ends.
pub(super) const ADMITTED: &str = "bay/peer-admitted";
/// The time since this machine started (Linux): a clock all its processes read alike.
const UPTIME: &str = "/proc/uptime";
/// How many polls a holder serves on after its last read of the epoch, and a takeover waits.
const FENCE_POLLS: u32 = 3;
/// How long a takeover waits for the holder to answer before it reads it as down.
const ANSWERS_WITHIN: Duration = Duration::from_secs(10);
/// G1311: the longest `why` an epoch's commit holds.
const WHY_CHARS: usize = 400;
/// The id of this boot of the machine.
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

/// An epoch: which origin holds the authority, read from its commit.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Epoch {
    pub number: u64,
    /// The holder's URL (its `bay.originUrl`).
    pub holder: String,
    /// The epoch's commit.
    pub oid: String,
    /// G1167: how long its holder takes pushes after a read of it, in seconds, written by the
    /// takeover that made it, so the next takeover waits it out; `None` on an older epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fence_s: Option<u64>,
    /// G1167b: its holder copies each landing to its peer before it takes it. Every takeover
    /// writes it; an older epoch's follower copies its holder each round instead.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sync: bool,
    /// G1167b: its holder took a landing its peer did not take, so the peer may lack it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alone: bool,
}

impl Epoch {
    /// The message of an epoch's commit. `alone` holds why its holder took a landing alone (empty:
    /// not known), `None` when it did not. G1311: the words are for a person, on one line and
    /// without what looks like a credential; bay reads none of them.
    fn message(
        number: u64,
        holder: &str,
        fence: Duration,
        sync: bool,
        alone: Option<&str>,
    ) -> String {
        let mut text = format!(
            "bay origin epoch {number}\n\nholder {holder}\nfence {}\n",
            fence.as_secs()
        );
        if sync {
            text.push_str("sync\n");
        }
        if let Some(why) = alone {
            text.push_str("alone\n");
            let why = crate::check::masked(why);
            let line = why.split_whitespace().collect::<Vec<_>>().join(" ");
            if !line.is_empty() {
                let line: String = line.chars().take(WHY_CHARS).collect();
                let _ = writeln!(text, "why {line}");
            }
        }
        text
    }

    /// The epoch whose commit `oid` reads as `text` (`git cat-file commit`); `None` for a
    /// commit that is no epoch.
    #[must_use]
    pub fn parse(oid: &str, text: &str) -> Option<Self> {
        let (_, message) = text.split_once("\n\n")?;
        let number = message
            .lines()
            .find_map(|line| line.strip_prefix("bay origin epoch "))?
            .trim()
            .parse()
            .ok()?;
        let holder = message
            .lines()
            .find_map(|line| line.strip_prefix("holder "))?
            .trim()
            .to_owned();
        let fence_s = message
            .lines()
            .find_map(|line| line.strip_prefix("fence "))
            .and_then(|seconds| seconds.trim().parse().ok());
        let says = |word: &str| message.lines().any(|line| line.trim() == word);
        (!holder.is_empty()).then(|| Self {
            number,
            holder,
            oid: oid.to_owned(),
            fence_s,
            sync: says("sync"),
            alone: says("alone"),
        })
    }
}

/// What an origin with a peer may do now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// No peer, or no epoch yet: the origin works alone.
    Alone,
    /// It holds the epoch.
    Holder(Epoch),
    /// Its peer holds the epoch.
    Follower(Epoch),
    /// The epoch names it, and the takeover that moved it here has not finished.
    Taking(Epoch),
    /// It has not read the epoch since its machine started.
    Unread,
}

impl Role {
    fn name(&self) -> &'static str {
        match self {
            Self::Alone => "alone",
            Self::Holder(_) => "holder",
            Self::Follower(_) => "follower",
            Self::Taking(_) => "taking",
            Self::Unread => "unread",
        }
    }

    fn epoch(&self) -> Option<&Epoch> {
        match self {
            Self::Holder(epoch) | Self::Follower(epoch) | Self::Taking(epoch) => Some(epoch),
            Self::Alone | Self::Unread => None,
        }
    }
}

/// [`ROLE_FILE`]: the epoch the origin last read (`None` while the hosted remote holds none),
/// and the boot it read it on.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Stored {
    epoch: Option<Epoch>,
    boot: String,
}

fn boot() -> String {
    if crate::version::TEST_HOOKS
        && let Ok(boot) = std::env::var("BAY_TEST_BOOT_ID")
    {
        return boot;
    }
    std::fs::read_to_string(BOOT_ID)
        .map(|boot| boot.trim().to_owned())
        .unwrap_or_default()
}

fn config(git: &Git, key: &str) -> Result<Option<String>, String> {
    Ok(git
        .config_get(key)
        .map_err(|error| error.message())?
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty()))
}

fn own_url(git: &Git) -> Result<String, String> {
    config(git, SELF_KEY)?.ok_or_else(|| {
        format!("{PEER_KEY} is set and {SELF_KEY} is not, so the origin cannot tell whether it holds the epoch")
    })
}

fn read_stored(dir: &Path) -> Option<Stored> {
    serde_json::from_str(&std::fs::read_to_string(dir.join(ROLE_FILE)).ok()?).ok()
}

fn write_file(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    let path = dir.join(name);
    // G1167b: hooks write these too, at once: each through a file of its own.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos());
    let writing = path.with_extension(format!("{}-{nanos}.new", std::process::id()));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(&writing, text)
        .and_then(|()| crate::durable::rename(&writing, &path))
        .map_err(|error| {
            let _ = std::fs::remove_file(&writing);
            format!("bay origin: cannot write {name}: {error}")
        })
}

fn write_stored(dir: &Path, stored: &Stored) -> Result<(), String> {
    let text = serde_json::to_string(stored).map_err(|error| error.to_string())?;
    write_file(dir, ROLE_FILE, &text)
}

fn taken(dir: &Path) -> Option<u64> {
    std::fs::read_to_string(dir.join(TAKEN_FILE))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The role `stored` gives the origin named `me`, which finished the takeover of epoch `taken`.
fn classify(stored: &Stored, me: &str, taken: Option<u64>) -> Role {
    match &stored.epoch {
        None => Role::Alone,
        Some(epoch) if epoch.holder != me => Role::Follower(epoch.clone()),
        Some(epoch) if taken == Some(epoch.number) => Role::Holder(epoch.clone()),
        Some(epoch) => Role::Taking(epoch.clone()),
    }
}

/// The role of the origin at `dir`, as it last read the epoch.
///
/// # Errors
///
/// Its config cannot be read, or it has a peer and no `bay.originUrl`.
pub fn role(git: &Git, dir: &Path) -> Result<Role, String> {
    if config(git, PEER_KEY)?.is_none() {
        return Ok(Role::Alone);
    }
    let me = own_url(git)?;
    match read_stored(dir) {
        Some(stored) if stored.boot == boot() => Ok(classify(&stored, &me, taken(dir))),
        _ => Ok(Role::Unread),
    }
}

/// The hook's judge: an origin that does not hold its peer's epoch takes no push.
///
/// # Errors
///
/// The refusal.
pub fn judge(git: &Git, dir: &Path) -> Result<(), String> {
    match role(git, dir)? {
        Role::Alone => Ok(()),
        Role::Holder(epoch) => confirm(git, dir, &epoch),
        Role::Follower(epoch) => Err(format!(
            "bay origin: {} {} holds epoch {}, so this origin takes no push",
            Reason::OriginNotHolder.code(),
            super::shown(&epoch.holder),
            epoch.number
        )),
        Role::Taking(epoch) => Err(format!(
            "bay origin: {} the takeover of epoch {} has not finished",
            Reason::OriginNotHolder.code(),
            epoch.number
        )),
        Role::Unread => Err(format!(
            "bay origin: {} the origin has not read which origin holds the authority since its machine started",
            Reason::OriginNotHolder.code()
        )),
    }
}

/// G1204: a push the origin admitted ([`admit`]); its mark goes when the push ends.
pub struct Admitted(Option<super::Mark>);

impl Admitted {
    /// Leaves the mark of a push the hook accepted to its `post-receive` ([`super::post_receive`]),
    /// which ends it once the push's refs moved.
    pub fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for Admitted {
    fn drop(&mut self) {
        if let Some(mark) = self.0.take() {
            mark.remove();
        }
    }
}

/// G1204: admits a push to the origin at `dir` (`input`: its `pre-receive` lines), from a client
/// or its own landing: the push's mark ([`ADMITTED`]) first, then the handover's state
/// ([`HANDING_FILE`]), so a handover that wrote its state waits for each push whose mark it
/// finds, and no push starts after it. `None` for an origin with no peer.
///
/// # Errors
///
/// The origin hands its epoch to its peer, or cannot write the mark.
pub fn admit(git: &Git, dir: &Path, input: &str) -> Result<Option<Admitted>, String> {
    if config(git, PEER_KEY)?.is_none() {
        return Ok(None);
    }
    let admitted = Admitted(Some(super::Mark::write(
        dir,
        ADMITTED,
        &super::updates(input),
    )?));
    if let Some(number) = handing(dir) {
        return Err(format!(
            "bay origin: {} this origin hands epoch {number} to its peer, so it takes no push",
            Reason::OriginNotHolder.code()
        ));
    }
    Ok(Some(admitted))
}

/// G1204: the number of the epoch this origin hands its peer, while it does.
fn handing(dir: &Path) -> Option<u64> {
    std::fs::read_to_string(dir.join(HANDING_FILE))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// G1167: how long a holder of `epoch` takes pushes after a read of it: the fence its takeover
/// wrote, else [`FENCE_POLLS`] of this origin's polls.
fn fence_of(git: &Git, epoch: &Epoch) -> Duration {
    epoch.fence_s.filter(|&seconds| seconds > 0).map_or_else(
        || super::seconds(git, POLL_KEY, 5) * FENCE_POLLS,
        Duration::from_secs,
    )
}

/// [`READ_FILE`]: the start of the last read of the epoch that found this origin holding it.
#[derive(serde::Serialize, serde::Deserialize)]
struct Read {
    epoch: u64,
    /// On [`clock_ms`], on the machine's boot `boot`.
    at_ms: u64,
    boot: String,
}

/// Milliseconds since this machine started ([`UPTIME`]), else on the wall clock.
fn clock_ms() -> u64 {
    std::fs::read_to_string(UPTIME)
        .ok()
        .and_then(|text| uptime_ms(&text))
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| {
                    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
                })
        })
}

/// The milliseconds of `/proc/uptime`'s first field, `<seconds>.<hundredths>`.
fn uptime_ms(text: &str) -> Option<u64> {
    let first = text.split_whitespace().next()?;
    let (seconds, part) = first.split_once('.').unwrap_or((first, ""));
    let seconds: u64 = seconds.parse().ok()?;
    let part: String = part.chars().chain("000".chars()).take(3).collect();
    let millis: u64 = part.parse().ok()?;
    seconds.checked_mul(1000)?.checked_add(millis)
}

fn millis(spent: Duration) -> u64 {
    u64::try_from(spent.as_millis()).unwrap_or(u64::MAX)
}

/// Records that a read of the epoch `number` that started at `at_ms` ([`clock_ms`]) found this
/// origin holding it. Hooks and the serve write it at once, each through a file of its own; one
/// not written only makes the next push read the epoch again.
fn write_read(dir: &Path, number: u64, at_ms: u64) {
    let read = Read {
        epoch: number,
        at_ms,
        boot: boot(),
    };
    let Ok(text) = serde_json::to_string(&read) else {
        return;
    };
    let path = dir.join(READ_FILE);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos());
    let writing = path.with_extension(format!("{}-{nanos}.new", std::process::id()));
    // A cache: its reader parses it whole, and a stamp from before a crash names another boot.
    if std::fs::write(&writing, text)
        .and_then(|()| crate::durable::rename_cache(&writing, &path))
        .is_err()
    {
        let _ = std::fs::remove_file(&writing);
    }
}

/// Whether a read of the epoch `number` that found this origin holding it started, on this boot,
/// within `fence` of now. A read stamped ahead of now is none.
fn read_within(dir: &Path, number: u64, fence: Duration) -> bool {
    let Some(read) = std::fs::read_to_string(dir.join(READ_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Read>(&text).ok())
    else {
        return false;
    };
    let now = clock_ms();
    read.epoch == number
        && read.boot == boot()
        && read.at_ms <= now
        && now - read.at_ms < millis(fence)
}

/// G1167: a holder takes a push only while a read of the epoch that found it holding it started
/// within the epoch's fence ([`fence_of`]), which a takeover waits out before its holder takes
/// one. When the serve's last such read is older, the judge reads the epoch itself.
///
/// # Errors
///
/// The refusal: the epoch moved, or could not be read.
fn confirm(git: &Git, dir: &Path, epoch: &Epoch) -> Result<(), String> {
    let fence = fence_of(git, epoch);
    if read_within(dir, epoch.number, fence) {
        return Ok(());
    }
    let started = clock_ms();
    let listed = config(git, UPSTREAM_KEY)
        .and_then(|url| url.ok_or_else(|| format!("{UPSTREAM_KEY} is not set")))
        .and_then(|url| listed_epoch(git, &url, ANSWERS_WITHIN));
    // G1167b: or a commit of the same epoch this origin's hook or serve moved it to since.
    let same = |oid: &str| {
        oid == epoch.oid
            || read_stored(dir)
                .and_then(|stored| stored.epoch)
                .is_some_and(|now| {
                    now.oid == oid && now.number == epoch.number && now.holder == epoch.holder
                })
    };
    match listed {
        Ok(Some(oid)) if same(&oid) => {
            write_read(dir, epoch.number, started);
            Ok(())
        }
        Ok(_) => Err(format!(
            "bay origin: {} the epoch on the hosted remote is no longer epoch {}, which this origin held, so it takes no push",
            Reason::OriginNotHolder.code(),
            epoch.number
        )),
        Err(why) => Err(format!(
            "bay origin: {} no read of the epoch in the last {} s found this origin holding it, so a takeover may have moved it and it takes no push: {why}",
            Reason::OriginNotHolder.code(),
            fence.as_secs()
        )),
    }
}

/// The epoch commit the hosted remote at `url` lists, read within `within`.
///
/// # Errors
///
/// The hosted remote did not answer.
fn listed_epoch(git: &Git, url: &str, within: Duration) -> Result<Option<String>, String> {
    let (code, out, err) = git
        .run_status_for(&["ls-remote", "--refs", url, names::ORIGIN_EPOCH], within)
        .map_err(|error| error.message())?;
    if code != 0 {
        return Err(format!(
            "the hosted remote did not list {}: {}",
            names::ORIGIN_EPOCH,
            err.trim()
        ));
    }
    Ok(out
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(_, name)| *name == names::ORIGIN_EPOCH)
        .map(|(oid, _)| oid.to_owned()))
}

/// The epoch the hosted remote at `url` holds; `known`, the one last read, is not fetched again.
///
/// # Errors
///
/// The hosted remote did not answer, or its epoch is no epoch.
fn read_epoch(git: &Git, url: &str, known: Option<&Epoch>) -> Result<Option<Epoch>, String> {
    let Some(oid) = listed_epoch(git, url, GIT_NETWORK_TIMEOUT)? else {
        return Ok(None);
    };
    if let Some(known) = known.filter(|known| known.oid == oid) {
        return Ok(Some(known.clone()));
    }
    super::fetch_by_id(git, url, &BTreeSet::from([oid.as_str()]))?;
    let text = git
        .run(&["cat-file", "commit", &oid])
        .map_err(|error| error.message())?;
    Epoch::parse(&oid, &text).map(Some).ok_or_else(|| {
        format!(
            "{} on the hosted remote is no epoch ({oid})",
            names::ORIGIN_EPOCH
        )
    })
}

/// Records `epoch`, just read, for the origin named `me`, whose record was `previous`. A
/// holder that reads another origin's epoch is marked to keep its own refs ([`DEMOTED_FILE`]).
fn settle(
    git: &Git,
    dir: &Path,
    me: &str,
    previous: Option<&Stored>,
    epoch: Option<Epoch>,
) -> Result<Stored, String> {
    let was_mine = previous
        .and_then(|stored| stored.epoch.as_ref())
        .is_some_and(|epoch| epoch.holder == me);
    if was_mine && let Some(theirs) = epoch.as_ref().filter(|epoch| epoch.holder != me) {
        write_file(dir, DEMOTED_FILE, &format!("{}\n", theirs.number))?;
        let _ = std::fs::remove_file(dir.join(RESUMING_FILE));
        // G1204: a handover ends once the peer holds main.
        let _ = std::fs::remove_file(dir.join(HANDING_FILE));
        let _ = git.run(&["update-ref", "-d", names::ORIGIN_HANDED]);
        crate::stderr_line!(
            "bay origin: {} holds epoch {} now, so this origin follows it",
            super::shown(&theirs.holder),
            theirs.number
        );
    }
    let next = Stored {
        epoch,
        boot: boot(),
    };
    if previous != Some(&next) {
        if let Some(epoch) = &next.epoch {
            git.run(&["update-ref", names::ORIGIN_EPOCH, &epoch.oid])
                .map_err(|error| error.message())?;
        }
        write_stored(dir, &next)?;
    }
    Ok(next)
}

/// G1166 (SHOULD 2): an origin whose machine started again and cannot read the hosted remote
/// resumes the role it last read when its peer holds the same epoch: then no takeover moved it
/// since. `None` while either cannot tell.
fn resume(git: &Git, dir: &Path, peer: &str, stored: Option<&Stored>) -> Option<Stored> {
    let stored = stored?;
    let (code, out, _) = git
        .run_status_for(
            &["ls-remote", "--refs", peer, names::ORIGIN_EPOCH],
            ANSWERS_WITHIN,
        )
        .ok()?;
    if code != 0 {
        return None;
    }
    let theirs = out.split_whitespace().next();
    if theirs != stored.epoch.as_ref().map(|epoch| epoch.oid.as_str()) {
        return None;
    }
    let resumed = Stored {
        epoch: stored.epoch.clone(),
        boot: boot(),
    };
    write_stored(dir, &resumed).ok()?;
    Some(resumed)
}

/// What a serve keeps of its peer across rounds.
#[derive(Default)]
pub struct Peering {
    /// When the epoch was last read.
    read: Option<Instant>,
    /// When a read last found this origin holding it.
    confirmed: Option<Instant>,
    /// Whether this round found the origin holding the epoch.
    holds: bool,
    /// The tail state last published at [`names::ORIGIN_TAILED`].
    published: Option<String>,
    /// When the follower last copied the holder, and the holder's tail state and trunk then.
    copied: Option<Instant>,
    seen: Option<String>,
    /// What the round last said, so a round that says the same is quiet.
    said: Option<String>,
    /// Whether the last read of the epoch failed, so a failure is said once.
    unread: bool,
    /// G1167b: whether this serve made the store take push options, which a holder's copy sends.
    advertised: bool,
    /// G1167b: when the holder last compared its peer with itself, and last asked it whether it
    /// answers; the tail state it last sent it; what it last said of the copy.
    repaired: Option<Instant>,
    probed: Option<Instant>,
    tail_sent: Option<String>,
    copy_said: Option<String>,
    /// While it copies again: the copies in flight it waits for, by mark, of the epoch.
    waiting: Option<(u64, BTreeSet<String>)>,
}

impl Peering {
    /// The holder publishes its tail state when it changed, for its peer to copy.
    ///
    /// # Errors
    ///
    /// The state could not be read or written into the store.
    pub(super) fn publish(&mut self, git: &Git, dir: &Path) -> Result<(), String> {
        if !self.holds {
            return Ok(());
        }
        let text = std::fs::read_to_string(dir.join(TAIL_STATE))
            .map_err(|error| format!("bay origin: cannot read the tail state: {error}"))?;
        if self.published.as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        let blob = git
            .run_with(
                &["hash-object", "-w", "--stdin"],
                &[],
                Some(text.as_bytes()),
            )
            .map_err(|error| error.message())?;
        let entry = format!("100644 blob {}\tstate\n", blob.trim());
        let tree = git
            .run_with(&["mktree"], &[], Some(entry.as_bytes()))
            .map_err(|error| error.message())?;
        let commit = super::commit_of(
            git,
            tree.trim(),
            &[],
            "bay origin tail state",
            super::ORIGIN_WHO,
        )?;
        git.run(&["update-ref", names::ORIGIN_TAILED, &commit])
            .map_err(|error| error.message())?;
        self.published = Some(text);
        Ok(())
    }

    /// What a round that stops says: `None` when it said the same last round.
    fn say(&mut self, detail: Value, once: bool) -> Option<Value> {
        let text = detail.to_string();
        if !once && self.said.as_deref() == Some(text.as_str()) {
            return None;
        }
        self.said = Some(text);
        Some(detail)
    }
}

/// What a serve round does after its peer step.
pub(super) enum Turn {
    /// It serves: the origin has no peer, or holds the epoch. A pass of `--once` says its role.
    Serve(Option<Value>),
    /// It ends the round there, with what to say of it (`None`: the same as the last round).
    Stop(Option<Value>),
}

/// One round's peer step, first in each serve round.
///
/// # Errors
///
/// The epoch's record could not be written, or the follower's copy failed.
pub(super) fn round(
    git: &Git,
    dir: &Path,
    url: &str,
    peering: &mut Peering,
    once: bool,
) -> Result<Turn, String> {
    let Some(peer) = config(git, PEER_KEY)? else {
        peering.holds = false;
        return Ok(Turn::Serve(None));
    };
    let me = own_url(git)?;
    if !peering.advertised {
        // G1167b: a holder's copy says its epoch in a push option (`sync::take_copy`).
        git.run(&["config", ADVERTISE_OPTIONS, "true"])
            .map_err(|error| error.message())?;
        peering.advertised = true;
    }
    let every = super::seconds(git, POLL_KEY, 5);
    let now = Instant::now();
    let mut stored = read_stored(dir);
    let fresh = stored.as_ref().is_some_and(|stored| stored.boot == boot());
    let polled = once
        || !fresh
        || peering
            .read
            .is_none_or(|at| now.duration_since(at) >= every);
    if polled {
        peering.read = Some(now);
        let started = clock_ms();
        let known = stored.as_ref().and_then(|stored| stored.epoch.as_ref());
        match read_epoch(git, url, known) {
            Ok(epoch) => {
                if peering.unread {
                    crate::stderr_line!("bay origin: the epoch is read again");
                }
                peering.unread = false;
                let mine = epoch
                    .as_ref()
                    .filter(|epoch| epoch.holder == me)
                    .map(|epoch| epoch.number);
                if mine.is_some() {
                    peering.confirmed = Some(now);
                }
                stored = Some(settle(git, dir, &me, stored.as_ref(), epoch)?);
                // G1167: the hook takes pushes for the epoch's fence from the start of this read.
                if let Some(number) = mine {
                    write_read(dir, number, started);
                }
            }
            Err(why) => {
                if !peering.unread {
                    crate::stderr_line!("bay origin: the epoch was not read: {why}");
                }
                peering.unread = true;
                if !fresh {
                    let Some(resumed) = resume(git, dir, &peer, stored.as_ref()) else {
                        peering.holds = false;
                        let detail = json!({"role": "unread", "why": why});
                        return Ok(Turn::Stop(peering.say(detail, once)));
                    };
                    stored = Some(resumed);
                }
            }
        }
    }
    let Some(stored) = stored else {
        peering.holds = false;
        return Ok(Turn::Stop(peering.say(json!({"role": "unread"}), once)));
    };
    let role = classify(&stored, &me, taken(dir));
    peering.holds = matches!(role, Role::Holder(_));
    match role {
        Role::Alone => Ok(Turn::Serve(None)),
        Role::Holder(epoch) => {
            let fence = fence_of(git, &epoch);
            if peering
                .confirmed
                .is_some_and(|at| now.duration_since(at) < fence)
            {
                peering.said = None;
                // G1167b: the holder brings its peer level with it, and says whether it is.
                let copy = epoch
                    .sync
                    .then(|| sync::tend(git, dir, &peer, &epoch, peering, once));
                let said = once.then(|| {
                    let mut said = json!({"role": "holder", "epoch": epoch.number});
                    if let Some(copy) = copy {
                        said["copy"] = copy;
                    }
                    said
                });
                return Ok(Turn::Serve(said));
            }
            let detail = json!({"role": "holder", "epoch": epoch.number, "sends": false,
                "why": format!("the epoch was not read for {} s, so the holder sends nothing to the hosted remote", fence.as_secs())});
            Ok(Turn::Stop(peering.say(detail, once)))
        }
        Role::Follower(_) if !polled => Ok(Turn::Stop(None)),
        Role::Follower(epoch) => follow(git, dir, &peer, &epoch, peering, once).map(Turn::Stop),
        Role::Taking(epoch) => {
            let detail = json!({"role": "taking", "epoch": epoch.number,
                "why": "the takeover that moved the epoch here has not finished: run bay host takeover again"});
            Ok(Turn::Stop(peering.say(detail, once)))
        }
        Role::Unread => Ok(Turn::Stop(peering.say(json!({"role": "unread"}), once))),
    }
}

/// The holder's tail state and trunk as the peer at `peer` lists them now.
fn peer_tips(git: &Git, peer: &str, trunk: &str) -> Result<String, String> {
    let (code, out, err) = git
        .run_status_for(
            &["ls-remote", "--refs", peer, names::ORIGIN_TAILED, trunk],
            GIT_NETWORK_TIMEOUT,
        )
        .map_err(|error| error.message())?;
    if code != 0 {
        return Err(format!("the peer did not answer: {}", err.trim()));
    }
    Ok(out)
}

/// The follower's round: it copies the holder when the holder's tail state or trunk moved, or a
/// sweep is due.
fn follow(
    git: &Git,
    dir: &Path,
    peer: &str,
    epoch: &Epoch,
    peering: &mut Peering,
    once: bool,
) -> Result<Option<Value>, String> {
    let now = Instant::now();
    let sweep = super::seconds(git, SWEEP_KEY, 60);
    let demoted = std::fs::read_to_string(dir.join(DEMOTED_FILE)).ok();
    let first = !dir.join(COPIED_FILE).exists();
    let trunk = super::trunk_ref(git);
    let mut detail = json!({"role": "follower", "epoch": epoch.number,
        "holder": super::shown(&epoch.holder)});
    if epoch.sync && !first && demoted.is_none() {
        // G1167b: the holder copies each landing here before it takes it, so the copy matches it
        // while its epoch does not say it took one alone.
        if !epoch.alone {
            write_file(dir, COPIED_FILE, &format!("{}\n", super::unix_now()))?;
        }
        detail["synced"] = json!(!epoch.alone);
        return Ok(peering.say(detail, once));
    }
    let tips = match peer_tips(git, peer, &trunk) {
        Ok(tips) => tips,
        Err(why) => {
            detail["copied"] = json!(false);
            detail["why"] = json!(why);
            return Ok(peering.say(detail, once));
        }
    };
    let due = once
        || first
        || demoted.is_some()
        || peering.seen.as_deref() != Some(tips.as_str())
        || peering
            .copied
            .is_none_or(|at| now.duration_since(at) >= sweep);
    let mut kept = 0;
    if due {
        let scope = [HEADS, names::BAY, names::NOTES];
        let before = demoted
            .as_ref()
            .map(|_| super::held(git, &scope))
            .transpose()?;
        copy(git, peer, first || demoted.is_some())?;
        if let (Some(number), Some(before)) = (demoted.as_deref().map(str::trim), before) {
            kept = keep_own(git, number, &before)?;
        }
        peering.copied = Some(now);
        peering.seen = Some(tips);
        if demoted.is_some() {
            let _ = std::fs::remove_file(dir.join(DEMOTED_FILE));
        }
    }
    // The copy matches the holder: it was made now, or the holder moved nothing since.
    write_file(dir, COPIED_FILE, &format!("{}\n", super::unix_now()))?;
    if kept > 0 {
        detail["kept"] = json!(kept);
    }
    if once {
        detail["copied"] = json!(due);
    }
    Ok(peering.say(detail, once))
}

/// The prefix of a ref's name up to its last `/`.
fn folder(name: &str) -> &str {
    name.rfind('/').map_or(name, |at| &name[..=at])
}

/// Copies the holder at `peer` into this origin, all or none: its branches, bay's refs and
/// notes, and its tail state. `large` gives a first copy the bound of a large fetch.
///
/// # Errors
///
/// The peer did not send them.
fn copy(git: &Git, peer: &str, large: bool) -> Result<(), String> {
    let same = |prefix: &str| format!("+{prefix}*:{prefix}*");
    let tailed = format!(
        "+{}*:{}*",
        folder(names::ORIGIN_TAILED),
        folder(names::ORIGIN_PEER_TAILED)
    );
    let specs = [same(HEADS), same(names::BAY), same(names::NOTES), tailed];
    let mut args = vec![
        "fetch",
        "--atomic",
        "--prune",
        "--no-tags",
        "--no-write-fetch-head",
        peer,
    ];
    args.extend(specs.iter().map(String::as_str));
    let bound = if large {
        LARGE_FETCH_TIMEOUT
    } else {
        GIT_NETWORK_TIMEOUT
    };
    let (code, out, err) = git
        .run_status_for(&args, bound)
        .map_err(|error| error.message())?;
    if code != 0 {
        return Err(format!(
            "bay origin: the copy of the peer failed: {}",
            if err.trim().is_empty() { out } else { err }.trim()
        ));
    }
    Ok(())
}

/// After the first copy of a demoted origin: keeps each value of its own refs from `before` the
/// copy that the holder's value does not descend from, or that the holder lacks, at
/// [`names::ORIGIN_KEPT`]`<number>/<name>`. How many it kept.
///
/// # Errors
///
/// The refs could not be read or written.
fn keep_own(git: &Git, number: &str, before: &BTreeMap<String, String>) -> Result<usize, String> {
    let after = super::held(git, &[HEADS, names::BAY, names::NOTES])?;
    let mut input = String::new();
    let mut kept = 0;
    for (name, old) in before {
        // G1178: a runner's presence holds only its last pass: an older one is not kept.
        if LOCAL.iter().any(|prefix| name.starts_with(prefix)) || super::current(name) {
            continue;
        }
        if let Some(new) = after.get(name)
            && (new == old || git.is_ancestor(old, new).unwrap_or(false))
        {
            continue;
        }
        let _ = writeln!(input, "update {}{number}/{name} {old}", names::ORIGIN_KEPT);
        kept += 1;
    }
    if kept > 0 {
        git.run_bytes_for(
            &["update-ref", "--stdin"],
            &[],
            Some(input.as_bytes()),
            GIT_CALL_TIMEOUT,
        )
        .map_err(|error| error.message())?;
        crate::stderr_line!(
            "bay origin: kept {kept} refs the holder lacks under {}{number}/",
            names::ORIGIN_KEPT
        );
    }
    Ok(kept)
}

/// The holder's tail state as this origin last copied it; `None` before a copy holds one.
fn copied_state(git: &Git) -> Option<BTreeMap<String, String>> {
    let text = git
        .run(&[
            "cat-file",
            "blob",
            &format!("{}:state", names::ORIGIN_PEER_TAILED),
        ])
        .ok()?;
    Some(super::parse_state(&text))
}

/// How many seconds ago the follower's copy last matched the holder; `None` before one.
#[must_use]
pub fn copied_ago(dir: &Path) -> Option<u64> {
    let at: u64 = std::fs::read_to_string(dir.join(COPIED_FILE))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(super::unix_now().saturating_sub(at))
}

/// Whether the origin at `url` answers a listing of `trunk` within [`ANSWERS_WITHIN`].
fn answers(git: &Git, url: &str, trunk: &str) -> bool {
    git.run_status_for(&["ls-remote", "--refs", url, trunk], ANSWERS_WITHIN)
        .is_ok_and(|(code, _, _)| code == 0)
}

/// G1166: why a takeover from the holder `held` of the origin at `path` is refused, if it is: the
/// holder answers, and (G1204) hands no epoch or another one; or this origin's copy of it may lack
/// a landing and the loss is not accepted. The refusal takes `detail`.
fn refusal(
    git: &Git,
    path: &Path,
    held: &Epoch,
    trunk: &str,
    accept_loss: bool,
    detail: &mut Value,
) -> Option<BayResult> {
    detail["from"] = json!({"epoch": held.number, "holder": super::shown(&held.holder)});
    match heard(git, &held.holder, trunk) {
        Heard::Silent => {}
        // G1204: a holder that hands this epoch admits no push, and sent all it holds.
        Heard::Handed(oid) if oid == held.oid => {
            detail["handed"] = json!(true);
            return None;
        }
        Heard::Handed(_) | Heard::Answers => {
            return Some(
                BayResult::refused(Decision::Blocked, Reason::PeerAnswers)
                    .with_detail(std::mem::take(detail)),
            );
        }
    }
    let red = super::seconds(git, LAG_RED_KEY, 900).as_secs();
    let ago = copied_ago(path);
    // G1167b: a holder that copies each landing here lost none unless it says it took one alone;
    // an older epoch's copy is as new as its last round.
    let stale = if held.sync {
        held.alone || ago.is_none()
    } else {
        ago.is_none_or(|ago| ago > red)
    };
    if accept_loss || !stale {
        return None;
    }
    detail["copied_s_ago"] = json!(ago);
    if held.sync {
        detail["alone"] = json!(held.alone);
    } else {
        detail["bound_s"] = json!(red);
    }
    Some(
        BayResult::refused(Decision::Blocked, Reason::PeerCopyStale)
            .with_detail(std::mem::take(detail)),
    )
}

/// `bay host takeover <path>`: makes the origin at `path` hold the authority (module docs).
#[must_use]
pub fn takeover(path: &Path, accept_loss: bool) -> BayResult {
    run_takeover(path, accept_loss).unwrap_or_else(BayResult::failed)
}

/// Moves the epoch on the hosted remote `url` from `other` (none: there is no epoch yet) to this
/// origin, `me`, by compare-and-swap, and stores it. The new epoch says `alone` when `alone`.
fn move_epoch(
    git: &Git,
    path: &Path,
    url: &str,
    me: &str,
    stored: Option<&Stored>,
    other: Option<&Epoch>,
    alone: bool,
) -> Result<Epoch, String> {
    let number = other.map_or(1, |held| held.number + 1);
    let parents: Vec<&str> = other.iter().map(|held| held.oid.as_str()).collect();
    let fence = super::seconds(git, POLL_KEY, 5) * FENCE_POLLS;
    let message = Epoch::message(number, me, fence, true, alone.then_some(""));
    let commit = super::mark_commit(git, &parents, &message)?;
    let update = Update {
        name: names::ORIGIN_EPOCH.to_owned(),
        old: other.map(|held| held.oid.clone()).unwrap_or_default(),
        new: commit.clone(),
    };
    let pushed = super::push(git, url, &[update], false, GIT_NETWORK_TIMEOUT)?;
    if !pushed.rejected.is_empty() {
        return Err(format!(
            "another origin moved the epoch first: {}",
            pushed.refusals()
        ));
    }
    let epoch = Epoch {
        number,
        holder: me.to_owned(),
        oid: commit,
        fence_s: Some(fence.as_secs()),
        sync: true,
        alone,
    };
    settle(git, path, me, stored, Some(epoch.clone()))?;
    Ok(epoch)
}

/// G1204: a takeover in a holder that hands its epoch to its peer takes main back. It moves the
/// epoch to a new number by compare-and-swap, so a takeover the peer started on the one it handed
/// fails, and only then admits pushes again.
fn keep(
    git: &Git,
    path: &Path,
    url: &str,
    me: &str,
    stored: Option<&Stored>,
    epoch: &Epoch,
    mut detail: Value,
) -> Result<BayResult, String> {
    let kept = move_epoch(git, path, url, me, stored, Some(epoch), epoch.alone)?;
    let _ = git.run(&["update-ref", "-d", names::ORIGIN_HANDED]);
    write_file(path, TAKEN_FILE, &format!("{}\n", kept.number))?;
    let _ = std::fs::remove_file(path.join(HANDING_FILE));
    detail["epoch"] = json!(kept.number);
    detail["kept_from"] = json!(epoch.number);
    Ok(BayResult::ok(detail))
}

/// G1204: what the holder's URL answered a takeover.
enum Heard {
    /// Nothing within [`ANSWERS_WITHIN`].
    Silent,
    /// Its trunk.
    Answers,
    /// Its trunk, and the epoch it hands its peer ([`names::ORIGIN_HANDED`]).
    Handed(String),
}

/// G1204: what the origin at `url` answers when asked for its `trunk` and the epoch it hands.
fn heard(git: &Git, url: &str, trunk: &str) -> Heard {
    let listed = git.run_status_for(
        &["ls-remote", "--refs", url, trunk, names::ORIGIN_HANDED],
        ANSWERS_WITHIN,
    );
    let Ok((0, out, _)) = listed else {
        return Heard::Silent;
    };
    out.lines()
        .find_map(|line| {
            let (oid, name) = line.split_once('\t')?;
            (name == names::ORIGIN_HANDED).then(|| Heard::Handed(oid.to_owned()))
        })
        .unwrap_or(Heard::Answers)
}

fn run_takeover(path: &Path, accept_loss: bool) -> Result<BayResult, String> {
    let git = Git::new(path);
    let upstream = super::upstream(&git, path)?.ok_or_else(|| {
        format!(
            "{} has no {UPSTREAM_KEY}: it is a host, not an origin",
            path.display()
        )
    })?;
    if upstream.configured == Mode::Through {
        return Err(format!(
            "{MODE_KEY} is through: the hosted remote is the authority, so no origin takes it over"
        ));
    }
    if config(&git, PEER_KEY)?.is_none() {
        return Err(format!(
            "{PEER_KEY} is not set: an origin with no peer holds the authority alone"
        ));
    }
    let me = own_url(&git)?;
    let url = upstream.url.clone();
    let trunk = super::trunk_ref(&git);
    let stored = read_stored(path);
    let known = stored.as_ref().and_then(|stored| stored.epoch.as_ref());
    let epoch = read_epoch(&git, &url, known)
        .map_err(|why| format!("the takeover reads the epoch on the hosted remote first: {why}"))?;
    let mut detail = json!({"origin": path.display().to_string(), "holder": super::shown(&me)});
    let before = epoch.clone().filter(|epoch| epoch.holder != me);
    let taking = match epoch {
        Some(epoch) if epoch.holder == me => {
            if taken(path) == Some(epoch.number) {
                if handing(path).is_some() {
                    return keep(&git, path, &url, &me, stored.as_ref(), &epoch, detail);
                }
                settle(&git, path, &me, stored.as_ref(), Some(epoch.clone()))?;
                detail["epoch"] = json!(epoch.number);
                detail["already"] = json!(true);
                return Ok(BayResult::ok(detail));
            }
            epoch
        }
        other => {
            if let Some(held) = &other
                && let Some(refused) = refusal(&git, path, held, &trunk, accept_loss, &mut detail)
            {
                return Ok(refused);
            }
            move_epoch(
                &git,
                path,
                &url,
                &me,
                stored.as_ref(),
                other.as_ref(),
                false,
            )?
        }
    };
    detail["epoch"] = json!(taking.number);
    // A takeover that stopped after it moved the epoch reads the holder it moved it from.
    let before = before.or_else(|| parent_epoch(&git, &taking).filter(|held| held.holder != me));
    let mut caught_up = false;
    if let Some(held) = &before {
        // G1167: the old holder's last read of its own epoch started before this one moved it, so
        // past its fence it sends and takes nothing; one poll more covers a push it judged just
        // before then and had not yet taken.
        let fence = fence_of(&git, held) + super::seconds(&git, POLL_KEY, 5);
        std::thread::sleep(fence);
        detail["fenced_s"] = json!(fence.as_secs());
        detail["reconciled"] = reconcile(&git, &url, taking.number)?;
        let (moved, row) = catch_up(&git, &url, &trunk)?;
        caught_up = moved;
        detail["caught_up"] = row;
        detail["from"] = json!({"epoch": held.number, "holder": super::shown(&held.holder)});
    }
    // An origin that took the epoch from no holder and already works in its mode keeps its tail
    // state; one that followed tails from what the hosted remote holds now.
    if before.is_some() || upstream.mode != upstream.configured {
        super::enter_tail(&git, path, &url)?;
        if upstream.configured.mirrors() {
            super::enter_mirror(&git, path, &url, &trunk)?;
            // The trunk the old holder last said it sent: the tail reads a hosted trunk past it as
            // one another writer moved, and takes it in as G1099 does, or leaves it a STRAY. A
            // trunk caught up holds the hosted one, which the tail state holds now (G1181).
            if !caught_up
                && let Some(sent) = copied_state(&git).and_then(|sent| sent.get(&trunk).cloned())
            {
                let state = path.join(TAIL_STATE);
                let mut tailed = super::read_state(&state).unwrap_or_default();
                tailed.insert(trunk.clone(), sent);
                super::write_state(&state, &tailed)?;
            }
        }
        // G1192: the old holder waited out the quiet time when the hosted remote says `trunk`.
        if upstream.configured == Mode::Trunk {
            detail["trunk"] = json!(super::trunk::resume(&git, path, &url));
        }
    }
    write_file(path, TAKEN_FILE, &format!("{}\n", taking.number))?;
    let _ = std::fs::remove_file(path.join(COPIED_FILE));
    Ok(BayResult::ok(detail))
}

/// G1181 (red-team): moves this origin's trunk to the hosted remote's at `url` when
/// that holds it, by compare-and-swap. The old holder's tail sent the hosted remote what it took
/// after this origin's last copy, a landing it took alone among it. The takeover runs this while
/// the origin takes no push, so its first landing goes on that. A hosted trunk that does not hold
/// this origin's is left to the tail ([`super::intake`]), and so is a trunk a write moved first.
/// Whether it moved the trunk, and the row that says what it found.
///
/// # Errors
///
/// The hosted remote did not answer or send its trunk, or git could not read or move the trunk.
fn catch_up(git: &Git, url: &str, trunk: &str) -> Result<(bool, Value), String> {
    let Some(there) = super::listing(git, url, true)?.remove(trunk) else {
        return Ok((false, json!({"left": "the hosted remote has no trunk"})));
    };
    let Some(mine) = git.ref_target(trunk).map_err(|error| error.message())? else {
        return Ok((false, json!({"left": "this origin has no trunk"})));
    };
    if there == mine {
        return Ok((false, json!({"left": "the same"})));
    }
    super::fetch_by_id(git, url, &BTreeSet::from([there.as_str()]))?;
    if !git.is_ancestor(&mine, &there)? {
        let left = if git.is_ancestor(&there, &mine)? {
            "the hosted trunk is behind this origin's"
        } else {
            "the hosted trunk does not hold this origin's"
        };
        return Ok((false, json!({"left": left, "hosted": there})));
    }
    let (code, _, err) = git
        .run_status(&["update-ref", trunk, &there, &mine])
        .map_err(|error| error.message())?;
    if code != 0 {
        let now = git.ref_target(trunk).map_err(|error| error.message())?;
        if now.as_deref() == Some(mine.as_str()) {
            return Err(format!("the takeover did not move {trunk}: {err}"));
        }
        return Ok((
            false,
            json!({"left": "a write moved the trunk first", "hosted": there}),
        ));
    }
    Ok((true, json!({"from": mine, "to": there})))
}

/// The epoch before `epoch`, its commit's parent.
fn parent_epoch(git: &Git, epoch: &Epoch) -> Option<Epoch> {
    let parent = git
        .run(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{}^", epoch.oid),
        ])
        .ok()?;
    let parent = parent.trim();
    let text = git.run(&["cat-file", "commit", parent]).ok()?;
    Epoch::parse(parent, &text)
}

/// After a takeover moved the epoch here: takes from the hosted remote at `url` each of bay's
/// tailed refs whose value there is not the one the old holder's tail state held when this
/// origin last copied it: the old holder sent it after the copy. A value of this origin's that
/// descends from the hosted one stands, since it is newer; any other this origin held is kept
/// at [`names::ORIGIN_KEPT`]`<number>/<name>`. Branches are left to the tail ([`super::intake`]),
/// and so (G1178) is a runner's presence, which its next pass writes here.
///
/// # Errors
///
/// The hosted remote did not answer or send the values, or the refs could not be written.
fn reconcile(git: &Git, url: &str, number: u64) -> Result<Value, String> {
    let hosted = super::listing(git, url, false)?;
    let sent = copied_state(git);
    let local = super::held(git, &OWNED)?;
    let tracked =
        |name: &str| super::tailed(name) && !name.starts_with(HEADS) && !super::current(name);
    let names: BTreeSet<&String> = hosted
        .keys()
        .chain(local.keys())
        .filter(|name| tracked(name))
        .collect();
    let changed: Vec<(&String, Option<&String>, Option<&String>)> = names
        .into_iter()
        .map(|name| (name, hosted.get(name), local.get(name)))
        .filter(|(_, there, here)| there != here)
        .filter(|(name, there, _)| {
            sent.as_ref()
                .is_none_or(|sent| sent.get(name.as_str()) != *there)
        })
        .collect();
    let wanted: BTreeSet<&str> = changed
        .iter()
        .filter_map(|(_, there, _)| there.map(String::as_str))
        .collect();
    super::fetch_by_id(git, url, &wanted)?;
    let descends = |old: &str, new: &str| git.is_ancestor(old, new).unwrap_or(false);
    let mut input = String::new();
    let (mut adopted, mut kept, mut newer) = (0, 0, 0);
    for (name, there, here) in changed {
        if let (Some(there), Some(here)) = (there, here)
            && descends(there, here)
        {
            newer += 1;
            continue;
        }
        if let Some(here) = here
            && there.is_none_or(|there| !descends(here, there))
        {
            let _ = writeln!(input, "update {}{number}/{name} {here}", names::ORIGIN_KEPT);
            kept += 1;
        }
        match (there, here) {
            (Some(there), Some(here)) => {
                let _ = writeln!(input, "update {name} {there} {here}");
            }
            (Some(there), None) => {
                let _ = writeln!(input, "create {name} {there}");
            }
            (None, Some(here)) => {
                let _ = writeln!(input, "delete {name} {here}");
            }
            (None, None) => {}
        }
        adopted += 1;
    }
    if !input.is_empty() {
        git.run_bytes_for(
            &["update-ref", "--stdin"],
            &[],
            Some(input.as_bytes()),
            GIT_CALL_TIMEOUT,
        )
        .map_err(|error| error.message())?;
    }
    Ok(json!({"adopted": adopted, "kept": kept, "newer": newer,
        "tail_state_copied": sent.is_some()}))
}

/// G1166: the peer's part of `bay doctor` on an origin.
pub struct Doctor {
    pub row: Value,
    /// Why the follower's copy may lack what its holder took: there is none, it is older than
    /// `bay.lagRedS` under an epoch written before G1167b, or (G1167b) the holder took a landing
    /// alone.
    pub stale: Option<&'static str>,
    /// The origin takes no push until it reads the epoch, or until its takeover finishes; or
    /// (G1167b) it holds the epoch and takes landings its peer lacks; or (G1181) it holds the
    /// epoch and no comparison sent its peer all for three sweeps (`bay.sweepS`).
    pub degraded: bool,
    /// The origin follows its peer.
    pub follows: bool,
}

/// [`Doctor`] of the origin at `dir`; `None` for one with no peer.
#[must_use]
pub fn doctor(git: &Git, dir: &Path) -> Option<Doctor> {
    let peer = config(git, PEER_KEY).ok().flatten()?;
    let role = match role(git, dir) {
        Ok(role) => role,
        Err(why) => {
            return Some(Doctor {
                row: json!({"peer": super::shown(&peer), "role": "unknown", "why": why}),
                stale: None,
                degraded: true,
                follows: false,
            });
        }
    };
    let mut row = json!({"peer": super::shown(&peer), "role": role.name()});
    if let Some(epoch) = role.epoch() {
        row["epoch"] = json!(epoch.number);
        row["holder"] = json!(super::shown(&epoch.holder));
    }
    // G1204: a holder that hands main to its peer admits no push until the peer takes it.
    let handed = handing(dir);
    if let Some(number) = handed {
        row["handing"] = json!(number);
    }
    let follows = matches!(role, Role::Follower(_));
    let alone = role.epoch().is_some_and(|epoch| epoch.sync && epoch.alone);
    let red = super::seconds(git, LAG_RED_KEY, 900).as_secs();
    let mut stale = None;
    if alone {
        row["alone"] = json!(true);
        // G1385 (seen 2026-12-29: a peer took no copy for two and a half days, and its holder was
        // only degraded): the epoch's commit says since when.
        let since = role.epoch().and_then(|epoch| {
            let text = git.run(&["show", "-s", "--format=%ct", &epoch.oid]).ok()?;
            text.trim().parse::<u64>().ok()
        });
        let alone_s = since.map(|at| super::unix_now().saturating_sub(at));
        row["alone_s"] = json!(alone_s);
        if matches!(role, Role::Holder(_)) && alone_s.is_some_and(|for_s| for_s > red) {
            stale = Some("the peer has taken no copy for longer than bay.lagRedS");
        }
    }
    // G1181: a holder whose peer may lack what it holds, though no landing went alone, says so.
    let mut diverged = false;
    if let Role::Holder(epoch) = &role
        && epoch.sync
        && !epoch.alone
    {
        let sweep_s = super::seconds(git, SWEEP_KEY, 60).as_secs();
        if let Some((compared, late)) =
            sync::compared(dir, epoch.number, super::unix_now(), sweep_s)
            && let Some(fields) = compared.as_object()
        {
            for (key, value) in fields {
                row[key] = value.clone();
            }
            diverged = late;
        }
    }
    if follows {
        let ago = copied_ago(dir);
        row["copied_s_ago"] = json!(ago);
        let synced = role.epoch().is_some_and(|epoch| epoch.sync);
        stale = if alone {
            Some("the origin that holds main took landings this origin may lack")
        } else if ago.is_none() {
            Some("this origin has made no copy of the origin that holds main")
        } else if !synced && ago.is_some_and(|ago| ago > red) {
            Some("this origin's copy of the origin that holds main is older than bay.lagRedS")
        } else {
            None
        };
    }
    let kept = git
        .run(&["for-each-ref", "--format=%(refname)", names::ORIGIN_KEPT])
        .map(|listed| listed.lines().filter(|line| !line.is_empty()).count())
        .unwrap_or_default();
    if kept > 0 {
        row["kept"] = json!(kept);
    }
    Some(Doctor {
        row,
        stale,
        degraded: alone
            || diverged
            || handed.is_some()
            || matches!(role, Role::Unread | Role::Taking(_)),
        follows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn epoch(number: u64, holder: &str) -> Epoch {
        Epoch {
            number,
            holder: holder.to_owned(),
            oid: format!("{number:040}"),
            fence_s: None,
            sync: false,
            alone: false,
        }
    }

    #[test]
    fn an_epoch_reads_as_its_commit_wrote_it() {
        let text = format!(
            "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n\n{}",
            Epoch::message(
                7,
                "ssh://box/srv/origin.git",
                Duration::from_secs(15),
                true,
                Some("after 0.4 s: remote: one\nholder ssh://other/o.git\nfence 99")
            )
        );
        let read = Epoch::parse("abc", &text).unwrap();
        assert_eq!(read.number, 7);
        assert_eq!(read.holder, "ssh://box/srv/origin.git");
        assert_eq!(read.oid, "abc");
        assert_eq!(read.fence_s, Some(15));
        assert!(read.sync && read.alone);
        assert!(text.ends_with(
            "\nalone\nwhy after 0.4 s: remote: one holder ssh://other/o.git fence 99\n"
        ));
        // G1167b: an epoch whose holder copies its landings says so, and alone only when it is.
        let synced = format!(
            "tree x\n\n{}",
            Epoch::message(8, "ssh://a/o.git", Duration::from_secs(15), true, None)
        );
        let synced = Epoch::parse("abc", &synced).unwrap();
        assert!(synced.sync && !synced.alone);
        assert_eq!(Epoch::parse("abc", "tree x\n\nbay origin tails\n"), None);
        // G1167: an epoch from before names no fence.
        let older = "tree x\n\nbay origin epoch 2\n\nholder ssh://a/o.git\n";
        let older = Epoch::parse("abc", older).unwrap();
        assert_eq!(older.fence_s, None);
        assert!(!older.sync && !older.alone);
    }

    /// G1167: the uptime clock reads `/proc/uptime`'s first field to the millisecond.
    #[test]
    fn the_uptime_clock_reads_seconds_and_hundredths() {
        assert_eq!(uptime_ms("12345.67 54321.00\n"), Some(12_345_670));
        assert_eq!(uptime_ms("7 1\n"), Some(7_000));
        assert_eq!(uptime_ms("3.5"), Some(3_500));
        assert_eq!(uptime_ms("x.5"), None);
        assert_eq!(uptime_ms(""), None);
    }

    /// G1167: a holder's read counts only for its epoch, on this boot, within the fence, and
    /// never when it is stamped ahead of the clock.
    #[test]
    fn a_read_counts_for_its_own_epoch_within_the_fence_only() {
        let dir = std::env::temp_dir().join(format!("bay-g1167-read-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bay")).unwrap();
        let fence = Duration::from_secs(60);
        assert!(!read_within(&dir, 4, fence));
        let now = clock_ms();
        write_read(&dir, 4, now);
        assert!(read_within(&dir, 4, fence));
        assert!(!read_within(&dir, 5, fence));
        write_read(&dir, 4, now.saturating_sub(61_000));
        assert!(!read_within(&dir, 4, fence));
        write_read(&dir, 4, now + 3_600_000);
        assert!(!read_within(&dir, 4, fence));
        let other = Read {
            epoch: 4,
            at_ms: clock_ms(),
            boot: format!("{}-before", boot()),
        };
        std::fs::write(dir.join(READ_FILE), serde_json::to_string(&other).unwrap()).unwrap();
        assert!(!read_within(&dir, 4, fence));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_origin_holds_only_the_epoch_whose_takeover_it_finished() {
        let me = "ssh://a/origin.git";
        let stored = |held: Option<Epoch>| Stored {
            epoch: held,
            boot: String::new(),
        };
        assert_eq!(classify(&stored(None), me, None), Role::Alone);
        assert_eq!(
            classify(&stored(Some(epoch(2, "ssh://b/origin.git"))), me, Some(1)),
            Role::Follower(epoch(2, "ssh://b/origin.git"))
        );
        assert_eq!(
            classify(&stored(Some(epoch(3, me))), me, Some(2)),
            Role::Taking(epoch(3, me))
        );
        assert_eq!(
            classify(&stored(Some(epoch(3, me))), me, Some(3)),
            Role::Holder(epoch(3, me))
        );
    }
}
