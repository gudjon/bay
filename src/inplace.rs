//! G1152 (OE-26-12-01 AC3: on a box whose origin shares the runner's disk, a landing's push step
//! took p50 1.1 s and p90 1.4 s, against a bar of 0.5 s and 1.0 s; at the same load a probe moved
//! the same refs in 0.22 s with an object copy and one ref transaction, so the time was the push's
//! own processes and the two hooks it starts). A landing whose push goes to a bare origin on this
//! machine, one that sends none of the pushed refs to its hosted remote before it takes them
//! ([`crate::origin::sends_any`]), moves the refs in place: the objects the origin lacks are
//! linked into it, the origin's own judge ([`crate::host::judge_push`]) judges the push in this
//! process, and the refs move in one transaction that checks each old value. When anything before
//! that transaction does not hold, the push goes as before, and its own words answer it.
//!
//! G1184: a landing whose push goes to a bay origin over ssh moves the refs on the origin's own
//! machine in the same way ([`ssh`]): `bay host take` there takes the objects and the moves, and
//! judges and moves them as this module does here.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::git::Git;
use crate::repo::Repo;

pub mod ssh;

/// The reflog message of a ref a landing moved in place.
pub const MESSAGE: &str = "bay: landed in place";

/// How a landing's push went ([`land`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Moved {
    /// The refs moved in place.
    InPlace,
    /// The origin's judge did not answer within the hook's bound: the landing is refused with
    /// the hook's words.
    Refused(String),
    /// The push goes as before. The reason, or `None` when no origin on this machine takes it.
    Push(Option<String>),
}

/// One ref a push moves.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Move {
    name: String,
    /// The new value as the push names it (an object id, or a ref of the pushing store);
    /// `None` deletes the ref.
    source: Option<String>,
    /// The spec carries `+`.
    forced: bool,
}

/// The words of a landing's push (step 6 of [`crate::publish`]).
#[derive(Debug, PartialEq, Eq)]
struct Words<'a> {
    remote: &'a str,
    moves: Vec<Move>,
    /// Each `--force-with-lease` by its ref: the value it expects, `None` for no ref.
    leases: BTreeMap<String, Option<String>>,
}

/// Reads a push's words. `None` for any word this module does not move in place: such a push
/// goes as before.
fn words<'a>(args: &[&'a str]) -> Option<Words<'a>> {
    let ("push", rest) = args.split_first().map(|(first, rest)| (*first, rest))? else {
        return None;
    };
    let mut atomic = false;
    let mut leases = BTreeMap::new();
    let mut remote = None;
    let mut moves: Vec<Move> = Vec::new();
    for word in rest {
        if remote.is_none() {
            match *word {
                "-q" => continue,
                "--atomic" => {
                    atomic = true;
                    continue;
                }
                _ => {}
            }
            if let Some(lease) = word.strip_prefix("--force-with-lease=") {
                let (name, expect) = lease.split_once(':')?;
                if !name.starts_with("refs/") {
                    return None;
                }
                let expect = match expect {
                    "" => None,
                    oid if crate::compact::is_object_id(oid) => Some(oid.to_owned()),
                    _ => return None,
                };
                leases.insert(name.to_owned(), expect);
                continue;
            }
            if word.starts_with('-') || word.is_empty() {
                return None;
            }
            remote = Some(*word);
            continue;
        }
        let (forced, spec) = word
            .strip_prefix('+')
            .map_or((false, *word), |spec| (true, spec));
        let (source, name) = spec.split_once(':')?;
        let named = |text: &str| text.starts_with("refs/") && !text.contains(':');
        if !named(name) || moves.iter().any(|seen| seen.name == name) {
            return None;
        }
        let source = match source {
            "" => None,
            text if crate::compact::is_object_id(text) || named(text) => Some(text.to_owned()),
            _ => return None,
        };
        moves.push(Move {
            name: name.to_owned(),
            source,
            forced,
        });
    }
    (atomic && !moves.is_empty()).then_some(Words {
        remote: remote?,
        moves,
        leases,
    })
}

/// A ref the transaction moves: its name, the origin's value now and its new value
/// (`None` is no ref).
type Update = (String, Option<String>, Option<String>);

