//! G986 (BACKLOG 407): a read-only look at one commit.
//!
//! A grade, a review or a reading of main at a named commit needs that commit's files and
//! nothing more: no change, no draft and no place in the actor's limit of live changes. `bay
//! look [<rev>]` writes the commit's tree once on this machine, from the store a check's tree is
//! made from (hard links, files read-only), makes its folders read-only too, and answers with the
//! folder, the commit and its Git tree, so a grade names exactly what it read. Everyone on this
//! machine who looks at the same commit (and the same paths) shares one folder.
//!
//! A look ends by `bay look <rev> --end`, or once no `bay look` has named it for
//! [`UNUSED_FOR`] and no process works in it: the next look removes it. A long read names its
//! look again to keep it. A look written before the system last started is written again on its
//! next look: a crash can leave a file written just before it empty (G231).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::repo::Repo;
use crate::result::BayResult;

/// How long a look stays after the last `bay look` that named it, while no process works in it.
const UNUSED_FOR: Duration = Duration::from_hours(24);

/// How long writing a look's tree may take.
const MAKE_TIMEOUT: Duration = Duration::from_secs(600);

/// A folder a look was being written in, left by a look that stopped before it was done, goes
/// after this long.
const MAKING_FOR: Duration = Duration::from_hours(1);

/// [`UNUSED_FOR`], or a test build's `BAY_TEST_LOOK_UNUSED_S`.
fn unused_for() -> Duration {
    crate::version::TEST_HOOKS
        .then(|| std::env::var("BAY_TEST_LOOK_UNUSED_S").ok())
        .flatten()
        .and_then(|value| value.parse().ok())
        .map_or(UNUSED_FOR, Duration::from_secs)
}

/// The folder of this repository's looks on this machine.
fn root(repo: &Repo) -> PathBuf {
    crate::update::state_dir().map_or_else(
        || repo.common_dir.join("bay").join("looks"),
        |state| {
            state
                .join("looks")
                .join(crate::check::repository_key(&repo.common_dir))
        },
    )
}

/// A look's folder name: the commit, and a digest of the paths when only some are looked at.
fn name(commit: &str, paths: &[String]) -> String {
    if paths.is_empty() {
        return commit.to_owned();
    }
    let mut sorted = paths.to_vec();
    sorted.sort();
    sorted.dedup();
    let hex = crate::agent_settings::hex(&Sha256::digest(sorted.join("\n").as_bytes()));
    format!("{commit}-{}", &hex[..12])
}

/// The commit `rev` names in this clone, after one fetch of main when the clone lacks it; with no
/// `rev`, main's tip, fetched now.
fn resolve(repo: &Repo, rev: Option<&str>) -> Result<String, String> {
    let Some(rev) = rev else {
        return repo
            .fetch_trunk()
            .map_err(|error| format!("main could not be fetched: {}", error.message()));
    };
    let commit = || {
        repo.git
            .run(&[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{rev}^{{commit}}"),
            ])
            .ok()
            .filter(|found| !found.is_empty())
    };
    if let Some(found) = commit() {
        return Ok(found);
    }
    let _ = repo.fetch_trunk();
    commit().ok_or_else(|| format!("{rev} names no commit in this clone or in main"))
}

/// When this system last started (Linux: `btime` in `/proc/stat`), or now in a test build with
/// `BAY_TEST_LOOK_BOOTED_NOW`; `None` where it cannot be read.
fn booted() -> Option<SystemTime> {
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
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}

/// Whether the look at `at` was written before this system last started.
fn made_before_boot(at: &Path) -> bool {
    let made = std::fs::metadata(at).and_then(|meta| meta.modified()).ok();
    booted().zip(made).is_some_and(|(boot, made)| made < boot)
}

/// Whether no process works in `path` (a system that cannot list them: one may).
fn idle(path: &Path) -> bool {
    crate::agent_pid::any_in(path).is_some_and(|pids| pids.is_empty())
}

/// Seconds since `path` was last modified; `None` when it cannot be read.
fn age(path: &Path) -> Option<Duration> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| SystemTime::now().duration_since(at).ok())
}

