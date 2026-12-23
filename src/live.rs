//! The machine's live summary ref, `refs/bay/live/<machine>` (`DESIGN` § 11a, § 10a, § 4;
//! ruling R1).
//!
//! A machine publishes its sessions so other machines see them by an ordinary fetch. The ref
//! holds one parentless commit whose tree is `live.json` alone (schema `bay.live/1`): the
//! machine's name, the time it was written, the fingerprint of the agent key that signs it, and
//! one row per live session. A row is a projection of the session's latest work record line
//! (`INTERFACES` § 5a): session, when it started (G166), actor, change, state, event, agent,
//! context use, whether its view holds uncheckpointed edits (ruling R7) and time. Local paths
//! (repository, view, files) stay in the local record. A row whose time is older than the takeover window is reaped: a session
//! that died without `SessionEnd` stops counting once its own heartbeat is that old, however
//! often a sibling session on the machine fires. Each write
//! replaces the ref with a new parentless commit; the host's reflog keeps its history. With a
//! key registry the commit is signed by this box's agent key; the host hook binds the ref to
//! its first key, and one key to one live ref.
//!
//! The machine name is repository-local `git config bay.machine` (install writes it), by default
//! the host name folded to `[a-z0-9-]{1,32}`, and is an operator name (§ 10a).
//!
//! A hook event never pushes and never waits: it starts one detached `bay live push --paced`
//! unless one is running. The pusher holds a lock file for its whole life and looks at the
//! session records once a heartbeat (`[runner] heartbeat_s`), so pushes stay one per heartbeat
//! and two pushers never overwrite a newer summary with an older one. G876 (a measurement,
//! 2026-11-23: a machine of 14 sessions pushed its summary about 190 times an hour, at about
//! 8 s a push, while what a reader decides on changed about 30 times an hour): it pushes at once
//! only when the summary out no longer says what a reader decides on ([`due`]): which session
//! holds which change for which actor, or a row that would read as older than the takeover
//! window while its session is newer. A change only in a row's time, state, event, wait or
//! context waits for the keep-alive ([`keep_alive`], a sixth of the takeover window), so the
//! summary out is never more than that behind its records, and a burst of events still ends with
//! its latest state published. The pusher ends when the summary out says what the records say;
//! one that ends after [`MAX_ROUNDS`] pushes with the summary out of date starts a successor.
//! Its last outcome is kept in `<git-common-dir>/bay/live-push.json`, which `bay doctor` shows
//! when it failed, and from which a successor reads the summary out.
//!
//! G314: the summary also carries `doctor`, this machine's last `bay doctor` verdict
//! ([`DOCTOR_FIELDS`]): doctor writes and pushes the summary with it ([`publish_doctor`]), and
//! every later write carries the block forward, so the ref is the one home of the machine's
//! readiness. A machine with a verdict and no session records still publishes its summary, with
//! no sessions.
//!
//! G1013 (a measurement, 2026-12-02: four stores of one repository on one machine, the agents'
//! clone, two runners' clones and a job's clone, each wrote the machine's one live ref with its
//! own rows alone, so a runner's doctor verdict pushed a summary of no sessions over ten agent
//! sessions, the agents' pusher pushed them back, and pushes met each other as `stale info`
//! refusals about 130 times a day): every row names the store that wrote it ([`store_tag`]),
//! and a store's write replaces only its own rows. It builds on the summary out, the one it
//! last pushed, and pushes by compare-and-swap on that summary's commit; when another store
//! wrote since, the push is refused, the store reads the remote's summary and writes again
//! ([`publish`]). The `doctor` block names its store and whether that store records sessions
//! (`doctor_of`): the verdict of a store that records none (a runner's clone) never replaces
//! the verdict of one that does ([`doctor_for`]).
//!
//! § 4: a heartbeat naming a change counts as that change's activity only when it is signed by
//! the actor the change chain records as its current actor, and its row of the change is fresh
//! ([`heartbeat_of`]).