/// One ref a landing moves, its new value read in the pushing store. `Option<Option<_>>` is Git's
/// lease: none, the ref absent, or the ref at a value.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::option_option)]
struct Resolved {
    name: String,
    /// The new value; `None` deletes the ref.
    new: Option<String>,
    /// The spec carries `+`.
    forced: bool,
    /// The `--force-with-lease` on the ref: the value it expects, `Some(None)` for no ref.
    lease: Option<Option<String>>,
}

/// Moves the refs of the landing push `args` of `repo` in place when the push goes to a bare
/// origin on this machine, or to an origin bay reaches by ssh ([`ssh`]); otherwise says why the
/// push goes.
#[must_use]
pub fn land(repo: &Repo, args: &[&str]) -> Moved {
    let Some(origin) = repo.git.origin_of_push(args) else {
        return Moved::Push(None);
    };
    let moved = if let Some(at) = crate::git::local_bare(&origin) {
        in_place(repo, &at, args)
    } else if let Some(address) = ssh::Address::parse(&origin)
        && ssh::wanted(&repo.git, &origin)
    {
        ssh::land(repo, &origin, &address, args)
    } else {
        return Moved::Push(None);
    };
    match moved {
        Ok(None) => Moved::InPlace,
        Ok(Some(refused)) => Moved::Refused(refused),
        Err(why) => Moved::Push(Some(why)),
    }
}

/// [`land`] at the origin `at`: `Ok(None)` moved, `Ok(Some(refusal))` refused, `Err(why)` the push
/// goes.
fn in_place(repo: &Repo, at: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let words = words(args).ok_or("a word of the push that bay does not move in place")?;
    if words.remote != repo.remote() {
        return Err(format!("the push goes to {}", words.remote));
    }
    let origin = Git::new(at);
    // G1166: an origin whose peer holds main takes no landing; the push goes, and bay sends it there.
    crate::origin::peer::judge(&origin, at)?;
    let names: Vec<&str> = words.moves.iter().map(|one| one.name.as_str()).collect();
    let taking = Taking::read(&origin, at, &names)?;
    let fetches = fetch_specs(&repo.git, words.remote)?;
    let moves = resolve(&repo.git, &words)?;
    let updates = judged(&repo.git, &origin, &moves)?;
    let tips: Vec<&str> = updates
        .iter()
        .filter_map(|(_, _, new)| new.as_deref())
        .collect();
    let bases: Vec<&str> = updates
        .iter()
        .filter_map(|(_, old, _)| old.as_deref())
        .collect();
    let objects = objects(&repo.git, &tips, &bases, &repo.trunk_tracking_ref())?;
    let there = held(&origin, objects.keys().map(String::as_str))?;
    let missing: Vec<&str> = objects
        .iter()
        .filter(|(oid, _)| !there.contains(oid.as_str()))
        .map(|(oid, local)| {
            if *local {
                Ok(oid.as_str())
            } else {
                Err(format!(
                    "the origin lacks {oid}, which this store does not hold"
                ))
            }
        })
        .collect::<Result<_, _>>()?;
    let store = repo
        .git
        .store_dir()
        .ok_or("this store's directory cannot be found")?;
    link(
        &store.join("objects"),
        &at.join("objects"),
        &missing,
        taking.sync,
    )?;
    let taken = take(&origin, at, &taking, &updates, MESSAGE)?;
    if taken.is_none() {
        track(&repo.git, &fetches, &updates);
    }
    Ok(taken)
}

