//! Terminal records: `refs/bay/log/<executor>`, one append-only
//! chain per executor, no shared tip. Each commit's tree holds `record.json`, a compact
//! terminal record: op id, request digest, outcome, published commit, evidence and policy ids.
//! It outlives the change's drafts, so `status` explains an outcome after retention and gc.
//! The same log holds the `bay.event/1` events trunk cannot derive: an
//! event is appended once, by id, and only then is the notify adapter told.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::Value;

use crate::change::RECORD_IDENTITY;
use crate::git::Git;
use crate::repo::Repo;
use crate::signing::Signer;

pub const LOG_PREFIX: &str = crate::names::LOG;
/// An event trunk cannot derive, kept in the same log.
pub const EVENT_SCHEMA: &str = "bay.event/1";

#[must_use]
pub fn log_ref(executor: &str) -> String {
    format!("{LOG_PREFIX}{executor}")
}

/// Fetches every executor's log from the remote (best effort: offline keeps what is local).
pub fn fetch(repo: &Repo) {
    fetch_with(repo, &[]);
}

/// As [`fetch`], with `more` refspecs in the same round trip: G930 brings the presences a red's
/// teller is chosen by.
pub fn fetch_with(repo: &Repo, more: &[String]) {
    let refspec = format!("+{LOG_PREFIX}*:{LOG_PREFIX}*");
    // A10 (the no-work-is-lost rule, 2026-10-27): this executor's own log is never forced, so a
    // record whose push has not reached the remote yet is never fetched over; the remote's
    // moves it only forward.
    let own = log_ref(&crate::signing::Keys::load(&repo.git).executor_name);
    let unforced = format!("^{own}");
    let mut args = vec![
        "fetch",
        "-q",
        "--no-tags",
        repo.remote(),
        &refspec,
        &unforced,
    ];
    args.extend(more.iter().map(String::as_str));
    let _ = repo.git.run(&args);
    fetch_own(repo, &own);
}

/// Fetches this executor's own log `own` (its [`log_ref`]), moved only forward to the remote's
/// (A10; best effort).
pub fn fetch_own(repo: &Repo, own: &str) {
    let _ = repo.git.run(&[
        "fetch",
        "-q",
        "--no-tags",
        repo.remote(),
        &format!("{own}:{own}"),
    ]);
}

/// Appends `record` to this executor's log and pushes it. Only this executor writes its log,
/// so the record goes on the local tip and is pushed at once (no fetch first, one
/// round trip). A push the remote refuses (its log is ahead, as a clone of the same runner
/// name pushed it, or apart, G886) takes the record back, joins the log to the remote's
/// ([`reconcile_own`]) and writes it there again.
///
/// # Errors
///
/// A git fault while writing locally; a failed push is retried by the next append.
pub fn append(
    repo: &Repo,
    executor: &str,
    signer: Option<&Signer>,
    record: &Value,
) -> Result<String, String> {
    let pushed = append_riding(repo, executor, signer, record, |refspec| {
        if repo
            .git
            .run(&["push", "-q", repo.remote(), refspec])
            .is_ok()
        {
            Riding::Took
        } else {
            Riding::Apart
        }
    })?;
    // A record pushed alone is never voided.
    Ok(pushed.unwrap_or_default())
}

/// What the push given to [`append_riding`] did with the record and the caller's other refs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Riding {
    /// The remote took the record, with the caller's refs or after them.
    Took,
    /// The remote refused the log, and the caller's refs stand without the record: it is
    /// written again on the remote's log and pushed alone (G886).
    Apart,
    /// G918: the remote refused the caller's refs, and the record stands only with them: it is
    /// taken back, and nothing is pushed.
    Void,
}

/// G789: [`append`], whose push is `push`'s, given the log's refspec: a caller that pushes
/// other refs too carries the record in its own atomic push, one round trip, not two. When
/// `push` says the remote refused the log, the record is taken back and written again on the
/// remote's tip, as [`append`] does. When it says the record does not stand ([`Riding::Void`]),
/// it is taken back and `None` answers.
///
/// # Errors
///
/// As [`append`].
pub fn append_riding(
    repo: &Repo,
    executor: &str,
    signer: Option<&Signer>,
    record: &Value,
    push: impl FnOnce(&str) -> Riding,
) -> Result<Option<String>, String> {
    let git = &repo.git;
    let name = log_ref(executor);
    let (commit, parent) = write(repo, &name, signer, record)?;
    let refspec = format!("{name}:{name}");
    match push(&refspec) {
        Riding::Took => {
            pushed(repo, &name, &commit);
            return Ok(Some(commit));
        }
        // Another process on this box wrote on the log over it, which no take-back undoes: it
        // stays, as a record whose push failed does.
        Riding::Void => {
            let taken = take_back(git, &name, &commit, parent.as_deref());
            return Ok((!taken).then_some(commit));
        }
        Riding::Apart => {}
    }
    if !take_back(git, &name, &commit, parent.as_deref()) {
        return Ok(Some(commit));
    }
    // G886: a log apart from the remote's is joined to it first, as one behind it is moved on,
    // and a record the remote's log took meanwhile (a push it took while its answer said
    // refused) is not written twice.
    reconcile_own(repo, executor);
    if let Some(held) = joined_holds(git, &name, parent.as_deref(), &commit) {
        return Ok(Some(held));
    }
    let (commit, _) = write(repo, &name, signer, record)?;
    if git.run(&["push", "-q", repo.remote(), &refspec]).is_ok() {
        pushed(repo, &name, &commit);
    }
    Ok(Some(commit))
}

