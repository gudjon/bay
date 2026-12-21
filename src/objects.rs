//! One object store per machine (G1255): `bay objects`.
//!
//! The user's ruling (2026-12-21, step 4 of four): "Each clone borrows from one store on the
//! machine, and only that store fetches. First I'd test the known risk: a cleanup in the shared
//! store must never delete objects that another clone still needs." This module is the first
//! half: the borrowing, and a cleanup that keeps that rule. The fetch through the store comes
//! after it.
//!
//! The store is a bare repository at `<bay data>/objects/<format>.git` (`$XDG_DATA_HOME/bay`,
//! else `~/.local/share/bay`), one for each object format: SHA-1 and SHA-256 objects cannot
//! share a store. A clone borrows from it through `objects/info/alternates`, and the store names
//! the common directory of each borrower in `bay.borrower`. Git's own cleanup never runs there
//! (`gc.auto = 0`, `gc.pruneExpire = never`); only `bay objects prune` deletes.
//!
//! Rule D: before a prune, the store holds, under refs of its own, everything each borrower
//! reaches as `git gc` there counts it: its refs (`refs/borrowers/<id>/`), and the commits that
//! only its reflogs or the `HEAD` of a worktree reach and the objects that only an index names
//! (`refs/bay-held/<id>/`). A borrower that bay cannot read blocks the prune with
//! `BORROWER_UNREADABLE`, and nothing is deleted. An object younger than [`PRUNE_EXPIRE`] stays
//! whatever reaches it.
//!
//! A local `git clone` of a borrower copies its alternates, so the new clone borrows too, with no
//! registration: `bay doctor` there names it, and `bay objects join` registers it.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::git::{Git, GitError};
use crate::result::{BayResult, Reason};

/// The store's config key that marks it as bay's object store.
const MARK: &str = "bay.objectsStore";
/// The store's config key with one value for each borrower: its common directory.
const BORROWER: &str = "bay.borrower";
/// How old an object that no borrower reaches must be before a prune deletes it: Git's default.
pub const PRUNE_EXPIRE: &str = "2.weeks.ago";
/// The bound of one call that copies, walks or repacks a whole store.
const LONG: Duration = Duration::from_hours(3);
/// The object formats Git knows, each with a store of its own.
const FORMATS: [&str; 2] = ["sha1", "sha256"];
/// What the store's fetch runs in the borrower, so it may ask for an object no ref names.
const UPLOAD_ANY: &str = "git -c uploadpack.allowAnySHA1InWant=true upload-pack";

/// The store for `format` on this machine; an error when neither `XDG_DATA_HOME` nor `HOME` is
/// set.
fn store_path(format: &str) -> Result<PathBuf, String> {
    crate::update::data_dir()
        .map(|data| data.join("objects").join(format!("{format}.git")))
        .ok_or_else(|| "neither XDG_DATA_HOME nor HOME is set".to_owned())
}

fn message(error: &GitError) -> String {
    error.message()
}

/// `path` as the file system resolves it, or as given when it cannot.
fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The store's lock, held while the returned file lives: one `bay objects` command at a time
/// for each store. It waits for the one that holds it.
fn lock(store: &Path) -> Result<File, String> {
    let path = store.with_extension("lock");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot make {}: {error}", parent.display()))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    file.lock()
        .map_err(|error| format!("cannot lock {}: {error}", path.display()))?;
    Ok(file)
}