/// Judges `updates` with the judge of the origin `at` and moves them in one transaction that
/// checks each old value, its reflog saying `message`: `Ok(None)` moved, `Ok(Some(refusal))`
/// refused, `Err(why)` the push goes.
fn take(
    origin: &Git,
    at: &Path,
    taking: &Taking,
    updates: &[Update],
    message: &str,
) -> Result<Option<String>, String> {
    let input = input(updates);
    // G1204: admitted first, its mark held until the landing ends, so a handover waits for it.
    let _admitted = crate::origin::peer::admit(origin, at, &input)?;
    if let Some(refused) = judge(at, &input, taking.bound)? {
        return Ok(Some(refused));
    }
    // G1167: and holds the epoch still, after the judge: a takeover waits out the old holder's
    // fence, and this read is inside it.
    crate::origin::peer::judge(origin, at)?;
    // G1167b: a holder copies the landing to its peer before it takes it.
    crate::origin::peer::send(origin, at, &input, taking.bound)?;
    let transaction = updates
        .iter()
        .fold(String::new(), |mut text, (name, old, new)| {
            let _ = match (old, new) {
                (Some(old), Some(new)) => writeln!(text, "update {name} {new} {old}"),
                (None, Some(new)) => writeln!(text, "create {name} {new}"),
                (Some(old), None) => writeln!(text, "delete {name} {old}"),
                (None, None) => Ok(()),
            };
            text
        });
    origin
        .run_with(
            &["update-ref", "-m", message, "--stdin"],
            &[],
            Some(transaction.as_bytes()),
        )
        .map_err(|error| format!("the origin's ref transaction failed: {}", error.message()))?;
    // As the origin's post-receive hook ends the forwards this push completes.
    crate::origin::post_receive(at, &input);
    if taking.autogc {
        maintain(origin);
    }
    Ok(None)
}

/// What the origin at hand holds of how it takes a push.
struct Taking {
    /// The hook's bound ([`crate::host::HOOK_TIMEOUT_KEY`]).
    bound: Duration,
    /// The origin syncs the loose objects it writes (`core.fsync`).
    sync: bool,
    /// A push runs the origin's auto maintenance after it (`receive.autoGc`).
    autogc: bool,
}

impl Taking {
    /// Reads the origin's config, and refuses an origin whose push does more than bay's own two
    /// hooks run by this very program, or more than a ref transaction does.
    fn read(origin: &Git, at: &Path, names: &[&str]) -> Result<Self, String> {
        if std::env::var_os("BAY_TEST_HOOK_SLOW_PUSHES").is_some() {
            return Err("a test slows the origin's hook".to_owned());
        }
        let listed = origin
            .run(&["config", "--list", "-z"])
            .map_err(|error| format!("the origin's config cannot be read: {}", error.message()))?;
        let config: Vec<(&str, &str)> = listed
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .map(|entry| entry.split_once('\n').unwrap_or((entry, "")))
            .collect();
        let value = |key: &str| {
            config
                .iter()
                .rev()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| *value)
        };
        let on = |key: &str| value(key).is_some_and(yes);
        for key in [
            "core.hookspath",
            "core.sharedrepository",
            "receive.hiderefs",
            "transfer.hiderefs",
            "receive.procreceiverefs",
        ] {
            if value(key).is_some() {
                return Err(format!("the origin sets {key}"));
            }
        }
        for key in [
            "receive.fsckobjects",
            "transfer.fsckobjects",
            "receive.denynonfastforwards",
            "receive.denydeletes",
            "receive.updateserverinfo",
        ] {
            if on(key) {
                return Err(format!("the origin sets {key}"));
            }
        }
        hooks(&config)?;
        hook_files(at)?;
        if crate::origin::sends_any(origin, at, names)? {
            return Err("the origin sends a ref of the push to its hosted remote first".to_owned());
        }
        let sync = value("core.fsyncobjectfiles").is_some_and(yes)
            || value("core.fsync").is_some_and(|value| {
                let parts: Vec<&str> = value.split(',').map(str::trim).collect();
                parts
                    .iter()
                    .any(|part| matches!(*part, "committed" | "objects" | "loose-object" | "all"))
                    && !parts
                        .iter()
                        .any(|part| matches!(*part, "-loose-object" | "-objects"))
            });
        let bound = Duration::from_secs(
            value(&crate::host::HOOK_TIMEOUT_KEY.to_ascii_lowercase())
                .and_then(|text| text.trim().parse().ok())
                .unwrap_or(30),
        );
        Ok(Self {
            bound,
            sync,
            autogc: value("receive.autogc").is_none_or(yes),
        })
    }
}

/// A config value Git reads as true.
fn yes(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "true" | "yes" | "on" | "1"
    )
}