/// G864: writes `records` on this executor's log for a push that stands or falls with them:
/// `push`, given the log's refspec, pushes them with the caller's other refs and answers. G865: a
/// batch's landing carries the terminal record of each member. G875: the records are made on the
/// log's tip and the log ref takes them only once the push did: every bay process on this box
/// shares the ref, and another's push of it (a pass pushes a log the remote lacks) would carry
/// records that stand only with this push. A refused push leaves nothing written, and nothing is
/// pushed again: the caller writes the records anew if they still stand.
///
/// # Errors
///
/// A git fault while making a record; no record to write.
pub fn ride<E>(
    repo: &Repo,
    executor: &str,
    signer: Option<&Signer>,
    records: &[Value],
    push: impl FnOnce(&str) -> Result<(), E>,
) -> Result<Result<String, E>, String> {
    if records.is_empty() {
        return Err("no record to write".to_owned());
    }
    let name = log_ref(executor);
    let tip = repo
        .git
        .ref_target(&name)
        .map_err(|error| error.message())?;
    let mut commit = String::new();
    for record in records {
        let parent = if commit.is_empty() {
            tip.as_deref()
        } else {
            Some(commit.as_str())
        };
        commit = commit_record(repo, signer, record, parent)?;
    }
    match push(&format!("{commit}:{name}")) {
        Ok(()) => {
            // Unless another process wrote on the log meanwhile: its own push then finds the
            // remote's log moved.
            let update = match &tip {
                Some(tip) => format!("update {name} {commit} {tip}\n"),
                None => format!("create {name} {commit}\n"),
            };
            let _ = repo
                .git
                .run_with(&["update-ref", "--stdin"], &[], Some(update.as_bytes()));
            pushed(repo, &name, &commit);
            Ok(Ok(commit))
        }
        Err(error) => Ok(Err(error)),
    }
}

/// Takes `commit`, a record no push carried, off log `name` on this box: back to `parent`, the
/// tip it went on. Whether the log was moved back (no other write went on it since).
fn take_back(git: &Git, name: &str, commit: &str, parent: Option<&str>) -> bool {
    let back = match parent {
        Some(parent) => format!("update {name} {parent} {commit}\n"),
        None => format!("delete {name} {commit}\n"),
    };
    git.run_with(&["update-ref", "--stdin"], &[], Some(back.as_bytes()))
        .is_ok()
}

/// G886 (a fleet measurement, 2026-11-24: the own logs of 3 of 5 runners had forked from the
/// remote's, one for 6 hours, each at a batch's landing; every pass's push of the log was refused,
/// and every landing's publishing push with it, so each landing pushed 5 to 8 times, and no other
/// box held the records written since the fork). A push the remote took can be answered as failed.
/// [`ride`] then leaves its records off this box's log, the caller writes them again on the old
/// tip, and the log on this box and the remote's are two lines no fast-forward joins.
///
/// Called after a push of this executor's log was refused: reads the remote's log into a scratch
/// ref and makes the two one line again, never forced (A10). A log behind the remote's moves to
/// it. A log apart from it goes on the remote's tip: each record only this box holds is made
/// again there, in order, except one the remote's line already holds (the same record, an event
/// with the same id, or a terminal record of the same operation and outcome), and that line is
/// pushed. The log on this box takes the result only
/// when no other write went on it meanwhile. A log ahead is left to the next push. Returns
/// whether the remote's log now holds the tip of the log on this box.
pub fn reconcile_own(repo: &Repo, executor: &str) -> bool {
    let git = &repo.git;
    let name = log_ref(executor);
    let side = format!("{}{executor}", crate::scratch::own(crate::names::FETCH_LOG));
    let fetched = git
        .run(&[
            "fetch",
            "-q",
            "--no-tags",
            repo.remote(),
            &format!("+{name}:{side}"),
        ])
        .is_ok();
    let remote = git.ref_target(&side).ok().flatten();
    let _ = git.run(&["update-ref", "-d", &side]);
    let (true, Some(remote), Some(local)) = (fetched, remote, git.ref_target(&name).ok().flatten())
    else {
        return false;
    };
    if local == remote {
        pushed(repo, &name, &remote);
        return true;
    }
    if git.is_ancestor(&remote, &local).unwrap_or(false) {
        return false;
    }
    let tip = if git.is_ancestor(&local, &remote).unwrap_or(false) {
        remote.clone()
    } else {
        match rejoined(repo, &local, &remote) {
            Ok(tip) => tip,
            Err(_) => return false,
        }
    };
    if tip != remote
        && git
            .run(&["push", "-q", repo.remote(), &format!("{tip}:{name}")])
            .is_err()
    {
        return false;
    }
    let update = format!("update {name} {tip} {local}\n");
    let moved = git
        .run_with(&["update-ref", "--stdin"], &[], Some(update.as_bytes()))
        .is_ok();
    pushed(repo, &name, &tip);
    moved
}

/// G886: the records of log line `local` that line `remote` lacks ([`lacking`]), made again in
/// order on `remote`'s tip. The tip made, `remote` when none is left.
fn rejoined(repo: &Repo, local: &str, remote: &str) -> Result<String, String> {
    let lacking = lacking(&repo.git, local, remote)?;
    let signer = own_signer(repo)?;
    let mut tip = remote.to_owned();
    for (tree, subject) in lacking {
        tip = commit_tree(repo, signer.as_ref(), &tree, &subject, Some(&tip))?;
    }
    Ok(tip)
}

