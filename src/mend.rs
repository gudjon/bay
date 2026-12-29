//! What a power loss leaves in a Git store, and how bay mends it (G1386 to G1388, seen 2026-12-29:
//! two machines lost power, and one's runners started again 1,373 times in four hours on clones
//! that only lacked files their remote still held).
//!
//! Git writes a new file, renames it into place and by default syncs neither a ref nor a loose
//! object, so a crash leaves the name with no bytes. And a Git that ended with the machine leaves
//! its lock files, which every later write finds taken. So:
//!
//! - [`sync_writes`] sets a store to sync both, unless the site chose a value;
//! - [`unlock`] takes away the lock files written before this machine last started: no process that
//!   wrote one can still run, so this one case is no exception to G128 (a lock that a live write
//!   may hold is only named);
//! - [`runner_clone`] mends a runner's clone, which holds nothing its remote does not: it sets the
//!   lost files aside and fetches what they held. A store a person or an origin writes is named
//!   as damaged and never mended, as it may hold the only copy.
//!
//! Nothing is deleted: each file moves to `bay/lost/<seconds>/` in the store's Git folder.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::git::{Git, GitError};

/// The bound on one fetch of what a clone lost: a whole history, at worst.
const FETCH_TIMEOUT: Duration = Duration::from_mins(30);

/// The bound on the walk that says which lost objects a ref still reaches.
const WALK_TIMEOUT: Duration = Duration::from_mins(10);

/// How long a lock older than the boot is watched before it goes. A machine whose clock was
/// behind as it started may date a live write before its own start; such a write ends meanwhile.
const LOCK_WATCH: Duration = Duration::from_secs(2);

/// The setting that says which files Git syncs.
const FSYNC: &str = "core.fsync";

/// G1383: sets the store at `dir` to sync each ref and object it writes, unless the site chose a
/// value in any scope. Whether it set it.
///
/// # Errors
///
/// The config cannot be read or written.
pub fn sync_writes(dir: &Path) -> Result<bool, String> {
    let git = Git::new(dir);
    let failed = |why: GitError| format!("{FSYNC} is not set: {}", why.message());
    if git.config_get(FSYNC).map_err(failed)?.is_some() {
        return Ok(false);
    }
    git.run(&["config", "--local", FSYNC, "committed"])
        .map_err(failed)?;
    Ok(true)
}

/// When this system last started (Linux: `btime` in `/proc/stat`), or now in a test build with
/// `BAY_TEST_LOOK_BOOTED_NOW`; `None` where it cannot be read.
pub(crate) fn booted() -> Option<SystemTime> {
    if crate::version::TEST_HOOKS && std::env::var_os("BAY_TEST_LOOK_BOOTED_NOW").is_some() {
        return Some(SystemTime::now());
    }
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let secs = stat
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    Some(UNIX_EPOCH + Duration::from_secs(secs))
}

/// The files directly in `dir`; none when it cannot be read.
fn files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect()
}