/// The store at `store`, made with `format` when it is missing. Call it under the store's lock.
fn ensure_store(store: &Path, format: &str) -> Result<Git, String> {
    if !store.join("HEAD").is_file() {
        std::fs::create_dir_all(store)
            .map_err(|error| format!("cannot make {}: {error}", store.display()))?;
        let format_arg = format!("--object-format={format}");
        let dir = store.display().to_string();
        Git::new(store)
            .run(&["init", "--bare", "-q", &format_arg, &dir])
            .map_err(|error| message(&error))?;
        let git = Git::new(store);
        let hooks = store.join("hooks").display().to_string();
        for (key, value) in [
            ("gc.auto", "0"),
            ("gc.pruneExpire", "never"),
            ("maintenance.auto", "false"),
            // Each fetch keeps a pack, so a clone's repack finds every borrowed object packed and
            // deletes its own loose copies.
            ("fetch.unpackLimit", "1"),
            ("core.logAllRefUpdates", "false"),
            ("core.hooksPath", hooks.as_str()),
            (MARK, "true"),
        ] {
            git.run(&["config", key, value])
                .map_err(|error| message(&error))?;
        }
    }
    let git = Git::new(store);
    if git.config_get(MARK).ok().flatten().as_deref() != Some("true") {
        return Err(format!("{} is no bay object store", store.display()));
    }
    Ok(git)
}

/// A clone that borrows, or may: its handle, and its common and object directories as real paths.
struct Borrower {
    git: Git,
    common: PathBuf,
    objects: PathBuf,
    format: String,
}

fn borrower_at(dir: &Path) -> Result<Borrower, String> {
    let git = Git::new(dir);
    let common = git.common_dir().map_err(|error| message(&error))?;
    let objects = git
        .run(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ])
        .map_err(|error| message(&error))?;
    let format = git
        .run(&["rev-parse", "--show-object-format"])
        .map_err(|error| message(&error))?;
    Ok(Borrower {
        git,
        common: real(Path::new(&common)),
        objects: real(Path::new(&objects)),
        format,
    })
}

/// The name of a borrower's refs in the store: 16 hex digits of the SHA-256 of its path.
fn id_of(borrower: &Path) -> String {
    let hex = crate::agent_settings::hex(&Sha256::digest(borrower.display().to_string()));
    hex[..16].to_owned()
}

fn alternates_file(objects: &Path) -> PathBuf {
    objects.join("info").join("alternates")
}

/// The lines of an alternates file, its comments and blank lines left out.
fn alternates(objects: &Path) -> Vec<String> {
    std::fs::read_to_string(alternates_file(objects)).map_or_else(
        |_| Vec::new(),
        |text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_owned)
                .collect()
        },
    )
}

/// One alternates line as a real path; a relative line is relative to `objects`.
fn resolve(objects: &Path, line: &str) -> PathBuf {
    real(&objects.join(line))
}

/// Writes the alternates file whole, through a rename, or removes it when `lines` is empty.
fn write_alternates(objects: &Path, lines: &[String]) -> Result<(), String> {
    let file = alternates_file(objects);
    if lines.is_empty() {
        return match std::fs::remove_file(&file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("cannot remove {}: {error}", file.display()))
            }
            _ => Ok(()),
        };
    }
    let info = objects.join("info");
    std::fs::create_dir_all(&info)
        .map_err(|error| format!("cannot make {}: {error}", info.display()))?;
    let temporary = info.join(format!("alternates.bay-{}", std::process::id()));
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(&temporary, text)
        .and_then(|()| crate::durable::rename(&temporary, &file))
        .map_err(|error| format!("cannot write {}: {error}", file.display()))
}

