//! A bay origin (0.7.0): a bay host near a fleet that serves the fleet's bay traffic while a
//! hosted remote stays its upstream.
//!
//! A client whose config names the origin (`[origin] url`) pushes bay's refs and main to it and
//! reads them from it ([`crate::git`] routes each call). The origin keeps the hosted remote
//! current in one of four modes, git config `bay.upstreamMode` on the origin:
//!
//! - `through`: the hosted remote is the authority for every ref. Before the origin takes a
//!   push, its hook sends each pushed ref to the hosted remote, all or none, by compare-and-swap
//!   on the value the push replaces. A push that writes a record shard sends its writes first
//!   and its deletes only once the hosted remote took every write (G1069): a hosted remote can
//!   refuse an atomic push's writes and still take its deletes. When the hosted remote refuses
//!   because a ref moved there, the origin takes the hosted remote's values and refuses the
//!   push as stale, so the client reads them and tries again. When the hosted remote refuses
//!   only because it could not check the push (its objects or their large-file content), or
//!   refuses each ref as `failed` and says no cause (G1054), the origin forwards it again, twice
//!   at most, within the hook's bound. `bay host serve` mirrors into the origin what other writers
//!   push to the hosted remote directly.
//! - `tail`: the origin is the authority for bay's refs and notes. The hook sends only the
//!   other refs, main among them, so a landing is still a compare-and-swap on the hosted
//!   remote's main. `bay host serve` sends bay's refs to the hosted remote after the origin
//!   takes them, except the refs that say what is live on a machine now, and mirrors the hosted
//!   remote's branches into the origin. G1178: a runner's presence goes too, at most once every
//!   [`PRESENCE_TAIL`], so a clone that reads the hosted remote sees the runners that serve. G1079:
//!   each sweep it also takes into the origin a create or a fast-forward of bay's refs that another
//!   writer made on the hosted remote alone, and keeps any other such write apart ([`adopted`]).
//!
//! - `mirror` (G1003): the origin is the authority for its trunk too, so no landing waits on the
//!   hosted remote. The hook sends only the refs that are neither bay's nor the trunk. `bay host
//!   serve` sends the trunk first in each tail pass, as a fast-forward with no lease and no force,
//!   then bay's refs. G1099: a commit another writer put on the hosted trunk goes into the
//!   origin's trunk when that loses nothing, as it is or by a merge with no conflict ([`intake`]).
//!   Any other is a STRAY: it is never written over, the tail tries the trunk again after
//!   [`TRUNK_BACKOFF`], and `bay doctor` on the origin is red (`UPSTREAM_BEHIND`).
//!   [`MIRROR_LAG`] holds how far the hosted trunk lags, and (G1028) the serve publishes it at
//!   [`names::ORIGIN_LAG`], which the tail never sends, so a clone's `bay status` shows it as
//!   `detail.origin.main`.
//! - `main` (G1192): as `mirror`, but the hosted remote holds none of bay's refs and notes, but
//!   the answers to branches pushed there (G1417). The tail sends the trunk and those, and deletes
//!   each other of bay's refs there once the origin holds what it holds ([`trunk`]). The tags and every other branch go as in `mirror` mode.
//!
//! A fleet starts in `through` mode, which is safe while a peer that does not read `[origin]`
//! still writes to the hosted remote, and moves to `tail` when `bay host serve` has mirrored no
//! such write for a day. An origin whose config says `mirror` tails first, then adds the hosted
//! trunk to its tail state and writes [`MIRROR`]; that file keeps it in `mirror` mode whatever its
//! config says, as the tail state keeps it tailing. To leave `mirror`, a person sets the config
//! to `tail`, then removes the file, and only when `bay doctor` shows the trunk's lag at 0 and
//! no landing runs: a forward of the trunk to a hosted remote that lags is refused as moved, and
//! the origin would then take the hosted remote's older trunk. An origin whose config says
//! `main` mirrors first, and works in `main` mode once no machine used bay's records on the
//! hosted remote for [`trunk::QUIET_KEY`]; it mirrors again from the pass after its config names
//! another mode.
//!
//! An origin whose config says `tail` tails from the serve pass that wrote
//! [`names::ORIGIN_TAILS`] to the hosted remote and then its first tail state.
//! A peer whose origin does not answer reads that ref on the hosted remote: while it is absent,
//! the peer's calls go to the hosted remote instead, since an origin that works through it holds
//! nothing the hosted remote lacks. Once the origin works through again it removes the ref.
//! Once the origin tails, its tail state keeps it in `tail` mode whatever its config says,
//! until a person removes the state file: the hosted remote can lag the origin then, and taking
//! the hosted remote's values would undo writes.
//!
//! G1073: in every mode `bay host serve` also serves the relay ([`crate::relay`]):
//! a machine that cannot reach the origin writes its push to the hosted remote as a request, the
//! origin applies it to itself as it takes any push, and answers it on the hosted remote once the
//! hosted remote holds what it wrote ([`relayed`]).

mod adopted;
mod intake;
pub mod peer;
mod reflog;
mod relayed;
pub mod trunk;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::git::Git;
use crate::names;
use crate::result::{BayResult, GIT_CALL_TIMEOUT, GIT_NETWORK_TIMEOUT};

/// The hosted remote an origin keeps current: git config on the origin.
pub const UPSTREAM_KEY: &str = "bay.upstream";
/// `through` (the default) or `tail` ([`Mode`]).
pub const MODE_KEY: &str = "bay.upstreamMode";
/// How often `bay host serve` reads the hosted remote's branches, in seconds (default 5).
pub const POLL_KEY: &str = "bay.pollS";
/// How often `bay host serve` reads every ref it mirrors from the hosted remote, in seconds
/// (default 60): in `through` mode to take its values, in `tail` and `mirror` mode (G1079) to
/// take what only another writer moved there. Each read lists every ref the hosted remote holds.
pub const SWEEP_KEY: &str = "bay.sweepS";
/// The configured hook that ends the in-flight mark of a forward the origin took.
pub const ORIGIN_HOOK: &str = "bay-origin";

/// The in-flight marks: one file per push whose refs are being forwarded, one `<ref> <new>`
/// line per ref. `bay host serve` and a refused push leave a marked ref to its push.
const FORWARDING: &str = "bay/forwarding";
/// G1167b: the store takes push options, so a holder's copy can say its epoch ([`peer`]).
const ADVERTISE_OPTIONS: &str = "receive.advertisePushOptions";
/// What the origin last saw the hosted remote hold of each ref it tails: `<oid> <ref>` lines.
const TAIL_STATE: &str = "bay/tail-state";
/// A mark older than this is of a push that ended without its `post-receive` hook.
const MARK_TTL: Duration = Duration::from_secs(120);
/// The part of the hook's bound a forward leaves for what follows it.
const FORWARD_MARGIN: Duration = Duration::from_secs(2);
/// The words that begin each refusal the origin's forward gives (G1023): the hosted remote's
/// answer or a fault of the forward, never bay's judgement of the push, so a publisher pushes
/// again as it does after the hosted remote's own refusal (`publish.rs` `judged_by_bay`).
pub const SAYS: &str = "bay origin:";
/// G935, G1054: the waits before the origin forwards again a push the hosted remote can take
/// the next time ([`Pushed::again`]).
const AGAIN_WAITS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
/// The most refs one tail push sends.
const TAIL_BATCH: usize = 200;
/// How long the tail leaves a ref the hosted remote refused for a reason other than a move.
const REFUSED_BACKOFF: Duration = Duration::from_secs(600);
/// G1116 (seen 2026-12-10: seconds after tail passes the hosted remote took whole,
/// its listing still showed the values those passes replaced, so a sweep took 69 refs they had
/// deleted, compacted ones among them, as creates, and named 62 refs they had moved strays): how
/// long a sweep leaves a ref whose hosted value is the one the tail's own write replaced there.
const LISTING_LAG: Duration = Duration::from_secs(600);
/// G1115: the most pushes of halves one tail pass sends after the hosted remote refused a whole
/// batch.
const SPLIT_PUSHES: usize = 24;
/// The tail's tick.
const TICK: Duration = Duration::from_secs(1);
/// A fetch of more refs than this may bring a whole store, the first sweep's.
const LARGE_FETCH: usize = 100;
/// The bound of a large fetch.
const LARGE_FETCH_TIMEOUT: Duration = Duration::from_secs(7200);
/// The namespaces the origin owns in `tail` mode.
const OWNED: [&str; 2] = [names::BAY, names::NOTES];
/// Owned refs the origin keeps to itself: they say what is live on a machine now, or (G1028)
/// how far the hosted remote lags the origin.
const LOCAL: [&str; 3] = [names::LEASE, names::LIVE, names::ORIGIN_LAG];
/// G1178 (seen 2026-12-14: a clone that read bay from the hosted remote listed every
/// runner retired, its last pass three days before, while four served): how often at most the
/// tail sends the runners' presence ([`current`]). A runner at the default cadence is live for
/// a minute after its pass ([`crate::presence::live_window_s`]), so a reader there sees it live.
const PRESENCE_TAIL: Duration = Duration::from_secs(30);
/// Branches.
const HEADS: &str = "refs/heads/";
/// G1003: the mark of an origin in `mirror` mode (module docs), written once the tail state holds
/// the hosted remote's trunk.
const MIRROR: &str = "bay/mirror";
/// G1003: how far the hosted remote's trunk lags the origin's, as the tail last saw it: one JSON
/// object ([`LagRecord`]), written when it changes and at least every [`HEARTBEAT`].
const MIRROR_LAG: &str = "bay/mirror-lag";
/// G1003: how long the tail leaves a trunk the hosted remote refused before it sends it again.
const TRUNK_BACKOFF: Duration = Duration::from_secs(30);
/// G1003: the longest a serving origin in `mirror` mode leaves [`MIRROR_LAG`] unwritten, so a
/// doctor tells a stopped serve from a quiet one.
const HEARTBEAT: Duration = Duration::from_secs(10);
/// G1028: the longest a serving origin in `mirror` mode leaves [`names::ORIGIN_LAG`] unwritten.
/// Each write there is a new commit, so it is written far less often than [`MIRROR_LAG`]; a
/// reader whose `checked_s` is past this reads a serve that stopped.
const LAG_PUBLISHED_EVERY: Duration = Duration::from_secs(300);
/// G1003: a trunk lag past this many seconds makes doctor's origin row degraded (default 60).
pub const LAG_DEGRADED_KEY: &str = "bay.lagDegradedS";
/// G1003: a trunk lag past this many seconds makes doctor red, `UPSTREAM_BEHIND` (default 900).
pub const LAG_RED_KEY: &str = "bay.lagRedS";

/// How an origin keeps its hosted remote current (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Through,
    Tail,
    Mirror,
    /// G1192: as `Mirror`, with none of bay's refs on the hosted remote ([`trunk`]).
    Trunk,
}

impl Mode {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Through => "through",
            Self::Tail => "tail",
            Self::Mirror => "mirror",
            Self::Trunk => "main",
        }
    }

    /// G1192: whether the origin is the authority for its trunk too: `mirror` or `main` mode.
    #[must_use]
    pub fn mirrors(self) -> bool {
        matches!(self, Self::Mirror | Self::Trunk)
    }
}

/// An origin's upstream, read from its git config.
#[derive(Clone, Debug)]
pub struct Upstream {
    pub url: String,
    /// The mode the origin works in: `tail` while its tail state is there (module docs).
    pub mode: Mode,
    /// The mode its config names.
    pub configured: Mode,
}

/// The upstream of the origin at `git`, `dir` its git directory; `None` for a host with
/// no `bay.upstream`.
///
/// # Errors
///
/// The config cannot be read, or `bay.upstreamMode` names no mode: unknown is never a mode.
pub fn upstream(git: &Git, dir: &Path) -> Result<Option<Upstream>, String> {
    let Some(url) = git
        .config_get(UPSTREAM_KEY)
        .map_err(|error| error.message())?
        .map(|url| url.trim().to_owned())
        .filter(|url| !url.is_empty())
    else {
        return Ok(None);
    };
    let configured = match git
        .config_get(MODE_KEY)
        .map_err(|error| error.message())?
        .as_deref()
        .map(str::trim)
    {
        None | Some("through") => Mode::Through,
        Some("tail") => Mode::Tail,
        Some("mirror") => Mode::Mirror,
        Some("main") => Mode::Trunk,
        Some(other) => {
            return Err(format!(
                "{MODE_KEY} is {other:?}: it is through, tail, mirror or main"
            ));
        }
    };
    // An origin tails only once its tail state is written, after its hosted remote
    // said so ([`enter_tail`]); until then it works through, whatever its config says.
    // G1003: an origin mirrors once [`enter_mirror`] wrote its mark, and only while it tails.
    // G1192: one that mirrors works in `main` mode once [`trunk::enter`] wrote its own mark.
    let mode = match (dir.join(TAIL_STATE).exists(), dir.join(MIRROR).exists()) {
        (false, _) => Mode::Through,
        (true, true) if dir.join(trunk::TRUNK).exists() => Mode::Trunk,
        (true, true) => Mode::Mirror,
        (true, false) => Mode::Tail,
    };
    Ok(Some(Upstream {
        url,
        mode,
        configured,
    }))
}

/// G1021: the setting that lets an origin serve any object it holds by its id. A blob-less store
/// fetches a delta base it lacks by its id alone (G432). Over SSH an origin speaks protocol v0
/// unless its `sshd` passes `GIT_PROTOCOL`, and v0 refuses a request for an object no ref names;
/// protocol v2 serves it without this setting.
const ANY_WANT: &str = "uploadpack.allowAnySHA1InWant";

/// G1021: sets [`ANY_WANT`] on an origin made before it. Whether it set it.
fn serve_any_object(git: &Git) -> Result<bool, String> {
    let set = git
        .config_get_local(ANY_WANT)
        .map_err(|error| error.message())?;
    if set.as_deref().map(str::trim) == Some("true") {
        return Ok(false);
    }
    git.run(&["config", ANY_WANT, "true"])
        .map_err(|error| error.message())?;
    Ok(true)
}

/// Makes the new host at `host` an origin of `url` in `through` mode; `bay` is the binary its
/// hook runs.
///
/// # Errors
///
/// A config write failed.
pub fn configure(host: &Git, bay: &Path, url: &str) -> Result<(), String> {
    let post = crate::host::hook_command(bay, "post-receive");
    for (key, value) in [
        (UPSTREAM_KEY.to_owned(), url),
        (MODE_KEY.to_owned(), Mode::Through.name()),
        (format!("hook.{ORIGIN_HOOK}.command"), post.as_str()),
        (format!("hook.{ORIGIN_HOOK}.event"), "post-receive"),
        // A client that reads with a filter (a partial clone) is served one.
        ("uploadpack.allowFilter".to_owned(), "true"),
        (ADVERTISE_OPTIONS.to_owned(), "true"),
        // G1021: and the delta base it asks for by its id, over protocol v0 too.
        (ANY_WANT.to_owned(), "true"),
        // In `tail` mode the origin is the only copy of a ref until the tail sends it.
        ("core.fsync".to_owned(), "committed"),
        // A fleet's pushes meet on one table list: wait for its lock, not 100 ms (G1156).
        (
            crate::git::REFTABLE_LOCK_WAIT.0.to_owned(),
            crate::git::REFTABLE_LOCK_WAIT.1,
        ),
    ] {
        host.run(&["config", &key, value])
            .map_err(|error| error.message())?;
    }
    Ok(())
}