/// The folders directly in `dir`; none when it cannot be read.
fn folders(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

/// The files Git locks at the top of a Git folder, a worktree's own too. A lock of any other name
/// there may be another tool's, which can keep one file for good.
const LOCKED: [&str; 5] = ["HEAD", "config", "index", "packed-refs", "shallow"];

/// Each lock file of Git's own in the store at `common` and in its worktrees' Git folders.
fn git_locks(common: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut tops = folders(&common.join("worktrees"));
    tops.push(common.to_path_buf());
    let mut dirs = vec![
        common.join("objects/info"),
        common.join("objects/info/commit-graphs"),
        common.join("objects/pack"),
    ];
    for top in tops {
        found.extend(
            LOCKED
                .iter()
                .map(|name| top.join(format!("{name}.lock")))
                .filter(|lock| lock.is_file()),
        );
        dirs.push(top.join("reftable"));
        let mut refs = vec![top.join("refs")];
        while let Some(next) = refs.pop() {
            refs.extend(folders(&next));
            dirs.push(next);
        }
    }
    let maintenance = common.join("objects/maintenance.lock");
    found.extend(maintenance.is_file().then_some(maintenance));
    for dir in dirs {
        found.extend(
            files(&dir)
                .into_iter()
                .filter(|path| path.extension().is_some_and(|ext| ext == "lock")),
        );
    }
    found.sort();
    found
}

/// When the file at `path` was last written.
fn written(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

/// G1387: takes away each lock file of Git's in the store at `common` that was written before this
/// machine last started: the process that held it ended with the machine, and Git refuses every
/// write the lock covers for as long as it stays. One written since stays, whatever its age: a
/// live write may hold it (G128). Returns the locks it took, by their old paths.
#[must_use]
pub fn unlock(common: &Path) -> Vec<PathBuf> {
    let Some(boot) = booted() else {
        return Vec::new();
    };
    let old: Vec<(PathBuf, SystemTime)> = git_locks(common)
        .into_iter()
        .filter_map(|lock| written(&lock).map(|at| (lock, at)))
        .filter(|(_, at)| *at < boot)
        .collect();
    if old.is_empty() {
        return Vec::new();
    }
    std::thread::sleep(LOCK_WATCH);
    let aside = Aside::of(common);
    old.into_iter()
        .filter(|(lock, at)| written(lock) == Some(*at) && aside.take(lock).is_ok())
        .map(|(lock, _)| lock)
        .collect()
}

/// [`unlock`], with one line on stderr for each lock, after `who` (`bay runner`, `bay origin`).
pub fn unlock_and_say(common: &Path, who: &str) {
    for lock in unlock(common) {
        crate::stderr_line!(
            "{who}: took away {}, a lock a write left as this machine went down",
            lock.display()
        );
    }
}

/// The folder a store's lost files move to.
struct Aside {
    common: PathBuf,
    to: PathBuf,
}

impl Aside {
    fn of(common: &Path) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        Self {
            common: common.to_path_buf(),
            to: common.join("bay/lost").join(now.to_string()),
        }
    }

    /// Moves `file`, which is in the store, aside under its own path.
    fn take(&self, file: &Path) -> std::io::Result<()> {
        let to = self
            .to
            .join(file.strip_prefix(&self.common).unwrap_or(file));
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        crate::durable::rename(file, to)
    }
}

/// Whether the ref table at `path` lost its bytes: every table starts with `REFT`, and a crash leaves
/// one empty, or on some file systems full of zeros.
fn table_lost(path: &Path) -> bool {
    let mut magic = [0_u8; 4];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .map_or_else(
            |error| error.kind() == std::io::ErrorKind::UnexpectedEof,
            |()| &magic != b"REFT",
        )
}

/// G1384: the tables that the reftable store `common` lists and holds without their bytes. Git reads
/// a store whose newest table is empty as one with no refs, and reports no fault.
pub(crate) fn lost_ref_tables(common: &Path) -> Vec<String> {
    let tables = common.join("reftable");
    std::fs::read_to_string(tables.join("tables.list"))
        .unwrap_or_default()
        .lines()
        .filter(|name| table_lost(&tables.join(name)))
        .map(str::to_owned)
        .collect()
}

/// Takes the lost tables of `common` out of its list and moves them aside, under Git's own lock of the
/// list, so no Git writes the list meanwhile. Returns their names.
fn drop_lost_tables(common: &Path, aside: &Aside) -> std::io::Result<Vec<String>> {
    if lost_ref_tables(common).is_empty() {
        return Ok(Vec::new());
    }
    let tables = common.join("reftable");
    let (listing, lock) = (tables.join("tables.list"), tables.join("tables.list.lock"));
    let held = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)?;
    drop(held);
    let lost = lost_ref_tables(common);
    let done = std::fs::read_to_string(&listing).and_then(|names| {
        let kept = lines(
            names
                .lines()
                .filter(|name| !lost.iter().any(|gone| gone == name)),
        );
        std::fs::write(&lock, kept)?;
        crate::durable::rename(&lock, &listing)
    });
    if let Err(error) = done {
        let _ = std::fs::remove_file(&lock);
        return Err(error);
    }
    for name in &lost {
        aside.take(&tables.join(name))?;
    }
    Ok(lost)
}