use std::io::{Read as _, Seek as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::git::{Git, GitError};
use crate::registry::{KeyClass, Registry};
use crate::repo::Repo;
use crate::result::BayResult;
use crate::signing::{self, Keys};

pub const LIVE_PREFIX: &str = crate::names::LIVE;
pub const LIVE_SCHEMA: &str = "bay.live/1";
pub const LIVE_FILE: &str = "live.json";
/// Repository-local Git config naming this machine.
pub const MACHINE_KEY: &str = "bay.machine";
/// The largest `live.json` the host accepts.
pub const LIVE_MAX_BYTES: u64 = 32 * 1024;
/// The most rows a summary carries: the newest ones.
const LIVE_MAX_ROWS: usize = 64;
/// The fields of a work record line a row keeps.
const ROW_FIELDS: [&str; 15] = [
    "session",
    "product",
    "waiting_for",
    "started",
    "actor",
    "actor_source",
    "permission_mode",
    "change",
    "state",
    "event",
    "agent",
    "context",
    "uncheckpointed",
    "uncheckpointed_unknown",
    "at",
];
/// The field of a summary that carries this machine's last `bay doctor` verdict (G314).
pub const DOCTOR_FIELD: &str = "doctor";
/// The fields of a `doctor` block: no path and no secret, only names, states and versions.
pub const DOCTOR_FIELDS: [&str; 8] = [
    "at",
    "bay_version",
    "decision",
    "reason",
    "red",
    "hooks",
    "sandbox",
    "role",
];
/// G1013: the field of a row, and of a `doctor_of` block, naming the store that wrote it
/// ([`store_tag`]).
pub const STORE_FIELD: &str = "store";
/// G1013: the field of a summary naming the store whose `bay doctor` verdict its `doctor` block
/// is, and whether that store records sessions.
pub const DOCTOR_OF_FIELD: &str = "doctor_of";
/// G1013: the most pushes one write makes while the remote's live ref moves under it.
const LEASE_TRIES: u32 = 3;
/// The most of a session record's tail read for its latest line.
const TAIL_BYTES: u64 = 64 * 1024;
/// The most pushes one pusher makes before it exits.
const MAX_ROUNDS: u32 = 6;

#[must_use]
pub fn live_ref(machine: &str) -> String {
    format!("{LIVE_PREFIX}{machine}")
}

/// A host name folded to an operator name: lower case, every other character `-`, at most 32
/// characters, no leading or trailing `-`; `machine` when nothing is left.
#[must_use]
pub fn fold(host: &str) -> String {
    let folded: String = host
        .trim()
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let folded = folded.trim_matches('-');
    if folded.is_empty() {
        "machine".to_owned()
    } else {
        folded.to_owned()
    }
}

fn hostname() -> String {
    let mut cmd = Command::new("hostname");
    cmd.stdin(Stdio::null());
    crate::git::run_bounded(cmd, "hostname")
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default()
}

fn configured(git: &Git) -> Option<String> {
    git.config_get(MACHINE_KEY)
        .ok()
        .flatten()
        .filter(|name| !name.is_empty())
}

/// This machine's name: `bay.machine`, else the folded host name.
///
/// # Errors
///
/// `bay.machine` is not an operator name.
pub fn machine(git: &Git) -> Result<String, String> {
    let name = configured(git).unwrap_or_else(|| fold(&hostname()));
    crate::names::operator_name(&name).map_err(|why| format!("{MACHINE_KEY}: {why}"))?;
    Ok(name)
}

/// Install's write: sets `bay.machine` in the repository's local config when it is unset.
///
/// # Errors
///
/// The configured name is not an operator name, or Git cannot write the config.
pub fn ensure_machine(git: &Git) -> Result<String, String> {
    let name = machine(git)?;
    if configured(git).is_none() {
        git.run(&["config", "--local", MACHINE_KEY, &name])
            .map_err(|error| error.message())?;
    }
    Ok(name)
}

fn sessions_dir(repo: &Repo) -> PathBuf {
    repo.common_dir.join("bay").join("sessions")
}

fn bay_dir(repo: &Repo) -> PathBuf {
    repo.common_dir.join("bay")
}

/// G1013: the tag of this store's rows: the first 8 bytes of the SHA-256 of its Git common
/// directory's path, in hex. The path itself stays local; two stores of one machine have two
/// tags, and the worktrees of one store share one.
#[must_use]
pub fn store_tag(repo: &Repo) -> String {
    let path = std::fs::canonicalize(&repo.common_dir).unwrap_or_else(|_| repo.common_dir.clone());
    let digest = <sha2::Sha256 as sha2::Digest>::digest(path.to_string_lossy().as_bytes());
    crate::agent_settings::hex(&digest[..8])
}

/// `rows`, each tagged with `store` (G1013).
fn tagged(rows: Vec<Value>, store: &str) -> Vec<Value> {
    rows.into_iter()
        .map(|mut row| {
            row[STORE_FIELD] = json!(store);
            row
        })
        .collect()
}

/// G1013: the rows a summary of the store `store` written at `now` carries: `own`, its rows,
/// and each row of `base`, the summary out, that another store wrote and that is neither ended
/// nor `window` or more old; the newest [`LIVE_MAX_ROWS`], ordered by session. A row that names
/// no store was written by a bay before G1013 and is left out: that writer replaces the whole
/// summary anyway.
#[must_use]
pub fn merged_rows(
    own: Vec<Value>,
    base: Option<&Value>,
    store: &str,
    now: u64,
    window: u64,
) -> Vec<Value> {
    let others = base
        .and_then(|summary| summary["sessions"].as_array())
        .into_iter()
        .flatten()
        .filter(|row| row[STORE_FIELD].as_str().is_some_and(|tag| tag != store))
        .filter(|row| row["state"] != "ended")
        .cloned();
    let mut rows: Vec<(u64, Value)> = own
        .into_iter()
        .chain(others)
        .filter_map(|row| {
            let at = unix_at(&row)?;
            (now.saturating_sub(at) < window).then_some((at, row))
        })
        .collect();
    rows.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    rows.truncate(LIVE_MAX_ROWS);
    let mut rows: Vec<Value> = rows.into_iter().map(|(_, row)| row).collect();
    rows.sort_by(|a, b| a["session"].as_str().cmp(&b["session"].as_str()));
    rows
}

/// G1013: the `doctor` block a summary of the store `store` carries, with its `doctor_of`:
/// `mine`, this store's verdict, unless `base`, the summary out, carries the verdict of
/// another store that records sessions while this one records none (`records`), since a
/// runner's clone never stands for the machine its agents work on; without a verdict of its
/// own, the one out, carried forward. `None` when there is neither.
#[must_use]
pub fn doctor_for(
    mine: Option<Value>,
    records: bool,
    store: &str,
    base: Option<&Value>,
) -> Option<(Value, Value)> {
    let out = base.and_then(|summary| {
        let block = doctor_block(&summary[DOCTOR_FIELD])?;
        Some((block, summary[DOCTOR_OF_FIELD].clone()))
    });
    let Some(verdict) = mine else {
        return out;
    };
    let outranked = !records
        && out
            .as_ref()
            .is_some_and(|(_, of)| of["sessions"] == true && of[STORE_FIELD] != store);
    if outranked {
        return out;
    }
    Some((verdict, json!({"store": store, "sessions": records})))
}

/// The latest line of one session record.
fn last_line(path: &Path) -> Option<Value> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(std::io::SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .ok()?;
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    text.lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
}

/// The files `session` last wrote on this machine, from the tail of its local record: the
/// latest line whose `wrote` lists any file, as `{"wrote": [...], "wrote_at": ...}`; an empty
/// list when the tail names none; `null` fields when there is no record. A session id that is
/// not a plain file name is never read.
#[must_use]
pub fn last_wrote(repo: &Repo, session: &str) -> Value {
    let plain = !session.is_empty()
        && session != "."
        && session != ".."
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    let unknown = json!({"wrote": null, "wrote_at": null});
    if !plain {
        return unknown;
    }
    let path = sessions_dir(repo).join(format!("{session}.jsonl"));
    let Ok(mut file) = std::fs::File::open(path) else {
        return unknown;
    };
    let len = file.metadata().map_or(0, |meta| meta.len());
    let mut text = String::new();
    if file
        .seek(std::io::SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .and_then(|_| file.read_to_string(&mut text))
        .is_err()
    {
        return unknown;
    }
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|line| {
            line["wrote"]
                .as_array()
                .is_some_and(|wrote| !wrote.is_empty())
        })
        .map_or_else(
            || json!({"wrote": [], "wrote_at": null}),
            |line| json!({"wrote": line["wrote"], "wrote_at": line["at"]}),
        )
}

/// The Unix time now.
#[must_use]
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The Unix time of a summary's or row's `at`.
#[must_use]
pub fn unix_at(value: &Value) -> Option<u64> {
    value["at"].as_str().and_then(crate::clock::unix_of)
}

/// The rows a summary written at `now` carries for these latest record lines: each line's
/// [`ROW_FIELDS`], ended sessions and rows whose own time is `window` or more before `now`
/// left out, at most [`LIVE_MAX_ROWS`] (the newest), ordered by session.
#[must_use]
pub fn rows_of(lines: Vec<Value>, now: u64, window: u64) -> Vec<Value> {
    let mut rows: Vec<(u64, Value)> = lines
        .into_iter()
        .filter(|line| line["state"] != "ended")
        .filter_map(|line| {
            let at = unix_at(&line)?;
            (now.saturating_sub(at) < window).then_some((at, line))
        })
        .map(|(at, line)| {
            let row: Map<String, Value> = ROW_FIELDS
                .iter()
                .filter_map(|field| {
                    line.get(*field)
                        .filter(|value| !value.is_null())
                        .map(|value| ((*field).to_owned(), value.clone()))
                })
                .collect();
            (at, Value::Object(row))
        })
        .collect();
    rows.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    rows.truncate(LIVE_MAX_ROWS);
    let mut rows: Vec<Value> = rows.into_iter().map(|(_, row)| row).collect();
    rows.sort_by(|a, b| a["session"].as_str().cmp(&b["session"].as_str()));
    rows
}

/// The latest line of every session this repository records on this machine; `None` when it
/// records none.
#[must_use]
pub fn lines(repo: &Repo) -> Option<Vec<Value>> {
    let entries = std::fs::read_dir(sessions_dir(repo)).ok()?;
    Some(
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            .filter_map(|path| last_line(&path))
            .collect(),
    )
}

/// The `doctor` block of `value` ([`DOCTOR_FIELDS`] alone); `None` when it carries none.
#[must_use]
pub fn doctor_block(value: &Value) -> Option<Value> {
    let block = value.as_object()?;
    Some(Value::Object(
        DOCTOR_FIELDS
            .iter()
            .filter_map(|field| {
                block
                    .get(*field)
                    .map(|held| ((*field).to_owned(), held.clone()))
            })
            .collect(),
    ))
}

/// G314: the `doctor` block the local live ref of `machine` carries: this machine's last
/// verdict as it last wrote it. `None` without the ref, or a summary that carries none.
#[must_use]
pub fn doctor_at(git: &Git, machine: &str) -> Option<Value> {
    let tip = git
        .run(&["rev-parse", "--verify", "-q", &live_ref(machine)])
        .ok()?;
    let summary = summary_at(git, tip.trim()).ok().flatten()?;
    doctor_block(&summary[DOCTOR_FIELD])
}

/// G1013: the remote's live ref of this machine as a write of this store builds on it: its tip
/// (`None` where the remote holds none) and the summary that tip carries.
struct Base {
    tip: Option<String>,
    summary: Option<Value>,
}

impl Base {
    /// The summary this store last pushed, which the remote still holds unless another store
    /// wrote since; `None` when its last push failed or pushed nothing.
    fn last_pushed(repo: &Repo) -> Option<Self> {
        let last = last_push(&repo.common_dir)?;
        if last["ok"] != true {
            return None;
        }
        let tip = last["detail"]["commit"].as_str()?.to_owned();
        let summary = summary_at(&repo.git, &tip).ok().flatten()?;
        Some(Self {
            tip: Some(tip),
            summary: Some(summary),
        })
    }

    /// The remote's live ref of `machine` as it is now, fetched into this store's copy of the
    /// fleet's live refs (`crate::fleet`), the copy `bay status` keeps of the same ref.
    fn remote(repo: &Repo, machine: &str) -> Result<Self, String> {
        let name = live_ref(machine);
        let copy = format!("{}{machine}", crate::fleet::FLEET_PREFIX);
        let refspec = format!("+{name}:{copy}");
        if let Err(error) = repo
            .git
            .run(&["fetch", "-q", "--no-tags", repo.remote(), &refspec])
        {
            let why = error.message();
            if why.contains("couldn't find remote ref") {
                return Ok(Self {
                    tip: None,
                    summary: None,
                });
            }
            return Err(format!("{name} could not be read from the remote: {why}"));
        }
        let tip = repo
            .git
            .run(&["rev-parse", "--verify", "-q", &copy])
            .map_err(|error| error.message())?
            .trim()
            .to_owned();
        let summary = summary_at(&repo.git, &tip)?;
        Ok(Self {
            tip: Some(tip),
            summary,
        })
    }
}

/// Writes this store's summary commit on `base` and points the local live ref at it: this
/// store's rows and every fresh row of another store `base` carries ([`merged_rows`]), with the
/// `doctor` block [`doctor_for`] chooses from `doctor`, this store's verdict (G314), and the
/// one `base` carries. `None` when this store has no session records here and no verdict of
/// its own to publish.
fn write_with(
    repo: &Repo,
    doctor: Option<Value>,
    base: &Base,
) -> Result<Option<(String, String)>, String> {
    let machine = machine(&repo.git)?;
    let store = store_tag(repo);
    let lines = lines(repo);
    let records = lines.is_some();
    let doctor = doctor_for(doctor, records, &store, base.summary.as_ref());
    let mine = doctor
        .as_ref()
        .is_some_and(|(_, of)| of[STORE_FIELD] == store.as_str());
    // A store with no session records speaks only for its own verdict (G314), and has nothing
    // to say when the summary out carries a verdict that outranks it (G1013).
    if !records && !mine {
        return Ok(None);
    }
    let lines = lines.unwrap_or_default();
    let git = &repo.git;
    let registry = Registry::current(git)?.filter(Registry::signs_all);
    let key = if registry.is_some() {
        Some(Keys::load(git).agent.ok_or(
            "the repository has a key registry and this machine has no agent key (git config bay.agentKey)",
        )?)
    } else {
        None
    };
    let mut summary = json!({
        "schema": LIVE_SCHEMA,
        "machine": machine,
        "at": crate::clock::now_rfc3339(),
    });
    let actor = crate::change::current_actor(&repo.common_dir)?.name;
    if let Some(key) = &key {
        // The host checks both against the signature and binds the ref to them (§ 10a).
        summary["key"] = json!(signing::fingerprint(key)?);
        let signer = registry
            .as_ref()
            .map_or(actor.as_str(), |registry| registry.agent_of(&actor));
        summary["signer"] = json!(signer);
    }
    let (now, window) = (unix_now(), repo.config.takeover().as_secs());
    let own = tagged(rows_of(lines, now, window), &store);
    summary["sessions"] = json!(merged_rows(own, base.summary.as_ref(), &store, now, window));
    if let Some((block, of)) = doctor {
        summary[DOCTOR_FIELD] = block;
        if !of.is_null() {
            summary[DOCTOR_OF_FIELD] = of;
        }
    }
    let mut text = serde_json::to_string_pretty(&summary).map_err(|error| error.to_string())?;
    text.push('\n');
    let blob = git
        .run_with(
            &["hash-object", "-w", "--stdin"],
            &[],
            Some(text.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let entry = format!("100644 blob {blob}\t{LIVE_FILE}\n");
    let tree = git
        .run_with(&["mktree"], &[], Some(entry.as_bytes()))
        .map_err(|error| error.message())?;
    let mut args: Vec<String> = Vec::new();
    if let Some(key) = &key {
        args.extend([
            "-c".to_owned(),
            "gpg.format=ssh".to_owned(),
            "-c".to_owned(),
            format!("user.signingkey={}", key.display()),
        ]);
    }
    args.extend(["commit-tree".to_owned(), tree]);
    args.push(if key.is_some() { "-S" } else { "--no-gpg-sign" }.to_owned());
    args.extend(["-m".to_owned(), format!("live {machine}")]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // Without a registry nothing is signed; the committer names the actor.
    let email = format!("{actor}@bay.invalid");
    let envs = [
        ("GIT_AUTHOR_NAME", actor.as_str()),
        ("GIT_AUTHOR_EMAIL", email.as_str()),
        ("GIT_COMMITTER_NAME", actor.as_str()),
        ("GIT_COMMITTER_EMAIL", email.as_str()),
    ];
    let commit = git
        .run_with(&args, &envs, None)
        .map_err(|error| error.message())?;
    let name = live_ref(&machine);
    git.run(&["update-ref", &name, &commit])
        .map_err(|error| error.message())?;
    Ok(Some((name, commit)))
}

/// G1013: writes this store's summary ([`write_with`]) on the summary out and pushes it by
/// compare-and-swap on the commit it was built on: the one this store last pushed, else the
/// remote's. A push refused because the ref moved (another store of the machine wrote it) reads
/// the remote's summary and writes again, at most [`LEASE_TRIES`] pushes.
fn publish(repo: &Repo, doctor: Option<&Value>) -> Result<Value, String> {
    let machine = machine(&repo.git)?;
    let mut base = match Base::last_pushed(repo) {
        Some(base) => base,
        None => Base::remote(repo, &machine)?,
    };
    for _ in 0..LEASE_TRIES {
        let Some((name, commit)) = write_with(repo, doctor.cloned(), &base)? else {
            return Ok(json!({"pushed": false, "why": "nothing to publish"}));
        };
        // The commit just written, never the local ref's name: a fetch of the remote's live
        // refs (`bay start`'s takeover watch) may move or prune that ref between the write and
        // the push.
        let lease = format!(
            "--force-with-lease={name}:{}",
            base.tip.as_deref().unwrap_or_default()
        );
        match repo.git.run(&[
            "push",
            "-q",
            &lease,
            repo.remote(),
            &format!("{commit}:{name}"),
        ]) {
            Ok(_) => return Ok(json!({"ref": name, "commit": commit, "pushed": true})),
            Err(error) if crate::git::ref_moved(&error.message()) => {
                base = Base::remote(repo, &machine)?;
            }
            Err(error) => return Err(format!("{name} could not be pushed: {}", error.message())),
        }
    }
    Err(format!(
        "{} moved on the remote under each of {LEASE_TRIES} pushes",
        live_ref(&machine)
    ))
}

/// G756: the doctor verdict this machine last published, and when, if it holds one.
#[must_use]
pub fn saved_doctor(repo: &Repo) -> Option<(Value, u64)> {
    let text = std::fs::read_to_string(bay_dir(repo).join("live-doctor.json")).ok()?;
    let held: Value = serde_json::from_str(&text).ok()?;
    Some((held["verdict"].clone(), held["at"].as_u64()?))
}

/// G744: the oldest a published doctor verdict that has not changed is left standing.
const DOCTOR_REPUBLISH_S: u64 = 600;

/// G314, for `bay doctor`: writes this machine's summary carrying `doctor`, its verdict, and
/// pushes it, waiting for the push. Best effort: the outcome is kept as a live push's is, so a
/// failure shows in doctor's `live` row, and it never changes doctor's result.
pub fn publish_doctor(repo: &Repo, doctor: &Value) {
    // G744 (a measurement, 2026-11-15: a machine ran `bay doctor` about once a minute, each
    // waiting on a push of its summary, 12 s at the median, for a verdict that never changed):
    // the verdict goes out when it changed, or when the one out is older than
    // DOCTOR_REPUBLISH_S; otherwise the summary out already says it.
    let sent = bay_dir(repo).join("live-doctor.json");
    let now = unix_now();
    // The verdict without its time: what it says, not when it was said.
    let mut said = doctor.clone();
    if let Some(said) = said.as_object_mut() {
        said.remove("at");
    }
    let same = std::fs::read_to_string(&sent)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .is_some_and(|held| {
            held["verdict"] == said
                && held["at"]
                    .as_u64()
                    .is_some_and(|at| now.saturating_sub(at) < DOCTOR_REPUBLISH_S)
        });
    if same {
        return;
    }
    let outcome = publish(repo, Some(doctor));
    if outcome.is_ok() {
        let held = json!({"verdict": said, "at": now}).to_string();
        let tmp = sent.with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(&tmp, held).is_ok() {
            let _ = crate::durable::rename(&tmp, &sent);
        }
    }
    if std::fs::create_dir_all(bay_dir(repo)).is_ok() {
        keep_outcome(repo, &outcome);
    }
}

/// The pusher's lock file and how old it may be before it is taken as left by a dead pusher.
fn lock_of(repo: &Repo) -> (PathBuf, Duration) {
    let stale = repo.config.heartbeat() * (MAX_ROUNDS + 2) + Duration::from_secs(180);
    (bay_dir(repo).join("live-push.lock"), stale)
}

/// Whether the lock file at `lock` was made less than `stale` ago.
#[must_use]
pub fn lock_is_held(lock: &Path, stale: Duration) -> bool {
    std::fs::metadata(lock)
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at.elapsed().unwrap_or_default() < stale)
}

/// Makes the lock file at `lock`, in place of one older than `stale`; `false` while another
/// holds it.
#[must_use]
pub fn acquire(lock: &Path, stale: Duration) -> bool {
    let create = || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(lock)
            .is_ok()
    };
    if create() {
        return true;
    }
    if lock_is_held(lock, stale) {
        return false;
    }
    let _ = std::fs::remove_file(lock);
    create()
}

/// The outcome of this repository's last live push, as the pusher kept it.
#[must_use]
pub fn last_push(common_dir: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(common_dir.join("bay").join("live-push.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn keep_outcome(repo: &Repo, outcome: &Result<Value, String>) {
    let record = match outcome {
        Ok(detail) => json!({"at": crate::clock::now_rfc3339(), "ok": true, "detail": detail}),
        Err(why) => json!({"at": crate::clock::now_rfc3339(), "ok": false, "why": why}),
    };
    let path = bay_dir(repo).join("live-push.json");
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, record.to_string()).is_ok() {
        let _ = crate::durable::rename(&tmp, &path);
    }
}

/// G876: the longest the summary out may stand while its rows change only in what no reader
/// decides on (a row's time, state, event, wait or context): a sixth of the takeover window, and
/// never less than one heartbeat. A reader ages a row by its time against the takeover window,
/// so a summary this far behind its records still says which sessions hold which changes.
#[must_use]
pub fn keep_alive(repo: &Repo) -> u64 {
    (repo.config.takeover().as_secs() / 6)
        .max(repo.config.heartbeat().as_secs())
        .max(1)
}

/// The summary out: the rows it carries and the Unix time it was written.
#[derive(Clone, Debug, PartialEq)]
pub struct Published {
    pub rows: Vec<Value>,
    pub at: u64,
}

/// The summary live commit `commit` carries, as [`Published`] with the rows of the store
/// `store` alone (G1013: another store's rows are that store's to push); `None` when it
/// carries none.
fn published_at(git: &Git, commit: &str, store: &str) -> Option<Published> {
    let summary = summary_at(git, commit).ok().flatten()?;
    Some(Published {
        rows: summary["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row[STORE_FIELD] == store)
            .cloned()
            .collect(),
        at: unix_at(&summary)?,
    })
}

/// The summary this machine last pushed, from the outcome the pusher kept; `None` when the last
/// push failed or none is kept.
fn published_of(repo: &Repo) -> Option<Published> {
    let last = last_push(&repo.common_dir)?;
    if last["ok"] != true {
        return None;
    }
    published_at(
        &repo.git,
        last["detail"]["commit"].as_str()?,
        &store_tag(repo),
    )
}

/// What a pusher does next with the summary out ([`due`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Due {
    /// The summary out carries every row as the records say it now: nothing to push.
    UpToDate,
    /// Only what no reader decides on changed, and the summary out is younger than the
    /// keep-alive: look again one heartbeat later.
    Wait,
    /// Push now, for the reason named.
    Now(&'static str),
}

/// G876: whether `published`, the summary out, still says what a reader decides on, against
/// `current`, the rows a summary written `now` carries ([`rows_of`]). Each reader ages a row by
/// its own time against `window` (the takeover window), so a row both leave out by age changes
/// nothing. A push is due now when:
/// - `holders`: a session holds another change or actor than the summary out says, starts, or
///   ends (`other_session_of`, [`names_change`] and the host's heartbeat check read these);
/// - `expiring`: a row of the summary out would read as older than `window` before the
///   keep-alive, while its session's record is newer (a session back from a long wait);
/// - `keep_alive`: anything else changed and the summary out is `keep_alive` seconds old;
/// - `first`: there is no summary out and there are rows to publish.
#[must_use]
pub fn due(
    published: Option<&Published>,
    current: &[Value],
    now: u64,
    window: u64,
    keep_alive: u64,
) -> Due {
    let fresh = |row: &&Value| unix_at(row).is_some_and(|at| now.saturating_sub(at) < window);
    let Some(published) = published else {
        return if current.is_empty() {
            Due::UpToDate
        } else {
            Due::Now("first")
        };
    };
    let out: Vec<&Value> = published.rows.iter().filter(fresh).collect();
    if out.len() == current.len() && out.iter().zip(current).all(|(was, is)| *was == is) {
        return Due::UpToDate;
    }
    let by_session = |rows: Vec<&'_ Value>| -> std::collections::BTreeMap<String, Value> {
        rows.into_iter()
            .filter_map(|row| Some((row["session"].as_str()?.to_owned(), row.clone())))
            .collect()
    };
    let (out, now_rows) = (by_session(out), by_session(current.iter().collect()));
    let holds = |row: &Value| (row["actor"]["name"].clone(), row["change"].clone());
    if out.len() != now_rows.len()
        || out
            .iter()
            .zip(&now_rows)
            .any(|((was, was_row), (is, is_row))| was != is || holds(was_row) != holds(is_row))
    {
        return Due::Now("holders");
    }
    let expiring = now_rows.iter().any(|(session, row)| {
        let (Some(at), Some(was)) = (unix_at(row), out.get(session).and_then(unix_at)) else {
            return false;
        };
        at > was && now.saturating_sub(was).saturating_add(keep_alive) >= window
    });
    if expiring {
        return Due::Now("expiring");
    }
    if now.saturating_sub(published.at) >= keep_alive {
        return Due::Now("keep_alive");
    }
    Due::Wait
}

/// This store's rows a summary written `now` would carry, tagged with `store`.
fn current_rows(repo: &Repo, store: &str, now: u64, window: u64) -> Vec<Value> {
    tagged(rows_of(lines(repo).unwrap_or_default(), now, window), store)
}

/// Marks the lock file at `lock` as made now: a pusher that waits for its keep-alive is never
/// taken for a dead one.
fn touch(lock: &Path) {
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .open(lock)
        .and_then(|file| file.set_modified(SystemTime::now()));
}

/// `bay live push`: writes the summary and pushes it, replacing the remote's live ref of this
/// machine (the hook accepts it only from the ref's bound key). One pusher runs at a time. It
/// looks at the session records once a heartbeat and pushes when [`due`] says so, until the
/// summary out says what the records say, or [`MAX_ROUNDS`] pushes. Unless `paced` (the hook
/// starts it so) its first push is at once.
#[must_use]
pub fn push(dir: &Path, paced: bool) -> BayResult {
    let repo = match Repo::open(dir) {
        Ok(repo) => repo,
        Err(why) => return BayResult::failed(why),
    };
    let (lock, stale) = lock_of(&repo);
    if std::fs::create_dir_all(bay_dir(&repo)).is_err() || !acquire(&lock, stale) {
        return BayResult::ok(json!({"pushed": false, "why": "another live push is running"}));
    }
    let window = repo.config.takeover().as_secs();
    let keep_alive = keep_alive(&repo);
    let store = store_tag(&repo);
    let mut published = published_of(&repo);
    let mut asked = !paced;
    let mut pushes = 0;
    let mut detail = json!({"pushed": false, "why": "up to date"});
    loop {
        touch(&lock);
        let now = unix_now();
        let why = if std::mem::take(&mut asked) {
            Due::Now("asked")
        } else {
            due(
                published.as_ref(),
                &current_rows(&repo, &store, now, window),
                now,
                window,
                keep_alive,
            )
        };
        match why {
            Due::UpToDate => break,
            Due::Wait => {}
            Due::Now(why) => {
                let outcome = publish(&repo, None).map(|mut done| {
                    done["why"] = json!(why);
                    done
                });
                keep_outcome(&repo, &outcome);
                match outcome {
                    Ok(done) => detail = done,
                    Err(why) => {
                        let _ = std::fs::remove_file(&lock);
                        return BayResult::failed(why);
                    }
                }
                let Some(commit) = detail["commit"].as_str() else {
                    // No session records and no doctor verdict: nothing to publish.
                    break;
                };
                published = published_at(&repo.git, commit, &store);
                pushes += 1;
                if pushes >= MAX_ROUNDS {
                    break;
                }
            }
        }
        std::thread::sleep(repo.config.heartbeat());
    }
    let _ = std::fs::remove_file(&lock);
    // An event while this pusher held the lock started no other: a summary out that no longer
    // says what the records say gets a successor, so no change is left unpublished.
    let now = unix_now();
    let current = current_rows(&repo, &store, now, window);
    if due(published.as_ref(), &current, now, window, keep_alive) != Due::UpToDate {
        start_pusher(&repo.work_root);
    }
    BayResult::ok(detail)
}

/// Starts one detached paced `bay live push` in `work_root`, the store's main work tree. Never
/// waits.
///
/// G1183 (a fleet finding, 2026-12-15): the pusher serves the whole store and outlives the session
/// whose hook started it, so it runs in no session's home, neither as its `-C` nor as its
/// working directory. A home a pusher ran in stayed in use after its session ended, a successor
/// took the same home, and on a busy machine the seat home could never be released.
fn start_pusher(work_root: &Path) {
    let Some(bay) = crate::update::own_binary() else {
        return;
    };
    let mut cmd = Command::new(bay);
    cmd.arg("-C")
        .arg(work_root)
        .current_dir(work_root)
        .args(["--json", "live", "push", "--paced"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::platform::detach(&mut cmd);
    if let Ok(child) = cmd.spawn() {
        crate::platform::reap(child);
    }
}

/// After a hook event: starts one detached paced `bay live push` unless one is running. Never fails
/// the hook, never waits, and never touches the network itself.
pub fn after_event(dir: &Path, input: &str) {
    let payload: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let cwd = crate::session::hook_cwd(&payload, dir);
    // G810: in the hook's own process, before its answer is printed.
    let Ok(repo) = Repo::open_quick(&cwd) else {
        return;
    };
    if !sessions_dir(&repo).is_dir() {
        return;
    }
    let (lock, stale) = lock_of(&repo);
    if lock_is_held(&lock, stale) {
        return;
    }
    start_pusher(&repo.work_root);
}

/// Whether `summary` holds a fresh row of `change` by `actor`: a row naming both whose own time
/// is less than `window` before the summary's time. Both times are the publishing machine's,
/// so the comparison does not depend on the reader's clock.
#[must_use]
pub fn names_change(summary: &Value, change: &str, actor: &str, window: u64) -> bool {
    let Some(written) = unix_at(summary) else {
        return false;
    };
    summary["sessions"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["change"] == change
                && row["actor"]["name"] == actor
                && unix_at(row).is_some_and(|at| written.saturating_sub(at) < window)
        })
    })
}

/// Whether live commit `commit` is a heartbeat of `change` by `actor` (§ 4): signed by that
/// actor's key in `agents` (without a registry, committed under that actor's name), with a
/// fresh row of the change ([`names_change`]).
///
/// # Errors
///
/// A git fault other than a failed verification.
pub fn heartbeat_of(
    git: &Git,
    commit: &str,
    change: &str,
    actor: &str,
    agents: Option<&Path>,
    window: u64,
) -> Result<bool, String> {
    if !summary_at(git, commit)?
        .is_some_and(|summary| names_change(&summary, change, actor, window))
    {
        return Ok(false);
    }
    signed_for(git, commit, actor, agents)
}

/// Whether `actor` signed live commit `commit`, with its own key in `agents` or, as
/// `<agent>@<machine>`, its machine's ([`crate::registry::agent_in`]).
fn signed_for(git: &Git, commit: &str, actor: &str, agents: Option<&Path>) -> Result<bool, String> {
    let Some(signer) = signer_of(git, commit, agents)? else {
        return Ok(false);
    };
    let Some(agents) = agents.filter(|_| signer != actor) else {
        return Ok(signer == actor);
    };
    let lines = std::fs::read_to_string(agents).map_err(|error| error.to_string())?;
    Ok(crate::registry::agent_in(&lines, actor) == signer)
}

/// Whether a live tip of `tips` written within `window` seconds is a heartbeat of `change` by
/// `actor` ([`heartbeat_of`]): its actor shows itself at work on it (G697, G1143).
///
/// # Errors
///
/// A git fault other than a failed verification.
pub fn beating(
    git: &Git,
    tips: &std::collections::BTreeMap<String, String>,
    change: &str,
    actor: &str,
    agents: Option<&Path>,
    window: u64,
) -> Result<bool, String> {
    Ok(beating_on(git, tips, change, actor, agents, window)?.is_some())
}

/// The live ref of `tips` whose tip is such a heartbeat ([`beating`]), so an answer can name
/// it (G1226).
///
/// # Errors
///
/// A git fault other than a failed verification.
pub fn beating_on(
    git: &Git,
    tips: &std::collections::BTreeMap<String, String>,
    change: &str,
    actor: &str,
    agents: Option<&Path>,
    window: u64,
) -> Result<Option<String>, String> {
    let now = unix_now();
    for (live_ref, tip) in tips {
        let fresh = git
            .run(&["log", "-1", "--format=%ct", tip])
            .ok()
            .and_then(|at| at.trim().parse::<u64>().ok())
            .is_some_and(|at| now.saturating_sub(at) < window);
        if fresh && heartbeat_of(git, tip, change, actor, agents, window)? {
            return Ok(Some(live_ref.clone()));
        }
    }
    Ok(None)
}

/// Who signed live commit `commit`: the actor whose key in `agents` verifies it (without a
/// registry, the committer's name); `None` when it does not verify.
fn signer_of(git: &Git, commit: &str, agents: Option<&Path>) -> Result<Option<String>, String> {
    Ok(match agents {
        Some(file) => signing::verify_commit(git, commit, file).map_err(|error| error.message())?,
        None => git.run(&["log", "-1", "--format=%cn", commit]).ok(),
    })
}

/// Another live session of `me`'s actor name that holds a change: its session id and the age of
/// its heartbeat in seconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveHolder {
    pub session: String,
    pub age_s: u64,
}

/// The other live session of `me`'s actor name whose heartbeat in live commit `commit` names
/// `change` (rulings-open-questions.md Q8, `DESIGN` § 4): a row of the change by that actor name
/// and of another session than `me`'s, not `ended`, whose own time is less than `window`
/// before `now` on this observer's clock, in a commit signed by that actor ([`heartbeat_of`]'s
/// signature rule). A heartbeat signed by anyone else holds nothing.
///
/// # Errors
///
/// A git fault other than a failed verification.
pub fn other_session_of(
    git: &Git,
    commit: &str,
    change: &str,
    me: &crate::change::Actor,
    agents: Option<&Path>,
    now: u64,
    window: u64,
) -> Result<Option<LiveHolder>, String> {
    let Some(summary) = summary_at(git, commit)? else {
        return Ok(None);
    };
    let holder = summary["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|row| {
            let session = row["session"].as_str()?;
            let age_s = now.saturating_sub(unix_at(row)?);
            (row["change"] == change
                && row["actor"]["name"] == me.name.as_str()
                && session != me.session
                && row["state"] != "ended"
                && age_s < window)
                .then(|| LiveHolder {
                    session: session.to_owned(),
                    age_s,
                })
        });
    let Some(holder) = holder else {
        return Ok(None);
    };
    Ok(signed_for(git, commit, &me.name, agents)?.then_some(holder))
}