/// One ref update, as a hook reads it. An absent value is empty or zero.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Update {
    name: String,
    old: String,
    new: String,
}

fn absent(oid: &str) -> bool {
    oid.is_empty() || crate::hook::is_zero(oid)
}

/// The updates of a hook's input, `<old> <new> <ref>` lines.
fn updates(input: &str) -> Vec<Update> {
    input
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let old = words.next()?.to_owned();
            let new = words.next()?.to_owned();
            let name = words.next()?.to_owned();
            Some(Update { name, old, new })
        })
        .collect()
}

/// The full name of the trunk the origin at `git` serves.
fn trunk_ref(git: &Git) -> String {
    format!("{HEADS}{}", crate::host::served_branch(git))
}

fn owned(name: &str) -> bool {
    OWNED.iter().any(|prefix| name.starts_with(prefix))
}

/// Whether the tail sends `name` to the hosted remote. Talks go too: a machine that reaches the
/// origin through its relay reads them there.
fn tailed(name: &str) -> bool {
    owned(name) && !LOCAL.iter().any(|prefix| name.starts_with(prefix))
}

/// G1178: whether `name` is a runner's presence, which holds only its last pass: the tail sends
/// it at most once every [`PRESENCE_TAIL`], and keeps no other value of it, hosted or its own.
fn current(name: &str) -> bool {
    name.starts_with(names::EXECUTOR)
}

/// G1178: drops each runner's presence from `due` while the tail last sent one, at `sent`, less
/// than [`PRESENCE_TAIL`] before `now`.
fn hold_presence(due: &mut Vec<Update>, sent: Option<Instant>, now: Instant) {
    if sent.is_some_and(|at| now.duration_since(at) < PRESENCE_TAIL) {
        due.retain(|update| !current(&update.name));
    }
}

/// (Seen 2026-12-03: an origin in `through` mode mirrored 19,537 strays
/// in a day and named no writer, so a move of one runner to the origin could not be graded on its
/// own): where the stray `name` sits. A runner's own refs, its journal under [`names::LOG`] and
/// its presence under [`names::EXECUTOR`], name the runner; any other ref names its namespace.
fn stray_kind(name: &str) -> String {
    for runners in [names::LOG, names::EXECUTOR] {
        if let Some(rest) = name.strip_prefix(runners) {
            let space = runners.trim_start_matches(names::BAY);
            return format!("{space}{}", rest.split('/').next().unwrap_or_default());
        }
    }
    let (notes, rest) = match name.strip_prefix(names::NOTES) {
        Some(rest) => ("notes/", rest),
        None => ("", name.strip_prefix(names::BAY).unwrap_or(name)),
    };
    format!("{notes}{}", rest.split('/').next().unwrap_or_default())
}

/// The origin's part of a push's judgement, after bay's own checks pass (`pre-receive`): each
/// pushed ref the origin does not own in its mode goes to the hosted remote first, all or none,
/// by compare-and-swap on the value the push replaces, in the order [`waves`] gives. `within` is
/// what is left of the hook's bound.
///
/// # Errors
///
/// The refusal. When a ref moved on the hosted remote it says `stale info`, after the origin
/// took the hosted remote's values, so the client reads them and tries again.
pub fn forward(git: &Git, dir: &Path, input: &str, within: Duration) -> Result<(), String> {
    let Some(upstream) = upstream(git, dir)? else {
        return Ok(());
    };
    // G1003: in `mirror` and `main` mode the trunk is the origin's too, so a landing never waits
    // on the hosted remote.
    let trunk = upstream.mode.mirrors().then(|| trunk_ref(git));
    let sent: Vec<Update> = updates(input)
        .into_iter()
        .filter(|update| sends(&upstream, trunk.as_deref(), &update.name))
        .collect();
    if sent.is_empty() {
        return Ok(());
    }
    // The origin's trunk rule judged this push before it (`crate::host::judge_trunk`, G933): a
    // push it refuses never reaches the hosted remote.
    let within = within.saturating_sub(FORWARD_MARGIN);
    if within < Duration::from_secs(1) {
        return Err(format!(
            "{SAYS} the hook's bound left no time to forward the push"
        ));
    }
    let mark = Mark::write(dir, FORWARDING, &sent)?;
    let reading = git.reading_quarantine();
    let deadline = Instant::now() + within;
    let mut refused = None;
    for (at, wave) in waves(&sent).into_iter().enumerate() {
        let left = deadline.saturating_duration_since(Instant::now());
        let pushed = push_checked(&reading, &upstream.url, &wave, left);
        if !pushed
            .as_ref()
            .is_ok_and(|pushed| pushed.rejected.is_empty())
        {
            refused = Some((at, wave, pushed));
            break;
        }
    }
    let Some((at, wave, pushed)) = refused else {
        // The mark stays until the origin takes the push (`post_receive`).
        return Ok(());
    };
    mark.remove();
    let what = if at == 0 {
        "the push"
    } else {
        "the deletes it was sent after the push's records"
    };
    let pushed =
        pushed.map_err(|why| format!("{SAYS} the hosted remote did not take {what}: {why}"))?;
    let refusals = pushed.refusals();
    if !pushed
        .rejected
        .iter()
        .any(|(_, why)| crate::git::ref_moved(why))
    {
        return Err(format!(
            "{SAYS} the hosted remote refused {what}: {refusals}"
        ));
    }
    // Only the refs this refused push sent: a ref a later wave would have sent the hosted remote
    // never saw, and its value there says nothing of this push.
    let names: BTreeSet<&str> = wave.iter().map(|update| update.name.as_str()).collect();
    let scope: Vec<&str> = names.iter().copied().collect();
    let took = match mirror(
        &git.outside_quarantine(),
        dir,
        &upstream.url,
        &scope,
        &|name| names.contains(name),
    ) {
        Ok(mirrored) => format!(
            "the origin took the hosted remote's value of {} ref(s)",
            mirrored.taken + mirrored.deleted
        ),
        Err(why) => format!("the origin could not take the hosted remote's values: {why}"),
    };
    Err(format!(
        "{SAYS} moved on the hosted remote (stale info): {refusals}; {took}"
    ))
}

/// Whether an origin whose hosted remote is `upstream` sends a pushed ref `name` to it before it
/// takes the push ([`forward`]); `trunk` is its trunk ref in `mirror` and `main` mode.
fn sends(upstream: &Upstream, trunk: Option<&str>, name: &str) -> bool {
    // G1073: an answer of the relay goes to the hosted remote only once the
    // refs it answers are there (`crate::relay`).
    !names::relay_name(name)
        && match upstream.mode {
            Mode::Through => true,
            Mode::Tail => !owned(name),
            Mode::Mirror | Mode::Trunk => !owned(name) && trunk != Some(name),
        }
}

/// G1152: whether the origin at `dir` sends any of the refs `names` to its hosted remote before
/// it takes a push of them ([`forward`]). A landing moved in place ([`crate::inplace`]) sends
/// none.
///
/// # Errors
///
/// The origin's config cannot be read.
pub fn sends_any(git: &Git, dir: &Path, names: &[&str]) -> Result<bool, String> {
    let Some(upstream) = upstream(git, dir)? else {
        return Ok(false);
    };
    let trunk = upstream.mode.mirrors().then(|| trunk_ref(git));
    Ok(names
        .iter()
        .any(|name| sends(&upstream, trunk.as_deref(), name)))
}

/// G1069 (seen 2026-12-06: from 12-05 19:37Z to 12-06 04:11Z, about 20 compaction
/// pushes forwarded to the hosted remote came back refused, each with its shard commits refused
/// as `missing necessary objects` while the hosted remote took every delete of the same atomic
/// push; the next try read those deletes as stale, the origin took the hosted remote's values,
/// and 118 records were gone from both): the pushes a forward sends, in order. A push that
/// writes a record shard ([`names::LANDED_INDEX`]) sends its writes first and its deletes only
/// once the hosted remote took every write, so no delete is taken while a write is refused.
/// Any other push goes whole, all or none, so a landing never moves the trunk on the hosted
/// remote while the origin refuses it.
fn waves(sent: &[Update]) -> Vec<Vec<Update>> {
    let records = sent
        .iter()
        .any(|update| update.name.starts_with(names::LANDED_INDEX) && !absent(&update.new));
    if !records {
        return vec![sent.to_vec()];
    }
    let (writes, deletes): (Vec<Update>, Vec<Update>) = sent
        .iter()
        .cloned()
        .partition(|update| !absent(&update.new));
    [writes, deletes]
        .into_iter()
        .filter(|wave| !wave.is_empty())
        .collect()
}

