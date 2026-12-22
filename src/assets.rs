//! Large files outside Git (BACKLOG 49 phase 1, owner ruling 2026-10-21): `[plugin.assets]`.
//!
//! With `[plugin.assets] command` and `over_limit = "offload"` in `.bay/config.toml`, a new file
//! over the policy's `[limits] max_file_mib` never enters Git: `bay save` in the main checkout,
//! and `bay merge` and every checkpoint of a view, hand it to the assets plugin and write one line
//! for it in the manifest, `.bay-assets` at the repository's root, so the change carries the
//! file's identity and not its bytes. A file Git already tracks is never offloaded, and without
//! `over_limit = "offload"` a file over the limit is refused `CHANGE_TOO_LARGE`, as before.
//!
//! The manifest holds one line per file, sorted by path: `sha256:<64 hex> <size in bytes>
//! <path>`. The identity is the SHA-256 of the file's raw bytes, so what merges names exactly
//! the bytes that were saved, a revert of the line is an undo, and one file saved twice is
//! stored once.
//!
//! The plugin is a program path relative to the work tree, then its arguments (`crate::run`),
//! run with only `PATH` and `HOME` of bay's environment, within `[plugin.assets] timeout_s`
//! ([`DEFAULT_TIMEOUT_S`] unless set):
//! - `<command> put <file>` stores the file's bytes and prints their identity, `sha256:<hex>`,
//!   on stdout, exit 0. Storing bytes it already holds is not an error.
//! - `<command> get <identity> <file>` writes exactly those bytes to `<file>`, exit 0; an
//!   identity it does not hold exits non-zero.
//!
//! bay hashes every file itself: a `put` that prints another identity, or a `get` whose bytes
//! hash to another one, is refused, never trusted. A `put` that fails refuses the save before
//! anything is made (unknown is never a pass). The saved file stays in the work tree, and the
//! clone's own `info/exclude` names it, so Git leaves it alone there.
//!
//! New bytes at a path the manifest already names (BACKLOG 295) are an edit no `git status`
//! lists, since Git neither tracks the file nor shows it. The same saves and freezes put them
//! and replace the path's line ([`moved_in`]). A per-folder record of what bay last saw
//! (`known`) keeps that to a hash of the files whose stat moved. A pinned file that a view held
//! and no longer holds is a delete, as Git lists none: the view's freeze drops its line
//! ([`deleted_in`]). A main checkout gets a file it lacks back instead, so freeing disk there
//! deletes nothing.
//!
//! The bytes come back wherever the tree is used (phase 2): a view gets each manifest file its
//! declared paths cover when it is made; the main checkout gets the ones it lacks at `bay
//! install` and when `bay save` moves it to a merge; a check gets the ones it sees, read-only,
//! with the plugin's program taken from the candidate's base. Each is hashed before it is used:
//! a `get` whose bytes are not the manifest's is refused, and a check whose files cannot all be
//! fetched is an `infra_failure`, never a pass. A file already there with the manifest's size is
//! kept as it is. A box keeps the bytes its `get`s brought back for a day, under their hash, and
//! takes them from disk for its next trees (G912, `Cache`).

use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use crate::git::Git;
use crate::repo::Repo;

use sha2::{Digest, Sha256};

mod known;
pub mod store;

/// The manifest, at the repository's root.
pub const MANIFEST: &str = ".bay-assets";

/// How long one plugin call may take when `[plugin.assets] timeout_s` is not set.
pub const DEFAULT_TIMEOUT_S: u64 = 300;

/// `[assets]` in `.bay/policy.toml` (BACKLOG 49, owner ruling 2026-10-24): per-path retention.
/// `keep = [{ paths = "renders/", days = 30 }]` says the store may purge the bytes of a file
/// under `paths` once `days` have passed since it was saved (the address stays, so history and
/// its signatures stay whole). bay validates the line; the store reads it from main's policy and
/// applies it. bay never purges.
///
/// `hold = ["matters/acme/"]` (BACKLOG 62, owner ruling 2026-10-24) is a retention rule that
/// refuses a purge: a file ever saved under a held path is never purged while the hold stands,
/// whatever `keep` says. Bytes are stored by content, so one identity may sit under several
/// paths, and a file deleted or renamed since stays held: any manifest line in main's history
/// counts ([`held`]). The store asks `bay assets held <id>` before it purges.
#[derive(Clone, Debug, Default, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AssetsPolicy {
    #[serde(default)]
    pub keep: Vec<Keep>,
    #[serde(default)]
    pub hold: Vec<String>,
}

/// One retention line.
#[derive(Clone, Debug, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Keep {
    /// A glob of the paths it covers (`crate::policy::glob_matches`).
    pub paths: String,
    /// How long the store keeps their bytes, in days.
    pub days: u64,
}

impl AssetsPolicy {
    /// A validity rule of the policy (`POLICY_INVALID`): each line names paths and at least a day.
    ///
    /// # Errors
    ///
    /// Why the table is invalid.
    pub fn validate(&self) -> Result<(), String> {
        if self.hold.iter().any(|glob| glob.trim().is_empty()) {
            return Err("[assets] hold has an empty glob".to_owned());
        }
        for keep in &self.keep {
            if keep.paths.trim().is_empty() {
                return Err("[assets] keep has a line with no paths".to_owned());
            }
            if keep.days == 0 {
                return Err(format!(
                    "[assets] keep for {} says 0 days: a store keeps bytes at least a day",
                    keep.paths
                ));
            }
        }
        Ok(())
    }
}

/// One manifest line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// `sha256:<64 lower-case hex>`.
    pub id: String,
    pub size: u64,
    pub path: String,
}

impl Entry {
    fn line(&self) -> String {
        format!("{} {} {}", self.id, self.size, self.path)
    }
}

/// Why an object is held: the hold glob of main's policy, and the newest commit of main's
/// history whose manifest line names the object under a path it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub hold: String,
    pub path: String,
    pub commit: String,
}

/// Whether the object `id` is held at `main` (BACKLOG 62): the policy at `main` holds a path
/// that any manifest line of `main`'s history ever named `id` under. An invalid policy still
/// holds what its text names (`crate::policy::assets_at`): a typo never lifts a hold.
///
/// # Errors
///
/// A git fault: unknown is never "not held".
pub fn held(git: &Git, main: &str, id: &str) -> Result<Option<Held>, String> {
    let policy = crate::policy::assets_at(git, main)?;
    if policy.hold.is_empty() {
        return Ok(None);
    }
    let log = git
        .run(&[
            "log",
            "--format=commit %H",
            "-p",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            "--unified=0",
            main,
            "--",
            MANIFEST,
        ])
        .map_err(|error| error.message())?;
    let mut commit = "";
    for line in log.lines() {
        if let Some(at) = line.strip_prefix("commit ") {
            commit = at;
            continue;
        }
        let Some(added) = line.strip_prefix('+').filter(|_| !line.starts_with("+++")) else {
            continue;
        };
        let Ok(entries) = parse(added) else {
            continue;
        };
        for entry in entries.into_iter().filter(|entry| entry.id == id) {
            if let Some(hold) = policy
                .hold
                .iter()
                .find(|glob| crate::policy::glob_matches(glob, &entry.path))
            {
                return Ok(Some(Held {
                    hold: hold.clone(),
                    path: entry.path,
                    commit: commit.to_owned(),
                }));
            }
        }
    }
    Ok(None)
}