/// The `live.json` a live commit carries; `None` where its tree holds none or one that is not
/// UTF-8 JSON. G104b: a `live.json` the tree names whose blob cannot be read is an error that
/// names it, never `None`, so an unreadable heartbeat never reads as no heartbeat.
///
/// # Errors
///
/// The tree names `live.json` and its blob cannot be read, or a git fault.
pub fn summary_at(git: &Git, commit: &str) -> Result<Option<Value>, String> {
    match git.file_at(commit, LIVE_FILE) {
        Ok(text) => Ok(text.and_then(|text| serde_json::from_str(&text).ok())),
        Err(GitError::NotUtf8 { .. }) => Ok(None),
        Err(error) => Err(error.message()),
    }
}

/// One commit's `live.json` as [`summaries_at`] read it: `Ok(None)` where the commit holds
/// none, one larger than [`LIVE_MAX_BYTES`], or one that is not JSON; `Err` naming the file
/// where its tree names it and its blob cannot be read (G104b).
pub type SummaryRead = Result<Option<Value>, String>;

/// The `live.json` of each commit ([`SummaryRead`]). Two `git cat-file` calls whatever the
/// count: `--batch-check` sizes every file first, and `--batch` reads only the blobs within
/// the bound, as bytes, so a large or non-UTF-8 blob is never read and spoils no other summary.
/// G104b: `--batch-check` answers `missing` for a path the tree lacks and for a blob the store
/// lacks alike; each such answer is told apart by the tree alone, one `rev-parse` each, so an
/// unreadable summary is named, never read as no summary.
///
/// # Errors
///
/// A git fault.
pub fn summaries_at(git: &Git, commits: &[String]) -> Result<Vec<SummaryRead>, String> {
    files_at(git, commits, LIVE_FILE, LIVE_MAX_BYTES)
}