/// Makes every folder under `dir` (and `dir`) writable by its owner, or read-only for all,
/// with every file of the tree's own read-only too. A file linked from the store is read-only
/// already and is never changed: its mode is the store's.
#[cfg(unix)]
fn set_writable(dir: &Path, writable: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |path: &Path| -> std::io::Result<u32> {
        Ok(std::fs::symlink_metadata(path)?.permissions().mode())
    };
    if writable {
        std::fs::set_permissions(
            dir,
            std::fs::Permissions::from_mode((mode(dir)? & 0o7777) | 0o700),
        )?;
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            set_writable(&entry.path(), writable)?;
        } else if kind.is_file() && !writable {
            let file = mode(&entry.path())?;
            if file & 0o222 != 0 {
                std::fs::set_permissions(
                    entry.path(),
                    std::fs::Permissions::from_mode(file & 0o7777 & !0o222),
                )?;
            }
        }
    }
    if !writable {
        std::fs::set_permissions(
            dir,
            std::fs::Permissions::from_mode(mode(dir)? & 0o7777 & !0o222),
        )?;
    }
    Ok(())
}

/// Where folders keep no read-only mode of their own, the files alone are made read-only.
#[cfg(not(unix))]
fn set_writable(dir: &Path, writable: bool) -> std::io::Result<()> {
    if writable {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            set_writable(&entry.path(), writable)?;
        } else if kind.is_file() {
            let mut permissions = entry.metadata()?.permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(entry.path(), permissions)?;
        }
    }
    Ok(())
}

/// Removes a look's folder: its folders made writable first, its files never changed.
fn remove(dir: &Path) -> std::io::Result<()> {
    set_writable(dir, true)?;
    std::fs::remove_dir_all(dir)
}

/// The look `name` of `commit` in `root`, written now unless it is there: its folder, and
/// whether this call wrote it.
fn make(
    repo: &Repo,
    root: &Path,
    name: &str,
    commit: &str,
    paths: &[String],
) -> Result<(PathBuf, bool), String> {
    let at = root.join(name);
    if at.is_dir() {
        // A crash can leave a file of a look written before it empty: write it again.
        if !made_before_boot(&at) || !idle(&at) {
            return Ok((at, false));
        }
        remove(&at).map_err(|error| error.to_string())?;
    }
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    let making = root.join(format!(".making-{name}-{}", std::process::id()));
    if making.exists() {
        let _ = remove(&making);
    }
    let deadline = Instant::now() + MAKE_TIMEOUT;
    let only = (!paths.is_empty()).then_some(paths);
    let written =
        crate::materialize::materialize(&repo.git, commit, only, &making, deadline, &mut || {})
            .map_err(|unmade| match unmade {
                crate::materialize::Unmade::TimedOut => format!(
                    "writing the tree took more than {}s",
                    MAKE_TIMEOUT.as_secs()
                ),
                crate::materialize::Unmade::Refused(why)
                | crate::materialize::Unmade::Failed(why) => why,
                crate::materialize::Unmade::DiskLow(low) => low.message(),
            })
            .and_then(|()| set_writable(&making, false).map_err(|error| error.to_string()));
    if let Err(why) = written {
        let _ = remove(&making);
        return Err(why);
    }
    match crate::durable::rename_dir(&making, &at) {
        Ok(()) => Ok((at, true)),
        // Another look of the same commit was done first: its folder is the same tree.
        Err(_) if at.is_dir() => {
            let _ = remove(&making);
            Ok((at, false))
        }
        Err(error) => {
            let _ = remove(&making);
            Err(error.to_string())
        }
    }
}

/// Removes every look in `root` but `keep` that no `bay look` has named for [`unused_for`] and
/// no process works in (a system that cannot list them keeps every look), and every folder a
/// stopped look left half written; returns the looks removed.
fn sweep(root: &Path, keep: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut ended = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) || name == keep {
            continue;
        }
        if name.starts_with(".making-") {
            if age(&path).is_some_and(|age| age >= MAKING_FOR) && idle(&path) {
                let _ = remove(&path);
            }
            continue;
        }
        let stamp = root.join(format!("{name}.used"));
        let unused = age(&stamp)
            .or_else(|| age(&path))
            .is_some_and(|age| age >= unused_for());
        if unused && idle(&path) && remove(&path).is_ok() {
            let _ = std::fs::remove_file(&stamp);
            ended.push(name);
        }
    }
    ended.sort();
    ended
}