/// `bay assets held <id>`: whether a store may purge the object `id`, judged at main. In a bare
/// repository (a `bay host`, or a gateway's cache) main is its own served branch; in a clone,
/// main is fetched first, and a fetch that fails answers nothing, never "not held".
#[must_use]
pub fn held_answer(dir: &Path, id: &str) -> crate::result::BayResult {
    use crate::result::BayResult;
    if !is_id(id) {
        return BayResult::failed(format!("{id} is not an object identity (sha256:<64 hex>)"));
    }
    let probe = Git::new(dir);
    let bare = probe
        .run(&["rev-parse", "--is-bare-repository"])
        .is_ok_and(|out| out.trim() == "true");
    let answer = if bare {
        let main = format!("refs/heads/{}", crate::host::served_branch(&probe));
        held(&probe, &main, id)
    } else {
        let repo = match Repo::open(dir) {
            Ok(repo) => repo,
            Err(why) => return BayResult::failed(why),
        };
        if let Err(error) = repo.fetch_trunk() {
            return BayResult::failed(format!(
                "main could not be fetched, so whether {id} is held is unknown: {}",
                error.message()
            ));
        }
        held(&repo.git, &repo.trunk_tracking_ref(), id)
    };
    match answer {
        Ok(Some(held)) => BayResult::ok(serde_json::json!({
            "id": id,
            "held": true,
            "hold": held.hold,
            "path": held.path,
            "commit": held.commit,
        })),
        Ok(None) => BayResult::ok(serde_json::json!({"id": id, "held": false})),
        Err(why) => BayResult::failed(format!("whether {id} is held is unknown: {why}")),
    }
}

/// The entries of manifest `text`, in its order.
///
/// # Errors
///
/// A line that is not `sha256:<hex> <size> <path>`.
pub fn parse(text: &str) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let mut words = line.splitn(3, ' ');
        let (Some(id), Some(size), Some(path)) = (words.next(), words.next(), words.next()) else {
            return Err(format!(
                "{MANIFEST} line {} is not `sha256:<hex> <size> <path>`",
                number + 1
            ));
        };
        if !is_id(id) {
            return Err(format!(
                "{MANIFEST} line {}: {id} is no sha256:<hex> identity",
                number + 1
            ));
        }
        let size = size
            .parse()
            .map_err(|_| format!("{MANIFEST} line {}: {size} is no size in bytes", number + 1))?;
        entries.push(Entry {
            id: id.to_owned(),
            size,
            path: path.to_owned(),
        });
    }
    Ok(entries)
}

/// `entries` as the manifest's text: one line each, sorted by path.
#[must_use]
pub fn text(entries: &[Entry]) -> String {
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    sorted.iter().fold(String::new(), |mut text, entry| {
        let _ = writeln!(text, "{}", entry.line());
        text
    })
}

/// The three-way merge of manifest texts, path by path: a path both sides left as `base` had
/// it stays, one side's change is taken, both sides' same change once; `None` when one path
/// was changed differently on the two sides, or a text does not parse.
#[must_use]
pub fn merge3(base: &str, ours: &str, theirs: &str) -> Option<String> {
    let read = |text: &str| -> Option<std::collections::BTreeMap<String, Entry>> {
        Some(
            parse(text)
                .ok()?
                .into_iter()
                .map(|entry| (entry.path.clone(), entry))
                .collect(),
        )
    };
    let (base, ours, theirs) = (read(base)?, read(ours)?, read(theirs)?);
    let mut paths: Vec<&String> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .collect();
    paths.sort();
    paths.dedup();
    let mut merged = Vec::new();
    for path in paths {
        let (b, o, t) = (base.get(path), ours.get(path), theirs.get(path));
        let kept = if o == t || t == b {
            o
        } else if o == b {
            t
        } else {
            return None;
        };
        merged.extend(kept.cloned());
    }
    Some(text(&merged))
}

/// Whether `id` is `sha256:` and 64 lower-case hex digits.
#[must_use]
pub fn is_id(id: &str) -> bool {
    id.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// The identity of the bytes of `file`.
///
/// # Errors
///
/// The file cannot be read.
pub fn identity(file: &Path) -> Result<String, String> {
    use std::io::Read as _;
    let unreadable = |error: std::io::Error| format!("{} cannot be read: {error}", file.display());
    let mut hasher = Sha256::new();
    let mut reader = std::fs::File::open(file).map_err(unreadable)?;
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = reader.read(&mut buffer).map_err(unreadable)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!(
        "sha256:{}",
        crate::agent_settings::hex(&hasher.finalize())
    ))
}

/// The assets plugin, ready to run from a work tree.
pub struct Plugin<'a> {
    pub work_root: &'a Path,
    pub command: &'a str,
    pub timeout: Duration,
    /// With no `command`, the remote's own store (66 E): its URL, which `bay store` serves.
    pub store: Option<String>,
}

