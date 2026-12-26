//! G1304 (measured 2026-12-24 and proven 2026-12-26): why a partial clone's packs grew by the
//! same objects at each fetch, and the compaction that ends it.
//!
//! A pack Git fetched into a partial clone has a `.promisor` mark beside it. What the clone
//! wrote itself (a commit, a record, a geometric repack of either) has none. At each fetch that
//! links to an unmarked object, Git copies that object, and all it reaches, into the new marked
//! pack, also when a marked pack holds it already: it finds the unmarked copy first. A runner's
//! store paid 20 to 30 s of `git pack-objects` a check for that.
//!
//! So after the geometric repack, the objects of the unmarked packs that a marked pack holds too
//! are dropped from the unmarked side: one new pack takes what only the unmarked packs hold (an
//! unpushed commit), the multi-pack index is written without the old ones, and then they are
//! deleted. Every object stays in the store at every moment, so a run that is killed leaves
//! copies and loses nothing. A pack with a `.keep` or a `.mtimes` beside it (a cruft pack) stays
//! as it is, and so does one larger than [`MOST_BYTES`].

use std::collections::HashSet;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// The largest unmarked pack one run rewrites: a larger one costs more than its copies do, and
/// doctor names it.
const MOST_BYTES: u64 = 200_000_000;

/// The files Git keeps beside a pack, the index first: a pack without its index is not read.
const BESIDE: [&str; 4] = ["idx", "rev", "bitmap", "pack"];

/// The packs of one store by name (`pack-<hash>`), as one listing of its folder found them.
#[derive(Default)]
struct Packs {
    /// Fetched: a `.promisor` mark stands beside it.
    marked: Vec<String>,
    /// Written here, and small enough to write again.
    own: Vec<String>,
    /// Every pack that has an index.
    all: Vec<String>,
}

fn packs(dir: &Path) -> Packs {
    let mut found = Packs::default();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let beside = |ext: &str| path.with_extension(ext).exists();
        // The index is written last, so a pack that has one has its mark too.
        if path.extension().is_none_or(|ext| ext != "pack") || !beside("idx") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        found.all.push(name.to_owned());
        if beside("promisor") {
            found.marked.push(name.to_owned());
        } else if !beside("keep")
            && !beside("mtimes")
            && entry.metadata().is_ok_and(|meta| meta.len() <= MOST_BYTES)
        {
            found.own.push(name.to_owned());
        }
    }
    found
}

/// Runs `git <args>` on the store at `common` with `input`, and answers what it printed, or
/// `None` when it failed. It fetches nothing: an absent object is the remote's to keep.
fn git(common: &Path, args: &[&str], input: &str) -> Option<String> {
    let mut child = Command::new("git")
        .arg("--git-dir")
        .arg(common)
        .args(args)
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let sent = child.stdin.take()?.write_all(input.as_bytes());
    let output = child.wait_with_output().ok()?;
    if sent.is_err() || !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// Whether the store at `common` is a partial clone.
#[must_use]
pub fn is_partial(common: &Path) -> bool {
    git(
        common,
        &[
            "config",
            "--get-regexp",
            r"^(extensions\.partialclone|remote\..*\.promisor)$",
        ],
        "",
    )
    .is_some()
}

/// The whole compaction of a partial clone, as the hidden `bay tidy` runs it: the geometric
/// repack, then the copies ([`drop_copies`]).
pub fn run(common: &Path) {
    if git(common, &super::REPACK, "").is_some() {
        drop_copies(common);
    }
}

/// Drops from the unmarked packs what a marked pack holds too. Best effort: a step that fails
/// ends it, with every object still in the store.
fn drop_copies(common: &Path) {
    let dir = common.join("objects").join("pack");
    // A chain of indexes is another tool's: this one writes a single index.
    if dir.join("multi-pack-index.d").exists() {
        return;
    }
    let found = packs(&dir);
    if found.own.is_empty() || found.marked.is_empty() {
        return;
    }
    let mut input = String::new();
    for name in &found.own {
        input.extend([name.as_str(), ".pack\n"]);
    }
    for name in &found.marked {
        input.extend(["^", name.as_str(), ".pack\n"]);
    }
    let Some(prefix) = dir.join("pack").to_str().map(str::to_owned) else {
        return;
    };
    let args = [
        "pack-objects",
        "-q",
        "--non-empty",
        "--stdin-packs",
        prefix.as_str(),
    ];
    let Some(written) = git(common, &args, &input) else {
        return;
    };
    // A pack that held no copy can be written again under its own name: that one stays.
    let kept: HashSet<String> = written
        .split_whitespace()
        .map(|hash| format!("pack-{hash}"))
        .collect();
    let old: Vec<&String> = found
        .own
        .iter()
        .filter(|name| !kept.contains(*name))
        .collect();
    if old.is_empty() {
        return;
    }
    let mut indexed = String::new();
    for name in found.all.iter().filter(|name| !old.contains(name)) {
        indexed.extend([name.as_str(), ".idx\n"]);
    }
    for name in kept.iter().filter(|name| !found.all.contains(name)) {
        indexed.extend([name.as_str(), ".idx\n"]);
    }
    let write = ["multi-pack-index", "write", "--stdin-packs"];
    if git(common, &write, &indexed).is_none() {
        return;
    }
    for name in old {
        for ext in BESIDE {
            let _ = std::fs::remove_file(dir.join(format!("{name}.{ext}")));
        }
    }
}
