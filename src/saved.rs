//! G714 (a measurement, 2026-11-13: on a store of 6,292 change refs and a remote of 59,387 refs,
//! every `bay status` spent 1.5-2.5 s rebuilding one answer from the store, read after read, while
//! nothing in the store had moved). A status listing's answer is saved with the store's state it
//! was built from, and a listing that finds the store as it was answers it again at once.
//!
//! The state is stamped by time, not read: each directory of the ref namespaces bay reads, the
//! packed refs, the reftable's table list, `HEAD`, the receipts and the worktrees. Every writer of
//! a ref, bay or plain Git, writes a loose ref by renaming a file into its directory (which moves
//! that directory's time, and a new directory moves its parent's), rewrites the packed refs, or
//! rewrites the reftable's table list. So a listing that finds every time as it was finds every
//! ref as it was, whoever wrote it, and stats about two thousand paths to know it (no Git, no
//! directory read).
//!
//! An answer is served only while it is young ([`SAVED_MAX_S`]: what the store holds stands still,
//! but a lease, a presence and a talk's due time are judged against the clock), by the bay that
//! saved it, to the actor it was built for, in the checkout it was built in (never a view), and
//! with the sweep record it was built after. It is saved by a listing that read the store whole,
//! and by the sweep that settled the store when its read did not save one (G971); never a talk
//! accept, which happened once. One that answered stale, or whose store moved while it was built
//! (G1280), is saved for a read at `--deadline 0` alone.

use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::result::{BayResult, Freshness};

/// The oldest, in seconds, a saved answer is served.
pub const SAVED_MAX_S: u64 = 120;

/// The ref namespaces a status listing reads, under the common directory's `refs/`.
const NAMESPACES: [&str; 7] = [
    "bay", "notes", "remotes", "heads", "tags", "deploy", "sandbox",
];

/// G715 (a measurement, 2026-11-14: on a store whose agent sessions each fetch the fleet's
/// presence at a turn's start, no listing was ever served its saved answer): the presence refs
/// are not stamped. What a listing judges from them, whether a runner was seen lately, is judged
/// against the clock, and a saved answer is never older than [`SAVED_MAX_S`].
const UNSTAMPED: [&str; 2] = [crate::names::FLEET, crate::names::FLEET_EXECUTOR];

/// G1277 (seen 2026-12-22: on a box of some fifteen worktrees whose panels each read
/// as the person and as the seat, one store kept over a hundred listings, and 32 reads again in 90 s
/// built the same few): the place whose saved answer a read of `change` (or the listing) at `root`
/// takes. A listing depends on its checkout only in a view, which reads its own change; a store's
/// own checkout keeps its stamped listing apart (G714). So every other worktree of one store
/// shares one answer per actor, as every read of one named change does.
fn place(common: &Path, root: &Path, change: Option<&str>) -> PathBuf {
    let own = root.join(".git").is_dir();
    let view = || {
        crate::repo::views_dirs_of(common)
            .iter()
            .any(|views| views.canonicalize().ok().as_deref() == root.parent())
    };
    if change.is_none() && (own || view()) {
        root.to_path_buf()
    } else {
        common.to_path_buf()
    }
}