impl Plugin<'_> {
    /// Runs `<command> <args>`: its exit code, its stdout (trimmed) and its stderr's first line.
    fn exec(&self, args: &[&std::ffi::OsStr]) -> Result<(i32, String, String), String> {
        let mut cmd = if self.command.trim().is_empty() {
            // The remote's own store: bay itself, with its environment (its ssh agent and Git's
            // settings reach the remote as a push does).
            let url = self.store.as_deref().ok_or(
                "[plugin.assets] names no command, and the remote has no URL to keep a store at",
            )?;
            let exe = crate::update::own_binary().ok_or("cannot find the running bay")?;
            let mut cmd = std::process::Command::new(exe);
            cmd.args(["assets", "store"])
                .arg(url)
                .current_dir(self.work_root);
            cmd
        } else {
            // G1141: a named command is a program the repository names; bay's own store is not.
            if let Some(why) = crate::run::repo_programs_refused() {
                return Err(format!(
                    "the assets plugin {:?} is not started: {why}",
                    self.command
                ));
            }
            crate::run::command(self.work_root, self.command)
                .ok_or("[plugin.assets] command is empty")??
        };
        cmd.args(args);
        let ran = crate::run::captured(cmd, None, self.timeout)
            .map_err(|fault| format!("the assets plugin failed: {fault}"))?;
        let said = String::from_utf8_lossy(&ran.stderr);
        Ok((
            ran.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&ran.stdout).trim().to_owned(),
            said.lines().next().unwrap_or("").trim().to_owned(),
        ))
    }

    /// Runs `<command> <args>`; its stdout, trimmed. A non-zero exit is an error.
    fn run(&self, args: &[&std::ffi::OsStr]) -> Result<String, String> {
        let (code, stdout, said) = self.exec(args)?;
        if code != 0 {
            return Err(format!("the assets plugin exited {code}: {said}"));
        }
        Ok(stdout)
    }

    /// Stores `file` and returns its identity, as bay hashed it.
    ///
    /// # Errors
    ///
    /// The plugin fails, or names another identity than the file's bytes have.
    pub fn put(&self, file: &Path) -> Result<String, String> {
        let id = identity(file)?;
        let said = self.run(&["put".as_ref(), file.as_os_str()])?;
        if said != id {
            return Err(format!(
                "the assets plugin named {said:?} for {}, whose bytes are {id}",
                file.display()
            ));
        }
        Ok(id)
    }

    /// Writes the bytes of `id` to `file`; [`Got::Purged`] when the store purged them, the
    /// address kept ([`EXIT_PURGED`]), and nothing is written.
    ///
    /// # Errors
    ///
    /// The plugin fails, or the bytes it wrote are not `id`'s.
    pub fn get(&self, id: &str, file: &Path) -> Result<Got, String> {
        let (code, _, said) = self.exec(&["get".as_ref(), id.as_ref(), file.as_os_str()])?;
        match code {
            0 => {}
            EXIT_PURGED => {
                let _ = std::fs::remove_file(file);
                return Ok(Got::Purged);
            }
            _ => return Err(format!("the assets plugin exited {code}: {said}")),
        }
        let got = identity(file)?;
        if got != id {
            let _ = std::fs::remove_file(file);
            return Err(format!(
                "the assets plugin wrote bytes {got} for {id}; they were removed"
            ));
        }
        Ok(Got::Bytes)
    }

    /// Whether the store holds the bytes of `id` (durability before a merge): exit 0 is yes,
    /// [`EXIT_ABSENT`] no.
    ///
    /// # Errors
    ///
    /// The plugin fails, or answers another code: unknown is never a yes.
    pub fn exists(&self, id: &str) -> Result<bool, String> {
        let (code, _, said) = self.exec(&["exists".as_ref(), id.as_ref()])?;
        match code {
            0 => Ok(true),
            EXIT_ABSENT | EXIT_PURGED => Ok(false),
            _ => Err(format!(
                "the assets plugin exited {code} for exists {id}: {said}"
            )),
        }
    }

    /// An optional action (`purge`, a range `get`): `None` when the plugin does not offer it
    /// ([`EXIT_UNSUPPORTED`]), else whether it succeeded.
    fn optional(&self, args: &[&std::ffi::OsStr]) -> Result<Option<String>, String> {
        let (code, stdout, said) = self.exec(args)?;
        match code {
            0 => Ok(Some(stdout)),
            EXIT_UNSUPPORTED => Ok(None),
            _ => Err(format!("the assets plugin exited {code}: {said}")),
        }
    }

    /// Purges the bytes of `id`, keeping its address: a later `get` answers [`EXIT_PURGED`].
    /// bay never purges on its own; this is the store operator's action, held to the contract by
    /// `bay plugin test assets`. `None` when the plugin does not offer it.
    ///
    /// # Errors
    ///
    /// The plugin fails.
    pub fn purge(&self, id: &str) -> Result<Option<()>, String> {
        Ok(self.optional(&["purge".as_ref(), id.as_ref()])?.map(|_| ()))
    }

    /// Writes bytes `start..end` of `id` to `file` (a host's preview; bay itself reads whole
    /// files). `None` when the plugin does not offer ranges.
    ///
    /// # Errors
    ///
    /// The plugin fails.
    pub fn get_range(
        &self,
        id: &str,
        file: &Path,
        start: u64,
        end: u64,
    ) -> Result<Option<()>, String> {
        let (start, end) = (start.to_string(), end.to_string());
        Ok(self
            .optional(&[
                "get".as_ref(),
                id.as_ref(),
                file.as_os_str(),
                start.as_ref(),
                end.as_ref(),
            ])?
            .map(|_| ()))
    }
}

/// What a `get` brought back.
#[derive(Debug, PartialEq, Eq)]
pub enum Got {
    /// The bytes, hashed.
    Bytes,
    /// The store purged them; their address stays in the manifest.
    Purged,
}

/// `exists`: the store does not hold the bytes.
pub const EXIT_ABSENT: i32 = 1;
/// An optional action the plugin does not offer (`purge`, a range `get`).
pub const EXIT_UNSUPPORTED: i32 = 2;
/// `get` (and `exists`) of bytes the store purged, the address kept.
pub const EXIT_PURGED: i32 = 3;

/// The assets plugin `config` names, run from `work_root`, whatever `over_limit` says: getting
/// bytes back needs only the plugin.
#[must_use]
pub fn plugin_of<'a>(config: &'a crate::config::Config, work_root: &'a Path) -> Option<Plugin<'a>> {
    config.plugin.assets.as_ref().map(|assets| Plugin {
        work_root,
        command: &assets.command,
        timeout: Duration::from_secs(assets.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S)),
        store: own_store(&Git::new(work_root), config, &assets.command),
    })
}

/// With no `command`, the URL of the config's remote, where its own store is (66 E).
fn own_store(git: &Git, config: &crate::config::Config, command: &str) -> Option<String> {
    if !command.trim().is_empty() {
        return None;
    }
    store::remote_url(git, config.remote())
}

/// The manifest of `commit`, empty when it has none.
///
/// # Errors
///
/// The manifest cannot be read or parsed.
pub fn manifest_at(git: &Git, commit: &str) -> Result<Vec<Entry>, String> {
    match git
        .file_at(commit, MANIFEST)
        .map_err(|error| error.message())?
    {
        Some(text) => parse(&text),
        None => Ok(Vec::new()),
    }
}

/// Writes into `root` each file of `commit`'s manifest that `covered` takes and `root` lacks
/// (a file there with the manifest's size is kept), through `plugin`'s `get`, hashed before it
/// is moved into place; names each in `exclude` when given. Returns the paths written.
///
/// # Errors
///
/// The manifest cannot be read, or a `get` fails or writes other bytes: nothing of that file
/// is left behind.
pub fn fill(
    plugin: &Plugin<'_>,
    git: &Git,
    commit: &str,
    root: &Path,
    covered: &dyn Fn(&str) -> bool,
    exclude: Option<&Path>,
) -> Result<Filled, String> {
    let wanted: Vec<Entry> = manifest_at(git, commit)?
        .into_iter()
        .filter(|entry| covered(&entry.path))
        .collect();
    let cache = if wanted.is_empty() {
        None
    } else {
        Cache::of(git)
    };
    let mut filled = Filled::default();
    // BACKLOG 295: each file written here holds its line's bytes (`get` hashed them), so the
    // folder's record learns it and the next freeze does not hash it again (`moved_in`).
    let mut known = known::Known::of(root);
    let lacked: Vec<&Entry> = wanted
        .iter()
        .filter(|entry| {
            !std::fs::metadata(root.join(&entry.path))
                .is_ok_and(|meta| meta.is_file() && meta.len() == entry.size)
        })
        .collect();
    for (entry, placed) in lacked
        .iter()
        .zip(placed_all(plugin, cache.as_ref(), root, &lacked))
    {
        let (got, from) = placed?;
        // A takedown: the address stays in the manifest, and the file is named, not made.
        if matches!(got, Got::Purged) {
            filled.purged.push(entry.path.clone());
            continue;
        }
        match from {
            Source::Box => {}
            Source::BoxAsked => filled.asked += 1,
            Source::Store => filled.fetched += 1,
        }
        if let Ok(meta) = std::fs::metadata(root.join(&entry.path)) {
            known.learn(&entry.path, &entry.id, known::Stat::of(&meta));
        }
        filled.written.push(entry.path.clone());
    }
    known.keep(root);
    if let Some(cache) = &cache {
        cache.prune();
    }
    if let Some(exclude) = exclude {
        exclude_paths(exclude, &wanted)?;
    }
    Ok(filled)
}