/// The borrowers the store names.
fn borrowers(store: &Git) -> Vec<PathBuf> {
    store
        .config_get_all(BORROWER)
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

/// Names `borrower` in the store; `true` when it was not named yet.
fn register(store: &Git, borrower: &Path) -> Result<bool, String> {
    if borrowers(store).iter().any(|named| named == borrower) {
        return Ok(false);
    }
    let path = borrower.display().to_string();
    store
        .run(&["config", "--add", BORROWER, &path])
        .map_err(|error| message(&error))?;
    Ok(true)
}

/// Deletes every ref under `prefix` in the store whose last part `keep` does not accept.
fn delete_refs(store: &Git, prefix: &str, keep: impl Fn(&str) -> bool) -> Result<(), String> {
    let listed = store
        .run(&["for-each-ref", "--format=%(refname)", prefix])
        .map_err(|error| message(&error))?;
    let input = listed
        .lines()
        .filter(|name| !keep(name.rsplit('/').next().unwrap_or_default()))
        .fold(String::new(), |mut out, name| {
            let _ = writeln!(out, "delete {name}");
            out
        });
    if input.is_empty() {
        return Ok(());
    }
    store
        .run_bytes_for(
            &["update-ref", "--stdin"],
            &[],
            Some(input.as_bytes()),
            LONG,
        )
        .map(drop)
        .map_err(|error| message(&error))
}

/// Takes `borrower` off the store: its name, its refs and what they held.
fn unregister(store: &Git, borrower: &Path) -> Result<(), String> {
    let path = borrower.display().to_string();
    let (code, _, err) = store
        .run_status(&["config", "--unset-all", "--fixed-value", BORROWER, &path])
        .map_err(|error| message(&error))?;
    // 5: the store did not name it.
    if code != 0 && code != 5 {
        return Err(format!("cannot take {path} off the store: {err}"));
    }
    let id = id_of(borrower);
    delete_refs(store, &format!("refs/borrowers/{id}/"), |_| false)?;
    delete_refs(store, &format!("refs/bay-held/{id}/"), |_| false)
}

/// Rule D's hold of one borrower: the store takes its refs, and every object that only its
/// reflogs, the `HEAD` of one of its worktrees or one of its indexes reaches, under refs of its
/// own. Returns how many objects it holds by the second kind; an error says why the borrower
/// cannot be read.
fn refresh(store: &Git, borrower: &Path) -> Result<usize, String> {
    if !borrower.join("objects").is_dir() {
        return Err(format!("{} is gone", borrower.display()));
    }
    let id = id_of(borrower);
    let source = borrower.display().to_string();
    let refs = format!("+refs/*:refs/borrowers/{id}/*");
    let fetch = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head"];
    let mut args = fetch.to_vec();
    args.extend(["--prune", source.as_str(), refs.as_str()]);
    let (code, _, err) = store
        .run_status_for(&args, LONG)
        .map_err(|error| message(&error))?;
    if code != 0 {
        return Err(format!("its refs could not be copied: {}", err.trim()));
    }
    let have = store
        .run(&[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/borrowers/{id}/"),
        ])
        .map_err(|error| message(&error))?;
    let held = held(&Git::new(borrower), &have)?;
    if !held.is_empty() {
        let input = held.iter().fold(String::new(), |mut out, oid| {
            let _ = writeln!(out, "{oid}:refs/bay-held/{id}/{oid}");
            out
        });
        let mut args = fetch.to_vec();
        args.extend(["--upload-pack", UPLOAD_ANY, "--stdin", source.as_str()]);
        store
            .run_bytes_for(&args, &[], Some(input.as_bytes()), LONG)
            .map_err(|error| format!("its other objects could not be held: {}", message(&error)))?;
    }
    delete_refs(store, &format!("refs/bay-held/{id}/"), |oid| {
        held.contains(oid)
    })?;
    let (code, _, err) = store
        .run_status_for(&["pack-refs", "--all"], LONG)
        .map_err(|error| message(&error))?;
    if code != 0 {
        return Err(format!(
            "the store's refs could not be packed: {}",
            err.trim()
        ));
    }
    Ok(held.len())
}

/// What a borrower reaches that `have` (the objects the store's copy of its refs names) does
/// not, as `git gc` there counts it: the tips of the commits only its reflogs and its
/// worktrees' `HEAD`s reach, and the objects only its indexes name.
fn held(borrower: &Git, have: &str) -> Result<BTreeSet<String>, String> {
    let walk = |args: &[&str], input: &str| {
        borrower
            .run_bytes_for(args, &[], Some(input.as_bytes()), LONG)
            .map(|out| String::from_utf8_lossy(&out).into_owned())
            .map_err(|error| format!("it could not be read: {}", message(&error)))
    };
    let mut not = have.split_whitespace().fold(String::new(), |mut out, oid| {
        let _ = writeln!(out, "^{oid}");
        out
    });
    let commits = walk(
        &["rev-list", "--parents", "--all", "--reflog", "--stdin"],
        &not,
    )?;
    let mut seen = BTreeSet::new();
    let mut parents = BTreeSet::new();
    for line in commits.lines() {
        let mut words = line.split_whitespace();
        if let Some(commit) = words.next() {
            seen.insert(commit.to_owned());
            parents.extend(words.map(str::to_owned));
        }
    }
    let mut held: BTreeSet<String> = seen.difference(&parents).cloned().collect();
    for oid in &held {
        let _ = writeln!(not, "^{oid}");
    }
    // Aggressive edges mark the whole tree of each excluded tip as reached: plain `--objects`
    // lists each index entry the tips already reach, a held ref per tracked file.
    let indexed = walk(
        &[
            "rev-list",
            "--objects-edge-aggressive",
            "--no-object-names",
            "--indexed-objects",
            "--stdin",
        ],
        &not,
    )?;
    held.extend(
        indexed
            .split_whitespace()
            .filter(|oid| !oid.starts_with('-'))
            .map(str::to_owned),
    );
    Ok(held)
}

/// The size of a repository's own objects, in KiB, loose and packed (`git count-objects -v`).
fn size_kib(git: &Git) -> u64 {
    git.run(&["count-objects", "-v"]).map_or(0, |out| {
        out.lines()
            .filter_map(|line| {
                line.strip_prefix("size: ")
                    .or_else(|| line.strip_prefix("size-pack: "))
            })
            .filter_map(|number| number.trim().parse::<u64>().ok())
            .sum()
    })
}

/// `bay objects join`, run in `dir`.
#[must_use]
pub fn join(dir: &Path) -> BayResult {
    join_in(dir).unwrap_or_else(BayResult::failed)
}

fn join_in(dir: &Path) -> Result<BayResult, String> {
    let borrower = borrower_at(dir)?;
    let git = &borrower.git;
    if git
        .run(&["rev-parse", "--is-shallow-repository"])
        .map_err(|error| message(&error))?
        == "true"
    {
        return Err(
            "a shallow clone cannot borrow: the store would lack the history it cuts off"
                .to_owned(),
        );
    }
    let (code, promisors, _) = git
        .run_status(&[
            "config",
            "--type=bool",
            "--get-regexp",
            r"^remote\..*\.promisor$",
        ])
        .map_err(|error| message(&error))?;
    let partial = git
        .config_get("extensions.partialclone")
        .ok()
        .flatten()
        .is_some()
        || (code == 0 && promisors.lines().any(|line| line.ends_with(" true")));
    if partial {
        return Err(
            "a partial clone cannot borrow: the store would lack the objects it leaves out"
                .to_owned(),
        );
    }
    let store_path = store_path(&borrower.format)?;
    let _lock = lock(&store_path)?;
    let store = ensure_store(&store_path, &borrower.format)?;
    let store_objects = real(&store_path.join("objects"));
    if store_objects == borrower.objects {
        return Err("this is the machine's object store itself".to_owned());
    }
    let lines = alternates(&borrower.objects);
    let mut named = false;
    for line in &lines {
        if resolve(&borrower.objects, line) == store_objects {
            named = true;
        } else {
            return Err(format!(
                "it borrows from {line} already, and a clone borrows from one store"
            ));
        }
    }
    let before = size_kib(git);
    let new = register(&store, &borrower.common)?;
    let held = match refresh(&store, &borrower.common) {
        Ok(held) => held,
        Err(why) => {
            if new {
                let _ = unregister(&store, &borrower.common);
            }
            return Err(format!(
                "the store could not hold this clone's objects: {why}"
            ));
        }
    };
    if !named {
        let mut next = lines.clone();
        next.push(store_objects.display().to_string());
        write_alternates(&borrower.objects, &next)?;
    }
    let (code, _, err) = git
        .run_status_for(&["repack", "-a", "-d", "-l", "--cruft", "-q"], LONG)
        .map_err(|error| message(&error))?;
    if code != 0 {
        return Err(format!(
            "it borrows now, but its repack failed, so it keeps its own copies too: {}",
            err.trim()
        ));
    }
    Ok(BayResult::ok(json!({
        "store": store_path.display().to_string(),
        "borrower": borrower.common.display().to_string(),
        "held": held,
        "kib_before": before,
        "kib_after": size_kib(git),
    })))
}

/// `bay objects leave`, run in `dir`, for the borrower at `path` when one is given.
#[must_use]
pub fn leave(dir: &Path, path: Option<&Path>) -> BayResult {
    leave_in(path.unwrap_or(dir)).unwrap_or_else(BayResult::failed)
}

fn leave_in(target: &Path) -> Result<BayResult, String> {
    if !target.exists() {
        return forget(target);
    }
    let borrower = borrower_at(target)?;
    let store_path = store_path(&borrower.format)?;
    let store_objects = real(&store_path.join("objects"));
    let lines = alternates(&borrower.objects);
    let rest: Vec<String> = lines
        .iter()
        .filter(|line| resolve(&borrower.objects, line) != store_objects)
        .cloned()
        .collect();
    let left = borrower.common.display().to_string();
    if !store_path.join("HEAD").is_file() {
        return Ok(BayResult::ok(json!({"left": left, "borrowed": false})));
    }
    let _lock = lock(&store_path)?;
    let store = Git::new(&store_path);
    if rest.len() == lines.len() {
        unregister(&store, &borrower.common)?;
        return Ok(BayResult::ok(json!({"left": left, "borrowed": false})));
    }
    let git = &borrower.git;
    let (code, _, err) = git
        .run_status_for(&["repack", "-a", "-d", "--cruft", "-q"], LONG)
        .map_err(|error| message(&error))?;
    if code != 0 {
        return Err(format!(
            "the copy of its objects failed, so it still borrows: {}",
            err.trim()
        ));
    }
    write_alternates(&borrower.objects, &rest)?;
    let (code, _, err) = git
        .run_status_for(
            &[
                "rev-list",
                "--objects",
                "--all",
                "--reflog",
                "--indexed-objects",
                "--quiet",
            ],
            LONG,
        )
        .map_err(|error| message(&error))?;
    if code != 0 {
        write_alternates(&borrower.objects, &lines)?;
        return Err(format!(
            "it lacked objects without the store, so it still borrows: {}",
            err.trim()
        ));
    }
    unregister(&store, &borrower.common)?;
    Ok(BayResult::ok(json!({
        "left": left,
        "store": store_path.display().to_string(),
        "kib_after": size_kib(git),
    })))
}

/// A borrower that is gone: only its name, its refs and what they held, in each store. The path
/// is its common directory or the work tree around it.
fn forget(target: &Path) -> Result<BayResult, String> {
    let target = std::path::absolute(target)
        .map_err(|error| format!("cannot read the path {}: {error}", target.display()))?;
    let named_as = [target.clone(), target.join(".git")];
    let mut stores = Vec::new();
    for format in FORMATS {
        let store_path = store_path(format)?;
        if !store_path.join("HEAD").is_file() {
            continue;
        }
        let _lock = lock(&store_path)?;
        let store = Git::new(&store_path);
        for named in borrowers(&store) {
            if named_as.contains(&named) {
                unregister(&store, &named)?;
                stores.push(store_path.display().to_string());
            }
        }
    }
    if stores.is_empty() {
        return Err(format!(
            "{} is not there, and no object store of this machine names it",
            target.display()
        ));
    }
    Ok(BayResult::ok(json!({
        "left": target.display().to_string(),
        "gone": true,
        "stores": stores,
    })))
}

/// `bay objects prune`: in each store of this machine, rule D's hold of every borrower, then
/// `git gc` deletes what nothing holds and is older than [`PRUNE_EXPIRE`].
#[must_use]
pub fn prune() -> BayResult {
    prune_all().unwrap_or_else(BayResult::failed)
}

fn prune_all() -> Result<BayResult, String> {
    let mut pruned = Vec::new();
    for format in FORMATS {
        let store_path = store_path(format)?;
        if !store_path.join("HEAD").is_file() {
            continue;
        }
        let _lock = lock(&store_path)?;
        let store = ensure_store(&store_path, format)?;
        let named = borrowers(&store);
        let mut unreadable = Vec::new();
        for borrower in &named {
            if let Err(why) = refresh(&store, borrower) {
                unreadable.push(json!({"path": borrower.display().to_string(), "why": why}));
            }
        }
        if !unreadable.is_empty() {
            return Ok(
                BayResult::blocked(Reason::BorrowerUnreadable).with_detail(json!({
                    "store": store_path.display().to_string(),
                    "unreadable": unreadable,
                    "pruned": pruned,
                })),
            );
        }
        let before = size_kib(&store);
        let expire = format!("--prune={PRUNE_EXPIRE}");
        let (code, _, err) = store
            .run_status_for(&["gc", "--quiet", "--cruft", &expire], LONG)
            .map_err(|error| message(&error))?;
        if code != 0 {
            return Err(format!(
                "git gc in {} failed: {}",
                store_path.display(),
                err.trim()
            ));
        }
        pruned.push(json!({
            "store": store_path.display().to_string(),
            "borrowers": named.len(),
            "kib_before": before,
            "kib_after": size_kib(&store),
        }));
    }
    Ok(BayResult::ok(
        json!({"pruned": pruned, "expire": PRUNE_EXPIRE}),
    ))
}

/// `bay doctor`'s `objects` row, for a clone that borrows from a bay object store only.
#[must_use]
pub fn row(git: &Git) -> Option<Value> {
    let borrower = borrower_at(git.dir()).ok()?;
    for line in alternates(&borrower.objects) {
        let target = resolve(&borrower.objects, &line);
        let Some(store_dir) = target.parent() else {
            continue;
        };
        let store = Git::new(store_dir);
        if store.config_get(MARK).ok().flatten().as_deref() != Some("true") {
            continue;
        }
        let path = store_dir.display().to_string();
        return Some(if borrowers(&store).contains(&borrower.common) {
            json!({"name": "objects", "state": "green", "store": path})
        } else {
            json!({"name": "objects", "state": "degraded", "store": path,
                "note": "this clone borrows from the machine's object store with no registration, so a prune there can delete objects it needs",
                "recovery": "bay objects join"})
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{alternates, id_of, write_alternates};
    use std::path::Path;

    /// GIVEN one path
    /// WHEN its id is taken twice, and the id of another path once
    /// THEN the two ids of the one path are equal, 16 hex digits, and the other path's differs.
    #[test]
    fn a_borrower_id_is_16_hex_digits_of_its_path() {
        let one = id_of(Path::new("/srv/a/.git"));
        assert_eq!(one, id_of(Path::new("/srv/a/.git")));
        assert_eq!(one.len(), 16);
        assert!(one.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(one, id_of(Path::new("/srv/b/.git")));
    }

    /// GIVEN an alternates file with a comment, a blank line and two paths
    /// WHEN it is read, written back without one path, then written with none
    /// THEN the read lists the two paths, the second read the one left, and no file stays.
    #[test]
    fn alternates_are_read_and_written_whole() {
        let dir = tempfile::tempdir().unwrap();
        let objects = dir.path();
        std::fs::create_dir_all(objects.join("info")).unwrap();
        std::fs::write(
            objects.join("info/alternates"),
            "# a comment\n\n/a/objects\n/b/objects\n",
        )
        .unwrap();
        assert_eq!(alternates(objects), ["/a/objects", "/b/objects"]);
        write_alternates(objects, &["/b/objects".to_owned()]).unwrap();
        assert_eq!(alternates(objects), ["/b/objects"]);
        write_alternates(objects, &[]).unwrap();
        assert!(!objects.join("info/alternates").exists());
    }
}