/// `bay look [<rev>] [--paths <path>...] [--end]`.
#[must_use]
pub fn verb(dir: &Path, rev: Option<&str>, paths: &[String], end: bool) -> BayResult {
    let repo = match Repo::open_quick(dir) {
        Ok(repo) => repo,
        Err(why) => return BayResult::failed(why),
    };
    let commit = match resolve(&repo, rev) {
        Ok(commit) => commit,
        Err(why) => return BayResult::failed(format!("Nothing was done: {why}.")),
    };
    let root = root(&repo);
    // A process's working directory is read in its canonical form: so is the folder it is in.
    let _ = std::fs::create_dir_all(&root);
    let root = root.canonicalize().unwrap_or(root);
    let name = name(&commit, paths);
    if end {
        return end_look(&repo, &root, &name, &commit);
    }
    let (at, made) = match make(&repo, &root, &name, &commit, paths) {
        Ok(made) => made,
        Err(why) => return BayResult::failed(format!("Nothing was made: {why}.")),
    };
    let _ = std::fs::write(root.join(format!("{name}.used")), b"");
    let tree = repo
        .git
        .run(&["rev-parse", &format!("{commit}^{{tree}}")])
        .unwrap_or_default();
    let on_main = repo
        .git
        .run_status(&[
            "merge-base",
            "--is-ancestor",
            &commit,
            &repo.trunk_tracking_ref(),
        ])
        .is_ok_and(|(code, _, _)| code == 0);
    let ended = sweep(&root, &name);
    let paths = if paths.is_empty() {
        Value::Null
    } else {
        json!(paths)
    };
    BayResult::ok(json!({
        "look": at,
        "commit": commit,
        "tree": tree,
        "on_main": on_main,
        "paths": paths,
        "made": made,
        "ends": format!(
            "by bay look {commit} --end, or {} h after the last bay look of it while no process works in it",
            unused_for().as_secs() / 3600
        ),
        "ended_looks": ended,
    }))
}

/// `bay look <rev> --end`: removes the look unless a process other than this session's works in
/// it.
fn end_look(repo: &Repo, root: &Path, name: &str, commit: &str) -> BayResult {
    let at = root.join(name);
    if !at.is_dir() {
        return BayResult::ok(json!({"look": Value::Null, "commit": commit, "ended": false}));
    }
    match crate::agent_pid::others_in(&at, &repo.common_dir) {
        Some(others) if others.is_empty() => match remove(&at) {
            Ok(()) => {
                let _ = std::fs::remove_file(root.join(format!("{name}.used")));
                BayResult::ok(json!({"look": at, "commit": commit, "ended": true}))
            }
            Err(error) => BayResult::failed(format!("The look was not ended: {error}.")),
        },
        Some(others) => {
            let named: Vec<String> = others
                .iter()
                .take(3)
                .map(|(pid, name)| format!("{pid} {name}"))
                .collect();
            BayResult::failed(format!(
                "The look was not ended: {} process(es) work in it ({}).",
                others.len(),
                named.join(", ")
            ))
        }
        None => BayResult::failed(
            "The look was not ended: this system cannot list the processes that work in it.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::name;

    /// The same paths in any order, given twice or once, name one look.
    #[test]
    fn a_look_of_some_paths_is_named_by_the_set_of_them() {
        let commit = "a".repeat(40);
        let one = name(&commit, &["src/".to_owned(), "README.md".to_owned()]);
        let two = name(
            &commit,
            &["README.md".to_owned(), "src/".to_owned(), "src/".to_owned()],
        );
        assert_eq!(one, two);
        assert_ne!(one, name(&commit, &["src/".to_owned()]));
        assert_eq!(name(&commit, &[]), commit);
    }
}