/// G886: the records of log line `local` since its fork from line `remote`, oldest first, each
/// but one `remote`'s line holds since the fork: the same record (its tree), an event with the
/// same id, or a terminal record of the same operation and outcome.
///
/// G927 (a fleet census, 2026-11-26: 6 of 101 published operations on two boxes had two published
/// terminal records, each pair a batch's, 46 to 62 s apart): a batch whose push the host took
/// answers a fault, its records are taken back, and the landing is derived again later, so the
/// record written again differs from the one the push carried in its time (`published_at`) alone.
fn lacking(git: &Git, local: &str, remote: &str) -> Result<Vec<(String, String)>, String> {
    let line = |from: &str, not: &str| -> Result<Vec<(String, String)>, String> {
        let listed = git
            .run(&[
                "log",
                "--reverse",
                "--format=%T %s",
                from,
                &format!("^{not}"),
            ])
            .map_err(|error| error.message())?;
        Ok(listed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(tree, subject)| (tree.to_owned(), subject.to_owned()))
            .collect())
    };
    let theirs = line(remote, local)?;
    let ours = line(local, remote)?;
    let event_id = |subject: &str| {
        subject
            .strip_prefix("event ")
            .and_then(|rest| rest.split_whitespace().nth(1))
            .map(str::to_owned)
    };
    let trees: BTreeSet<&str> = theirs.iter().map(|(tree, _)| tree.as_str()).collect();
    let events: BTreeSet<String> = theirs
        .iter()
        .filter_map(|(_, subject)| event_id(subject))
        .collect();
    let terminals: BTreeSet<(String, String)> =
        terminal_keys(git, &theirs)?.into_iter().flatten().collect();
    let keys = terminal_keys(git, &ours)?;
    Ok(ours
        .into_iter()
        .zip(keys)
        .filter(|((tree, subject), key)| {
            !(trees.contains(tree.as_str())
                || event_id(subject).is_some_and(|id| events.contains(&id))
                || key.as_ref().is_some_and(|key| terminals.contains(key)))
        })
        .map(|(entry, _)| entry)
        .collect())
}

/// G927: the operation and outcome of each terminal record in `entries` (tree, subject), read in
/// one `cat-file --batch`: `None` for an event, or a record that names neither.
fn terminal_keys(
    git: &Git,
    entries: &[(String, String)],
) -> Result<Vec<Option<(String, String)>>, String> {
    let terminal = |subject: &str| subject.starts_with("terminal record ");
    let trees: Vec<&str> = entries
        .iter()
        .filter(|(_, subject)| terminal(subject))
        .map(|(tree, _)| tree.as_str())
        .collect();
    let mut read = records(git, &trees)?.into_iter();
    Ok(entries
        .iter()
        .map(|(_, subject)| {
            if !terminal(subject) {
                return None;
            }
            let record: Value = serde_json::from_str(&read.next().flatten()?).ok()?;
            Some((
                record["op_id"].as_str()?.to_owned(),
                record["outcome"].as_str()?.to_owned(),
            ))
        })
        .collect())
}

/// G886: the commit on log `name` since `parent` that holds the record of `commit` (the same
/// tree): one the remote's log took, and the log on this box was joined to.
fn joined_holds(git: &Git, name: &str, parent: Option<&str>, commit: &str) -> Option<String> {
    let tree = git
        .run(&["rev-parse", &format!("{commit}^{{tree}}")])
        .ok()?;
    let not = parent.map(|parent| format!("^{parent}"));
    let mut args = vec!["log", "--format=%H %T", name];
    args.extend(not.as_deref());
    let listed = git.run(&args).ok()?;
    listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(_, held)| *held == tree.trim())
        .map(|(commit, _)| commit.to_owned())
}

/// This executor's signer for its log: none where the registry does not sign everything
/// (N-21).
pub(crate) fn own_signer(repo: &Repo) -> Result<Option<Signer>, String> {
    let signs =
        crate::registry::Registry::current(&repo.git)?.is_some_and(|registry| registry.signs_all());
    if !signs {
        return Ok(None);
    }
    crate::signing::Keys::load(&repo.git)
        .executor
        .map(Some)
        .ok_or_else(|| {
            "the repository has a key registry and this machine has no runner key (git config bay.runnerKey)".to_owned()
        })
}

/// G860: appends `record` to this executor's log on this box only: the caller's push carries it
/// (`crate::publish`'s batch push), and a pass pushes a log the remote lacks ([`push`]).
///
/// # Errors
///
/// A git fault while writing locally.
pub fn write_local(
    repo: &Repo,
    executor: &str,
    signer: Option<&Signer>,
    record: &Value,
) -> Result<String, String> {
    write(repo, &log_ref(executor), signer, record).map(|(commit, _)| commit)
}

/// Writes `record` on log `name`'s local tip: the commit, and the tip it went on.
fn write(
    repo: &Repo,
    name: &str,
    signer: Option<&Signer>,
    record: &Value,
) -> Result<(String, Option<String>), String> {
    let parent = repo.git.ref_target(name).map_err(|error| error.message())?;
    let commit = commit_record(repo, signer, record, parent.as_deref())?;
    let update = match &parent {
        Some(parent) => format!("update {name} {commit} {parent}\n"),
        None => format!("create {name} {commit}\n"),
    };
    repo.git
        .run_with(&["update-ref", "--stdin"], &[], Some(update.as_bytes()))
        .map_err(|error| error.message())?;
    Ok((commit, parent))
}