/// G778: the saved answer of a read in the checkout at `root` of the store whose common directory
/// is `common`, as `actor`, of `change` (or the listing): one file for each [`place`], so a read
/// of one change keeps an answer of its own.
fn file(common: &Path, root: &Path, actor: &str, change: Option<&str>) -> PathBuf {
    use sha2::{Digest as _, Sha256};
    let place = place(common, root, change);
    // G1372: a look at an actor reads the same whoever looks, so its readers share one answer.
    let shared = change.is_some_and(|change| change.starts_with(ACTOR_KEY));
    let actor = if shared { "" } else { actor };
    let mut hash = Sha256::new();
    for part in [
        place.to_string_lossy().as_ref(),
        actor,
        change.unwrap_or(""),
    ] {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    let digest = hash.finalize();
    let name = crate::agent_settings::hex(&digest[..12]);
    common
        .join("bay")
        .join("status-answers")
        .join(format!("{name}.json"))
}

/// What [`actor_key`] begins with: no change id does.
const ACTOR_KEY: &str = "--actor=";

/// G1372: what a look at `actor` (`bay status --actor`) is saved under, where a read of one change
/// gives its id: the argument that asks for it, so its read again ([`refresh`]) is the same look.
#[must_use]
pub fn actor_key(actor: &str) -> String {
    format!("{ACTOR_KEY}{actor}")
}

/// Whether `key` is a look at an actor ([`actor_key`]), not a change.
#[must_use]
pub fn is_actor_key(key: &str) -> bool {
    key.starts_with(ACTOR_KEY)
}

/// G778: the checkout of `dir` and its store's common directory, found with no Git: a store's own
/// checkout, or a linked worktree or view, whose `.git` file leads to its common directory.
#[must_use]
pub fn checkout(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let dir = dir.canonicalize().ok()?;
    let root = dir.ancestors().find(|root| root.join(".git").exists())?;
    let git = root.join(".git");
    if git.is_dir() {
        return Some((root.to_path_buf(), git));
    }
    let link = std::fs::read_to_string(&git).ok()?;
    let own = root.join(link.trim().strip_prefix("gitdir:")?.trim());
    let common = std::fs::read_to_string(own.join("commondir")).ok()?;
    Some((
        root.to_path_buf(),
        own.join(common.trim()).canonicalize().ok()?,
    ))
}

/// The checkout of `dir` and its Git directory, when the checkout is a store's own (its `.git`
/// a directory, not a view's or a linked worktree's file), found with no Git.
#[must_use]
pub fn own_checkout(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let dir = dir.canonicalize().ok()?;
    let root = dir.ancestors().find(|root| root.join(".git").exists())?;
    let git = root.join(".git");
    git.is_dir().then(|| (root.to_path_buf(), git))
}

/// A path's time in nanoseconds since the epoch, and its size for a file; `null` when absent.
fn mark(path: &Path) -> Value {
    std::fs::metadata(path).map_or(Value::Null, |meta| {
        let nanos = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |time| time.as_nanos());
        let size = if meta.is_dir() { 0 } else { meta.len() };
        json!(format!("{nanos}/{size}"))
    })
}

/// The paths whose times stamp the store at `common`: every directory of [`NAMESPACES`] and of
/// the receipts, read now, and the files that hold refs outside them.
fn paths(common: &Path) -> Vec<String> {
    let mut paths: Vec<String> = [
        "packed-refs",
        "reftable/tables.list",
        "HEAD",
        "worktrees",
        "refs",
    ]
    .iter()
    .map(|path| (*path).to_owned())
    .collect();
    let mut pending: Vec<String> = NAMESPACES
        .iter()
        .map(|space| format!("refs/{space}"))
        .chain(std::iter::once("bay/receipts".to_owned()))
        .collect();
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(common.join(&dir)) else {
            // An absent namespace is stamped absent: its making moves `refs`.
            paths.push(dir);
            continue;
        };
        for entry in entries.flatten() {
            let path = format!("{dir}/{}", entry.file_name().to_string_lossy());
            let presence = UNSTAMPED
                .iter()
                .any(|space| space.strip_suffix('/') == Some(&*path));
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) && !presence {
                pending.push(path);
            }
        }
        paths.push(dir);
    }
    paths.sort();
    paths
}

/// The stamp of `paths` in the store at `common`.
fn stamp(common: &Path, paths: &[String]) -> Vec<Value> {
    paths
        .iter()
        .map(|path| {
            if PRESENCE_PARENT.strip_suffix('/') == Some(path.as_str()) {
                held(&common.join(path))
            } else {
                mark(&common.join(path))
            }
        })
        .collect()
}

/// The directory that holds the presence refs ([`UNSTAMPED`]).
const PRESENCE_PARENT: &str = crate::names::BAY;