/// G1275 (a fleet finding, 2026-12-22: a runner's 201 copies came of age together, and the next
/// three checks fetched them one after another, about 2 s each, so each check's tree took 300 to
/// 400 s): how many files [`fill`] places at once. Most of a `get` is a wait for the store.
const AT_ONCE: usize = 8;

/// [`AT_ONCE`] for the remote's own store: each of its gets may open an ssh connection, and a
/// server drops new ones past a few (`MaxStartups`, 10 by default).
const AT_ONCE_REMOTE: usize = 4;

/// Where the bytes of a file [`fill`] placed came from.
#[derive(Clone, Copy)]
enum Source {
    /// The box's own copy.
    Box,
    /// The box's own copy, after the store said it still holds the file.
    BoxAsked,
    /// The store.
    Store,
}

/// Places each of `lacked` under `root`, several at a time ([`AT_ONCE`]): what became of each, in
/// their order, up to and with the first that failed. No file is begun after a failure.
fn placed_all(
    plugin: &Plugin<'_>,
    cache: Option<&Cache>,
    root: &Path,
    lacked: &[&Entry],
) -> Vec<Result<(Got, Source), String>> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let (next, stopped) = (AtomicUsize::new(0), AtomicBool::new(false));
    let work = || {
        let mut done = Vec::new();
        while !stopped.load(Ordering::SeqCst) {
            let at = next.fetch_add(1, Ordering::SeqCst);
            let Some(entry) = lacked.get(at) else {
                break;
            };
            let placed = placed_one(plugin, cache, root, entry);
            if placed.is_err() {
                stopped.store(true, Ordering::SeqCst);
            }
            done.push((at, placed));
        }
        done
    };
    let at_once = if plugin.command.trim().is_empty() {
        AT_ONCE_REMOTE
    } else {
        AT_ONCE
    };
    let mut all: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..at_once.min(lacked.len()))
            .map(|_| scope.spawn(work))
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    all.sort_by_key(|(at, _)| *at);
    all.into_iter().map(|(_, placed)| placed).collect()
}

/// Writes `entry`'s bytes into place under `root`, from the box's copy or the store.
fn placed_one(
    plugin: &Plugin<'_>,
    cache: Option<&Cache>,
    root: &Path,
    entry: &Entry,
) -> Result<(Got, Source), String> {
    let file = root.join(&entry.path);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("{} cannot be made: {error}", dir.display()))?;
    }
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("asset");
    let tmp = file.with_file_name(format!(".{name}.{}.get", std::process::id()));
    let from = match cache.and_then(|cache| cache.take(plugin, &entry.id, &tmp)) {
        Some(from) => from,
        None => match plugin.get(&entry.id, &tmp) {
            Ok(Got::Bytes) => {
                if let Some(cache) = cache {
                    cache.keep(&entry.id, &tmp);
                }
                Source::Store
            }
            Ok(Got::Purged) => return Ok((Got::Purged, Source::Store)),
            Err(why) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("{} could not be fetched: {why}", entry.path));
            }
        },
    };
    crate::durable::rename(&tmp, &file).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("{} cannot be written: {error}", file.display())
    })?;
    Ok((Got::Bytes, from))
}

/// The longest a box takes a file's bytes from its [`Cache`] after the store gave them or last
/// said it holds them. A purge reaches each box within it.
const CACHE_FRESH: Duration = Duration::from_hours(24);

/// How long the copy of the object `hex` is used without a question to the store: between half
/// of [`CACHE_FRESH`] and all of it, by the object's own hash, so copies kept in one minute do
/// not come of age in one minute (G1275).
fn fresh_for(hex: &str) -> Duration {
    let part = hex
        .get(..4)
        .and_then(|first| u32::from_str_radix(first, 16).ok())
        .unwrap_or(0);
    let half = CACHE_FRESH / 2;
    half + half * part / 0x1_0000
}

/// How long a copy the box no longer uses stays: a day past [`CACHE_FRESH`], so a check of part
/// of the tree does not remove the copies the next whole tree asks the store about (G1275).
const CACHE_KEPT: Duration = Duration::from_hours(48);

/// G912 (a fleet finding, 2026-11-25: one project's runners fetched its 97 offloaded files
/// through the plugin for every check, about 2 s a file, so each check began 168 to 177 s after
/// its runner took it): the bytes a `get` brought back, kept in the store's common directory
/// under their hash, `<common dir>/bay/assets/cache/<hex>`, so the next tree on the box takes
/// them from disk. Each copy is hashed before it is used, as a `get`'s bytes are: a copy that
/// is not its name's bytes is removed, and the store is asked.
struct Cache(std::path::PathBuf);

impl Cache {
    fn of(git: &Git) -> Option<Self> {
        let common = git.common_dir().ok()?;
        Some(Self(
            Path::new(&common).join("bay").join("assets").join("cache"),
        ))
    }

    fn place(&self, id: &str) -> Option<std::path::PathBuf> {
        let hex = id.strip_prefix("sha256:").filter(|_| is_id(id))?;
        Some(self.0.join(hex))
    }

    /// Writes the cache's bytes of `id` to `tmp` when a copy is there that hashes to `id`, and
    /// says where they came from; else `None`, and the store is asked for the bytes. G1275: a
    /// copy past its age ([`fresh_for`]) is used only when the store says it still holds the file,
    /// which costs no download, and is dated now. A store that does not hold it has it removed.
    fn take(&self, plugin: &Plugin<'_>, id: &str, tmp: &Path) -> Option<Source> {
        let place = self.place(id)?;
        if !place.is_file() {
            return None;
        }
        let hex = id.strip_prefix("sha256:").unwrap_or(id);
        let from = if younger(&place, fresh_for(hex)) {
            Source::Box
        } else {
            match plugin.exists(id) {
                Ok(true) => Source::BoxAsked,
                Ok(false) => {
                    let _ = std::fs::remove_file(&place);
                    return None;
                }
                // Unknown is never a yes: the `get` asks again, and its failure is the answer.
                Err(_) => return None,
            }
        };
        if std::fs::copy(&place, tmp).is_ok() && identity(tmp).is_ok_and(|got| got == id) {
            if matches!(from, Source::BoxAsked) {
                let _ = std::fs::File::options()
                    .write(true)
                    .open(&place)
                    .and_then(|copy| copy.set_modified(std::time::SystemTime::now()));
            }
            return Some(from);
        }
        let _ = std::fs::remove_file(tmp);
        let _ = std::fs::remove_file(&place);
        None
    }