/// G875: the commit of `record` on `parent`, made without moving any log ref.
fn commit_record(
    repo: &Repo,
    signer: Option<&Signer>,
    record: &Value,
    parent: Option<&str>,
) -> Result<String, String> {
    let git = &repo.git;
    let mut json = serde_json::to_string_pretty(record).map_err(|error| error.to_string())?;
    json.push('\n');
    let blob = git
        .run_with(
            &["hash-object", "-w", "--stdin"],
            &[],
            Some(json.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let entry = format!("100644 blob {blob}\trecord.json\n");
    let tree = git
        .run_with(&["mktree"], &[], Some(entry.as_bytes()))
        .map_err(|error| error.message())?;
    let subject = if record["schema"] == EVENT_SCHEMA {
        format!(
            "event {} {}",
            record["kind"].as_str().unwrap_or_default(),
            record["id"].as_str().unwrap_or_default()
        )
    } else {
        format!(
            "terminal record {}",
            record["op_id"].as_str().unwrap_or_default()
        )
    };
    commit_tree(repo, signer, &tree, &subject, parent)
}

/// The log commit of `tree`, a record's, on `parent`, with subject `subject`: signed by
/// `signer`, or under bay's record identity when the registry signs nothing (N-21).
pub(crate) fn commit_tree(
    repo: &Repo,
    signer: Option<&Signer>,
    tree: &str,
    subject: &str,
    parent: Option<&str>,
) -> Result<String, String> {
    let git = &repo.git;
    let mut args: Vec<String> = Vec::new();
    if let Some(signer) = signer {
        args.extend(signer.config_args());
    }
    args.extend(["commit-tree".to_owned(), tree.to_owned()]);
    if let Some(parent) = parent {
        args.extend(["-p".to_owned(), parent.to_owned()]);
    }
    args.push(
        if signer.is_some() {
            "-S"
        } else {
            "--no-gpg-sign"
        }
        .to_owned(),
    );
    // On stdin: one argument holds 128 KiB at most on Linux, and no NUL.
    args.extend(["-F".to_owned(), "-".to_owned()]);
    let message = format!("{}\n", subject.trim_end_matches('\n').replace('\0', ""));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let identity: Vec<(String, String)> = signer.map_or_else(
        || {
            RECORD_IDENTITY
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        },
        Signer::identity,
    );
    let envs: Vec<(&str, &str)> = identity
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    git.run_with(&args, &envs, Some(message.as_bytes()))
        .map_err(|error| error.message())
}

/// Appends the `bay.event/1` record `event` to this executor's log unless a log already holds
/// its `id` ([`held_events`]). Returns whether the event was new. Only a new event is told to
/// the notify adapter, by the caller and after this returns, so the record is written before
/// anyone is told and a lost notice never loses the event.
///
/// # Errors
///
/// A git fault while writing locally.
pub fn append_event(
    repo: &Repo,
    executor: &str,
    signer: Option<&Signer>,
    event: &Value,
) -> Result<bool, String> {
    if holds_event(repo, event["id"].as_str().unwrap_or_default())? {
        return Ok(false);
    }
    append(repo, executor, signer, event)?;
    Ok(true)
}

/// Whether a log holds event `id`. G887 (a fleet measurement, 2026-11-24: a landing's evidence
/// stage fetched the logs twice for each event of a policy edit made outside bay that every
/// landing since had held, 4 of its 12 fetches): the logs on this box are read first, and they
/// are fetched only when none of them holds it. An event a log on this box holds is on the
/// remote's, or rides the next push of this executor's log: the remote's logs are only ever
/// moved forward, and this box's copies of the others are the remote's.
///
/// # Errors
///
/// A git fault.
pub fn holds_event(repo: &Repo, id: &str) -> Result<bool, String> {
    if held_events(&repo.git)?.contains(id) {
        return Ok(true);
    }
    fetch(repo);
    Ok(held_events(&repo.git)?.contains(id))
}

/// The id of every event the executor logs in this repository hold, read from the log
/// commits' subjects (`event <kind> <id>`) in one `git log`: no record is read.
///
/// # Errors
///
/// A git fault.
pub fn held_events(git: &Git) -> Result<BTreeSet<String>, String> {
    let tips = tips(git)?;
    if tips.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut args = vec!["log".to_owned(), "--format=%s".to_owned()];
    args.extend(tips.into_values());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let subjects = git.run(&args).map_err(|error| error.message())?;
    Ok(subjects
        .lines()
        .filter_map(|subject| subject.strip_prefix("event "))
        .filter_map(|rest| rest.split_whitespace().nth(1))
        .map(str::to_owned)
        .collect())
}

/// Item 98: the event `id` the executor logs in this repository hold, read from the newest log
/// commit whose subject names it (`event <kind> <id>`); `None` when none does.
///
/// # Errors
///
/// A git fault.
pub fn event(git: &Git, id: &str) -> Result<Option<Value>, String> {
    let tips = tips(git)?;
    if tips.is_empty() {
        return Ok(None);
    }
    let mut args = vec!["log".to_owned(), "--format=%H %s".to_owned()];
    args.extend(tips.into_values());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let listed = git.run(&args).map_err(|error| error.message())?;
    let Some(commit) = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(_, subject)| {
            subject
                .strip_prefix("event ")
                .and_then(|rest| rest.split_whitespace().nth(1))
                == Some(id)
        })
        .map(|(commit, _)| commit)
    else {
        return Ok(None);
    };
    Ok(records(git, &[commit])?
        .into_iter()
        .flatten()
        .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
        .find(|record| record["schema"] == EVENT_SCHEMA && record["id"] == id))
}

/// Pushes this executor's log, best effort, so a record whose push failed reaches the remote
/// without waiting for the next append.
///
/// G860 (a fleet measurement, 2026-11-22: every pass of a runner pushed its log, one round trip,
/// when the remote already held each record on it): a log whose tip this process pushed is not
/// pushed again. Only this executor writes its log, so the tip it pushed stays the remote's
/// until it writes the next record, and that record's own push carries it.
///
/// G886: a refused push joins the log to the remote's ([`reconcile_own`]).
pub fn push(repo: &Repo, executor: &str) {
    let name = log_ref(executor);
    let Some(tip) = repo.git.ref_target(&name).ok().flatten() else {
        return;
    };
    if on_remote(repo, &name).as_deref() == Some(tip.as_str()) {
        return;
    }
    if repo
        .git
        .run(&["push", "-q", repo.remote(), &format!("{name}:{name}")])
        .is_ok()
    {
        pushed(repo, &name, &tip);
        return;
    }
    // G886: a refused push of a log apart from the remote's is refused again at every pass, and
    // the log rides every landing's publishing push, so it is joined to the remote's now.
    reconcile_own(repo, executor);
}

/// G860: the tip of each log this process pushed, by repository and log ref.
static PUSHED: std::sync::Mutex<BTreeMap<(PathBuf, String), String>> =
    std::sync::Mutex::new(BTreeMap::new());

/// G860: `tip` of log `name` reached the remote in a push of this process.
pub fn pushed(repo: &Repo, name: &str, tip: &str) {
    if let Ok(mut pushed) = PUSHED.lock() {
        pushed.insert((repo.common_dir.clone(), name.to_owned()), tip.to_owned());
    }
}

/// G860: the tip of log `name` this process last pushed, if it pushed one.
fn on_remote(repo: &Repo, name: &str) -> Option<String> {
    PUSHED
        .lock()
        .ok()?
        .get(&(repo.common_dir.clone(), name.to_owned()))
        .cloned()
}

/// The tip of every executor log this repository holds, by executor name.
///
/// # Errors
///
/// A git fault.
pub fn tips(git: &Git) -> Result<BTreeMap<String, String>, String> {
    let listed = git
        .run(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            LOG_PREFIX,
        ])
        .map_err(|error| error.message())?;
    Ok(listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, tip)| {
            (
                name.trim_start_matches(LOG_PREFIX).to_owned(),
                tip.to_owned(),
            )
        })
        .collect())
}