/// The origin's `post-receive` hook: ends the mark of each forward, (G1167b) of each copy to its
/// peer, and (G1204) of each push it admitted, whose every ref the origin now holds as the push
/// sent it.
pub fn post_receive(dir: &Path, input: &str) {
    let taken: HashSet<(String, String)> = updates(input)
        .into_iter()
        .map(|update| (update.name, update.new))
        .collect();
    let entries = [FORWARDING, peer::SENDING, peer::ADMITTED]
        .into_iter()
        .filter_map(|folder| std::fs::read_dir(dir.join(folder)).ok())
        .flatten();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let all_taken = text
            .lines()
            .filter_map(|line| line.split_once(' '))
            .all(|(name, new)| taken.contains(&(name.to_owned(), new.to_owned())));
        if all_taken {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// A forward's in-flight mark (module [`FORWARDING`]), or a copy's (G1167b, [`peer::SENDING`]).
struct Mark(PathBuf);

impl Mark {
    /// Writes the mark into `folder` whole before the push starts, so no reader sees part of it.
    fn write(dir: &Path, folder: &str, sent: &[Update]) -> Result<Self, String> {
        let at = dir.join(folder);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let path = at.join(format!("{}-{nanos}", std::process::id()));
        let writing = path.with_extension("new");
        let text = sent.iter().fold(String::new(), |mut text, update| {
            let _ = writeln!(text, "{} {}", update.name, update.new);
            text
        });
        std::fs::create_dir_all(&at)
            .and_then(|()| std::fs::write(&writing, text))
            .and_then(|()| crate::durable::rename(&writing, &path))
            .map_err(|error| format!("{SAYS} cannot write the in-flight mark: {error}"))?;
        Ok(Self(path))
    }

    fn remove(self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The refs pushes are forwarding now (marks in `folder`), each with the value its push sends.
/// A mark past [`MARK_TTL`] is removed.
fn marks(dir: &Path, folder: &str) -> HashSet<(String, String)> {
    let mut held = HashSet::new();
    let Ok(entries) = std::fs::read_dir(dir.join(folder)) else {
        return held;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some() {
            continue;
        }
        let age = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok());
        if age.is_some_and(|age| age > MARK_TTL) {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            held.extend(text.lines().filter_map(|line| {
                line.split_once(' ')
                    .map(|(name, new)| (name.to_owned(), new.to_owned()))
            }));
        }
    }
    held
}

/// Whether a push forwarding now sends `name` as `hosted`, the hosted remote's value (`None`:
/// it has none), so that push's own update takes it.
fn forwarding(busy: &HashSet<(String, String)>, name: &str, hosted: Option<&String>) -> bool {
    busy.iter().any(|(marked, new)| {
        marked == name && hosted.map_or_else(|| absent(new), |hosted| hosted == new)
    })
}

/// What the hosted remote said of a push.
#[derive(Debug, Default, PartialEq, Eq)]
struct Pushed {
    taken: Vec<String>,
    rejected: Vec<(String, String)>,
    /// G929: the hosted remote's own words of a refusal, its `remote:` lines: a hook's reason,
    /// which each refused ref names only as `pre-receive hook declined`.
    said: Vec<String>,
}

impl Pushed {
    /// `git push --porcelain`'s lines: `<flag>\t<from>:<to>\t<summary>`, `!` for a refused ref.
    fn read(out: &str) -> Self {
        let mut pushed = Self::default();
        for line in out.lines() {
            let mut fields = line.split('\t');
            let (Some(flag), Some(spec), Some(summary)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let name = spec.rsplit_once(':').map_or(spec, |(_, to)| to).to_owned();
            if flag == "!" {
                pushed.rejected.push((name, summary.to_owned()));
            } else {
                pushed.taken.push(name);
            }
        }
        pushed
    }

    /// G929 (a fleet measurement, 2026-11-27: of 16 refused landing pushes in 12 h, the runner's
    /// journal named the cause of none past "pre-receive hook declined", since the origin kept
    /// only each ref's summary): keeps up to three distinct `remote:` lines of `err`, the push's
    /// stderr, each cut to 160 characters. G1120 (a fleet origin, 2026-12-11: the hosted remote
    /// said its rule refused each of several refs, in two lines for each ref, so the three lines
    /// kept named refs and none named the rule): a line that differs from one kept only in the
    /// refs it names is not kept.
    fn heard(mut self, err: &str) -> Self {
        let mut kept: Vec<String> = self.said.iter().map(String::as_str).map(ref_free).collect();
        for line in err.lines() {
            let Some(said) = line.trim().strip_prefix("remote:") else {
                continue;
            };
            let said: String = said.trim().chars().take(160).collect();
            let form = ref_free(&said);
            if !said.is_empty() && !kept.contains(&form) && self.said.len() < 3 {
                kept.push(form);
                self.said.push(said);
            }
        }
        self
    }

    /// The refusal in one line: what the hosted remote said, then each refused ref, the ref whose
    /// own refusal refused the rest first (an atomic push refuses the others as `atomic push
    /// failed`, a hosted remote as `failed`), so a reader that keeps the start keeps the cause.
    /// A line that says a ref moved is left out unless a refused ref says so too, so the words
    /// never make a refusal read as a moved ref.
    fn refusals(&self) -> String {
        let mut rejected: Vec<&(String, String)> = self.rejected.iter().collect();
        rejected.sort_by_key(|(_, why)| collateral(why));
        let mut shown: Vec<String> = rejected
            .iter()
            .take(5)
            .map(|(name, why)| format!("{name} {why}"))
            .collect();
        if self.rejected.len() > shown.len() {
            shown.push(format!("and {} more", self.rejected.len() - shown.len()));
        }
        let moved = self
            .rejected
            .iter()
            .any(|(_, why)| crate::git::ref_moved(why));
        let said: Vec<&str> = self
            .said
            .iter()
            .map(String::as_str)
            .filter(|line| moved || !crate::git::ref_moved(line))
            .collect();
        if said.is_empty() {
            shown.join(", ")
        } else {
            format!("it said: {}; {}", said.join(" / "), shown.join(", "))
        }
    }
}

/// G1120: `line` with each word that names a ref, as `refs/` or, in a URL, `refs%2F` does, as
/// `<ref>`.
fn ref_free(line: &str) -> String {
    line.split(' ')
        .map(|word| {
            if word.contains("refs/") || word.contains("refs%2F") {
                "<ref>"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `why`, a refused ref's summary, says it was refused for another ref's refusal.
fn collateral(why: &str) -> bool {
    why.contains("atomic push failed") || why.ends_with("(failed)")
}

impl Pushed {
    /// G935 (a fleet measurement, 2026-11-27: in 15 h of one fleet's runner journal, 8 refused
    /// landing pushes said `missing necessary objects` and one GH009, a hosted remote that could
    /// not check a push's large-file content; each refusal cost the runner its landing, 42 to
    /// 138 s): whether the hosted remote took no ref and refused the push only because it could
    /// not check it, so the same push can be forwarded again.
    fn unchecked(&self) -> bool {
        let gh009 = self.said.iter().any(|line| line.contains("GH009"));
        let unchecked = |why: &str| {
            why.contains("missing necessary objects")
                || (gh009 && why.contains("pre-receive hook declined"))
        };
        self.taken.is_empty()
            && self.rejected.iter().any(|(_, why)| unchecked(why))
            && self
                .rejected
                .iter()
                .all(|(_, why)| unchecked(why) || collateral(why))
    }

    /// G1054 (seen 2026-12-04 20:15Z: a `bay start` through an origin in `through`
    /// mode failed with rc 20, since the hosted remote refused its refs as `failed` and said
    /// nothing more; the same start 53 s later was taken): whether the hosted remote took no ref
    /// and refused each one as `failed`, with no words of its own. No ref names a cause, so the
    /// fault is the hosted remote's, and the same push can be forwarded again.
    fn unexplained(&self) -> bool {
        self.taken.is_empty()
            && self.said.is_empty()
            && !self.rejected.is_empty()
            && self
                .rejected
                .iter()
                .all(|(_, why)| why.ends_with("(failed)"))
    }

    /// Why the hosted remote can take the same push the next time, if it can.
    fn again(&self) -> Option<&'static str> {
        if self.unchecked() {
            Some("could not check the push")
        } else if self.unexplained() {
            Some("refused the push and said no cause")
        } else {
            None
        }
    }
}

/// [`push`], atomic, forwarded again after each of [`AGAIN_WAITS`] while the hosted remote
/// refuses it in a way it can take the next time ([`Pushed::again`]) and `within` leaves time for
/// the wait and a push.
///
/// # Errors
///
/// As [`push`].
fn push_checked(
    git: &Git,
    url: &str,
    updates: &[Update],
    within: Duration,
) -> Result<Pushed, String> {
    let deadline = Instant::now() + within;
    let mut pushed = push(git, url, updates, true, within);
    for wait in AGAIN_WAITS {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(why) = pushed.as_ref().ok().and_then(Pushed::again) else {
            break;
        };
        if left < wait + Duration::from_secs(1) {
            break;
        }
        crate::stderr_line!(
            "bay origin: the hosted remote {why}; forwarding it again in {}s",
            wait.as_secs()
        );
        std::thread::sleep(wait);
        pushed = push(
            git,
            url,
            updates,
            true,
            deadline.saturating_duration_since(Instant::now()),
        );
    }
    pushed
}

/// Pushes each of `updates` to `url`: its `new` value (absent deletes) by compare-and-swap
/// on its `old` (absent: the ref must not exist there), all or none when `atomic`.
///
/// # Errors
///
/// The push failed with no ref refused: the hosted remote did not answer, or refused it whole.
fn push(
    git: &Git,
    url: &str,
    updates: &[Update],
    atomic: bool,
    within: Duration,
) -> Result<Pushed, String> {
    push_with(git, url, updates, atomic, &[], within)
}

/// [`push`], which sends the push options `options` too (G1167b).
///
/// # Errors
///
/// As [`push`]; also when `url` takes no push options.
fn push_with(
    git: &Git,
    url: &str,
    updates: &[Update],
    atomic: bool,
    options: &[&str],
    within: Duration,
) -> Result<Pushed, String> {
    let mut args: Vec<String> = vec!["push".to_owned(), "--porcelain".to_owned()];
    if atomic {
        args.push("--atomic".to_owned());
    }
    for option in options {
        args.push(format!("--push-option={option}"));
    }
    for update in updates {
        let expect = if absent(&update.old) { "" } else { &update.old };
        args.push(format!("--force-with-lease={}:{expect}", update.name));
    }
    args.push(url.to_owned());
    for update in updates {
        args.push(if absent(&update.new) {
            format!(":{}", update.name)
        } else {
            format!("{}:{}", update.new, update.name)
        });
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    send(git, &args, within)
}

/// G1003: pushes `update`'s new value to `url` with no lease and no force, so the hosted remote
/// takes it only as a fast-forward of what it holds.
///
/// # Errors
///
/// As [`push`].
fn fast_forward(git: &Git, url: &str, update: &Update) -> Result<Pushed, String> {
    let spec = format!("{}:{}", update.new, update.name);
    send(
        git,
        &["push", "--porcelain", url, &spec],
        GIT_NETWORK_TIMEOUT,
    )
}

/// Runs the push `args` and reads what the hosted remote said of it.
///
/// # Errors
///
/// As [`push`].
fn send(git: &Git, args: &[&str], within: Duration) -> Result<Pushed, String> {
    let (code, out, err) = git
        .run_status_for(args, within)
        .map_err(|error| error.message())?;
    let pushed = Pushed::read(&out).heard(&err);
    if code != 0 && pushed.rejected.is_empty() {
        return Err(if err.is_empty() { out } else { err });
    }
    Ok(pushed)
}

/// The refs under `scope` (prefixes or names) the origin holds, by name.
fn held(git: &Git, scope: &[&str]) -> Result<BTreeMap<String, String>, String> {
    let mut args = vec!["for-each-ref", "--format=%(objectname) %(refname)"];
    args.extend(scope);
    let out = git.run(&args).map_err(|error| error.message())?;
    Ok(out
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(oid, name)| (name.to_owned(), oid.to_owned()))
        .collect())
}

/// The refs the hosted remote holds, by name: its branches alone when `heads`, else all of
/// them. A read of named refs lists them all too: Git sends no prefix for a pattern.
fn listing(git: &Git, url: &str, heads: bool) -> Result<BTreeMap<String, String>, String> {
    let mut args = vec!["ls-remote", "--refs"];
    if heads {
        args.push("--heads");
    }
    args.push(url);
    let out = git.run(&args).map_err(|error| error.message())?;
    Ok(out
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(oid, name)| (name.to_owned(), oid.to_owned()))
        .collect())
}

/// What a mirror pass did.
#[derive(Clone, Debug, Default)]
struct Mirrored {
    /// Refs set to the hosted remote's value.
    taken: usize,
    /// Refs removed because the hosted remote has none.
    deleted: usize,
    /// Of those, refs of bay's own: another writer wrote them to the hosted remote.
    strays: usize,
    /// The strays by where they sit ([`stray_kind`]).
    strays_by: BTreeMap<String, usize>,
    /// Refs left as they were: a write moved them first.
    left: usize,
    /// A listing of every ref showed [`names::ORIGIN_TAILS`] on the hosted remote.
    marked: bool,
}

/// Takes into the origin the hosted remote's value of each ref under `scope` that `wanted`
/// selects, where the two differ, by compare-and-swap on the origin's value read before the
/// hosted remote is listed. A ref the hosted remote holds as a push forwarding now sends it is
/// left to that push: its own update would fail if this one came first. A ref a
/// push forwards with another value is taken, since the hosted remote refuses that push: two
/// runners that reserved one place, refused for a third writer's, each left it to the other.
fn mirror(
    git: &Git,
    dir: &Path,
    url: &str,
    scope: &[&str],
    wanted: &dyn Fn(&str) -> bool,
) -> Result<Mirrored, String> {
    let before = held(git, scope)?;
    let heads = scope.iter().all(|prefix| prefix.starts_with(HEADS));
    let listed = listing(git, url, heads)?;
    let marked = !heads && listed.contains_key(names::ORIGIN_TAILS);
    let hosted: BTreeMap<String, String> = listed
        .into_iter()
        .filter(|(name, _)| scope.iter().any(|prefix| name.starts_with(prefix)))
        .collect();
    // Read after the listing: a value the listing holds from a forward was marked before it.
    let busy = marks(dir, FORWARDING);
    let names: BTreeSet<&String> = before.keys().chain(hosted.keys()).collect();
    let changes: Vec<(&String, Option<&String>, Option<&String>)> = names
        .into_iter()
        .filter(|name| wanted(name))
        .map(|name| (name, hosted.get(name), before.get(name)))
        .filter(|(_, new, old)| new != old)
        .filter(|(name, new, _)| !forwarding(&busy, name, *new))
        .collect();
    let mut mirrored = Mirrored {
        marked,
        ..Mirrored::default()
    };
    if changes.is_empty() {
        return Ok(mirrored);
    }
    // The listing holds each value taken, so the fetch asks for those objects by id: it names no
    // ref and lists none. A fetch of names sends a prefix per name and matches each name against
    // every ref the remote sends back, so its cost grows with the square of the refs taken: a
    // first sweep of tens of thousands of refs matched names for its whole run and took no pack.
    let wanted: BTreeSet<&str> = changes
        .iter()
        .filter_map(|(_, new, _)| new.map(String::as_str))
        .collect();
    fetch_by_id(git, url, &wanted)?;
    let mut input = String::new();
    for (name, new, old) in &changes {
        match (new, old) {
            (Some(new), Some(old)) => {
                let _ = writeln!(input, "update {name} {new} {old}");
            }
            (Some(new), None) => {
                let _ = writeln!(input, "create {name} {new}");
            }
            (None, Some(old)) => {
                let _ = writeln!(input, "delete {name} {old}");
            }
            (None, None) => {}
        }
    }
    // Each update stands alone: one that a write moved first is refused and named, and the
    // others are made.
    let out = git
        .run_bytes_for(
            &["update-ref", "--stdin", "--batch-updates"],
            &[],
            Some(input.as_bytes()),
            GIT_CALL_TIMEOUT,
        )
        .map_err(|error| error.message())?;
    let refused = rejected(&out);
    for (name, new, _) in &changes {
        if refused.contains(*name) {
            mirrored.left += 1;
            continue;
        }
        if new.is_some() {
            mirrored.taken += 1;
        } else {
            mirrored.deleted += 1;
        }
        if owned(name) {
            mirrored.strays += 1;
            *mirrored.strays_by.entry(stray_kind(name)).or_default() += 1;
        }
    }
    Ok(mirrored)
}

/// Fetches from the hosted remote at `url` each object of `ids` by its id, as [`mirror`] does and
/// says why. A fetch of more than [`LARGE_FETCH`] objects is given [`LARGE_FETCH_TIMEOUT`].
///
/// # Errors
///
/// The hosted remote did not send them.
fn fetch_by_id(git: &Git, url: &str, ids: &BTreeSet<&str>) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let bound = if ids.len() > LARGE_FETCH {
        LARGE_FETCH_TIMEOUT
    } else {
        GIT_NETWORK_TIMEOUT
    };
    let input = ids.iter().fold(String::new(), |mut input, oid| {
        input.push_str(oid);
        input.push('\n');
        input
    });
    git.run_bytes_for(
        &["fetch", "--stdin", "--no-tags", url],
        &[],
        Some(input.as_bytes()),
        bound,
    )
    .map_err(|error| error.message())?;
    Ok(())
}

/// The refs that an `update-ref --stdin --batch-updates` whose output is `out` refused: a write
/// moved each of them first.
fn rejected(out: &[u8]) -> HashSet<String> {
    String::from_utf8_lossy(out)
        .lines()
        .filter_map(|line| line.strip_prefix("rejected "))
        .filter_map(|rest| rest.split(' ').next().map(str::to_owned))
        .collect()
}

/// What the origin last saw the hosted remote hold of each tailed ref; `None` before a tail.
fn read_state(path: &Path) -> Option<BTreeMap<String, String>> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(parse_state(&text))
}

/// A tail state's text, `<oid> <name>` lines (G1166: also as a peer copied it).
fn parse_state(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(oid, name)| (name.to_owned(), oid.to_owned()))
        .collect()
}

fn write_state(path: &Path, state: &BTreeMap<String, String>) -> Result<(), String> {
    let text = state.iter().fold(String::new(), |mut text, (name, oid)| {
        let _ = writeln!(text, "{oid} {name}");
        text
    });
    let writing = path.with_extension("new");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(&writing, text)
        .and_then(|()| crate::durable::rename(&writing, path))
        .map_err(|error| format!("bay origin: cannot write the tail state: {error}"))
}

/// G1073: keeps in the origin each of `values`, which another writer put over a
/// bay ref on the hosted remote, at [`names::ORIGIN_STRAY`]`<oid>`. The fetch asks for them by id,
/// as [`mirror`] does. Nothing under that prefix is sent: it is outside [`OWNED`].
///
/// # Errors
///
/// The hosted remote did not send the values, or the origin did not keep them.
fn quarantine(git: &Git, url: &str, values: &BTreeSet<&str>) -> Result<(), String> {
    if values.is_empty() {
        return Ok(());
    }
    fetch_by_id(git, url, values)
        .map_err(|why| format!("cannot fetch a stray to keep it: {why}"))?;
    let mut input = String::new();
    for oid in values {
        let _ = writeln!(input, "update {}{oid} {oid}", names::ORIGIN_STRAY);
    }
    git.run_bytes_for(
        &["update-ref", "--stdin"],
        &[],
        Some(input.as_bytes()),
        GIT_CALL_TIMEOUT,
    )
    .map_err(|error| format!("cannot keep a stray: {}", error.message()))?;
    Ok(())
}

/// G1089 (seen 2026-12-08: 14 of a day's 52 strays on one origin were values its own
/// ref held, so 14 of its 38 kept values held nothing the origin lacked): whether `there`, the
/// hosted remote's value of a ref, is a STRAY against `mine`, the origin's. A value `mine` holds,
/// the same commit or an ancestor of it, is none: a push whose answer did not come took it, or the
/// hosted remote is only behind, and the origin's value that goes over it loses nothing. A value
/// whose ancestry the origin cannot read, one it lacks among them, is a stray.
fn is_stray(git: &Git, there: Option<&String>, mine: Option<&String>) -> bool {
    match (there, mine) {
        (Some(there), Some(mine)) => {
            there != mine && !git.is_ancestor(there, mine).unwrap_or(false)
        }
        (there, mine) => there != mine,
    }
}

/// Takes into `state` the hosted value (`hosted`) of each of `moved`, refs the hosted remote
/// holds at another value than the tail last saw there, so the tail sends the origin's value
/// over it. G1073: first the origin keeps the value of each STRAY among them
/// ([`is_stray`], [`quarantine`]) and says it, so the origin's value loses nothing.
///
/// # Errors
///
/// The hosted remote did not send a stray's value, or the origin did not keep it.
fn take_hosted(
    git: &Git,
    url: &str,
    moved: &[String],
    hosted: &BTreeMap<String, String>,
    origin: &BTreeMap<String, String>,
    state: &mut BTreeMap<String, String>,
    tailed: &mut Tailed,
) -> Result<(), String> {
    let strays: BTreeSet<&String> = moved
        .iter()
        .filter(|name| !current(name) && is_stray(git, hosted.get(*name), origin.get(*name)))
        .collect();
    let kept: BTreeSet<&str> = strays
        .iter()
        .filter_map(|name| hosted.get(*name))
        .map(String::as_str)
        .collect();
    quarantine(git, url, &kept)?;
    for name in moved {
        let there = hosted.get(name);
        if strays.contains(name) {
            say_stray(name, there, origin.get(name));
            tailed.strays += 1;
        }
        match there {
            Some(oid) => state.insert(name.clone(), oid.clone()),
            None => state.remove(name),
        };
    }
    tailed.quarantined += kept.len();
    Ok(())
}

/// Says that another writer moved `name` on the hosted remote to `there` while the origin holds
/// `origin`, and what becomes of each value.
fn say_stray(name: &str, there: Option<&String>, origin: Option<&String>) {
    crate::stderr_line!(
        "bay origin: STRAY {name}: the hosted remote holds {}, the origin {}; {}the origin's value goes next",
        there.map_or("nothing", String::as_str),
        origin.map_or("nothing", String::as_str),
        there.map_or_else(String::new, |oid| format!(
            "it is kept at {}{oid}, and ",
            names::ORIGIN_STRAY
        )),
    );
}

/// What a tail pass did.
#[derive(Clone, Copy, Debug, Default)]
struct Tailed {
    /// Refs the hosted remote took.
    sent: usize,
    /// Refs another writer had moved on the hosted remote: the origin's value goes next pass,
    /// except the trunk's in `mirror` mode, which is never written over.
    strays: usize,
    /// G1073: values of those strays the origin keeps at
    /// [`names::ORIGIN_STRAY`]`<oid>` before the origin's value goes over them.
    quarantined: usize,
    /// Refs the hosted remote refused for another reason, left for [`REFUSED_BACKOFF`].
    refused: usize,
    /// G1115: pushes of the halves of batches the hosted remote refused whole, at most
    /// [`SPLIT_PUSHES`] a pass.
    split: usize,
    /// G1079: refs another writer created or moved forward on the hosted remote alone, which the
    /// origin took in a sweep ([`adopted`]).
    adopted: usize,
    /// G1116: refs the hosted remote listed again after their compaction, at the target their
    /// shard records, which the tail deletes there ([`adopted`]).
    compacted: usize,
    /// G1116: refs a sweep left because their hosted value was the one the tail's own write
    /// replaced there less than [`LISTING_LAG`] before.
    lagged: usize,
    /// Refs whose value the hosted remote does not yet hold.
    pending: usize,
    /// G1099: in `mirror` mode, writes another writer put on the hosted trunk that the origin's
    /// trunk took as they were ([`intake`]).
    trunk_taken: usize,
    /// G1099: such writes the origin's trunk took as a merge with its own value.
    trunk_merged: usize,
    /// G1003: in `mirror` mode, how long the hosted trunk has lagged the origin's, in seconds
    /// (0 when it holds it).
    trunk_lag_s: Option<u64>,
}

/// The tail of an origin in `tail`, `mirror` or `main` mode, kept across passes.
#[derive(Default)]
struct Tail {
    /// The origin's table list when a pass last left nothing to send.
    seen: Option<String>,
    /// Each ref left after a refusal, with when it is due again.
    refused: HashMap<String, Instant>,
    /// G1116: each ref the hosted remote took from the tail, with the value that write replaced
    /// there (`None` for a create) and when ([`LISTING_LAG`]).
    replaced: Replaced,
    /// G1003: what the tail knows of the hosted trunk in `mirror` mode.
    trunk: TrunkTail,
    /// G1178: when the hosted remote last took a runner's presence from the tail.
    presence_at: Option<Instant>,
}

/// G1116: [`Tail::replaced`].
type Replaced = HashMap<String, (Option<String>, Instant)>;

/// G1003: what the tail knows of the hosted trunk, kept across passes and in [`MIRROR_LAG`].
#[derive(Default)]
struct TrunkTail {
    /// Whether [`MIRROR_LAG`] was read, so a serve that starts again keeps the lag's start.
    read: bool,
    /// Since when (Unix seconds) the hosted trunk has lagged the origin's.
    behind_since: Option<u64>,
    /// G1150: when (Unix seconds) the last pass that saw the hosted remote hold the origin's trunk
    /// read that trunk: a lag that begins later starts there.
    held_at: Option<u64>,
    /// The hosted trunk's value when a write there that the origin does not hold refused the
    /// trunk.
    stray: Option<String>,
    /// What the hosted remote said when it refused the trunk for another reason.
    refusal: Option<String>,
    /// The record last written, and when.
    written: Option<(LagRecord, Instant)>,
    /// G1028: the record last published at [`names::ORIGIN_LAG`], and when.
    published: Option<(LagRecord, Instant)>,
    /// G1028: whether a pass outside `mirror` mode removed [`names::ORIGIN_LAG`].
    cleared: bool,
}

/// G1003: the record in [`MIRROR_LAG`].
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct LagRecord {
    trunk: String,
    /// The origin's trunk when the tail last passed.
    origin: Option<String>,
    /// What the tail last saw the hosted remote hold of the trunk.
    hosted: Option<String>,
    behind_since: Option<u64>,
    stray: Option<String>,
    refusal: Option<String>,
    /// When the tail last passed (Unix seconds).
    #[serde(default)]
    checked: u64,
    /// G1154: what the hosted remote's address answered when the tail's last pass reached no
    /// host there, so the pass sent nothing.
    #[serde(default)]
    unreached: Option<String>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn read_lag(dir: &Path) -> Option<LagRecord> {
    let text = std::fs::read_to_string(dir.join(MIRROR_LAG)).ok()?;
    serde_json::from_str(&text).ok()
}

/// G1028: writes `record`, checked now, as the message of a commit of the empty tree at
/// [`names::ORIGIN_LAG`]: a commit, so a clone that fetches no blobs reads it.
fn write_lag_ref(git: &Git, record: &LagRecord) -> Result<(), String> {
    let mut record = record.clone();
    record.checked = unix_now();
    let message = serde_json::to_string(&record).map_err(|error| error.to_string())?;
    let commit = mark_commit(git, &[], &message)?;
    git.run(&["update-ref", names::ORIGIN_LAG, &commit])
        .map_err(|error| error.message())?;
    Ok(())
}

/// G1028: brings [`names::ORIGIN_LAG`] from `repo`'s remote, or removes this store's copy when
/// the remote holds none: a status read that does not sweep calls it.
pub fn fetch_lag(repo: &crate::repo::Repo) {
    let refspec = format!("+{0}*:{0}*", names::ORIGIN_LAG);
    let _ = repo.git.run(&[
        "fetch",
        "-q",
        "--no-tags",
        "--prune",
        repo.remote(),
        &refspec,
    ]);
}

/// G1028: the trunk's lag as this store last brought it from its origin's
/// [`names::ORIGIN_LAG`], with `mine` the trunk this store holds, by the rule `bay doctor` reads
/// on the origin ([`judge_lag`]): `None` when the store holds no record, `unread` with why when
/// it holds one it cannot read.
#[must_use]
pub fn published_lag(git: &Git, mine: &str, now: u64) -> Option<Value> {
    let commit = match git.ref_target(names::ORIGIN_LAG) {
        Ok(found) => found?,
        Err(error) => return Some(json!({"unread": error.message()})),
    };
    let read = git
        .run(&["log", "-1", "--format=%B", &commit])
        .map_err(|error| error.message())
        .and_then(|text| {
            serde_json::from_str::<LagRecord>(&text).map_err(|error| error.to_string())
        });
    Some(match read {
        Ok(lag) => lag_row(&lag, Some(mine), now).0,
        Err(why) => json!({"unread": format!("the origin's lag record {commit}: {why}")}),
    })
}

/// What a tail pass does with the hosted remote in its round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach<'a> {
    /// It sends what the hosted remote lacks.
    Poll,
    /// G1079: it reads what the hosted remote holds first ([`adopted::sweep`]), then sends.
    Sweep,
    /// G1154: a call of the round reached no host there, which answered this: it sends nothing.
    Unreached(&'a str),
}

impl<'a> Reach<'a> {
    /// Whether the pass only sends what the hosted remote lacks, so a quiet origin sends nothing.
    fn polls(self) -> bool {
        self == Reach::Poll
    }

    /// The reach of a pass in a round that reached no host there (`unreached`), or that sweeps.
    fn of(unreached: Option<&'a str>, sweep: bool) -> Self {
        match unreached {
            Some(why) => Reach::Unreached(why),
            None if sweep => Reach::Sweep,
            None => Reach::Poll,
        }
    }
}

/// G1192: what a tail pass keeps on the hosted remote, besides what the origin's hook sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Kept<'a> {
    /// The trunk, in `mirror` and `main` mode.
    trunk: Option<&'a str>,
    /// Whether it keeps bay's records there: in every mode but `trunk`, where the tail deletes
    /// each one the hosted remote holds.
    records: bool,
}

impl<'a> Kept<'a> {
    /// What a pass of an origin in `mode` keeps, `trunk` its trunk ref.
    fn of(mode: Mode, trunk: &'a str) -> Self {
        Self {
            trunk: mode.mirrors().then_some(trunk),
            records: mode != Mode::Trunk,
        }
    }
}

impl Tail {
    /// Sends the hosted remote each tailed ref whose value it does not hold, by compare-and-swap on
    /// the value the origin last saw it hold. `keep.trunk` names the trunk in `mirror` and `trunk`
    /// mode, sent first ([`Tail::send_trunk`]); without `keep.records` the tail deletes each tailed
    /// ref there instead (G1192). A pass whose table list is the one the last quiet pass saw has
    /// nothing to send, unless a ref left after a refusal is due again. G1079: a pass that sweeps
    /// ([`Reach::Sweep`]) first takes what only another writer moved on the hosted remote
    /// ([`adopted::sweep`]), whatever the table list. G1154: a pass in a round that reached no host
    /// there ([`Reach::Unreached`]) sends nothing and notes the trunk's lag.
    fn pass(
        &mut self,
        git: &Git,
        dir: &Path,
        url: &str,
        keep: Kept,
        reach: Reach,
    ) -> Result<Tailed, String> {
        let trunk = keep.trunk;
        if trunk.is_none() {
            self.clear_lag(git);
        }
        let tables = std::fs::read_to_string(dir.join("reftable").join("tables.list")).ok();
        let path = dir.join(TAIL_STATE);
        let kept = read_state(&path);
        let now = Instant::now();
        let waited = self.refused.values().any(|due| *due <= now);
        if reach.polls() && kept.is_some() && tables.is_some() && tables == self.seen && !waited {
            if trunk.is_some() {
                self.keep_lag(dir, None);
                self.publish_lag(git);
            }
            return Ok(Tailed::default());
        }
        // The first tail state is [`enter_tail`]'s, written after the hosted
        // remote said the origin tails.
        let Some(mut state) = kept else {
            return Err(
                "the tail state is gone, so the origin works through from its next pass".to_owned(),
            );
        };
        // G1003: the state keeps only what the tail sends, so a trunk it sent in `mirror` mode is
        // never sent as a deletion once a person moved the origin back to `tail`.
        let sends = |name: &str| tailed(name) || trunk == Some(name);
        state.retain(|name, _| sends(name));
        let mut scope: Vec<&str> = OWNED.to_vec();
        scope.extend(trunk);
        // G1150: when the pass reads the origin's trunk, the time [`Tail::note_trunk`] keeps.
        let read_at = unix_now();
        let mut origin: BTreeMap<String, String> = held(git, &scope)?
            .into_iter()
            .filter(|(name, _)| sends(name))
            .collect();
        self.refused.retain(|_, due| now < *due);
        self.replaced
            .retain(|_, (_, at)| now.duration_since(*at) < LISTING_LAG);
        let mut tailed = Tailed::default();
        // G1079: the sweep goes first, so the origin's value goes over a stray it finds this pass.
        let mut hosted_trunk = None;
        let mut sent = match reach {
            Reach::Unreached(why) => Err(format!("the tail sent nothing: {why}")),
            Reach::Sweep => adopted::sweep(
                git,
                url,
                keep,
                &self.replaced,
                &mut origin,
                &mut state,
                &mut tailed,
            )
            .map(|found| hosted_trunk = found),
            Reach::Poll => Ok(()),
        };
        let mut due = differences(&origin, &state, &self.refused, keep.records);
        hold_presence(&mut due, self.presence_at, now);
        if sent.is_ok()
            && let Some(trunk) = trunk
        {
            let (mine, seen) = (origin.get(trunk).cloned(), state.get(trunk).cloned());
            if let Some(at) = due.iter().position(|u| u.name == trunk) {
                let update = due.remove(at);
                sent = self.send_trunk(git, url, update, &mut origin, &mut state, &mut tailed);
            } else if let Some(there) = hosted_trunk
                && mine == seen
                && let Some(mine) = mine
            {
                if seen.as_ref() == Some(&there) {
                    // G1099: the hosted trunk holds the origin's again, so no stray stands.
                    self.trunk.stray = None;
                } else if !self.refused.contains_key(trunk) {
                    // G1099: only another writer moved the hosted trunk. One the origin could not
                    // take waits its backoff, as a refused trunk does.
                    let update = Update {
                        name: trunk.to_owned(),
                        old: there,
                        new: mine,
                    };
                    sent = self.send_trunk_after(
                        git,
                        url,
                        &update,
                        &mut origin,
                        &mut state,
                        &mut tailed,
                    );
                }
            }
        }
        if sent.is_ok() {
            sent = self.send_refs(git, url, &due, &origin, &mut state, &mut tailed);
        }
        write_state(&path, &state)?;
        if let Some(trunk) = trunk {
            tailed.trunk_lag_s = Some(self.note_trunk(dir, trunk, &origin, &state, read_at, &sent));
            self.publish_lag(git);
        }
        sent?;
        let left = differences(&origin, &state, &self.refused, keep.records);
        // G1178: a presence held back is not pending; the pass that sends it reads its value then.
        tailed.pending = left.iter().filter(|update| !current(&update.name)).count();
        if left.is_empty() {
            self.seen = tables;
        }
        Ok(tailed)
    }

    /// Sends the hosted remote `due`, bay's refs, in batches, each by compare-and-swap. The tail
    /// takes the hosted value of a ref that moved there into `state` ([`take_hosted`]), so the
    /// origin's value goes next pass.
    ///
    /// # Errors
    ///
    /// The hosted remote did not answer.
    fn send_refs(
        &mut self,
        git: &Git,
        url: &str,
        due: &[Update],
        origin: &BTreeMap<String, String>,
        state: &mut BTreeMap<String, String>,
        tailed: &mut Tailed,
    ) -> Result<(), String> {
        let now = Instant::now();
        let mut moved = Vec::new();
        // G1115: a batch the hosted remote refused whole goes again as two halves, so a ref it
        // cannot take keeps back no other ref. The last batch is at the end, so the first pops.
        let mut batches: Vec<&[Update]> = due.chunks(TAIL_BATCH).rev().collect();
        while let Some(batch) = batches.pop() {
            let pushed = push(git, url, batch, false, GIT_NETWORK_TIMEOUT)?;
            if batch.len() > 1 && tailed.split + 2 <= SPLIT_PUSHES && refused_whole(batch, &pushed)
            {
                let (first, second) = batch.split_at(batch.len() / 2);
                batches.extend([second, first]);
                tailed.split += 2;
                continue;
            }
            let sent: HashSet<&String> = pushed.taken.iter().collect();
            for update in batch.iter().filter(|update| sent.contains(&update.name)) {
                if current(&update.name) {
                    self.presence_at = Some(now);
                }
                let was = (!absent(&update.old)).then(|| update.old.clone());
                self.replaced.insert(update.name.clone(), (was, now));
                if absent(&update.new) {
                    state.remove(&update.name);
                } else {
                    state.insert(update.name.clone(), update.new.clone());
                }
                tailed.sent += 1;
            }
            for (name, why) in pushed.rejected {
                if crate::git::ref_moved(&why) {
                    moved.push(name);
                } else {
                    crate::stderr_line!("bay origin: the hosted remote refused {name}: {why}");
                    self.refused.insert(name, now + REFUSED_BACKOFF);
                    tailed.refused += 1;
                }
            }
        }
        if moved.is_empty() {
            return Ok(());
        }
        let hosted = listing(git, url, false)?;
        take_hosted(git, url, &moved, &hosted, origin, state, tailed)
    }

    /// G1003: sends the hosted remote the origin's trunk as a fast-forward. A trunk the hosted
    /// remote refuses waits [`TRUNK_BACKOFF`]. G1099: one refused because another writer moved it
    /// there goes to [`Tail::send_trunk_after`].
    ///
    /// # Errors
    ///
    /// The hosted remote did not answer.
    fn send_trunk(
        &mut self,
        git: &Git,
        url: &str,
        mut update: Update,
        origin: &mut BTreeMap<String, String>,
        state: &mut BTreeMap<String, String>,
        tailed: &mut Tailed,
    ) -> Result<(), String> {
        let now = Instant::now();
        // The trunk rule keeps the origin's trunk; the tail never deletes the hosted one.
        if absent(&update.new) {
            self.refused
                .insert(update.name.clone(), now + TRUNK_BACKOFF);
            return Ok(());
        }
        let pushed = fast_forward(git, url, &update)?;
        if pushed.rejected.is_empty() {
            state.insert(update.name.clone(), update.new.clone());
            self.trunk.stray = None;
            self.trunk.refusal = None;
            tailed.sent += 1;
            return Ok(());
        }
        let refusals = pushed.refusals();
        let moved = pushed
            .rejected
            .iter()
            .any(|(_, why)| crate::git::ref_moved(why));
        let there = if moved {
            listing(git, url, true)?.remove(&update.name)
        } else {
            None
        };
        let Some(there) = there else {
            crate::stderr_line!(
                "bay origin: the hosted remote refused {}: {refusals}",
                update.name
            );
            self.refuse_trunk(&update.name, &refusals, tailed);
            return Ok(());
        };
        update.old = there;
        self.send_trunk_after(git, url, &update, origin, state, tailed)
    }

    /// G1099: takes `update.old`, a value another writer put on the hosted trunk, into the
    /// origin's trunk, which holds `update.new` ([`intake`]), and sends the hosted remote the
    /// merge that made, if one. What the origin cannot take is a STRAY: it is never written over,
    /// and the trunk waits [`TRUNK_BACKOFF`].
    ///
    /// # Errors
    ///
    /// The hosted remote did not answer the merge's push.
    fn send_trunk_after(
        &mut self,
        git: &Git,
        url: &str,
        update: &Update,
        origin: &mut BTreeMap<String, String>,
        state: &mut BTreeMap<String, String>,
        tailed: &mut Tailed,
    ) -> Result<(), String> {
        let (trunk, mine, there) = (&update.name, &update.new, &update.old);
        let seen = state.get(trunk).cloned();
        let why = match intake::intake(git, url, trunk, mine, seen.as_deref(), there) {
            Ok(intake::Intake::Taken) => {
                crate::stderr_line!(
                    "bay origin: {trunk} took {there}, which another writer put on the hosted remote"
                );
                origin.insert(trunk.clone(), there.clone());
                state.insert(trunk.clone(), there.clone());
                self.trunk.stray = None;
                self.trunk.refusal = None;
                tailed.trunk_taken += 1;
                return Ok(());
            }
            Ok(intake::Intake::Merged(merge)) => {
                crate::stderr_line!(
                    "bay origin: {trunk} took {there}, which another writer put on the hosted remote, by the merge {merge}"
                );
                origin.insert(trunk.clone(), merge.clone());
                state.insert(trunk.clone(), there.clone());
                tailed.trunk_merged += 1;
                // Sent once: a write that moved the hosted trunk again waits for a later pass.
                let merged = Update {
                    name: trunk.clone(),
                    old: there.clone(),
                    new: merge,
                };
                let pushed = fast_forward(git, url, &merged)?;
                if pushed.rejected.is_empty() {
                    state.insert(merged.name, merged.new);
                    self.trunk.stray = None;
                    self.trunk.refusal = None;
                    tailed.sent += 1;
                } else {
                    let refusals = pushed.refusals();
                    crate::stderr_line!(
                        "bay origin: the hosted remote refused {trunk}: {refusals}"
                    );
                    self.refuse_trunk(trunk, &refusals, tailed);
                }
                return Ok(());
            }
            // The next pass sends the trunk a landing moved.
            Ok(intake::Intake::Moved) => return Ok(()),
            Ok(intake::Intake::Left(why)) => why,
            Err(why) => {
                crate::stderr_line!("bay origin: {trunk} cannot take {there}: {why}");
                self.refuse_trunk(trunk, &why, tailed);
                return Ok(());
            }
        };
        crate::stderr_line!(
            "bay origin: STRAY {trunk}: the hosted remote holds {there}, which the origin's {mine} does not hold, and {why}; it is not written over, and the trunk waits"
        );
        self.refused
            .insert(trunk.clone(), Instant::now() + TRUNK_BACKOFF);
        self.trunk.stray = Some(there.clone());
        self.trunk.refusal = None;
        tailed.strays += 1;
        Ok(())
    }

    /// G1003: leaves the trunk, which the hosted remote refused for `why`, for [`TRUNK_BACKOFF`].
    fn refuse_trunk(&mut self, trunk: &str, why: &str, tailed: &mut Tailed) {
        self.refused
            .insert(trunk.to_owned(), Instant::now() + TRUNK_BACKOFF);
        self.trunk.stray = None;
        self.trunk.refusal = Some(why.chars().take(300).collect());
        tailed.refused += 1;
    }

    /// G1003: notes how long the hosted trunk has lagged the origin's, in seconds, and keeps
    /// [`MIRROR_LAG`]. `read_at` is when the pass read `origin`. G1150: a lag starts when the
    /// last pass that saw the hosted remote hold the origin's trunk read it, never when a later
    /// pass ends: a pass that waits minutes on a hosted remote that does not answer would
    /// otherwise move the start later, and the lag a reader sees would fall back while the
    /// hosted remote still lags. G1154: the pass's sends (`sent`) that reached no host there are
    /// kept as what its address answered.
    fn note_trunk(
        &mut self,
        dir: &Path,
        trunk: &str,
        origin: &BTreeMap<String, String>,
        state: &BTreeMap<String, String>,
        read_at: u64,
        sent: &Result<(), String>,
    ) -> u64 {
        let now = unix_now();
        if !self.trunk.read {
            self.trunk.read = true;
            if let Some(lag) = read_lag(dir) {
                self.trunk.behind_since = lag.behind_since;
                // A serve that starts again takes a record that held the trunk as its last hold.
                self.trunk.held_at =
                    (lag.behind_since.is_none() && lag.origin == lag.hosted).then_some(lag.checked);
            }
        }
        // G1099: a stray the sweep found while the origin's trunk had not moved is what the hosted
        // remote holds.
        let mine = origin.get(trunk);
        let hosted = self
            .trunk
            .stray
            .clone()
            .or_else(|| state.get(trunk).cloned());
        if mine == hosted.as_ref() {
            self.trunk.behind_since = None;
            self.trunk.held_at = Some(read_at);
            self.trunk.stray = None;
            self.trunk.refusal = None;
        } else {
            let since = self.trunk.held_at.unwrap_or(read_at).min(read_at);
            self.trunk.behind_since.get_or_insert(since);
        }
        self.keep_lag(
            dir,
            Some(LagRecord {
                trunk: trunk.to_owned(),
                origin: mine.cloned(),
                hosted,
                behind_since: self.trunk.behind_since,
                stray: self.trunk.stray.clone(),
                refusal: self.trunk.refusal.clone(),
                checked: 0,
                unreached: sent
                    .as_ref()
                    .err()
                    .filter(|why| crate::git::never_connected(why))
                    .cloned(),
            }),
        );
        self.trunk
            .behind_since
            .map_or(0, |since| now.saturating_sub(since))
    }

    /// G1003: writes [`MIRROR_LAG`] when `record` differs from the last one written, or the last
    /// write is [`HEARTBEAT`] old; `None` keeps the last record.
    fn keep_lag(&mut self, dir: &Path, record: Option<LagRecord>) {
        let now = Instant::now();
        let last = self.trunk.written.as_ref();
        let Some(mut record) = record.or_else(|| last.map(|(record, _)| record.clone())) else {
            return;
        };
        let same = last.is_some_and(|(written, _)| *written == record);
        let fresh = last.is_some_and(|(_, at)| now.duration_since(*at) < HEARTBEAT);
        if same && fresh {
            return;
        }
        let kept = record.clone();
        record.checked = unix_now();
        let path = dir.join(MIRROR_LAG);
        let writing = path.with_extension("new");
        let text = serde_json::to_string(&record).unwrap_or_default();
        let written =
            std::fs::write(&writing, text).and_then(|()| crate::durable::rename(&writing, &path));
        match written {
            Ok(()) => self.trunk.written = Some((kept, now)),
            Err(error) => crate::stderr_line!("bay origin: cannot write the trunk's lag: {error}"),
        }
    }

    /// G1028: publishes the record last kept in [`MIRROR_LAG`] at [`names::ORIGIN_LAG`], where a
    /// clone's status sweep reads it: when it differs from the record last published, or that
    /// one is [`LAG_PUBLISHED_EVERY`] old.
    fn publish_lag(&mut self, git: &Git) {
        let Some(record) = self
            .trunk
            .written
            .as_ref()
            .map(|(record, _)| record.clone())
        else {
            return;
        };
        let now = Instant::now();
        let fresh = self
            .trunk
            .published
            .as_ref()
            .is_some_and(|(published, at)| {
                *published == record && now.duration_since(*at) < LAG_PUBLISHED_EVERY
            });
        if fresh {
            return;
        }
        match write_lag_ref(git, &record) {
            Ok(()) => self.trunk.published = Some((record, now)),
            Err(why) => crate::stderr_line!("bay origin: cannot publish the trunk's lag: {why}"),
        }
    }

    /// G1028: removes [`names::ORIGIN_LAG`] once per serve outside `mirror` mode, so no reader
    /// takes the lag of an origin that no longer mirrors as current.
    fn clear_lag(&mut self, git: &Git) {
        if std::mem::replace(&mut self.trunk.cleared, true) {
            return;
        }
        let removed = match git.ref_target(names::ORIGIN_LAG) {
            Ok(Some(_)) => git.run(&["update-ref", "-d", names::ORIGIN_LAG]).map(drop),
            Ok(None) => Ok(()),
            Err(error) => Err(error),
        };
        if let Err(error) = removed {
            crate::stderr_line!(
                "bay origin: cannot remove the trunk's lag record: {}",
                error.message()
            );
        }
    }
}

/// G1115 (a fleet origin, 2026-12-08 to 12-10: 57,158 refusals; a batch of 200 refs failed whole on
/// each pass, `Internal Server Error`, while each ref but a few went in a smaller push): whether
/// the hosted remote refused every ref of `batch` and took none, and no ref had moved there. That
/// answers the push as a whole, as a fault of the hosted remote or a hook that declines the push
/// for one of its refs does, not each ref.
fn refused_whole(batch: &[Update], pushed: &Pushed) -> bool {
    pushed.taken.is_empty()
        && pushed.rejected.len() == batch.len()
        && !pushed
            .rejected
            .iter()
            .any(|(_, why)| crate::git::ref_moved(why))
}

/// Whether the hosted remote keeps `name`. G1417: without `records`, of bay's own refs it keeps
/// only the answer to a branch that was pushed there: that session reads no other remote.
fn kept_there(name: &str, records: bool) -> bool {
    records || !tailed(name) || name.starts_with(names::BRANCH)
}

/// The updates that bring `state` to `origin`, leaving the refs in `refused`. G1192: without
/// `records` the hosted remote keeps none of bay's records, so they bring each tailed ref there to
/// none, but what [`kept_there`] names.
fn differences(
    origin: &BTreeMap<String, String>,
    state: &BTreeMap<String, String>,
    refused: &HashMap<String, Instant>,
    records: bool,
) -> Vec<Update> {
    let names: BTreeSet<&String> = origin.keys().chain(state.keys()).collect();
    names
        .into_iter()
        .filter(|name| !refused.contains_key(*name))
        .filter_map(|name| {
            let new = origin.get(name).filter(|_| kept_there(name, records));
            let old = state.get(name);
            (new != old).then(|| Update {
                name: name.clone(),
                old: old.cloned().unwrap_or_default(),
                new: new.cloned().unwrap_or_default(),
            })
        })
        .collect()
}

/// Makes the origin at `dir` tail. It writes [`names::ORIGIN_TAILS`] to the hosted
/// remote at `url` first, then the first tail state: what the hosted remote holds of each ref
/// the tail sends. A push's hook reads the mode as it runs, so the origin takes no push in
/// `tail` mode before the hosted remote says that it tails.
///
/// # Errors
///
/// The hosted remote could not be read or did not take the ref, or the state could not be
/// written: the origin works through until a later pass makes it tail.
fn enter_tail(git: &Git, dir: &Path, url: &str) -> Result<(), String> {
    // G1003: a mark left from a mirror whose tail state a person removed is no longer true.
    if let Err(error) = std::fs::remove_file(dir.join(MIRROR))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("bay origin: cannot remove {MIRROR}: {error}"));
    }
    let hosted = listing(git, url, false)?;
    if !hosted.contains_key(names::ORIGIN_TAILS) {
        let mark = mark_commit(git, &[], "bay origin tails")?;
        let update = Update {
            name: names::ORIGIN_TAILS.to_owned(),
            old: String::new(),
            new: mark,
        };
        let pushed = push(git, url, &[update], false, GIT_NETWORK_TIMEOUT)?;
        if !pushed.rejected.is_empty() {
            return Err(format!(
                "the hosted remote did not take {}: {}",
                names::ORIGIN_TAILS,
                pushed.refusals()
            ));
        }
    }
    let state: BTreeMap<String, String> = hosted
        .into_iter()
        .filter(|(name, _)| tailed(name))
        .collect();
    write_state(&dir.join(TAIL_STATE), &state)
}

/// The identity (name, email) of the commits an origin writes.
const ORIGIN_WHO: (&str, &str) = ("bay origin", "origin@bay.invalid");

/// A commit of the empty tree by `bay origin` with `parents` and `message`: the value of a mark
/// on the hosted remote, of an answer of the relay, or of the trunk's lag record.
///
/// # Errors
///
/// Git could not write the tree or the commit.
fn mark_commit(git: &Git, parents: &[&str], message: &str) -> Result<String, String> {
    empty_commit(git, parents, message, ORIGIN_WHO)
}

/// G1073: a commit of the empty tree with `parents` and `message`, by `who` (name, email): an
/// origin's mark, or a machine's relay request ([`crate::relay::client`]).
///
/// # Errors
///
/// Git could not write the tree or the commit.
pub(crate) fn empty_commit(
    git: &Git,
    parents: &[&str],
    message: &str,
    who: (&str, &str),
) -> Result<String, String> {
    let tree = git
        .run_with(&["mktree"], &[], Some("".as_bytes()))
        .map_err(|error| error.message())?;
    commit_of(git, tree.trim(), parents, message, who)
}

/// A commit of `tree` with `parents` and `message`, by `who` (name, email).
///
/// # Errors
///
/// Git could not write the commit.
fn commit_of(
    git: &Git,
    tree: &str,
    parents: &[&str],
    message: &str,
    who: (&str, &str),
) -> Result<String, String> {
    let mut args = vec!["commit-tree", tree];
    for &parent in parents {
        args.extend(["-p", parent]);
    }
    args.extend(["--no-gpg-sign", "-m", message]);
    let (name, email) = who;
    let envs = [
        ("GIT_AUTHOR_NAME", name),
        ("GIT_AUTHOR_EMAIL", email),
        ("GIT_COMMITTER_NAME", name),
        ("GIT_COMMITTER_EMAIL", email),
    ];
    git.run_with(&args, &envs, None)
        .map(|commit| commit.trim().to_owned())
        .map_err(|error| error.message())
}

/// G1073: keeps [`names::RELAY_SERVED`] on the hosted remote at `url` as `relay`
/// says (`crate::relay::on`): created when it is missing, removed when the relay is off.
/// `written` or `removed` when this call changed it, `None` when it already stood so.
///
/// # Errors
///
/// The hosted remote did not answer or did not take the change: a later round tries again.
fn relay_mark(git: &Git, url: &str, relay: bool) -> Result<Option<&'static str>, String> {
    if !relay {
        let delete = format!(":{}", names::RELAY_SERVED);
        let (code, out, err) = git
            .run_status_for(&["push", "--porcelain", url, &delete], GIT_NETWORK_TIMEOUT)
            .map_err(|error| error.message())?;
        // A remote with no such ref says so: Git's client before it sends (`remote ref does not
        // exist`), or the remote as it takes the delete (`deleting a non-existent ref`).
        if err.contains("remote ref does not exist") || err.contains("deleting a non-existent ref")
        {
            return Ok(None);
        }
        if code == 0 {
            return Ok(Some("removed"));
        }
        return Err(format!(
            "the hosted remote did not remove {}: {}",
            names::RELAY_SERVED,
            if err.is_empty() { out } else { err }
        ));
    }
    let update = Update {
        name: names::RELAY_SERVED.to_owned(),
        old: String::new(),
        new: mark_commit(git, &[], "bay origin relays")?,
    };
    let pushed = push(git, url, &[update], false, GIT_NETWORK_TIMEOUT)?;
    if pushed.rejected.is_empty() {
        return Ok(Some("written"));
    }
    // A create of a name the hosted remote holds is refused as stale: the mark stands.
    if pushed
        .rejected
        .iter()
        .all(|(_, why)| why.contains("stale info"))
    {
        return Ok(None);
    }
    Err(format!(
        "the hosted remote did not take {}: {}",
        names::RELAY_SERVED,
        pushed.refusals()
    ))
}