    /// Keeps a copy of `file`, whose bytes are `id`'s, dated now; a copy that cannot be made
    /// is no fault.
    fn keep(&self, id: &str, file: &Path) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let Some(place) = self.place(id) else {
            return;
        };
        let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self.0.join(format!(".{}.{next}.keep", std::process::id()));
        let kept = std::fs::create_dir_all(&self.0).is_ok()
            && std::fs::copy(file, &tmp).is_ok()
            && std::fs::File::options()
                .write(true)
                .open(&tmp)
                .and_then(|copy| copy.set_modified(std::time::SystemTime::now()))
                .is_ok()
            && crate::durable::rename(&tmp, &place).is_ok();
        if !kept {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// Removes each copy no tree takes any more: those as old as [`CACHE_KEPT`].
    fn prune(&self) {
        let Ok(entries) = std::fs::read_dir(&self.0) else {
            return;
        };
        for entry in entries.flatten() {
            if !younger(&entry.path(), CACHE_KEPT) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// Whether `place` was written less than `than` ago.
fn younger(place: &Path, than: Duration) -> bool {
    std::fs::metadata(place)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < than)
}

/// Durability before a merge (BACKLOG 49, owner ruling 2026-10-24): the manifest lines `tree`
/// adds to `trunk`'s whose bytes the store does not hold, asked with `exists`, through the
/// plugin of `repo`'s config, its program as `trunk` holds it (G884, a fleet finding,
/// 2026-11-24: a runner whose clone's work tree held an older copy, one that asked a store the
/// project had left, blocked a change whose bytes main's store held). A tree that adds lines
/// while the config names no plugin holds none of them.
///
/// # Errors
///
/// A manifest cannot be read, the program cannot be materialized, or the plugin cannot answer:
/// unknown is never held ([`Unanswered`]).
pub fn not_held_at_merge(repo: &Repo, trunk: &str, tree: &str) -> Result<Vec<String>, Unanswered> {
    let before = manifest_at(&repo.git, trunk).map_err(Unanswered::Tree)?;
    let added: Vec<Entry> = manifest_at(&repo.git, tree)
        .map_err(Unanswered::Tree)?
        .into_iter()
        .filter(|entry| !before.contains(entry))
        .collect();
    if added.is_empty() {
        return Ok(Vec::new());
    }
    let Some(assets) = repo.config.plugin.assets.as_ref() else {
        return Ok(added.into_iter().map(|entry| entry.path).collect());
    };
    let timeout = Duration::from_secs(assets.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S));
    let id = crate::ids::new_change_id().map_err(|error| Unanswered::Machine(error.to_string()))?;
    let scratch = repo
        .common_dir
        .join("bay")
        .join("assets")
        .join(format!("run-{}-{id}", std::process::id()));
    let _scratch = crate::run::Scratch(scratch.clone());
    program_at(
        &repo.git,
        trunk,
        &assets.command,
        &scratch,
        std::time::Instant::now() + timeout,
    )
    .map_err(Unanswered::Tree)?;
    let plugin = Plugin {
        work_root: &scratch,
        command: &assets.command,
        timeout,
        store: own_store(&repo.git, &repo.config, &assets.command),
    };
    let mut missing = Vec::new();
    for entry in added {
        if !plugin.exists(&entry.id).map_err(Unanswered::Machine)? {
            missing.push(entry.path);
        }
    }
    Ok(missing)
}

/// Why [`not_held_at_merge`] has no answer.
#[derive(Debug)]
pub enum Unanswered {
    /// A manifest, or the plugin's program, as the trees hold them: every machine reads the same.
    Tree(String),
    /// G956: this machine's run of the plugin (its process, the store's credentials here, its
    /// answer): a plugin on another machine may answer.
    Machine(String),
}

/// What [`fill`] did: the files it wrote, and those the store purged (named, never written).
#[derive(Debug, Default)]
pub struct Filled {
    pub written: Vec<String>,
    pub purged: Vec<String>,
    /// How many files' bytes the store gave.
    pub fetched: usize,
    /// How many of the box's older copies the store said it still holds.
    pub asked: usize,
}

/// [`fill`] for one of `repo`'s own trees (its main checkout or a view): the plugin of its
/// config, run from its main checkout, the files `covered` takes, named in the clone's
/// `info/exclude`. A config with no assets plugin, or a commit with no manifest, writes nothing.
///
/// # Errors
///
/// As [`fill`].
pub fn fill_tree(
    repo: &Repo,
    root: &Path,
    commit: &str,
    covered: &dyn Fn(&str) -> bool,
) -> Result<Filled, String> {
    let Some(plugin) = plugin_of(&repo.config, &repo.work_root) else {
        return Ok(Filled::default());
    };
    fill(
        &plugin,
        &repo.git,
        commit,
        root,
        covered,
        Some(&exclude_file(repo)),
    )
}

/// The assets plugin's program as `commit` holds it, materialized into `scratch`, so a check
/// and a merge run main's copy, never a work tree's. A program named by an absolute path runs as
/// named, and the remote's own store is bay itself (66 E): for those, `scratch` is only made.
fn program_at(
    git: &Git,
    commit: &str,
    command: &str,
    scratch: &Path,
    deadline: std::time::Instant,
) -> Result<(), String> {
    match command.split_whitespace().next() {
        Some(program) if !Path::new(program).is_absolute() => crate::materialize::materialize(
            git,
            commit,
            Some(&[program.to_owned()]),
            scratch,
            deadline,
            &mut || {},
        )
        .map_err(|unmade| format!("the assets plugin could not be materialized: {unmade:?}")),
        _ => std::fs::create_dir_all(scratch)
            .map_err(|error| format!("cannot make {}: {error}", scratch.display())),
    }
}

/// A check's files (phase 2): each manifest file of `commit` that `kept` covers (all, when it
/// is `None`) written into the check's `tree_dir`, through the assets plugin the config at
/// `base` names, its program materialized from `base` into a scratch directory beside
/// `tree_dir`, as the hold plugin's is. The check sees them read-only, with the rest of its tree.
///
/// # Errors
///
/// The config or manifest cannot be read, the plugin cannot be materialized, or a `get` fails.
pub fn fill_check(
    git: &Git,
    commit: &str,
    base: &str,
    tree_dir: &Path,
    kept: Option<&[String]>,
    deadline: std::time::Instant,
) -> Result<(), String> {
    let covered = |path: &str| {
        kept.is_none_or(|kept| kept.iter().any(|outer| crate::inputs::within(outer, path)))
    };
    if !manifest_at(git, commit)?
        .iter()
        .any(|entry| covered(&entry.path))
    {
        return Ok(());
    }
    let config = crate::config::Config::at(git, base)?;
    let Some(assets) = config.plugin.assets.as_ref() else {
        return Err(format!(
            "the candidate's {MANIFEST} names files, and the config at its base names no [plugin.assets] to fetch them"
        ));
    };
    let scratch = tree_dir.with_extension("assets-plugin");
    let _ = std::fs::remove_dir_all(&scratch);
    program_at(git, base, &assets.command, &scratch, deadline)?;
    let plugin = Plugin {
        work_root: &scratch,
        command: &assets.command,
        timeout: Duration::from_secs(assets.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S)),
        store: own_store(git, &config, &assets.command),
    };
    let began = std::time::Instant::now();
    let filled = fill(&plugin, git, commit, tree_dir, &covered, None);
    let _ = std::fs::remove_dir_all(&scratch);
    // G1275: a tree that waited for the store says so.
    if let Ok(filled) = &filled
        && filled.fetched + filled.asked > 0
    {
        crate::stderr_line!(
            "bay: files kept outside Git for {}: {} fetched, {} older copies confirmed, in {:.1}s",
            commit.get(..10).unwrap_or(commit),
            filled.fetched,
            filled.asked,
            began.elapsed().as_secs_f64()
        );
    }
    // A purged file (a takedown) is left out of the check's tree, its line kept in `.bay-assets`
    // (owner ruling 2026-10-24): one purge never blocks every later merge. A change's own new
    // files are never among them: the store must hold them before it merges (`exists`).
    let filled = filled?;
    for path in filled.written {
        let file = tree_dir.join(&path);
        if let Ok(meta) = std::fs::metadata(&file) {
            let mut permissions = meta.permissions();
            permissions.set_readonly(true);
            let _ = std::fs::set_permissions(&file, permissions);
        }
    }
    Ok(())
}

/// The assets plugin of `repo`'s config and which new files it stores ([`Rule`]): those over
/// the policy's file limit at `trunk` (`over_limit = "offload"`), and those main marks
/// `bay-offload` in `.gitattributes`; `None` with no `[plugin.assets]`.
///
/// # Errors
///
/// The policy cannot be read.
pub fn configured<'a>(
    repo: &'a Repo,
    trunk: &str,
) -> Result<Option<(Plugin<'a>, Rule<'a>)>, String> {
    let Some(assets) = repo.config.plugin.assets.as_ref() else {
        return Ok(None);
    };
    let limit_bytes = if assets.over_limit == crate::config::OverLimit::Offload {
        crate::policy::limits_at(&repo.git, trunk)?
            .max_file_mib
            .map(|mib| mib.saturating_mul(1024 * 1024))
    } else {
        None
    };
    let plugin = Plugin {
        work_root: &repo.work_root,
        command: &assets.command,
        timeout: Duration::from_secs(assets.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S)),
        store: own_store(&repo.git, &repo.config, &assets.command),
    };
    Ok(Some((
        plugin,
        Rule {
            limit_bytes,
            git: &repo.git,
            main: trunk.to_owned(),
        },
    )))
}