fn empty(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == 0)
}

/// The empty loose objects of the store at `common`, each with its id. Git never makes one: it
/// writes the bytes under another name first.
fn empty_objects(common: &Path) -> Vec<(PathBuf, String)> {
    let hex = |text: &str| text.bytes().all(|byte| byte.is_ascii_hexdigit());
    let mut found = Vec::new();
    for dir in folders(&common.join("objects")) {
        let Some(first) = dir.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if first.len() != 2 || !hex(first) {
            continue;
        }
        for file in files(&dir) {
            if let Some(rest) = file.file_name().and_then(|name| name.to_str())
                && matches!(rest.len(), 38 | 62)
                && hex(rest)
                && empty(&file)
            {
                let id = format!("{first}{rest}");
                found.push((file, id));
            }
        }
    }
    found
}

/// The empty files of `common` that Git derives from its objects and writes again: the commit-graph
/// and the index over the packs.
fn empty_derived(common: &Path) -> Vec<PathBuf> {
    let objects = common.join("objects");
    let mut found = files(&objects.join("info/commit-graphs"));
    found.push(objects.join("info/commit-graph"));
    found.push(objects.join("pack/multi-pack-index"));
    found.retain(|path| empty(path));
    found
}

/// The empty loose refs of a `files` store.
fn empty_refs(common: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![common.join("refs")];
    while let Some(next) = dirs.pop() {
        dirs.extend(folders(&next));
        found.extend(files(&next).into_iter().filter(|path| empty(path)));
    }
    found
}

/// Those of `ids` the store does not hold. Asks no remote.
fn absent(git: &Git, ids: &[String]) -> Result<HashSet<String>, String> {
    let said = git
        .run_with(
            &["cat-file", "--batch-check=%(objectname)"],
            &[("GIT_NO_LAZY_FETCH", "1")],
            Some(lines(ids.iter().map(String::as_str)).as_bytes()),
        )
        .map_err(|error| error.message())?;
    Ok(said
        .lines()
        .filter_map(|line| line.strip_suffix(" missing"))
        .map(str::to_owned)
        .collect())
}

fn lines<'a>(items: impl Iterator<Item = &'a str>) -> String {
    items.fold(String::new(), |mut text, item| {
        text.push_str(item);
        text.push('\n');
        text
    })
}

/// Deletes each ref of the clone whose object it does not hold: the next fetch makes again each one
/// the remote has, and every read of another would fail for good. Returns how many.
fn drop_hollow_refs(git: &Git) -> Result<usize, String> {
    let listed = git
        .run(&[
            "for-each-ref",
            "--format=%(objectname) %(refname) %(symref)",
        ])
        .map_err(|error| error.message())?;
    let refs: Vec<(&str, &str)> = listed
        .lines()
        .filter_map(|line| {
            let mut words = line.split(' ');
            let (id, name) = (words.next()?, words.next()?);
            words.next().is_none_or(str::is_empty).then_some((id, name))
        })
        .collect();
    let ids: Vec<String> = refs.iter().map(|(id, _)| (*id).to_owned()).collect();
    let gone = absent(git, &ids)?;
    let hollow: Vec<String> = refs
        .iter()
        .filter(|(id, _)| gone.contains(*id))
        .map(|(_, name)| format!("delete {name}"))
        .collect();
    if !hollow.is_empty() {
        git.run_with(
            &["update-ref", "--stdin"],
            &[],
            Some(lines(hollow.iter().map(String::as_str)).as_bytes()),
        )
        .map_err(|error| error.message())?;
    }
    Ok(hollow.len())
}

/// Those of `lost` a ref still reaches and the clone still lacks. An object only this clone's own
/// unfinished work named is reached by none, and its next pass makes it again.
fn still_needed(git: &Git, lost: &[String]) -> Result<Vec<String>, String> {
    let gone = absent(git, lost)?;
    if gone.is_empty() {
        return Ok(Vec::new());
    }
    let walked = git
        .run_bytes_for(
            &[
                "rev-list",
                "--objects",
                "--all",
                "--missing=print",
                "--no-object-names",
            ],
            &[("GIT_NO_LAZY_FETCH", "1")],
            None,
            WALK_TIMEOUT,
        )
        .map_err(|error| error.message())?;
    let mut needed: Vec<String> = String::from_utf8_lossy(&walked)
        .lines()
        .filter_map(|line| line.strip_prefix('?'))
        .filter(|id| gone.contains(*id))
        .map(str::to_owned)
        .collect();
    needed.sort();
    needed.dedup();
    Ok(needed)
}