/// G1003: makes the tailing origin at `dir` the authority for its trunk too (`mirror` mode). It adds
/// what the hosted remote at `url` holds of `trunk` to the tail state first, then writes
/// [`MIRROR`]: a push's hook reads the mode as it runs, so the tail knows the hosted trunk before
/// the first push the hook keeps from it. A push that sends the trunk between the two only makes
/// the tail's first send of it a fast-forward the hosted remote already holds.
///
/// # Errors
///
/// The hosted remote could not be read, or a file could not be written: the origin tails until a
/// later pass makes it mirror.
fn enter_mirror(git: &Git, dir: &Path, url: &str, trunk: &str) -> Result<(), String> {
    let path = dir.join(TAIL_STATE);
    let mut state = read_state(&path)
        .ok_or_else(|| "the tail state is gone, so the origin does not mirror".to_owned())?;
    match listing(git, url, true)?.remove(trunk) {
        Some(oid) => state.insert(trunk.to_owned(), oid),
        None => state.remove(trunk),
    };
    write_state(&path, &state)?;
    let mark = dir.join(MIRROR);
    let writing = mark.with_extension("new");
    std::fs::write(&writing, format!("{}\n", unix_now()))
        .and_then(|()| crate::durable::rename(&writing, &mark))
        .map_err(|error| format!("bay origin: cannot write {MIRROR}: {error}"))
}

