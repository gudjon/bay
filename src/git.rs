//! Thin wrapper around the `git` executable.
//!
//! Bay shells out to `git` instead of linking libgit2 or gitoxide, so it
//! handles every repository format the installed Git does. Git 3.0 makes
//! SHA-256 object IDs and the reftable ref backend the defaults. Never assume
//! 40-character object IDs, and never read `.git/refs` directly; ask Git.
//!
//! Every call stops at [`crate::result::GIT_CALL_TIMEOUT`].
//!
//! G171: a test build counts its Git spawns. With `BAY_TEST_GIT_TRACE` naming a file, each
//! `git` this process runs appends one JSON line there when it ends: its subcommand, its
//! arguments, its duration in microseconds from spawn to exit, its end in microseconds since the
//! Unix epoch (so a test can tell two spawns overlapped), and its exit code (`null` when
//! killed). A release build (`BAY_RELEASE_VERSION` set at build time) never reads the variable.
//!
//! G200: a handle lists its repository's config once ([`Git::config_get`]) and answers bay's
//! own keys from that list until any `git config` write in this process; the common
//! directory of a directory is asked once per process ([`Git::common_dir`]).
//!
//! G104b: no call fetches an object on its own. In a partial clone (the shared blob-less
//! cache) Git would fetch any object a read touches and the store lacks, one round trip each,
//! so a walk or a diff over undeclared paths would pull their blobs onto the machine (G212).
//! Every call runs with `GIT_NO_LAZY_FETCH=1`: a missing object is an error bay reports. A read
//! that names its objects (`cat-file <type> <name>`, `cat-file --batch` of names, `notes show`)
//! asks for them by name: when the store lacks one, bay fetches exactly those objects in one
//! `git fetch --stdin` from the promisor remote, the form Git's own promisor code uses, and
//! reads again once. A handle made by [`Git::fetching`] lets Git fetch what it writes or
//! merges: a view's declared files, a merge, a materialized tree. A fetch that brings blobs may
//! fetch the delta bases its thin pack names (G432). No call that may fetch writes the
//! commit-graph or starts Git's auto maintenance (`NO_GRAPH_WRITE`, G1102). Git before 2.45
//! ignores the variable; the shared cache needs 2.48, so below it no store
//! should have a promisor remote, and one that does fetches lazily as before.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::Instant;

use crate::result::{GIT_CALL_TIMEOUT, GIT_NETWORK_TIMEOUT};

/// The options before a call that writes a work tree ([`Git::writing_tree`]): no CRLF
/// conversion of the box's `core.autocrlf`, and long paths on Git for Windows (a key other Gits
/// do not read).
pub const TREE_WRITES: [&str; 4] = ["-c", "core.autocrlf=false", "-c", "core.longpaths=true"];

/// G1102: the options before a call that may fetch an object the store lacks. A fetch writes
/// the commit-graph when `fetch.writeCommitGraph` is set, as G193 sets it in a clone. A fetch
/// that Git starts for a lazy read also runs Git's auto maintenance (only bay's own fetches say
/// `--no-auto-maintenance`, G685), and its commit-graph task writes the graph too. The write
/// looks up each commit of the layers it merges, and Git fetches a commit that gc pruned from
/// the promisor remote, with the history it reaches. Given as `-c`, the settings hold for the
/// fetches Git starts for the call, and for what they start. A call that fetches nothing on its
/// own still writes the graph, and drops a pruned commit from it.
const NO_GRAPH_WRITE: [&str; 4] = [
    "-c",
    "fetch.writeCommitGraph=false",
    "-c",
    "maintenance.auto=false",
];

/// G1156 (a gate's red, 2026-12-12: a bisect of four probes a round ended with no report, in the
/// reftable format only): how long a ref write waits for a reftable store's table list lock, set
/// on every call and in an origin's config. Every ref write of a reftable store locks that one
/// file, whatever ref it writes, and Git waits 100 ms for it: a lock held 500 ms failed a write
/// after 145 ms with `cannot lock references`, where this wait let it through at 523 ms. On a busy
/// disk another writer of the store, such as a runner's presence beside its checks' records, can
/// hold the lock that long. The files backend locks each ref by itself and ignores the key.
pub const REFTABLE_LOCK_WAIT: (&str, &str) = ("reftable.lockTimeout", "5000");

pub struct Git {
    dir: PathBuf,
    /// `dir` is itself a bare repository. Git 3.0 sets `safe.bareRepository=explicit`,
    /// which stops discovering a bare repository from `-C`, so bay names it with `--git-dir`.
    bare_dir: bool,
    /// G104b: Git may fetch an absent object as this handle's calls read it ([`Git::fetching`]).
    lazy_fetch: bool,
    /// This handle's calls write a work tree byte for byte ([`Git::writing_tree`]).
    writes_tree: bool,
    /// 0.7.0: whether this handle's calls run in the quarantine of a push its hook judges.
    quarantine: Quarantine,
}

/// 0.7.0: where a handle's calls run when its process is a hook judging a push.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quarantine {
    /// In the push's quarantine, as Git starts the hook: the default of a hook's handles only
    /// ([`judging_a_push`]).
    Inherited,
    /// Reading the quarantine's objects, not marked as in it ([`Git::reading_quarantine`]).
    Objects,
    /// Outside it ([`Git::outside_quarantine`]); the default of every other process's handles.
    Left,
}

/// Item 325: whether this process is a hook Git started to judge a push ([`judging_a_push`]).
static JUDGING_A_PUSH: AtomicBool = AtomicBool::new(false);

/// Item 325 (seen 2026-11-25: one `bay status`, in a process whose environment
/// named another object directory with the store's own as its alternate, wrote 18 refs into a
/// shared store; their 150 objects went to that directory, which was then removed, and every
/// fetch of the store failed on them): marks this process as a hook Git started to judge a push,
/// whose handles run in the push's quarantine, as Git starts the hook. Every other process's
/// handles run outside any object directory its environment names, so each object a call
/// writes, and each object a ref it writes names, is in the store itself.
pub fn judging_a_push() {
    JUDGING_A_PUSH.store(true, Ordering::Relaxed);
}

/// G200: one `git config --list` of a handle, every entry in Git's order (the last value
/// wins), read when [`CONFIG_WRITES`] stood at `writes`.
struct Snapshot {
    writes: u64,
    entries: Vec<ConfigEntry>,
    /// Each config file the listing read, and the global ones that may appear, with what they
    /// were when listed: another process's `git config` (a key set while an executor runs)
    /// replaces its file, so a changed file lists again.
    files: Vec<(PathBuf, Option<FileStamp>)>,
}

/// What a config file was: its length, modification time and, on Unix, its inode (Git writes
/// a config file by renaming a new one over it).
pub(crate) type FileStamp = (u64, Option<std::time::SystemTime>, u64);

pub(crate) fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let inode = 0;
    Some((meta.len(), meta.modified().ok(), inode))
}

impl Snapshot {
    fn changed(&self) -> bool {
        self.files
            .iter()
            .any(|(path, stamp)| file_stamp(path) != *stamp)
    }
}

/// The global config files Git reads, whether or not they exist yet.
fn global_config_files() -> Vec<PathBuf> {
    if let Some(global) = std::env::var_os("GIT_CONFIG_GLOBAL") {
        return vec![PathBuf::from(global)];
    }
    let home = crate::platform::home().map(PathBuf::from);
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".config")));
    home.map(|home| home.join(".gitconfig"))
        .into_iter()
        .chain(xdg.map(|xdg| xdg.join("git/config")))
        .collect()
}

struct ConfigEntry {
    /// The key as Git lists it: section and name in lower case, a subsection as written.
    key: Vec<u8>,
    /// `None` for a key written with no `=`, which `git config --get` prints as empty.
    value: Option<Vec<u8>>,
    /// Written in the repository's own config file, which alone `git config --local` reads
    /// (it follows no include).
    local: bool,
}

/// G200: how many `git config` calls that may write this process has run. A snapshot read
/// before the latest one is read again.
static CONFIG_WRITES: AtomicU64 = AtomicU64::new(0);

/// The config snapshot of each directory a handle reads, shared by every handle on it.
static SNAPSHOTS: std::sync::LazyLock<Mutex<std::collections::HashMap<PathBuf, Option<Snapshot>>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// G969: the answer of one directory, held for the whole process once it is known. Two threads
/// that ask at once take turns, so the second takes the first one's answer (a measurement,
/// 2026-11-28: the side-by-side sections of one status each asked the same directory).
type Answer<T> = std::sync::Arc<Mutex<Option<T>>>;

/// G200: the common directory of each directory a handle asked, by the path it was given.
static COMMON_DIRS: Mutex<BTreeMap<PathBuf, Answer<String>>> = Mutex::new(BTreeMap::new());

/// G969: the work tree's top level of each directory a handle asked, by the path it was given.
static TOPLEVELS: Mutex<BTreeMap<PathBuf, Answer<Vec<u8>>>> = Mutex::new(BTreeMap::new());

/// The answer `answers` holds for `dir`, or `ask`'s, kept when it is one. A directory that is
/// gone is asked each time, so its error is Git's.
fn once_per_dir<T: Clone>(
    answers: &Mutex<BTreeMap<PathBuf, Answer<T>>>,
    dir: &Path,
    ask: impl FnOnce() -> Result<T, GitError>,
) -> Result<T, GitError> {
    if !dir.is_dir() {
        return ask();
    }
    let answer = answers
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(dir.to_path_buf())
        .or_default()
        .clone();
    let mut held = answer.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = held.as_ref() {
        return Ok(known.clone());
    }
    let asked = ask()?;
    *held = Some(asked.clone());
    Ok(asked)
}

/// 0.7.0: the bay origin of a store (`[origin]`): the calls it serves go there instead of to the
/// hosted remote. The hosted remote's URLs, as its config names them, are rewritten to the
/// origin's for those calls only (`url.<origin>.insteadOf`), so the remote keeps its name and its
/// tracking refs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    /// The origin's URL.
    pub origin: String,
    /// The hosted remote's URLs as its config names them (`remote.<name>.url` and `.pushurl`).
    pub hosted: Vec<String>,
    /// The trunk's branch name: the origin serves reads of it with reads of bay's refs.
    pub trunk: String,
}

/// The route of each store this process knows, by its common directory: `None` for a store
/// with no origin.
static ROUTES: std::sync::LazyLock<Mutex<std::collections::HashMap<PathBuf, Option<Route>>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// How long the calls of a store whose origin did not answer go to the hosted
/// remote before the store asks its origin again.
const ORIGIN_DOWN_FOR: std::time::Duration = std::time::Duration::from_secs(300);

/// Where the calls of a store whose origin did not answer go meanwhile ([`Git::past_origin`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Down {
    /// To the hosted remote, which the origin works through.
    Hosted,
    /// G1073: its writes go by the relay the origin serves on its hosted remote
    /// ([`crate::relay::client`]), and its reads go to the hosted remote.
    Relay,
    /// G1166: to the store origin's peer, which holds the epoch on the hosted remote
    /// ([`crate::origin::peer`]); its URL is in [`PEERS`].
    Peer,
}

/// A call of [`Git::output_of`] run by a route, or by none, within a bound.
type RunBy<'a> = dyn Fn(Option<&Route>, std::time::Duration) -> Result<Output, GitError> + 'a;

/// G1166: the peer origin the calls of each store go to while [`Down::Peer`], by common directory.
static PEERS: std::sync::LazyLock<Mutex<std::collections::HashMap<PathBuf, String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// G1166: `route` with the peer origin of the store whose common directory is `common` in its
/// origin's place; `None` when no peer is known.
fn peer_route(common: &Path, route: &Route) -> Option<Route> {
    let key = std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
    let peers = PEERS.lock().unwrap_or_else(PoisonError::into_inner);
    let origin = peers.get(&key)?.clone();
    Some(Route {
        origin,
        hosted: route.hosted.clone(),
        trunk: route.trunk.clone(),
    })
}

/// G1166: keeps `peer` as the peer origin of the store whose common directory is `common`.
fn remember_peer(common: &Path, peer: &str) {
    let key = std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
    PEERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, peer.to_owned());
}

/// The stores whose origin did not answer, by common directory: until when their
/// calls go past it, and where.
type DownStores = std::collections::HashMap<PathBuf, (Instant, Down)>;
static ORIGIN_DOWN: std::sync::LazyLock<Mutex<DownStores>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Where the calls of the store whose common directory is `common`, whose origin is `origin`,
/// go now: `None` to its origin, else past it, since the origin did not answer less than
/// [`ORIGIN_DOWN_FOR`] ago, in this process or (G1090) in one that recorded it for the store.
fn origin_down(common: &Path, origin: &str) -> Option<Down> {
    let key = std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
    let mut down = ORIGIN_DOWN.lock().unwrap_or_else(PoisonError::into_inner);
    match down.get(&key) {
        Some((until, way)) if *until > Instant::now() => return Some(*way),
        Some(_) => {
            down.remove(&key);
        }
        None => {}
    }
    let (left, way) = down_recorded(&key, origin)?;
    down.insert(key, (Instant::now() + left, way));
    Some(way)
}

/// Sends the calls of the store whose common directory is `common` past its origin `origin`, as
/// `way` says, for [`ORIGIN_DOWN_FOR`]; `None` sends them to the origin again. G1090: `shared`
/// records it for every bay process of the store ([`ORIGIN_DOWN_FILE`]); `None` removes that
/// record too.
fn set_down(common: &Path, origin: &str, way: Option<Down>, shared: bool) {
    let key = std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
    {
        let mut down = ORIGIN_DOWN.lock().unwrap_or_else(PoisonError::into_inner);
        match way {
            Some(way) => {
                down.insert(key.clone(), (Instant::now() + ORIGIN_DOWN_FOR, way));
            }
            None => {
                down.remove(&key);
            }
        }
    }
    if way.is_none() || shared {
        record_down(&key, origin, way);
    }
}

/// G1090 (seen 2026-12-08: a desk whose origin's name does not resolve paid a failed
/// lookup and a read of the hosted remote's marks in each bay process, since only the process
/// that asked kept the answer): the file in a store's `bay` folder that says where the calls of
/// each bay process of the store go while its origin's name does not resolve, `<way> <origin>`.
/// It holds for [`ORIGIN_DOWN_FOR`] after it was written.
const ORIGIN_DOWN_FILE: &str = "origin-down";

/// G1090: the words of a call whose origin's host name did not resolve here. Unlike a connection
/// the origin refused (a restart), it says something of this machine, so every process of the
/// store reads it ([`ORIGIN_DOWN_FILE`]).
const NAME_UNRESOLVED: &str = "Could not resolve host";

/// G1090: what [`ORIGIN_DOWN_FILE`] of the store at `common` says of its origin `origin`: how
/// long its calls still go past it, and where. `None` when there is no record, it names another
/// origin, or it is older than [`ORIGIN_DOWN_FOR`] or dated in the future.
fn down_recorded(common: &Path, origin: &str) -> Option<(std::time::Duration, Down)> {
    let file = common.join("bay").join(ORIGIN_DOWN_FILE);
    let written = std::fs::metadata(&file).ok()?.modified().ok()?;
    let left = ORIGIN_DOWN_FOR.checked_sub(written.elapsed().ok()?)?;
    let text = std::fs::read_to_string(&file).ok()?;
    // G1166: a second line names the peer that holds main, for `peer`.
    let (head, peer) = text.split_once('\n')?;
    let (way, named) = head.split_once(' ')?;
    if named != origin {
        return None;
    }
    let way = match way {
        "relay" => Down::Relay,
        "hosted" => Down::Hosted,
        "peer" => {
            remember_peer(
                common,
                Some(peer.trim_end_matches('\n')).filter(|peer| !peer.is_empty())?,
            );
            Down::Peer
        }
        _ => return None,
    };
    Some((left, way))
}

/// G1090: writes [`ORIGIN_DOWN_FILE`] of the store at `common` for its origin `origin` and
/// `way`, or removes it for `None`. Best effort: a store whose `bay` folder cannot be written
/// keeps the answer to this process.
fn record_down(common: &Path, origin: &str, way: Option<Down>) {
    let file = common.join("bay").join(ORIGIN_DOWN_FILE);
    let line = match way {
        Some(Down::Relay) => format!("relay {origin}\n"),
        Some(Down::Hosted) => format!("hosted {origin}\n"),
        Some(Down::Peer) => {
            let key = std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
            let peers = PEERS.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(peer) = peers.get(&key) else {
                return;
            };
            format!("peer {origin}\n{peer}\n")
        }
        None => {
            let _ = std::fs::remove_file(&file);
            return;
        }
    };
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::create_dir_all(common.join("bay")).is_err()
        || std::fs::write(&tmp, line).is_err()
        || crate::durable::rename_cache(&tmp, &file).is_err()
    {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Where a call to a remote goes ([`Git::way_for`]).
enum Way {
    /// Where its words say.
    Direct,
    /// To the store's origin.
    Origin(Route),
    /// G1073: a push, by the relay of the store's origin.
    Relay(Route),
}

/// G1073: what the hosted remote says of how the store's origin works ([`Git::markers`]).
#[derive(Clone, Debug)]
struct Markers {
    /// [`crate::names::ORIGIN_TAILS`]: the origin may hold what the hosted remote lacks.
    tails: bool,
    /// [`crate::names::RELAY_SERVED`]: the origin applies relay requests.
    relay: bool,
    /// G1166: [`crate::names::ORIGIN_EPOCH`]: the commit that names which origin holds main.
    epoch: Option<String>,
}

/// G1166: the words of a push an origin refused since another origin holds main now, `None` for
/// any other answer: the call goes past it as past an origin that did not answer.
fn followed_by(routed: bool, output: &Result<Output, GitError>) -> Option<String> {
    let code = crate::result::Reason::OriginNotHolder.code();
    match output {
        Ok(failed) if routed && !failed.status.success() => {
            let said = String::from_utf8_lossy(&failed.stderr);
            said.contains(code).then(|| said.into_owned())
        }
        _ => None,
    }
}

/// G1291: whether `git <args>` is a fetch by object id (`--stdin`) that its remote refused, by the
/// words `said`, for an object it does not hold or does not serve by its id.
fn unheld_by_id(args: &[&str], said: &str) -> bool {
    command_of(args) == Some("fetch")
        && args.contains(&"--stdin")
        && ["not our ref", "request for unadvertised object"]
            .iter()
            .any(|refusal| said.contains(refusal))
}

/// The words of a call its origin (`routed`) never answered, `None` for any other
/// answer. G1196: so are the words of a host that answered with no repository at the origin's
/// path ([`repository_missing`]).
fn unreached_by(routed: bool, output: &Result<Output, GitError>) -> Option<String> {
    match output {
        Ok(failed)
            if routed && !failed.status.success() && {
                let said = String::from_utf8_lossy(&failed.stderr);
                never_connected(&said) || repository_missing(&said)
            } =>
        {
            Some(String::from_utf8_lossy(&failed.stderr).into_owned())
        }
        _ => None,
    }
}

/// G1160: the words that begin the reason of a read its origin did not finish ([`stalled_by`]).
const ORIGIN_STALLED: &str = "the origin did not finish";

/// G1160 (seen 2026-12-12: on 2026-12-06 one box's ssh tunnel to its origin
/// connected and then stalled, and 5 of its 60 reads that day ran to their 30 s bound and failed,
/// since bay went past an origin only for a call that never connected): the reason a read that
/// the store's origin (`routed`) did not finish within its bound goes past the origin; `None`
/// for any other answer, and for a push, which the origin may have taken.
fn stalled_by(routed: bool, args: &[&str], output: &Result<Output, GitError>) -> Option<String> {
    match output {
        Err(GitError::Timeout { args: called, secs })
            if routed && command_of(args) != Some("push") =>
        {
            Some(format!("{ORIGIN_STALLED} git {called} in {secs} s"))
        }
        _ => None,
    }
}

/// The line of `why` that says why the origin is down, and whether that holds for every process
/// of the store: G1090, a name that does not resolve here; G1160, a read that stalled for its whole
/// bound, which each process would otherwise wait out again; G1196, a path that holds no
/// repository, which no process of the store finds there.
fn down_reason(why: &str) -> (&str, bool) {
    let first = why
        .lines()
        .find(|line| {
            never_connected(line) || repository_missing(line) || line.starts_with(ORIGIN_STALLED)
        })
        .unwrap_or("");
    (
        first,
        first.contains(NAME_UNRESOLVED)
            || first.starts_with(ORIGIN_STALLED)
            || repository_missing(first),
    )
}

/// Whether a call's answer says it reached no host ([`HOST_UNREACHED`]), so the
/// remote took nothing.
#[must_use]
pub fn never_connected(stderr: &str) -> bool {
    HOST_UNREACHED.iter().any(|words| stderr.contains(words))
}

/// G1196 (an origin drill, 2026-12-16: an origin's directory was moved away, and for four minutes
/// the runners of that origin failed and a client waited, though its peer held main, since bay
/// went past an origin only for a call that reached no host): the words Git says, for a local
/// path or at an ssh host, of a remote path that holds no repository.
const REPOSITORY_MISSING: &str = "does not appear to be a git repository";

/// G1196: whether a call's answer says its remote path holds no repository
/// ([`REPOSITORY_MISSING`]), so no Git ran there and the remote took nothing, a push too.
fn repository_missing(stderr: &str) -> bool {
    stderr.contains(REPOSITORY_MISSING)
}

/// Finds the route of a store from its common directory ([`resolve_routes_with`]).
pub type ResolveRoute = fn(&Path) -> Result<Option<Route>, String>;

/// Finds the route of a store no [`set_route`] named (set once by the binary; a library user
/// without it routes nothing).
static RESOLVE_ROUTE: OnceLock<ResolveRoute> = OnceLock::new();

/// Records the route of the store whose common directory is `common`; `None`: it has no origin.
pub fn set_route(common: &Path, route: Option<Route>) {
    let key = std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
    ROUTES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, route);
}

/// The route recorded for the store whose common directory is `common`, if any was.
#[must_use]
pub fn known_route(common: &Path) -> Option<Option<Route>> {
    let key = std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
    ROUTES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned()
}

/// Sets how a store no [`set_route`] named finds its route. The first call wins.
pub fn resolve_routes_with(resolve: ResolveRoute) {
    let _ = RESOLVE_ROUTE.set(resolve);
}

thread_local! {
    /// The stores whose route this thread is finding ([`route_of`]), so that a call the
    /// resolver makes to a remote never asks for the same route again.
    static RESOLVING: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Takes a store off [`RESOLVING`] when its resolver returns or unwinds.
struct Resolving(PathBuf);

impl Drop for Resolving {
    fn drop(&mut self) {
        RESOLVING.with_borrow_mut(|stores| stores.retain(|store| *store != self.0));
    }
}

/// The route of the store whose common directory is `common`: the one recorded, or else the one
/// the resolver finds, then recorded. A resolver that fails is asked again next time.
///
/// # Errors
///
/// The resolver fails, or a call it makes to a remote asks for the route it is finding: a
/// read of the store's config that a blob-less clone fetches by id is no such call
/// ([`through_origin`] with no trunk), so this is a resolver that reaches a remote another
/// way, refused at once rather than waiting on the read that asked.
fn route_of(common: &Path) -> Result<Option<Route>, String> {
    let key = std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
    if let Some(known) = ROUTES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
    {
        return Ok(known.clone());
    }
    let Some(resolve) = RESOLVE_ROUTE.get() else {
        return Ok(None);
    };
    if RESOLVING.with_borrow(|stores| stores.contains(&key)) {
        return Err(format!(
            "the route of {} was asked for by a call made while finding it",
            key.display()
        ));
    }
    RESOLVING.with_borrow_mut(|stores| stores.push(key.clone()));
    let resolving = Resolving(key.clone());
    let route = resolve(&key);
    drop(resolving);
    let route = route?;
    ROUTES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, route.clone());
    Ok(route)
}

/// The environment that rewrites each hosted URL of `route` to its origin, after any config
/// this process was itself given in its environment (`GIT_CONFIG_COUNT`).
fn route_env(route: &Route) -> Vec<(String, String)> {
    let given = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|count| count.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut env = Vec::with_capacity(route.hosted.len() * 2 + 1);
    for (at, hosted) in route.hosted.iter().enumerate() {
        env.push((
            format!("GIT_CONFIG_KEY_{}", given + at),
            format!("url.{}.insteadOf", route.origin),
        ));
        env.push((format!("GIT_CONFIG_VALUE_{}", given + at), hosted.clone()));
    }
    env.push((
        "GIT_CONFIG_COUNT".to_owned(),
        (given + route.hosted.len()).to_string(),
    ));
    env
}

/// G734: each remote read [`Git::read_ahead`] started, by its handle's directory and arguments,
/// until the first call with the same arguments takes its answer.
type ReadAhead = thread::JoinHandle<Result<Vec<u8>, GitError>>;
type ReadsAhead = std::collections::HashMap<(PathBuf, Vec<String>), ReadAhead>;
static READ_AHEAD: std::sync::LazyLock<Mutex<ReadsAhead>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

thread_local! {
    /// Whether this thread runs a read of [`Git::read_ahead`], which never waits for itself.
    static READING_AHEAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One read of a ref in a git directory: the directory and the call's arguments.
type RefRead = (PathBuf, Vec<String>);

/// G706 (a measurement, 2026-11-12: a hook before each tool call ran 15 Git calls, 9 of them
/// the same reads of the trunk's name and tip): the ref reads of a hook process, kept from its
/// first read until it runs a Git command that may move a ref. `None` outside a hook. G969: each
/// read's answer is a cell its first reader fills, so a thread that asks while another reads waits
/// for that answer (a measurement, 2026-11-28: five threads of one listing read the registry's
/// tip in the same 4 ms).
static HOOK_READS: Mutex<Option<BTreeMap<RefRead, Answer<Vec<u8>>>>> = Mutex::new(None);

/// G709 (a measurement, 2026-11-13: one `bay status <change>` ran 266 Git calls, about 150 of
/// them one `cat-file` each for a talk's entries and its root commit): objects read ahead in one
/// `cat-file --batch` ([`Git::preload`]), by directory and the name read: a full object id, or
/// one and `~<n>`. An object never changes, so a kept one is right in any process.
/// One object [`OBJECTS`] keeps: its directory and the name read, and its type and content.
type Kept = std::collections::HashMap<(PathBuf, String), (String, Vec<u8>)>;

/// One answer of `cat-file --batch`: the header (`<id> <type> <size>`) and the content, or
/// `None` for a name that holds no object.
type BatchAnswer = Option<(String, Vec<u8>)>;

static OBJECTS: std::sync::LazyLock<Mutex<Kept>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// G975: the id (hex) of the entry `name` in a raw tree object, whose entries are
/// `<mode> <name>\0<id>` with ids of `id_bytes` bytes; `None` when it names none.
fn tree_entry(tree: &[u8], name: &[u8], id_bytes: usize) -> Option<String> {
    tree_item(tree, name, id_bytes).map(|(_, id)| id)
}

/// G1095: the entry `name` in a raw tree object ([`tree_entry`]): whether it is a tree, and
/// its id (hex); `None` when the tree names none.
fn tree_item(tree: &[u8], name: &[u8], id_bytes: usize) -> Option<(bool, String)> {
    use std::fmt::Write as _;

    let mut rest = tree;
    while let Some(space) = rest.iter().position(|&byte| byte == b' ') {
        let entry = &rest[space + 1..];
        let nul = entry.iter().position(|&byte| byte == 0)?;
        let id = entry.get(nul + 1..nul + 1 + id_bytes)?;
        if &entry[..nul] == name {
            let hex = id.iter().fold(String::new(), |mut hex, byte| {
                let _ = write!(hex, "{byte:02x}");
                hex
            });
            return Some((&rest[..space] == b"40000", hex));
        }
        rest = &entry[nul + 1 + id_bytes..];
    }
    None
}

/// The most objects [`OBJECTS`] keeps; past it, it starts again empty.
const OBJECTS_KEPT: usize = 20_000;

/// G1095: a tree [`Git::trees`] read: the bytes of an object id in it, and its raw entries.
type KeptTree = std::sync::Arc<(usize, Vec<u8>)>;

/// G1095: the trees named for good this process read to resolve names ([`Git::walk_trees`]),
/// by directory and the name read, with the bytes they hold. A tree never changes, so a kept
/// one is right in any process.
type Trees = (
    usize,
    std::collections::HashMap<(PathBuf, String), KeptTree>,
);
static TREES: std::sync::LazyLock<Mutex<Trees>> =
    std::sync::LazyLock::new(|| Mutex::new((0, std::collections::HashMap::new())));

/// The most bytes of trees [`TREES`] keeps; past it, it starts again empty. A tree of more
/// than a sixty-fourth of it is not kept.
const TREES_KEPT_BYTES: usize = 32 << 20;

/// Whether `name` names one object for good: a full hex object id, alone or with `~<n>`.
fn fixed_name(name: &str) -> bool {
    let (id, back) = name.split_once('~').unwrap_or((name, "0"));
    matches!(id.len(), 40 | 64)
        && id.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !back.is_empty()
        && back.bytes().all(|byte| byte.is_ascii_digit())
}

/// G719: whether `name` names one object for good: a full hex object id, then any of `~<n>`,
/// `^<n>` or `^`, then `^{tree}` (G975) or at most one `:<path>`. No ref is read to resolve it.
fn fixed_object(name: &str) -> bool {
    let rev = match name.split_once(':') {
        Some((_, "")) => return false,
        Some((rev, _)) => rev,
        None => name.strip_suffix("^{tree}").unwrap_or(name),
    };
    let (id, mut walk) = rev.split_at(rev.find(['~', '^']).unwrap_or(rev.len()));
    if !matches!(id.len(), 40 | 64) || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    while let Some(step) = walk.strip_prefix(['~', '^']) {
        let digits = step.bytes().take_while(u8::is_ascii_digit).count();
        walk = &step[digits..];
    }
    walk.is_empty()
}

/// G719 (a measurement, 2026-11-14: one `bay status` started 77 `cat-file` processes, about a
/// third of its Git time): one `git cat-file --batch` each store keeps open in this process, so
/// a read of objects named for good starts no process. Readers wait here between reads; a
/// reader that fails is dropped, and its read runs as a process of its own.
struct OpenReader {
    child: std::process::Child,
    input: std::process::ChildStdin,
    output: std::io::BufReader<std::process::ChildStdout>,
}

impl Drop for OpenReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The open reader of each store this process reads, by its directory: one per store, which
/// threads take in turn, so a process starts at most one reader of a store.
type OpenReaders = std::collections::HashMap<PathBuf, std::sync::Arc<Mutex<Option<OpenReader>>>>;
static OPEN_READERS: std::sync::LazyLock<Mutex<OpenReaders>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// G803 (seen 2026-11-20: a runner held 36 exited `git` children, one for each new
/// binary it had moved to in six days): ends every open reader of this process and waits for
/// it. A runner calls it before it execs a new binary ([`crate::executor::reexec`]): the exec
/// keeps the process and its children but no destructor runs, so each reader, its pipes closed,
/// exits as a child the new binary never waits for.
pub fn close_open_readers() {
    let slots: Vec<_> =
        std::mem::take(&mut *OPEN_READERS.lock().unwrap_or_else(PoisonError::into_inner))
            .into_values()
            .collect();
    for slot in slots {
        drop(slot.lock().unwrap_or_else(PoisonError::into_inner).take());
    }
}

/// G719: in a test build, `BAY_TEST_OPEN_READER=off` reads every batch by a process of its own.
fn open_reader_off() -> bool {
    crate::version::TEST_HOOKS
        && std::env::var("BAY_TEST_OPEN_READER").is_ok_and(|value| value == "off")
}

/// G719: asks `reader` for `names` and reads its answers whole, as one `cat-file --batch` would
/// print them. The names are written by a thread of their own, so neither side waits on a full
/// pipe. `None` when the reader fails.
fn read_batch(reader: &mut OpenReader, names: &[String]) -> Option<Vec<u8>> {
    use std::io::{BufRead, Read, Write};
    let mut text = names.join("\n");
    text.push('\n');
    let input = &mut reader.input;
    let output = &mut reader.output;
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            input
                .write_all(text.as_bytes())
                .and_then(|()| input.flush())
        });
        let mut out = Vec::new();
        for _ in names {
            let mut header = Vec::new();
            if output.read_until(b'\n', &mut header).ok()? == 0 {
                return None;
            }
            out.extend_from_slice(&header);
            let line = std::str::from_utf8(&header).ok()?.trim_end();
            if line.ends_with(" missing") || line.ends_with(" ambiguous") {
                continue;
            }
            let size: usize = line.rsplit(' ').next()?.parse().ok()?;
            let start = out.len();
            out.resize(start + size + 1, 0);
            output.read_exact(&mut out[start..]).ok()?;
        }
        writer.join().ok()?.ok()?;
        Some(out)
    })
}