/// G715: the directory `dir` stamped by what it holds, not by its own time: each entry's name, and
/// each file's mark, but for the presence directories, which a presence fetch prunes away and
/// makes again ([`UNSTAMPED`]).
fn held(dir: &Path) -> Value {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Value::Null;
    };
    let mut rows: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = format!("{PRESENCE_PARENT}{name}/");
            if UNSTAMPED.contains(&path.as_str()) {
                return None;
            }
            Some(if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                name
            } else {
                format!("{name} {}", mark(&entry.path()))
            })
        })
        .collect();
    rows.sort();
    json!(rows)
}

/// G778b: the ref stores whose folders a quick stamp walks, under the common directory, two
/// levels deep: a loose ref is written by a rename into its own folder, which moves that folder's
/// time, so a ref of `refs/bay/talk/<actor>/<id>` moves `refs/bay/talk/<actor>`.
const QUICK_ROOTS: [&str; 5] = [
    "refs/bay",
    "refs/notes",
    "refs/remotes",
    "refs/heads",
    "refs/tags",
];

/// G778b: the quick stamp of the store at `common` and of the views at `views`: the files every
/// ref writer rewrites (`packed-refs`, the reftable's table list, `HEAD`), the ref folders of
/// [`QUICK_ROOTS`] two levels deep but the presence ones ([`UNSTAMPED`]), and each view's own stamp
/// (`crate::view::stamp`: its index, its `HEAD` and its root). A few hundred `stat`s: the cost of
/// knowing a saved answer still stands, where [`stamp`] walks every ref folder for seconds.
fn quick(common: &Path, views: &[String]) -> Value {
    let mut marks: Vec<Value> = ["packed-refs", "reftable/tables.list", "HEAD", "refs"]
        .iter()
        .map(|path| json!([path, mark(&common.join(path))]))
        .collect();
    for root in QUICK_ROOTS {
        let mut dirs = vec![(root.to_owned(), 0)];
        while let Some((dir, depth)) = dirs.pop() {
            marks.push(json!([dir, mark(&common.join(&dir))]));
            if depth == 2 {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(common.join(&dir)) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = format!("{dir}/{}", entry.file_name().to_string_lossy());
                let presence = UNSTAMPED
                    .iter()
                    .any(|space| space.strip_suffix('/') == Some(path.as_str()));
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) && !presence {
                    dirs.push((path, depth + 1));
                }
            }
        }
    }
    marks.sort_by_key(ToString::to_string);
    for view in views {
        marks.push(json!([view, crate::view::stamp(Path::new(view))]));
    }
    Value::from(marks)
}