/// Removes [`names::ORIGIN_TAILS`] from the hosted remote at `url` once the origin
/// works through it again, its one writer.
fn unmark(git: &Git, url: &str) -> Result<(), String> {
    let delete = format!(":{}", names::ORIGIN_TAILS);
    let (code, out, err) = git
        .run_status_for(&["push", "--porcelain", url, &delete], GIT_NETWORK_TIMEOUT)
        .map_err(|error| error.message())?;
    if code != 0 {
        return Err(format!(
            "the hosted remote did not remove {}: {}",
            names::ORIGIN_TAILS,
            if err.is_empty() { out } else { err }
        ));
    }
    Ok(())
}

/// `bay host serve <path>`: keeps the origin at `path` and its hosted remote current (module docs)
/// until stopped. `once` makes one whole pass and reports it.
#[must_use]
pub fn serve(path: &Path, once: bool) -> BayResult {
    run_serve(path, once).unwrap_or_else(BayResult::failed)
}

/// What one pass of `bay host serve` did.
#[derive(Default)]
struct Pass {
    mirrored: Option<Mirrored>,
    tailed: Option<Tailed>,
    /// `written` or `removed`, when the pass wrote or removed
    /// [`names::ORIGIN_TAILS`] on the hosted remote.
    tails_mark: Option<&'static str>,
    /// G1073: `written` or `removed`, when the pass wrote or removed [`names::RELAY_SERVED`].
    relay_mark: Option<&'static str>,
    /// G1192: `written` or `removed`, when the pass wrote or removed [`names::ORIGIN_TRUNK`].
    trunk_mark: Option<&'static str>,
    /// G1073: what the relay pass did, when one was due.
    relay: Option<relayed::Relayed>,
    /// G1166: what the peer step said: the role of an origin with a peer.
    peer: Option<Value>,
}