/// The origin's configured hooks are bay's own (one `pre-receive`, at most one `post-receive`),
/// each run by the program this process runs, so the judge here is the judge there.
fn hooks(config: &[(&str, &str)]) -> Result<(), String> {
    let mut named: BTreeMap<&str, (Option<&str>, Option<&str>)> = BTreeMap::new();
    for &(key, value) in config {
        let Some(hook) = key.strip_prefix("hook.") else {
            continue;
        };
        let Some((name, field)) = hook.rsplit_once('.') else {
            return Err(format!("the origin sets {key}"));
        };
        let entry = named.entry(name).or_default();
        match field {
            "command" => entry.0 = Some(value),
            "event" => entry.1 = Some(value),
            _ => return Err(format!("the origin sets {key}")),
        }
    }
    let mut events = Vec::new();
    for (name, (command, event)) in named {
        let (Some(command), Some(event)) = (command, event) else {
            return Err(format!("the origin's hook {name} is set in part"));
        };
        let Some((program, ran)) = crate::host::hook_binary(command) else {
            return Err(format!("the origin's hook {name} is not bay's"));
        };
        if ran != event || !matches!(event, "pre-receive" | "post-receive") {
            return Err(format!("the origin's hook {name} runs on {event}"));
        }
        if !same_program(&program) {
            return Err(format!(
                "the origin's hook {name} runs another program than this one"
            ));
        }
        events.push(event);
    }
    let count = |event: &str| events.iter().filter(|seen| **seen == event).count();
    if count("pre-receive") != 1 || count("post-receive") > 1 {
        return Err("the origin's hooks are not bay's one judge".to_owned());
    }
    Ok(())
}

/// The origin's `hooks` directory holds samples only.
fn hook_files(at: &Path) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(at.join("hooks")) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "sample")
        {
            return Err(format!("the origin has a hook file {}", path.display()));
        }
    }
    Ok(())
}

/// Whether `program` is the file this process runs, so a hook it names judges with this code.
/// On a system with no `/proc/self/exe` it is never known, and the push goes.
#[cfg(unix)]
fn same_program(program: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(running), Ok(named)) = (
        std::fs::metadata("/proc/self/exe"),
        std::fs::metadata(program),
    ) else {
        return false;
    };
    running.dev() == named.dev() && running.ino() == named.ino()
}

/// Whether `program` is the file this process runs: never known here, so the push goes.
#[cfg(not(unix))]
fn same_program(_program: &Path) -> bool {
    false
}

/// The fetch refspecs of `remote` in the pushing store: a push moves the tracking refs they map.
fn fetch_specs(git: &Git, remote: &str) -> Result<Vec<String>, String> {
    let specs = git
        .config_get_all(&format!("remote.{remote}.fetch"))
        .map_err(|error| error.message())?;
    if specs.iter().any(|spec| spec.starts_with('^')) {
        return Err(format!("remote.{remote}.fetch has a negative refspec"));
    }
    Ok(specs)
}

/// The tracking ref a fetch refspec `spec` maps the remote ref `name` to.
fn tracked(spec: &str, name: &str) -> Option<String> {
    let spec = spec.strip_prefix('+').unwrap_or(spec);
    let (source, target) = spec.split_once(':')?;
    if target.is_empty() {
        return None;
    }
    match (source.split_once('*'), target.split_once('*')) {
        (Some((before, after)), Some((into, rest))) => {
            let middle = name.strip_prefix(before)?.strip_suffix(after)?;
            Some(format!("{into}{middle}{rest}"))
        }
        (None, None) => (source == name).then(|| target.to_owned()),
        _ => None,
    }
}

/// The refs of the push's words, each new value read in the store of `git`.
fn resolve(git: &Git, words: &Words) -> Result<Vec<Resolved>, String> {
    let sources: Vec<&str> = words
        .moves
        .iter()
        .filter_map(|one| one.source.as_deref())
        .filter(|source| !crate::compact::is_object_id(source))
        .collect();
    let resolved = git.ref_targets(&sources).map_err(|error| error.message())?;
    words
        .moves
        .iter()
        .map(|one| {
            let new = match &one.source {
                None => None,
                Some(oid) if crate::compact::is_object_id(oid) => Some(oid.clone()),
                Some(name) => Some(
                    resolved
                        .get(name)
                        .cloned()
                        .ok_or_else(|| format!("{name} is no ref of this store"))?,
                ),
            };
            Ok(Resolved {
                name: one.name.clone(),
                new,
                forced: one.forced,
                lease: words.leases.get(&one.name).cloned(),
            })
        })
        .collect()
}

