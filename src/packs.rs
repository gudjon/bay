//! G762 (seen 2026-11-16: "is this an antipattern?", a store of 7.4 GB in 624 packs, up from
//! 117 a day before). bay fetches its records far more often than a person, and each fetch that
//! brings more than a few objects writes a pack; its fetches start no auto maintenance (G685: a
//! detached repack per fetch once ran 556 git processes on one box), and a scheduled incremental
//! repack consolidates far slower than such fetches add packs. So a store bay fetches into grows
//! packs without bound, and every object lookup reads more pack indexes.
//!
//! Past [`PACK_LIMIT`] packs, the runner's pass and the status sweep start one
//! `git repack -d --geometric=2 --write-midx`: it merges only the small packs, so it stays cheap
//! and keeps the count near the logarithm of the store's size. One starts at most every
//! [`EVERY_S`] per store (a stamp in `bay/repack.stamp`), detached and at the lowest priority,
//! never in a command's path; it keeps every object. In a partial clone the hidden `bay tidy`
//! runs it, and then drops the copies that make each fetch copy again ([`tidy`], G1304).

use std::path::Path;
use std::process::{Command, Stdio};

pub mod tidy;

/// The compaction's own command, for `git`.
const REPACK: [&str; 5] = ["repack", "-d", "-q", "--geometric=2", "--write-midx"];

/// How many packs a store holds before bay compacts it.
pub const PACK_LIMIT: usize = 50;

/// The least time between two compactions of one store, in seconds.
const EVERY_S: u64 = 1800;

/// [`PACK_LIMIT`]; a test build honours `BAY_TEST_PACK_LIMIT`.
fn limit() -> usize {
    if crate::version::TEST_HOOKS
        && let Some(limit) = std::env::var("BAY_TEST_PACK_LIMIT")
            .ok()
            .and_then(|text| text.parse().ok())
    {
        return limit;
    }
    PACK_LIMIT
}

/// How many pack files the store at `common` holds, its half-written ones left out.
#[must_use]
pub fn count(common: &Path) -> usize {
    std::fs::read_dir(common.join("objects").join("pack")).map_or(0, |entries| {
        entries
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.ends_with(".pack") && !name.starts_with("tmp_")
            })
            .count()
    })
}

/// G1303: an unmarked pack at least this large is worth naming: each fetch that links into it can
/// copy that much again. Smaller ones (what this store wrote itself) cost nothing to notice.
const UNMARKED_BYTES: u64 = 50_000_000;

/// [`UNMARKED_BYTES`]; a test build honours `BAY_TEST_UNMARKED_BYTES`.
fn unmarked_bytes() -> u64 {
    if crate::version::TEST_HOOKS
        && let Some(least) = std::env::var("BAY_TEST_UNMARKED_BYTES")
            .ok()
            .and_then(|text| text.parse().ok())
    {
        return least;
    }
    UNMARKED_BYTES
}

/// The large packs of the partial clone at `common` that have no `.promisor` mark beside them,
/// each as the path of the mark it lacks. While one stands, Git copies its objects into a new
/// pack at each fetch that links to them, also when a marked pack holds them too (reproduced
/// 2026-12-24); with the mark there it stops, and a geometric repack joins the copies.
/// A smaller copy stays: Git also copies each file directly in a linked tree that is loose or in
/// an unmarked pack, marked or not (`list-objects.c` checks the mark on trees, not on blobs).
#[must_use]
pub fn unmarked(common: &Path) -> Vec<std::path::PathBuf> {
    let least = unmarked_bytes();
    let mut marks: Vec<_> = std::fs::read_dir(common.join("objects").join("pack"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let path = entry.path();
            path.extension().is_some_and(|ext| ext == "pack")
                && path.with_extension("idx").exists()
                && entry.metadata().is_ok_and(|meta| meta.len() >= least)
        })
        .map(|entry| entry.path().with_extension("promisor"))
        .filter(|mark| !mark.exists())
        .collect();
    marks.sort();
    marks
}

/// Starts one compaction of the store at `common` when it holds more than [`limit`] packs and
/// none started within [`EVERY_S`], and one packing of its refs past [`LOOSE_LIMIT`] loose refs
/// (G782). Best effort: any fault starts nothing.
pub fn bound(common: &Path) {
    refs_bound(common);
    if count(common) > limit() {
        repack(common);
    }
}

/// How many loose objects the clone of a talk home holds before bay compacts it.
const LOOSE_OBJECTS: usize = 2000;