/// Which new files the plugin stores: those over the limit (`over_limit = "offload"` with
/// `[limits] max_file_mib`), and those of a kind main's `.gitattributes` marks `bay-offload`,
/// whatever their size (BACKLOG 62, 65): the class of a path has one home, judged at main.
#[derive(Clone)]
pub struct Rule<'a> {
    pub limit_bytes: Option<u64>,
    pub git: &'a Git,
    /// The commit whose `.gitattributes` judge: main's, never the change's own.
    pub main: String,
}

impl Rule<'_> {
    /// The paths of `paths` main marks `bay-offload`.
    ///
    /// # Errors
    ///
    /// A git fault: unknown is never "kept in Git".
    pub fn by_kind(&self, paths: &[&str]) -> Result<Vec<String>, String> {
        crate::locks::attribute_set(self.git, &self.main, "bay-offload", paths)
    }

    /// Whether the new file at `path`, of `size` bytes, is stored by the plugin, given the paths
    /// [`Rule::by_kind`] named.
    #[must_use]
    pub fn offloads(&self, path: &str, size: u64, by_kind: &[String]) -> bool {
        self.limit_bytes.is_some_and(|limit| size > limit)
            || by_kind.iter().any(|kind| kind == path)
    }
}

/// The clone's `info/exclude`, shared by its main checkout and its views.
#[must_use]
pub fn exclude_file(repo: &Repo) -> std::path::PathBuf {
    repo.common_dir.join("info").join("exclude")
}

/// Before a view is frozen (`bay merge`, a checkpoint): offloads each file the view adds that
/// Git does not track yet and that is over the policy's limit at main's tracking ref, puts
/// again each pinned file whose bytes moved ([`moved_in`]) and drops the line of each the view
/// deleted ([`deleted_in`]), so the freeze, which adds the view's files, writes the manifest
/// and leaves the file out. Returns the offloaded paths.
///
/// # Errors
///
/// The view's files cannot be listed, the policy cannot be read, or a put fails.
pub fn offload_view(repo: &Repo, view: &Path) -> Result<Vec<String>, String> {
    let Some((plugin, rule)) = configured(repo, &repo.trunk_tracking_ref())? else {
        return Ok(Vec::new());
    };
    let listed = Git::new(view)
        .run_bytes(
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
            ],
            &[],
            None,
        )
        .map_err(|error| error.message())?;
    let text = String::from_utf8_lossy(&listed);
    let new: Vec<String> = text
        .split('\0')
        .filter_map(|entry| entry.strip_prefix("?? "))
        .map(str::to_owned)
        .collect();
    let pins = moved_in(repo, view)?;
    let deleted = deleted_in(view)?;
    let done = offload(
        &plugin,
        view,
        &new,
        &pins,
        &deleted,
        &rule,
        &exclude_file(repo),
    )?;
    // The freeze that follows takes the manifest from the view's folder.
    if let Some(undo) = &done.undo {
        undo.keep();
    }
    Ok(done.entries.into_iter().map(|entry| entry.path).collect())
}