/// What [`events_since`] read: the events, the log tips a later read goes on from, and whether
/// the limit left events unread.
#[derive(Debug, Default)]
pub struct Events {
    pub events: Vec<Value>,
    pub tips: BTreeMap<String, String>,
    pub more: bool,
}

/// The `bay.event/1` records appended to the logs at `tips` after the tips in `since`, oldest
/// first per log, at most `limit` in all; a log `since` does not name, or names by a commit
/// this repository lacks, is read from its start. A log whose tip is its tip in `since` costs no
/// git call. Only event commits are read, found by their subjects in one `git log` per log that
/// moved, and their records in one `cat-file --batch`. A log the limit stopped has, in the
/// result's tips, the last event read from it (or where it was read from), so the next read goes
/// on from there.
///
/// # Errors
///
/// A git fault.
pub fn events_since(
    git: &Git,
    since: &BTreeMap<String, String>,
    tips: &BTreeMap<String, String>,
    limit: usize,
) -> Result<Events, String> {
    let mut out = Events::default();
    for (executor, tip) in tips {
        if since.get(executor) == Some(tip) {
            out.tips.insert(executor.clone(), tip.clone());
            continue;
        }
        let from = since.get(executor).filter(|from| {
            git.run(&["cat-file", "-e", &format!("{from}^{{commit}}")])
                .is_ok()
        });
        let mut args = vec![
            "log".to_owned(),
            "--reverse".to_owned(),
            "--format=%H %s".to_owned(),
            tip.clone(),
        ];
        if let Some(from) = from {
            args.push(format!("^{from}"));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let commits = git.run(&args).map_err(|error| error.message())?;
        let events: Vec<&str> = commits
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(_, subject)| subject.starts_with("event "))
            .map(|(commit, _)| commit)
            .collect();
        let room = limit.saturating_sub(out.events.len());
        let stopped = events.len() > room;
        let taken = &events[..events.len().min(room)];
        for text in records(git, taken)?.into_iter().flatten() {
            if let Ok(record) = serde_json::from_str::<Value>(&text)
                && record["schema"] == EVENT_SCHEMA
            {
                out.events.push(record);
            }
        }
        out.more |= stopped;
        let reached = if stopped {
            taken
                .last()
                .map(|commit| (*commit).to_owned())
                .or_else(|| from.cloned())
        } else {
            Some(tip.clone())
        };
        if let Some(reached) = reached {
            out.tips.insert(executor.clone(), reached);
        }
    }
    Ok(out)
}

/// How many of the newest events of each log [`wake_failing`] reads.
const WAKE_WINDOW: usize = 40;

/// How many attempted wakes, at least, must all have failed for [`wake_failing`] to warn.
const WAKE_FAILED_AT_LEAST: usize = 3;

/// R11 (2026-10-27: 0 of 102 wakes reached a seat in a day, and nothing showed it): a
/// `wake_failing` warning when every wake attempted among the newest events of the logs this
/// repository holds failed, and there were at least [`WAKE_FAILED_AT_LEAST`]. It names how many
/// failed, the newest failure's cause (`why`, when its runner recorded one) and its change.
/// `None` when a wake got through, too few were attempted, or nothing can be read.
#[must_use]
pub fn wake_failing(git: &Git) -> Option<Value> {
    let tips = tips(git).ok()?;
    let mut wakes: Vec<(String, Value)> = Vec::new();
    for tip in tips.values() {
        let listed = git
            .run(&["log", &format!("-{WAKE_WINDOW}"), "--format=%H %s", tip])
            .ok()?;
        let events: Vec<&str> = listed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(_, subject)| subject.starts_with("event "))
            .map(|(commit, _)| commit)
            .collect();
        for text in records(git, &events).ok()?.into_iter().flatten() {
            if let Ok(record) = serde_json::from_str::<Value>(&text)
                && record["wake"].is_object()
                && record["wake"]["result"] != "not_attempted"
            {
                let at = record["at"].as_str().unwrap_or_default().to_owned();
                wakes.push((at, record));
            }
        }
    }
    if wakes.len() < WAKE_FAILED_AT_LEAST
        || wakes
            .iter()
            .any(|(_, record)| record["wake"]["result"] != "uncertain")
    {
        return None;
    }
    let (_, newest) = wakes.iter().max_by(|a, b| a.0.cmp(&b.0))?;
    Some(serde_json::json!({
        "code": "wake_failing",
        "failed": wakes.len(),
        "why": newest["wake"]["why"],
        "change": newest["change"],
        "at": newest["at"],
        "note": "every recent wake of a change's author failed, so no one is told of refusals: run bay plugin test wake",
    }))
}