/// G720 (a measurement, 2026-11-14: one `bay status` ran the same history query on the same
/// object ids two and three times): a query that reads only objects named for good is answered
/// once per process. Its answer cannot change: no ref, date or signature key enters it.
fn fixed_query(args: &[&str], input: Option<&[u8]>) -> bool {
    const READS: [&str; 5] = ["log", "rev-list", "merge-base", "diff-tree", "ls-tree"];
    // Options whose answer reads refs, the clock, signature keys, notes or mailmaps.
    const MOVING: [&str; 21] = [
        "--all",
        "--branches",
        "--tags",
        "--remotes",
        "--glob",
        "--exclude",
        "--since",
        "--until",
        "--after",
        "--before",
        "--max-age",
        "--min-age",
        "--reflog",
        "--walk-reflogs",
        "-g",
        "--show-signature",
        "--notes",
        "--show-notes",
        "--use-mailmap",
        "--mailmap",
        "--alternate-refs",
    ];
    const MOVING_FORMATS: [&str; 12] = [
        "%G",
        "%N",
        "%d",
        "%D",
        "%S",
        "%ar",
        "%cr",
        "%aN",
        "%cN",
        "%aE",
        "%cE",
        "%(describe",
    ];
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    // G736: a batch read of objects each named for good ([`fixed_batch`]).
    if *sub == "cat-file" {
        return fixed_batch(rest, input);
    }
    // G1096 (a /proc poll of two runners, 2026-12-08: 1,042 `rev-parse --verify` processes in
    // 9 min for 74 names, each a full object id with a walk, a peel or a path; 577 of them the
    // first parents of 13 landings, asked again on every pass): one object named for
    // good resolves to one object id. A name that does not resolve fails, and a failure is never
    // kept, so a name the store comes to hold resolves.
    if *sub == "rev-parse" {
        let (options, names): (Vec<&str>, Vec<&str>) =
            rest.iter().copied().partition(|arg| arg.starts_with('-'));
        return input.is_none()
            && options.contains(&"--verify")
            && options
                .iter()
                .all(|option| matches!(*option, "--verify" | "--quiet" | "-q"))
            && matches!(names[..], [name] if fixed_object(name));
    }
    if !READS.contains(sub) {
        return false;
    }
    let revs = rest.split(|arg| *arg == "--").next().unwrap_or_default();
    for arg in revs {
        if arg.starts_with('-') {
            if MOVING
                .iter()
                .any(|option| arg == option || arg.starts_with(&format!("{option}=")))
                || arg.starts_with("--decorate")
                || arg.starts_with("--source")
                || arg.starts_with("--bisect")
                || MOVING_FORMATS.iter().any(|format| arg.contains(format))
            {
                return false;
            }
        } else if !arg.bytes().all(|byte| byte.is_ascii_digit()) && !fixed_range(arg) {
            return false;
        }
    }
    input.is_none_or(|input| {
        std::str::from_utf8(input).is_ok_and(|text| {
            text.lines()
                .all(|line| fixed_range(line.trim()) || line.trim().is_empty())
        })
    })
}

/// G736 (a measurement, 2026-11-15: each listing read the same evidence notes of fixed notes
/// commits in two sections, a 4,100-line `cat-file --batch-check` among them, 0.3 s): a batch
/// read of objects each named for good, its answer naming only what they are.
fn fixed_batch(rest: &[&str], input: Option<&[u8]>) -> bool {
    let fixed_format = |format: &str| {
        let mut rest = format;
        while let Some(at) = rest.find("%(") {
            let Some(end) = rest[at..].find(')') else {
                return false;
            };
            if !matches!(
                &rest[at..=at + end],
                "%(objectname)" | "%(objecttype)" | "%(objectsize)"
            ) {
                return false;
            }
            rest = &rest[at + end + 1..];
        }
        true
    };
    let batch = match rest {
        ["--batch" | "--batch-check"] => true,
        [option] => option
            .strip_prefix("--batch-check=")
            .or_else(|| option.strip_prefix("--batch="))
            .is_some_and(fixed_format),
        _ => false,
    };
    batch
        && input.is_some_and(|input| {
            std::str::from_utf8(input).is_ok_and(|text| {
                text.lines()
                    .all(|line| line.trim().is_empty() || fixed_object(line.trim()))
            })
        })
}

/// Whether `haystack` holds `needle`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// G720: a revision of fixed objects: `<object>`, `^<object>`, or `<object>..<object>` and
/// `<object>...<object>`, each a [`fixed_object`] without a path.
fn fixed_range(rev: &str) -> bool {
    let fixed =
        |side: &str| !side.contains(':') && fixed_object(side.strip_prefix('^').unwrap_or(side));
    match rev.split_once("...").or_else(|| rev.split_once("..")) {
        Some((from, to)) => fixed(from) && fixed(to),
        None => fixed(rev),
    }
}

/// G720: this process's answers to fixed queries, by directory, arguments and input. Each is
/// held behind a lock of its own, so threads that ask together wait for the first one's answer.
type FixedAnswers = std::collections::HashMap<
    (PathBuf, Vec<String>, Vec<u8>),
    std::sync::Arc<Mutex<Option<Vec<u8>>>>,
>;
static FIXED_ANSWERS: std::sync::LazyLock<Mutex<FixedAnswers>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// The most answers [`FIXED_ANSWERS`] keeps; past it, it starts again empty.
const FIXED_ANSWERS_KEPT: usize = 4_096;

/// The largest answer [`FIXED_ANSWERS`] keeps.
const FIXED_ANSWER_BYTES: usize = 16 << 20;

/// G721: the facts context of each store this process read, by its common directory: `None`
/// where nothing is kept.
static FACT_CONTEXTS: std::sync::LazyLock<
    Mutex<std::collections::HashMap<PathBuf, Option<String>>>,
> = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// G721: the `git` this process runs, named for good with no spawn: the path `PATH` finds it
/// at, and that file's length and modification time. Another Git there is another identity.
fn git_identity() -> Option<String> {
    static IDENTITY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    IDENTITY
        .get_or_init(|| {
            let path = std::env::var_os("PATH")?;
            let git = std::env::split_paths(&path)
                .map(|dir| dir.join(format!("git{}", std::env::consts::EXE_SUFFIX)))
                .find(|candidate| candidate.is_file())?;
            let meta = std::fs::metadata(&git).ok()?;
            let modified = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos();
            Some(format!("{}:{}:{modified}", git.display(), meta.len()))
        })
        .clone()
}

/// Keeps this process's ref reads ([`HOOK_READS`]): for a hook, a short process that reads the
/// trunk's name and tip several times and moves no ref of its own in between.
pub fn keep_ref_reads() {
    *HOOK_READS.lock().unwrap_or_else(PoisonError::into_inner) = Some(BTreeMap::new());
}

/// G739 (a measurement, 2026-11-15: a listing ran about 50 one-ref reads, 33 of them distinct, 20
/// of them refs its own listing of the change refs had just named): keeps this process's ref
/// reads while the returned guard lives, as [`keep_ref_reads`] does for a hook, and stops when it
/// drops, unless they were kept before. A Git command that may move a ref still drops them.
#[must_use]
pub fn ref_reads_kept() -> RefReadsKept {
    let mut reads = HOOK_READS.lock().unwrap_or_else(PoisonError::into_inner);
    let began = reads.is_none();
    if began {
        *reads = Some(BTreeMap::new());
    }
    RefReadsKept { began }
}

/// While it lives, this process's ref reads are kept ([`ref_reads_kept`]).
pub struct RefReadsKept {
    began: bool,
}

impl Drop for RefReadsKept {
    fn drop(&mut self) {
        if self.began {
            *HOOK_READS.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
    }
}

/// Drops this process's kept ref reads ([`HOOK_READS`]), when it keeps them.
fn forget_ref_reads() {
    if let Some(reads) = HOOK_READS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
    {
        reads.clear();
    }
}

/// Whether `args` reads one ref: `symbolic-ref -q <ref>` or `rev-parse --verify -q <rev>`, or
/// (G969) a remote's URL, `remote get-url <remote>`, which a Git command that drops the kept
/// reads moves, as it does a ref. A `for-each-ref` listing is never kept: a runner's pass lists
/// refs again after its own child processes moved them, and a kept listing then answered with
/// refs that had moved (G773).
fn ref_read(args: &[&str]) -> bool {
    matches!(
        args,
        ["symbolic-ref", "-q", _] | ["rev-parse", "--verify", "-q", _] | ["remote", "get-url", _]
    )
}

/// Whether `args` moves no ref: a read of objects, refs, the index or config. Anything else
/// (a fetch, a push, an update of a ref, a commit, a config write) drops the kept ref reads.
fn reads_only(args: &[&str]) -> bool {
    // G985: a read that takes no optional lock reads as the read it is; so does a merge that
    // writes objects and no ref, as `hash-object` and `mktree` do.
    let args = args.strip_prefix(&["--no-optional-locks"]).unwrap_or(args);
    match args.first().copied() {
        Some(
            "rev-parse" | "cat-file" | "ls-tree" | "ls-files" | "merge-base" | "diff" | "diff-tree"
            | "diff-index" | "diff-files" | "log" | "rev-list" | "for-each-ref" | "status"
            | "check-attr" | "check-ignore" | "show" | "var" | "version" | "ls-remote"
            | "hash-object" | "mktree" | "merge-tree" | "merge-file" | "count-objects",
        ) => true,
        Some("symbolic-ref") => {
            args.len() <= 3 && args.contains(&"-q") || args.contains(&"--short")
        }
        // G969: a remote's URL read. One status read a URL three times, and each read dropped
        // the reads kept before it.
        Some("remote") => args.get(1) == Some(&"get-url"),
        Some("config") => args.iter().any(|arg| {
            matches!(
                *arg,
                "--get" | "--get-all" | "--get-regexp" | "--list" | "-l"
            )
        }),
        _ => false,
    }
}

/// Formats and location of a repository, as reported by Git.
pub struct RepoInfo {
    /// The work tree, or the git directory of a bare repository.
    pub toplevel: String,
    pub bare: bool,
    /// `sha1` or `sha256`.
    pub object_format: String,
    /// `files` or `reftable`.
    pub ref_format: String,
    /// `None` when HEAD is detached.
    pub branch: Option<String>,
}

#[derive(Debug)]
pub enum GitError {
    Spawn(std::io::Error),
    Timeout {
        args: String,
        secs: u64,
    },
    /// A call to a remote that this process's deadline left no time for, not run
    /// ([`crate::deadline`]).
    Deadline {
        args: String,
    },
    Failed {
        args: String,
        stderr: String,
    },
    NotUtf8 {
        args: String,
    },
    UnexpectedOutput(&'static str),
    Join,
}

impl GitError {
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Spawn(error) => format!("failed to run git: {error}"),
            Self::Timeout { args, secs } => format!("{args} exceeded {secs}s"),
            Self::Deadline { args } => {
                format!("git {args} was not run: this process's time for the remote was spent")
            }
            Self::Failed { args, stderr } => format!("git {args} failed: {stderr}"),
            Self::NotUtf8 { args } => format!("git {args} returned output that is not utf-8"),
            Self::UnexpectedOutput(what) => (*what).to_owned(),
            Self::Join => "git reader thread failed".to_owned(),
        }
    }
}

/// [`Git::origin_split`]'s answer: the refspecs the store's origin serves, then the rest.
pub type OriginSplit = (Vec<String>, Vec<String>);