/// BACKLOG 295 (a fleet finding, 2026-11-25: a change that wrote new bytes over four pinned
/// files merged with their old lines, and the store never got the new bytes): the pinned files
/// in the folder at `root` whose bytes are no longer those of their manifest line, each with
/// the identity and size of its bytes now. Git neither tracks such a file nor lists it (the
/// clone's `info/exclude` names it), so no `git status` shows the edit.
///
/// The side that moved since bay last saw the file wins ([`known`]):
/// - its stat is the one bay recorded: the file did not move, so a line that names other bytes
///   moved (a merge brought newer bytes, or a revert), and the line stands;
/// - it moved since bay recorded it: its bytes are the new ones;
/// - bay has no record of it (a folder from before the record, a file kept as it was found, a
///   record that cannot tell): bytes that an earlier line of the path named are old bytes left
///   in the folder, never an edit, so the line stands; any other bytes are new.
///
/// Empty when the config names no assets plugin: there is nothing to put them with.
///
/// # Errors
///
/// The manifest cannot be read, a file cannot be hashed, or the manifest's history cannot be
/// read: unknown is never "unchanged".
pub fn moved_in(repo: &Repo, root: &Path) -> Result<Vec<Entry>, String> {
    if repo.config.plugin.assets.is_none() {
        return Ok(Vec::new());
    }
    let lines = folder_lines(root)?;
    let mut known = known::Known::of(root);
    let mut earlier: Option<std::collections::BTreeSet<String>> = None;
    let mut moved = Vec::new();
    for line in &lines {
        let file = root.join(&line.path);
        let Ok(meta) = std::fs::metadata(&file) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let stat = known::Stat::of(&meta);
        let seen = known.seen(&line.path, &stat);
        if matches!(seen, known::Seen::Holds(_)) {
            continue;
        }
        let id = identity(&file)?;
        if id == line.id {
            known.learn(&line.path, &id, stat);
            continue;
        }
        if seen == known::Seen::Unknown {
            if earlier.is_none() {
                earlier = Some(earlier_ids(&Git::new(root))?);
            }
            if earlier
                .as_ref()
                .is_some_and(|ids| ids.contains(&format!("{id} {}", line.path)))
            {
                known.learn(&line.path, &id, stat);
                continue;
            }
        }
        moved.push(Entry {
            id,
            size: meta.len(),
            path: line.path.clone(),
        });
    }
    known.keep(root);
    Ok(moved)
}

/// BACKLOG 384 (a peer's finding, 2026-11-28: a change that deleted three offloaded files
/// merged with their lines, as Git tracks none of them and no status names the delete): the
/// pinned paths whose file is gone from the view at `root` while the folder's record ([`known`])
/// holds the bytes of their line, so bay wrote or read those bytes there. A file the folder
/// never held (a sparse view's, a record that is missing) keeps its line, and so does one whose
/// record names other bytes: unknown is never a delete.
///
/// # Errors
///
/// The manifest cannot be read, or a file's state cannot be read.
fn deleted_in(root: &Path) -> Result<Vec<String>, String> {
    let known = known::Known::of(root);
    let mut gone = Vec::new();
    for line in folder_lines(root)? {
        if known.id_of(&line.path) != Some(line.id.as_str()) {
            continue;
        }
        match std::fs::symlink_metadata(root.join(&line.path)) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => gone.push(line.path),
            Err(error) => return Err(format!("{} cannot be read: {error}", line.path)),
        }
    }
    if gone.is_empty() {
        return Ok(gone);
    }
    // A sparse set narrowed by hand takes its files away too: only a path the set still holds
    // was deleted.
    let held = sparse_held(root)?;
    gone.retain(|path| {
        held.as_ref()
            .is_none_or(|held| held.iter().any(|outer| crate::inputs::within(outer, path)))
    });
    Ok(gone)
}

/// The paths the sparse set of the view at `root` holds, or `None` when the view is full and
/// holds every path (`git sparse-checkout list` answers non-zero, as
/// [`crate::view::undeclared_paths`] reads it). A set with a pattern bay does not write
/// ([`crate::view::sparse_pattern`]: a leading `/` and every wildcard escaped), such as a
/// negation, holds no path here: unknown is never a delete.
///
/// # Errors
///
/// A git fault.
fn sparse_held(root: &Path) -> Result<Option<Vec<String>>, String> {
    let (code, list, _) = Git::new(root)
        .run_status(&["sparse-checkout", "list"])
        .map_err(|error| error.message())?;
    if code != 0 {
        return Ok(None);
    }
    let patterns: Vec<&str> = list
        .lines()
        .map(str::trim)
        .filter(|pattern| !pattern.is_empty())
        .collect();
    if !patterns.iter().all(|pattern| bay_pattern(pattern)) {
        return Ok(Some(Vec::new()));
    }
    Ok(Some(
        patterns
            .into_iter()
            .map(crate::view::pattern_path)
            .collect(),
    ))
}

/// Whether `pattern` is one [`crate::view::sparse_pattern`] writes: a leading `/` and every
/// wildcard escaped.
fn bay_pattern(pattern: &str) -> bool {
    let Some(rest) = pattern.strip_prefix('/') else {
        return false;
    };
    let mut characters = rest.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => {
                characters.next();
            }
            '*' | '?' | '[' => return false,
            _ => {}
        }
    }
    true
}

/// The manifest lines of the folder at `root`: its own file, or the commit it stands on when a
/// view's sparse set leaves the file out.
fn folder_lines(root: &Path) -> Result<Vec<Entry>, String> {
    match std::fs::read_to_string(root.join(MANIFEST)) {
        Ok(text) => parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            manifest_at(&Git::new(root), "HEAD")
        }
        Err(error) => Err(format!("{MANIFEST} cannot be read: {error}")),
    }
}

/// Every `<identity> <path>` a manifest line in the history of `git`'s `HEAD` ever named.
fn earlier_ids(git: &Git) -> Result<std::collections::BTreeSet<String>, String> {
    let log = git
        .run_bytes(
            &[
                "-c",
                "core.quotePath=false",
                "log",
                "--format=",
                "-p",
                "-U0",
                "--no-ext-diff",
                "--no-color",
                "--no-renames",
                "HEAD",
                "--",
                MANIFEST,
            ],
            &[],
            None,
        )
        .map_err(|error| error.message())?;
    let text = String::from_utf8_lossy(&log);
    Ok(text
        .lines()
        .filter_map(|line| line.strip_prefix('+').or_else(|| line.strip_prefix('-')))
        .filter_map(|line| {
            let mut fields = line.splitn(3, ' ');
            let (id, _size, path) = (fields.next()?, fields.next()?, fields.next()?);
            is_id(id).then(|| format!("{id} {path}"))
        })
        .collect())
}

/// What [`offload`] did to a save.
#[derive(Debug, Default)]
pub struct Offloaded {
    /// The paths whose bytes went to the plugin, each with its manifest entry.
    pub entries: Vec<Entry>,
    /// The manifest and `info/exclude` as they were before, to put back when the save is then
    /// refused, so a refusal leaves the folder as it found it.
    pub undo: Option<Undo>,
}

/// Each file [`offload`] wrote, with its text before (`None`: there was none). Dropped
/// without [`Undo::keep`], it puts each file back, so every way a save ends short of a merge
/// (a refusal, an error) leaves the folder as it found it.
#[derive(Debug)]
pub struct Undo {
    files: Vec<(std::path::PathBuf, Option<String>)>,
    kept: std::cell::Cell<bool>,
}

impl Undo {
    /// Keeps what was written: the save went through, or the files are used at once.
    pub fn keep(&self) {
        self.kept.set(true);
    }
}