/// The `record.json` of each of `commits`, read in one `cat-file --batch`: `None` for a commit
/// with no such blob, or one that is not UTF-8.
fn records(git: &Git, commits: &[&str]) -> Result<Vec<Option<String>>, String> {
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    let input: String = commits
        .iter()
        .map(|commit| [commit, ":record.json\n"].concat())
        .collect();
    let bytes = git
        .run_bytes(&["cat-file", "--batch"], &[], Some(input.as_bytes()))
        .map_err(|error| error.message())?;
    let short = || "cat-file --batch: a short answer".to_owned();
    let mut rest = bytes.as_slice();
    let mut out = Vec::with_capacity(commits.len());
    for _ in commits {
        let end = rest
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or_else(short)?;
        let header = String::from_utf8_lossy(&rest[..end]).into_owned();
        rest = &rest[end + 1..];
        // `<oid> <type> <size>`, or `<name> missing` for an object the commit lacks.
        let fields: Vec<&str> = header.split(' ').collect();
        let [_, kind, size] = fields[..] else {
            out.push(None);
            continue;
        };
        let size: usize = size
            .parse()
            .map_err(|_| format!("cat-file --batch: {header}"))?;
        let body = rest.get(..size).ok_or_else(short)?;
        rest = rest.get(size + 1..).ok_or_else(short)?;
        out.push(
            (kind == "blob")
                .then(|| String::from_utf8(body.to_vec()).ok())
                .flatten(),
        );
    }
    Ok(out)
}

/// G316: the published terminal records of `changes`, one per operation, from every executor
/// log this repository holds, in three `git` spawns however long the logs are: one
/// `for-each-ref` of the logs, one `git log` of their subjects, and one `cat-file --batch` of
/// only the records whose subject names an operation of one of `changes`
/// (`terminal record <change>.<n>`). No git call when `changes` is empty.
///
/// # Errors
///
/// A git fault.
pub fn published_of(git: &Git, changes: &BTreeSet<&str>) -> Result<Vec<Value>, String> {
    if changes.is_empty() {
        return Ok(Vec::new());
    }
    let tips = tips(git)?;
    if tips.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["log".to_owned(), "--format=%H %s".to_owned()];
    args.extend(tips.into_values());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let listed = git.run(&args).map_err(|error| error.message())?;
    let commits: Vec<&str> = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, subject)| {
            subject
                .strip_prefix("terminal record ")
                .and_then(|op_id| op_id.rsplit_once('.'))
                .is_some_and(|(change, _)| changes.contains(change))
        })
        .map(|(commit, _)| commit)
        .collect();
    let mut seen = BTreeSet::new();
    Ok(records(git, &commits)?
        .into_iter()
        .flatten()
        .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|record| record["schema"] != EVENT_SCHEMA && record["outcome"] == "published")
        .filter(|record| seen.insert(record["op_id"].to_string()))
        .collect())
}

/// G1164: the refusal events of every executor log this repository holds, from the log commits
/// made at or after `since` (Unix seconds): the `check_failed` and `refused` ones, read as
/// [`published_of`] reads, in three `git` spawns however long the logs are. Each id once
/// (`one_per_id`).
///
/// # Errors
///
/// A git fault.
pub fn refusals_since(git: &Git, since: u64) -> Result<Vec<Value>, String> {
    let tips = tips(git)?;
    if tips.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec![
        "log".to_owned(),
        "--format=%H %s".to_owned(),
        format!("--since={}", crate::clock::rfc3339_of(since)),
    ];
    args.extend(tips.into_values());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let listed = git.run(&args).map_err(|error| error.message())?;
    let commits: Vec<&str> = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, subject)| {
            subject.starts_with("event check_failed ") || subject.starts_with("event refused ")
        })
        .map(|(commit, _)| commit)
        .collect();
    Ok(one_per_id(
        records(git, &commits)?
            .into_iter()
            .flatten()
            .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(|record| record["schema"] == EVENT_SCHEMA),
    ))
}

/// Each event id of `events` once. Two runners may write one event, and a later pass writes one
/// a log lacked with no `detail` (`crate::publish::recover_events`): a copy that holds a
/// `detail` is kept over one that does not.
fn one_per_id(events: impl Iterator<Item = Value>) -> Vec<Value> {
    let mut kept: BTreeMap<String, Value> = BTreeMap::new();
    for event in events {
        let Some(id) = event["id"].as_str().map(str::to_owned) else {
            continue;
        };
        if kept.get(&id).is_none_or(|held| held["detail"].is_null()) {
            kept.insert(id, event);
        }
    }
    kept.into_values().collect()
}

/// G786: the published terminal records of every change, from every executor log this
/// repository holds, published at or after `since` (Unix seconds).
///
/// G1286 (a measurement, 2026-12-23: a store of 9,018 log entries, where a status read all of
/// them for the landings of its last 16 hours): only the records whose log commit is no older
/// than `since`, less [`CLOCK_SLACK_S`], are read. A record's commit is made once its landing's
/// time is known, so an older commit holds no later landing.
///
/// # Errors
///
/// A git fault.
pub fn published_since(git: &Git, since: u64) -> Result<Vec<Value>, String> {
    let from = since.saturating_sub(CLOCK_SLACK_S);
    let read = terminals(git, &|filed| filed.at >= from)?;
    Ok(read
        .into_iter()
        .filter(|record| {
            record["outcome"] == "published"
                && record["published_at"]
                    .as_u64()
                    .is_some_and(|at| at >= since)
        })
        .collect())
}

/// How far a log commit's time may be behind the landing time its record holds: the clock of a
/// machine may be set back between the two.
const CLOCK_SLACK_S: u64 = 3600;

/// Every terminal record for change `id`, from every executor log this repository holds: only
/// the records whose subject names an operation of `id` are read (G1286).
///
/// # Errors
///
/// A git fault.
pub fn records_for(git: &Git, id: &str) -> Result<Vec<Value>, String> {
    let read = terminals(git, &|filed| filed.change == id)?;
    Ok(read
        .into_iter()
        .filter(|record| record["change"] == id)
        .collect())
}