/// The refs a landing moves, judged as a push would judge them against the values of `origin`
/// now: each lease holds, a deleted ref exists, an update with neither lease nor `+`
/// fast-forwards in the history `ancestry` holds.
fn judged(ancestry: &Git, origin: &Git, moves: &[Resolved]) -> Result<Vec<Update>, String> {
    let names: Vec<&str> = moves.iter().map(|one| one.name.as_str()).collect();
    let current = origin
        .ref_targets(&names)
        .map_err(|error| error.message())?;
    let mut updates = Vec::new();
    let mut fast = Vec::new();
    for one in moves {
        let old = current.get(&one.name).cloned();
        if let Some(expect) = &one.lease
            && *expect != old
        {
            return Err(format!("{} moved on the origin: its lease fails", one.name));
        }
        if one.new.is_none() && old.is_none() {
            return Err(format!("{} is no ref of the origin to delete", one.name));
        }
        if one.new == old {
            continue;
        }
        if let (Some(old), Some(new), None, false) = (&old, &one.new, &one.lease, one.forced) {
            fast.push((one.name.clone(), old.clone(), new.clone()));
        }
        updates.push((one.name.clone(), old, one.new.clone()));
    }
    if updates.is_empty() {
        return Err("the push moves no ref".to_owned());
    }
    let ancestors: Vec<&str> = fast.iter().map(|(_, old, _)| old.as_str()).collect();
    let here = held(ancestry, ancestors.iter().copied())?;
    for (name, old, new) in &fast {
        // A store holds every commit of its own history, so an old value it lacks is no
        // ancestor of the new one.
        if !here.contains(old.as_str()) || !ancestry.is_ancestor(old, new)? {
            return Err(format!("{name} moved on the origin: not a fast-forward"));
        }
    }
    Ok(updates)
}

/// The objects the `tips` reach that the `bases` the store of `git` holds and its ref
/// `tracking` do not, each with whether the store holds it (a partial clone lacks blobs it never
/// read).
fn objects(
    git: &Git,
    tips: &[&str],
    bases: &[&str],
    tracking: &str,
) -> Result<BTreeMap<String, bool>, String> {
    let tips: BTreeSet<&str> = tips.iter().copied().collect();
    if tips.is_empty() {
        return Ok(BTreeMap::new());
    }
    let here = held(git, bases.iter().copied())?;
    let mut args = vec![
        "rev-list",
        "--objects",
        "--missing=print",
        "--ignore-missing",
    ];
    args.extend(tips.iter().copied());
    args.push("--not");
    args.extend(bases.iter().copied().filter(|base| here.contains(*base)));
    args.push(tracking);
    let listed = git.run(&args).map_err(|error| error.message())?;
    Ok(listed
        .lines()
        .filter_map(|line| line.split(' ').next())
        .filter(|word| !word.is_empty())
        .map(|word| match word.strip_prefix('?') {
            Some(oid) => (oid.to_owned(), false),
            None => (word.to_owned(), true),
        })
        .collect())
}

/// Which of `oids` the store of `git` holds.
fn held<'a>(git: &Git, oids: impl Iterator<Item = &'a str>) -> Result<HashSet<String>, String> {
    let input = oids.fold(String::new(), |mut text, oid| {
        let _ = writeln!(text, "{oid}");
        text
    });
    if input.is_empty() {
        return Ok(HashSet::new());
    }
    let out = git
        .run_with(
            &["cat-file", "--batch-check=%(objectname)"],
            &[],
            Some(input.as_bytes()),
        )
        .map_err(|error| error.message())?;
    Ok(out
        .lines()
        .filter(|line| !line.ends_with(" missing"))
        .map(str::to_owned)
        .collect())
}