impl Pass {
    fn quiet(&self) -> bool {
        self.peer.is_none()
            && self.tails_mark.is_none()
            && self.relay_mark.is_none()
            && self.trunk_mark.is_none()
            && self.relay.is_none_or(relayed::Relayed::quiet)
            && self
                .mirrored
                .as_ref()
                .is_none_or(|m| m.taken + m.deleted + m.left == 0)
            && self.tailed.is_none_or(|t| {
                t.sent
                    + t.strays
                    + t.refused
                    + t.adopted
                    + t.compacted
                    + t.lagged
                    + t.trunk_taken
                    + t.trunk_merged
                    == 0
            })
    }

    fn detail(&self, path: &Path, upstream: &Upstream) -> Value {
        json!({
            "origin": path.display().to_string(),
            "upstream": shown(&upstream.url),
            "mode": upstream.mode.name(),
            "configured": upstream.configured.name(),
            "tails_mark": self.tails_mark,
            "relay_mark": self.relay_mark,
            "main_mark": self.trunk_mark,
            "relay": self.relay.map(relayed::Relayed::detail),
            "peer": self.peer,
            "mirrored": self.mirrored.as_ref().map(|m| json!({
                "taken": m.taken,
                "deleted": m.deleted,
                "strays": m.strays,
                "strays_by": m.strays_by,
                "left": m.left,
            })),
            "tailed": self.tailed.map(|t| json!({
                "sent": t.sent,
                "strays": t.strays,
                "quarantined": t.quarantined,
                "refused": t.refused,
                "split": t.split,
                "adopted": t.adopted,
                "compacted": t.compacted,
                "lagged": t.lagged,
                "pending": t.pending,
                "trunk_taken": t.trunk_taken,
                "trunk_merged": t.trunk_merged,
                "trunk_lag_s": t.trunk_lag_s,
            })),
        })
    }
}

/// G1003: how the hosted trunk of an origin in `mirror` mode stands, for `bay doctor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lagging {
    /// It holds the origin's trunk, or lags it less than [`LAG_DEGRADED_KEY`].
    No,
    /// It lags past [`LAG_DEGRADED_KEY`], or the tail has not passed for as long.
    Degraded,
    /// It lags past [`LAG_RED_KEY`], or holds a commit the origin's trunk does not: the note.
    Red(&'static str),
}

/// G1003: the trunk fields of doctor's origin row for the origin at `git`, `dir` its git
/// directory, and how the hosted trunk stands. It reads [`MIRROR_LAG`] and the origin's trunk
/// now, so a serve that stopped reads as a lag that grows.
#[must_use]
pub fn trunk_lag(git: &Git, dir: &Path) -> (Value, Lagging) {
    let trunk = trunk_ref(git);
    let mine = git
        .run(&["rev-parse", "--verify", "-q", &trunk])
        .ok()
        .map(|oid| oid.trim().to_owned())
        .filter(|oid| !oid.is_empty());
    judge_lag(
        read_lag(dir).as_ref(),
        mine.as_deref(),
        unix_now(),
        seconds(git, LAG_DEGRADED_KEY, 60).as_secs(),
        seconds(git, LAG_RED_KEY, 900).as_secs(),
    )
}

/// [`trunk_lag`] on what it read: `lag` the record, `mine` the origin's trunk, `now` in Unix
/// seconds. A trunk that moved since the record was written lags from the record's pass on.
fn judge_lag(
    lag: Option<&LagRecord>,
    mine: Option<&str>,
    now: u64,
    degraded_s: u64,
    red_s: u64,
) -> (Value, Lagging) {
    let Some(lag) = lag else {
        return (
            json!({"note": "no tail pass has written the trunk's lag: bay host serve has not run since the origin began to mirror"}),
            Lagging::Degraded,
        );
    };
    let (row, lag_s, checked_s) = lag_row(lag, mine, now);
    let lagging = if lag.stray.is_some() {
        Lagging::Red("the hosted remote's trunk holds a commit the origin's trunk does not")
    } else if lag_s > red_s {
        Lagging::Red("the hosted remote's trunk lags the origin's")
    } else if lag_s > degraded_s || checked_s > degraded_s || lag.unreached.is_some() {
        Lagging::Degraded
    } else {
        Lagging::No
    };
    (row, lagging)
}

/// The trunk fields of a lag row for `lag`, `mine` the origin's trunk as the reader holds it,
/// with the lag and how long ago the tail passed, in seconds. A trunk that moved since the record
/// was written lags from the record's pass on.
fn lag_row(lag: &LagRecord, mine: Option<&str>, now: u64) -> (Value, u64, u64) {
    let behind = mine != lag.hosted.as_deref();
    let lag_s = if behind {
        now.saturating_sub(lag.behind_since.unwrap_or(lag.checked))
    } else {
        0
    };
    let checked_s = now.saturating_sub(lag.checked);
    let row = json!({
        "name": lag.trunk,
        "lag_s": lag_s,
        "checked_s": checked_s,
        "stray": lag.stray,
        "refusal": lag.refusal,
        "unreached": lag.unreached,
    });
    (row, lag_s, checked_s)
}

/// A URL as bay shows it: without the credentials it may carry.
#[must_use]
pub fn shown(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => match rest.split_once('/') {
            Some((authority, path)) => match authority.rsplit_once('@') {
                Some((_, host)) => format!("{scheme}://{host}/{path}"),
                None => url.to_owned(),
            },
            None => url.to_owned(),
        },
        None => url.to_owned(),
    }
}

fn seconds(git: &Git, key: &str, default: u64) -> Duration {
    Duration::from_secs(
        git.config_get(key)
            .ok()
            .flatten()
            .and_then(|text| text.trim().parse().ok())
            .filter(|&seconds| seconds > 0)
            .unwrap_or(default),
    )
}

/// When each kind of pass is next due.
#[derive(Default)]
struct Due {
    polled: Option<Instant>,
    swept: Option<Instant>,
    /// G1073: whether the relay mark stands on the hosted remote, as the last round left it.
    relay_mark: Option<bool>,
    /// G1073: when the relay pass last ran.
    relay: Option<Instant>,
    /// G1120: the answers the hosted remote refused, each waiting before it goes again.
    declined: relayed::Declined,
    /// G1314: the slot whose reflogs were last expired.
    reflogs: Option<u64>,
    /// G1166: what the reads of the epoch found, and when they are due.
    peer: peer::Peering,
}

/// G1206: each git lock in the repository at `path` (at its top, in `refs/` and in `reftable/`)
/// last written before `went`. A ref write that ran when the directory went away failed at its
/// commit and left its lock in the moved directory; bay unlinks no lock (G128), so the serve names
/// each one.
pub(crate) fn locks_from_before(path: &Path, went: SystemTime) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let item = entry.path();
            if item.is_dir() {
                if folder.as_path() != path || item.ends_with("refs") || item.ends_with("reftable")
                {
                    folders.push(item);
                }
            } else if item.extension().is_some_and(|ext| ext == "lock")
                && entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|at| at < went)
            {
                found.push(item);
            }
        }
    }
    found.sort();
    found
}

/// How long a ref lock stays before bay calls it left behind: a ref write holds its lock for well
/// under a second, and one of a very large store for a few.
const REF_LOCK_LEFT: Duration = Duration::from_secs(60);

/// G1312 (seen 2026-12-25: a ref write killed as it wrote left `tables.list.lock`, and an origin
/// took no ref write for ten minutes while each caller read "cannot lock references"): each ref
/// lock of the repository at `path` that [`REF_LOCK_LEFT`] has passed over, with its age in
/// seconds. bay unlinks none (G128): it names them.
pub(crate) fn left_ref_locks(path: &Path) -> Vec<(PathBuf, u64)> {
    let now = SystemTime::now();
    let Some(before) = now.checked_sub(REF_LOCK_LEFT) else {
        return Vec::new();
    };
    locks_from_before(path, before)
        .into_iter()
        .filter(|lock| {
            lock.parent() != Some(path)
                || lock.ends_with("packed-refs.lock")
                || lock.ends_with("HEAD.lock")
        })
        .filter_map(|lock| {
            let written = lock.metadata().and_then(|meta| meta.modified()).ok()?;
            let age = now.duration_since(written).ok()?;
            Some((lock, age.as_secs()))
        })
        .collect()
}

/// G1312: `why` a round of the origin at `path` failed; when a ref lock stopped it, with each
/// lock a killed writer left.
fn with_left_locks(path: &Path, why: String) -> String {
    if !why.contains("cannot lock ref") {
        return why;
    }
    left_ref_locks(path)
        .iter()
        .fold(why, |mut why, (lock, age)| {
            let _ = write!(
                why,
                "; {} is {age} s old: a ref write that was killed left it, and git takes no ref write it covers until it is removed, once no git writes here",
                lock.display()
            );
            why
        })
}