impl Drop for Undo {
    /// Puts each file back as it was, unless kept. The bytes the plugin stored stay: a store
    /// keeps what it is given, and a later save of the same file names them again.
    fn drop(&mut self) {
        if self.kept.get() {
            return;
        }
        for (path, before) in &self.files {
            match before {
                Some(text) => {
                    let _ = std::fs::write(path, text);
                }
                None => {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
}

/// Offloads each of `paths` (relative to `work_root`, files that exist) over `limit_bytes`,
/// and each of `pins` ([`moved_in`]) whatever its size: puts it, writes its line in
/// `work_root`'s manifest (replacing a line of the same path), and names it in `exclude` (the
/// clone's `info/exclude`), so Git leaves the file alone there. Drops the line of each of
/// `deleted` ([`deleted_in`]). The manifest is written only when a line changed.
///
/// # Errors
///
/// A put fails, or the manifest cannot be read or written. Nothing is written then.
pub fn offload(
    plugin: &Plugin<'_>,
    work_root: &Path,
    paths: &[String],
    pins: &[Entry],
    deleted: &[String],
    rule: &Rule<'_>,
    exclude: &Path,
) -> Result<Offloaded, String> {
    let mut offloaded = Offloaded::default();
    let listed: Vec<&str> = paths.iter().map(String::as_str).collect();
    let by_kind = rule.by_kind(&listed)?;
    for path in paths {
        let file = work_root.join(path);
        let Ok(meta) = std::fs::metadata(&file) else {
            continue;
        };
        if !meta.is_file() || !rule.offloads(path, meta.len(), &by_kind) {
            continue;
        }
        let id = plugin.put(&file)?;
        offloaded.entries.push(Entry {
            id,
            size: meta.len(),
            path: path.clone(),
        });
    }
    for pin in pins {
        let file = work_root.join(&pin.path);
        // The bytes as stored, and their size now: a file written again since it was read is
        // stored as it is.
        let id = plugin.put(&file)?;
        let size = std::fs::metadata(&file)
            .map_err(|error| format!("{} cannot be read: {error}", file.display()))?
            .len();
        offloaded.entries.push(Entry {
            id,
            size,
            path: pin.path.clone(),
        });
    }
    if offloaded.entries.is_empty() && deleted.is_empty() {
        return Ok(offloaded);
    }
    let manifest = work_root.join(MANIFEST);
    let before = match std::fs::read_to_string(&manifest) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("{MANIFEST} cannot be read: {error}")),
    };
    // A view's sparse set may leave the manifest out of the folder: it is still the tree's, so
    // its lines are read from the commit the folder stands on, never taken as none.
    let current = match &before {
        Some(text) => parse(text)?,
        None => manifest_at(&Git::new(work_root), "HEAD")?,
    };
    offloaded.undo = Some(Undo {
        files: vec![
            (manifest.clone(), before),
            (exclude.to_path_buf(), std::fs::read_to_string(exclude).ok()),
        ],
        kept: std::cell::Cell::new(false),
    });
    let mut next: Vec<Entry> = current
        .into_iter()
        .filter(|entry| !offloaded.entries.iter().any(|new| new.path == entry.path))
        .filter(|entry| !deleted.contains(&entry.path))
        .collect();
    next.extend(offloaded.entries.iter().cloned());
    std::fs::write(&manifest, text(&next))
        .map_err(|error| format!("{MANIFEST} cannot be written: {error}"))?;
    exclude_paths(exclude, &offloaded.entries)?;
    Ok(offloaded)
}

/// Adds each entry's path to `exclude` (`info/exclude`) as an anchored, literal pattern, once.
fn exclude_paths(exclude: &Path, entries: &[Entry]) -> Result<(), String> {
    let current = std::fs::read_to_string(exclude).unwrap_or_default();
    let mut text = current.clone();
    for entry in entries {
        let pattern = format!("/{}", glob_escape(&entry.path));
        if !current.lines().any(|line| line == pattern) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&pattern);
            text.push('\n');
        }
    }
    if text == current {
        return Ok(());
    }
    if let Some(dir) = exclude.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    std::fs::write(exclude, text)
        .map_err(|error| format!("{} cannot be written: {error}", exclude.display()))
}

/// `path` with the characters a gitignore pattern reads specially escaped.
fn glob_escape(path: &str) -> String {
    path.chars().fold(String::new(), |mut out, c| {
        if matches!(c, '*' | '?' | '[' | ']' | '\\' | '!' | '#') {
            out.push('\\');
        }
        out.push(c);
        out
    })
}

#[cfg(test)]
mod tests {
    use super::{CACHE_FRESH, Entry, bay_pattern, fresh_for, is_id, merge3, parse, text};

    /// G1275: copies kept together come of age apart, and none later than a purge may take.
    #[test]
    fn copies_kept_together_come_of_age_apart() {
        let ages: Vec<_> = ["0000", "4000", "8000", "ffff"].map(fresh_for).to_vec();
        assert_eq!(ages[0], CACHE_FRESH / 2);
        assert!(ages.windows(2).all(|pair| pair[0] < pair[1]), "{ages:?}");
        assert!(ages.iter().all(|age| *age < CACHE_FRESH), "{ages:?}");
    }

    /// G972: a sparse pattern bay writes holds its path; a negation, a wildcard or a pattern with
    /// no leading `/` is one bay did not write, so the set cannot tell what it holds.
    #[test]
    fn a_sparse_pattern_bay_writes_is_told_from_a_hand_written_one() {
        for pattern in ["/video/", "/src/a.rs", "/app/\\[org\\]/", "/a\\*b/"] {
            assert!(bay_pattern(pattern), "{pattern}");
        }
        for pattern in ["!/video/clip.mov", "/*", "/video/*.mov", "src/", "/a[bc]/"] {
            assert!(!bay_pattern(pattern), "{pattern}");
        }
    }

    /// Two changes that each add a file merge; a path both changed differently does not.
    #[test]
    fn manifests_merge_path_by_path() {
        let line = |c: char, path: &str| format!("sha256:{} 1 {path}\n", c.to_string().repeat(64));
        let base = line('a', "m/a.mov");
        let ours = format!("{base}{}", line('b', "m/b.mov"));
        let theirs = format!("{base}{}", line('c', "m/c.mov"));
        let merged = merge3(&base, &ours, &theirs).unwrap();
        assert_eq!(
            merged,
            format!("{base}{}{}", line('b', "m/b.mov"), line('c', "m/c.mov"))
        );
        assert!(merge3(&base, &line('b', "m/a.mov"), &line('c', "m/a.mov")).is_none());
        assert_eq!(
            merge3(&base, &base, "").unwrap(),
            "",
            "a removal on one side is taken"
        );
    }

    #[test]
    fn the_manifest_reads_back_what_it_wrote_sorted_by_path() {
        let id = format!("sha256:{}", "a".repeat(64));
        let entries = vec![
            Entry {
                id: id.clone(),
                size: 7,
                path: "video/b clip.mov".to_owned(),
            },
            Entry {
                id: id.clone(),
                size: 3,
                path: "art/a.psd".to_owned(),
            },
        ];
        let written = text(&entries);
        assert!(
            written.starts_with(&format!("{id} 3 art/a.psd\n")),
            "{written}"
        );
        let read = parse(&written).unwrap();
        assert_eq!(read[1].path, "video/b clip.mov");
        assert!(parse("sha256:xyz 3 a").is_err());
        assert!(parse(&format!("{id} three a")).is_err());
        assert!(!is_id(&format!("sha256:{}", "A".repeat(64))));
    }
}