/// G778b: the views a saved `detail` names, whose own files its answer judged.
fn views_of(detail: &Value) -> Vec<String> {
    let mut views: Vec<String> = detail["changes"]
        .as_array()
        .map(|changes| {
            changes
                .iter()
                .filter_map(|row| row["view"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    views.sort();
    views.dedup();
    views
}

/// The sweep record's time, which a saved answer was built after.
fn swept_at(common: &Path) -> Option<String> {
    crate::sweep::last(common).map(|(at, _)| at)
}

/// The actor a read is made as: its name alone, with no look for its session.
fn actor() -> String {
    crate::change::actor_name()
}

/// What a listing's answer is built from, stamped before it is built: saved by [`Before::save`]
/// for the reads that wait only when the store is as it was after the answer is built.
pub struct Before {
    root: PathBuf,
    common: PathBuf,
    change: Option<String>,
    paths: Vec<String>,
    stamp: Vec<Value>,
    swept_at: Option<String>,
    /// G778b: the quick stamp of the store's refs before the answer was built.
    quick: Value,
    /// G1237: when the answer began to be built, so its save names what the build took.
    began: Instant,
}

impl Before {
    /// The store of `dir` before an answer of `change` (or the listing) is built in it. A read
    /// that waits for nothing (`stamped` false) is saved for the next such read alone and stamps
    /// nothing: the stamp walks every ref directory, seconds on a store of thousands of changes.
    #[must_use]
    pub fn of(dir: &Path, change: Option<&str>, stamped: bool) -> Option<Self> {
        if off() {
            return None;
        }
        let began = Instant::now();
        let (root, common) = checkout(dir)?;
        let paths = if stamped { paths(&common) } else { Vec::new() };
        let stamp = stamp(&common, &paths);
        Some(Self {
            began,
            root,
            quick: quick(&common, &[]),
            swept_at: swept_at(&common),
            common,
            change: change.map(str::to_owned),
            paths,
            stamp,
        })
    }

    /// Saves `result`, a listing of the store. A talk accept is never saved: it happened once. A
    /// `stale` answer, one read from the store with no sweep, is saved for `--deadline 0` reads
    /// alone (G778): a read that waits never serves it ([`answer`]). So is one whose store moved
    /// while it was built (G1280: such an answer was dropped, so on a store that moves all the
    /// time each background read again was built for nothing, and its reader kept the old one).
    pub fn save(self, result: &BayResult, stale: bool) {
        if result.decision != crate::result::Decision::Ok {
            return;
        }
        let stale = stale
            || stamp(&self.common, &self.paths) != self.stamp
            || swept_at(&self.common) != self.swept_at;
        let Some(mut detail) = result.detail.clone() else {
            return;
        };
        if let Some(detail) = detail.as_object_mut() {
            detail.remove("talk_accept");
        }
        // G778b: a quick stamp only when no ref moved while the answer was built; the views it
        // names are stamped now, after it judged them.
        let views = views_of(&detail);
        let quick_now = quick(&self.common, &[]);
        let current = (quick_now == self.quick).then(|| quick(&self.common, &views));
        let saved = json!({
            "bay": crate::version::BAY,
            "root": place(&self.common, &self.root, self.change.as_deref()),
            "actor": actor(),
            "swept_at": self.swept_at,
            "saved": crate::live::unix_now(),
            "paths": self.paths,
            "stamp": self.stamp,
            "change": result.change,
            "stale": stale,
            "took_ms": u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX),
            "quick": current,
            "views": views,
            "freshness": result.freshness.as_ref().map(|fresh| json!({
                "trunk": fresh.trunk,
                "fetched_at": fresh.fetched_at,
            })),
            "detail": detail,
        });
        let path = file(&self.common, &self.root, &actor(), self.change.as_deref());
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
            remove_unread(parent);
        }
        replace(&path, &saved.to_string());
    }
}

/// G1281: after how many seconds an answer no read has had built again is removed: a week. A read
/// of an answer that old has it read again behind it, which saves it anew.
const UNREAD_S: u64 = 7 * 24 * 3600;

/// G1281: after how many seconds a partial answer, or the lock of a read again, is one its
/// process left: a live one is there for seconds, and a lock is taken over at [`REFRESH_HELD_S`].
const LEFT_S: u64 = 3600;

/// G1281 (a measurement, 2026-12-22: two stores kept 9,709 answers in 161 MB, 85 % of them
/// saved over a week ago, for changes merged since and worktrees that are gone, with 84 partial
/// ones beside them; nothing ever removed one): removes the answers in `dir` that no read has had
/// built again for [`UNREAD_S`], and what a stopped process left there [`LEFT_S`] ago. Best effort.
fn remove_unread(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let keep_s = match path.extension().and_then(|ext| ext.to_str()) {
            Some("json") => UNREAD_S,
            Some("tmp" | "refresh") => LEFT_S,
            _ => continue,
        };
        let age = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.elapsed().ok());
        if age.is_some_and(|age| age.as_secs() >= keep_s) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Writes `text` at `path` whole, through a file of this process beside it. Best effort.
fn replace(path: &Path, text: &str) {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = crate::durable::rename(&tmp, path);
    }
}

/// In a test build, `BAY_TEST_SAVED=off` saves no answer and serves none: every listing reads the
/// store whole, for a test of what that read does.
fn off() -> bool {
    crate::version::TEST_HOOKS && std::env::var("BAY_TEST_SAVED").is_ok_and(|value| value == "off")
}

/// The saved answer of a listing at `dir`, when the store is as it was built from: its age in
/// `detail.saved_s`, and how old its view of the remote is now in `detail.stale_s`.
#[must_use]
pub fn answer(dir: &Path) -> Option<BayResult> {
    if off() {
        return None;
    }
    let (root, common) = own_checkout(dir)?;
    let (saved, age) = read(&common, &root, None)?;
    if saved["stale"] == true || !fresh(&common, &saved, age) {
        return None;
    }
    let now = crate::live::unix_now();
    let mut detail = saved["detail"].clone();
    detail["saved_s"] = json!(age);
    if let Some((_, unix)) = crate::sweep::last(&common)
        && detail.get("stale_s").is_some_and(|stale| !stale.is_null())
    {
        detail["stale_s"] = json!(now.saturating_sub(unix));
    }
    let mut result = BayResult::ok(detail);
    if let Some(change) = saved["change"].as_str() {
        result = result.with_change(change.to_owned());
    }
    result.freshness = saved["freshness"].as_object().and_then(|fresh| {
        Some(Freshness {
            trunk: fresh.get("trunk")?.as_str()?.to_owned(),
            fetched_at: fresh.get("fetched_at")?.as_str()?.to_owned(),
        })
    });
    Some(result)
}

/// The answer saved for `change` (or the listing) in the checkout at `root`, as this actor, by
/// this bay, and its age in seconds.
fn read(common: &Path, root: &Path, change: Option<&str>) -> Option<(Value, u64)> {
    let text = std::fs::read_to_string(file(common, root, &actor(), change)).ok()?;
    let saved: Value = serde_json::from_str(&text).ok()?;
    let age = crate::live::unix_now().checked_sub(saved["saved"].as_u64()?)?;
    (saved["bay"] == crate::version::BAY && saved["root"] == json!(place(common, root, change)))
        .then_some((saved, age))
}

/// Whether `saved`, `age` seconds old, stands for the store at `common` as it is now: young, after
/// the same sweep, and every stamped path as it was.
fn fresh(common: &Path, saved: &Value, age: u64) -> bool {
    let Ok(paths) = serde_json::from_value::<Vec<String>>(saved["paths"].clone()) else {
        return false;
    };
    age <= SAVED_MAX_S
        && saved["swept_at"] == json!(swept_at(common))
        && saved["stamp"] == json!(stamp(common, &paths))
}

/// G778 (seen 2026-11-17: a panel that shows bay was still very long to load; a seat's
/// `bay status --deadline 0` took 8-11 s and a read of one change 4.5 s alone and 77 s beside
/// the panel's other reads, each built again from the store because no saved answer served a
/// linked worktree, a named change, or a store that had moved): the answer this machine last
/// saved for a read of `change` at `dir` as this actor, whatever moved since, with its age in
/// `detail.age_s` and `detail.from_store` true, and whether it is old enough to be read again in
/// the background ([`read_again_after_s`]). `None` when none was saved.
#[must_use]
pub fn from_store(dir: &Path, change: Option<&str>) -> Option<(BayResult, bool)> {
    if off() {
        return None;
    }
    let (root, common) = checkout(dir)?;
    let (mut saved, age) = read(&common, &root, change)?;
    // G778b: an answer whose refs and views stand as they were is the answer now, while it is
    // younger than what the clock judges in it allows ([`SAVED_MAX_S`]): served as current, with
    // no read again.
    // A sweep that brought nothing moves no ref, only its own record: what it brought, it wrote
    // as refs, which the stamp sees.
    let current = age <= SAVED_MAX_S
        && !saved["quick"].is_null()
        && serde_json::from_value::<Vec<String>>(saved["views"].clone())
            .is_ok_and(|views| saved["quick"] == quick(&common, &views));
    let stands = current || age < read_again_after_s(&saved);
    let mut detail = saved["detail"].take();
    detail["from_store"] = json!(true);
    detail["current"] = json!(current);
    detail["age_s"] = json!(age);
    detail["saved_s"] = json!(age);
    if let Some((_, unix)) = crate::sweep::last(&common)
        && detail.get("stale_s").is_some_and(|stale| !stale.is_null())
    {
        detail["stale_s"] = json!(crate::live::unix_now().saturating_sub(unix));
    }
    let mut result = BayResult::ok(detail);
    if let Some(change) = saved["change"].as_str() {
        result = result.with_change(change.to_owned());
    }
    result.freshness = saved["freshness"].as_object().and_then(|fresh| {
        Some(Freshness {
            trunk: fresh.get("trunk")?.as_str()?.to_owned(),
            fetched_at: fresh.get("fetched_at")?.as_str()?.to_owned(),
        })
    });
    Some((result, !stands))
}

/// How old, in seconds, a saved answer served at once may be before it is read again in the
/// background for the next read: judged by age alone, since stamping the store costs seconds.
const REFRESH_AFTER_S: u64 = 5;

/// G1237 (a measurement, 2026-12-17: on a box whose panels read some 40 saved answers every 4 s,
/// the reads again behind them used 422 CPU-minutes in 24 h; each took 3-11 s, and the next began
/// 5 s after one saved): an answer is read again no sooner than this many times what its last
/// build took, so the reads again of one answer use at most a fifth of a CPU.
const READ_AGAIN_COST_TIMES: u64 = 4;

/// How old, in seconds, the answer `saved` may be before it is read again: [`REFRESH_AFTER_S`],
/// or [`READ_AGAIN_COST_TIMES`] times what its build took when that is longer (G1237); in a test build
/// `BAY_TEST_REFRESH_AFTER_S` when set.
fn read_again_after_s(saved: &Value) -> u64 {
    if let Some(test) = std::env::var("BAY_TEST_REFRESH_AFTER_S")
        .ok()
        .filter(|_| crate::version::TEST_HOOKS)
        .and_then(|text| text.parse().ok())
    {
        return test;
    }
    let took_ms = saved["took_ms"].as_u64().unwrap_or(0);
    REFRESH_AFTER_S.max(took_ms.saturating_mul(READ_AGAIN_COST_TIMES) / 1000)
}

/// How long one background read again of a saved answer holds its lock before a later read may
/// take it over as dead, and so how long it waits for the sweep it starts (G1246).
pub const REFRESH_HELD_S: u64 = 120;

/// In the process that reads a saved answer again for the next read, `BAY_SAVED_REFRESH` is set:
/// it reads as a read that waits does, waiting for the sweep it starts as long as it holds its lock
/// (G1246), and saves the answer, serving none.
pub const REFRESH_ENV: &str = "BAY_SAVED_REFRESH";

/// Whether this process reads a saved answer again ([`REFRESH_ENV`]).
#[must_use]
pub fn refreshing() -> bool {
    std::env::var_os(REFRESH_ENV).is_some()
}

/// How long a background read again waits for the ones before it ([`turn`]): less than a lock is
/// held ([`REFRESH_HELD_S`]), so no later read takes the lock of one that waits.
const TURN_WAIT_S: u64 = 60;

/// A background read again's turn in its store ([`turn`]), over when this is dropped or its process
/// ends.
pub struct Turn {
    _held: Option<std::fs::File>,
}

/// G1349 (seen 2026-12-27: twelve seats' panels read one store on a loaded machine, and twelve
/// reads again, one for each actor, did the same work side by side for up to 13 minutes): the turn
/// of the background read again of `change` at `dir`, one at a time in a store whatever answer it
/// builds. It waits [`TURN_WAIT_S`] at most; `None` when the ones before it take longer, and the next
/// read of that answer starts another. A read that is no read again waits for none; a store whose turn cannot be locked has no turns to wait for.
#[must_use]
pub fn turn(dir: &Path, change: Option<&str>) -> Option<Turn> {
    if !refreshing() {
        return Some(Turn { _held: None });
    }
    let Some((root, common)) = checkout(dir) else {
        return Some(Turn { _held: None });
    };
    let lock = refresh_lock(&common, &root, change);
    let Some(file) = lock.parent().and_then(|parent| {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(parent.join("turn"))
            .ok()
    }) else {
        return Some(Turn { _held: None });
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(TURN_WAIT_S);
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::Error(_)) => return Some(Turn { _held: None }),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() >= until => {
                return None;
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
    // The lock of this answer is held from now, not from when the wait began.
    let _ = std::fs::write(&lock, std::process::id().to_string());
    Some(Turn { _held: Some(file) })
}

/// The lock of the background read again of the answer of `change` at `root`: its process id.
fn refresh_lock(common: &Path, root: &Path, change: Option<&str>) -> PathBuf {
    file(common, root, &actor(), change).with_extension("refresh")
}

/// G778: has the answer of a read of `change` at `dir` built again from the store and saved, by a
/// `bay status` of its own at low priority that outlives this one: one at a time for one answer,
/// under a lock the read again drops when it ends ([`refreshed`]). G1349: answers the process that
/// reads it again, this one's or the one before it that has not ended. Best effort.
#[must_use]
pub fn refresh(dir: &Path, change: Option<&str>) -> Option<u32> {
    let (root, common) = checkout(dir)?;
    let lock = refresh_lock(&common, &root, change);
    if let Ok(held) = std::fs::metadata(&lock) {
        let since = held.modified().ok().and_then(|time| time.elapsed().ok());
        if since.is_some_and(|elapsed| elapsed.as_secs() < REFRESH_HELD_S) {
            return refresher(&lock);
        }
        let _ = std::fs::remove_file(&lock);
    }
    if let Some(parent) = lock.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // G1277: readers in several worktrees share one answer, so of those that find no lock at once
    // one alone takes it.
    let taken = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock);
    if taken.is_err() {
        return refresher(&lock);
    }
    let bay = crate::update::own_binary()?;
    // Below the reads people wait for, as the store's own compaction runs (G762).
    let mut cmd = if cfg!(unix) {
        let mut nice = std::process::Command::new("nice");
        nice.args(["-n", "10"]).arg(bay);
        nice
    } else {
        std::process::Command::new(bay)
    };
    cmd.arg("status");
    if let Some(change) = change {
        cmd.arg(change);
    }
    cmd.args(["--json", "--deadline", "0"])
        .current_dir(&root)
        .env(REFRESH_ENV, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::platform::detach(&mut cmd);
    let Ok(child) = cmd.spawn() else {
        let _ = std::fs::remove_file(&lock);
        return None;
    };
    let pid = child.id();
    // Only while the lock stands: a read again that has ended has dropped it.
    if let Ok(mut held) = std::fs::OpenOptions::new().write(true).open(&lock) {
        use std::io::Write as _;
        let _ = held.write_all(pid.to_string().as_bytes());
    }
    crate::platform::reap(child);
    Some(pid)
}

/// The process that holds `lock`; `None` in the moment before its start is written there.
fn refresher(lock: &Path) -> Option<u32> {
    std::fs::read_to_string(lock).ok()?.trim().parse().ok()
}

/// The end of a background read again ([`refresh`]): its lock goes, so the next read that finds
/// the store moved may start another.
pub fn refreshed(dir: &Path, change: Option<&str>) {
    if !refreshing() {
        return;
    }
    if let Some((root, common)) = checkout(dir) {
        let _ = std::fs::remove_file(refresh_lock(&common, &root, change));
    }
}

#[cfg(test)]
mod tests {
    use super::read_again_after_s;
    use serde_json::json;

    #[test]
    fn an_answer_is_read_again_no_sooner_than_four_times_its_build() {
        assert_eq!(read_again_after_s(&json!({})), 5);
        assert_eq!(read_again_after_s(&json!({"took_ms": 900})), 5);
        assert_eq!(read_again_after_s(&json!({"took_ms": 3000})), 12);
        assert_eq!(read_again_after_s(&json!({"took_ms": 11_000})), 44);
    }
}