fn run_serve(path: &Path, once: bool) -> Result<BayResult, String> {
    let git = Git::new(path);
    // G1387: a lock that a write left as this machine went down stops every ref write here.
    crate::mend::unlock_and_say(path, "bay origin");
    // G933: the origin's pre-receive hook judges the trunk rule, so an `update` hook left from
    // an older bay only costs each push a process for each ref.
    match crate::host::drop_update_hook(&git) {
        Ok(true) => {
            crate::stderr_line!(
                "bay origin: removed the update hook; pre-receive judges the trunk"
            );
        }
        Ok(false) => {}
        Err(why) => crate::stderr_line!("bay origin: the update hook stays: {why}"),
    }
    match serve_any_object(&git) {
        Ok(true) => crate::stderr_line!("bay origin: serves any object it holds by its id"),
        Ok(false) => {}
        Err(why) => crate::stderr_line!("bay origin: {ANY_WANT} stays unset: {why}"),
    }
    match reflog::off_pushes(&git) {
        Ok(true) => crate::stderr_line!("bay origin: expires old reflog entries itself"),
        Ok(false) => {}
        Err(why) => crate::stderr_line!("bay origin: a push still expires reflogs: {why}"),
    }
    let mut tail = Tail::default();
    let mut due = Due::default();
    // G892: a serving origin moves to a new bay between passes, as a runner does.
    let mut binary = crate::executor::OwnBinary::now("origin");
    // G1205: when the origin's directory went away, and since when.
    let mut gone: Option<Instant> = None;
    loop {
        // G1205: a serve does not exit while its directory is gone (a rename, a move, a disk not
        // yet mounted): a supervisor would start it again each few seconds. It waits, and on the
        // directory's return it begins again as a new serve would.
        if !once && !path.exists() {
            if gone.is_none() {
                crate::stderr_line!("bay origin: {} is gone: serve waits for it", path.display());
                gone = Some(Instant::now());
            }
            binary.between_passes();
            std::thread::sleep(TICK);
            continue;
        }
        if let Some(since) = gone.take() {
            crate::stderr_line!(
                "bay origin: {} is back after {} s: serve begins again",
                path.display(),
                since.elapsed().as_secs()
            );
            let went = SystemTime::now()
                .checked_sub(since.elapsed())
                .unwrap_or(UNIX_EPOCH);
            for lock in locks_from_before(path, went) {
                crate::stderr_line!(
                    "bay origin: {} is from before the directory went away: a ref write that ran then left it, and git takes no ref write it covers until it is removed, once no git runs here",
                    lock.display()
                );
            }
            tail = Tail::default();
            due = Due::default();
        }
        let mut upstream = upstream(&git, path)?.ok_or_else(|| {
            format!(
                "{} has no {UPSTREAM_KEY}: it is a host, not an origin",
                path.display()
            )
        })?;
        let mut pass = Pass::default();
        let round = serve_round(
            &git,
            path,
            &mut upstream,
            once,
            &mut tail,
            &mut due,
            &mut pass,
        )
        .map_err(|why| with_left_locks(path, why));
        reflog::pass(&git, once, &mut due.reflogs);
        if once {
            round?;
            return Ok(BayResult::ok(pass.detail(path, &upstream)));
        }
        match round {
            Ok(()) if pass.quiet() => {}
            Ok(()) => crate::stderr_line!("bay origin: {}", pass.detail(path, &upstream)),
            Err(why) => crate::stderr_line!("bay origin: {why}"),
        }
        binary.between_passes();
        std::thread::sleep(TICK);
    }
}

/// G1073: every serve, in any mode, says on its hosted remote whether it applies
/// relay requests, so the machines that cannot reach it write through it before it tails. A round
/// that could not say it says it the next round. G1154: what the hosted remote's address answered
/// when the call reached no host there.
fn mark_relay(git: &Git, url: &str, relay: bool, due: &mut Due, pass: &mut Pass) -> Option<String> {
    if due.relay_mark == Some(relay) {
        return None;
    }
    match relay_mark(git, url, relay) {
        Ok(changed) => {
            due.relay_mark = Some(relay);
            pass.relay_mark = changed;
            None
        }
        Err(why) => {
            crate::stderr_line!("bay origin: {why}");
            crate::git::never_connected(&why).then_some(why)
        }
    }
}

/// G1192: moves the origin at `path` into `main` mode once its config says so and its record is
/// quiet ([`trunk::due`]), or back to `mirror` mode once its config names another mode, in a round
/// that `reached` the hosted remote: `written` or `removed`, as it wrote or removed
/// [`names::ORIGIN_TRUNK`]. A pass in the new mode has work whatever the origin's table list
/// says, so `tail` forgets the list it saw. A move that fails is told and tried again next round.
fn trunk_turn(
    git: &Git,
    path: &Path,
    upstream: &mut Upstream,
    tail: &mut Tail,
    reached: bool,
) -> Option<&'static str> {
    let turned = match (upstream.mode, upstream.configured) {
        _ if !reached => return None,
        (Mode::Mirror, Mode::Trunk) => match trunk::due(git, path) {
            Ok(false) => return None,
            Ok(true) => trunk::enter(git, path, &upstream.url).map(|()| (Mode::Trunk, "written")),
            Err(why) => Err(why),
        },
        (Mode::Trunk, configured) if configured != Mode::Trunk => {
            trunk::leave(git, path, &upstream.url).map(|()| (Mode::Mirror, "removed"))
        }
        _ => return None,
    };
    match turned {
        Ok((mode, mark)) => {
            upstream.mode = mode;
            tail.seen = None;
            Some(mark)
        }
        Err(why) => {
            crate::stderr_line!("bay origin: {why}");
            None
        }
    }
}