/// Links each of `oids` from the loose objects of `from` into `into` (a copy where a link cannot
/// be made), syncing each and its directory when `sync`.
fn link(from: &Path, into: &Path, oids: &[&str], sync: bool) -> Result<(), String> {
    let mut touched: BTreeSet<PathBuf> = BTreeSet::new();
    for oid in oids {
        let (fan, rest) = oid.split_at(2);
        let source = from.join(fan).join(rest);
        if !source.is_file() {
            return Err(format!("{oid} is no loose object of this store"));
        }
        let dir = into.join(fan);
        if !dir.is_dir() {
            std::fs::create_dir_all(&dir)
                .map_err(|error| format!("cannot make {}: {error}", dir.display()))?;
            touched.insert(into.to_path_buf());
        }
        let target = dir.join(rest);
        match std::fs::hard_link(&source, &target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => {
                let writing = dir.join(format!("{rest}.bay-{}", std::process::id()));
                std::fs::copy(&source, &writing)
                    .and_then(|_| crate::durable::rename(&writing, &target))
                    .map_err(|error| {
                        let _ = std::fs::remove_file(&writing);
                        format!("cannot copy {oid} to the origin: {error}")
                    })?;
            }
        }
        if sync {
            std::fs::File::open(&target)
                .and_then(|file| file.sync_all())
                .map_err(|error| format!("cannot sync {oid}: {error}"))?;
            touched.insert(dir);
        }
    }
    if sync {
        for dir in touched {
            std::fs::File::open(&dir)
                .and_then(|file| file.sync_all())
                .map_err(|error| format!("cannot sync {}: {error}", dir.display()))?;
        }
    }
    Ok(())
}

/// The `pre-receive` input of the updates: `<old> <new> <ref>` per line, absence as zeros.
fn input(updates: &[Update]) -> String {
    let width = updates
        .iter()
        .find_map(|(_, old, new)| new.as_ref().or(old.as_ref()))
        .map_or(40, String::len);
    let zero = "0".repeat(width);
    updates
        .iter()
        .fold(String::new(), |mut text, (name, old, new)| {
            let old = old.as_deref().unwrap_or(&zero);
            let new = new.as_deref().unwrap_or(&zero);
            let _ = writeln!(text, "{old} {new} {name}");
            text
        })
}

/// Judges the push with the origin's judge within the hook's bound: `Ok(None)` passes,
/// `Ok(Some(refusal))` is the hook's time-out, and a refusal sends the push, whose hook refuses it
/// in its own words.
fn judge(at: &Path, input: &str, bound: Duration) -> Result<Option<String>, String> {
    let (done, judged) = std::sync::mpsc::channel();
    let dir = at.to_path_buf();
    let text = input.to_owned();
    std::thread::spawn(move || {
        let origin = Git::new(&dir);
        let _ = done.send(crate::host::judge_push(&origin, &dir, &text));
    });
    match judged.recv_timeout(bound) {
        Ok(Ok(())) => Ok(None),
        Ok(Err(why)) => Err(format!("the origin's judge refused it: {why}")),
        Err(_) => Ok(Some(format!(
            "bay: {}: the hook on main exceeded its {}s bound",
            crate::result::Reason::HookTimeout.code(),
            bound.as_secs()
        ))),
    }
}

/// Moves this store's tracking refs as a push moves them: each ref the fetch refspecs map.
fn track(git: &Git, fetches: &[String], updates: &[Update]) {
    let mut lines = String::new();
    for (name, _, new) in updates {
        let Some(tracking) = fetches.iter().find_map(|spec| tracked(spec, name)) else {
            continue;
        };
        let _ = match new {
            Some(new) => writeln!(lines, "update {tracking} {new}"),
            None => writeln!(lines, "delete {tracking}"),
        };
    }
    if lines.is_empty() {
        return;
    }
    if let Err(error) = git.run_with(
        &["update-ref", "-m", "update by push", "--stdin"],
        &[],
        Some(lines.as_bytes()),
    ) {
        crate::stderr_line!(
            "bay: the landing moved in place, and its tracking refs did not: {}",
            error.message()
        );
    }
}