/// [`LOOSE_OBJECTS`]; a test build honours `BAY_TEST_LOOSE_OBJECTS`.
fn loose_objects_limit() -> usize {
    if crate::version::TEST_HOOKS
        && let Some(limit) = std::env::var("BAY_TEST_LOOSE_OBJECTS")
            .ok()
            .and_then(|text| text.parse().ok())
    {
        return limit;
    }
    LOOSE_OBJECTS
}

/// About how many loose objects the store at `common` holds: Git's own estimate, one of its 256
/// folders counted.
fn loose_objects(common: &Path) -> usize {
    std::fs::read_dir(common.join("objects").join("17")).map_or(0, |files| files.count() * 256)
}

/// G1327 (a measurement, 2026-12-26: the clone of a talk home held 29,589 loose objects and no
/// pack, so each fetch and each push there read them all again, 0.24 s of a send of 0.7 s, against
/// 0.01 s once packed): [`bound`] for the clone of a talk home, whose fetches bring a few objects
/// at a time, which Git keeps loose. No runner and no status sweep reads that clone, so the
/// commands that use it start this.
pub fn bound_home(common: &Path) {
    bound(common);
    if loose_objects(common) > loose_objects_limit() {
        repack(common);
    }
}

/// Starts one compaction of the store at `common`, unless one started within [`EVERY_S`].
fn repack(common: &Path) {
    if !claim(common, "repack.stamp") {
        return;
    }
    let git_dir = common.display().to_string();
    if tidy::is_partial(common)
        && let Some(bay) = crate::update::own_binary()
        && let Some(bay) = bay.to_str()
    {
        start(bay, &["-C", git_dir.as_str(), "tidy"]);
        return;
    }
    let mut args = vec!["--git-dir", git_dir.as_str()];
    args.extend(REPACK);
    start("git", &args);
}

/// G782 (a measurement, 2026-11-18: one small fetch into a store of 120,000 refs took 28.7 s
/// with the refs loose, 1.6 s with them packed and 0.47 s packed with a commit-graph). Every
/// fetch reads each local ref first, and a loose ref is a file of its own. bay's fetches start
/// no auto maintenance (G685), so nothing packed the refs they wrote: a store held thousands
/// loose. Past [`LOOSE_LIMIT`] loose refs, at most every [`EVERY_S`] per store (a stamp in
/// `bay/pack-refs.stamp`, read before any count), one `git pack-refs --all` starts, detached
/// and at low priority; it keeps every ref. A store whose refs are a reftable compacts itself
/// and holds no loose ref.
pub const LOOSE_LIMIT: usize = 1000;

/// [`LOOSE_LIMIT`]; a test build honours `BAY_TEST_LOOSE_LIMIT`.
fn loose_limit() -> usize {
    if crate::version::TEST_HOOKS
        && let Some(limit) = std::env::var("BAY_TEST_LOOSE_LIMIT")
            .ok()
            .and_then(|text| text.parse().ok())
    {
        return limit;
    }
    LOOSE_LIMIT
}

/// How many loose refs the store at `common` holds under `refs/`, counting no further than
/// `most`.
#[must_use]
pub fn loose(common: &Path, most: usize) -> usize {
    let mut seen = 0;
    let mut dirs = vec![common.join("refs")];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => dirs.push(entry.path()),
                Ok(kind)
                    if kind.is_file()
                        && !entry.file_name().to_string_lossy().ends_with(".lock") =>
                {
                    seen += 1;
                    if seen > most {
                        return seen;
                    }
                }
                _ => {}
            }
        }
    }
    seen
}

/// Packs the refs of the store at `common` when they are loose past [`loose_limit`].
fn refs_bound(common: &Path) {
    if recent(common, "pack-refs.stamp") || loose(common, loose_limit()) <= loose_limit() {
        return;
    }
    if !claim(common, "pack-refs.stamp") {
        return;
    }
    let git_dir = common.display().to_string();
    start(
        "git",
        &["--git-dir", git_dir.as_str(), "pack-refs", "--all"],
    );
}

/// Whether the stamp `name` in the store's `bay` folder names a start within [`EVERY_S`].
fn recent(common: &Path, name: &str) -> bool {
    let now = crate::live::unix_now();
    std::fs::read_to_string(common.join("bay").join(name))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .is_some_and(|at| now.saturating_sub(at) < EVERY_S)
}