/// G1386: mends the runner's clone at `dir` once a power loss emptied files in it, before the runner's
/// first pass, and says what it did. A whole clone costs one listing of its loose objects. One that
/// another bay process works in is left for the next start. A step that fails is said, and the
/// runner's pass then reports what is still wrong.
pub fn runner_clone(dir: &Path) {
    let git = Git::new(dir);
    let Ok(common) = git.common_dir().map(PathBuf::from) else {
        return;
    };
    unlock_and_say(&common, "bay runner");
    let (tables, objects) = (lost_ref_tables(&common), empty_objects(&common));
    let mut single = empty_derived(&common);
    single.extend(empty_refs(&common));
    if tables.is_empty() && objects.is_empty() && single.is_empty() {
        return;
    }
    match crate::ref_move::alone(&common) {
        Ok(Some(_alone)) => match mend(&git, &common, &objects, &single) {
            Ok(said) => crate::stderr_line!("bay runner: {said}"),
            Err(why) => crate::stderr_line!(
                "bay runner: this clone lost files in a power loss, and mending it failed: {why}"
            ),
        },
        Ok(None) => crate::stderr_line!(
            "bay runner: this clone lost files in a power loss; it is mended at a start when no other bay process works in it"
        ),
        Err(why) => crate::stderr_line!("bay runner: {why}"),
    }
}

/// Sets the lost files of the clone aside, fetches what they held, and says so.
fn mend(
    git: &Git,
    common: &Path,
    objects: &[(PathBuf, String)],
    single: &[PathBuf],
) -> Result<String, String> {
    let aside = Aside::of(common);
    let io = |error: std::io::Error| error.to_string();
    let tables = drop_lost_tables(common, &aside).map_err(io)?;
    for file in objects.iter().map(|(file, _)| file).chain(single) {
        aside.take(file).map_err(io)?;
    }
    let hollow = drop_hollow_refs(git)?;
    // The setting alone: main's own name may be among the refs that are gone.
    let remote = git
        .config_get(crate::repo::REMOTE_KEY)
        .ok()
        .flatten()
        .unwrap_or_else(|| crate::repo::DEFAULT_REMOTE.to_owned());
    let fetch = |args: &[&str], input: Option<&[u8]>| {
        git.run_bytes_for(args, &[], input, FETCH_TIMEOUT)
            .map(drop)
            .map_err(|error| error.message())
    };
    fetch(&["fetch", "--quiet", "--no-tags", &remote], None)?;
    let lost: Vec<String> = objects.iter().map(|(_, id)| id.clone()).collect();
    let needed = still_needed(git, &lost)?;
    if !needed.is_empty() {
        // Each by its id, and with no word of what the clone has: a remote told of a ref takes
        // everything behind it as held, and would send nothing.
        fetch(
            &[
                "-c",
                "fetch.negotiationAlgorithm=noop",
                "fetch",
                "--quiet",
                "--no-tags",
                "--recurse-submodules=no",
                "--no-write-fetch-head",
                "--stdin",
                &remote,
            ],
            Some(lines(needed.iter().map(String::as_str)).as_bytes()),
        )?;
    }
    let left = still_needed(git, &lost)?;
    if !left.is_empty() {
        return Err(format!(
            "{} objects its refs reach are still absent, {} first; clone it again",
            left.len(),
            left[0]
        ));
    }
    Ok(format!(
        "mended this clone after a power loss: set aside {} ref tables, {} objects and {} other empty files in {}, dropped {hollow} refs without their object, and fetched again",
        tables.len(),
        objects.len(),
        single.len(),
        aside.to.display()
    ))
}