/// Starts the origin's auto maintenance, as a push starts it, and reaps it in the background.
fn maintain(origin: &Git) {
    let mut command = origin.command();
    command
        .args(["maintenance", "run", "--auto", "--quiet"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Move, input, tracked, words};

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";

    /// G1152: a landing's push words read as the refs it moves and the leases they carry.
    #[test]
    fn a_landing_push_reads_as_its_moves_and_leases() {
        let landed = format!("{A}:refs/bay/landed/c1");
        let trunk = format!("{A}:refs/heads/main");
        let lease = format!("--force-with-lease=refs/bay/lease/c1:{B}");
        let args = [
            "push",
            "-q",
            "--atomic",
            "--force-with-lease=refs/bay/landed/c1:",
            lease.as_str(),
            "origin",
            trunk.as_str(),
            landed.as_str(),
            ":refs/bay/lease/c1",
            "refs/notes/bay:refs/notes/bay",
        ];
        let read = words(&args).expect("a landing push is read");
        assert_eq!(read.remote, "origin");
        assert_eq!(read.leases.get("refs/bay/landed/c1"), Some(&None));
        assert_eq!(
            read.leases.get("refs/bay/lease/c1"),
            Some(&Some(B.to_owned()))
        );
        assert_eq!(
            read.moves,
            vec![
                Move {
                    name: "refs/heads/main".into(),
                    source: Some(A.into()),
                    forced: false
                },
                Move {
                    name: "refs/bay/landed/c1".into(),
                    source: Some(A.into()),
                    forced: false
                },
                Move {
                    name: "refs/bay/lease/c1".into(),
                    source: None,
                    forced: false
                },
                Move {
                    name: "refs/notes/bay".into(),
                    source: Some("refs/notes/bay".into()),
                    forced: false
                },
            ]
        );
    }

    /// G1152: any word this module does not know sends the push as before.
    #[test]
    fn a_push_with_an_unknown_word_is_not_moved_in_place() {
        let trunk = format!("{A}:refs/heads/main");
        for args in [
            vec!["push", "--atomic", "--force", "origin", trunk.as_str()],
            vec!["push", "origin", trunk.as_str()],
            vec!["push", "--atomic", "origin", "HEAD:refs/heads/main"],
            vec!["push", "--atomic", "origin", "abc:refs/heads/main"],
            vec!["push", "--atomic", "origin", trunk.as_str(), trunk.as_str()],
            vec![
                "push",
                "--atomic",
                "--force-with-lease=refs/heads/main",
                "origin",
                trunk.as_str(),
            ],
            vec![
                "push",
                "--atomic",
                "--force-with-lease=refs/heads/main:main",
                "origin",
                trunk.as_str(),
            ],
            vec!["fetch", "--atomic", "origin", trunk.as_str()],
            vec!["push", "--atomic", "origin"],
        ] {
            assert_eq!(words(&args), None, "{args:?}");
        }
    }

    /// G1152: a push moves the tracking refs its remote's fetch refspecs map.
    #[test]
    fn a_fetch_refspec_maps_a_pushed_ref_to_its_tracking_ref() {
        let spec = "+refs/heads/*:refs/remotes/origin/*";
        assert_eq!(
            tracked(spec, "refs/heads/main").as_deref(),
            Some("refs/remotes/origin/main")
        );
        assert_eq!(tracked(spec, "refs/bay/landed/c1"), None);
        assert_eq!(
            tracked("refs/notes/bay:refs/notes/bay", "refs/notes/bay").as_deref(),
            Some("refs/notes/bay")
        );
        assert_eq!(tracked("refs/heads/main", "refs/heads/main"), None);
    }

    /// G1152: the judge reads the moves as `pre-receive` reads them, absence as zeros.
    #[test]
    fn the_judge_input_writes_absence_as_zeros() {
        let zero = "0".repeat(40);
        let text = input(&[
            ("refs/heads/main".into(), Some(A.into()), Some(B.into())),
            ("refs/bay/landed/c1".into(), None, Some(B.into())),
            ("refs/bay/lease/c1".into(), Some(A.into()), None),
        ]);
        assert_eq!(
            text,
            format!(
                "{A} {B} refs/heads/main\n{zero} {B} refs/bay/landed/c1\n{A} {zero} refs/bay/lease/c1\n"
            )
        );
    }
}