/// One tick of `bay host serve`: the tail in `tail` mode, then whichever mirror is due. A
/// pass is due again a whole interval after it started, whether it worked or not.
fn serve_round(
    git: &Git,
    path: &Path,
    upstream: &mut Upstream,
    once: bool,
    tail: &mut Tail,
    due: &mut Due,
    pass: &mut Pass,
) -> Result<(), String> {
    // G1166: an origin with a peer serves only while it holds the epoch; it says nothing to the
    // hosted remote before it knows.
    match peer::round(git, path, &upstream.url, &mut due.peer, once)? {
        peer::Turn::Serve(said) => pass.peer = said,
        peer::Turn::Stop(said) => {
            pass.peer = said;
            return Ok(());
        }
    }
    let relay = crate::relay::on(git);
    // G1154: once a call of the round reaches no host on the hosted remote, the round makes no
    // other call there; each would wait the same connect timeout out.
    let mut unreached = mark_relay(git, &upstream.url, relay, due, pass);
    if upstream.mode == Mode::Through && upstream.configured != Mode::Through {
        enter_tail(git, path, &upstream.url)?;
        upstream.mode = Mode::Tail;
        pass.tails_mark = Some("written");
    }
    let trunk = trunk_ref(git);
    if upstream.mode == Mode::Tail && upstream.configured.mirrors() {
        enter_mirror(git, path, &upstream.url, &trunk)?;
        upstream.mode = Mode::Mirror;
    }
    pass.trunk_mark = trunk_turn(git, path, upstream, tail, unreached.is_none());
    let mode = upstream.mode;
    let now = Instant::now();
    let elapsed = |at: Option<Instant>, every: Duration| {
        once || at.is_none_or(|at| now.duration_since(at) >= every)
    };
    // G1073: the relay's requests go before the tail, so it sends what they
    // wrote, and their answers after it. A relay that fails leaves the mirror its turn.
    let mut relaying = None;
    if relay && unreached.is_none() && elapsed(due.relay, seconds(git, POLL_KEY, 5)) {
        due.relay = Some(now);
        match relayed::apply(git, path, &upstream.url) {
            Ok(applied) => relaying = Some(applied),
            Err(why) => {
                crate::stderr_line!("bay origin: {why}");
                unreached = crate::git::never_connected(&why).then_some(why);
            }
        }
        // A test build stops here as a serve killed between the apply and the answers would.
        if crate::version::TEST_HOOKS
            && std::env::var("BAY_TEST_RELAY_STOP").is_ok_and(|at| at == "applied")
        {
            return Err(
                "the round stopped after the relay applied (BAY_TEST_RELAY_STOP)".to_owned(),
            );
        }
    }
    // A tail that failed leaves the relay its answers: one goes only once the origin's state
    // holds what its request wrote ([`relayed::answer`]). G1079: a tail sweeps as often as a
    // serve that works through sweeps.
    let sweep = mode != Mode::Through
        && unreached.is_none()
        && elapsed(due.swept, seconds(git, SWEEP_KEY, 60));
    if sweep {
        due.swept = Some(now);
    }
    let tailed = (mode != Mode::Through).then(|| {
        let reach = Reach::of(unreached.as_deref(), sweep);
        tail.pass(git, path, &upstream.url, Kept::of(mode, &trunk), reach)
    });
    // G1166: the holder keeps its tail state where its peer copies it.
    if mode != Mode::Through
        && let Err(why) = due.peer.publish(git, path)
    {
        crate::stderr_line!("bay origin: {why}");
    }
    if let Some(mut applied) = relaying {
        if let Err(why) = relayed::answer(
            git,
            path,
            &upstream.url,
            mode,
            &trunk,
            &mut due.declined,
            &mut applied,
        ) {
            crate::stderr_line!("bay origin: the relay answered not every request: {why}");
        }
        pass.relay = Some(applied);
    }
    if let Some(tailed) = tailed {
        pass.tailed = Some(tailed?);
    }
    if let Some(why) = unreached {
        return Err(format!("the round mirrored nothing: {why}"));
    }
    if upstream.mode == Mode::Through && elapsed(due.swept, seconds(git, SWEEP_KEY, 60)) {
        due.swept = Some(now);
        due.polled = Some(now);
        let swept = mirror(
            git,
            path,
            &upstream.url,
            &[HEADS, names::BAY, names::NOTES],
            &|_| true,
        )?;
        let marked = swept.marked;
        pass.mirrored = Some(swept);
        // An origin that works through again says so to the peers of its fleet.
        if marked {
            unmark(git, &upstream.url)?;
            pass.tails_mark = Some("removed");
        }
    } else if elapsed(due.polled, seconds(git, POLL_KEY, 5)) {
        due.polled = Some(now);
        // G1003: an origin that mirrors never takes the hosted trunk, which lags its own.
        let wanted = |name: &str| !mode.mirrors() || name != trunk;
        pass.mirrored = Some(mirror(git, path, &upstream.url, &[HEADS], &wanted)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_push_that_writes_a_record_shard_sends_its_deletes_after_its_writes() {
        let update = |name: &str, old: &str, new: &str| Update {
            name: name.to_owned(),
            old: old.to_owned(),
            new: new.to_owned(),
        };
        let zero = "0".repeat(40);
        let shard = update("refs/bay/landed-index/7", "a1", "b2");
        let gone = update("refs/bay/landed/k65bdiyt", "c3", &zero);
        let request = update("refs/bay/requests/k65bdiyt", "d4", "");
        let trunk = update("refs/heads/main", "e5", "f6");
        assert_eq!(
            waves(&[gone.clone(), shard.clone(), request.clone()]),
            [vec![shard.clone()], vec![gone.clone(), request]]
        );
        // Any other push goes whole, a landing and a delete-only push among them (G966).
        assert_eq!(
            waves(&[gone.clone(), trunk.clone()]),
            [vec![gone.clone(), trunk]]
        );
        assert_eq!(waves(std::slice::from_ref(&gone)), [vec![gone]]);
        assert_eq!(waves(std::slice::from_ref(&shard)), [vec![shard]]);
    }

    #[test]
    fn a_stray_names_the_runner_whose_ref_it_is_and_else_its_namespace() {
        assert_eq!(stray_kind("refs/bay/log/exec-a"), "log/exec-a");
        assert_eq!(stray_kind("refs/bay/executor/exec-a"), "executor/exec-a");
        assert_eq!(stray_kind("refs/bay/changes/abc"), "changes");
        assert_eq!(stray_kind("refs/bay/queue-done/12/x"), "queue-done");
        assert_eq!(stray_kind("refs/notes/bay/evidence/x"), "notes/evidence");
        assert_eq!(stray_kind("refs/bay/registry"), "registry");
    }

    #[test]
    fn a_push_reads_as_the_refs_it_took_and_refused() {
        let out = "To /x/hosted.git\n*\tabc:refs/bay/changes/a\t[new reference]\n \tdef:refs/heads/main\t1..2\n-\t:refs/bay/live/m\t[deleted]\n!\tabc:refs/bay/queue/q\t[rejected] (stale info)\nDone\n";
        let pushed = Pushed::read(out);
        assert_eq!(
            pushed.taken,
            ["refs/bay/changes/a", "refs/heads/main", "refs/bay/live/m"]
        );
        assert_eq!(
            pushed.rejected,
            [(
                "refs/bay/queue/q".to_owned(),
                "[rejected] (stale info)".to_owned()
            )]
        );
        assert!(crate::git::ref_moved(&pushed.refusals()));
    }

    #[test]
    fn a_refusal_names_what_the_hosted_remote_said_then_the_ref_that_caused_it() {
        let out = "To /x/hosted.git\n!\tabc:refs/bay/changes/a\t[remote rejected] (failed)\n!\tdef:refs/heads/main\t[remote rejected] (missing necessary objects)\nDone\n";
        let err = "remote: \nremote: fatal: did not receive expected object def\nremote: fatal: did not receive expected object def\nerror: failed to push some refs to '/x/hosted.git'\n";
        let pushed = Pushed::read(out).heard(err);
        assert_eq!(pushed.said, ["fatal: did not receive expected object def"]);
        assert_eq!(
            pushed.refusals(),
            "it said: fatal: did not receive expected object def; refs/heads/main [remote rejected] (missing necessary objects), refs/bay/changes/a [remote rejected] (failed)"
        );
    }

    #[test]
    fn the_words_kept_of_a_refusal_name_the_rule_once_and_not_each_ref_it_refused() {
        let out = "!\tabc:refs/bay-relay-done/a/1\t[remote rejected] (pre-receive hook declined)\n!\tdef:refs/bay-relay-done/b/2\t[remote rejected] (pre-receive hook declined)\n";
        let err = "remote: error: GH013: Repository rule violations found for refs/bay-relay-done/a/1.\nremote: Review all repository rules at https://example.test/rules?ref=refs%2Fbay-relay-done%2Fa%2F1\nremote: error: GH013: Repository rule violations found for refs/bay-relay-done/b/2.\nremote: Review all repository rules at https://example.test/rules?ref=refs%2Fbay-relay-done%2Fb%2F2\nremote: \nremote: - Cannot push this file path.\n";
        let pushed = Pushed::read(out).heard(err);
        assert_eq!(
            pushed.said,
            [
                "error: GH013: Repository rule violations found for refs/bay-relay-done/a/1.",
                "Review all repository rules at https://example.test/rules?ref=refs%2Fbay-relay-done%2Fa%2F1",
                "- Cannot push this file path.",
            ]
        );
    }

    #[test]
    fn words_of_a_moved_ref_from_the_hosted_remote_never_make_a_refusal_read_moved() {
        let out = "!\tabc:refs/heads/main\t[remote rejected] (pre-receive hook declined)\n";
        let err =
            "remote: error: GH006: Protected branch update failed\nremote: hint: fetch first\n";
        let refusals = Pushed::read(out).heard(err).refusals();
        assert!(!crate::git::ref_moved(&refusals), "{refusals}");
        assert!(refusals.starts_with("it said: error: GH006"), "{refusals}");
        // A refusal that is a moved ref keeps every word.
        let out = "!\tabc:refs/heads/main\t[rejected] (stale info)\n";
        let refusals = Pushed::read(out).heard(err).refusals();
        assert!(refusals.contains("hint: fetch first"), "{refusals}");
    }

    #[test]
    fn a_push_the_hosted_remote_could_not_check_is_forwarded_again_and_no_other() {
        let missing = "!\tabc:refs/bay/changes/a\t[remote rejected] (failed)\n!\tdef:refs/heads/main\t[remote rejected] (missing necessary objects)\n";
        assert!(Pushed::read(missing).unchecked());
        let declined = "!\tabc:refs/bay/changes/a\t[remote rejected] (pre-receive hook declined)\n!\tdef:refs/heads/main\t[remote rejected] (pre-receive hook declined)\n";
        let gh009 = "remote: error: GH009: Git LFS object integrity could not be checked.\n";
        assert!(Pushed::read(declined).heard(gh009).unchecked());
        // A hosted remote's rule refuses the same way the next time.
        let gh013 = "remote: error: GH013: Repository rule violations found\n";
        assert!(!Pushed::read(declined).heard(gh013).unchecked());
        // A moved ref is the client's to read again.
        let moved = "!\tdef:refs/heads/main\t[rejected] (stale info)\n";
        assert!(!Pushed::read(moved).unchecked());
        let mixed = "!\tabc:refs/bay/changes/a\t[rejected] (stale info)\n!\tdef:refs/heads/main\t[remote rejected] (missing necessary objects)\n";
        assert!(!Pushed::read(mixed).unchecked());
        // A push the hosted remote took in part is not sent again.
        let part = "*\tabc:refs/bay/changes/a\t[new reference]\n!\tdef:refs/heads/main\t[remote rejected] (missing necessary objects)\n";
        assert!(!Pushed::read(part).unchecked());
        assert!(!Pushed::default().unchecked());
    }

    #[test]
    fn a_push_the_hosted_remote_refused_with_no_cause_is_forwarded_again() {
        let failed = "!\tabc:refs/bay/changes/a\t[remote rejected] (failed)\n!\tdef:refs/bay/intent/i/1\t[remote rejected] (failed)\n";
        assert!(!Pushed::read(failed).unchecked());
        assert_eq!(
            Pushed::read(failed).again(),
            Some("refused the push and said no cause")
        );
        // Its own words name a cause, which the next push meets again.
        let gh013 = "remote: error: GH013: Repository rule violations found\n";
        assert_eq!(Pushed::read(failed).heard(gh013).again(), None);
        // A ref with a cause makes the others collateral, not unexplained.
        let caused = "!\tabc:refs/bay/changes/a\t[remote rejected] (failed)\n!\tdef:refs/heads/main\t[remote rejected] (pre-receive hook declined)\n";
        assert_eq!(Pushed::read(caused).again(), None);
        // A push the hosted remote took in part is not sent again.
        let part = "*\tabc:refs/bay/changes/a\t[new reference]\n!\tdef:refs/bay/intent/i/1\t[remote rejected] (failed)\n";
        assert_eq!(Pushed::read(part).again(), None);
        let missing = "!\tabc:refs/bay/changes/a\t[remote rejected] (failed)\n!\tdef:refs/heads/main\t[remote rejected] (missing necessary objects)\n";
        assert_eq!(
            Pushed::read(missing).again(),
            Some("could not check the push")
        );
        assert_eq!(Pushed::default().again(), None);
    }

    #[test]
    fn a_batch_refused_whole_reads_as_one_answer_to_the_push() {
        let update = |name: &str| Update {
            name: name.to_owned(),
            old: String::new(),
            new: "abc".to_owned(),
        };
        let batch = [update("refs/bay/changes/a"), update("refs/bay/intent/i/1")];
        let failed = "!\tabc:refs/bay/changes/a\t[remote rejected] (Internal Server Error)\n!\tabc:refs/bay/intent/i/1\t[remote rejected] (Internal Server Error)\n";
        assert!(refused_whole(&batch, &Pushed::read(failed)));
        // A push the hosted remote took in part answered each ref.
        let part = "*\tabc:refs/bay/changes/a\t[new reference]\n!\tabc:refs/bay/intent/i/1\t[remote rejected] (Internal Server Error)\n";
        assert!(!refused_whole(&batch, &Pushed::read(part)));
        // A ref that moved there is read again, never split.
        let moved = "!\tabc:refs/bay/changes/a\t[rejected] (stale info)\n!\tabc:refs/bay/intent/i/1\t[remote rejected] (Internal Server Error)\n";
        assert!(!refused_whole(&batch, &Pushed::read(moved)));
    }

    #[test]
    fn the_tail_sends_bays_refs_but_not_what_is_live_on_a_machine() {
        assert!(tailed("refs/bay/changes/a"));
        assert!(tailed("refs/notes/bay/evidence/x"));
        assert!(!tailed("refs/bay/live/m"));
        assert!(!tailed("refs/bay/lease/l"));
        assert!(tailed("refs/bay/talk/a/b"));
        // G1178: a runner's presence goes, at most once every PRESENCE_TAIL.
        assert!(tailed("refs/bay/executor/e"));
        assert!(!tailed("refs/heads/main"));
    }

    #[test]
    fn the_tail_holds_a_presence_back_for_half_a_minute_after_it_sent_one() {
        let update = |name: &str| Update {
            name: name.to_owned(),
            old: String::new(),
            new: "abc".to_owned(),
        };
        let all = vec![update("refs/bay/executor/e"), update("refs/bay/changes/a")];
        let now = Instant::now();
        let names = |sent: Option<Instant>| {
            let mut due = all.clone();
            hold_presence(&mut due, sent, now);
            due.into_iter()
                .map(|update| update.name)
                .collect::<Vec<_>>()
        };
        // Never sent, or sent half a minute before: it goes with the rest.
        assert_eq!(names(None).len(), 2);
        let long_ago = now.checked_sub(PRESENCE_TAIL).unwrap();
        assert_eq!(names(Some(long_ago)).len(), 2);
        // Sent less than that before: only the rest goes.
        assert_eq!(names(Some(now)), ["refs/bay/changes/a"]);
    }

    #[test]
    fn a_shown_url_carries_no_credentials() {
        assert_eq!(
            shown("https://user:secret@example.invalid/o/r.git"),
            "https://example.invalid/o/r.git"
        );
        assert_eq!(shown("ssh://h/o/r.git"), "ssh://h/o/r.git");
        assert_eq!(shown("/srv/r.git"), "/srv/r.git");
    }

    #[test]
    fn a_mark_holds_its_refs_until_the_origin_takes_them() {
        let dir = tempfile::TempDir::new().unwrap();
        let sent = updates("0000 aaaa refs/bay/changes/a\nbbbb 0000 refs/heads/main\n");
        let mark = Mark::write(dir.path(), FORWARDING, &sent).unwrap();
        let busy = marks(dir.path(), FORWARDING);
        let aaaa = "aaaa".to_owned();
        assert!(forwarding(&busy, "refs/bay/changes/a", Some(&aaaa)));
        assert!(forwarding(&busy, "refs/heads/main", None));
        // A value no push sends is not left to a push.
        assert!(!forwarding(
            &busy,
            "refs/bay/changes/a",
            Some(&"cccc".to_owned())
        ));
        assert!(!forwarding(&busy, "refs/bay/changes/a", None));
        assert!(!forwarding(&busy, "refs/heads/main", Some(&aaaa)));
        post_receive(dir.path(), "0000 aaaa refs/bay/changes/a\n");
        assert_eq!(
            marks(dir.path(), FORWARDING).len(),
            2,
            "one ref is not taken yet"
        );
        post_receive(
            dir.path(),
            "0000 aaaa refs/bay/changes/a\nbbbb 0000 refs/heads/main\n",
        );
        assert!(marks(dir.path(), FORWARDING).is_empty());
        mark.remove();
    }

    #[test]
    fn a_mirrored_trunk_is_green_while_the_hosted_remote_holds_it_and_red_once_it_lags_or_strays() {
        let record = |hosted: &str, since: Option<u64>, stray: Option<&str>| LagRecord {
            trunk: "refs/heads/main".to_owned(),
            origin: Some("aaaa".to_owned()),
            hosted: Some(hosted.to_owned()),
            behind_since: since,
            stray: stray.map(str::to_owned),
            refusal: None,
            checked: 1_000,
            unreached: None,
        };
        let judge = |lag: Option<&LagRecord>, mine: &str, now: u64| {
            judge_lag(lag, Some(mine), now, 60, 900).1
        };
        // The hosted remote holds the origin's trunk.
        let held = record("aaaa", None, None);
        assert_eq!(judge(Some(&held), "aaaa", 1_005), Lagging::No);
        // The serve stopped: the record is old, and nothing lags yet.
        assert_eq!(judge(Some(&held), "aaaa", 1_100), Lagging::Degraded);
        // A landing since the record: it lags from the record's pass on.
        assert_eq!(judge(Some(&held), "bbbb", 1_030), Lagging::No);
        assert_eq!(judge(Some(&held), "bbbb", 1_061), Lagging::Degraded);
        assert!(matches!(judge(Some(&held), "bbbb", 1_901), Lagging::Red(_)));
        // The tail saw it lag from its own start.
        let behind = record("cccc", Some(500), None);
        let (row, lagging) = judge_lag(Some(&behind), Some("aaaa"), 1_005, 60, 900);
        assert_eq!(row["lag_s"], 505, "{row}");
        assert_eq!(lagging, Lagging::Degraded);
        // A stray is red at once.
        let stray = record("cccc", Some(1_000), Some("dddd"));
        assert!(matches!(
            judge(Some(&stray), "aaaa", 1_001),
            Lagging::Red(_)
        ));
        // No record: no tail pass since the origin began to mirror.
        assert_eq!(judge(None, "aaaa", 1_001), Lagging::Degraded);
    }

    #[test]
    fn the_trunks_lag_record_reads_as_it_was_written() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("bay")).unwrap();
        let mut tail = Tail::default();
        let origin: BTreeMap<String, String> =
            [("refs/heads/main".to_owned(), "bbbb".to_owned())].into();
        let state: BTreeMap<String, String> =
            [("refs/heads/main".to_owned(), "aaaa".to_owned())].into();
        let lag = tail.note_trunk(
            dir.path(),
            "refs/heads/main",
            &origin,
            &state,
            unix_now(),
            &Ok(()),
        );
        assert_eq!(lag, 0, "it began to lag now");
        let record = read_lag(dir.path()).unwrap();
        assert_eq!(record.origin.as_deref(), Some("bbbb"));
        assert_eq!(record.hosted.as_deref(), Some("aaaa"));
        assert!(record.behind_since.is_some());
        assert!(record.checked > 0);
        // A serve that starts again keeps the lag's start.
        let mut again = Tail::default();
        again.note_trunk(
            dir.path(),
            "refs/heads/main",
            &origin,
            &state,
            unix_now(),
            &Ok(()),
        );
        assert_eq!(
            read_lag(dir.path()).unwrap().behind_since,
            record.behind_since
        );
        // The hosted remote took it.
        again.note_trunk(
            dir.path(),
            "refs/heads/main",
            &origin,
            &origin,
            unix_now(),
            &Ok(()),
        );
        assert_eq!(read_lag(dir.path()).unwrap().behind_since, None);
    }

    #[test]
    fn a_trunk_lag_starts_at_the_last_hold_however_long_the_passes_after_it_wait() {
        // G1150: the hosted remote stops answering. Each pass then waits minutes for it, and ends
        // long after it read the origin's trunk; the lag a reader sees never falls back.
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("bay")).unwrap();
        let main = |value: &str| -> BTreeMap<String, String> {
            [("refs/heads/main".to_owned(), value.to_owned())].into()
        };
        let now = unix_now();
        let mut tail = Tail::default();
        // The last pass that saw the hosted remote hold the trunk read it 1000 s ago.
        tail.note_trunk(
            dir.path(),
            "refs/heads/main",
            &main("aaaa"),
            &main("aaaa"),
            now - 1_000,
            &Ok(()),
        );
        assert_eq!(read_lag(dir.path()).unwrap().behind_since, None);
        // A landing; the next pass read the trunk 600 s ago and could not send it.
        let lag = tail.note_trunk(
            dir.path(),
            "refs/heads/main",
            &main("bbbb"),
            &main("aaaa"),
            now - 600,
            &Ok(()),
        );
        assert!(lag >= 1_000, "the lag starts at the last hold: {lag}");
        assert_eq!(
            read_lag(dir.path()).unwrap().behind_since,
            Some(now - 1_000)
        );
        // A later pass keeps that start.
        tail.note_trunk(
            dir.path(),
            "refs/heads/main",
            &main("cccc"),
            &main("aaaa"),
            now - 10,
            &Ok(()),
        );
        let record = read_lag(dir.path()).unwrap();
        assert_eq!(record.behind_since, Some(now - 1_000));
        assert!(matches!(
            judge_lag(Some(&record), Some("cccc"), unix_now(), 60, 900).1,
            Lagging::Red(_)
        ));
        // A serve that starts again keeps it too, and once the hosted remote holds the trunk the
        // next lag starts at that pass.
        let mut again = Tail::default();
        again.note_trunk(
            dir.path(),
            "refs/heads/main",
            &main("cccc"),
            &main("aaaa"),
            now - 5,
            &Ok(()),
        );
        assert_eq!(
            read_lag(dir.path()).unwrap().behind_since,
            Some(now - 1_000)
        );
        again.note_trunk(
            dir.path(),
            "refs/heads/main",
            &main("cccc"),
            &main("cccc"),
            now - 4,
            &Ok(()),
        );
        assert_eq!(read_lag(dir.path()).unwrap().behind_since, None);
        again.note_trunk(
            dir.path(),
            "refs/heads/main",
            &main("dddd"),
            &main("cccc"),
            now - 2,
            &Ok(()),
        );
        assert_eq!(read_lag(dir.path()).unwrap().behind_since, Some(now - 4));
        // A serve that starts again on a record that held the trunk starts a lag no later than
        // its own read.
        again.note_trunk(
            dir.path(),
            "refs/heads/main",
            &main("dddd"),
            &main("dddd"),
            now - 1,
            &Ok(()),
        );
        let mut third = Tail::default();
        third.note_trunk(
            dir.path(),
            "refs/heads/main",
            &main("eeee"),
            &main("dddd"),
            now,
            &Ok(()),
        );
        let since = read_lag(dir.path()).unwrap().behind_since;
        assert!(since.is_some_and(|since| since <= now), "{since:?}");
    }

    #[test]
    fn the_tail_state_reads_as_it_was_written() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join(TAIL_STATE);
        assert!(read_state(&path).is_none());
        let state: BTreeMap<String, String> = [
            ("refs/bay/changes/a".to_owned(), "aaaa".to_owned()),
            ("refs/notes/bay/evidence/x".to_owned(), "bbbb".to_owned()),
        ]
        .into();
        write_state(&path, &state).unwrap();
        assert_eq!(read_state(&path), Some(state.clone()));
        let origin: BTreeMap<String, String> = [
            ("refs/bay/changes/a".to_owned(), "cccc".to_owned()),
            ("refs/bay/changes/b".to_owned(), "dddd".to_owned()),
        ]
        .into();
        let due = differences(&origin, &state, &HashMap::new(), true);
        let named: Vec<(&str, &str, &str)> = due
            .iter()
            .map(|u| (u.name.as_str(), u.old.as_str(), u.new.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("refs/bay/changes/a", "aaaa", "cccc"),
                ("refs/bay/changes/b", "", "dddd"),
                ("refs/notes/bay/evidence/x", "bbbb", ""),
            ]
        );
    }
}