/// Takes the stamp `name` for a start now, unless one stands within [`EVERY_S`]. The stamp is
/// written before the start, so a second process that reads it starts none.
fn claim(common: &Path, name: &str) -> bool {
    let bay = common.join("bay");
    if recent(common, name) || std::fs::create_dir_all(&bay).is_err() {
        return false;
    }
    let stamp = bay.join(name);
    let tmp = stamp.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, crate::live::unix_now().to_string()).is_err()
        || crate::durable::rename(&tmp, &stamp).is_err()
    {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

/// Starts `<program> <args>` detached, at the lowest priority ([`low`]), with no input or output, as
/// a process this one never waits for ([`orphaned`]).
fn start(program: &str, args: &[&str]) {
    let mut cmd = orphaned(low(program, args, ionice()));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::platform::detach(&mut cmd);
    if let Ok(child) = cmd.spawn() {
        crate::platform::reap(child);
    }
}

/// G1080 (seen 2026-12-06: a runner held one `git` zombie for ten
/// days): on Unix, `cmd` behind a shell that starts it in the background and exits at once;
/// elsewhere `cmd` itself. A runner moves to a new binary in place, under the same pid
/// (`executor::reexec`), and the new binary never waits for the old one's children, so a
/// compaction that ended after such a move stayed a zombie for the runner's whole life. Behind
/// the shell it is never this process's child: init, or the session's subreaper, waits for it.
fn orphaned(cmd: Command) -> Command {
    if !cfg!(unix) {
        return cmd;
    }
    let mut sh = Command::new("sh");
    sh.args(["-c", "\"$@\" &", "sh"])
        .arg(cmd.get_program())
        .args(cmd.get_args());
    sh
}

/// (Seen 2026-12-02: a geometric repack at nice 10 took 161 % CPU for
/// 15 s on a box whose own work was in a measured window, load 54): the command [`start`] runs.
/// On Unix `nice -n 19`, and with `ionice` on the system the idle I/O class too (`ionice -c3`),
/// so a compaction takes only the time the box leaves over; elsewhere the bare program.
fn low(program: &str, args: &[&str], ionice: bool) -> Command {
    if cfg!(unix) {
        let mut nice = Command::new("nice");
        nice.args(["-n", "19"]);
        if ionice {
            nice.args(["ionice", "-c3"]);
        }
        nice.arg(program).args(args);
        nice
    } else {
        let mut bare = Command::new(program);
        bare.args(args);
        bare
    }
}

/// Whether `ionice` is on this process's `PATH` (Linux's util-linux; macOS has none).
fn ionice() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("ionice").is_file()))
}

#[cfg(test)]
mod tests {
    /// A compaction starts at nice 19, in the idle I/O class where the system has one.
    #[test]
    fn a_compaction_starts_at_the_lowest_priority() {
        let argv = |ionice: bool| {
            let cmd = super::low("git", &["repack", "-d"], ionice);
            let mut argv = vec![cmd.get_program().to_string_lossy().into_owned()];
            argv.extend(cmd.get_args().map(|arg| arg.to_string_lossy().into_owned()));
            argv
        };
        if cfg!(unix) {
            assert_eq!(
                argv(true),
                ["nice", "-n", "19", "ionice", "-c3", "git", "repack", "-d"]
            );
            assert_eq!(argv(false), ["nice", "-n", "19", "git", "repack", "-d"]);
        } else {
            assert_eq!(argv(true), ["git", "repack", "-d"]);
        }
    }

    /// G1080: a compaction is never this process's child, so no move to a new
    /// binary in place leaves it a zombie.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_compaction_is_never_a_child_of_the_process_that_starts_it() {
        let out = std::env::temp_dir().join(format!("bay-g1080-{}", std::process::id()));
        let _ = std::fs::remove_file(&out);
        // The command's parent, read once the shell that started it has ended: the fourth
        // field of its stat line.
        let mut inner = std::process::Command::new("sh");
        inner.args([
            "-c",
            "sleep 1; cut -d ' ' -f 4 /proc/$$/stat > \"$0.tmp\" && mv \"$0.tmp\" \"$0\"",
            out.to_str().unwrap(),
        ]);
        assert!(super::orphaned(inner).status().unwrap().success());
        let started = std::time::Instant::now();
        while !out.exists() && started.elapsed() < std::time::Duration::from_secs(20) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let parent = std::fs::read_to_string(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        assert_ne!(parent.trim(), std::process::id().to_string(), "{parent}");
    }
}