impl Git {
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let bare_dir = is_bare_dir(&dir);
        Self {
            dir,
            bare_dir,
            lazy_fetch: false,
            writes_tree: false,
            quarantine: if JUDGING_A_PUSH.load(Ordering::Relaxed) {
                Quarantine::Inherited
            } else {
                Quarantine::Left
            },
        }
    }

    /// 0.7.0: a handle on the same repository whose calls run outside the quarantine Git keeps a
    /// pushed object in while a hook judges the push: their ref updates are allowed and the
    /// objects they fetch go to the repository's own store, to stay whatever the judgement is.
    /// For an origin's hook, which takes what the hosted remote holds when it refuses a push
    /// ([`crate::origin`]).
    #[must_use]
    pub fn outside_quarantine(&self) -> Self {
        self.in_quarantine(Quarantine::Left)
    }

    /// 0.7.0: a handle on the same repository whose calls read the objects of the push a hook
    /// judges, as a call in its quarantine does, without being marked as in it. Git refuses every
    /// ref update in a process so marked, and a push to a repository on this machine passes the
    /// mark to the side that receives it. For an origin's hook, which sends the push it judges to
    /// the hosted remote ([`crate::origin`]).
    #[must_use]
    pub fn reading_quarantine(&self) -> Self {
        self.in_quarantine(Quarantine::Objects)
    }

    fn in_quarantine(&self, quarantine: Quarantine) -> Self {
        Self {
            dir: self.dir.clone(),
            bare_dir: self.bare_dir,
            lazy_fetch: self.lazy_fetch,
            writes_tree: self.writes_tree,
            quarantine,
        }
    }

    /// G104b, G212: a handle on the same repository whose calls let Git fetch an absent object
    /// as they read it, for a call that means to: writing a view's declared files, a merge,
    /// materializing a tree. Every other call of bay reads only what the store holds.
    #[must_use]
    pub fn fetching(&self) -> Self {
        Self {
            dir: self.dir.clone(),
            bare_dir: self.bare_dir,
            lazy_fetch: true,
            writes_tree: self.writes_tree,
            quarantine: self.quarantine,
        }
    }

    /// A handle on the same repository whose calls write a work tree as the tree holds it, on
    /// every platform (plan W5): [`TREE_WRITES`] before each call, so no `core.autocrlf` of the
    /// box turns a checked-out file into other bytes than its blob, and Git for Windows writes
    /// a path longer than 260 characters. For a view's checkout, its sparse set and its reset.
    #[must_use]
    pub fn writing_tree(&self) -> Self {
        Self {
            dir: self.dir.clone(),
            bare_dir: self.bare_dir,
            lazy_fetch: self.lazy_fetch,
            writes_tree: true,
            quarantine: self.quarantine,
        }
    }

    /// `git config --get <key>`: the last value of `key` in the config Git reads here (a key
    /// with no value is empty), `None` when it is unset. A key of bay's own section is answered
    /// from this handle's snapshot, listed once and again after any `git config` write this
    /// process runs; Git itself never writes bay's keys. Any other key, or a snapshot Git
    /// cannot list, asks Git for that key alone.
    ///
    /// # Errors
    ///
    /// See [`Git::run`]; a value that is not UTF-8 is [`GitError::NotUtf8`].
    pub fn config_get(&self, key: &str) -> Result<Option<String>, GitError> {
        self.config_value(key, false)
    }

    /// [`Git::config_get`] of the repository's own config file only, as
    /// `git config --local --get <key>` reads it.
    ///
    /// # Errors
    ///
    /// See [`Git::config_get`].
    pub fn config_get_local(&self, key: &str) -> Result<Option<String>, GitError> {
        self.config_value(key, true)
    }

    /// G1137: `git config --get-all <key>`: every value of `key` in the config Git reads here,
    /// in Git's order, none when it is unset; read as [`Git::config_get`] reads the last one.
    ///
    /// # Errors
    ///
    /// See [`Git::config_get`].
    pub fn config_get_all(&self, key: &str) -> Result<Vec<String>, GitError> {
        self.config_values(key, false, true)
    }

    fn config_value(&self, key: &str, local: bool) -> Result<Option<String>, GitError> {
        Ok(self.config_values(key, local, false)?.pop())
    }

    /// The values of `key`: every one when `all`, else the last alone; none when it is unset.
    fn config_values(&self, key: &str, local: bool, all: bool) -> Result<Vec<String>, GitError> {
        let get = if all { "--get-all" } else { "--get" };
        let ask_git = || -> Result<Vec<String>, GitError> {
            let mut args = vec!["config"];
            if local {
                args.push("--local");
            }
            if all {
                // One value per NUL, as a value may hold a newline.
                args.push("-z");
            }
            args.extend([get, key]);
            match self.run_status(&args)? {
                (0, values, _) if all => {
                    let mut values: Vec<String> = values.split('\0').map(str::to_owned).collect();
                    if values.last().is_some_and(String::is_empty) {
                        values.pop();
                    }
                    Ok(values)
                }
                (0, value, _) => Ok(vec![value]),
                // Exit 1 with nothing on stderr: the key is unset.
                (1, _, stderr) if stderr.is_empty() => Ok(Vec::new()),
                (_, _, stderr) => Err(GitError::Failed {
                    args: args.join(" "),
                    stderr,
                }),
            }
        };
        let Some(wanted) = bay_key(key) else {
            return ask_git();
        };
        // One snapshot per directory for the whole process (seen 2026-10-27: one
        // agent hook listed the same config five times, once per handle on the same directory).
        let mut snapshots = SNAPSHOTS.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = snapshots.entry(self.dir.clone()).or_default();
        let writes = CONFIG_WRITES.load(Ordering::SeqCst);
        if slot
            .as_ref()
            .is_none_or(|snapshot| snapshot.writes != writes || snapshot.changed())
        {
            // A config Git cannot list (a broken global file, say) may still answer `--local`,
            // or fail as the one key's read does: Git says which.
            let Ok(snapshot) = self.list_config(writes) else {
                return ask_git();
            };
            *slot = Some(snapshot);
        }
        let Some(snapshot) = slot.as_ref() else {
            return ask_git();
        };
        let mut matching = snapshot
            .entries
            .iter()
            .filter(|entry| entry.key == wanted && (entry.local || !local));
        let chosen: Vec<&ConfigEntry> = if all {
            matching.collect()
        } else {
            matching.next_back().into_iter().collect()
        };
        chosen
            .into_iter()
            .map(|entry| {
                String::from_utf8(entry.value.clone().unwrap_or_default())
                    .map(|value| value.trim_end().to_owned())
                    .map_err(|_| GitError::NotUtf8 {
                        args: format!("config {get} {key}"),
                    })
            })
            .collect()
    }

    /// G810: each config file this handle's directory's config was read from, and the global
    /// ones that may appear, with what each was then. `None` before a read of it.
    pub(crate) fn config_stamps(&self) -> Option<Vec<(PathBuf, Option<FileStamp>)>> {
        SNAPSHOTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.dir)?
            .as_ref()
            .map(|snapshot| snapshot.files.clone())
    }

    /// Lists the config Git reads here, with each entry's scope and file.
    fn list_config(&self, writes: u64) -> Result<Snapshot, GitError> {
        let out = self.run_bytes(
            &["config", "--list", "--show-scope", "--show-origin", "-z"],
            &[],
            None,
        )?;
        let mut fields: Vec<&[u8]> = out.split(|&byte| byte == 0).collect();
        if fields.last().is_some_and(|last| last.is_empty()) {
            fields.pop();
        }
        if !fields.len().is_multiple_of(3) {
            return Err(GitError::UnexpectedOutput(
                "unexpected git config --list output",
            ));
        }
        // The repository's own file is where its first entry comes from: an include is itself
        // an entry of the file that holds it, listed before what it includes.
        let own = fields
            .chunks(3)
            .find(|entry| entry[0] == b"local")
            .map(|entry| entry[1]);
        let entries = fields
            .chunks(3)
            .map(|entry| {
                let (key, value) = match entry[2].iter().position(|&byte| byte == b'\n') {
                    Some(at) => (&entry[2][..at], Some(entry[2][at + 1..].to_vec())),
                    None => (entry[2], None),
                };
                ConfigEntry {
                    key: key.to_vec(),
                    value,
                    local: entry[0] == b"local" && Some(entry[1]) == own,
                }
            })
            .collect();
        let base = if self.bare_dir {
            std::env::current_dir().unwrap_or_default()
        } else {
            self.dir.clone()
        };
        let mut paths: Vec<PathBuf> = fields
            .chunks(3)
            .filter_map(|entry| entry[1].strip_prefix(b"file:"))
            .filter_map(|path| std::str::from_utf8(path).ok())
            .map(|path| base.join(path))
            .chain(global_config_files())
            .collect();
        paths.sort();
        paths.dedup();
        let files = paths
            .into_iter()
            .map(|path| {
                let stamp = file_stamp(&path);
                (path, stamp)
            })
            .collect();
        Ok(Snapshot {
            writes,
            entries,
            files,
        })
    }

    /// `rev-parse --path-format=absolute --git-common-dir`, asked once per process for each
    /// directory a handle is given: a directory's repository does not move while bay runs. A
    /// directory that is gone asks Git again, so its error is Git's.
    ///
    /// # Errors
    ///
    /// See [`Git::run`].
    pub fn common_dir(&self) -> Result<String, GitError> {
        once_per_dir(&COMMON_DIRS, &self.dir, || {
            self.run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
        })
    }

    /// G969 (a measurement, 2026-11-28: one `bay status` asked `rev-parse --show-toplevel` 7
    /// times): the top level of this handle's work tree, asked once per process for each
    /// directory a handle is given, as [`Git::common_dir`] is.
    fn toplevel(&self, timeout: std::time::Duration) -> Result<Vec<u8>, GitError> {
        once_per_dir(&TOPLEVELS, &self.dir, || {
            self.run_bytes_uncached(&["rev-parse", "--show-toplevel"], &[], None, timeout)
        })
    }

    /// The answer of the read [`Git::read_ahead`] started with `args`, taken once; `None` when
    /// none was started, or in a thread that runs one.
    fn taken_ahead(&self, args: &[&str]) -> Option<Result<Vec<u8>, GitError>> {
        if READING_AHEAD.with(std::cell::Cell::get) {
            return None;
        }
        let key = (
            self.dir.clone(),
            args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
        );
        let started = READ_AHEAD
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key)?;
        started.join().ok()
    }

    /// G734 (a measurement, 2026-11-15: agents' `bay merge` took 10.7 s at the median, seven
    /// round trips to the remote one after another, five of them reads that need nothing of each
    /// other): starts each of `calls`, reads of the remote that write only refs no other read
    /// depends on, side by side now. The first [`Git::run`] with the same arguments takes the
    /// answer, waiting for it if it is still on its way; a later one asks again. A read started
    /// and never taken only brought its refs early.
    pub fn read_ahead(&self, calls: &[Vec<String>]) {
        let mut started = READ_AHEAD.lock().unwrap_or_else(PoisonError::into_inner);
        for call in calls {
            let key = (self.dir.clone(), call.clone());
            if started.contains_key(&key) {
                continue;
            }
            let git = Self {
                dir: self.dir.clone(),
                bare_dir: self.bare_dir,
                lazy_fetch: self.lazy_fetch,
                writes_tree: self.writes_tree,
                quarantine: self.quarantine,
            };
            let args = call.clone();
            let handle = thread::spawn(move || {
                READING_AHEAD.with(|reading| reading.set(true));
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                git.run_bytes_for(&args, &[], None, GIT_CALL_TIMEOUT)
            });
            started.insert(key, handle);
        }
    }

    /// Runs `git <args>` and returns trimmed stdout.
    ///
    /// # Errors
    ///
    /// The git binary is missing, the call exceeds [`GIT_CALL_TIMEOUT`], or git exits non-zero.
    pub fn run(&self, args: &[&str]) -> Result<String, GitError> {
        self.run_with(args, &[], None)
    }

    /// Runs `git <args>` with extra environment and optional stdin; returns trimmed stdout.
    ///
    /// # Errors
    ///
    /// See [`Git::run`].
    pub fn run_with(
        &self,
        args: &[&str],
        envs: &[(&str, &str)],
        input: Option<&[u8]>,
    ) -> Result<String, GitError> {
        let stdout = self.run_bytes(args, envs, input)?;
        let stdout = String::from_utf8(stdout).map_err(|_| GitError::NotUtf8 {
            args: args.join(" "),
        })?;
        Ok(stdout.trim_end().to_owned())
    }

    /// [`Git::run_with`], returning stdout as bytes, untrimmed: for object contents, which
    /// need not be text.
    ///
    /// # Errors
    ///
    /// See [`Git::run`].
    pub fn run_bytes(
        &self,
        args: &[&str],
        envs: &[(&str, &str)],
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, GitError> {
        self.run_bytes_for(args, envs, input, GIT_CALL_TIMEOUT)
    }

    /// [`Git::run_bytes`] bounded by `timeout` instead of [`GIT_CALL_TIMEOUT`]: for a call
    /// whose bound the policy states (a check's `materialize_timeout_s`).
    ///
    /// # Errors
    ///
    /// The git binary is missing, the call exceeds `timeout`, or git exits non-zero.
    pub fn run_bytes_for(
        &self,
        args: &[&str],
        envs: &[(&str, &str)],
        input: Option<&[u8]>,
        timeout: std::time::Duration,
    ) -> Result<Vec<u8>, GitError> {
        // G734: a remote read started ahead is answered by it, once.
        if envs.is_empty()
            && input.is_none()
            && let Some(answer) = self.taken_ahead(args)
        {
            return answer;
        }
        // G709: an object read ahead is answered from what [`Git::preload`] read.
        if envs.is_empty()
            && input.is_none()
            && let ["cat-file", kind @ ("blob" | "commit"), name] = args
            && fixed_name(name)
            && let Some((held, content)) = OBJECTS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&(self.dir.clone(), (*name).to_owned()))
            && held == kind
        {
            return Ok(content.clone());
        }
        // G719: a batch whose every name names one object for good is read by this process's
        // open reader, whoever asks for it.
        if envs.is_empty()
            && !self.writes_tree
            && !self.lazy_fetch
            && args == ["cat-file", "--batch"]
            && let Some(input) = input
            && let Ok(text) = std::str::from_utf8(input)
            && let Some(text) = text.strip_suffix('\n')
            && !text.is_empty()
        {
            let names: Vec<String> = text.split('\n').map(str::to_owned).collect();
            if names.iter().all(|name| fixed_object(name))
                && let Some(out) = self.read_open(&names)
            {
                return Ok(out);
            }
        }
        // G719: one object named for good is read by this process's open reader, when it is of
        // the kind asked for; anything else runs as before, so its error is Git's own.
        if envs.is_empty()
            && input.is_none()
            && !self.writes_tree
            && !self.lazy_fetch
            && let ["cat-file", kind @ ("blob" | "commit"), name] = args
            && fixed_object(name)
            && let Some(out) = self.read_open(&[(*name).to_owned()])
            && let Some(end) = out.iter().position(|&byte| byte == b'\n')
            && let Ok(header) = std::str::from_utf8(&out[..end])
            && let [_, held, size] = header.split(' ').collect::<Vec<_>>()[..]
            && held == *kind
            && let Ok(size) = size.parse::<usize>()
            && out.len() == end + 1 + size + 1
        {
            return Ok(out[end + 1..end + 1 + size].to_vec());
        }
        if envs.is_empty() && input.is_none() && args == ["rev-parse", "--show-toplevel"] {
            return self.toplevel(timeout);
        }
        // G720, G721: a query of fixed objects is answered once, for this process and the next.
        if envs.is_empty() && !self.writes_tree && fixed_query(args, input) {
            return self.run_fixed(args, input, timeout);
        }
        // G706: in a hook, a ref read again is answered from this process's first read of it,
        // until this process runs a Git command that may move a ref.
        let key = (envs.is_empty() && input.is_none() && ref_read(args)).then(|| {
            (
                self.dir.clone(),
                args.iter().map(|arg| (*arg).to_owned()).collect(),
            )
        });
        let mut cache = HOOK_READS.lock().unwrap_or_else(PoisonError::into_inner);
        let mut answer = None;
        // A command that may move a ref drops the kept reads where it runs ([`Self::output`]).
        if let (Some(reads), Some(key)) = (cache.as_mut(), key) {
            answer = Some(reads.entry(key).or_default().clone());
        }
        drop(cache);
        let Some(answer) = answer else {
            return self.run_bytes_uncached(args, envs, input, timeout);
        };
        // G969: the first reader holds the cell while it asks; a read of it after waits.
        let mut kept = answer.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(kept) = kept.as_ref() {
            // G739: a ref read and found absent is kept as no answer.
            if kept.is_empty() {
                return Err(GitError::Failed {
                    args: args.join(" "),
                    stderr: String::new(),
                });
            }
            return Ok(kept.clone());
        }
        let read = self.run_bytes_uncached(args, envs, input, timeout);
        match &read {
            Ok(out) if !out.is_empty() => *kept = Some(out.clone()),
            Err(GitError::Failed { .. }) => *kept = Some(Vec::new()),
            _ => {}
        }
        read
    }

    /// G709: reads the objects `names` names (each a full object id, alone or with `~<n>`) in
    /// one `cat-file --batch`, so each `cat-file blob|commit <name>` after it runs no Git. A name
    /// already read, or not such a name, is skipped; a missing object is left to its own read.
    ///
    /// # Errors
    ///
    /// The batch read fails.
    pub fn preload(&self, names: &[String]) -> Result<(), GitError> {
        let wanted: Vec<&str> = {
            let held = OBJECTS.lock().unwrap_or_else(PoisonError::into_inner);
            let mut seen = std::collections::BTreeSet::new();
            names
                .iter()
                .map(String::as_str)
                .filter(|name| fixed_name(name))
                .filter(|name| !held.contains_key(&(self.dir.clone(), (*name).to_owned())))
                .filter(|name| seen.insert(*name))
                .collect()
        };
        if wanted.is_empty() {
            return Ok(());
        }
        let mut input = wanted.join("\n");
        input.push('\n');
        let out = self.run_bytes(&["cat-file", "--batch"], &[], Some(input.as_bytes()))?;
        let mut rest = out.as_slice();
        let mut read = Vec::with_capacity(wanted.len());
        for name in wanted {
            let Some(end) = rest.iter().position(|byte| *byte == b'\n') else {
                break;
            };
            let header = String::from_utf8_lossy(&rest[..end]).into_owned();
            rest = &rest[end + 1..];
            let words: Vec<&str> = header.split(' ').collect();
            let [_, kind, size] = words.as_slice() else {
                continue;
            };
            let Ok(size) = size.parse::<usize>() else {
                break;
            };
            let Some(content) = rest.get(..size) else {
                break;
            };
            read.push((name.to_owned(), ((*kind).to_owned(), content.to_vec())));
            rest = rest.get(size + 1..).unwrap_or_default();
        }
        let mut held = OBJECTS.lock().unwrap_or_else(PoisonError::into_inner);
        if held.len() + read.len() > OBJECTS_KEPT {
            held.clear();
        }
        for (name, object) in read {
            held.insert((self.dir.clone(), name), object);
        }
        Ok(())
    }

    fn run_bytes_uncached(
        &self,
        args: &[&str],
        envs: &[(&str, &str)],
        input: Option<&[u8]>,
        timeout: std::time::Duration,
    ) -> Result<Vec<u8>, GitError> {
        let args_display = args.join(" ");
        let mut began = std::time::Instant::now();
        let mut output = self.output(args, envs, input, timeout)?;
        // W10: a host may refuse a push of bay's records for a moment of its own (a hosting
        // check it could not finish), and accept the same push a second later. Such a push is
        // tried again before it is called refused; a ref another writer moved is the caller's
        // to read, so it is answered at once. G847: so is a call that reached no host. G934: and
        // a fetch that lost its local ref update to another writer of this store. G1154: not a
        // call that waited out a host that never answered ([`tried_again`]).
        for wait in HOST_RETRY_WAITS {
            if output.status.success() || !tried_again(args, &output.stderr, began.elapsed()) {
                break;
            }
            let raced = fetch_raced(args, &output.stderr);
            let wait = retry_wait(raced, wait);
            // No retry this process's deadline would cut.
            if crate::deadline::bounded(wait) != Some(wait) {
                break;
            }
            note_retry(args, &output.stderr);
            std::thread::sleep(wait);
            if push_locked(args, &output.stderr) {
                LOCK_WAITED.set(LOCK_WAITED.get() + wait);
            }
            began = std::time::Instant::now();
            output = self.output(args, envs, input, timeout)?;
        }
        let stderr = String::from_utf8(output.stderr).map_err(|_| GitError::NotUtf8 {
            args: args_display.clone(),
        })?;
        if !output.status.success() {
            return Err(GitError::Failed {
                args: args_display,
                stderr: stderr.trim().to_owned(),
            });
        }
        Ok(output.stdout)
    }

    /// Runs `git <args>` and returns the exit code with stdout and stderr, for commands
    /// whose non-zero exit is an answer (merge-tree's conflict exit, for example).
    ///
    /// # Errors
    ///
    /// The git binary is missing or the call exceeds the timeout.
    pub fn run_status(&self, args: &[&str]) -> Result<(i32, String, String), GitError> {
        self.run_status_with(args, &[])
    }

    /// [`Self::run_status`] with `envs` set for the call.
    ///
    /// # Errors
    ///
    /// The git binary is missing or the call exceeds the timeout.
    pub fn run_status_with(
        &self,
        args: &[&str],
        envs: &[(&str, &str)],
    ) -> Result<(i32, String, String), GitError> {
        let output = self.output(args, envs, None, GIT_CALL_TIMEOUT)?;
        Ok(status_of(&output))
    }

    /// [`Self::run_status`] bounded by `timeout`: for a push whose bound is what is left of a
    /// hook's.
    ///
    /// # Errors
    ///
    /// The git binary is missing or the call exceeds `timeout`.
    pub fn run_status_for(
        &self,
        args: &[&str],
        timeout: std::time::Duration,
    ) -> Result<(i32, String, String), GitError> {
        let output = self.output(args, &[], None, timeout)?;
        Ok(status_of(&output))
    }

    /// Runs `git <args>` with `envs` and optional stdin, bounded by `timeout`
    /// ([`Self::output_of`]). G985: a Git command that may move a ref drops the ref reads kept
    /// before it and those read while it ran, whichever call runs it. A follow's checkout ran
    /// through [`Self::run_status_for`], and the read of HEAD after it was answered from before
    /// the move.
    fn output(
        &self,
        args: &[&str],
        envs: &[(&str, &str)],
        input: Option<&[u8]>,
        timeout: std::time::Duration,
    ) -> Result<Output, GitError> {
        let moves = !reads_only(args);
        if moves {
            forget_ref_reads();
        }
        let output = self.output_of(args, envs, input, timeout);
        if moves {
            forget_ref_reads();
        }
        output
    }

    /// G617, G618: a push, landed or not, may have changed what the remote holds, so no sweep
    /// that began before it ends serves a status read, unless the store holds what it sent.
    fn note_push(&self, args: &[&str], output: &Result<Output, GitError>) {
        if args.first() == Some(&"push")
            && let Some(common) = self.store_dir()
        {
            let ok = output.as_ref().is_ok_and(|output| output.status.success());
            crate::sweep::pushed(&common, crate::live::unix_now(), &args[1..], ok);
        }
    }

    /// [`Self::output`]'s run. G104b: when a read that names its objects finds one absent from a
    /// partial clone, those objects are fetched by name from the promisor remote and the read
    /// runs once more; a failed fetch leaves the first answer, which says what is missing.
    fn output_of(
        &self,
        args: &[&str],
        envs: &[(&str, &str)],
        input: Option<&[u8]>,
        timeout: std::time::Duration,
    ) -> Result<Output, GitError> {
        let asked = bound_for(args, timeout);
        // G988: a fetch that ran out of time before is given longer ([`crate::fetch_bound`]).
        let learns = (asked == GIT_NETWORK_TIMEOUT && command_of(args) == Some("fetch"))
            .then(|| self.store_dir())
            .flatten();
        let asked = learns
            .as_deref()
            .map_or(asked, |common| crate::fetch_bound::of(common, args));
        let args_display = args.join(" ");
        // A call to a remote ends by this process's deadline, and none starts after it.
        let timeout = if talks_to_remote(args) {
            crate::deadline::bounded(asked).ok_or_else(|| GitError::Deadline {
                args: args_display.clone(),
            })?
        } else {
            asked
        };
        // 0.7.0: a call the store's origin serves goes there ([`through_origin`]). G1073: a push
        // goes by the origin's relay while the origin does not answer and serves it.
        let way = if talks_to_remote(args) {
            self.way_for(args)?
        } else {
            Way::Direct
        };
        let mut routed = match way {
            Way::Direct => None,
            Way::Origin(route) => Some(route),
            Way::Relay(route) => {
                let output = crate::relay::client::push(self, args, &route, asked);
                self.note_push(args, &output);
                return output;
            }
        };
        // G1097: a fetch through the origin that would change no ref does not run. G1153: a
        // listing of an origin on this machine is read there.
        let timeout = match routed
            .as_ref()
            .filter(|_| envs.is_empty() && input.is_none())
        {
            Some(route) => {
                if let Some(answer) = self.answered_by_origin(args, route, timeout) {
                    return Ok(answer);
                }
                // What the listing took came out of the process's deadline.
                crate::deadline::bounded(timeout).ok_or_else(|| GitError::Deadline {
                    args: args_display.clone(),
                })?
            }
            None => timeout,
        };
        let tips = self.fetch_tips(args);
        let run = |routed: Option<&Route>, timeout: std::time::Duration| {
            let mut cmd = self.command();
            // G432: a fetch that brings blobs may fetch the delta bases its pack names, so it
            // writes no commit-graph and the fetches it starts run no maintenance (G1102).
            if fetches_blobs(args) && !self.lazy_fetch {
                cmd.args(NO_GRAPH_WRITE).env("GIT_NO_LAZY_FETCH", "0");
            }
            cmd.args(as_formatted(args)).args(&tips);
            for (key, value) in envs {
                cmd.env(key, value);
            }
            if let Some(route) = routed {
                for (key, value) in route_env(route) {
                    cmd.env(key, value);
                }
            }
            run_bounded_for(cmd, &args_display, input, timeout)
        };
        let began = std::time::Instant::now();
        let mut output = run(routed.as_ref(), timeout);
        let first = began.elapsed();
        record_time(args, first);
        if let Some(served) = self.by_id_at_origin(args, (&routed, &output), asked, &run) {
            return Ok(served);
        }
        // A call its origin never answered goes to the hosted remote while the
        // origin works through it, within what is left of the process's deadline. G1160: so does
        // a read the origin took and then did not finish within its bound.
        let stalled = stalled_by(routed.is_some(), args, &output);
        let unreached = unreached_by(routed.is_some(), &output)
            .or_else(|| stalled.clone())
            .or_else(|| followed_by(routed.is_some(), &output));
        record_tier(args, routed.is_some(), unreached.is_none(), first);
        let past = match (&routed, &unreached) {
            (Some(route), Some(why)) => Some(self.past_origin(route, why)),
            _ => None,
        };
        match past {
            Some(Ok(down)) => self.past_down(args, down, &mut routed, asked, &mut output, &run),
            Some(Err(why)) => {
                // A caller may keep the call's failure without its words (a merge queued for a
                // remote it cannot reach), so the process says why it waits as well.
                crate::stderr_line!("{}", why.trim());
                if let Ok(failed) = &mut output {
                    failed.stderr.extend_from_slice(why.as_bytes());
                }
            }
            None => {}
        }
        // G1160: a stall says how the route did, not how long the fetch takes, so its bound
        // learns nothing from it.
        if let Some(common) = learns.as_ref().filter(|_| stalled.is_none())
            && let Some(ended) = fetch_ended(&output, asked, began.elapsed())
        {
            crate::fetch_bound::learn(common, args, asked, ended);
        }
        self.note_push(args, &output);
        self.with_absent(args, output?, timeout, || run(routed.as_ref(), timeout))
    }

    /// G1291 (seen 2026-12-23: two machines' compaction passes failed 19 times in nine
    /// hours at "not our ref", each on a talk a few seconds old). A fetch by object id names no
    /// ref, so it goes to the hosted remote ([`through_origin`]). An origin sends that remote its
    /// records after it took them, and in `main` mode never, so an object a listing of the origin
    /// just named may be on the origin alone. The answer of the store's origin, or of the peer
    /// that holds main, to the fetch `args` that the hosted remote refused for an object it does
    /// not hold; `None`, and the hosted remote's answer stands, for any other call, in a store
    /// with no origin, while its calls go past the origin, and when the origin's fetch fails too.
    fn by_id_at_origin(
        &self,
        args: &[&str],
        (routed, output): (&Option<Route>, &Result<Output, GitError>),
        asked: std::time::Duration,
        run: &RunBy<'_>,
    ) -> Option<Output> {
        let refused = output.as_ref().ok().filter(|out| !out.status.success())?;
        if routed.is_some() || !unheld_by_id(args, &String::from_utf8_lossy(&refused.stderr)) {
            return None;
        }
        let common = self.store_dir()?;
        // The read that finds the route may be this one (a blob-less clone reads its config by
        // id): then there is no route to ask, and the hosted remote's answer stands.
        let route = route_of(&common).ok()??;
        let route = match origin_down(&common, &route.origin) {
            None => route,
            Some(Down::Peer) => peer_route(&common, &route)?,
            Some(_) => return None,
        };
        let left = crate::deadline::bounded(asked)?;
        let began = Instant::now();
        let served = run(Some(&route), left);
        record_time(args, began.elapsed());
        let served = served.ok().filter(|out| out.status.success());
        record_tier(args, true, served.is_some(), began.elapsed());
        served
    }

    /// The call again, past an origin that did not take it, as `down`
    /// says: a push by the origin's relay, a call to the origin's peer that holds main, else to
    /// the hosted remote, within what is left of `asked`. `routed` becomes the route it took.
    fn past_down(
        &self,
        args: &[&str],
        down: Down,
        routed: &mut Option<Route>,
        asked: std::time::Duration,
        output: &mut Result<Output, GitError>,
        run: &RunBy<'_>,
    ) {
        let route = routed.take();
        // G1166: a store whose origin's peer holds main sends the call there.
        let peer = route
            .as_ref()
            .filter(|_| down == Down::Peer)
            .and_then(|route| peer_route(&self.store_dir()?, route));
        let relayed = route.filter(|_| down == Down::Relay && command_of(args) == Some("push"));
        if let Some(route) = relayed {
            *output = crate::relay::client::push(self, args, &route, asked);
        } else if let Some(left) = crate::deadline::bounded(asked) {
            let began = std::time::Instant::now();
            *output = run(peer.as_ref(), left);
            record_time(args, began.elapsed());
            record_tier(args, peer.is_some(), true, began.elapsed());
            *routed = peer;
        }
    }

    /// Runs a read again by `again` once [`Self::fetch_named`] brought the objects it named
    /// absent ([`named_absent`]); `output` is the read's first outcome.
    fn with_absent(
        &self,
        args: &[&str],
        mut output: Output,
        timeout: std::time::Duration,
        again: impl FnOnce() -> Result<Output, GitError>,
    ) -> Result<Output, GitError> {
        if self.lazy_fetch {
            return Ok(output);
        }
        let Some(absent) = named_absent(args, &output) else {
            return Ok(output);
        };
        // G1187: a read by name in a partial clone is a lookup of the objects tier, a miss when
        // it fetches what it names.
        if absent.is_empty() {
            if self.is_partial() {
                crate::cache::lookup(crate::cache::OBJECTS, true);
            }
            return Ok(output);
        }
        let fetched = self.fetch_named(&absent, timeout);
        if fetched.is_some() {
            crate::cache::lookup(crate::cache::OBJECTS, false);
        }
        match fetched {
            None => Ok(output),
            Some(Ok(())) => again(),
            // A `--batch` read answers `<name> missing` and exits 0 for a path its tree lacks and
            // for a blob the store lacks alike: one the tree names that no fetch could bring is
            // an error, never read as absent.
            Some(Err(why)) if output.status.success() && args.contains(&"--batch") => {
                Err(GitError::Failed {
                    args: args.join(" "),
                    stderr: why.trim().to_owned(),
                })
            }
            Some(Err(why)) => {
                output.stderr.extend_from_slice(why.as_bytes());
                Ok(output)
            }
        }
    }

    /// G1296: the options that name to Git the commits the fetch `args` tells its remote of
    /// ([`crate::fetch_tips`]). None for a call that module does not read, and when the store's
    /// refs cannot be listed: Git then picks them itself.
    fn fetch_tips(&self, args: &[&str]) -> Vec<String> {
        let Some(places) = crate::fetch_tips::places(args) else {
            return Vec::new();
        };
        let mut reading = vec!["for-each-ref", "--format=%(refname)"];
        reading.extend(
            std::iter::once(&places.0)
                .chain(&places.1)
                .map(|place| {
                    place
                        .split_once('*')
                        .map_or(place.as_str(), |(head, _)| head)
                })
                .map(|head| head.strip_suffix('/').unwrap_or(head)),
        );
        let mut cmd = self.command();
        cmd.args(&reading);
        let began = Instant::now();
        let read = run_bounded_for(cmd, &reading.join(" "), None, GIT_CALL_TIMEOUT);
        record_time(&reading, began.elapsed());
        let Some(read) = read.ok().filter(|out| out.status.success()) else {
            return Vec::new();
        };
        let held = String::from_utf8_lossy(&read.stdout);
        crate::fetch_tips::options(&places, &held.lines().collect::<Vec<_>>())
    }

    /// G1097: the answer of the fetch `args` through `route` when it would change no ref, from one
    /// `ls-remote` of its sources there and one `for-each-ref` of the refs it writes
    /// ([`crate::fetch_unchanged`]). `None`, and the fetch runs, in a store that is not a partial
    /// clone, for a fetch that module does not judge, when either read fails, and when a ref
    /// would change. G1187: a fetch it judges is a lookup of the refs tier
    /// ([`crate::cache::REFS`]), a hit when the fetch does not run and a miss when a read
    /// failed. G1250: one that runs because a ref moved found new data, which no cache holds
    /// ([`crate::cache::new_data`]).
    fn fetch_unchanged(
        &self,
        args: &[&str],
        route: &Route,
        timeout: std::time::Duration,
    ) -> Option<Output> {
        let plan = crate::fetch_unchanged::plan(args)?;
        if !self.is_partial() {
            return None;
        }
        let held = self.refs_held(&plan, route, timeout)?;
        match held {
            Held::All => crate::cache::lookup(crate::cache::REFS, true),
            Held::Moved(moves) => {
                crate::cache::new_data(crate::cache::REFS);
                self.fetch_moved(args, &moves?, route, timeout)?;
            }
            Held::Unread => {
                crate::cache::lookup(crate::cache::REFS, false);
                return None;
            }
        }
        Some(Output {
            status: std::process::ExitStatus::default(),
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    }

    /// G1307: does what the fetch `args` would, for the refs that `moves` names alone
    /// ([`crate::fetch_moved`]): Git fetches through `route` what the store lacks, and a ref whose
    /// object the store holds whole is written here. `None` when a step fails; the whole fetch
    /// then runs and says why, and what this did of it is done.
    fn fetch_moved(
        &self,
        args: &[&str],
        moves: &crate::fetch_moved::Moves,
        route: &Route,
        timeout: std::time::Duration,
    ) -> Option<()> {
        let placeable: Vec<&str> = moves
            .moved
            .iter()
            .filter(|moved| moved.placeable)
            .map(|moved| moved.id.as_str())
            .collect();
        let whole = self.held_whole(&placeable);
        let (placed, wanted): (Vec<_>, Vec<_>) = moves
            .moved
            .iter()
            .partition(|moved| moved.placeable && whole.contains(moved.id.as_str()));
        if !wanted.is_empty() {
            let mut fetch: Vec<&str> = args
                .iter()
                .copied()
                .filter(|word| *word == "fetch" || word.starts_with('-'))
                .collect();
            fetch.push(crate::fetch_unchanged::plan(args)?.remote);
            fetch.extend(
                wanted
                    .iter()
                    .flat_map(|moved| &moved.specs)
                    .map(String::as_str),
            );
            let blobs = fetches_blobs(&fetch);
            if blobs {
                fetch.retain(|word| *word != "--no-filter");
                fetch.insert(1, EVERY_BLOB);
            }
            let tips = self.fetch_tips(&fetch);
            let mut cmd = self.command();
            if blobs && !self.lazy_fetch {
                cmd.args(NO_GRAPH_WRITE).env("GIT_NO_LAZY_FETCH", "0");
            }
            cmd.args(as_formatted(&fetch)).args(&tips);
            for (key, value) in route_env(route) {
                cmd.env(key, value);
            }
            let left = crate::deadline::bounded(timeout)?;
            let began = Instant::now();
            let fetched = run_bounded_for(cmd, &fetch.join(" "), None, left);
            let spent = began.elapsed();
            record_time(&fetch, spent);
            record_tier(&fetch, true, unreached_by(true, &fetched).is_none(), spent);
            if !fetched.is_ok_and(|out| out.status.success())
                && !self
                    .steps_left(&crate::fetch_moved::steps(&wanted, &[]))?
                    .is_empty()
            {
                return None;
            }
        }
        self.write_refs(&crate::fetch_moved::steps(&placed, &moves.gone))
    }

    /// G1308: writes the refs of `steps`, all or none. When another process that fetches into this
    /// store wrote some of them first, that refuses the whole, so the others are written then.
    fn write_refs(&self, steps: &[crate::fetch_moved::Step]) -> Option<()> {
        let write = |steps: &[crate::fetch_moved::Step]| {
            let updates = crate::fetch_moved::transaction(steps);
            updates.is_empty()
                || self
                    .quick_read(&["update-ref", "--stdin"], &updates)
                    .is_some()
        };
        if write(steps) {
            return Some(());
        }
        let left = self.steps_left(steps)?;
        (left.len() < steps.len() && write(&left)).then_some(())
    }

    /// G1308: the steps of `steps` that this store's refs do not show as done.
    fn steps_left(
        &self,
        steps: &[crate::fetch_moved::Step],
    ) -> Option<Vec<crate::fetch_moved::Step>> {
        let mut reading = vec!["for-each-ref", "--format=%(objectname)%09%(refname)"];
        reading.extend(steps.iter().map(|step| step.name.as_str()));
        let now = crate::fetch_unchanged::refs(self.quick_read(&reading, "")?.as_bytes());
        Some(crate::fetch_moved::left(steps, &now))
    }

    /// G1307: the ids of `ids` whose objects this store holds, with all they reach that its refs
    /// do not reach already: what Git asks of a fetched id before it writes a ref, without
    /// the list of every promised object. None when one of them lacks an object.
    fn held_whole(&self, ids: &[&str]) -> std::collections::BTreeSet<String> {
        let none = std::collections::BTreeSet::new;
        if ids.is_empty() {
            return none();
        }
        let asked = ids.join("\n") + "\n";
        let Some(said) = self.quick_read(&["cat-file", "--batch-check=%(objectname)"], &asked)
        else {
            return none();
        };
        let held: std::collections::BTreeSet<String> = said
            .lines()
            .filter(|line| !line.contains(' '))
            .map(str::to_owned)
            .collect();
        if held.is_empty() {
            return held;
        }
        let tips = held.iter().fold(String::new(), |all, id| all + id + "\n");
        let walk = [
            "rev-list",
            "--objects",
            "--quiet",
            "--stdin",
            "--not",
            "--all",
        ];
        match self.quick_read(&walk, &tips) {
            Some(_) => held,
            None => none(),
        }
    }

    /// The output of the local command `args` with `input`, or `None` when it fails.
    fn quick_read(&self, args: &[&str], input: &str) -> Option<String> {
        let mut cmd = self.command();
        cmd.args(args);
        let began = Instant::now();
        let read = run_bounded_for(
            cmd,
            &args.join(" "),
            Some(input.as_bytes()),
            GIT_CALL_TIMEOUT,
        );
        record_time(args, began.elapsed());
        let read = read.ok().filter(|out| out.status.success())?;
        Some(String::from_utf8_lossy(&read.stdout).into_owned())
    }

    /// G1097: whether every ref the fetch of `plan` writes is as `route` lists its source
    /// (G1250: [`Held`]); `Unread` when either read fails. `None` for a remote whose config that
    /// module does not judge.
    fn refs_held(
        &self,
        plan: &crate::fetch_unchanged::Plan<'_>,
        route: &Route,
        timeout: std::time::Duration,
    ) -> Option<Held> {
        use crate::fetch_unchanged::{self as judge, Spec};
        let configured = judge::configured(plan.remote, &self.config_entries()?)?;
        let prunes = judge::prunes(plan, &configured)?;
        if prunes && !plan.without.is_empty() {
            return None;
        }
        let mut listing = vec!["ls-remote", "--refs", plan.remote];
        listing.extend(plan.specs.iter().map(Spec::source));
        let probe = timeout.min(judge::PROBE_MOST);
        // G1153: an origin on this machine is listed there.
        let listed = if let Some(answer) = self.list_in_origin(&listing, route, probe) {
            answer
        } else {
            let mut cmd = self.command();
            cmd.args(&listing);
            for (key, value) in route_env(route) {
                cmd.env(key, value);
            }
            let began = Instant::now();
            let listed = run_bounded_for(cmd, &listing.join(" "), None, probe);
            let spent = began.elapsed();
            record_time(&listing, spent);
            record_tier(&listing, true, unreached_by(true, &listed).is_none(), spent);
            let Some(listed) = listed.ok().filter(|out| out.status.success()) else {
                return Some(Held::Unread);
            };
            listed
        };
        let mut remote = judge::refs(&listed.stdout);
        remote.retain(|name, _| !plan.leaves_out(name));
        let mut reading = vec!["for-each-ref", "--format=%(objectname)%09%(refname)"];
        reading.extend(
            plan.specs
                .iter()
                .chain(&configured.fetch)
                .map(Spec::listing),
        );
        let mut cmd = self.command();
        cmd.args(&reading);
        let began = Instant::now();
        let read = run_bounded_for(cmd, &reading.join(" "), None, GIT_CALL_TIMEOUT);
        record_time(&reading, began.elapsed());
        let Some(read) = read.ok().filter(|out| out.status.success()) else {
            return Some(Held::Unread);
        };
        let local = judge::refs(&read.stdout);
        if judge::unchanged(plan, &configured, prunes, &remote, &local) {
            return Some(Held::All);
        }
        Some(Held::Moved(crate::fetch_moved::moves(
            plan,
            &configured,
            prunes,
            &remote,
            &local,
        )))
    }

    /// The answer of the call `args` that its route lets this process give without the call:
    /// a fetch that would change no ref (G1097), or a listing of an origin on this machine (G1153).
    fn answered_by_origin(
        &self,
        args: &[&str],
        route: &Route,
        timeout: std::time::Duration,
    ) -> Option<Output> {
        self.fetch_unchanged(args, route, timeout)
            .or_else(|| self.list_in_origin(args, route, timeout))
    }

    /// G1153: the answer of the listing `args` when the store's origin, as `route` names it,
    /// is a bare repository on this machine: one `for-each-ref` there, in the environment Git
    /// gives a process it starts in a repository on this machine ([`crate::origin_list`]).
    /// `None`, and the listing runs, for a listing that module does not read, a remote the route
    /// does not send there, a config that changes how Git lists it, and a read that fails.
    fn list_in_origin(
        &self,
        args: &[&str],
        route: &Route,
        timeout: std::time::Duration,
    ) -> Option<Output> {
        use crate::origin_list as list;
        let plan = list::plan(args)?;
        let at = PathBuf::from(
            route
                .origin
                .strip_prefix("file://")
                .unwrap_or(&route.origin),
        );
        let readable = at.is_absolute()
            && is_bare_dir(&at)
            && list::reaches(plan.remote, &self.config_entries()?, &route.hosted)
            && list::hides_none(&Git::new(&at).config_entries()?);
        if !readable {
            return None;
        }
        let mut reading = vec![
            "for-each-ref".to_owned(),
            format!("--format={}", plan.format()),
        ];
        reading.extend(plan.places().into_iter().map(str::to_owned));
        let mut cmd = Command::new("git");
        cmd.arg(format!("--git-dir={}", at.display()))
            .args(&reading);
        for key in list::LOCAL_REPO_ENV {
            cmd.env_remove(key);
        }
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1");
        let began = Instant::now();
        let read = run_bounded_for(cmd, &reading.join(" "), None, timeout).ok()?;
        let spent = began.elapsed();
        let stdout = plan
            .answer(&read.stdout)
            .filter(|_| read.status.success())?;
        record_time(args, spent);
        record_tier(args, true, true, spent);
        Some(Output {
            status: std::process::ExitStatus::default(),
            stdout,
            stderr: Vec::new(),
        })
    }

    /// G1097: every entry of the config Git reads here, in Git's order, with its key as
    /// `git config --list` writes it and its value (`None` for a key with no value), from this
    /// handle's snapshot ([`Snapshot`]), listed again after a write or a change of its files.
    fn config_entries(&self) -> Option<Vec<(String, Option<String>)>> {
        let mut snapshots = SNAPSHOTS.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = snapshots.entry(self.dir.clone()).or_default();
        let writes = CONFIG_WRITES.load(Ordering::SeqCst);
        if slot
            .as_ref()
            .is_none_or(|snapshot| snapshot.writes != writes || snapshot.changed())
        {
            *slot = Some(self.list_config(writes).ok()?);
        }
        let snapshot = slot.as_ref()?;
        Some(
            snapshot
                .entries
                .iter()
                .map(|entry| {
                    (
                        String::from_utf8_lossy(&entry.key).into_owned(),
                        entry
                            .value
                            .as_deref()
                            .map(|value| String::from_utf8_lossy(value).trim_end().to_owned()),
                    )
                })
                .collect(),
        )
    }

    /// Where `git <args>`, a call to a remote, goes: to the store's origin when the store has
    /// one and the origin serves the call ([`through_origin`]). A call no trunk would route (a
    /// fetch by object id, a clone) never asks for the store's route: finding it reads the
    /// store's config, which a blob-less clone fetches by id.
    ///
    /// # Errors
    ///
    /// The store's origin cannot be found: the call is not made, since a write that went to the
    /// hosted remote instead would bypass the origin.
    fn way_for(&self, args: &[&str]) -> Result<Way, GitError> {
        if !through_origin(args, None) {
            return Ok(Way::Direct);
        }
        let Some(common) = self.store_dir() else {
            return Ok(Way::Direct);
        };
        let route = route_of(&common).map_err(|why| GitError::Failed {
            args: args.join(" "),
            stderr: format!("bay origin: {why}"),
        })?;
        let Some(route) = route.filter(|route| through_origin(args, Some(&route.trunk))) else {
            return Ok(Way::Direct);
        };
        // The calls of a store whose origin did not answer go past it for a while.
        let push = command_of(args) == Some("push");
        match origin_down(&common, &route.origin) {
            None => Ok(Way::Origin(route)),
            // G1166: the store origin's peer holds main.
            Some(Down::Peer) => Ok(Way::Origin(peer_route(&common, &route).unwrap_or(route))),
            Some(Down::Relay) if push => Ok(Way::Relay(route)),
            // G1073: a write while the calls go to the hosted remote asks again
            // how the origin works, since it may serve the relay, or tail, by now.
            Some(Down::Hosted) if push => match self.markers(&route) {
                Ok(Markers { relay: true, .. }) => {
                    // G1090: a record every process reads says the same from now on.
                    let shared = down_recorded(&common, &route.origin).is_some();
                    set_down(&common, &route.origin, Some(Down::Relay), shared);
                    Ok(Way::Relay(route))
                }
                Ok(Markers { tails: true, .. }) => {
                    set_down(&common, &route.origin, None, false);
                    Ok(Way::Origin(route))
                }
                _ => Ok(Way::Direct),
            },
            Some(_) => Ok(Way::Direct),
        }
    }

    /// G1152, G1184: the URL of the bay origin that the push `args` of this store goes to now
    /// ([`crate::inplace`]); `None` when the push goes to another place.
    #[must_use]
    pub fn origin_of_push(&self, args: &[&str]) -> Option<String> {
        match self.way_for(args) {
            Ok(Way::Origin(route)) => Some(route.origin),
            _ => None,
        }
    }

    /// G1085 (seen 2026-12-07: once a fleet's origin tailed, the status reads of its
    /// stores said no runner ran while seven did). A status sweep asks for bay's refs and each
    /// promotion target in one fetch. A target is a branch the origin does not serve
    /// ([`through_origin`]), so the whole sweep went to the hosted remote, whose copies of what a
    /// tailing origin keeps to itself (presence, leases, live) stopped at the switch. The
    /// refspecs of one fetch from `remote` split by where they go: those the store's origin
    /// serves, then the rest, for the hosted remote. `None` when one call takes them all: the
    /// store has no origin, its calls go past it now, or every refspec goes the same way.
    ///
    /// # Errors
    ///
    /// The store names an origin and its route cannot be found.
    pub fn origin_split(
        &self,
        remote: &str,
        refspecs: &[String],
    ) -> Result<Option<OriginSplit>, GitError> {
        let routable = |spec: &String, trunk: Option<&str>| {
            through_origin(&["fetch", remote, spec.as_str()], trunk)
        };
        // A call no trunk would route never asks for the store's route ([`Self::way_for`]).
        if !refspecs.iter().any(|spec| routable(spec, None)) {
            return Ok(None);
        }
        let Some(common) = self.store_dir() else {
            return Ok(None);
        };
        let route = route_of(&common).map_err(|why| GitError::Failed {
            args: format!("fetch {remote}"),
            stderr: format!("bay origin: {why}"),
        })?;
        let Some(route) = route else {
            return Ok(None);
        };
        // G1166: a peer that holds main serves what the origin would.
        if origin_down(&common, &route.origin).is_some_and(|down| down != Down::Peer) {
            return Ok(None);
        }
        let (served, hosted): (Vec<String>, Vec<String>) = refspecs
            .iter()
            .cloned()
            .partition(|spec| routable(spec, Some(&route.trunk)));
        Ok((!served.is_empty() && !hosted.is_empty()).then_some((served, hosted)))
    }

    /// Where a call `route` sent to an origin that never answered (`why`) goes
    /// instead, as the hosted remote's [`Markers`] say. G1073: while the origin serves the relay,
    /// this store's writes go by it and its reads go to the hosted remote. Else while the hosted
    /// remote holds no [`crate::names::ORIGIN_TAILS`] its calls go to the hosted remote: an
    /// origin that works through its hosted remote takes nothing the hosted remote lacks, and it
    /// takes what other writers write there. Either holds for [`ORIGIN_DOWN_FOR`]. An origin that
    /// tails and serves no relay may hold what the hosted remote lacks, so the call waits for it.
    ///
    /// # Errors
    ///
    /// What to add to the call's own answer: the origin tails, or the hosted remote did not say.
    fn past_origin(&self, route: &Route, why: &str) -> Result<Down, String> {
        let origin = crate::origin::shown(&route.origin);
        let unreachable = format!("\nbay origin: ORIGIN_UNREACHABLE {origin}");
        let markers = self
            .markers(route)
            .map_err(|said| format!("{unreachable}: {said}\n"))?;
        // G1166: another origin holds main now; every bay process of the store goes there.
        if let Some(common) = self.store_dir()
            && let Some(holder) = markers
                .epoch
                .as_deref()
                .and_then(|epoch| self.epoch_holder(route, epoch))
                .filter(|holder| *holder != route.origin)
        {
            remember_peer(&common, &holder);
            set_down(&common, &route.origin, Some(Down::Peer), true);
            crate::stderr_line!(
                "bay origin: {origin} does not take this call: {}; {} holds main, so this store's calls go there for {} s",
                down_reason(why).0.trim(),
                crate::origin::shown(&holder),
                ORIGIN_DOWN_FOR.as_secs()
            );
            return Ok(Down::Peer);
        }
        let down = if markers.relay {
            Down::Relay
        } else if markers.tails {
            return Err(format!(
                "{unreachable}: the origin tails, so bay waits for it\n"
            ));
        } else {
            Down::Hosted
        };
        let (first, shared) = down_reason(why);
        if let Some(common) = self.store_dir() {
            set_down(&common, &route.origin, Some(down), shared);
        }
        let shown_hosted = route
            .hosted
            .first()
            .map_or_else(String::new, |hosted| crate::origin::shown(hosted));
        let goes = if down == Down::Relay {
            format!(
                "it serves the relay on {shown_hosted}, so this store's writes go by the relay and its reads go there"
            )
        } else {
            format!("it works through {shown_hosted}, so this store's calls go there")
        };
        let every = if shared {
            ", in every bay process of this store"
        } else {
            ""
        };
        crate::stderr_line!(
            "bay origin: ORIGIN_UNREACHABLE {origin}: {}; {goes} for {} s{every}",
            first.trim(),
            ORIGIN_DOWN_FOR.as_secs()
        );
        Ok(down)
    }

    /// G1166: the origin the epoch commit `epoch` names as the one that holds main, read from the
    /// first hosted remote of `route` unless this store holds it; `None` when it cannot be read.
    fn epoch_holder(&self, route: &Route, epoch: &str) -> Option<String> {
        let read = |args: &[&str], bound: std::time::Duration| {
            let mut cmd = self.command();
            cmd.args(args);
            run_bounded_for(cmd, &args.join(" "), None, bound)
                .ok()
                .filter(|read| read.status.success())
        };
        let commit = ["cat-file", "commit", epoch];
        let text = read(&commit, GIT_CALL_TIMEOUT).or_else(|| {
            let hosted = route.hosted.first()?.as_str();
            let bound = crate::deadline::bounded(GIT_NETWORK_TIMEOUT)?;
            read(
                &["fetch", "--no-tags", "--no-write-fetch-head", hosted, epoch],
                bound,
            )?;
            read(&commit, GIT_CALL_TIMEOUT)
        })?;
        crate::origin::peer::Epoch::parse(epoch, &String::from_utf8_lossy(&text.stdout))
            .map(|epoch| epoch.holder)
    }

    /// G1073: reads the [`Markers`] of the store's origin from the first hosted remote of
    /// `route`, in one call.
    ///
    /// # Errors
    ///
    /// The store names no hosted remote, no time is left, or the hosted remote did not say.
    fn markers(&self, route: &Route) -> Result<Markers, String> {
        let Some(hosted) = route.hosted.first() else {
            return Err("the store names no hosted remote".to_owned());
        };
        let Some(bound) = crate::deadline::bounded(GIT_NETWORK_TIMEOUT) else {
            return Err("no time is left to ask the hosted remote".to_owned());
        };
        let (tails, relay) = (crate::names::ORIGIN_TAILS, crate::names::RELAY_SERVED);
        let epoch = crate::names::ORIGIN_EPOCH;
        let mut cmd = self.command();
        cmd.args(["ls-remote", "--refs", hosted.as_str(), tails, relay, epoch]);
        let display = format!(
            "ls-remote --refs {} {tails} {relay} {epoch}",
            crate::origin::shown(hosted)
        );
        let began = Instant::now();
        let read = run_bounded_for(cmd, &display, None, bound);
        record_time(&["ls-remote"], began.elapsed());
        record_tier(&["ls-remote"], false, true, began.elapsed());
        let unsaid = "the hosted remote did not say whether the origin tails";
        match read {
            Ok(read) if read.status.success() => {
                let out = String::from_utf8_lossy(&read.stdout);
                let held = |name: &str| {
                    out.lines()
                        .any(|line| line.split('\t').nth(1) == Some(name))
                };
                Ok(Markers {
                    tails: held(tails),
                    relay: held(relay),
                    epoch: out.lines().find_map(|line| {
                        let (oid, name) = line.split_once('\t')?;
                        (name == epoch).then(|| oid.to_owned())
                    }),
                })
            }
            Ok(read) => Err(format!(
                "{unsaid}: {}",
                String::from_utf8_lossy(&read.stderr).trim()
            )),
            Err(error) => Err(format!("{unsaid}: {}", error.message())),
        }
    }

    /// G104b: fetches the objects `names` name from the promisor remote in one explicit
    /// `fetch --stdin`. `None` in a full clone, or when no name resolves to an object id (a
    /// path the tree lacks); the reason, to add to Git's own, when the fetch fails.
    fn fetch_named(
        &self,
        names: &[String],
        timeout: std::time::Duration,
    ) -> Option<Result<(), String>> {
        let remote = self.promisor_remote()?;
        let mut ids = String::new();
        let mut resolved = Vec::new();
        for (name, oid) in self.resolve_names(names) {
            ids.push_str(&oid);
            ids.push('\n');
            resolved.push(name);
        }
        if ids.is_empty() {
            return None;
        }
        let fetched = self.run_bytes_for(
            &[
                "-c",
                "fetch.negotiationAlgorithm=noop",
                "fetch",
                "--no-tags",
                "--recurse-submodules=no",
                "--filter=blob:none",
                "--stdin",
                &remote,
            ],
            &[],
            Some(ids.as_bytes()),
            timeout,
        );
        Some(fetched.map(|_| ()).map_err(|error| {
            format!(
                "\n{} absent from this partial clone, and fetching it by id from its promisor remote {remote} failed: {}",
                resolved.join(", "),
                error.message()
            )
        }))
    }

    /// Each of `names` that resolves, with its object id, in the order given. A name is resolved
    /// through trees, which a blob-less store holds: no blob is read. G593 (seen 2026-10-30: a
    /// runner's red judgement took 682 s with its thread on a CPU for 12 s; its evidence read asked
    /// for each note at every depth of the notes tree, and each name absent from the tree cost a
    /// `rev-parse` of its own, about 27,000 of them): the `<rev>:<path>` names of one rev are
    /// resolved by one `ls-tree` a chunk. G1018 (seen 2026-12-02: a runner's pass took about 130 s,
    /// and 80 s of it went to 12,039 `rev-parse` processes, one for each ref of the changes its
    /// compaction moved that the store does not hold): full ref names are resolved by one
    /// `for-each-ref` a chunk ([`Git::refs_at`]). G1063: a full object id is its own object id, so
    /// no process is spent on it (a compaction asks for the entries of thousands of talks by id).
    /// G1095: the `<rev>:<path>` names are first read from the trees on their way
    /// ([`Git::walk_trees`]), for every rev at once, and listed only where that read cannot answer.
    /// A listing that fails resolves its names one at a time, as any other name is.
    fn resolve_names<'a>(&self, names: &'a [String]) -> Vec<(&'a str, String)> {
        let mut paths: Vec<(&str, &str)> = Vec::new();
        let mut refs: Vec<&str> = Vec::new();
        let mut alone: Vec<String> = Vec::new();
        let mut found: BTreeMap<String, String> = BTreeMap::new();
        for name in names {
            if crate::compact::is_object_id(name) {
                found.insert(name.clone(), name.clone());
            } else if let Some(rev_path) = tree_path(name) {
                paths.push(rev_path);
            } else if plain_ref(name) {
                refs.push(name);
            } else {
                alone.push(name.clone());
            }
        }
        for chunk in name_chunks(&refs) {
            match self.refs_at(chunk) {
                Ok(listed) => found.extend(listed),
                Err(_) => alone.extend(chunk.iter().map(|name| (*name).to_owned())),
            }
        }
        let mut by_rev: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (rev, path) in self.walk_trees(&paths, &mut found) {
            by_rev.entry(rev).or_default().push(path);
        }
        for (rev, paths) in by_rev {
            for chunk in name_chunks(&paths) {
                match self.listed(rev, chunk) {
                    Some(listed) => found.extend(
                        listed
                            .into_iter()
                            .map(|(path, oid)| (format!("{rev}:{path}"), oid)),
                    ),
                    None => alone.extend(chunk.iter().map(|path| format!("{rev}:{path}"))),
                }
            }
        }
        for name in alone {
            if let Ok(oid) = self.run(&["rev-parse", "--verify", "-q", &name]) {
                found.insert(name, oid);
            }
        }
        names
            .iter()
            .filter_map(|name| Some((name.as_str(), found.get(name)?.clone())))
            .collect()
    }

    /// The entries of `rev`'s tree at `paths`, each path with its object id: one `ls-tree`, with
    /// literal pathspecs. It names each tree it opens on the way (`-t`), or a path that is a tree
    /// above another path asked for goes unlisted. `None` when the listing fails.
    fn listed(&self, rev: &str, paths: &[&str]) -> Option<Vec<(String, String)>> {
        let mut args = vec!["ls-tree", "-z", "-t", "--full-tree", rev, "--"];
        args.extend_from_slice(paths);
        let out = self
            .run_bytes(&args, &[("GIT_LITERAL_PATHSPECS", "1")], None)
            .ok()?;
        Some(
            out.split(|&byte| byte == 0)
                .filter_map(|entry| {
                    let entry = std::str::from_utf8(entry).ok()?;
                    let (meta, path) = entry.split_once('\t')?;
                    let oid = meta.split(' ').nth(2)?;
                    Some((path.to_owned(), oid.to_owned()))
                })
                .collect(),
        )
    }

    /// G1095 (a measurement, 2026-12-08: in nine minutes two runners of a blob-less store started
    /// 9,804 `ls-tree` processes, 470 to 530 an op, 2 to 5 s of it: an evidence read in such a
    /// store asks again for each note a batch found missing, and the listing of G593 took one
    /// process for each producer's notes tree at each fanout depth): the `<rev>:<path>` names
    /// `paths`, each read from the trees on its way, a depth at a time. The trees of one depth,
    /// of every rev, are read together ([`Git::trees`]), and a tree named for good is read once
    /// in this process, so a notes tree asked again costs no Git call. A name found goes to
    /// `found`; a path a tree lacks, or that runs through an entry that is no tree, is absent.
    /// The names no tree read can answer (a rev that names no tree here, a tree the store lacks,
    /// a read that fails) are returned, to be listed as before.
    fn walk_trees<'a>(
        &self,
        paths: &[(&'a str, &'a str)],
        found: &mut BTreeMap<String, String>,
    ) -> Vec<(&'a str, &'a str)> {
        // Each name still open: its rev and path, the tree it is at, and the depth of that tree.
        let mut open: Vec<(&str, &str, String, usize)> = paths
            .iter()
            .map(|&(rev, path)| (rev, path, format!("{rev}^{{tree}}"), 0))
            .collect();
        let mut left = Vec::new();
        while !open.is_empty() {
            let wanted: std::collections::BTreeSet<&str> =
                open.iter().map(|(_, _, at, _)| at.as_str()).collect();
            let wanted: Vec<String> = wanted.into_iter().map(str::to_owned).collect();
            let trees = self.trees(&wanted);
            let mut next = Vec::new();
            for (rev, path, at, depth) in open {
                let Some(Some(tree)) = trees.get(&at) else {
                    left.push((rev, path));
                    continue;
                };
                let mut parts = path.split('/').skip(depth);
                let part = parts.next().unwrap_or_default();
                let last = parts.next().is_none();
                match tree_item(&tree.1, part.as_bytes(), tree.0) {
                    Some((_, id)) if last => {
                        found.insert(format!("{rev}:{path}"), id);
                    }
                    Some((true, id)) => next.push((rev, path, id, depth + 1)),
                    // The tree lacks the path, or it runs through a file or a submodule.
                    _ => {}
                }
            }
            open = next;
        }
        left
    }

    /// G1095: the tree each of `names` names, `None` for a name that names no tree this store
    /// holds, and for each name of a read that fails. A kept tree ([`TREES`]) costs no Git call;
    /// the others are read by one `cat-file --batch`, and those named for good are kept.
    fn trees(&self, names: &[String]) -> std::collections::HashMap<String, Option<KeptTree>> {
        let mut trees = std::collections::HashMap::new();
        let mut unread = Vec::new();
        {
            let kept = TREES.lock().unwrap_or_else(PoisonError::into_inner);
            for name in names {
                match kept.1.get(&(self.dir.clone(), name.clone())) {
                    Some(tree) => {
                        trees.insert(name.clone(), Some(std::sync::Arc::clone(tree)));
                    }
                    None => unread.push(name.clone()),
                }
            }
        }
        let read = self
            .answers(&unread)
            .unwrap_or_else(|_| vec![None; unread.len()]);
        let mut kept = TREES.lock().unwrap_or_else(PoisonError::into_inner);
        for (name, answer) in unread.into_iter().zip(read) {
            let tree = answer.and_then(|(header, raw)| {
                let mut words = header.split(' ');
                let id = words.next()?;
                (words.next() == Some("tree")).then(|| std::sync::Arc::new((id.len() / 2, raw)))
            });
            if let Some(tree) = &tree
                && fixed_object(&name)
                && tree.1.len() <= TREES_KEPT_BYTES / 64
            {
                if kept.0 + tree.1.len() > TREES_KEPT_BYTES {
                    *kept = (0, std::collections::HashMap::new());
                }
                kept.0 += tree.1.len();
                kept.1.insert(
                    (self.dir.clone(), name.clone()),
                    std::sync::Arc::clone(tree),
                );
            }
            trees.insert(name, tree);
        }
        trees
    }

    /// The refs among `names` (full ref names) this store holds, each with the object id it
    /// points at: one `for-each-ref`, each name a pattern. It reads no object, so a ref whose
    /// object the store lacks answers too. A pattern also matches the refs below the name, which
    /// are left out.
    fn refs_at(&self, names: &[&str]) -> Result<Vec<(String, String)>, GitError> {
        let asked: std::collections::HashSet<&str> = names.iter().copied().collect();
        let mut args = vec!["for-each-ref", "--format=%(objectname) %(refname)"];
        args.extend_from_slice(names);
        let out = self.run(&args)?;
        Ok(out
            .lines()
            .filter_map(|line| {
                let (oid, name) = line.split_once(' ')?;
                asked
                    .contains(name)
                    .then(|| (name.to_owned(), oid.to_owned()))
            })
            .collect())
    }

    /// Whether this store is a partial clone ([`Git::promisor_remote`]).
    #[must_use]
    pub fn is_partial(&self) -> bool {
        self.promisor_remote().is_some()
    }

    /// The remote a partial clone fetches its absent objects from, from this handle's config
    /// snapshot: `extensions.partialClone`, else the first remote whose `remote.<name>.promisor`
    /// is true. `None` in a full clone, or for a name Git would read as an option.
    fn promisor_remote(&self) -> Option<String> {
        let mut snapshots = SNAPSHOTS.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = snapshots.entry(self.dir.clone()).or_default();
        let writes = CONFIG_WRITES.load(Ordering::SeqCst);
        if slot
            .as_ref()
            .is_none_or(|snapshot| snapshot.writes != writes)
        {
            *slot = Some(self.list_config(writes).ok()?);
        }
        let snapshot = slot.as_ref()?;
        let text = |entry: &ConfigEntry| {
            String::from_utf8_lossy(entry.value.as_deref().unwrap_or_default())
                .trim()
                .to_owned()
        };
        let named = snapshot
            .entries
            .iter()
            .rev()
            .find(|entry| entry.key == b"extensions.partialclone")
            .map(text)
            .or_else(|| {
                // Each remote's last `promisor` setting wins; the first remote it makes one.
                let mut remotes: Vec<(&[u8], bool)> = Vec::new();
                for entry in &snapshot.entries {
                    let Some(name) = entry
                        .key
                        .strip_prefix(b"remote.")
                        .and_then(|key| key.strip_suffix(b".promisor"))
                    else {
                        continue;
                    };
                    let on = entry.value.is_none() || config_true(&text(entry));
                    match remotes.iter_mut().find(|(known, _)| *known == name) {
                        Some(known) => known.1 = on,
                        None => remotes.push((name, on)),
                    }
                }
                remotes
                    .into_iter()
                    .find(|(_, on)| *on)
                    .map(|(name, _)| String::from_utf8_lossy(name).into_owned())
            })?;
        (!named.is_empty() && !named.starts_with('-')).then_some(named)
    }

    /// `git` aimed at this repository, with no arguments yet: for a call that streams its
    /// output instead of collecting it, and so bounds itself.
    #[must_use]
    pub fn command(&self) -> Command {
        let mut cmd = Command::new("git");
        if self.bare_dir {
            cmd.arg(format!("--git-dir={}", self.dir.display()));
        } else {
            cmd.arg("-C").arg(&self.dir);
        }
        cmd.arg("-c")
            .arg(format!("{}={}", REFTABLE_LOCK_WAIT.0, REFTABLE_LOCK_WAIT.1));
        if self.lazy_fetch {
            cmd.args(NO_GRAPH_WRITE);
        }
        if self.writes_tree {
            cmd.args(TREE_WRITES);
        }
        // G104: bay reads some of Git's answers by their words, so every call runs in the C
        // locale (which also stops `LANGUAGE` from translating them) and never prompts.
        cmd.env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
        // G104b: Git fetches no absent object on its own, unless this handle means it to.
        cmd.env("GIT_NO_LAZY_FETCH", if self.lazy_fetch { "0" } else { "1" });
        match self.quarantine {
            Quarantine::Inherited => {}
            Quarantine::Objects => {
                cmd.env_remove(QUARANTINE_ENV[0]);
            }
            Quarantine::Left => {
                for key in QUARANTINE_ENV {
                    cmd.env_remove(key);
                }
            }
        }
        cmd
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The common directory of the store this handle reads, as [`Git::common_dir`] found it, or
    /// else from the files Git keeps there and never a spawn: the `.git` of the nearest work tree
    /// up from its directory (a linked work tree's names its directory), and that directory's
    /// `commondir` when it has one.
    pub(crate) fn store_dir(&self) -> Option<PathBuf> {
        // G969: an answer another thread is still asking for is not waited for.
        let answer = COMMON_DIRS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.dir)
            .cloned();
        if let Some(known) = answer.and_then(|answer| {
            let held = answer.try_lock().ok()?;
            held.clone()
        }) {
            return Some(PathBuf::from(known));
        }
        let git_dir = if self.bare_dir {
            self.dir.clone()
        } else {
            let dir = std::fs::canonicalize(&self.dir).ok()?;
            let (root, dot) = dir
                .ancestors()
                .map(|root| (root, root.join(".git")))
                .find(|(_, dot)| dot.exists())?;
            if dot.is_dir() {
                dot
            } else {
                let text = std::fs::read_to_string(&dot).ok()?;
                root.join(text.strip_prefix("gitdir:")?.trim())
            }
        };
        Some(match std::fs::read_to_string(git_dir.join("commondir")) {
            Ok(common) => git_dir.join(common.trim()),
            Err(_) => git_dir,
        })
    }

    /// Whether `rev` names an existing object.
    #[must_use]
    pub fn exists(&self, rev: &str) -> bool {
        self.run(&["cat-file", "-e", rev]).is_ok()
    }

    /// Whether `ancestor` is an ancestor of `descendant`, or the same commit, as
    /// `git merge-base --is-ancestor` answers: exit 0 is yes and exit 1 is no. Every other
    /// answer, a missing object among them, is an error and never "no". bay's one reading of
    /// ancestry.
    ///
    /// # Errors
    ///
    /// Git cannot run, or it exits other than 0 or 1 (an absent object, a name that is no
    /// commit).
    pub fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
        // G721: whether one commit is an ancestor of another never changes.
        let facts = (fixed_name(ancestor) && fixed_name(descendant))
            .then(|| self.facts())
            .flatten()
            .map(|(common, context)| {
                let key = crate::facts::key(&context, "is-ancestor", &[ancestor, descendant], None);
                (key, common)
            });
        if let Some((key, common)) = &facts
            && let Some(kept) = crate::facts::get(common, key)
        {
            return Ok(kept == b"1");
        }
        let answer = self.is_ancestor_of_git(ancestor, descendant)?;
        if let Some((key, common)) = &facts {
            crate::facts::put(common, key, if answer { b"1" } else { b"0" });
        }
        Ok(answer)
    }

    fn is_ancestor_of_git(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
        let (code, _, stderr) = self
            .run_status(&["merge-base", "--is-ancestor", ancestor, descendant])
            .map_err(|error| error.message())?;
        match code {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(format!(
                "git merge-base --is-ancestor {ancestor} {descendant}: {stderr}"
            )),
        }
    }

    /// G739: while ref reads are kept, answers each `(name, object)` a listing just read, so a
    /// [`Git::ref_target`] of one of them after it runs no Git.
    pub fn remember_refs<'a>(&self, listed: impl IntoIterator<Item = (&'a str, &'a str)>) {
        let mut reads = HOOK_READS.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(reads) = reads.as_mut() else {
            return;
        };
        for (name, object) in listed {
            let key = (
                self.dir.clone(),
                vec![
                    "rev-parse".to_owned(),
                    "--verify".to_owned(),
                    "-q".to_owned(),
                    format!("{name}^{{object}}"),
                ],
            );
            reads.insert(
                key,
                std::sync::Arc::new(Mutex::new(Some(format!("{object}\n").into_bytes()))),
            );
        }
    }

    /// G1098 (a measurement, 2026-12-08: two runners ran 3,399 `rev-parse` of a shard index in
    /// nine minutes, about 100 in a row each pass, one for each shard it read): the refs among
    /// `names` (full ref names) this store holds, each with the object it points at, from one
    /// `for-each-ref` for each chunk of names. Unlike [`Git::ref_target`], it reads no object, so a
    /// ref whose object the store lacks answers too.
    ///
    /// # Errors
    ///
    /// A listing fails (see [`Git::run`]).
    pub fn ref_targets(
        &self,
        names: &[&str],
    ) -> Result<std::collections::HashMap<String, String>, GitError> {
        let mut targets = std::collections::HashMap::new();
        for chunk in name_chunks(names) {
            targets.extend(self.refs_at(chunk)?);
        }
        Ok(targets)
    }

    /// The object a ref points at, or `None` when the ref does not exist.
    ///
    /// # Errors
    ///
    /// See [`Git::run`].
    pub fn ref_target(&self, name: &str) -> Result<Option<String>, GitError> {
        match self.run(&["rev-parse", "--verify", "-q", &format!("{name}^{{object}}")]) {
            Ok(oid) => Ok(Some(oid)),
            Err(GitError::Failed { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The text of the file at `path` in the tree of `commit`, or `None` when that tree has no
    /// such path (or `commit` names no tree this store holds). G104b: a path the tree names
    /// whose blob cannot be read, here or by id from a partial clone's promisor remote, is an
    /// error that names it, never `None`. The tree decides absence; no blob is read for it.
    /// G975: the blob and the tree that would name it are asked in one batch read (this
    /// process's open reader when `commit` is an object id), so an absent path costs no second
    /// Git call.
    ///
    /// # Errors
    ///
    /// The tree names the file and its blob cannot be read, or a git fault.
    pub fn file_at(&self, commit: &str, path: &str) -> Result<Option<String>, GitError> {
        let spec = format!("{commit}:{path}");
        let (parent, leaf) = match path.rsplit_once('/') {
            Some((dir, leaf)) => (format!("{commit}:{dir}"), leaf),
            None => (format!("{commit}^{{tree}}"), path),
        };
        let mut read = self.answers(&[spec.clone(), parent])?.into_iter();
        let unread = |why: String| GitError::Failed {
            args: format!("cat-file blob {spec}"),
            stderr: why,
        };
        match (read.next().flatten(), read.next().flatten()) {
            (Some((header, content)), _) if header.split(' ').nth(1) == Some("blob") => {
                let text = String::from_utf8(content).map_err(|_| GitError::NotUtf8 {
                    args: format!("cat-file blob {spec}"),
                })?;
                Ok(Some(text.trim_end().to_owned()))
            }
            (Some((header, _)), _) => Err(unread(format!("{spec} is not a blob: {header}"))),
            (None, Some((header, tree))) if header.split(' ').nth(1) == Some("tree") => {
                let id_bytes = header.split(' ').next().map_or(0, |id| id.len() / 2);
                match tree_entry(&tree, leaf.as_bytes(), id_bytes) {
                    Some(id) => Err(unread(format!(
                        "bad object {id}: the tree names {path} and its blob cannot be read"
                    ))),
                    None => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    /// G200b: the contents of each object `names` names (an object id, or `<commit>:<path>`),
    /// in their order, read by one `git cat-file --batch`: `None` for a name Git answers
    /// `missing` (or `ambiguous`). No spawn when `names` is empty. A caller that must tell a
    /// path its tree lacks from a blob it cannot read asks [`Git::file_at`] for a `None` name.
    ///
    /// # Errors
    ///
    /// A git fault, a name that holds a newline, or an answer this cannot read.
    pub fn objects(&self, names: &[String]) -> Result<Vec<Option<Vec<u8>>>, GitError> {
        Ok(self
            .answers(names)?
            .into_iter()
            .map(|answer| answer.map(|(_, content)| content))
            .collect())
    }

    /// [`Git::objects`], each answer with its header (`<id> <type> <size>`).
    fn answers(&self, names: &[String]) -> Result<Vec<BatchAnswer>, GitError> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let unreadable = |why: String| GitError::Failed {
            args: "cat-file --batch".to_owned(),
            stderr: why,
        };
        if names.iter().any(|name| name.contains('\n')) {
            return Err(unreadable("an object name holds a newline".to_owned()));
        }
        let mut input = names.join("\n");
        input.push('\n');
        let out = self.run_bytes(&["cat-file", "--batch"], &[], Some(input.as_bytes()))?;
        let mut rest = out.as_slice();
        let mut read = Vec::with_capacity(names.len());
        for name in names {
            let end = rest
                .iter()
                .position(|&byte| byte == b'\n')
                .ok_or_else(|| unreadable(format!("no answer for {name}")))?;
            let header = String::from_utf8_lossy(&rest[..end]).into_owned();
            rest = &rest[end + 1..];
            if header.ends_with(" missing") || header.ends_with(" ambiguous") {
                read.push(None);
                continue;
            }
            let size = header
                .rsplit(' ')
                .next()
                .and_then(|size| size.parse::<usize>().ok())
                .filter(|size| rest.len() > *size && rest[*size] == b'\n')
                .ok_or_else(|| unreadable(format!("a malformed answer for {name}: {header}")))?;
            read.push(Some((header, rest[..size].to_vec())));
            rest = &rest[size + 1..];
        }
        Ok(read)
    }

    /// G720, G721: the answer of the fixed query `args`: this process's first answer, else one
    /// another process kept, else Git's, kept for both.
    fn run_fixed(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        timeout: std::time::Duration,
    ) -> Result<Vec<u8>, GitError> {
        let key = (
            self.dir.clone(),
            args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
            input.unwrap_or_default().to_vec(),
        );
        let slot = {
            let mut answers = FIXED_ANSWERS.lock().unwrap_or_else(PoisonError::into_inner);
            if answers.len() >= FIXED_ANSWERS_KEPT {
                answers.clear();
            }
            std::sync::Arc::clone(answers.entry(key).or_default())
        };
        let mut answer = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(answer) = answer.as_ref() {
            return Ok(answer.clone());
        }
        // G721: another process may have asked it already.
        let facts = self
            .facts()
            .map(|(common, context)| (crate::facts::key(&context, "query", args, input), common));
        if let Some((key, common)) = &facts
            && let Some(kept) = crate::facts::get(common, key)
        {
            *answer = Some(kept.clone());
            return Ok(kept);
        }
        let read = self.run_bytes_uncached(args, &[], input, timeout);
        if let Ok(read) = &read
            && !(args.first() == Some(&"cat-file") && self.unsettled(read, input, timeout))
        {
            if read.len() <= FIXED_ANSWER_BYTES {
                *answer = Some(read.clone());
            }
            if let Some((key, common)) = &facts {
                crate::facts::put(common, key, read);
            }
        }
        read
    }

    /// G736: whether the answer `read` of a batch over the names `input` holds what this store
    /// holds now, which a fetch can change: a name ambiguous, or a name missing that is no path
    /// in an object this store holds. A path missing from a tree held here is missing for good:
    /// the tree is what its id names.
    fn unsettled(&self, read: &[u8], input: Option<&[u8]>, timeout: std::time::Duration) -> bool {
        if contains(read, b" ambiguous\n") {
            return true;
        }
        if !contains(read, b" missing\n") {
            return false;
        }
        // In a partial clone a blob the store has not fetched yet is missing too.
        if self.is_partial() {
            return true;
        }
        let Some(names) = input.and_then(|input| std::str::from_utf8(input).ok()) else {
            return true;
        };
        let names: std::collections::HashSet<&str> = names
            .lines()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect();
        let mut held = std::collections::BTreeSet::new();
        for line in read.split(|&byte| byte == b'\n') {
            let Some(name) = line
                .strip_suffix(b" missing")
                .and_then(|name| std::str::from_utf8(name).ok())
                .filter(|name| names.contains(name))
            else {
                continue;
            };
            match name.split_once(':') {
                Some((rev, _)) => {
                    held.insert(rev.to_owned());
                }
                None => return true,
            }
        }
        let mut check = String::new();
        for rev in &held {
            check.push_str(rev);
            check.push('\n');
        }
        self.run_bytes_uncached(
            &["cat-file", "--batch-check=%(objectname)"],
            &[],
            Some(check.as_bytes()),
            timeout,
        )
        .map_or(true, |found| contains(&found, b" missing\n"))
    }

    /// G721: where this store keeps answers that cannot change, and the context they are keyed
    /// under (the Git version and the digest of the config Git reads here). `None` where history
    /// can change under a commit (replace refs, shallow history) or nothing can be kept.
    /// G731: the store's common directory, where answers that depend only on bytes (a
    /// signature's verdict) are kept; none for a process that writes the tree.
    #[must_use]
    pub fn answer_store(&self) -> Option<PathBuf> {
        if self.writes_tree {
            return None;
        }
        self.store_dir()
    }

    /// G721: the store's common directory and the context its answers are keyed under, or
    /// `None` where no answer can be kept ([`Git::answer_store`], [`Git::fact_context`]). G987:
    /// a verdict on a commit's signature is kept under it too, as it reads Git's config.
    pub(crate) fn facts(&self) -> Option<(PathBuf, String)> {
        if self.writes_tree {
            return None;
        }
        let common = self.store_dir()?;
        let context = {
            let mut contexts = FACT_CONTEXTS.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(known) = contexts.get(&common) {
                known.clone()
            } else {
                let context = self.fact_context(&common);
                contexts.insert(common.clone(), context.clone());
                context
            }
        }?;
        Some((common, context))
    }

    /// The context of [`Git::facts`] for the store at `common`, read once per process.
    ///
    /// G773 (a measurement, 2026-11-17: a shallow store kept no fact, so each of its reads walked
    /// the same history again, 4 s a listing under load): a shallow store's facts are kept under
    /// its boundary, the `shallow` file's commits. A fetch that moves the boundary moves the
    /// context, and no fact of the old boundary answers again.
    fn fact_context(&self, common: &Path) -> Option<String> {
        if common.join("refs/replace").exists() {
            return None;
        }
        if self.replace_refs(common)? {
            return None;
        }
        let digest = self.config_digest()?;
        let boundary = match std::fs::read(common.join("shallow")) {
            Ok(boundary) => crate::agent_settings::hex(&crate::facts::key(
                "shallow",
                "boundary",
                &[],
                Some(&boundary),
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return None,
        };
        Some(format!("{}\0{digest}\0{boundary}", git_identity()?))
    }

    /// G721: whether the store at `common` holds replace refs, mostly without Git: a loose one is
    /// a file under `refs/replace`; a packed one a line of `packed-refs`, whose verdict is kept
    /// beside the facts by that file's length and time, so a short process (a hook) reads a few
    /// bytes, not the file. A reftable store asks Git. `None` when it cannot be told.
    fn replace_refs(&self, common: &Path) -> Option<bool> {
        if common.join("refs/replace").exists() {
            return Some(true);
        }
        if common.join("reftable").exists() {
            let listed = self
                .run_bytes_uncached(
                    &[
                        "for-each-ref",
                        "--count=1",
                        "--format=%(refname)",
                        "refs/replace/",
                    ],
                    &[],
                    None,
                    GIT_CALL_TIMEOUT,
                )
                .ok()?;
            return Some(!listed.is_empty());
        }
        let packed = common.join("packed-refs");
        let Ok(meta) = std::fs::metadata(&packed) else {
            return Some(false);
        };
        let modified = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        let mark = format!("{}/{modified}", meta.len());
        let verdict = common.join("bay/facts-replace");
        if let Ok(kept) = std::fs::read_to_string(&verdict)
            && let Some((at, held)) = kept.trim().split_once(' ')
            && at == mark
        {
            return Some(held == "1");
        }
        let text = std::fs::read(&packed).ok()?;
        let held = text.split(|&byte| byte == b'\n').any(|line| {
            line.splitn(2, |&byte| byte == b' ')
                .nth(1)
                .is_some_and(|name| name.starts_with(b"refs/replace/"))
        });
        let tmp = common.join(format!("bay/facts-replace.{}.tmp", std::process::id()));
        if std::fs::create_dir_all(common.join("bay")).is_ok()
            && std::fs::write(&tmp, format!("{mark} {}\n", u8::from(held))).is_ok()
        {
            let _ = crate::durable::rename(&tmp, &verdict);
        }
        Some(held)
    }

    /// G721: a digest of the config Git reads here, from this process's snapshot of it.
    fn config_digest(&self) -> Option<String> {
        use sha2::Digest as _;
        let mut snapshots = SNAPSHOTS.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = snapshots.entry(self.dir.clone()).or_default();
        let writes = CONFIG_WRITES.load(Ordering::SeqCst);
        if slot
            .as_ref()
            .is_none_or(|snapshot| snapshot.writes != writes || snapshot.changed())
        {
            *slot = Some(self.list_config(writes).ok()?);
        }
        let mut hasher = sha2::Sha256::new();
        for entry in &slot.as_ref()?.entries {
            hasher.update(&entry.key);
            hasher.update(b"=");
            hasher.update(entry.value.as_deref().unwrap_or(b"(none)"));
            hasher.update(b"\0");
        }
        Some(crate::agent_settings::hex(&hasher.finalize()))
    }

    /// G719: the `cat-file --batch` answer for `names` from this process's open reader of this
    /// store, or `None` when there is none to read by (a partial clone, whose absent objects a
    /// read of its own fetches) or it failed.
    fn read_open(&self, names: &[String]) -> Option<Vec<u8>> {
        if open_reader_off() || self.is_partial() {
            return None;
        }
        let began = std::time::Instant::now();
        let slot = {
            let mut readers = OPEN_READERS.lock().unwrap_or_else(PoisonError::into_inner);
            if !readers.contains_key(&self.dir) {
                // G1124: a store this process no longer finds is never read again, so its reader
                // ends here, not with the process (a test binary reads hundreds of temporary
                // stores, and each reader kept its removed store's files open).
                readers.retain(|dir, _| dir.exists());
            }
            std::sync::Arc::clone(readers.entry(self.dir.clone()).or_default())
        };
        let mut held = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            *held = self.open_reader();
        }
        let out = read_batch(held.as_mut()?, names);
        if out.is_none() {
            // A reader that failed is dropped; the next read starts another.
            *held = None;
        }
        let out = out?;
        record_time(&["cat-file"], began.elapsed());
        Some(out)
    }

    /// A new `git cat-file --batch` of this store, its input and output held open.
    fn open_reader(&self) -> Option<OpenReader> {
        let mut cmd = self.command();
        cmd.args(["cat-file", "--batch"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let began = std::time::Instant::now();
        keep_a_working_directory(&mut cmd);
        let mut child = cmd.spawn().ok()?;
        // G171: the reader is a `git` this process starts, so the trace names it; it ends with the
        // process, so no exit code.
        trace(&cmd, began, None);
        let input = child.stdin.take()?;
        let output = std::io::BufReader::new(child.stdout.take()?);
        Some(OpenReader {
            child,
            input,
            output,
        })
    }

    /// The id of each object `names` names (an object id, `<commit>:<path>`, `<commit>^1`), in
    /// their order, read by one `git cat-file --batch-check`: `None` for a name Git answers
    /// `missing` (or `ambiguous`). No spawn when `names` is empty.
    ///
    /// # Errors
    ///
    /// A git fault, or a name that holds a newline.
    pub fn object_ids(&self, names: &[String]) -> Result<Vec<Option<String>>, GitError> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        if names.iter().any(|name| name.contains('\n')) {
            return Err(GitError::Failed {
                args: "cat-file --batch-check".to_owned(),
                stderr: "an object name holds a newline".to_owned(),
            });
        }
        let mut input = names.join("\n");
        input.push('\n');
        let out = self.run_with(
            &["cat-file", "--batch-check=%(objectname)"],
            &[],
            Some(input.as_bytes()),
        )?;
        let mut answers = out.lines();
        Ok(names
            .iter()
            .map(|_| {
                answers
                    .next()
                    .filter(|answer| crate::compact::is_object_id(answer))
                    .map(str::to_owned)
            })
            .collect())
    }

    /// # Errors
    ///
    /// See [`Git::run`].
    pub fn version(&self) -> Result<String, GitError> {
        self.run(&["--version"])
    }

    /// # Errors
    ///
    /// See [`Git::run`]. A detached HEAD is not an error: `branch` is `None`.
    pub fn repo_info(&self) -> Result<RepoInfo, GitError> {
        let out = self.run(&[
            "rev-parse",
            "--is-bare-repository",
            "--absolute-git-dir",
            "--show-object-format",
            "--show-ref-format",
        ])?;
        let mut lines = out.lines().map(str::to_owned);
        let mut next = || {
            lines.next().ok_or(GitError::UnexpectedOutput(
                "unexpected git rev-parse output",
            ))
        };
        let (bare, git_dir, object_format, ref_format) =
            (next()? == "true", next()?, next()?, next()?);

        // A bare repository has no work tree; its location is the git directory.
        let toplevel = if bare {
            git_dir
        } else {
            self.run(&["rev-parse", "--show-toplevel"])?
        };

        // `symbolic-ref` works on an unborn branch, unlike `rev-parse --abbrev-ref`.
        // Exit 1 means detached HEAD, which is a reported state, not a fault.
        let branch = match self.run(&["symbolic-ref", "--short", "-q", "HEAD"]) {
            Ok(name) => Some(name),
            Err(GitError::Failed { .. }) => None,
            Err(error) => return Err(error),
        };

        Ok(RepoInfo {
            toplevel,
            bare,
            object_format,
            ref_format,
            branch,
        })
    }

    /// Whether `dir` is outside every Git repository. Git's own discovery message decides, read
    /// in the C locale, and only when no directory Git would search holds a `.git` entry or a
    /// bare repository: Git prints that same message for a `.git` it cannot read (its objects
    /// gone, for example), and that is a damaged repository, never "outside". Any other
    /// failure (a gitfile to a missing admin directory, a `GIT_DIR` that names no repository)
    /// is an error too.
    ///
    /// # Errors
    ///
    /// See [`Git::run`]; also a repository Git found but cannot read.
    pub fn outside_repository(&self) -> Result<bool, GitError> {
        match self.run(&["rev-parse", "--git-dir"]) {
            Ok(_) => Ok(false),
            Err(GitError::Failed { args, stderr })
                if stderr.contains("not a git repository (or any") =>
            {
                match self.damaged_repository() {
                    None => Ok(true),
                    Some(path) => Err(GitError::Failed {
                        args,
                        stderr: format!(
                            "{} holds a repository Git cannot read: {}",
                            path.display(),
                            stderr.trim()
                        ),
                    }),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// The first directory Git's discovery searches, from `dir` up to a
    /// `GIT_CEILING_DIRECTORIES` entry (which Git does not search), that holds a `.git` entry
    /// or is a bare repository.
    fn damaged_repository(&self) -> Option<PathBuf> {
        let start = std::fs::canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        let ceilings: Vec<PathBuf> = std::env::var_os("GIT_CEILING_DIRECTORIES")
            .map(|value| {
                std::env::split_paths(&value)
                    .filter(|path| !path.as_os_str().is_empty())
                    .map(|path| std::fs::canonicalize(&path).unwrap_or(path))
                    .collect()
            })
            .unwrap_or_default();
        let mut current = Some(start.as_path());
        while let Some(dir) = current {
            if dir != start && ceilings.iter().any(|ceiling| ceiling == dir) {
                return None;
            }
            if std::fs::symlink_metadata(dir.join(".git")).is_ok() || is_bare_dir(dir) {
                return Some(dir.to_path_buf());
            }
            current = dir.parent();
        }
        None
    }

    /// G810: the common directory of the repository Git's discovery finds from this handle's
    /// directory, read from the files alone: the first `.git` up to a `GIT_CEILING_DIRECTORIES`
    /// entry, a directory or a file naming one (`gitdir:`), and its `commondir`. `None` when the
    /// files do not say plainly, or the environment names a repository (`GIT_DIR`,
    /// `GIT_COMMON_DIR`): Git is asked then.
    pub(crate) fn common_dir_on_disk(&self) -> Option<PathBuf> {
        if std::env::var_os("GIT_DIR").is_some() || std::env::var_os("GIT_COMMON_DIR").is_some() {
            return None;
        }
        let found = self.damaged_repository()?;
        let dot = found.join(".git");
        let git_dir = if dot.is_dir() {
            dot
        } else {
            let text = std::fs::read_to_string(&dot).ok()?;
            let named = text.strip_prefix("gitdir:")?.trim();
            found.join(named)
        };
        let common = match std::fs::read_to_string(git_dir.join("commondir")) {
            Ok(text) => git_dir.join(text.trim()),
            Err(_) => git_dir,
        };
        std::fs::canonicalize(common).ok()
    }

    /// The URL of `remote`, or `None` when no such remote is configured.
    ///
    /// # Errors
    ///
    /// See [`Git::run`].
    pub fn remote_url(&self, remote: &str) -> Result<Option<String>, GitError> {
        match self.run(&["remote", "get-url", remote]) {
            Ok(url) => Ok(Some(url)),
            Err(GitError::Failed { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether `remote` answers a ref listing within the call timeout.
    #[must_use]
    pub fn remote_answers(&self, remote: &str) -> bool {
        self.run(&["ls-remote", "--branches", remote]).is_ok()
    }
}

/// Test hooks are compiled in unless `scripts/release.sh` built this binary.
use crate::version::TEST_HOOKS;

thread_local! {
    /// G669: this thread's time in each Git command since [`take_times`] last ran, how many ran,
    /// and the slowest one. Per thread: a runner's heartbeat, and the changes it places meanwhile,
    /// run beside the operation and are not that operation's time.
    static TIMES: std::cell::RefCell<
        BTreeMap<String, (std::time::Duration, u32, std::time::Duration)>,
    > = const { std::cell::RefCell::new(BTreeMap::new()) };
}

thread_local! {
    /// G864: the step of the operation this thread runs (`crate::publish::Step`), which its
    /// network Git commands count toward.
    static STEP: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
    /// G864: this thread's time in each network Git command since [`take_step_times`] last ran,
    /// by step, and how many ran. G964: and in its local Git commands, as one entry, `local`.
    static STEP_TIMES: std::cell::RefCell<StepTimes> = const { std::cell::RefCell::new(BTreeMap::new()) };
}

/// G864: network Git time by step and command, and how many ran; G964: local commands as one.
type StepTimes = BTreeMap<(&'static str, String), (std::time::Duration, u32)>;

/// G864: the Git commands that talk to the remote.
const NETWORK: [&str; 3] = ["fetch", "push", "ls-remote"];

/// G864: this thread's network Git commands count toward `step` from now on.
pub fn at_step(step: &'static str) {
    STEP.set(step);
}

/// G864: the step this thread's network Git commands count toward.
#[must_use]
pub fn current_step() -> &'static str {
    STEP.get()
}

/// G864 (a fleet measurement, 2026-11-23: a runner's line said a landing spent 31 s publishing
/// and 41 s in pushes, and not which step made which push): this thread's network Git time in
/// each step since the last call, longest first, and starts anew: `publish` →
/// `push 11.0s x2, fetch 1.5s x1`. G964 (a load run, 2026-11-27: a batch of 24 spent 14 s in
/// its publish, 0.5 s of it in its push, and its line named 192 `commit-tree` calls in all): the
/// local commands of a step as one entry, `local 9.8s x1100`, so a line says how much of a step
/// is the many short Git calls it makes.
#[must_use]
pub fn take_step_times() -> BTreeMap<&'static str, String> {
    let times = STEP_TIMES.take();
    let mut by_step: BTreeMap<&'static str, Vec<(String, std::time::Duration, u32)>> =
        BTreeMap::new();
    for ((step, command), (spent, count)) in times {
        by_step
            .entry(step)
            .or_default()
            .push((command, spent, count));
    }
    by_step
        .into_iter()
        .map(|(step, mut commands)| {
            commands.sort_by_key(|(_, spent, _)| std::cmp::Reverse(*spent));
            let named = commands
                .iter()
                .map(|(command, spent, count)| {
                    format!("{command} {:.1}s x{count}", spent.as_secs_f64())
                })
                .collect::<Vec<_>>()
                .join(", ");
            (step, named)
        })
        .collect()
}

/// (A measurement, 2026-11-23: one traced submit pushed the same atomic push twice,
/// ten seconds each, and no record said what the host answered the first time): what the host
/// said on each call this process tried again ([`HOST_RETRY_WAITS`]), oldest first, at most
/// [`RETRIES_KEPT`] of them.
static RETRIED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// How many tried-again calls a process keeps the host's words of.
const RETRIES_KEPT: usize = 8;

/// How many characters of the host's words a tried-again call keeps.
const RETRY_SAID: usize = 300;

/// What the host said on each call this process tried again: the Git command, then its error
/// lines joined by ` | `.
#[must_use]
pub fn process_retries() -> Vec<String> {
    RETRIED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Keeps what the host said on a call of `git <args>` that is tried again.
fn note_retry(args: &[&str], stderr: &[u8]) {
    let text = String::from_utf8_lossy(stderr);
    let said: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let command = args.first().copied().unwrap_or_default();
    let line: String = format!("{command}: {}", said.join(" | "))
        .chars()
        .take(RETRY_SAID)
        .collect();
    let mut retried = RETRIED.lock().unwrap_or_else(PoisonError::into_inner);
    if retried.len() < RETRIES_KEPT {
        retried.push(line);
    }
}

/// G738: this process's time in each Git command, over every thread, and how many ran.
static PROCESS_TIMES: Mutex<BTreeMap<String, (std::time::Duration, u32)>> =
    Mutex::new(BTreeMap::new());

/// This process's time in each Git command so far, over every thread: command, time, count.
#[must_use]
pub fn process_times() -> Vec<(String, std::time::Duration, u32)> {
    PROCESS_TIMES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(command, (spent, count))| (command.clone(), *spent, *count))
        .collect()
}

/// (A reading of the timing lines, 2026-12-02: a merged `bay merge` made p50
/// 10 fetches in 16.2 s, and each line named only the Git command, so no line said which refs
/// those fetches read): this process's time in each network Git command by the ref families
/// the call names ([`ref_families`]), over every thread, and how many ran.
static PROCESS_FAMILIES: Mutex<BTreeMap<String, (std::time::Duration, u32)>> =
    Mutex::new(BTreeMap::new());

/// This process's time in each network Git command so far, by the ref families it named
/// (`fetch queue+queue-done`), over every thread: call, time, count.
#[must_use]
pub fn process_families() -> Vec<(String, std::time::Duration, u32)> {
    PROCESS_FAMILIES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(call, (spent, count))| (call.clone(), *spent, *count))
        .collect()
}

/// (The bay origin is the LAN tier,
/// the hosted remote the cold one): a network call its store's bay origin served ([`Route`]).
pub const TIER_ORIGIN: &str = "origin";

/// A network call sent to its store's bay origin that never reached it
/// ([`never_connected`]), so the store's own remote was asked instead.
pub const TIER_ORIGIN_DOWN: &str = "origin-down";

/// A network call that went to its store's own remote: the hosted remote, unless the
/// store's remote is itself an origin (a store with no `bay.origin` that was cloned from one).
pub const TIER_DIRECT: &str = "direct";

/// This process's time in network Git commands by the tier each call went to
/// ([`TIER_ORIGIN`], [`TIER_ORIGIN_DOWN`], [`TIER_DIRECT`]), over every thread, and how many
/// ran, so the share of calls the LAN tier served can be read per store.
static PROCESS_TIERS: Mutex<BTreeMap<&'static str, (std::time::Duration, u32)>> =
    Mutex::new(BTreeMap::new());

/// This process's time in network Git commands so far, by the tier each call went to, over
/// every thread: tier, time, count.
#[must_use]
pub fn process_tiers() -> Vec<(&'static str, std::time::Duration, u32)> {
    PROCESS_TIERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(tier, (spent, count))| (*tier, *spent, *count))
        .collect()
}

/// G1250: what [`Git::refs_held`] found of the refs a fetch writes.
#[derive(Debug, PartialEq, Eq)]
enum Held {
    /// Each is as the origin lists its source: the fetch need not run.
    All,
    /// One moved on the origin: the fetch brings new data, for the refs named here (G1307), or
    /// for its whole set.
    Moved(Option<crate::fetch_moved::Moves>),
    /// A read failed: the fetch runs with no answer.
    Unread,
}

/// G1062: starts this process's counts again ([`process_times`], [`process_families`],
/// [`process_tiers`], [`process_retries`], and G1187's [`crate::cache`] counts), so the next
/// line a looping runner writes counts only its own time. A call that ends while the counts start
/// again may be counted in neither line.
pub fn restart_process_counts() {
    PROCESS_TIMES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    PROCESS_FAMILIES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    PROCESS_TIERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    RETRIED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    crate::cache::restart();
}

/// The tier of a Git call of `args` that `routed` sent to its store's origin or not,
/// and that `reached` that origin or not; `None` for a call that does not ask a remote.
fn tier_of(args: &[&str], routed: bool, reached: bool) -> Option<&'static str> {
    let command = command_of(args)?;
    if !NETWORK.contains(&command) {
        return None;
    }
    Some(match (routed, reached) {
        (true, true) => TIER_ORIGIN,
        (true, false) => TIER_ORIGIN_DOWN,
        (false, _) => TIER_DIRECT,
    })
}

/// Counts a Git call of `args` that took `spent` under its tier ([`tier_of`]).
fn record_tier(args: &[&str], routed: bool, reached: bool, spent: std::time::Duration) {
    let Some(tier) = tier_of(args, routed, reached) else {
        return;
    };
    let mut all = PROCESS_TIERS.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = all.entry(tier).or_default();
    entry.0 += spent;
    entry.1 += 1;
}

/// The ref families a network Git call of `args` names. Each argument that names a ref (a
/// refspec's destination, else its source, or a ref pattern) gives one: `refs/bay/<family>/…`
/// gives `<family>`, `refs/bay/*` gives `bay`, and another `refs/<x>/…` gives `<x>`
/// (`heads`, `notes`). Distinct, in order, at most three, joined by `+`. A call that names no
/// ref (an object id, the whole remote) is `other`.
fn ref_families(args: &[&str]) -> String {
    let mut families: Vec<&str> = Vec::new();
    for &arg in args.iter().skip(1) {
        let spec = arg.trim_start_matches('+');
        let named = spec.rsplit_once(':').map_or(spec, |(source, destination)| {
            if destination.is_empty() {
                source
            } else {
                destination
            }
        });
        let Some(rest) = named.strip_prefix("refs/") else {
            continue;
        };
        let (under, rest) = rest
            .strip_prefix("bay/")
            .map_or(("refs", rest), |rest| ("bay", rest));
        let first = rest.split('/').next().unwrap_or_default();
        let family = match first.trim_end_matches('*') {
            "" => under,
            family => family,
        };
        if !families.contains(&family) {
            families.push(family);
        }
    }
    if families.is_empty() {
        return "other".to_owned();
    }
    families.truncate(3);
    families.join("+")
}

/// G1184: records a call bay makes past Git, by its `name` (the ssh landing's `take`), as a Git
/// command's time is recorded, so a step's line and the process's times name it.
pub fn record_call(name: &str, spent: std::time::Duration) {
    record_as(name.to_owned(), name.to_owned(), spent);
}

fn record_time(args: &[&str], spent: std::time::Duration) {
    // G1157 (a runner's line, 2026-12-12: `-c 3.1s x1`, a fetch with a `-c` setting first): the
    // call is named by its command, past the `-c` and `-C` pairs and options, so such a fetch
    // counts as network time and its ref families are read.
    let args = &args[command_at(args).unwrap_or(0)..];
    let command = args.first().copied().unwrap_or_default().to_owned();
    let named = if NETWORK.contains(&command.as_str()) {
        command.clone()
    } else {
        "local".to_owned()
    };
    if NETWORK.contains(&command.as_str()) {
        let call = format!("{command} {}", ref_families(args));
        let mut all = PROCESS_FAMILIES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let entry = all.entry(call).or_default();
        entry.0 += spent;
        entry.1 += 1;
    }
    record_as(command, named, spent);
}

/// Adds `spent` to the step's times under `named`, and to the process's and the thread's under
/// `command`.
fn record_as(command: String, named: String, spent: std::time::Duration) {
    let step = STEP.get();
    STEP_TIMES.with_borrow_mut(|times| {
        let entry = times.entry((step, named)).or_default();
        entry.0 += spent;
        entry.1 += 1;
    });
    {
        let mut all = PROCESS_TIMES.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = all.entry(command.clone()).or_default();
        entry.0 += spent;
        entry.1 += 1;
    }
    TIMES.with_borrow_mut(|times| {
        let entry = times.entry(command).or_default();
        entry.0 += spent;
        entry.1 += 1;
        entry.2 = entry.2.max(spent);
    });
}

/// The Git commands that took longest since the last call, longest first, and starts anew:
/// `push 24.1s x3 max 14.2s, fetch 3.2s x2 max 1.9s`.
#[must_use]
pub fn take_times(most: usize) -> String {
    let times = TIMES.take();
    let mut times: Vec<_> = times.into_iter().collect();
    times.sort_by_key(|(_, (spent, _, _))| std::cmp::Reverse(*spent));
    times
        .iter()
        .take(most)
        .map(|(command, (spent, count, slowest))| {
            format!(
                "{command} {:.1}s x{count} max {:.1}s",
                spent.as_secs_f64(),
                slowest.as_secs_f64()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The file `BAY_TEST_GIT_TRACE` names, read once per process; `None` in a release build.
fn trace_file() -> Option<&'static Path> {
    static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
    FILE.get_or_init(|| {
        std::env::var_os("BAY_TEST_GIT_TRACE")
            .filter(|value| TEST_HOOKS && !value.is_empty())
            .map(PathBuf::from)
    })
    .as_deref()
}

/// The pid a trace line names: this process's, or the command's that started it as part of its
/// own work (G619: the sweep a status read starts, [`trace_child`]).
fn trace_pid() -> u32 {
    std::env::var("BAY_TEST_TRACE_PID")
        .ok()
        .filter(|_| TEST_HOOKS)
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(std::process::id)
}

/// Has the `bay` that `cmd` starts as part of this command's work trace its git spawns as this
/// command's, when they are traced.
pub(crate) fn trace_child(cmd: &mut Command) {
    if trace_file().is_some() {
        cmd.env("BAY_TEST_TRACE_PID", trace_pid().to_string());
    }
}

/// G171: appends the trace line of one `git` spawn of `cmd` that started at `started` and
/// ended with `code`, when `BAY_TEST_GIT_TRACE` names a file. Any other program is not
/// traced. The line goes out in one write, so lines from concurrent calls do not interleave.
pub(crate) fn trace(cmd: &Command, started: Instant, code: Option<i32>) {
    trace_input(cmd, started, code, None);
}

/// [`trace`] of a spawn that read `input` on stdin: the line also names the thread that ran it
/// and how many lines of input it read, with their hash, so a trace shows which calls of a
/// command repeat the same read (G624), and (G969) the process that ran it, as `pid` names the
/// command a child process works for.
fn trace_input(cmd: &Command, started: Instant, code: Option<i32>, input: Option<&[u8]>) {
    let Some(file) = trace_file() else {
        return;
    };
    if cmd.get_program() != "git" {
        return;
    }
    let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let end = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
        });
    let mut line = serde_json::json!({
        "sub": subcommand(cmd),
        "args": args_of(cmd),
        "us": micros,
        "end": end,
        "exit": code,
        "pid": trace_pid(),
        "process": std::process::id(),
        "thread": format!("{:?}", thread::current().id()),
        // G987: the operation's step the call ran in, so a trace says where a visit's calls go.
        "step": current_step(),
        "input": input.map(|bytes| {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut hasher);
            serde_json::json!({
                "lines": bytes.split(|&byte| byte == b'\n').count() - 1,
                "hash": format!("{:016x}", hasher.finish()),
            })
        }),
    })
    .to_string();
    line.push('\n');
    // The trace never changes what bay does: a file that cannot be written is skipped.
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .and_then(|mut out| out.write_all(line.as_bytes()));
}

/// The Git subcommand of `cmd`: its first argument past the global options bay puts before
/// it (`-C <dir>`, `-c <key=value>`, `--git-dir=<dir>` and other `-` options); `--version` is
/// its own. Empty when there is none.
fn subcommand(cmd: &Command) -> String {
    let args = args_of(cmd);
    subcommand_at(&args).map_or_else(String::new, |at| args[at].clone().into_owned())
}

fn args_of(cmd: &Command) -> Vec<Cow<'_, str>> {
    cmd.get_args()
        .map(std::ffi::OsStr::to_string_lossy)
        .collect()
}

/// Where [`subcommand`] finds the subcommand among `args`.
fn subcommand_at(args: &[Cow<'_, str>]) -> Option<usize> {
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        match &**arg {
            "-C" | "-c" => at += 2,
            "--version" => return Some(at),
            text if text.starts_with('-') => at += 1,
            _ => return Some(at),
        }
    }
    None
}

/// G200: whether `cmd` is a `git config` that may write: any that is not a `--get`, `--list`
/// or `get`/`list` read. Every snapshot of [`Git::config_get`] is then read again.
fn writes_config(cmd: &Command) -> bool {
    if cmd.get_program() != "git" {
        return false;
    }
    let args = args_of(cmd);
    let Some(at) = subcommand_at(&args).filter(|&at| args[at] == "config") else {
        return false;
    };
    let rest = &args[at + 1..];
    let read = rest
        .first()
        .is_some_and(|first| first == "get" || first == "list")
        || rest.iter().any(|arg| {
            matches!(
                &**arg,
                "--get" | "--get-all" | "--get-regexp" | "--get-urlmatch" | "--list" | "-l"
            )
        });
    !read
}

/// The key `git config --list` would print for `key` when it is a plain key of bay's own
/// section (`bay.<name>`, no subsection), section and name in lower case; `None` otherwise.
fn bay_key(key: &str) -> Option<Vec<u8>> {
    let (section, name) = key.split_once('.')?;
    let plain = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    (section.eq_ignore_ascii_case("bay") && plain)
        .then(|| format!("bay.{}", name.to_ascii_lowercase()).into_bytes())
}

/// Whether a config value is one Git reads as boolean true.
pub(crate) fn config_true(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "true" | "yes" | "on")
        || value.parse::<i64>().is_ok_and(|number| number != 0)
}

/// G104b: the names a read of named objects found absent, from its `output`: the name of a
/// failed `cat-file <type> <name>` whose object Git could not read, each `<name> missing`
/// answer of `cat-file --batch` or `--batch-check`, or the note blob a failed `notes show`
/// could not read; empty when the read found each name. `None` for any other call, and for a
/// call that asks Git itself (`--no-lazy-fetch`) which objects are absent.
fn named_absent(args: &[&str], output: &Output) -> Option<Vec<String>> {
    if args.contains(&"--no-lazy-fetch") {
        return None;
    }
    let words: Vec<Cow<'_, str>> = args.iter().map(|arg| Cow::Borrowed(*arg)).collect();
    let at = subcommand_at(&words)?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let failed = !output.status.success();
    match (args[at], &args[at + 1..]) {
        ("cat-file", [kind, name])
            if matches!(*kind, "blob" | "tree" | "commit" | "tag" | "-s" | "-t") =>
        {
            // A path the tree lacks says "does not exist"; an object the store lacks, these.
            let unreadable =
                stderr.contains("bad file") || stderr.contains("could not get object info");
            Some(if failed && unreadable {
                vec![(*name).to_owned()]
            } else {
                Vec::new()
            })
        }
        ("cat-file", ["--batch"]) => Some(batch_missing(&output.stdout, true)),
        ("cat-file", [batch]) if batch.starts_with("--batch-check") => {
            Some(batch_missing(&output.stdout, false))
        }
        // A note whose blob the store lacks: `fatal: bad object <note blob>`.
        ("notes", rest) if rest.contains(&"show") => Some(if failed {
            stderr
                .lines()
                .filter_map(|line| line.strip_prefix("fatal: bad object "))
                .map(|oid| oid.trim().to_owned())
                .collect()
        } else {
            Vec::new()
        }),
        _ => None,
    }
}

/// The bytes of names one listing of [`Git::resolve_names`] is given (the paths of an `ls-tree`,
/// the refs of a `for-each-ref`): well under any platform's command-line limit.
const LISTED_NAME_BYTES: usize = 8 * 1024;

/// `name` as the rev and path of a `<rev>:<path>` name that one `ls-tree` of the rev lists:
/// a rev that is a ref or an object id, never read as an option, and a path of plain
/// components. `None` for any other name, which is resolved on its own.
fn tree_path(name: &str) -> Option<(&str, &str)> {
    let (rev, path) = name.split_once(':')?;
    let plain_rev = !rev.is_empty()
        && !rev.starts_with('-')
        && rev
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/_.-".contains(&byte));
    let plain_path = path
        .split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..");
    (plain_rev && plain_path).then_some((rev, path))
}

/// Whether `name` is a full ref name that one `for-each-ref` of [`Git::resolve_names`] takes as
/// a pattern of the name alone: `refs/` and components of the bytes [`tree_path`] takes in a
/// rev, none empty, so no wildcard and no revision syntax. Any other name is resolved on its own.
fn plain_ref(name: &str) -> bool {
    name.strip_prefix("refs/").is_some_and(|rest| {
        rest.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        })
    })
}

/// `names` in runs of at most [`LISTED_NAME_BYTES`] bytes, each run at least one name.
fn name_chunks<'a, 'b>(names: &'b [&'a str]) -> Vec<&'b [&'a str]> {
    let mut chunks = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (at, name) in names.iter().enumerate() {
        if at > start && bytes + name.len() > LISTED_NAME_BYTES {
            chunks.push(&names[start..at]);
            (start, bytes) = (at, 0);
        }
        bytes += name.len() + 1;
    }
    if start < names.len() {
        chunks.push(&names[start..]);
    }
    chunks
}

/// The names `cat-file --batch` (`contents`) or `--batch-check` answered `<name> missing`. A
/// `--batch` answer is a `<oid> <type> <size>` line, the contents and a newline; one this
/// cannot read ends the scan.
fn batch_missing(out: &[u8], contents: bool) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = out;
    while let Some(end) = rest.iter().position(|&byte| byte == b'\n') {
        let line = String::from_utf8_lossy(&rest[..end]);
        rest = &rest[end + 1..];
        if let Some(name) = line.strip_suffix(" missing") {
            names.push(name.to_owned());
        } else if contents {
            let Some(after) = line
                .rsplit(' ')
                .next()
                .and_then(|size| size.parse::<usize>().ok())
                .and_then(|size| rest.get(size + 1..))
            else {
                break;
            };
            rest = after;
        }
    }
    names
}

/// `args`, with `--no-show-signature` after a `log` or `show`: G104, a box's
/// `log.showSignature` would print each signature's verification among the lines bay parses.
/// And `--no-verify` after a `push` of bay's records alone (G376): a repository's `pre-push`
/// hook guards its branches, and run on bay's own refs it only delays or breaks bay's records,
/// so a push of main still runs it. And `--no-auto-maintenance` right after the word `fetch`,
/// whatever options come before it (G685), with `--no-write-fetch-head` (G1149).
fn as_formatted<'a>(args: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    let first = args.first().copied();
    // G685 (seen 2026-11-09: 556 git processes and 20 GB of memory on a box whose
    // bay commands fetched a 5 GB store every few seconds, each fetch leaving a detached
    // `git maintenance run --auto` whose cruft repack outlived the next fetch): bay fetches far
    // more often than a person, so none of its fetches starts Git's auto maintenance. The store
    // is kept by scheduled maintenance, one run at a time (`bay runner install`, `bay doctor`).
    // G1102: a fetch by object id gives its `-c` options before the word `fetch`
    // (`Git::fetch_named`, the materialize prefetch, the talk compaction), so the option goes
    // after the command word wherever it stands.
    // G1149 (a gate run, 2026-12-12: a person's `git pull` in a clone found no ref to merge, as
    // a fetch by a detached bay process rewrote `FETCH_HEAD` between the pull's fetch and its
    // merge): bay never reads `FETCH_HEAD`, and that file is the person's, so no bay fetch
    // writes it.
    let unmaintained: &[&'a str] = if command_of(args) == Some("fetch") {
        &["--no-auto-maintenance", "--no-write-fetch-head"]
    } else {
        &[]
    };
    let quiet = match first {
        Some("log" | "show") => Some("--no-show-signature"),
        Some("push") if records_only(&args[1..]) => Some("--no-verify"),
        // Seen (2026-10-27): a runner's blob-less clone read each queue entry and
        // change record by a fetch of its own, one round trip each, 2 s apiece on a hosted
        // remote: a pass over 30 places spent two minutes on them. A fetch of bay's records alone
        // brings their blobs, which are small, so every later read of them is local.
        Some("fetch")
            if records_only(&args[1..])
                && !args.iter().any(|word| {
                    word.starts_with("--filter") || word.starts_with("--no-filter")
                }) =>
        {
            Some("--no-filter")
        }
        _ => None,
    };
    // `quiet` follows a command word that comes first, so it goes where `unmaintained` does.
    let split = command_at(args).map_or(args.len(), |at| at + 1);
    args[..split]
        .iter()
        .copied()
        .chain(unmaintained.iter().copied())
        .chain(quiet)
        .chain(args[split..].iter().copied())
}

/// G432 (seen 2026-10-28): whether `args` is a fetch that brings blobs, as bay's
/// fetch of its records does (`--no-filter`). The remote sends a thin pack, each blob a delta
/// against its version in a commit the store holds, and a blob-less store never fetched that
/// version: Git fetches the base from the promisor remote, and with lazy fetch off the whole
/// fetch failed, so no change chain of that pass arrived. Such a fetch may fetch the bases its
/// pack names; a read still fetches nothing on its own (G104b).
fn fetches_blobs(args: &[&str]) -> bool {
    args.first() == Some(&"fetch") && as_formatted(args).any(|word| word == "--no-filter")
}

/// G1309: the filter that leaves out no blob, for a fetch into a partial clone that wants them all
/// (a measurement, 2026-12-24, in a store of 6 million objects: a fetch of one new record took
/// 2.7 s of CPU with `--no-filter` and 0.1 s with this). Git marks what a fetch brought as
/// promised only when the fetch names a filter. Of an unmarked object it asks whether the store
/// holds all it reaches, and lists every promised object for that. Each such fetch leaves a pack,
/// which [`crate::packs`] joins.
const EVERY_BLOB: &str = "--filter=blob:limit=1000g";

/// W10, G847: the waits before a push of bay's records the host refused, or a call that reached
/// no host, is tried again.
const HOST_RETRY_WAITS: [std::time::Duration; 2] = [
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(3),
];

/// G1038 (a measurement, 2026-12-03: 29 of 337 merges in one clone tried a raced fetch again): the
/// wait before a fetch that lost a ref to another writer of its store is tried again. That writer
/// holds the ref only for its own ref update, so the wait for a host does not apply.
const RACED_FETCH_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// G1154: how long a call that reached no host may have waited for it and still be tried again.
/// A name that did not resolve for a moment fails in seconds; an address that takes no connection
/// waits the system's connect timeout (130 s on Linux), and two more tries made it 6.5 minutes.
const HOST_WAITED_OUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Whether a failed `git <args>`, whose last try took `took`, is tried again: a push of bay's
/// records the host refused ([`host_refused`]), a push that met the host's store locked
/// ([`push_locked`]), a fetch that lost a ref to another writer of its
/// store ([`fetch_raced`]), or a call that reached no host ([`host_unreached`]). G1154 (an outage
/// drill, 2026-12-12): not a call that waited [`HOST_WAITED_OUT`] or longer and never connected.
fn tried_again(args: &[&str], stderr: &[u8], took: std::time::Duration) -> bool {
    let waited_out = took >= HOST_WAITED_OUT && never_connected(&String::from_utf8_lossy(stderr));
    host_refused(args, stderr)
        || fetch_raced(args, stderr)
        || push_locked(args, stderr)
        || (host_unreached(args, stderr) && !waited_out)
}

/// The wait before a failed call is tried again: [`RACED_FETCH_WAIT`] for a fetch that lost a ref
/// to another writer of its store, else `wait`.
fn retry_wait(raced: bool, wait: std::time::Duration) -> std::time::Duration {
    if raced { RACED_FETCH_WAIT } else { wait }
}

/// W10: whether a failed `git <args>` is a push of bay's records alone that the host refused
/// itself (`[remote rejected]`), not one refused because a ref moved (a lease, a lock held by
/// another writer, a fetch first), which its caller reads again.
fn host_refused(args: &[&str], stderr: &[u8]) -> bool {
    if args.first() != Some(&"push") || !records_only(&args[1..]) {
        return false;
    }
    let text = String::from_utf8_lossy(stderr);
    text.contains("[remote rejected]") && !ref_moved(&text)
}

/// G847 (seen 2026-11-21: a runner's calls to its remote failed three times in one
/// hour on a host name that did not resolve for a moment, and the change at the head of the
/// line, whose check had passed, lost its place): whether a failed `git <args>` that talks to a
/// remote reached no host ([`HOST_UNREACHED`]), so it sent nothing, or, for a call that is not a
/// push, the host or the connection failed on the way ([`READ_FAULTS`]).
fn host_unreached(args: &[&str], stderr: &[u8]) -> bool {
    if !talks_to_remote(args) {
        return false;
    }
    let text = String::from_utf8_lossy(stderr);
    never_connected(&text)
        || (command_of(args) != Some("push")
            && READ_FAULTS.iter().any(|words| text.contains(words)))
}

/// G934 (a load test, 2026-11-27: 1 of 60 `bay start`s failed while agents that share a clone
/// fetched at once, `cannot lock ref 'refs/remotes/origin/main': is at <a> but expected <b>`):
/// whether a failed fetch lost its local ref update to another writer of the same store, which
/// moved the ref or held its lock (the reftable backend says `cannot lock references`). A fetch
/// changes nothing on the remote, so it is tried again.
fn fetch_raced(args: &[&str], stderr: &[u8]) -> bool {
    command_of(args) == Some("fetch") && String::from_utf8_lossy(stderr).contains("cannot lock ref")
}

/// G847: the words of a call to a remote that reached no host: its name did not resolve, no
/// connection opened, or the ssh server sent no greeting, so no git ran there.
const HOST_UNREACHED: [&str; 6] = [
    "Could not resolve host",
    "Failed to connect to",
    "Couldn't connect to server",
    "ssh: connect to host",
    "kex_exchange_identification: ",
    "Connection timed out during banner exchange",
];

/// G847: the words of a read from a remote that the host or the connection broke off: a server
/// error, a reset or a cut connection. A push that says them may have reached the host, so it
/// is not tried again.
const READ_FAULTS: [&str; 4] = [
    "The requested URL returned error: 50",
    "Connection reset by peer",
    "early EOF",
    "unexpected disconnect",
];

std::thread_local! {
    /// How long this thread's pushes waited for another writer's lock ([`push_locked`]).
    static LOCK_WAITED: std::cell::Cell<std::time::Duration> =
        const { std::cell::Cell::new(std::time::Duration::ZERO) };
}

/// What `push` gives, and how long its pushes waited for another writer's lock of a host's store,
/// for a caller that times what a push costs.
pub fn lock_waited<T>(push: impl FnOnce() -> T) -> (T, std::time::Duration) {
    let before = LOCK_WAITED.get();
    let pushed = push();
    (pushed, LOCK_WAITED.get().saturating_sub(before))
}

/// G1393 (seen 2026-12-23 to -30, on an origin and in a gate), G1398: whether a failed
/// `git <args>` is a push, atomic or of one ref, that met the one lock of the host's reftable store, held by
/// another push or by Git's own upkeep. It moved no ref and says nothing of the names, so it is
/// tried again as it is; its leases still stand guard.
fn push_locked(args: &[&str], stderr: &[u8]) -> bool {
    args.first() == Some(&"push")
        && (args.contains(&"--atomic") || one_ref(&args[1..]))
        && store_locked(&String::from_utf8_lossy(stderr))
}

/// Whether a refused push says that another writer held the one lock of the host's reftable store.
#[must_use]
pub fn store_locked(why: &str) -> bool {
    why.contains("cannot lock references")
}

/// The words of a push refused because a ref moved under it: a lease, a lock held by another
/// writer, a fetch first.
const REF_MOVED: [&str; 5] = [
    "cannot lock ref",
    "stale info",
    "fetch first",
    "non-fast-forward",
    "already exists",
];

/// Whether a failed push's words say a ref moved under it ([`REF_MOVED`]), so its caller reads
/// the ref again rather than failing.
#[must_use]
pub fn ref_moved(why: &str) -> bool {
    REF_MOVED.iter().any(|moved| why.contains(moved))
}

/// The exit code, stdout and stderr of a finished call ([`Git::run_status`]).
fn status_of(output: &Output) -> (i32, String, String) {
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

/// Whether the words of a `push` name one ref after its remote.
fn one_ref(words: &[&str]) -> bool {
    words.iter().filter(|word| !word.starts_with('-')).count() == 2
}

/// Whether the words of a `push` or `fetch` after its remote name only bay's records: every
/// destination (or excluded name, `^<name>`) is under `refs/bay/` or `refs/notes/bay/`, and
/// there is at least one.
fn records_only(words: &[&str]) -> bool {
    let mut names = words.iter().filter(|word| !word.starts_with('-')).skip(1);
    let ours = |name: &&str| {
        let target = name.trim_start_matches(['+', '^']);
        let target = target.rsplit_once(':').map_or(target, |(_, to)| to);
        target.starts_with(crate::names::BAY) || target.starts_with(crate::names::NOTES)
    };
    let mut any = false;
    names.all(|name| {
        any = true;
        ours(name)
    }) && any
}

/// 0.7.0: whether `git <args>`, a call to a remote, goes to the store's origin. A push does when
/// it writes one of bay's refs or `refs/heads/<trunk>`: the origin forwards each ref it does not
/// own to the hosted remote, by compare-and-swap, before it takes the push ([`crate::origin`]). A
/// fetch or ls-remote does when it names refs and every one is one of bay's or
/// `refs/heads/<trunk>`. Any other call goes to the hosted remote, which holds every
/// branch and object: a read that names no ref or another branch, one by object id (`--stdin`; G1291:
/// the origin answers it when that remote does not hold the object), a clone, a pull. With no
/// `trunk` (one not yet read), any branch may be it.
fn through_origin(args: &[&str], trunk: Option<&str>) -> bool {
    let Some(at) = command_at(args) else {
        return false;
    };
    let words = &args[at + 1..];
    let main = trunk.map(|trunk| format!("refs/heads/{trunk}"));
    let served = |name: &str| {
        name.starts_with(crate::names::BAY)
            || name.starts_with(crate::names::NOTES)
            || main
                .as_ref()
                .map_or(name.starts_with("refs/heads/"), |main| name == main)
    };
    match args[at] {
        "push" => {
            let destination = |spec: &&str| {
                let spec = spec.trim_start_matches('+');
                let to = spec.rsplit_once(':').map_or(spec, |(_, to)| to);
                if to.starts_with("refs/") {
                    to.to_owned()
                } else {
                    format!("refs/heads/{to}")
                }
            };
            named(words, PUSH_VALUED)
                .skip(1)
                .any(|spec| served(&destination(&spec)))
        }
        "fetch" | "ls-remote" if !words.contains(&"--stdin") => {
            let source = |name: &&str| {
                let name = name.trim_start_matches(['+', '^']);
                served(name.split_once(':').map_or(name, |(from, _)| from))
            };
            let mut names = named(words, &[]).skip(1);
            let mut any = false;
            names.all(|name| {
                any = true;
                source(&name)
            }) && any
        }
        _ => false,
    }
}

/// The options of `git push` whose value is the next word.
const PUSH_VALUED: &[&str] = &["-o", "--push-option", "--repo", "--receive-pack", "--exec"];

/// The words of a call after its command that are not options or the value of one of `valued`:
/// its remote, then the refs or refspecs it names.
fn named<'a>(words: &'a [&'a str], valued: &'a [&'a str]) -> impl Iterator<Item = &'a str> + 'a {
    let mut value_next = false;
    words.iter().copied().filter(move |word| {
        if std::mem::take(&mut value_next) {
            return false;
        }
        if word.starts_with('-') {
            value_next = valued.contains(word);
            return false;
        }
        true
    })
}

/// The environment by which Git hands a hook the quarantine of the push it judges.
pub const QUARANTINE_ENV: [&str; 3] = [
    "GIT_QUARANTINE_PATH",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// The bound of a call to `git <args>` given `timeout`: a call that talks to a remote under the
/// default local bound gets [`GIT_NETWORK_TIMEOUT`]; a bound a caller chose stays as it is.
fn bound_for(args: &[&str], timeout: std::time::Duration) -> std::time::Duration {
    if timeout == GIT_CALL_TIMEOUT && talks_to_remote(args) {
        GIT_NETWORK_TIMEOUT
    } else {
        timeout
    }
}

/// Whether `git <args>` talks to a remote: its command is a push, fetch, ls-remote, clone or pull.
fn talks_to_remote(args: &[&str]) -> bool {
    command_of(args)
        .is_some_and(|command| matches!(command, "push" | "fetch" | "ls-remote" | "clone" | "pull"))
}

/// G988: how a fetch given `bound` ended, after `took`; `None` when it failed, or this
/// process's deadline cut it short.
fn fetch_ended(
    output: &Result<Output, GitError>,
    bound: std::time::Duration,
    took: std::time::Duration,
) -> Option<crate::fetch_bound::Ended> {
    match output {
        Ok(done) if done.status.success() => Some(crate::fetch_bound::Ended::In(took)),
        Err(GitError::Timeout { secs, .. }) if *secs == bound.as_secs() => {
            Some(crate::fetch_bound::Ended::OutOfTime)
        }
        _ => None,
    }
}

/// The command of `git <args>`: its first word that is not an option or the value of `-c` or
/// `-C`.
fn command_of<'a>(args: &[&'a str]) -> Option<&'a str> {
    command_at(args).map(|at| args[at])
}

/// Where in `args` the command of `git <args>` is ([`command_of`]).
fn command_at(args: &[&str]) -> Option<usize> {
    let mut at = 0;
    while at < args.len() {
        let word = args[at];
        if word == "-c" || word == "-C" {
            at += 2;
            continue;
        }
        if word.starts_with('-') {
            at += 1;
            continue;
        }
        return Some(at);
    }
    None
}

/// G1152: the bare repository on this machine that the origin URL `origin` names, by its path.
#[must_use]
pub fn local_bare(origin: &str) -> Option<PathBuf> {
    let path = PathBuf::from(origin.strip_prefix("file://").unwrap_or(origin));
    (path.is_absolute() && is_bare_dir(&path)).then_some(path)
}

/// A bare repository holds `HEAD` and `objects/` at its top and has no `.git`.
pub(crate) fn is_bare_dir(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir() && !dir.join(".git").exists()
}

/// Runs `cmd` and collects its output, killing it at [`GIT_CALL_TIMEOUT`].
///
/// # Errors
///
/// The program cannot start, or it exceeds the timeout.
pub fn run_bounded(cmd: Command, display: &str) -> Result<Output, GitError> {
    run_bounded_input(cmd, display, None)
}

/// [`run_bounded`] with `input` on stdin.
///
/// # Errors
///
/// See [`run_bounded`].
pub fn run_bounded_with_input(
    cmd: Command,
    display: &str,
    input: &[u8],
) -> Result<Output, GitError> {
    run_bounded_input(cmd, display, Some(input))
}

fn run_bounded_input(
    cmd: Command,
    display: &str,
    input: Option<&[u8]>,
) -> Result<Output, GitError> {
    run_bounded_for(cmd, display, input, GIT_CALL_TIMEOUT)
}

/// G1161 (seen 2026-12-12: `bay merge --wait`, run in the view of its change, answered "failed:
/// Nothing was changed" though the change had merged: another agent's `bay start` freed the
/// view of the ended change while the merge still ran in it, and the next call, a
/// `git --git-dir=<store> rev-list`, stopped on "Unable to read current working directory"):
/// a call made while this process's own directory is gone runs in the directory its `-C` or
/// `--git-dir` names, else in the temporary directory. A relative path cannot resolve against
/// a removed directory, so no call that could have worked runs anywhere else.
fn keep_a_working_directory(cmd: &mut Command) {
    if cmd.get_current_dir().is_some() || std::env::current_dir().is_ok() {
        return;
    }
    let dir = named_dir(cmd)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    cmd.current_dir(dir);
}

/// The directory the options before the subcommand of `cmd` aim it at: the value of the last
/// `-C` or `--git-dir=`. A `-C` after the subcommand (`commit -C <commit>`) names none.
fn named_dir(cmd: &Command) -> Option<PathBuf> {
    let mut args = cmd.get_args();
    let mut named = None;
    while let Some(arg) = args.next() {
        let text = arg.to_str()?;
        if text == "-C" {
            named = args.next().map(PathBuf::from);
        } else if text == "-c" {
            args.next();
        } else if let Some(dir) = text.strip_prefix("--git-dir=") {
            named = Some(PathBuf::from(dir));
        } else if !text.starts_with('-') {
            break;
        }
    }
    named
}

/// Runs `cmd` with optional stdin, killing it when `timeout` elapses on the monotonic clock.
///
/// # Errors
///
/// The program cannot start, or it exceeds `timeout` ([`GitError::Timeout`]).
pub fn run_bounded_for(
    mut cmd: Command,
    display: &str,
    input: Option<&[u8]>,
    timeout: std::time::Duration,
) -> Result<Output, GitError> {
    keep_a_working_directory(&mut cmd);
    let mut child = cmd
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(GitError::Spawn)?;
    let started = Instant::now();

    let stdin_handle = match (input, child.stdin.take()) {
        (Some(bytes), Some(mut stdin)) => {
            let bytes = bytes.to_vec();
            Some(thread::spawn(move || stdin.write_all(&bytes)))
        }
        _ => None,
    };
    let stdout = child
        .stdout
        .take()
        .ok_or(GitError::UnexpectedOutput("stdout pipe is missing"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or(GitError::UnexpectedOutput("stderr pipe is missing"))?;
    let (closed, pipes_closed) = std::sync::mpsc::channel();
    let stdout_handle = reader(stdout, closed.clone());
    let stderr_handle = reader(stderr, closed);

    let status = wait_until(&mut child, display, timeout, &pipes_closed);
    // Counted however the call ended: a write that timed out may have landed.
    if writes_config(&cmd) {
        CONFIG_WRITES.fetch_add(1, Ordering::SeqCst);
    }
    trace_input(
        &cmd,
        started,
        status
            .as_ref()
            .ok()
            .and_then(std::process::ExitStatus::code),
        input,
    );
    let status = status?;
    if let Some(handle) = stdin_handle {
        // A child that exits without reading all input closes the pipe; its exit status decides.
        let _ = handle.join();
    }
    Ok(Output {
        status,
        stdout: join_bytes(&stdout_handle)?,
        stderr: join_bytes(&stderr_handle)?,
    })
}

/// How long a pipe of a git call that exited may stay open: a process git started (an ssh
/// connection, a credential helper) can inherit it and hold it open after git itself is gone. A
/// fleet's runner hung 19 minutes on one, its git child exited and its pass stopped (2026-10-26).
const PIPE_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// A pipe's reader on its own thread, each chunk it reads kept in a buffer the caller shares,
/// so a caller that stops waiting ([`join_bytes`]) still has every byte read by then.
struct Reader {
    read: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    done: std::sync::mpsc::Receiver<std::io::Result<()>>,
}

/// The reader also sends on `closed` when its pipe closes or fails, for [`wait_until`].
fn reader(mut pipe: impl Read + Send + 'static, closed: std::sync::mpsc::Sender<()>) -> Reader {
    let read = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (send, done) = std::sync::mpsc::channel();
    let into = std::sync::Arc::clone(&read);
    thread::spawn(move || {
        let mut chunk = vec![0_u8; 64 * 1024];
        let ended = loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break Ok(()),
                Ok(n) => {
                    if let Ok(mut all) = into.lock() {
                        all.extend_from_slice(&chunk[..n]);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => break Err(error),
            }
        };
        let _ = send.send(ended);
        let _ = closed.send(());
    });
    Reader { read, done }
}

fn join_bytes(handle: &Reader) -> Result<Vec<u8>, GitError> {
    match handle.done.recv_timeout(PIPE_GRACE) {
        Ok(Err(error)) => return Err(GitError::Spawn(error)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(GitError::Join),
        // A pipe that closed, or one something git started still holds after git exited: what
        // was read is all that comes, and that reader is left to end with that process.
        Ok(Ok(())) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
    }
    let read = handle.read.lock().map_err(|_| GitError::Join)?;
    Ok(read.clone())
}

/// The first pause between two looks at whether a git call ended.
const FIRST_PAUSE: std::time::Duration = std::time::Duration::from_millis(1);
/// The pause after the call's pipes closed: it is ending, and is reaped within moments.
const ENDING_PAUSE: std::time::Duration = std::time::Duration::from_micros(100);

fn wait_until(
    child: &mut std::process::Child,
    args: &str,
    timeout: std::time::Duration,
    closed: &std::sync::mpsc::Receiver<()>,
) -> Result<std::process::ExitStatus, GitError> {
    wait_polling(child, args, timeout, closed, FIRST_PAUSE)
}

/// [`wait_until`], its first pause `first`. `closed` hears from each pipe reader when its pipe
/// closes.
fn wait_polling(
    child: &mut std::process::Child,
    args: &str,
    timeout: std::time::Duration,
    closed: &std::sync::mpsc::Receiver<()>,
    first: std::time::Duration,
) -> Result<std::process::ExitStatus, GitError> {
    let started = Instant::now();
    // Most git calls end within a few milliseconds, so the first polls come quickly and the
    // pause doubles up to 20 ms: a fixed 20 ms pause cost every call about that much (G171).
    // G999 (a measurement, 2026-11-30: in a traced load run, a runner's git calls ended at the
    // polls, 3 ms or 7 ms after they started, 15 ms or 31 ms for longer ones; a call that ended
    // at 3.3 ms was seen at 7 ms): a pause ends early when a pipe closes, and git's pipes close
    // as it exits. A process git started can hold the pipes open after git exits; the polls
    // still find that exit.
    let mut pause = first;
    let mut open = true;
    loop {
        if let Some(status) = child.try_wait().map_err(GitError::Spawn)? {
            return Ok(status);
        }
        if started.elapsed() >= timeout {
            // G988: with every process it started (a fetch's `index-pack`, a remote helper).
            crate::run::end_tree(child);
            return Err(GitError::Timeout {
                args: args.to_owned(),
                secs: timeout.as_secs(),
            });
        }
        if open {
            match closed.recv_timeout(pause) {
                Ok(()) => continue,
                // Every pipe closed: the call is ending.
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    open = false;
                    pause = ENDING_PAUSE;
                    continue;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
        } else {
            thread::sleep(pause);
        }
        pause = (pause * 2).min(std::time::Duration::from_millis(20));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{
        Git, GitError, LISTED_NAME_BYTES, Reader, batch_missing, bound_for, down_reason,
        fetch_raced, host_unreached, join_bytes, name_chunks, named_dir, never_connected,
        plain_ref, reader, reads_only, ref_read, retry_wait, run_bounded_for, stalled_by,
        tree_path, tried_again, unreached_by, wait_polling, wait_until,
    };
    use crate::result::{GIT_CALL_TIMEOUT, GIT_NETWORK_TIMEOUT};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// G1161: a call this process makes after its own directory was removed still runs. The test
    /// runs itself again from a directory that is removed before its first call.
    #[test]
    fn a_call_runs_after_the_process_directory_is_removed() {
        if let Some(store) = std::env::var_os("BAY_G1161_STORE") {
            assert!(std::env::current_dir().is_err());
            let git = Git::new(std::path::PathBuf::from(store));
            assert_eq!(
                git.run(&["rev-parse", "--is-bare-repository"])
                    .map_err(|error| error.message()),
                Ok("true".to_owned())
            );
            return;
        }
        let dir = tempfile::TempDir::new().unwrap();
        let store = dir.path().join("store.git");
        let gone = dir.path().join("gone");
        std::fs::create_dir(&gone).unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&store)
            .status()
            .unwrap();
        assert!(init.success());
        let ran = Command::new("sh")
            .args([
                "-c",
                "cd \"$1\" && rmdir \"$1\" && exec \"$2\" --exact \"$3\" --nocapture",
                "sh",
            ])
            .arg(&gone)
            .arg(std::env::current_exe().unwrap())
            .arg("git::tests::a_call_runs_after_the_process_directory_is_removed")
            .env("BAY_G1161_STORE", &store)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stdout).into_owned()
            + &String::from_utf8_lossy(&ran.stderr);
        assert!(ran.status.success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
    }

    /// G1161: the directory a call is aimed at is read from the options before its subcommand.
    #[test]
    fn the_directory_a_call_names_is_read_before_its_subcommand() {
        let named = |args: &[&str]| {
            let mut cmd = Command::new("git");
            cmd.args(args);
            named_dir(&cmd)
        };
        assert_eq!(
            named(&["-c", "a.b=-C", "-C", "/v", "commit", "-C", "abc"]),
            Some("/v".into())
        );
        assert_eq!(named(&["--git-dir=/s", "rev-list"]), Some("/s".into()));
        assert_eq!(named(&["config", "--global", "--get", "k"]), None);
    }

    /// G847: a call to a remote whose host name did not resolve, or that opened no connection,
    /// is tried again; a read also on a server error or a broken connection. A push that may
    /// have reached the host, a local call, or a refusal is not.
    #[test]
    fn a_call_that_reached_no_host_is_tried_again() {
        let unresolved: &[u8] = b"fatal: unable to access 'https://forge.invalid/r.git/': \
            Could not resolve host: forge.invalid\n";
        let refused: &[u8] = b"ssh: connect to host forge.invalid port 22: Connection refused\n";
        let reset: &[u8] =
            b"error: RPC failed; curl 56 Recv failure: Connection reset by peer\nfatal: early EOF\n";
        assert!(host_unreached(&["fetch", "-q", "origin"], unresolved));
        assert!(host_unreached(
            &["push", "--atomic", "origin", "a:a"],
            unresolved
        ));
        assert!(host_unreached(
            &["-c", "protocol.version=2", "ls-remote", "origin"],
            refused
        ));
        assert!(host_unreached(&["fetch", "origin"], reset));
        assert!(!host_unreached(&["push", "origin", "a:a"], reset));
        assert!(!host_unreached(&["status"], unresolved));
        assert!(!host_unreached(&["-c", "push.x=1", "log"], unresolved));
        assert!(!host_unreached(
            &["fetch", "origin"],
            b"fatal: couldn't find remote ref refs/heads/x\n"
        ));
    }

    /// G1154: a call that reached no host is tried again when it failed soon, not when it waited
    /// the connect timeout out; a read that a host broke off is tried again however long it took.
    #[test]
    fn a_call_that_waited_out_a_host_that_never_answered_is_not_tried_again() {
        let timed_out: &[u8] = b"fatal: unable to access 'https://192.0.2.1/r.git/': Failed to \
            connect to 192.0.2.1 port 443 after 130090 ms: Connection timed out\n";
        let reset: &[u8] = b"error: RPC failed; curl 56 Recv failure: Connection reset by peer\n";
        let listing = ["ls-remote", "--refs", "https://192.0.2.1/r.git"];
        let soon = std::time::Duration::from_secs(1);
        let waited = std::time::Duration::from_secs(130);
        assert!(tried_again(&listing, timed_out, soon));
        assert!(!tried_again(&listing, timed_out, waited));
        assert!(!tried_again(&["fetch", "origin"], timed_out, waited));
        assert!(tried_again(&["fetch", "origin"], reset, waited));
        assert!(!tried_again(&["status"], timed_out, soon));
    }

    /// G934: a fetch that lost its local ref update to a writer of the same store is tried
    /// again, in either ref format; a push refused the same way, or a fetch's other fault, is
    /// not.
    #[test]
    fn a_fetch_that_lost_a_local_ref_race_is_tried_again() {
        let raced: &[u8] = b"error: cannot lock ref 'refs/remotes/origin/main': is at 1111 but \
            expected 2222\n";
        assert!(fetch_raced(&["fetch", "-q", "--no-tags", "origin"], raced));
        assert!(fetch_raced(
            &["-c", "fetch.x=1", "fetch", "origin"],
            b"error: cannot lock references\n"
        ));
        assert!(!fetch_raced(&["push", "origin", "main"], raced));
        assert!(!fetch_raced(
            &["fetch", "origin"],
            b"fatal: couldn't find remote ref refs/heads/x\n"
        ));
    }

    /// G1038: a raced fetch is tried again after the short wait; any other call keeps the wait for
    /// its host.
    #[test]
    fn a_raced_fetch_waits_less_than_a_host() {
        let host = std::time::Duration::from_secs(3);
        assert_eq!(
            retry_wait(true, host),
            std::time::Duration::from_millis(200)
        );
        assert_eq!(retry_wait(false, host), host);
    }

    /// A call that reached no git on its host is one an origin never took; a
    /// connection that broke after it opened is not.
    #[test]
    fn a_call_the_origin_never_took_is_told_from_one_it_broke_off() {
        assert!(never_connected(
            "ssh: connect to host forge.invalid port 22: Connection timed out\nfatal: Could not read from remote repository.\n"
        ));
        assert!(never_connected(
            "ssh: Could not resolve hostname forge.invalid: Name or service not known\n"
        ));
        assert!(never_connected(
            "kex_exchange_identification: read: Connection reset by peer\n"
        ));
        assert!(!never_connected(
            "client_loop: send disconnect: Broken pipe\nfatal: early EOF\n"
        ));
        assert!(!never_connected("Connection reset by peer\n"));
    }

    /// G1160: a read the origin took and did not finish within its bound goes past the origin,
    /// and the record says so for every process of the store; a push, which the origin may have
    /// taken, a call no origin routed, and another failure do not. A refused connection still
    /// holds for one process only (G1090).
    ///
    /// The guards to mutate: in `stalled_by`, drop `routed` or the push test; in `down_reason`,
    /// drop the `ORIGIN_STALLED` test from `shared`.
    #[test]
    fn a_read_the_origin_did_not_finish_goes_past_it_for_every_process() {
        let stalled = |args: &[&str]| -> Result<std::process::Output, GitError> {
            Err(GitError::Timeout {
                args: args.join(" "),
                secs: 180,
            })
        };
        let fetch = ["-c", "x=1", "fetch", "origin"];
        let why = stalled_by(true, &fetch, &stalled(&fetch)).expect("a stalled routed fetch");
        assert_eq!(
            why,
            "the origin did not finish git -c x=1 fetch origin in 180 s"
        );
        let listing = ["ls-remote", "origin"];
        assert!(stalled_by(true, &listing, &stalled(&listing)).is_some());
        let push = ["push", "--atomic", "origin", "a:a"];
        assert_eq!(stalled_by(true, &push, &stalled(&push)), None);
        assert_eq!(stalled_by(false, &fetch, &stalled(&fetch)), None);
        let spawn = Err(GitError::Spawn(std::io::Error::other("no git")));
        assert_eq!(stalled_by(true, &fetch, &spawn), None);

        let said = format!("warning: x\n{why}\n");
        assert_eq!(down_reason(&said), (why.as_str(), true));
        let refused = "ssh: connect to host origin.invalid port 22: Connection refused\n";
        assert_eq!(down_reason(refused), (refused.trim_end(), false));
        let unresolved =
            "ssh: Could not resolve hostname origin.invalid: Name or service not known";
        assert_eq!(down_reason(unresolved), (unresolved, true));
    }

    /// G1196: a routed call whose remote path holds no repository goes past the origin, a push
    /// too, and the record says so for every process of the store; a call no origin routed, and
    /// a repository that refused the call, do not.
    ///
    /// The guards to mutate: in `unreached_by`, drop `repository_missing`; in `down_reason`, drop
    /// it from the line or from `shared`.
    #[test]
    fn a_path_that_holds_no_repository_goes_past_the_origin_for_every_process() {
        use std::os::unix::process::ExitStatusExt;
        let said = |stderr: &str| -> Result<std::process::Output, GitError> {
            Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(128 << 8),
                stdout: Vec::new(),
                stderr: stderr.as_bytes().to_vec(),
            })
        };
        let missing = "fatal: '/srv/origin.git' does not appear to be a git repository";
        let answer = format!("{missing}\nfatal: Could not read from remote repository.\n");
        assert_eq!(unreached_by(true, &said(&answer)), Some(answer.clone()));
        assert_eq!(unreached_by(false, &said(&answer)), None);
        let refused = "remote: error: denied by hook\n ! [remote rejected] main -> main\n";
        assert_eq!(unreached_by(true, &said(refused)), None);
        assert_eq!(down_reason(&answer), (missing, true));
    }

    /// G1156: a ref write in a reftable store waits for the table list lock that another writer
    /// holds, past Git's own 100 ms.
    #[test]
    fn a_ref_write_waits_for_a_held_reftable_lock() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q", "--ref-format=reftable"]).unwrap();
        let tree = git.run(&["write-tree"]).unwrap();
        let lock = dir.path().join(".git/reftable/tables.list.lock");
        std::fs::write(&lock, b"").unwrap();
        let held = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            std::fs::remove_file(&lock).unwrap();
        });
        let started = std::time::Instant::now();
        let written = git
            .run(&["update-ref", "refs/held/tree", &tree])
            .map_err(|error| error.message());
        let waited = started.elapsed();
        held.join().unwrap();
        assert_eq!(written, Ok(String::new()));
        assert!(
            waited >= std::time::Duration::from_millis(400),
            "{waited:?}"
        );
        assert_eq!(git.run(&["rev-parse", "refs/held/tree"]).unwrap(), tree);
    }

    /// G847: the call itself is made again, twice, before its failure is answered.
    #[test]
    fn a_fetch_that_reached_no_host_is_made_three_times() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        let tries = dir.path().join("tries");
        let ssh = dir.path().join("ssh");
        crate::platform::write_program(
            &ssh,
            &format!(
                "#!/bin/sh\necho try >> '{}'\necho 'ssh: connect to host forge.invalid port 22: \
                 Network is unreachable' >&2\nexit 255\n",
                tries.display()
            ),
        );
        let command = format!("core.sshCommand={}", ssh.display());
        let failed = git.run(&["-c", &command, "ls-remote", "ssh://forge.invalid/r.git"]);
        assert!(failed.is_err());
        let made = std::fs::read_to_string(&tries).unwrap();
        assert_eq!(made.lines().count(), 3, "{made}");
    }

    /// A push to a forge with tens of thousands of refs outlasts the local bound (a fleet's
    /// `bay start`, 2026-10-25): every call that talks to a remote gets the network bound, and
    /// a local call, or a bound a caller chose, stays as it is.
    #[test]
    fn a_call_that_talks_to_a_remote_gets_the_network_bound() {
        for args in [
            &["push", "-q", "--atomic", "origin", "a:a"][..],
            &["fetch", "-q", "origin"],
            &["ls-remote", "origin"],
            &["-c", "protocol.version=2", "fetch", "origin"],
            &["clone", "-q", "x", "y"],
        ] {
            assert_eq!(
                bound_for(args, GIT_CALL_TIMEOUT),
                GIT_NETWORK_TIMEOUT,
                "{args:?}"
            );
        }
        for args in [
            &["status"][..],
            &["rev-parse", "HEAD"],
            &["-c", "push.x=1", "log"],
        ] {
            assert_eq!(
                bound_for(args, GIT_CALL_TIMEOUT),
                GIT_CALL_TIMEOUT,
                "{args:?}"
            );
        }
        let chosen = Duration::from_secs(5);
        assert_eq!(bound_for(&["push", "origin"], chosen), chosen);
    }

    /// What `git config [--local] --get <key>` answers in `git`'s repository, spawned.
    fn asked(git: &Git, key: &str, local: bool) -> Option<String> {
        let mut args = vec!["config"];
        if local {
            args.push("--local");
        }
        args.extend(["--get", key]);
        match git.run_status(&args).unwrap() {
            (0, value, _) => Some(value),
            (1, _, stderr) if stderr.is_empty() => None,
            other => panic!("{key}: {other:?}"),
        }
    }

    /// What `git config --get-all <key>` answers in `git`'s repository, spawned (G1137).
    fn asked_all(git: &Git, key: &str) -> Vec<String> {
        match git.run_status(&["config", "--get-all", key]).unwrap() {
            (0, values, _) => values.split('\n').map(str::to_owned).collect(),
            (1, _, stderr) if stderr.is_empty() => Vec::new(),
            other => panic!("{key}: {other:?}"),
        }
    }

    /// G200: the snapshot answers every read of bay's keys as `git config --get` and
    /// `git config --local --get` do (the last value wins, a key with no value is empty, names
    /// are case-insensitive, `--local` follows no include), and a write through any handle is
    /// seen by the next read. G1137: and `git config --get-all` (every value, in Git's order).
    #[test]
    fn the_config_snapshot_answers_as_git_does() {
        let dir = tempfile::TempDir::new().unwrap();
        let init = Command::new("git")
            .args(["init", "-q"])
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(init.success());
        let config = dir.path().join(".git").join("config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str(
            "[bay]\n\tmulti = a\n\tmulti = b\n\tflag\n\tMixedCase = X \n\ttrunk = main\n\
             [include]\n\tpath = included\n[bay]\n\tafter = local\n",
        );
        std::fs::write(&config, text).unwrap();
        std::fs::write(
            dir.path().join(".git").join("included"),
            "[bay]\n\ttrunk = included\n\tonlyIncluded = yes\n\tafter = included\n",
        )
        .unwrap();
        let keys = [
            "bay.multi",
            "bay.flag",
            "bay.mixedcase",
            "BAY.MIXEDCASE",
            "bay.trunk",
            "bay.onlyIncluded",
            "bay.after",
            "bay.unset",
        ];
        for handle in [Git::new(dir.path()), Git::new(dir.path().join(".git"))] {
            for key in keys {
                for local in [false, true] {
                    let snapshot = if local {
                        handle.config_get_local(key)
                    } else {
                        handle.config_get(key)
                    };
                    assert_eq!(
                        snapshot.unwrap(),
                        asked(&handle, key, local),
                        "{key} local={local}"
                    );
                }
                assert_eq!(
                    handle.config_get_all(key).unwrap(),
                    asked_all(&handle, key),
                    "{key} --get-all"
                );
            }
        }

        let reader = Git::new(dir.path());
        assert_eq!(
            reader.config_get("bay.trunk").unwrap().as_deref(),
            Some("included")
        );
        Git::new(dir.path())
            .run(&["config", "--local", "bay.trunk", "moved"])
            .unwrap();
        assert_eq!(
            reader.config_get_local("bay.trunk").unwrap().as_deref(),
            Some("moved")
        );
        assert_eq!(
            reader.config_get("bay.trunk").unwrap(),
            asked(&reader, "bay.trunk", false)
        );
    }

    /// Ancestry is read one way: an ancestor is `true`, a commit apart is `false`, and a name
    /// Git cannot find is an error, never "not an ancestor".
    #[test]
    fn ancestry_answers_yes_no_or_an_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        let commit = |message: &str| {
            git.run(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                message,
            ])
            .unwrap();
            git.run(&["rev-parse", "HEAD"]).unwrap()
        };
        let first = commit("first");
        let second = commit("second");
        assert_eq!(git.is_ancestor(&first, &second), Ok(true));
        assert_eq!(git.is_ancestor(&first, &first), Ok(true));
        assert_eq!(git.is_ancestor(&second, &first), Ok(false));
        let absent = "1".repeat(first.len());
        let missing = git.is_ancestor(&absent, &second);
        assert!(missing.is_err(), "{missing:?}");
        let missing = git.is_ancestor(&first, &absent);
        assert!(missing.is_err(), "{missing:?}");
    }

    /// G969: a remote's URL read is kept as a ref read is, so it keeps the ref reads kept before
    /// it; a command that may change the URL is not.
    #[test]
    fn a_remote_url_read_is_kept_as_a_ref_read() {
        assert!(ref_read(&["remote", "get-url", "origin"]));
        assert!(!ref_read(&["remote", "set-url", "origin", "elsewhere"]));
    }

    /// G985: a read that takes no optional lock and a merge that writes objects alone move no
    /// ref; a checkout does, with or without the lock.
    #[test]
    fn a_lockless_read_and_a_tree_merge_move_no_ref_and_a_checkout_does() {
        assert!(reads_only(&[
            "--no-optional-locks",
            "diff-files",
            "--quiet"
        ]));
        assert!(reads_only(&[
            "merge-tree",
            "--write-tree",
            "--quiet",
            "a",
            "b"
        ]));
        assert!(!reads_only(&["checkout", "-q", "--detach", "a"]));
        assert!(!reads_only(&["--no-optional-locks", "checkout", "a"]));
    }

    /// G104b: the absent names of a `cat-file --batch` answer are its `missing` lines, never a
    /// line of an object's contents, and a `--batch-check` answer's alike.
    #[test]
    fn a_batch_answer_names_only_its_missing_objects() {
        let body = "abc missing\nnot this one missing\n";
        let out = format!(
            "{oid} blob {size}\n{body}\ngone missing\nHEAD:x missing\n",
            oid = "1".repeat(40),
            size = body.len()
        );
        assert_eq!(batch_missing(out.as_bytes(), true), ["gone", "HEAD:x"]);
        let checked = format!("{} blob 3\nHEAD:y missing\n", "2".repeat(40));
        assert_eq!(batch_missing(checked.as_bytes(), false), ["HEAD:y"]);
    }

    /// G593: `<rev>:<path>` names resolve through one listing of their rev, in the order given,
    /// a path the tree lacks resolves to nothing, and any other name resolves on its own.
    #[test]
    fn names_resolve_a_listing_at_a_time_and_others_alone() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        std::fs::create_dir_all(dir.path().join("ab/cd")).unwrap();
        std::fs::write(dir.path().join("ab/cd/ef"), "one\n").unwrap();
        std::fs::write(dir.path().join("top"), "two\n").unwrap();
        git.run(&["add", "."]).unwrap();
        git.run(&[
            "-c",
            "user.name=bay",
            "-c",
            "user.email=bay@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "tree",
        ])
        .unwrap();
        let oid = |name: &str| git.run(&["rev-parse", name]).unwrap();
        let (deep, top, head) = (oid("HEAD:ab/cd/ef"), oid("HEAD:top"), oid("HEAD"));
        let names: Vec<String> = [
            "HEAD:ab/cdef",
            "HEAD:ab/cd/ef",
            "HEAD~0:top",
            "HEAD:abcd/ef",
            "HEAD",
            "nowhere:top",
            "HEAD:ab/cd",
        ]
        .map(str::to_owned)
        .to_vec();
        let cd = oid("HEAD:ab/cd");
        assert_eq!(
            git.resolve_names(&names),
            [
                ("HEAD:ab/cd/ef", deep),
                ("HEAD~0:top", top),
                ("HEAD", head),
                ("HEAD:ab/cd", cd),
            ]
        );
        assert_eq!(
            tree_path("refs/notes/x:ab/cd"),
            Some(("refs/notes/x", "ab/cd"))
        );
        for name in [
            "HEAD~0:top",
            ":top",
            "-x:top",
            "HEAD:",
            "HEAD:a/",
            "HEAD:./a",
            "HEAD",
        ] {
            assert_eq!(tree_path(name), None, "{name}");
        }
        let long = "a".repeat(LISTED_NAME_BYTES);
        let paths = ["b", long.as_str(), "c", "d"];
        let chunks = name_chunks(&paths);
        assert_eq!(chunks.concat(), paths);
        assert_eq!(chunks, [&paths[..1], &paths[1..2], &paths[2..]]);
    }

    /// G1095: the `<rev>:<path>` names of revs named for good resolve from the trees on their
    /// way: a path a tree lacks, or one through a file, to nothing, and a rev that names no tree
    /// to nothing. A tree read once is kept: asked again with the store's objects gone, every
    /// name resolves the same.
    #[test]
    fn tree_names_resolve_from_trees_kept_once_read() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        std::fs::create_dir_all(dir.path().join("ab/cd")).unwrap();
        std::fs::write(dir.path().join("ab/cd/ef"), "one\n").unwrap();
        std::fs::write(dir.path().join("top"), "two\n").unwrap();
        git.run(&["add", "."]).unwrap();
        git.run(&[
            "-c",
            "user.name=bay",
            "-c",
            "user.email=bay@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "tree",
        ])
        .unwrap();
        let oid = |name: &str| git.run(&["rev-parse", name]).unwrap();
        let (head, ab) = (oid("HEAD"), oid("HEAD:ab"));
        let names = [
            format!("{head}:ab/cd/ef"),
            format!("{head}:top"),
            format!("{head}:ab/cd"),
            format!("{head}:ab/zz/qq"),
            format!("{head}:top/x"),
            format!("{ab}:cd/ef"),
            format!("{}:top", "0".repeat(40)),
        ];
        let expected = [
            (names[0].as_str(), oid("HEAD:ab/cd/ef")),
            (names[1].as_str(), oid("HEAD:top")),
            (names[2].as_str(), oid("HEAD:ab/cd")),
            (names[5].as_str(), oid("HEAD:ab/cd/ef")),
        ];
        assert_eq!(git.resolve_names(&names), expected);
        // the store loses every object
        crate::durable::rename_dir(dir.path().join(".git/objects"), dir.path().join("gone"))
            .unwrap();
        assert_eq!(git.resolve_names(&names), expected);
    }

    /// G1096: a `rev-parse --verify` of a name fixed for good is answered once per process: asked
    /// again with the store's objects gone, it answers the same. A name that fails is not kept: a
    /// first parent asked while the store lacks the commit resolves once the store holds it.
    #[test]
    fn a_name_fixed_for_good_resolves_once() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        let commit = |text: &str| {
            std::fs::write(dir.path().join("file"), text).unwrap();
            git.run(&["add", "file"]).unwrap();
            git.run(&[
                "-c",
                "user.name=bay",
                "-c",
                "user.email=bay@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                text,
            ])
            .unwrap();
            git.run(&["rev-parse", "HEAD"]).unwrap()
        };
        let (root, head) = (commit("one\n"), commit("two\n"));
        let ask = |name: &str| git.run(&["rev-parse", "--verify", "--quiet", name]).ok();
        let parent = format!("{head}^1");
        // the store lacks the commit: its first parent does not resolve, and is asked again
        let loose = dir
            .path()
            .join(".git/objects")
            .join(&head[..2])
            .join(&head[2..]);
        let aside = dir.path().join("aside");
        crate::durable::rename(&loose, &aside).unwrap();
        assert_eq!(ask(&parent), None);
        crate::durable::rename(&aside, &loose).unwrap();
        let names = [parent, format!("{head}~1^{{tree}}"), format!("{head}:file")];
        let oid = |name: &str| git.run(&["rev-parse", name]).ok();
        let expected = [
            Some(root.clone()),
            oid(&format!("{root}^{{tree}}")),
            oid("HEAD:file"),
        ];
        assert!(expected.iter().all(Option::is_some));
        assert_eq!(
            names.iter().map(|name| ask(name)).collect::<Vec<_>>(),
            expected
        );
        // the store loses every object
        crate::durable::rename_dir(dir.path().join(".git/objects"), dir.path().join("gone"))
            .unwrap();
        assert_eq!(
            names.iter().map(|name| ask(name)).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(ask(&format!("{root}^1")), None);
    }

    /// G1018: full ref names resolve through one `for-each-ref`, in the order given. A ref whose
    /// object the store lacks resolves (the fetch of G104b needs its id); an absent ref, and a
    /// name with refs below it that is no ref, resolve to nothing; any other name resolves alone.
    #[test]
    fn ref_names_resolve_a_listing_at_a_time() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        let write = |text: &str| {
            git.run_with(
                &["hash-object", "-w", "--stdin"],
                &[],
                Some(text.as_bytes()),
            )
            .unwrap()
        };
        let (kept, gone) = (write("kept\n"), write("gone\n"));
        for (name, oid) in [
            ("refs/x/kept", &kept),
            ("refs/x/gone", &gone),
            ("refs/x/deep/one", &kept),
        ] {
            git.run(&["update-ref", name, oid]).unwrap();
        }
        // the store loses the object refs/x/gone points at
        let (fan, rest) = gone.split_at(2);
        std::fs::remove_file(dir.path().join(".git/objects").join(fan).join(rest)).unwrap();
        let names: Vec<String> = [
            "refs/x/none",
            "refs/x/gone",
            "refs/x/deep",
            kept.as_str(),
            "refs/x/kept",
            "refs/x/deep/one",
        ]
        .map(str::to_owned)
        .to_vec();
        assert_eq!(
            git.resolve_names(&names),
            [
                ("refs/x/gone", gone.clone()),
                (kept.as_str(), kept.clone()),
                ("refs/x/kept", kept.clone()),
                ("refs/x/deep/one", kept.clone()),
            ]
        );
        assert!(plain_ref("refs/x/intent/a-1_2.x"));
        for name in [
            "HEAD",
            "refs/",
            "refs/x/",
            "refs//x",
            "refs/x*",
            "refs/x:y",
            "refs/x^{tree}",
            "refs/x~1",
            "refs/x y",
            "-refs/x",
        ] {
            assert!(!plain_ref(name), "{name}");
        }
    }

    /// G135: a call that hangs is killed at its bound and reported as a timeout, never waited
    /// on and never read as a result.
    #[test]
    fn a_hung_call_is_bounded() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 10"]);
        let started = Instant::now();
        let outcome = run_bounded_for(cmd, "hung", None, Duration::from_secs(1));
        assert!(
            matches!(outcome, Err(GitError::Timeout { secs: 1, .. })),
            "{outcome:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    /// G988: a call that runs out of time ends with every process it started: a child it left
    /// running (as a fetch leaves its `index-pack`) is killed with it, and on Linux a temporary
    /// pack file the tree held open is removed; one it did not hold stays.
    #[test]
    fn a_timed_out_call_ends_every_process_it_started() {
        let dir = tempfile::TempDir::new().unwrap();
        let pack = dir.path().join("objects").join("pack");
        std::fs::create_dir_all(&pack).unwrap();
        let other = pack.join("tmp_pack_other");
        std::fs::write(&other, "").unwrap();
        let held = pack.join("tmp_pack_held");
        let pid_file = dir.path().join("pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!(
            "sleep 30 3>'{}' & echo $! >'{}'; wait",
            held.display(),
            pid_file.display()
        ));
        let outcome = run_bounded_for(cmd, "tree", None, Duration::from_secs(1));
        assert!(
            matches!(outcome, Err(GitError::Timeout { .. })),
            "{outcome:?}"
        );
        let pid = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .to_owned();
        // A process killed and not yet reaped by its new parent is a zombie: ended.
        let alive = || {
            let stat = Command::new("ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .unwrap()
                .stdout;
            let stat = String::from_utf8_lossy(&stat);
            !stat.trim().is_empty() && !stat.trim().starts_with('Z')
        };
        let started = Instant::now();
        while alive() && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive(), "process {pid} outlived the call that started it");
        if cfg!(target_os = "linux") {
            assert!(!held.exists(), "{}", held.display());
        }
        assert!(other.exists(), "{}", other.display());
    }

    /// G988: a fetch that ends in under half the bound a timeout raised gives half of it back,
    /// kept for the next run of the same fetch; another fetch's bound is its own.
    #[test]
    fn a_quick_fetch_gives_back_half_of_a_raised_bound() {
        let dir = tempfile::TempDir::new().unwrap();
        let remote = dir.path().join("remote");
        let work = dir.path().join("work");
        for path in [&remote, &work] {
            std::fs::create_dir(path).unwrap();
        }
        let origin = Git::new(&remote);
        origin.run(&["init", "-q"]).unwrap();
        origin
            .run(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "one",
            ])
            .unwrap();
        let git = Git::new(&work);
        git.run(&["init", "-q"]).unwrap();
        git.run(&["remote", "add", "origin", remote.to_str().unwrap()])
            .unwrap();
        let common = git.store_dir().unwrap();
        let fetch = ["fetch", "-q", "origin"];
        crate::fetch_bound::keep(&common, &fetch, Duration::from_mins(12));
        git.run(&fetch).unwrap();
        assert_eq!(
            crate::fetch_bound::of(&common, &fetch),
            Duration::from_mins(6)
        );
        assert_eq!(
            crate::fetch_bound::of(&common, &["fetch", "origin"]),
            GIT_NETWORK_TIMEOUT
        );
    }

    /// G135: a hung call whose own child keeps the output pipe open (as a remote helper or an
    /// ssh would) still returns at the bound: bay never waits for the pipe to close.
    #[test]
    fn a_hung_call_with_a_child_holding_its_pipe_is_bounded() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 10 & sleep 10"]);
        let started = Instant::now();
        let outcome = run_bounded_for(cmd, "hung", None, Duration::from_secs(1));
        assert!(
            matches!(outcome, Err(GitError::Timeout { .. })),
            "{outcome:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    /// A child with piped output, its two pipe readers, and the channel they say "closed" on.
    struct Piped {
        child: std::process::Child,
        out: Reader,
        err: Reader,
        closed: std::sync::mpsc::Receiver<()>,
    }

    fn piped(script: &str) -> Piped {
        let mut child = Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (closed, pipes_closed) = std::sync::mpsc::channel();
        let out = reader(child.stdout.take().unwrap(), closed.clone());
        let err = reader(child.stderr.take().unwrap(), closed);
        Piped {
            child,
            out,
            err,
            closed: pipes_closed,
        }
    }

    /// G999: a wait ends when the call's pipes close, not at its next poll: with polls 2 s
    /// apart, a call that ends at once is seen to end within moments.
    #[test]
    fn g999_a_wait_ends_when_the_pipes_close() {
        let mut call = piped("echo one; exit 0");
        let started = Instant::now();
        let status = wait_polling(
            &mut call.child,
            "quick",
            Duration::from_secs(30),
            &call.closed,
            Duration::from_secs(2),
        )
        .unwrap();
        assert!(status.success());
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(join_bytes(&call.out).unwrap(), b"one\n");
        assert_eq!(join_bytes(&call.err).unwrap(), b"");
    }

    /// G999: a call whose own child holds its pipes after it exits is seen to end by the polls,
    /// long before that child ends.
    #[test]
    fn g999_a_wait_ends_by_its_polls_when_a_child_holds_the_pipes() {
        let mut call = piped("sleep 10 & exit 3");
        let started = Instant::now();
        let status = wait_until(
            &mut call.child,
            "held",
            Duration::from_secs(30),
            &call.closed,
        )
        .unwrap();
        assert_eq!(status.code(), Some(3));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    /// Plan W5: a work tree written through [`Git::writing_tree`] holds each blob's bytes,
    /// whatever `core.autocrlf` the box set; written without it, the box's setting converts.
    #[test]
    fn a_tree_written_through_writing_tree_holds_its_blobs_bytes() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();
        git.run(&["add", "a.txt"]).unwrap();
        git.run(&[
            "-c",
            "user.name=bay",
            "-c",
            "user.email=bay@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "lf",
        ])
        .unwrap();
        git.run(&["config", "core.autocrlf", "true"]).unwrap();
        let checkout = |git: &Git| {
            std::fs::remove_file(&file).unwrap();
            git.run(&["checkout", "-q", "-f", "HEAD", "--", "a.txt"])
                .unwrap();
            std::fs::read(&file).unwrap()
        };
        assert_eq!(checkout(&git.writing_tree()), b"one\ntwo\n");
        assert_eq!(checkout(&git.fetching().writing_tree()), b"one\ntwo\n");
        assert_eq!(checkout(&git), b"one\r\ntwo\r\n");
        let args: Vec<_> = git
            .writing_tree()
            .command()
            .get_args()
            .map(ToOwned::to_owned)
            .collect();
        assert!(args.ends_with(&super::TREE_WRITES.map(std::ffi::OsString::from)));
    }

    /// G1102: a call that may fetch an object the store lacks writes no commit-graph, and
    /// neither does a fetch Git starts for it.
    #[test]
    fn a_call_that_may_fetch_writes_no_commit_graph() {
        let git = Git::new(std::env::temp_dir());
        let args = |handle: &Git| -> Vec<String> {
            handle
                .command()
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect()
        };
        let carries = |words: &[String]| {
            words
                .windows(super::NO_GRAPH_WRITE.len())
                .any(|run| run == super::NO_GRAPH_WRITE)
        };
        assert!(carries(&args(&git.fetching())));
        assert!(carries(&args(&git.fetching().writing_tree())));
        assert!(!carries(&args(&git)));
    }

    /// G685, G1102: every fetch bay runs says `--no-auto-maintenance` right after the word
    /// `fetch`, a fetch by object id whose `-c` options come first too; no other command does.
    #[test]
    fn a_fetch_starts_no_auto_maintenance_wherever_its_command_word_stands() {
        let unmaintained = |args: &[&str]| {
            let words: Vec<&str> = super::as_formatted(args).collect();
            words
                .windows(2)
                .any(|pair| pair == ["fetch", "--no-auto-maintenance"])
        };
        assert!(unmaintained(&["fetch", "-q", "origin", "refs/heads/main"]));
        assert!(unmaintained(&[
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "fetch",
            "--no-tags",
            "--filter=blob:none",
            "--stdin",
            "origin",
        ]));
        assert!(!unmaintained(&["-c", "fetch.x=1", "ls-remote", "origin"]));
        // The options before the command word stay before it.
        let words: Vec<&str> = super::as_formatted(&["-c", "a.b=c", "fetch", "origin"]).collect();
        assert_eq!(
            words,
            [
                "-c",
                "a.b=c",
                "fetch",
                "--no-auto-maintenance",
                "--no-write-fetch-head",
                "origin"
            ]
        );
    }

    /// G1149: every fetch bay runs says `--no-write-fetch-head`, so a person's `git pull` reads
    /// the `FETCH_HEAD` its own fetch wrote; no other command says it.
    #[test]
    fn a_fetch_writes_no_fetch_head() {
        let unwritten =
            |args: &[&str]| super::as_formatted(args).any(|word| word == "--no-write-fetch-head");
        assert!(unwritten(&["fetch", "-q", "origin", "refs/heads/main"]));
        assert!(unwritten(&[
            "-c",
            "fetch.x=1",
            "fetch",
            "--stdin",
            "origin"
        ]));
        assert!(!unwritten(&["ls-remote", "origin"]));
        assert!(!unwritten(&["push", "origin", "refs/heads/main"]));
    }

    /// G376: only a push whose every destination is one of bay's refs skips the hook.
    #[test]
    fn only_a_push_of_bays_records_skips_the_hook() {
        use super::records_only;
        use crate::names::{BAY, NOTES};
        let change = format!("{BAY}changes/a:{BAY}changes/a");
        let notes = format!("+{NOTES}evidence/x:{NOTES}evidence/x");
        let ours = format!("{BAY}x:{BAY}x");
        assert!(records_only(&["-q", "--atomic", "origin", &change]));
        assert!(records_only(&["origin", &notes]));
        assert!(!records_only(&["origin", "abc:refs/heads/main", &ours]));
        assert!(!records_only(&["origin", "main"]));
        assert!(records_only(&["origin", &change, &format!("^{change}")]));
        assert!(!records_only(&["origin"]));
        assert!(!records_only(&["origin"]));
    }

    /// 0.7.0: what a store's origin serves: a push that writes one of bay's refs or main, and a
    /// read whose every ref is one of bay's or main. A read of another branch, of no named ref, or
    /// by object id goes to the hosted remote.
    #[test]
    fn the_origin_serves_pushes_and_reads_of_bays_refs_and_main() {
        use super::through_origin;
        use crate::names::{BAY, CHANGES, EVIDENCE, LIVE};
        let routed = |args: &[&str]| through_origin(args, Some("main"));
        assert!(routed(&["push", "--atomic", "origin", "a:refs/heads/main"]));
        assert!(routed(&[
            "push",
            "-q",
            "--atomic",
            "origin",
            format!("+a:{LIVE}m").as_str(),
            "b:main"
        ]));
        assert!(routed(&[
            "push",
            "-q",
            "origin",
            format!(":{CHANGES}x").as_str()
        ]));
        assert!(routed(&[
            "push",
            "-o",
            "refs/heads/x",
            format!("--force-with-lease={EVIDENCE}x:").as_str(),
            "origin",
            format!("{EVIDENCE}x").as_str(),
        ]));
        assert!(!routed(&["push", "-q", "origin", "a:refs/heads/staging"]));
        assert!(!routed(&["push", "-q", "--delete", "origin", "archive/x"]));
        assert!(!routed(&[
            "push",
            "-o",
            format!("{BAY}x").as_str(),
            "origin",
            "a:refs/heads/other"
        ]));
        assert!(!routed(&["push", "origin"]));
        assert!(routed(&[
            "fetch",
            "-q",
            "--no-tags",
            "origin",
            "+refs/heads/main:refs/remotes/origin/main",
            format!("+{CHANGES}*:{CHANGES}*").as_str(),
            format!("^{CHANGES}x").as_str(),
        ]));
        assert!(routed(&[
            "-c",
            "protocol.version=2",
            "ls-remote",
            "origin",
            format!("{EVIDENCE}x").as_str(),
        ]));
        assert!(!routed(&[
            "fetch",
            "origin",
            "+refs/heads/staging:refs/remotes/origin/staging"
        ]));
        assert!(!routed(&[
            "fetch",
            "origin",
            "+refs/heads/main:refs/remotes/origin/main",
            "refs/heads/other",
        ]));
        assert!(!routed(&["fetch", "origin"]));
        assert!(!routed(&[
            "fetch",
            "--filter=blob:none",
            "--stdin",
            "origin"
        ]));
        assert!(!routed(&["ls-remote", "origin"]));
        assert!(!routed(&["ls-remote", "origin", "HEAD"]));
        assert!(!routed(&["clone", "x", "y"]));
        assert!(!routed(&["status"]));
        assert!(!through_origin(
            &["fetch", "origin", "refs/heads/main"],
            Some("dev")
        ));
        // No trunk read yet: a call some trunk would route may go, one none would never does.
        let unread = |args: &[&str]| through_origin(args, None);
        assert!(unread(&["push", "-q", "origin", "a:refs/heads/staging"]));
        assert!(unread(&["fetch", "origin", "refs/heads/main"]));
        assert!(!unread(&[
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "fetch",
            "--no-tags",
            "--filter=blob:none",
            "--stdin",
            "origin"
        ]));
        assert!(!unread(&["fetch", "origin"]));
        assert!(!unread(&["ls-remote", "origin", "HEAD"]));
        assert!(!unread(&["clone", "x", "y"]));
    }

    /// 0.7.0: with a route recorded, the store's pushes and reads of bay's refs reach the
    /// origin under the remote's own name, and a read of another branch reaches the hosted
    /// remote.
    #[test]
    fn a_routed_store_reaches_its_origin_under_the_remotes_name() {
        use super::{Route, set_route};
        use crate::names::{BAY, CHANGES};
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        let git = |at: &std::path::Path, args: &[&str]| -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(at)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let hosted = root.join("hosted.git");
        let origin = root.join("origin.git");
        let client = root.join("client");
        for bare in [&hosted, &origin] {
            git(
                root,
                &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
            );
        }
        git(
            root,
            &["init", "-q", "-b", "main", client.to_str().unwrap()],
        );
        git(&client, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let a = git(&client, &["rev-parse", "HEAD"]);
        git(
            &client,
            &["remote", "add", "origin", hosted.to_str().unwrap()],
        );
        git(
            &client,
            &[
                "push",
                "-q",
                "origin",
                "HEAD:refs/heads/main",
                "HEAD:refs/heads/other",
            ],
        );
        git(&client, &["commit", "-q", "--allow-empty", "-m", "b"]);
        let b = git(&client, &["rev-parse", "HEAD"]);
        git(
            &client,
            &[
                "push",
                "-q",
                origin.to_str().unwrap(),
                format!("HEAD:{CHANGES}a").as_str(),
            ],
        );
        set_route(
            &client.join(".git"),
            Some(Route {
                origin: origin.to_str().unwrap().to_owned(),
                hosted: vec![hosted.to_str().unwrap().to_owned()],
                trunk: "main".to_owned(),
            }),
        );
        let store = Git::new(&client);
        let read = store
            .run(&["ls-remote", "origin", format!("{CHANGES}a").as_str()])
            .unwrap();
        assert!(read.starts_with(&b), "{read}");
        let other = store
            .run(&["ls-remote", "origin", "refs/heads/other"])
            .unwrap();
        assert!(other.starts_with(&a), "{other}");
        store
            .run(&["push", "-q", "origin", format!("HEAD:{CHANGES}b").as_str()])
            .unwrap();
        assert_eq!(
            git(&origin, &["rev-parse", format!("{CHANGES}b").as_str()]),
            b
        );
        assert!(
            git(&hosted, &["for-each-ref", BAY]).is_empty(),
            "the hosted remote took a bay ref"
        );
        store
            .run(&["push", "-q", "origin", "HEAD:refs/heads/other"])
            .unwrap();
        assert_eq!(git(&hosted, &["rev-parse", "refs/heads/other"]), b);
        assert!(
            git(&origin, &["for-each-ref", "refs/heads/"]).is_empty(),
            "the origin took a push of another branch"
        );
        let fetch_a = format!("+{CHANGES}a:refs/remotes/origin/bay-a");
        store
            .run(&["fetch", "-q", "origin", fetch_a.as_str()])
            .unwrap();
        assert_eq!(git(&client, &["rev-parse", "refs/remotes/origin/bay-a"]), b);
    }

    /// G1291: a fetch by object id takes from the origin an object the hosted remote does not hold
    /// yet, and an object neither holds fails with the hosted remote's words. Mutate
    /// `by_id_at_origin` to answer `None`: the first fetch fails.
    #[test]
    fn a_fetch_by_id_takes_from_the_origin_what_the_hosted_remote_lacks() {
        use super::{Route, set_route};
        use crate::names::CHANGES;
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        let git = |at: &std::path::Path, args: &[&str]| -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(at)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let (hosted, origin) = (root.join("hosted.git"), root.join("origin.git"));
        let (writer, reader) = (root.join("writer"), root.join("reader"));
        for bare in [&hosted, &origin] {
            git(
                root,
                &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
            );
            git(bare, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        }
        for clone in [&writer, &reader] {
            git(root, &["init", "-q", "-b", "main", clone.to_str().unwrap()]);
        }
        // GIVEN main on both, and a record the origin took and has not sent on
        git(&writer, &["commit", "-q", "--allow-empty", "-m", "a"]);
        for bare in [&hosted, &origin] {
            git(
                &writer,
                &["push", "-q", bare.to_str().unwrap(), "HEAD:refs/heads/main"],
            );
        }
        git(&writer, &["commit", "-q", "--allow-empty", "-m", "b"]);
        let record = git(&writer, &["rev-parse", "HEAD"]);
        let to = format!("HEAD:{CHANGES}a");
        git(&writer, &["push", "-q", origin.to_str().unwrap(), &to]);
        git(
            &reader,
            &["remote", "add", "origin", hosted.to_str().unwrap()],
        );
        let store = Git::new(&reader);
        let fetch = |id: &str| {
            store.run_with(
                &["fetch", "-q", "--no-tags", "--stdin", "origin"],
                &[],
                Some(format!("{id}\n").as_bytes()),
            )
        };
        set_route(
            &reader.join(".git"),
            Some(Route {
                origin: origin.to_str().unwrap().to_owned(),
                hosted: vec![hosted.to_str().unwrap().to_owned()],
                trunk: "main".to_owned(),
            }),
        );
        // WHEN the record is fetched by its id
        fetch(&record).unwrap();
        // THEN the store holds it
        assert_eq!(git(&reader, &["cat-file", "-t", &record]), "commit");
        // AND an object neither holds is refused, naming it
        git(&writer, &["commit", "-q", "--allow-empty", "-m", "c"]);
        let nowhere = git(&writer, &["rev-parse", "HEAD"]);
        let refused = fetch(&nowhere).unwrap_err().message();
        assert!(refused.contains(&nowhere), "{refused}");
        // AND a store with no origin has the hosted remote's answer alone
        let alone = root.join("alone");
        git(root, &["init", "-q", "-b", "main", alone.to_str().unwrap()]);
        git(
            &alone,
            &["remote", "add", "origin", hosted.to_str().unwrap()],
        );
        set_route(&alone.join(".git"), None);
        let refused = Git::new(&alone)
            .run_with(
                &["fetch", "-q", "--no-tags", "--stdin", "origin"],
                &[],
                Some(format!("{record}\n").as_bytes()),
            )
            .unwrap_err()
            .message();
        assert!(refused.contains(&record), "{refused}");
    }

    /// The output of `git <args>` in `at`, which has to succeed.
    fn git_at(at: &std::path::Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(at)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// G1309: a pack of the clone at `client` that is marked as promised holds each of `ids`, so
    /// Git lists no promised object to check them.
    fn assert_promised(client: &std::path::Path, ids: &[&str]) {
        let packs = client.join(".git").join("objects").join("pack");
        let promised: String = std::fs::read_dir(&packs)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "promisor"))
            .map(|mark| {
                let index = mark.with_extension("idx");
                git_at(client, &["verify-pack", "-v", index.to_str().unwrap()])
            })
            .collect();
        for id in ids {
            assert!(promised.contains(id), "{id} is not promised");
        }
    }

    /// G1097: in a partial clone routed to its origin, a fetch whose refs already hold the
    /// origin's ids is answered without Git's fetch, and one that moves or prunes a ref runs.
    /// G1149: and none of them writes `FETCH_HEAD`.
    #[test]
    fn a_routed_partial_store_answers_a_fetch_that_changes_no_ref_without_running_it() {
        use super::{Route, set_route};
        use crate::names::CHANGES;
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        let git = git_at;
        let hosted = root.join("hosted.git");
        let origin = root.join("origin.git");
        let client = root.join("client");
        for bare in [&hosted, &origin] {
            git(
                root,
                &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
            );
        }
        git(
            root,
            &["init", "-q", "-b", "main", client.to_str().unwrap()],
        );
        git(&client, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let a = git(&client, &["rev-parse", "HEAD"]);
        git(
            &client,
            &["remote", "add", "origin", hosted.to_str().unwrap()],
        );
        git(&client, &["config", "remote.origin.promisor", "true"]);
        let change = |name: &str| format!("{CHANGES}{name}");
        let push_to_origin = |name: &str| {
            let to = format!("HEAD:{}", change(name));
            git(&client, &["push", "-q", origin.to_str().unwrap(), &to]);
        };
        push_to_origin("a");
        set_route(
            &client.join(".git"),
            Some(Route {
                origin: origin.to_str().unwrap().to_owned(),
                hosted: vec![hosted.to_str().unwrap().to_owned()],
                trunk: "main".to_owned(),
            }),
        );
        let store = Git::new(&client);
        let spec = format!("+{CHANGES}*:{CHANGES}*");
        let fetch = [
            "fetch",
            "-q",
            "--no-tags",
            "--prune",
            "origin",
            spec.as_str(),
        ];
        let fetch_head = client.join(".git").join("FETCH_HEAD");
        // Whether Git's fetch ran since the last read: this thread's Git times name it.
        let ran = || {
            super::take_times(usize::MAX)
                .split(", ")
                .any(|entry| entry.starts_with("fetch "))
        };
        store.run(&fetch).unwrap();
        assert_eq!(git(&client, &["rev-parse", change("a").as_str()]), a);
        store.run(&fetch).unwrap();
        assert!(!ran(), "a fetch of refs or records the store holds ran");
        git(&client, &["commit", "-q", "--allow-empty", "-m", "b"]);
        let b = git(&client, &["rev-parse", "HEAD"]);
        push_to_origin("a");
        store.run(&fetch).unwrap();
        assert_eq!(git(&client, &["rev-parse", change("a").as_str()]), b);
        assert!(!ran(), "a record this store made was fetched");
        let tree = git(&origin, &["rev-parse", &format!("{b}^{{tree}}")]);
        let far = git(&origin, &["commit-tree", "-m", "far", "-p", &b, &tree]);
        git(&origin, &["update-ref", change("far").as_str(), &far]);
        store.run(&fetch).unwrap();
        assert_eq!(git(&client, &["rev-parse", change("far").as_str()]), far);
        assert!(ran(), "a record the store lacks was not fetched");
        assert_eq!(git(&client, &["rev-parse", change("a").as_str()]), b);
        let record = change("far");
        git(&origin, &["config", "uploadpack.allowFilter", "true"]);
        std::fs::write(origin.join("record"), "a new record").unwrap();
        let blob = git(&origin, &["hash-object", "-w", "record"]);
        let entry = format!("100644,{blob},record");
        git(&origin, &["update-index", "--add", "--cacheinfo", &entry]);
        let tree = git(&origin, &["write-tree"]);
        let new = git(&origin, &["commit-tree", "-m", "new", "-p", &far, &tree]);
        git(&origin, &["update-ref", &record, &new]);
        store.run(&fetch).unwrap();
        assert_eq!(git(&client, &["rev-parse", &record]), new);
        assert_promised(&client, &[&new, &tree, &blob]);
        git(&origin, &["update-ref", "-d", change("a").as_str()]);
        store.run(&fetch).unwrap();
        assert!(
            git(&client, &["for-each-ref", change("a").as_str()]).is_empty(),
            "a pruning fetch kept a ref whose source is gone"
        );
        git(&origin, &["update-ref", change("c").as_str(), b.as_str()]);
        store.run(&fetch).unwrap();
        assert_eq!(git(&client, &["rev-parse", change("c").as_str()]), b);
        assert!(!fetch_head.exists(), "a fetch of bay's wrote FETCH_HEAD");
    }

    /// G1308: two processes fetch into one store at once. The refs the first wrote do not stop the
    /// second from writing the others; a ref that a third value holds does.
    #[test]
    fn refs_another_process_wrote_first_do_not_stop_the_others() {
        use crate::fetch_moved::Step;
        let dir = tempfile::TempDir::new().unwrap();
        let at = dir.path();
        git_at(at, &["init", "-q", "-b", "main"]);
        let commit = |words: &str| {
            git_at(at, &["commit", "-q", "--allow-empty", "-m", words]);
            git_at(at, &["rev-parse", "HEAD"])
        };
        let (old, new) = (commit("old"), commit("new"));
        let step = |name: &str, held: Option<&String>, to: Option<&String>| Step {
            name: format!("refs/bay/q/{name}"),
            held: held.cloned(),
            to: to.cloned(),
        };
        let steps = [
            step("raced", Some(&old), Some(&new)),
            step("mine", None, Some(&new)),
            step("gone", Some(&old), None),
        ];
        git_at(at, &["update-ref", "refs/bay/q/raced", &new]);
        let store = Git::new(at);
        assert_eq!(store.write_refs(&steps), Some(()));
        assert_eq!(git_at(at, &["rev-parse", "refs/bay/q/mine"]), new);
        assert_eq!(git_at(at, &["rev-parse", "refs/bay/q/raced"]), new);
        git_at(at, &["update-ref", "-d", "refs/bay/q/mine"]);
        let other = commit("other");
        git_at(at, &["update-ref", "refs/bay/q/raced", &other]);
        assert_eq!(store.write_refs(&steps), None);
        assert_eq!(git_at(at, &["rev-parse", "refs/bay/q/raced"]), other);
        assert_eq!(git_at(at, &["for-each-ref", "refs/bay/q/mine"]), "");
    }
}

#[cfg(test)]
mod times {
    use super::{
        TIER_DIRECT, TIER_ORIGIN, TIER_ORIGIN_DOWN, process_families, process_tiers, record_tier,
        record_time, ref_families, take_step_times, take_times, tier_of,
    };
    use std::time::Duration;

    /// G669: a heartbeat's push, or a change placed meanwhile on the same thread as the heartbeat,
    /// is not counted on the line of the operation this thread runs.
    #[test]
    fn another_threads_git_calls_stay_off_this_threads_line() {
        let _ = take_times(0);
        std::thread::spawn(|| record_time(&["push"], Duration::from_secs(1)))
            .join()
            .unwrap();
        record_time(&["fetch"], Duration::from_secs(1));

        let line = take_times(6);

        assert!(line.contains("fetch"), "{line}");
        assert!(!line.contains("push"), "{line}");
    }

    /// G864: a step's network Git time is named with the step, longest first, and a step that
    /// ends gives the thread back to the step it began in. G964: its local commands as one entry.
    #[test]
    fn each_step_names_its_time_talking_to_the_remote() {
        let _ = take_step_times();
        let outer = crate::publish::Step::new("check");
        record_time(&["fetch"], Duration::from_millis(1500));
        {
            let inner = crate::publish::Step::new("batch");
            record_time(&["ls-remote"], Duration::from_millis(500));
            inner.set("probe");
            record_time(&["push"], Duration::from_millis(500));
        }
        record_time(&["push"], Duration::from_secs(2));
        outer.set("publish");
        record_time(&["push"], Duration::from_secs(3));
        record_time(&["fetch"], Duration::from_secs(1));
        record_time(&["rev-parse"], Duration::from_secs(9));
        record_time(&["cat-file"], Duration::from_millis(500));

        let steps = take_step_times();

        assert_eq!(steps["check"], "push 2.0s x1, fetch 1.5s x1", "{steps:?}");
        assert_eq!(steps["batch"], "ls-remote 0.5s x1", "{steps:?}");
        assert_eq!(steps["probe"], "push 0.5s x1", "{steps:?}");
        assert_eq!(
            steps["publish"], "local 9.5s x2, push 3.0s x1, fetch 1.0s x1",
            "{steps:?}"
        );
        assert!(take_step_times().is_empty());
    }

    /// G1157: a call with a `-c` setting before its command is named by the command, and a
    /// network one counts as network time with the ref families it names.
    #[test]
    fn a_setting_before_the_command_does_not_name_the_call() {
        let _ = take_times(0);
        let _ = take_step_times();
        let step = crate::publish::Step::new("publish");
        record_time(
            &[
                "-c",
                "fetch.negotiationAlgorithm=noop",
                "fetch",
                "--stdin",
                "origin",
            ],
            Duration::from_secs(3),
        );
        record_time(
            &["-c", "core.quotePath=false", "log", "-1"],
            Duration::from_secs(1),
        );
        drop(step);

        let line = take_times(6);
        let steps = take_step_times();

        assert_eq!(line, "fetch 3.0s x1 max 3.0s, log 1.0s x1 max 1.0s");
        assert_eq!(
            steps["publish"], "fetch 3.0s x1, local 1.0s x1",
            "{steps:?}"
        );
    }

    /// A network call is named by the ref families it reads or writes.
    #[test]
    fn a_network_call_is_named_by_the_ref_families_it_names() {
        let queue = [
            "fetch",
            "-q",
            "--no-tags",
            "--prune",
            "origin",
            "+refs/bay/queue/*:refs/bay/queue/*",
            "+refs/bay/queue-done/*:refs/bay/queue-done/*",
        ];
        assert_eq!(ref_families(&queue), "queue+queue-done");
        let publish = [
            "push",
            "--atomic",
            "git@host:org/repo.git",
            "--force-with-lease=refs/bay/lease/x:abc",
            "abc:refs/heads/dev",
            "def:refs/bay/changes/x",
            ":refs/bay/lease/x",
        ];
        assert_eq!(ref_families(&publish), "heads+changes+lease");
        assert_eq!(ref_families(&["fetch", "origin", "0123abcd"]), "other");
        let notes = [
            "ls-remote",
            "https://host/org/repo",
            "refs/notes/bay/evidence/*",
        ];
        assert_eq!(ref_families(&notes), "notes");
        assert_eq!(
            ref_families(&["fetch", "origin", "+refs/bay/*:refs/bay/*"]),
            "bay"
        );
        let four = [
            "push",
            "origin",
            "a:refs/bay/a/x",
            "b:refs/bay/b/x",
            "c:refs/bay/c/x",
            "d:refs/bay/d/x",
        ];
        assert_eq!(ref_families(&four), "a+b+c");
    }

    /// The process counts each network call under its command and families,
    /// and a local command under none.
    #[test]
    fn the_process_counts_each_network_call_by_its_families() {
        record_time(
            &[
                "fetch",
                "origin",
                "+refs/bay/g434-only/*:refs/bay/g434-only/*",
            ],
            Duration::from_millis(700),
        );
        record_time(
            &["rev-parse", "refs/bay/g434-local/x"],
            Duration::from_secs(1),
        );

        let families = process_families();

        let fetched = families
            .iter()
            .find(|(call, _, _)| call == "fetch g434-only")
            .unwrap_or_else(|| panic!("{families:?}"));
        assert!(
            fetched.1 >= Duration::from_millis(700) && fetched.2 >= 1,
            "{families:?}"
        );
        assert!(
            !families
                .iter()
                .any(|(call, _, _)| call.contains("g434-local")),
            "{families:?}"
        );
    }

    /// A network call is counted under the tier it went to: the origin that served
    /// it, an origin it never reached, or the store's own remote. A local command has no tier.
    #[test]
    fn a_network_call_is_counted_under_the_tier_it_went_to() {
        let fetch = ["fetch", "origin", "+refs/bay/queue/*:refs/bay/queue/*"];
        assert_eq!(tier_of(&fetch, true, true), Some(TIER_ORIGIN));
        assert_eq!(tier_of(&fetch, true, false), Some(TIER_ORIGIN_DOWN));
        assert_eq!(tier_of(&fetch, false, true), Some(TIER_DIRECT));
        assert_eq!(
            tier_of(&["push", "origin", "a:refs/heads/main"], false, false),
            Some(TIER_DIRECT)
        );
        assert_eq!(
            tier_of(&["ls-remote", "origin"], true, true),
            Some(TIER_ORIGIN)
        );
        assert_eq!(
            tier_of(
                &["-c", "a.b=c", "fetch", "origin", "refs/bay/x"],
                true,
                true
            ),
            Some(TIER_ORIGIN)
        );
        assert_eq!(tier_of(&["rev-parse", "HEAD"], true, true), None);
        assert_eq!(tier_of(&[], true, true), None);

        // Other tests in this process count calls too, so each tier grows by at least its own.
        let before = |tier: &str| {
            process_tiers()
                .iter()
                .find(|(named, _, _)| *named == tier)
                .map_or((Duration::ZERO, 0), |(_, spent, count)| (*spent, *count))
        };
        let (origin_ms, origin_n) = before(TIER_ORIGIN);
        let (direct_ms, direct_n) = before(TIER_DIRECT);
        record_tier(&fetch, true, true, Duration::from_millis(300));
        record_tier(&fetch, false, true, Duration::from_millis(900));
        record_tier(&["rev-parse", "HEAD"], true, true, Duration::from_secs(5));

        let (origin_after, origin_n_after) = before(TIER_ORIGIN);
        let (direct_after, direct_n_after) = before(TIER_DIRECT);
        assert!(origin_after >= origin_ms + Duration::from_millis(300));
        assert!(origin_n_after > origin_n);
        assert!(direct_after >= direct_ms + Duration::from_millis(900));
        assert!(direct_n_after > direct_n);
    }
}

#[cfg(test)]
mod tree_entries {
    use super::{tree_entry, tree_item};

    /// A raw tree of `entries` (`(mode, name, id byte)`), each id 20 bytes of its byte.
    fn tree(entries: &[(&str, &str, u8)]) -> Vec<u8> {
        let mut raw = Vec::new();
        for (mode, name, byte) in entries {
            raw.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            raw.extend_from_slice(&[*byte; 20]);
        }
        raw
    }

    #[test]
    fn an_entry_is_found_by_its_whole_name_only() {
        let raw = tree(&[
            ("100644", "a.txt", 0x0a),
            ("40000", "dir", 0x1f),
            ("100644", "z", 0x20),
        ]);
        assert_eq!(tree_entry(&raw, b"a.txt", 20), Some("0a".repeat(20)));
        assert_eq!(tree_entry(&raw, b"dir", 20), Some("1f".repeat(20)));
        assert_eq!(tree_entry(&raw, b"z", 20), Some("20".repeat(20)));
        assert_eq!(tree_entry(&raw, b"a", 20), None);
        assert_eq!(tree_entry(&raw, b"removed", 20), None);
        assert_eq!(tree_entry(&[], b"a.txt", 20), None);
        assert_eq!(tree_item(&raw, b"dir", 20), Some((true, "1f".repeat(20))));
        assert_eq!(tree_item(&raw, b"z", 20), Some((false, "20".repeat(20))));
    }

    #[test]
    fn a_cut_tree_names_nothing_past_the_cut() {
        let mut raw = tree(&[("100644", "a.txt", 0x0a), ("100644", "b.txt", 0x0b)]);
        raw.truncate(raw.len() - 1);
        assert_eq!(tree_entry(&raw, b"a.txt", 20), Some("0a".repeat(20)));
        assert_eq!(tree_entry(&raw, b"b.txt", 20), None);
    }
}

#[cfg(test)]
mod fixed_objects {
    use super::fixed_object;

    const ID: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn names_resolved_by_no_ref_are_fixed() {
        for name in [
            ID.to_owned(),
            format!("{ID}:change.json"),
            format!("{ID}^1:.bay/policy.toml"),
            format!("{ID}~3^2"),
            format!("{ID}^"),
            format!("{ID}^{{tree}}"),
            format!("{ID}~1^{{tree}}"),
        ] {
            assert!(fixed_object(&name), "{name}");
        }
        for name in [
            "refs/bay/changes/abc:change.json".to_owned(),
            "HEAD".to_owned(),
            format!("{ID}:"),
            format!("{ID}^{{tree}}x"),
            format!("{ID}@{{1}}"),
            ID[..39].to_owned(),
            format!("main:{ID}"),
        ] {
            assert!(!fixed_object(&name), "{name}");
        }
    }
}

#[cfg(test)]
mod fixed_queries {
    use super::fixed_query;

    const A: &str = "0123456789abcdef0123456789abcdef01234567";
    const B: &str = "89abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn a_query_of_fixed_objects_is_fixed_and_one_that_reads_refs_or_the_clock_is_not() {
        let range = format!("{A}..{B}");
        assert!(fixed_query(
            &["log", "--format=%H %s", "-n", "50", &range],
            None
        ));
        assert!(fixed_query(
            &["rev-list", "--first-parent", B, "--", "src/"],
            None
        ));
        assert!(fixed_query(&["merge-base", A, B], None));
        assert!(fixed_query(
            &[
                "log",
                "--format=%H%x1f%(trailers:key=Change-Id,valueonly,separator=%x2c)%x1f%(trailers:key=Revision-Id,valueonly,separator=%x2c)%x1f%(trailers:key=Registry-Id,valueonly,separator=%x2c)%x1f%cn%x1e",
                &format!("{A}..{A}"),
            ],
            None
        ));
        assert!(fixed_query(
            &["ls-tree", "-z", "--full-tree", A, "--", ".bay/config.toml"],
            None
        ));
        let stdin = format!("{A}\n^{B}\n");
        assert!(fixed_query(
            &["rev-list", "--stdin"],
            Some(stdin.as_bytes())
        ));
        for args in [
            vec!["log", "--format=%H", "main"],
            vec!["log", "--all"],
            vec!["log", "--since=1.week.ago", B],
            vec!["log", "--format=%G?", B],
            vec!["log", "--format=%d", B],
            vec!["for-each-ref"],
            vec!["log", "--decorate", B],
        ] {
            assert!(!fixed_query(&args, None), "{args:?}");
        }
        assert!(!fixed_query(
            &["rev-list", "--stdin"],
            Some(b"refs/heads/main\n")
        ));
    }

    #[test]
    fn a_batch_read_of_objects_named_for_good_is_fixed_and_one_through_a_ref_is_not() {
        let fixed = format!("{A}:ab/cdef\n{B}\n");
        for args in [
            vec!["cat-file", "--batch"],
            vec!["cat-file", "--batch-check"],
            vec!["cat-file", "--batch-check=%(objectname)"],
            vec![
                "cat-file",
                "--batch-check=%(objectname) %(objecttype) %(objectsize)",
            ],
        ] {
            assert!(fixed_query(&args, Some(fixed.as_bytes())), "{args:?}");
        }
        // A name through a ref, a format that reads more than the object, or no names at all.
        assert!(!fixed_query(
            &["cat-file", "--batch"],
            Some(b"refs/notes/bay/evidence/ci:ab/cdef\n")
        ));
        assert!(!fixed_query(
            &["cat-file", "--batch-check=%(objectname) %(deltabase)"],
            Some(fixed.as_bytes())
        ));
        assert!(!fixed_query(&["cat-file", "--batch"], None));
        assert!(!fixed_query(
            &["cat-file", "--batch", "--follow-symlinks"],
            Some(fixed.as_bytes())
        ));
    }

    #[test]
    fn a_verified_name_of_one_object_for_good_is_fixed_and_one_through_a_ref_is_not() {
        for name in [
            A.to_owned(),
            format!("{A}^1"),
            format!("{A}~15"),
            format!("{A}^{{tree}}"),
            format!("{A}:presence.json"),
        ] {
            for quiet in ["--quiet", "-q"] {
                let args = ["rev-parse", "--verify", quiet, &name];
                assert!(fixed_query(&args, None), "{args:?}");
            }
            assert!(
                fixed_query(&["rev-parse", "--verify", &name], None),
                "{name}"
            );
        }
        let walk = format!("{A}^1");
        for args in [
            vec!["rev-parse", "--verify", "-q", "refs/bay/registry^{object}"],
            vec!["rev-parse", "--verify", "-q", "HEAD"],
            vec!["rev-parse", "--verify", "-q", A, B],
            vec!["rev-parse", "--verify", "--short", A],
            vec!["rev-parse", "--verify", "-q", "--symbolic-full-name", A],
            vec!["rev-parse", "-q", &walk],
            vec!["rev-parse", &walk],
            vec!["rev-parse", "--show-toplevel"],
        ] {
            assert!(!fixed_query(&args, None), "{args:?}");
        }
        assert!(!fixed_query(
            &["rev-parse", "--verify", "-q", &walk],
            Some(b"x\n")
        ));
    }
}