/// [`summaries_at`] for any one-file record: the JSON file `file` of each commit, read only
/// when it is at most `max` bytes (an executor's presence, G67, is read this way too).
///
/// # Errors
///
/// A git fault.
pub fn files_at(
    git: &Git,
    commits: &[String],
    file: &str,
    max: u64,
) -> Result<Vec<SummaryRead>, String> {
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    let mut input = String::new();
    for commit in commits {
        input.push_str(commit);
        input.push(':');
        input.push_str(file);
        input.push('\n');
    }
    let checked = git
        .run_with(
            &[
                "cat-file",
                "--batch-check=%(objectname) %(objecttype) %(objectsize)",
            ],
            &[],
            Some(input.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let lines: Vec<&str> = checked.lines().collect();
    if lines.len() != commits.len() {
        return Err(format!(
            "git cat-file --batch-check answered {} lines for {} commits",
            lines.len(),
            commits.len()
        ));
    }
    // Per commit, the blob to read (a blob within the bound), or why its file is unreadable.
    let mut wanted: Vec<Result<Option<String>, String>> = Vec::with_capacity(lines.len());
    for (commit, line) in commits.iter().zip(&lines) {
        wanted.push(if line.ends_with(" missing") {
            let spec = format!("{commit}:{file}");
            match git.run(&["rev-parse", "--verify", "-q", &spec]) {
                Ok(_) => Err(unreadable(&spec)),
                Err(GitError::Failed { .. }) => Ok(None),
                Err(error) => return Err(error.message()),
            }
        } else {
            Ok(small_blob(line, max))
        });
    }
    let mut blobs = String::new();
    for oid in wanted.iter().flatten().flatten() {
        blobs.push_str(oid);
        blobs.push('\n');
    }
    let bodies = if blobs.is_empty() {
        std::collections::BTreeMap::new()
    } else {
        let out = git
            .run_bytes(&["cat-file", "--batch"], &[], Some(blobs.as_bytes()))
            .map_err(|error| error.message())?;
        batch_bodies(&out)
    };
    Ok(wanted
        .into_iter()
        .zip(commits)
        .map(|(oid, commit)| -> SummaryRead {
            match oid? {
                None => Ok(None),
                // A blob sized a moment ago that `--batch` did not answer is unreadable too.
                Some(oid) => bodies
                    .get(&oid)
                    .cloned()
                    .ok_or_else(|| unreadable(&format!("{commit}:{file}"))),
            }
        })
        .collect())
}

/// G104b: why the file at `spec` (`<commit>:<path>`) reads as nothing: its tree names it, and
/// its blob cannot be read.
fn unreadable(spec: &str) -> String {
    format!("{spec} is named by its tree, but its blob cannot be read from this store or fetched")
}

/// The object id of a `--batch-check` line naming a blob of at most `max` bytes.
fn small_blob(line: &str, max: u64) -> Option<String> {
    let mut words = line.split(' ');
    let (Some(oid), Some("blob"), Some(size), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return None;
    };
    size.parse::<u64>()
        .is_ok_and(|size| size <= max)
        .then(|| oid.to_owned())
}

/// Each object of a `cat-file --batch` output by id, parsed as JSON (`None` when it is not).
fn batch_bodies(out: &[u8]) -> std::collections::BTreeMap<String, Option<Value>> {
    let mut bodies = std::collections::BTreeMap::new();
    let mut rest = out;
    while !rest.is_empty() {
        let end = rest
            .iter()
            .position(|byte| *byte == b'\n')
            .unwrap_or(rest.len());
        let header = String::from_utf8_lossy(&rest[..end]).into_owned();
        rest = rest.get(end + 1..).unwrap_or_default();
        let mut words = header.split(' ');
        let (Some(oid), Some(_), Some(Ok(size))) = (
            words.next(),
            words.next(),
            words.next().map(str::parse::<usize>),
        ) else {
            continue;
        };
        let body = rest.get(..size).unwrap_or(rest);
        rest = rest.get(size + 1..).unwrap_or_default();
        bodies.insert(oid.to_owned(), serde_json::from_slice::<Value>(body).ok());
    }
    bodies
}

/// The agent class file of the registry this repository holds, or `None` without one or under
/// `[policy] signing = "approvals"` (N-21), where live summaries are unsigned.
///
/// # Errors
///
/// A registry that does not load.
pub fn agents_file(git: &Git) -> Result<Option<PathBuf>, String> {
    match Registry::current(git)?.filter(Registry::signs_all) {
        Some(registry) => Ok(Some(registry.class_file(git, KeyClass::Agent)?)),
        None => Ok(None),
    }
}

/// Every live ref this repository holds, with its tip.
///
/// # Errors
///
/// A git fault.
pub fn tips(git: &Git) -> Result<std::collections::BTreeMap<String, String>, String> {
    let out = git
        .run(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            LIVE_PREFIX,
        ])
        .map_err(|error| error.message())?;
    Ok(out
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, tip)| (name.to_owned(), tip.to_owned()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{Due, Published, doctor_for, due, fold, merged_rows, names_change, rows_of};
    use serde_json::json;

    #[test]
    fn a_host_name_folds_to_an_operator_name() {
        assert_eq!(fold("Build-Box.example.org\n"), "build-box-example-org");
        assert_eq!(fold("..."), "machine");
        assert_eq!(fold(&"A".repeat(40)), "a".repeat(32));
        for name in ["Build-Box.example.org", "", "-x-", &"z".repeat(50)] {
            assert!(crate::names::operator_name(&fold(name)).is_ok(), "{name}");
        }
    }

    /// A record line written at Unix time `at`.
    fn line(session: &str, at: u64, state: &str) -> serde_json::Value {
        let secs = at % 60;
        json!({"schema": "bay.session/1", "at": format!("2026-10-19T00:00:{secs:02}Z"),
            "session": session, "actor": {"name": "a", "session": session}, "change": "c1",
            "repo": "/local/repo", "view": "/local/view", "event": "post_tool_batch",
            "heartbeat": true, "state": state})
    }

    #[test]
    fn a_dead_session_row_is_reaped_by_its_own_age() {
        let base = crate::clock::unix_of("2026-10-19T00:00:00Z").unwrap();
        let lines = vec![
            line("s-dead", base, "working"),
            line("s-live", base + 50, "working"),
            line("s-ended", base + 50, "ended"),
            json!({"session": "s-untimed", "state": "working"}),
        ];
        let rows = rows_of(lines, base + 55, 30);
        let sessions: Vec<_> = rows.iter().map(|row| row["session"].clone()).collect();
        assert_eq!(sessions, [json!("s-live")], "{rows:?}");
        // Local paths and the record schema stay local.
        assert!(rows[0].get("repo").is_none() && rows[0].get("view").is_none());
        assert!(rows[0].get("schema").is_none(), "{rows:?}");
        assert_eq!(rows[0]["change"], "c1");
    }

    #[test]
    fn an_idle_row_says_whether_its_view_holds_uncheckpointed_edits() {
        // Ruling R7: the row of a session that stopped over edits no checkpoint records says
        // so, and a stop that could not be judged says why.
        let base = crate::clock::unix_of("2026-10-19T00:00:00Z").unwrap();
        let mut idle = line("s-idle", base + 50, "idle");
        idle["uncheckpointed"] = json!(true);
        let mut unknown = line("s-unknown", base + 50, "idle");
        unknown["uncheckpointed"] = json!(null);
        unknown["uncheckpointed_unknown"] = json!("too_many_paths");
        let rows = rows_of(vec![idle, unknown], base + 55, 30);
        assert_eq!(rows[0]["uncheckpointed"], true, "{rows:?}");
        assert!(rows[1].get("uncheckpointed").is_none(), "{rows:?}");
        assert_eq!(
            rows[1]["uncheckpointed_unknown"], "too_many_paths",
            "{rows:?}"
        );
    }

    #[test]
    fn only_a_fresh_row_of_the_actor_names_its_change() {
        let summary = |row_at: &str, actor: &str| {
            json!({"schema": "bay.live/1", "machine": "m", "at": "2026-10-19T00:01:00Z",
                "sessions": [{"session": "s", "actor": {"name": actor}, "change": "c1",
                "at": row_at}]})
        };
        assert!(names_change(
            &summary("2026-10-19T00:00:45Z", "a"),
            "c1",
            "a",
            30
        ));
        // Its own heartbeat is older than the window: a sibling's summary does not revive it.
        assert!(!names_change(
            &summary("2026-10-19T00:00:30Z", "a"),
            "c1",
            "a",
            30
        ));
        assert!(!names_change(
            &summary("2026-10-19T00:00:45Z", "b"),
            "c1",
            "a",
            30
        ));
        assert!(!names_change(
            &summary("2026-10-19T00:00:45Z", "a"),
            "c2",
            "a",
            30
        ));
        assert!(!names_change(&summary("now", "a"), "c1", "a", 30));
    }

    /// A summary row of `session` holding `change`, written at Unix time `at` in `state`.
    fn row(session: &str, change: &str, at: u64, state: &str) -> serde_json::Value {
        json!({"session": session, "actor": {"name": "a", "session": session}, "change": change,
            "state": state, "at": crate::clock::rfc3339_of(at)})
    }

    #[test]
    fn a_summary_out_is_pushed_at_once_only_for_what_a_reader_decides_on() {
        // G876: the takeover window is 900 s and the keep-alive 150 s; the summary out was
        // written at `base` with two sessions working.
        let base = crate::clock::unix_of("2026-11-23T20:00:00Z").unwrap();
        let out = Published {
            rows: vec![
                row("s1", "c1", base, "working"),
                row("s2", "c2", base, "working"),
            ],
            at: base,
        };
        let at = |now: u64, current: &[serde_json::Value]| due(Some(&out), current, now, 900, 150);
        // The records say what the summary out says.
        assert_eq!(at(base + 5, &out.rows), Due::UpToDate);
        // A session only went idle later: no reader decides on that before the keep-alive.
        let idle = [
            row("s1", "c1", base + 4, "idle"),
            row("s2", "c2", base, "working"),
        ];
        assert_eq!(at(base + 5, &idle), Due::Wait);
        assert_eq!(at(base + 149, &idle), Due::Wait);
        assert_eq!(at(base + 150, &idle), Due::Now("keep_alive"));
        // A session holds another change, starts, or ends: at once.
        let moved = [
            row("s1", "c3", base + 4, "working"),
            row("s2", "c2", base, "working"),
        ];
        assert_eq!(at(base + 5, &moved), Due::Now("holders"));
        let mut started = out.rows.clone();
        started.push(row("s3", "c4", base + 4, "working"));
        assert_eq!(at(base + 5, &started), Due::Now("holders"));
        let ended = [row("s2", "c2", base, "working")];
        assert_eq!(at(base + 5, &ended), Due::Now("holders"));
        // Another actor of the same session and change: at once.
        let mut other = idle.clone();
        other[0]["actor"]["name"] = json!("b");
        assert_eq!(at(base + 5, &other), Due::Now("holders"));
    }

    #[test]
    fn a_row_about_to_read_as_stale_is_pushed_at_once_when_its_session_is_back() {
        // G876: s1's row in the summary out is 800 s old; with a keep-alive of 150 s it would
        // read as older than the 900 s window before the keep-alive pushes its newer time.
        let base = crate::clock::unix_of("2026-11-23T20:00:00Z").unwrap();
        let out = Published {
            rows: vec![
                row("s1", "c1", base, "idle"),
                row("s2", "c2", base + 790, "working"),
            ],
            at: base + 795,
        };
        let back = [
            row("s1", "c1", base + 799, "working"),
            row("s2", "c2", base + 790, "working"),
        ];
        assert_eq!(
            due(Some(&out), &back, base + 800, 900, 150),
            Due::Now("expiring")
        );
        // A row both leave out by its age changes nothing a reader sees.
        let aged = [row("s2", "c2", base + 790, "working")];
        assert_eq!(due(Some(&out), &aged, base + 900, 900, 150), Due::UpToDate);
    }

    /// A row of `session` holding `change`, written by the store `store` at Unix time `at`.
    fn row_of(store: &str, session: &str, change: &str, at: u64) -> serde_json::Value {
        let mut row = row(session, change, at, "working");
        row["store"] = json!(store);
        row
    }

    #[test]
    fn a_write_replaces_its_own_stores_rows_and_keeps_every_fresh_row_of_another() {
        // G1013: the summary out holds rows of stores "a" and "b", an ended row of "b", a row
        // of "b" older than the 900 s window, and a row a bay before G1013 wrote (no store).
        let base = crate::clock::unix_of("2026-12-02T12:00:00Z").unwrap();
        let mut ended = row_of("b", "s-b-ended", "c4", base);
        ended["state"] = json!("ended");
        let mut untagged = row("s-old", "c5", base, "working");
        untagged.as_object_mut().unwrap().remove("store");
        let out = json!({"schema": "bay.live/1", "machine": "m", "sessions": [
            row_of("a", "s-a1", "c1", base),
            row_of("b", "s-b", "c2", base),
            ended,
            row_of("b", "s-b-stale", "c3", base - 1000),
            untagged,
        ]});
        // Store "a" now records one session, on another change.
        let own = vec![row_of("a", "s-a2", "c6", base + 10)];
        let rows = merged_rows(own, Some(&out), "a", base + 20, 900);
        let sessions: Vec<_> = rows.iter().map(|row| row["session"].clone()).collect();
        assert_eq!(sessions, [json!("s-a2"), json!("s-b")], "{rows:?}");
        assert_eq!(rows[1]["store"], "b", "{rows:?}");
        // With no summary out, a write carries its own rows alone.
        let own = vec![row_of("a", "s-a2", "c6", base + 10)];
        assert_eq!(merged_rows(own, None, "a", base + 20, 900).len(), 1);
    }

    #[test]
    fn a_store_with_no_sessions_never_replaces_the_verdict_of_a_store_with_them() {
        // G1013: a runner's clone (no session records) and the agents' clone of one machine.
        let verdict = |decision: &str| json!({"decision": decision});
        let out = |of: serde_json::Value| json!({"schema": "bay.live/1", "doctor": verdict("ok"), "doctor_of": of});
        let agents = out(json!({"store": "agents", "sessions": true}));
        // The runner's verdict stays out of the summary; the agents' one is carried.
        let (block, of) =
            doctor_for(Some(verdict("blocked")), false, "runner", Some(&agents)).unwrap();
        assert_eq!(block["decision"], "ok");
        assert_eq!(of["store"], "agents");
        // A store with sessions replaces any verdict, its own store's too.
        let (block, of) =
            doctor_for(Some(verdict("blocked")), true, "other", Some(&agents)).unwrap();
        assert_eq!(
            (block["decision"].clone(), of["sessions"].clone()),
            (json!("blocked"), json!(true))
        );
        // A store with no sessions replaces a verdict of a store with none, or of a bay before
        // G1013, or its own.
        let runner = out(json!({"store": "runner2", "sessions": false}));
        let old = json!({"schema": "bay.live/1", "doctor": verdict("ok")});
        for summary in [&runner, &old] {
            let (block, of) =
                doctor_for(Some(verdict("blocked")), false, "runner", Some(summary)).unwrap();
            assert_eq!(
                (block["decision"].clone(), of["store"].clone()),
                (json!("blocked"), json!("runner"))
            );
        }
        let own = out(json!({"store": "runner", "sessions": true}));
        let (block, _) = doctor_for(Some(verdict("blocked")), false, "runner", Some(&own)).unwrap();
        assert_eq!(block["decision"], "blocked");
        // Without a verdict of its own, a write carries the one out, or none.
        let (block, of) = doctor_for(None, true, "agents2", Some(&agents)).unwrap();
        assert_eq!(
            (block["decision"].clone(), of["store"].clone()),
            (json!("ok"), json!("agents"))
        );
        assert_eq!(doctor_for(None, true, "a", None), None);
    }

    #[test]
    fn with_no_summary_out_only_rows_are_pushed() {
        let base = crate::clock::unix_of("2026-11-23T20:00:00Z").unwrap();
        assert_eq!(due(None, &[], base, 900, 150), Due::UpToDate);
        let rows = [row("s1", "c1", base, "working")];
        assert_eq!(due(None, &rows, base, 900, 150), Due::Now("first"));
        // An empty summary out says what no records say.
        let empty = Published {
            rows: vec![],
            at: base,
        };
        assert_eq!(due(Some(&empty), &[], base + 1000, 900, 150), Due::UpToDate);
        assert_eq!(
            due(Some(&empty), &rows, base + 1, 900, 150),
            Due::Now("holders")
        );
    }
}