/// One terminal record of a log, as its commit names it: nothing of the record is read.
struct Filed {
    commit: String,
    /// The commit's time, in Unix seconds.
    at: u64,
    /// The change its subject names.
    change: String,
}

/// The terminal records whose log commit `keep` takes, log by log, the newest of each first.
fn terminals(git: &Git, keep: &dyn Fn(&Filed) -> bool) -> Result<Vec<Value>, String> {
    let filed = filed(git)?;
    let commits: Vec<&str> = filed
        .iter()
        .filter(|filed| keep(filed))
        .map(|filed| filed.commit.as_str())
        .collect();
    Ok(records(git, &commits)?
        .into_iter()
        .flatten()
        .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|record| record["schema"] != EVENT_SCHEMA)
        .collect())
}

/// What every executor log's commits say of their terminal records, listed once per state of the
/// logs: one `git log` a log, kept while the logs' tips stay where they were. `bay status` asks
/// for each change's records in turn, and before it read every log once per change, one
/// process per commit (W5: 22,533 reads on a queue of 87 changes).
fn filed(git: &Git) -> Result<std::sync::Arc<Vec<Filed>>, String> {
    use std::sync::{Arc, Mutex};
    static READ: Mutex<Option<(String, Arc<Vec<Filed>>)>> = Mutex::new(None);
    // G773 (a measurement, 2026-11-17: a listing's threads each listed the logs' tips before the
    // first read was kept, 20 listings in one read): one thread reads, the others wait for it.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tips = git
        .run(&[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            LOG_PREFIX,
        ])
        .map_err(|error| error.message())?;
    let key = format!("{}\n{tips}", git.dir().display());
    if let Some((read, filed)) = READ.lock().ok().as_deref().and_then(Option::as_ref)
        && *read == key
    {
        return Ok(Arc::clone(filed));
    }
    // G1381 (a measurement, 2026-12-28: seven logs of 3,000 to 7,000 commits, read one after the
    // other, were 0.45 s of a 0.95 s look at an agent): the logs are read side by side, and kept
    // in the order of their names.
    let read: Vec<Result<String, String>> = std::thread::scope(|scope| {
        let logs: Vec<_> = tips
            .lines()
            .filter_map(|line| line.split_once(' ').map(|(_, name)| name))
            .map(|name| {
                scope.spawn(move || {
                    git.run(&["log", "--format=%H %ct %s", name])
                        .map_err(|error| error.message())
                })
            })
            .collect();
        logs.into_iter()
            .map(|log| {
                log.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    let mut out = Vec::new();
    for listed in read {
        let listed = listed?;
        out.extend(listed.lines().filter_map(|line| {
            let mut fields = line.splitn(3, ' ');
            let (commit, at, subject) = (fields.next()?, fields.next()?, fields.next()?);
            let (change, _) = subject.strip_prefix("terminal record ")?.rsplit_once('.')?;
            Some(Filed {
                commit: commit.to_owned(),
                at: at.parse().ok()?,
                change: change.to_owned(),
            })
        }));
    }
    let filed = Arc::new(out);
    if let Ok(mut read) = READ.lock() {
        *read = Some((key, Arc::clone(&filed)));
    }
    Ok(filed)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{LOG_PREFIX, events_since, held_events, lacking};
    use crate::change::RECORD_IDENTITY;
    use crate::git::Git;
    use serde_json::json;

    /// Appends one commit holding `record` to log `a`, under `subject`, as `append` writes it.
    fn add(git: &Git, record: &serde_json::Value, subject: &str) -> String {
        let blob = git
            .run_with(
                &["hash-object", "-w", "--stdin"],
                &[],
                Some(record.to_string().as_bytes()),
            )
            .unwrap();
        let entry = format!("100644 blob {blob}\trecord.json\n");
        let tree = git
            .run_with(&["mktree"], &[], Some(entry.as_bytes()))
            .unwrap();
        let name = format!("{LOG_PREFIX}a");
        let parent = git.ref_target(&name).unwrap();
        let mut args = vec!["commit-tree", &tree, "--no-gpg-sign", "-m", subject];
        if let Some(parent) = &parent {
            args.extend(["-p", parent]);
        }
        let commit = git.run_with(&args, RECORD_IDENTITY, None).unwrap();
        git.run(&["update-ref", &name, &commit]).unwrap();
        commit
    }

    #[test]
    fn a_limit_stops_the_read_where_the_next_one_goes_on() {
        let dir = std::env::temp_dir().join(format!("bay-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = Git::new(&dir);
        git.run(&["init", "-q"]).unwrap();
        let event = |n: u32| json!({"schema": "bay.event/1", "id": format!("evt_{n}")});
        let first = add(&git, &event(1), "event refused evt_1");
        add(&git, &json!({"op_id": "c.1"}), "terminal record c.1");
        let second = add(&git, &event(2), "event refused evt_2");
        add(&git, &event(3), "event refused evt_3");
        let tips = super::tips(&git).unwrap();

        let read = events_since(&git, &BTreeMap::new(), &tips, 2).unwrap();
        let ids: Vec<&str> = read
            .events
            .iter()
            .map(|event| event["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["evt_1", "evt_2"]);
        assert!(read.more);
        assert_eq!(read.tips["a"], second);
        let rest = events_since(&git, &read.tips, &tips, 2).unwrap();
        assert_eq!(rest.events.len(), 1);
        assert_eq!(rest.events[0]["id"], "evt_3");
        assert!(!rest.more);
        assert_eq!(rest.tips, tips);
        let since = [("a".to_owned(), first.clone())].into();
        let none = events_since(&git, &since, &tips, 0).unwrap();
        assert!(none.more);
        assert_eq!(none.events.len(), 0);
        assert_eq!(none.tips["a"], first);

        let held: Vec<String> = held_events(&git).unwrap().into_iter().collect();
        assert_eq!(held, ["evt_1", "evt_2", "evt_3"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G1286. A record that a read has no need of holds what the read asks for, so a read that
    /// opened it would answer it.
    ///
    /// Mutants: `published_since` keeps every record (`old.1` is answered); `records_for` does
    /// (`other.1` is); `filed` lists one log only (`new.2` is lost); `CLOCK_SLACK_S` is 0
    /// (`back.1` is lost).
    #[test]
    fn a_read_of_the_logs_opens_only_the_records_it_asks_for() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        let terminal = |op: &str, change: &str| {
            json!({"schema": "bay.terminal/1", "op_id": op, "change": change,
                   "outcome": "published", "published_at": 1_999_995})
        };
        // One commit of log `log`, made at `time`.
        let at = |log: &str, time: u64, record: &serde_json::Value, subject: &str| {
            let made = add(&git, record, subject);
            let name = format!("{LOG_PREFIX}{log}");
            let parent = git.ref_target(&name).unwrap();
            let tree = format!("{made}^{{tree}}");
            let mut args = vec!["commit-tree", &tree, "--no-gpg-sign", "-m", subject];
            if let Some(parent) = &parent {
                args.extend(["-p", parent]);
            }
            let date = format!("@{time} +0000");
            let mut envs = RECORD_IDENTITY.to_vec();
            envs.push(("GIT_COMMITTER_DATE", &date));
            let commit = git.run_with(&args, &envs, None).unwrap();
            git.run(&["update-ref", &name, commit.trim()]).unwrap();
        };
        at(
            "x",
            1_000_000,
            &terminal("old.1", "old"),
            "terminal record old.1",
        );
        at(
            "x",
            2_000_000,
            &terminal("new.1", "new"),
            "terminal record new.1",
        );
        at(
            "x",
            2_000_001,
            &terminal("other.1", "new"),
            "terminal record other.1",
        );
        // A clock set back between a landing and its record hides no landing.
        at(
            "x",
            1_998_000,
            &terminal("back.1", "back"),
            "terminal record back.1",
        );
        at(
            "x",
            2_000_010,
            &json!({"schema": "bay.event/1", "id": "evt_1", "change": "new"}),
            "event refused evt_1",
        );
        at(
            "y",
            2_000_002,
            &terminal("new.2", "new"),
            "terminal record new.2",
        );
        // The log `add` wrote its commits to is none of this case's.
        git.run(&["update-ref", "-d", &format!("{LOG_PREFIX}a")])
            .unwrap();

        let ops = |read: Vec<serde_json::Value>| -> Vec<String> {
            read.iter()
                .map(|record| record["op_id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(
            ops(super::published_since(&git, 1_999_990).unwrap()),
            ["back.1", "other.1", "new.1", "new.2"]
        );
        assert_eq!(
            ops(super::records_for(&git, "new").unwrap()),
            ["new.1", "new.2"]
        );
        assert_eq!(
            ops(super::records_for(&git, "none").unwrap()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_log_that_did_not_move_costs_no_git_call() {
        // A hook reads the logs at every step: one whose tip is where the read stopped is not
        // asked again. A repository that is not there answers no git call.
        let git = Git::new(std::env::temp_dir().join("bay-log-no-such-repository"));
        let tips: BTreeMap<String, String> = [("a".to_owned(), "1".repeat(40))].into();
        let read = events_since(&git, &tips, &tips, 100).unwrap();
        assert!(read.events.is_empty() && !read.more);
        assert_eq!(read.tips, tips);
    }

    #[test]
    fn a_log_rejoined_makes_no_terminal_record_again_that_the_remotes_line_holds() {
        // G927: a landing derived again after its push was taken writes its terminal record again,
        // apart from the one the push carried in its time alone. The join makes it once.
        let dir = std::env::temp_dir().join(format!("bay-log-rejoin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = Git::new(&dir);
        git.run(&["init", "-q"]).unwrap();
        let terminal = |op: &str, outcome: &str, at: u64| json!({"schema": "bay.terminal/1", "op_id": op, "outcome": outcome, "published_at": at});
        let fork = add(
            &git,
            &json!({"schema": "bay.event/1", "id": "evt_1"}),
            "event refused evt_1",
        );
        add(
            &git,
            &terminal("c.1", "published", 100),
            "terminal record c.1",
        );
        let remote = add(
            &git,
            &terminal("e.1", "abandoned", 100),
            "terminal record e.1",
        );
        let name = format!("{LOG_PREFIX}a");
        git.run(&["update-ref", &name, &fork]).unwrap();
        add(
            &git,
            &terminal("c.1", "published", 150),
            "terminal record c.1",
        );
        add(
            &git,
            &json!({"schema": "bay.event/1", "id": "evt_2"}),
            "event refused evt_2",
        );
        add(
            &git,
            &terminal("d.1", "published", 150),
            "terminal record d.1",
        );
        let local = add(
            &git,
            &terminal("e.1", "published", 150),
            "terminal record e.1",
        );

        let made: Vec<String> = lacking(&git, &local, &remote)
            .unwrap()
            .into_iter()
            .map(|(_, subject)| subject)
            .collect();

        assert_eq!(
            made,
            [
                "event refused evt_2",
                "terminal record d.1",
                "terminal record e.1"
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_event_id_is_kept_once_and_its_copy_with_a_detail_wins() {
        // GIVEN one event written twice, the later copy by a recovering pass with no detail,
        // and another written first with no detail and then with one
        let events = vec![
            json!({"id": "evt_a", "detail": {"checks": []}}),
            json!({"id": "evt_a", "detail": null}),
            json!({"id": "evt_b", "detail": null}),
            json!({"id": "evt_b", "detail": {"checks": []}}),
        ];
        // WHEN each id is kept once
        let kept = super::one_per_id(events.into_iter());
        // THEN both ids are kept, each with its detail
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(
            kept.iter().all(|event| !event["detail"].is_null()),
            "{kept:?}"
        );
    }
}
