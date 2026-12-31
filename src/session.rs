//! The agent hook's session events.
//!
//! Built here: `session.start`. It prints the compact
//! state of the change whose view the session runs in, every time, also when nothing changed,
//! and the open refusal an outcome left on it, so a result reached after its agent left
//! ("Outcomes that arrive after the agent left") reaches the next session.
//! Claude Code adds a `SessionStart` hook's stdout to the session's context; the hook never
//! blocks the session, so it always exits 0. It reads the local cache only (`status::cached`):
//! no fetch, no receipt push, no journal write, so a slow remote never delays a session and
//! sessions that start together never race; the trunk line says it is the local cache, and
//! `bay status` is what synchronizes. It names the live changes whose declared
//! paths overlap the view's change's (NEW-8, `crate::overlap`), from the chains held here, and
//! the early merge conflict its queued operation was noted with (G177).
//! Every probed hook event in a repository but pre-tool also appends to the session's work
//! record (`record`), with the files each step wrote in a view, and gives the session's agent
//! the notices of its change it was not yet told (`crate::notice`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::agent_hook::{Event, Payload};
use crate::change::{ChangeRecord, ChangeState, OpState};
use crate::repo::Repo;
use crate::result::Reason;

/// The hook's working directory: the payload's `cwd`, else the directory bay runs in.
#[must_use]
pub fn hook_cwd(payload: &Value, dir: &Path) -> PathBuf {
    payload["cwd"]
        .as_str()
        .map_or_else(|| dir.to_path_buf(), PathBuf::from)
}

/// A session id that names a file in the sessions directory and nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionId(String);

impl SessionId {
    #[must_use]
    pub fn parse(session: &str) -> Option<Self> {
        let safe = !session.is_empty()
            && session.len() <= 128
            && !session.starts_with('.')
            && session
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        safe.then(|| Self(session.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How long a session's kept name outlives its last start. Its env file still holds the name, so
/// a start after this reads it back ([`kept_actor`]).
const KEPT_ACTOR_DAYS: u64 = 30;

/// G653: the file of the name session `session` was given, on this box: a session is not bound
/// to one repository.
fn actor_file(session: &SessionId) -> Option<PathBuf> {
    Some(
        crate::update::state_dir()?
            .join("session-actors")
            .join(session.as_str()),
    )
}

/// G653: keeps the name the environment gave `session`, for its later hooks, and drops the names
/// of sessions long gone. Best effort: with none kept, a hook reads as it did before.
fn keep_actor(session: &SessionId, actor: &str) {
    let Some(file) = actor_file(session) else {
        return;
    };
    let Some(dir) = file.parent() else {
        return;
    };
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(&file, actor);
    let limit = std::time::Duration::from_secs(KEPT_ACTOR_DAYS * 24 * 3600);
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > limit);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// G653: the name kept for `session`, else, at a start, the newest one bay wrote to the session's
/// env file ([`bind_env`]), which holds the name of a session older than the kept name.
fn kept_actor(session: &SessionId) -> Option<String> {
    let kept = actor_file(session).and_then(|file| std::fs::read_to_string(file).ok());
    let name = kept.or_else(|| {
        let file = std::env::var_os("CLAUDE_ENV_FILE")?;
        let text = std::fs::read_to_string(file).ok()?;
        text.lines().rev().find_map(|line| {
            let name = line
                .strip_prefix("export BAY_ACTOR='")?
                .strip_suffix('\'')?;
            (!name.contains('\'')).then(|| name.to_owned())
        })
    })?;
    (!name.is_empty() && !name.chars().any(char::is_control)).then_some(name)
}

/// G653 (seen 2026-11-05: a session resumed with no `BAY_ACTOR` was refused its own
/// view): a session has one name. A hook whose process names no actor acts as the name its
/// session was given, as the session's shell does through the env file.
pub fn act_as_kept(session: &SessionId) {
    if crate::change::actor_source() == crate::change::ActorSource::Env {
        return;
    }
    // G1418: a server's one `BAY_ACTOR` names each of its sessions apart.
    let named = || crate::change::name_of_session(session.as_str());
    if let Some(name) = kept_actor(session).or_else(named) {
        crate::change::act_for_session(name);
    }
}

/// Where the product hands `SessionStart` a `CLAUDE_ENV_FILE` (Claude Code sources it
/// before each shell command of the session), bay appends `BAY_SESSION` and `BAY_ACTOR` to it,
/// so the session's own bay commands act as this session, and marks the link `bound` in the
/// session's state. Without one the link is `unbound`: never guessed. An actor name with a
/// control character is not written. `BAY_ACTOR` is written only when it came from the
/// environment (G602): a `USER` or built-in default written there would read as named by the
/// environment in every later command, and `require_actor` (G152) could never see it.
fn bind_env(state_dir: &Path, session: &SessionId) {
    let Some(file) = std::env::var_os("CLAUDE_ENV_FILE").filter(|file| !file.is_empty()) else {
        return;
    };
    let actor = crate::change::actor_name();
    if actor.is_empty() || actor.chars().any(char::is_control) {
        return;
    }
    let quote = |value: &str| format!("'{}'", value.replace('\'', r"'\''"));
    let mut text = format!("export BAY_SESSION={}\n", quote(session.as_str()));
    if crate::change::actor_source() == crate::change::ActorSource::Env {
        let _ = writeln!(text, "export BAY_ACTOR={}", quote(&actor));
        keep_actor(session, &actor);
    }
    let appended = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
    if appended.is_ok() && std::fs::create_dir_all(state_dir).is_ok() {
        let _ = std::fs::write(state_dir.join("link"), "CLAUDE_ENV_FILE\n");
    }
}

/// Appends one `bay.session/1` line for this hook event to
/// `<git-common-dir>/bay/sessions/<session-id>.jsonl`, when the session runs in a
/// repository. A silent `PreToolUse` appends nothing: it is the blocking path (its deny
/// exit), it gives only the refusal, and the same step's
/// `PostToolBatch` records it; a refusal, a shell deny or a notice it gives is recorded
/// ([`record_with`]).
///
/// A view belongs to one change: every session whose hook fires in the view works on
/// that view's change and is recorded by its own session id under the change's actor, a
/// subagent with its `agent_id`, a teammate with its own `session_id`. At the post-tool and stop
/// events in a view the line lists the files the step wrote (`wrote`), or why they are unknown
/// (`wrote_unknown`), from the view's own Git status (`crate::writes`). The record is a
/// disposable work record; a hook never fails on it. Files read and the machine's summary ref
/// are later items.
///
/// The session's `Stop` in a view also records whether the view holds uncheckpointed edits
/// (`uncheckpointed`), and bay refuses that stop once: with
/// `stop_hook_active` false the line stays `working` with `stop_refused`, and the refusal's
/// reason is returned for the hook to give the agent. Once is per set of edits, and bay keeps
/// it itself (the recordings show `stop_hook_active` only as false): the next stop over the same
/// edits is allowed, and the session is idle with its uncheckpointed edits. A stop with
/// `stop_hook_active` true or absent, and edits that cannot be read (`uncheckpointed_unknown`),
/// are never refused.
///
/// At `session.start` the session's delivered-notice cursor begins, and at `step.end` and
/// `turn.start` the session's own agent is given the notices of its view's change and
/// of its actor's other changes it was not yet told (`crate::notice`); the line names them.
///
/// Every line names the product's permission mode (`permission_mode`, G153): the payload's, else
/// the last one the session named, and when the session started (`started`, G166).
///
/// G165: a session killed without a stop loses at most one interval. In a view, the session's
/// own `SessionEnd`, and any event `[hooks] checkpoint_idle_s` (default 600) after its last
/// checkpoint, start one detached checkpoint of the view, pushed like any checkpoint
/// (`crate::start::checkpoint`); the line names it (`checkpoint`).
#[must_use]
pub fn record(payload: &Payload) -> Recorded {
    record_with(payload, &serde_json::Map::new())
}

/// What recording one hook event gives the hook to return.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Recorded {
    /// The reason, when the event is a stop it refuses.
    pub stop_refused: Option<String>,
    /// The notice lines for the agent, each ending in a newline; empty for none.
    pub notice: String,
}

/// [`record`], with `extra` fields on the line: a `tool.before` refusal's `blocked(<reason>)`
/// state (a stale write, a shell command on the deny list by its shape, a payload bay cannot
/// read), or the `COVERAGE_UNKNOWN` notice it allowed a write with, each with its
/// AGENT-HOOKS-0.1 `verdict`. The silent `tool.before` path appends nothing. It
/// returns what [`record`] does.
#[must_use]
pub fn record_with(payload: &Payload, extra: &serde_json::Map<String, Value>) -> Recorded {
    record_line(payload, extra).unwrap_or_default()
}

fn record_line(payload: &Payload, extra: &serde_json::Map<String, Value>) -> Option<Recorded> {
    let session = payload.session.as_ref()?;
    let cwd = &payload.cwd;
    let repo = Repo::open(cwd).ok()?;
    // In a view, the session works on the view's change, under the change's actor. Elsewhere in
    // the repository it is still a tracked session (the reserves "untracked" for hooks
    // disabled): no change, no view, and the actor's own name with this session. The row says
    // where the actor's name came from (G152): the change's record in a view, else this process.
    let mut at_stop = None;
    let (actor, actor_source, change, view) = match repo.view_change(cwd) {
        Some(id) => {
            let chain = crate::change::Chain::new(&repo.git);
            let (head, change) = chain.read(&id).ok()?;
            if payload.event == Event::Stop && payload.agent.is_none() {
                let cut = chain.is_cut(&head);
                let last = crate::view::draft(&repo, &id);
                at_stop = Some(AtStop { head, cut, last });
            }
            let view = repo.view_path(&id);
            (change.actor, change.actor_source, Some(id), Some(view))
        }
        None => (
            crate::change::Actor {
                name: crate::change::actor_name(),
                session: session.as_str().to_owned(),
            },
            Some(crate::change::actor_source()),
            None,
            None,
        ),
    };
    let dir = repo.common_dir.join("bay").join("sessions");
    let state_dir = state_dir(&repo, session);
    let event = payload.event;
    if event == Event::SessionStart && payload.agent.is_none() {
        bind_env(&state_dir, session);
        crate::notice::begin(&repo, &state_dir, change.as_deref());
    }
    let actor_link = actor_link(&state_dir);
    let mut line = serde_json::json!({
        "schema": "bay.session/1",
        "at": crate::clock::now_rfc3339(),
        "session": session.as_str(),
        "actor": actor,
        "actor_source": actor_source,
        "actor_link": actor_link,
        "repo": repo.work_root.display().to_string(),
        "change": change,
        "view": view.as_ref().map(|view| view.display().to_string()),
        "event": event.record_name(),
        "heartbeat": true,
    });
    payload_fields(&mut line, payload, &state_dir, &repo);
    if let Some(state) = payload.state_after() {
        line["state"] = Value::from(state);
    }
    for (key, value) in extra {
        line[key] = value.clone();
    }
    let scope = crate::notice::Scope::new(change.as_deref(), &actor.name);
    let notice = notices(&repo, scope, payload, &state_dir, &mut line);
    let state = crate::writes::state_path(&state_dir, payload.agent.as_deref());
    let stop_refused = match (&view, payload.writes(), &state, &change) {
        (Some(view), Some(step), Some(state), Some(id)) => step_fields(
            &mut line,
            payload,
            (view, state, &state_dir),
            step,
            at_stop.as_ref(),
            id,
        ),
        _ => None,
    };
    settle(
        &repo,
        payload,
        view.as_deref(),
        &mut line,
        &state_dir,
        stop_refused.is_some(),
    );
    let recorded = Recorded {
        stop_refused,
        notice,
    };
    append(&dir, session.as_str(), &line);
    // The session is over: its kept ids and its link go, so this state never outgrows the live
    // sessions. A resumed session starts a new baseline.
    if event == Event::SessionEnd {
        let _ = std::fs::remove_dir_all(&state_dir);
    }
    Some(recorded)
}

/// G1358: one line in the record of `session` for a wake of its idle wait, which left none, so no
/// reader could prove that a refusal was told: the talks and the operations it told. It says no
/// state, so nothing that reads one from the record takes it for the session's.
pub fn record_wake(repo: &Repo, session: &str, talks: &[String], told: &Value) {
    let Some(session) = SessionId::parse(session) else {
        return;
    };
    let mut line = serde_json::json!({
        "schema": "bay.session/1",
        "at": crate::clock::now_rfc3339(),
        "session": session.as_str(),
        "event": "idle_wake",
    });
    if !talks.is_empty() {
        line["talk_notices"] = serde_json::json!(talks);
    }
    if told.as_array().is_some_and(|told| !told.is_empty()) {
        line["told_operations"] = told.clone();
    }
    let dir = repo.common_dir.join("bay").join("sessions");
    append(&dir, session.as_str(), &line);
}

/// Appends `line` to the record of `session` in `dir`. One write of one whole line to a file opened for
/// append: concurrent hooks never interleave within a line. Best effort.
fn append(dir: &Path, session: &str, line: &Value) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(format!("{session}.jsonl")))
    {
        let _ = std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes());
    }
}

/// G786b (seen 2026-11-18: a draft is estimated by what it is doing, and flagged when idle):
/// what one step did, in one word, from the step's own calls: `edit` (an edit tool wrote a
/// file), `check` (a shell command ran a check the policy on main declares, by its `command`),
/// `commit` (`git commit`), `bay` (a bay command), `command` (any other shell command), `read`
/// (only tools that write nothing) or `working`. The first that applies, in that order. The policy
/// is read only for a step that ran a shell command other than bay's: one Git call.
fn activity(repo: &Repo, payload: &Payload) -> Option<&'static str> {
    if !payload.ends_step() {
        return None;
    }
    if !payload.edited.is_empty() {
        return Some("edit");
    }
    let runs: Vec<String> = payload
        .shell
        .iter()
        .flat_map(|command| runs_of(command))
        .collect();
    if runs.is_empty() {
        return Some(if payload.reads_only {
            "read"
        } else {
            "working"
        });
    }
    let word = |run: &str, at: usize| run.split_whitespace().nth(at).map(str::to_owned);
    let is_bay =
        |run: &String| word(run, 0).is_some_and(|first| first == "bay" || first.ends_with("/bay"));
    if !runs.iter().all(is_bay) {
        let checks = declared_checks(repo);
        if runs
            .iter()
            .any(|run| checks.iter().any(|check| runs_check(run, check)))
        {
            return Some("check");
        }
    }
    if runs.iter().any(|run| {
        word(run, 0).as_deref() == Some("git") && word(run, 1).as_deref() == Some("commit")
    }) {
        return Some("commit");
    }
    Some(if runs.iter().any(is_bay) {
        "bay"
    } else {
        "command"
    })
}

/// G786b: each command a shell line runs, split at `&&`, `||`, `;`, `|` and new lines, each
/// without its leading `NAME=value` settings and `./`.
fn runs_of(command: &str) -> Vec<String> {
    command
        .split(['\n', ';', '|', '&'])
        .map(|run| {
            let words: Vec<&str> = run
                .split_whitespace()
                .skip_while(|word| word.contains('=') && !word.starts_with('-'))
                .collect();
            words.join(" ").trim_start_matches("./").to_owned()
        })
        .filter(|run| !run.is_empty())
        .collect()
}

/// G786b: whether `run` runs `check`, a declared check command: the command itself, with more
/// arguments, or a shorter form of it of two words or more.
fn runs_check(run: &str, check: &str) -> bool {
    run == check
        || run.starts_with(&format!("{check} "))
        || (run.contains(' ') && check.starts_with(&format!("{run} ")))
}

/// G786b: the `command` of each `[[check]]` the policy on main declares, each without its
/// leading `./`; none when it cannot be read.
fn declared_checks(repo: &Repo) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Declared {
        #[serde(default)]
        check: Vec<Check>,
    }
    #[derive(serde::Deserialize)]
    struct Check {
        #[serde(default)]
        command: String,
    }
    let Ok(Some(text)) = repo
        .git
        .file_at(&repo.trunk_tracking_ref(), crate::policy::POLICY_PATH)
    else {
        return Vec::new();
    };
    toml::from_str::<Declared>(&text)
        .map(|declared| {
            declared
                .check
                .into_iter()
                .map(|check| check.command.trim().trim_start_matches("./").to_owned())
                .filter(|command| !command.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// How much of the end of a session's work record [`last_activity`] reads.
const TAIL_BYTES: u64 = 64 * 1024;

/// G786b: what the session that holds change `record` (its actor's session) did last, read from
/// the end of that session's work record with no Git call: `{at, kind, age_s, in_view}`. `kind`
/// is the step's [`activity`], else the session's state then (`working`, `idle`, `waiting` on a
/// person, `ended`); `waiting_for` names what it waits for; `in_view` says whether that line was
/// in the change's own view, else the session was busy elsewhere. `None` when the session left no
/// record here.
#[must_use]
pub fn last_activity(repo: &Repo, record: &ChangeRecord, now: u64) -> Option<Value> {
    let session = SessionId::parse(&record.actor.session)?;
    let text = record_tail(repo, &session)?;
    text.lines().rev().find_map(|line| {
        let line: Value = serde_json::from_str(line).ok()?;
        let kind = line["activity"].as_str().or_else(|| {
            match (line["state"].as_str(), line["event"].as_str()) {
                (Some(state), _) if state.starts_with("blocked") => Some("working"),
                (Some(state @ ("working" | "idle" | "waiting" | "ended")), _) => Some(state),
                (None, Some("subagent_start" | "subagent_stop")) => Some("working"),
                _ => None,
            }
        })?;
        let at = line["at"].as_str()?;
        let age = crate::clock::unix_of(at).map(|at| now.saturating_sub(at));
        let mut out = serde_json::json!({
            "at": at,
            "kind": kind,
            "age_s": age,
            "in_view": line["change"] == record.id.as_str(),
        });
        if let Some(what) = line["waiting_for"]["kind"].as_str() {
            out["waiting_for"] = Value::from(what);
        }
        Some(out)
    })
}

/// The end of `session`'s work record, at most [`TAIL_BYTES`]; `None` when it left none here.
fn record_tail(repo: &Repo, session: &SessionId) -> Option<String> {
    record_end(repo, session, TAIL_BYTES)
}

/// The last `bytes` of `session`'s work record; `None` when it left none here.
fn record_end(repo: &Repo, session: &SessionId, bytes: u64) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let path = repo
        .common_dir
        .join("bay")
        .join("sessions")
        .join(format!("{}.jsonl", session.as_str()));
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(bytes)))
        .ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    Some(String::from_utf8_lossy(&tail).into_owned())
}

/// G1041: the state `session` is in, from the last line of its work record that says one, with
/// no Git call: `working` (a step, a refused step, a subagent), `idle`, `waiting` on a person, or
/// `ended`. `None` when the session left no record here.
#[must_use]
pub fn state_of(repo: &Repo, session: &str) -> Option<&'static str> {
    let session = SessionId::parse(session)?;
    let text = record_tail(repo, &session)?;
    text.lines()
        .rev()
        .find_map(|line| state_in(&serde_json::from_str(line).ok()?))
}

/// The state one line of a work record says its session is in, if it says one ([`state_of`]).
fn state_in(line: &Value) -> Option<&'static str> {
    if line["activity"].is_string() {
        return Some("working");
    }
    match (line["state"].as_str(), line["event"].as_str()) {
        (Some(state), _) if state.starts_with("blocked") => Some("working"),
        (Some("working"), _) | (None, Some("subagent_start" | "subagent_stop")) => Some("working"),
        (Some("idle"), _) => Some("idle"),
        (Some("waiting"), _) => Some("waiting"),
        (Some("ended"), _) => Some("ended"),
        _ => None,
    }
}

/// How much of the end of a session's work record [`states_since`] reads: weeks of most sessions.
const SPENT_BYTES: u64 = 8 * 1024 * 1024;

/// G1300: each state `session` was in and since when (Unix seconds), oldest first, from the last
/// one before `from` on. A prompt that says only that the agent is idle counts as idle, not as a
/// wait on a person. `None` when the session left no record here.
#[must_use]
pub fn states_since(repo: &Repo, session: &str, from: u64) -> Option<Vec<(u64, &'static str)>> {
    let text = record_end(repo, &SessionId::parse(session)?, SPENT_BYTES)?;
    let mut states: Vec<(u64, &'static str)> = Vec::new();
    for line in text.lines() {
        // The first line may be cut: it is no document, and is left out.
        let Ok(line) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let (Some(state), Some(at)) = (state_in(&line), crate::live::unix_at(&line)) else {
            continue;
        };
        let state = if line["waiting_for"]["kind"] == "idle_prompt" {
            "idle"
        } else {
            state
        };
        if at <= from {
            states.clear();
        }
        states.push((at, state));
    }
    Some(states)
}

/// The hook's own state of `session`: `<git-common-dir>/bay/session-state/<session>`.
/// G813 (decided 2026-11-20; a measurement: one repository's 202 session records held
/// 341 MB, 96 of them untouched for two weeks, and custody read every one in full): a session
/// record no write has touched for the repository's retention window goes, with its session's
/// state folder; a state folder whose record is gone goes once it is that old too. A live
/// session writes its record at every event, so its record is never that old. Returns how many
/// records went.
pub fn prune_records(repo: &Repo) -> usize {
    let window = repo.config.retention_window();
    let old = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > window)
    };
    let bay = repo.common_dir.join("bay");
    let records = bay.join("sessions");
    let mut removed = 0;
    for entry in std::fs::read_dir(&records).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "jsonl")
            && old(&path)
            && std::fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    for entry in std::fs::read_dir(bay.join("session-state"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        let record = records.join(format!("{}.jsonl", entry.file_name().to_string_lossy()));
        if path.is_dir() && !record.exists() && old(&path) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
    removed
}

pub(crate) fn state_dir(repo: &Repo, session: &SessionId) -> PathBuf {
    state_dir_in(&repo.common_dir, session)
}

/// [`state_dir`] in the repository whose git common directory is `common`.
pub(crate) fn state_dir_in(common: &Path, session: &SessionId) -> PathBuf {
    common
        .join("bay")
        .join("session-state")
        .join(session.as_str())
}

/// The fields of the line that come from the payload: a subagent's `agent`, and the product's
/// `permission_mode` (G153); when the session started (`started`, G166); and what a step did
/// (`activity`, G786b).
fn payload_fields(line: &mut Value, payload: &Payload, state_dir: &Path, repo: &Repo) {
    if let Some(kind) = activity(repo, payload) {
        line["activity"] = Value::from(kind);
    }
    if let Some(agent) = &payload.agent {
        line["agent"] = Value::from(agent.as_str());
    }
    if let Some(mode) = permission_mode(state_dir, payload) {
        line["permission_mode"] = Value::from(mode);
    }
    if let Some(started) = started(state_dir, &line["at"]) {
        line["started"] = Value::from(started);
    }
    // G808: a step that ran code (Code Mode), so a reader can tell its time from a step's of
    // single calls.
    if payload.from_code {
        line["from_code"] = Value::from(true);
    }
}

/// The file in a session's state directory that holds the time of its first recorded event.
const STARTED_FILE: &str = "started";

/// When the session started (G166): the time of the first event the hook recorded for it, kept
/// in its state, so `bay status --all` shows each session's age. `at` is this line's time; it
/// is kept when the session has none yet. A resumed session starts again, as its state does.
fn started(state_dir: &Path, at: &Value) -> Option<String> {
    let path = state_dir.join(STARTED_FILE);
    let mut kept = String::new();
    if let Ok(file) = std::fs::File::open(&path) {
        let _ = std::io::Read::read_to_string(&mut std::io::Read::take(file, 64), &mut kept);
        if crate::clock::unix_of(&kept).is_some() {
            return Some(kept);
        }
    }
    let at = at.as_str()?;
    if std::fs::create_dir_all(state_dir).is_ok() {
        let _ = std::fs::write(&path, at);
    }
    Some(at.to_owned())
}

/// The file in a session's state directory that holds the last permission mode it named.
const MODE_FILE: &str = "permission-mode";

/// The agent product's permission mode for this line (G153): the payload's, kept in the
/// session's state, else the last one the session named, since not every payload names one
/// (the recorded `SessionStart` does not) and the latest line is what the fleet map shows.
fn permission_mode(state_dir: &Path, payload: &Payload) -> Option<String> {
    let path = state_dir.join(MODE_FILE);
    if let Some(mode) = &payload.permission_mode {
        let known = std::fs::read_to_string(&path).is_ok_and(|kept| kept == *mode);
        if !known && std::fs::create_dir_all(state_dir).is_ok() {
            let _ = std::fs::write(&path, mode);
        }
        return Some(mode.clone());
    }
    let mut kept = String::new();
    std::io::Read::read_to_string(
        &mut std::io::Read::take(std::fs::File::open(&path).ok()?, 32),
        &mut kept,
    )
    .ok()?;
    (!kept.is_empty() && kept.bytes().all(|byte| byte.is_ascii_alphabetic())).then_some(kept)
}

/// The link of the session's bay commands to the session: `bound` once `SessionStart`
/// wrote them into the product's environment file.
fn actor_link(state_dir: &Path) -> &'static str {
    if state_dir.join("link").is_file() {
        "bound"
    } else {
        "unbound"
    }
}

/// What the line's event settles beyond the line: the session's claims ([`claims`]) and, in a
/// view, its checkpoint ([`checkpoint_due`]), which the line names (`checkpoint`).
fn settle(
    repo: &Repo,
    payload: &Payload,
    view: Option<&Path>,
    line: &mut Value,
    state_dir: &Path,
    stop_refused: bool,
) {
    claims(repo, payload, view, line, state_dir, stop_refused);
    let Some(id) = line["change"].as_str().map(str::to_owned) else {
        return;
    };
    if let Some(why) = checkpoint_due(repo, payload, state_dir)
        && start_checkpoint(&payload.cwd, &id)
    {
        line["checkpoint"] = Value::from(why);
    }
}

/// The file in a session's state directory that holds the Unix time of its last checkpoint.
const CHECKPOINT_FILE: &str = "checkpointed-at";

/// Whether this event checkpoints the session's view (G165), and why: the session's own end
/// (`session_end`), or an event `[hooks] checkpoint_idle_s` or more after the session's last
/// checkpoint (`idle`), so a session killed without a stop loses at most one interval. Ruling
/// R7's stop refusal covers only a clean stop. The interval runs from the session's first event,
/// and a clock that went back restarts it.
fn checkpoint_due(repo: &Repo, payload: &Payload, state_dir: &Path) -> Option<&'static str> {
    if payload.event == Event::SessionEnd {
        return payload.agent.is_none().then_some("session_end");
    }
    let path = state_dir.join(CHECKPOINT_FILE);
    let now = crate::live::unix_now();
    let last = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    let due = last
        .is_some_and(|last| now >= last && now - last >= repo.config.checkpoint_idle().as_secs());
    if (due || last.is_none_or(|last| now < last)) && std::fs::create_dir_all(state_dir).is_ok() {
        let _ = std::fs::write(&path, now.to_string());
    }
    due.then_some("idle")
}

/// Starts one detached `bay live checkpoint <id>` in `cwd` (`crate::start::checkpoint`): the
/// hook never pushes and never waits. Whether it started.
fn start_checkpoint(cwd: &Path, id: &str) -> bool {
    let Some(bay) = crate::update::own_binary() else {
        return false;
    };
    let mut cmd = std::process::Command::new(bay);
    cmd.arg("-C")
        .arg(cwd)
        .args(["--json", "live", "checkpoint", id])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::platform::detach(&mut cmd);
    cmd.spawn().map(crate::platform::reap).is_ok()
}

/// The session's claims in its trees (`crate::claims`) and its locks
/// (`crate::locks`). A post-tool step claims what it wrote: its edit-tool targets and, in a
/// view, the files its line lists as written, for the takeover window from now; a subagent's
/// step claims for its parent's session. The step also renews the session's locks. The
/// session's own stop releases its claims and locks, unless bay refused that stop (the
/// session goes on working), and so does its end.
fn claims(
    repo: &Repo,
    payload: &Payload,
    view: Option<&Path>,
    line: &Value,
    state_dir: &Path,
    stop_refused: bool,
) {
    let Some(session) = payload.session.as_ref() else {
        return;
    };
    match payload.event {
        Event::PostToolUse | Event::PostToolBatch => {
            let mut targets = payload.edited.clone();
            if let (Some(view), Some(wrote)) = (view, line["wrote"].as_array()) {
                targets.extend(
                    wrote
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|path| view.join(path)),
                );
            }
            crate::claims::claim(
                &payload.cwd,
                &targets,
                session.as_str(),
                crate::live::unix_now(),
                repo.config.takeover().as_secs(),
                state_dir,
            );
            crate::locks::renew(repo, state_dir, crate::live::unix_now());
        }
        Event::Stop if payload.agent.is_none() && !stop_refused => {
            crate::claims::release(session.as_str(), state_dir);
            crate::locks::release(repo, state_dir, crate::live::unix_now());
        }
        Event::SessionEnd => {
            crate::claims::release(session.as_str(), state_dir);
            crate::locks::release(repo, state_dir, crate::live::unix_now());
        }
        _ => {}
    }
}

/// The notices of `scope` (the view's change and the session's actor) for this event's line and
/// agent: at `step.end` and `turn.start`, to the session's own agent only
/// (`crate::notice`). At the session's own `SessionStart`, the instruction files its tree is
/// behind trunk on (G155, `crate::notice::instructions`).
fn notices(
    repo: &Repo,
    scope: crate::notice::Scope<'_>,
    payload: &Payload,
    state_dir: &Path,
    line: &mut Value,
) -> String {
    if payload.event == Event::SessionStart && payload.agent.is_none() {
        let mut text = String::new();
        // G1387: a lock left as this machine went down would refuse the session's first commit.
        let locks = crate::mend::unlock(&repo.common_dir);
        if !locks.is_empty() {
            line["locks_taken_away"] = serde_json::json!(locks);
            text = format!(
                "bay: took away {} Git lock file{} left as this machine went down\n",
                locks.len(),
                if locks.len() == 1 { "" } else { "s" },
            );
        }
        // G985: a worktree that follows main moves first, so its instruction files are judged
        // at the commit the session works on.
        if let Some(outcome) = crate::follow::at_start(repo, &payload.cwd) {
            if let Some((key, value)) = outcome.field() {
                line[key] = value;
            }
            text.push_str(&outcome.text());
        }
        if let Some((told, behind)) = crate::notice::instructions(repo, &payload.cwd, state_dir) {
            line["instructions_behind"] = behind;
            text.push_str(&told);
        }
        no_executor(repo, state_dir, line, &mut text);
        return text;
    }
    if payload.agent.is_some() || !(payload.ends_step() || payload.event == Event::UserPromptSubmit)
    {
        return String::new();
    }
    let delivery = crate::notice::deliver(repo, scope, state_dir);
    for (key, value) in delivery.fields() {
        line[key] = value;
    }
    let mut text = delivery.text;
    if payload.event == Event::UserPromptSubmit {
        no_executor(repo, state_dir, line, &mut text);
    }
    text
}

/// G287: the no-executor line ([`crate::notice::no_executor`]) after `text`, once per change
/// of that state; the session's line says it was told (`no_executor_notice`).
fn no_executor(repo: &Repo, state_dir: &Path, line: &mut Value, text: &mut String) {
    if let Some(told) = crate::notice::no_executor(repo, state_dir) {
        line["no_executor_notice"] = Value::Bool(true);
        text.push_str(told);
    }
}

/// The session's own stop in a view: the change's state commit and whether it is a retention
/// cut, as the record read them, and the draft the view last held.
struct AtStop {
    head: String,
    cut: bool,
    last: Option<String>,
}

/// The fields one step in the view of change `id` adds to its line: the files it wrote and, at
/// the session's stop (`at_stop`), whether the view holds uncheckpointed edits. The
/// refusal when the stop is refused.
fn step_fields(
    line: &mut Value,
    payload: &Payload,
    (view, state, state_dir): (&Path, &Path, &Path),
    step: crate::writes::Step,
    at_stop: Option<&AtStop>,
    id: &str,
) -> Option<String> {
    use crate::writes::{Edits, Wrote};
    let (wrote, edits) = match at_stop {
        Some(at) => {
            let (wrote, edits) =
                crate::writes::stop(view, state, (&at.head, at.cut), at.last.as_deref());
            (Some(wrote), Some(edits))
        }
        None => (crate::writes::step(view, state, step), None),
    };
    match wrote {
        Some(Wrote::Paths(paths)) => line["wrote"] = serde_json::json!(paths),
        Some(Wrote::Unknown(why)) => line["wrote_unknown"] = Value::from(why),
        None => {}
    }
    match edits? {
        Edits::Checkpointed => line["uncheckpointed"] = Value::from(false),
        Edits::Unknown(why) => {
            line["uncheckpointed"] = Value::Null;
            line["uncheckpointed_unknown"] = Value::from(why);
        }
        Edits::Uncheckpointed(digest) => {
            line["uncheckpointed"] = Value::from(true);
            if payload.stop_hook_active == Some(false) && refuse_once(state_dir, &digest) {
                line["state"] = Value::from("working");
                line["stop_refused"] = Value::from(true);
                return Some(stop_refusal(id));
            }
        }
    }
    None
}

/// The file that holds the digest of the edits the session's last refused stop was over.
const REFUSED_FILE: &str = "stop-refused";

/// Whether to refuse a stop over the edits `digest`: not when the session's last refused stop
/// was over the same edits, and not when bay cannot remember this refusal, so a session is
/// refused once per set of edits and never loops, whatever the product sends next.
fn refuse_once(state_dir: &Path, digest: &str) -> bool {
    let marker = state_dir.join(REFUSED_FILE);
    let mut last = String::new();
    if let Ok(file) = std::fs::File::open(&marker) {
        let _ = std::io::Read::read_to_string(&mut std::io::Read::take(file, 128), &mut last);
    }
    if last == digest {
        return false;
    }
    std::fs::create_dir_all(state_dir).is_ok() && std::fs::write(&marker, digest).is_ok()
}

/// The reason for refusing a stop: the view's edits are in no checkpoint, and the two
/// commands that put them in one.
fn stop_refusal(id: &str) -> String {
    format!(
        "bay: change {id}: the view holds edits that no checkpoint records. Checkpoint them \
         with `bay start {id}`, or submit the change with `bay merge`; then stop.\n"
    )
}

/// The text `bay hook session.start` prints for `input` (the product's payload): the compact
/// state of the view's change when the session runs in a view, then each other local change
/// of the same actor that holds an open refusal (a refusal reached after the
/// agent left goes "to a later session of the same actor at `SessionStart`"), wherever in the
/// repository that session starts. The view's change also names the live changes whose declared
/// paths overlap its own (NEW-8). Empty when there is none of these.
#[must_use]
pub fn session_start(dir: &Path, input: &str) -> String {
    let payload: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let cwd = hook_cwd(&payload, dir);
    let Ok(repo) = Repo::open(&cwd) else {
        return String::new();
    };
    let view = repo.view_change(&cwd);
    let actor = crate::change::actor_name();
    // A local read: a hook never fetches, pushes or writes view journals (hook
    // latency is a measured interface). `bay status` is what synchronizes.
    let select = |id: &str, record: &ChangeRecord| {
        view.as_deref() == Some(id) || (record.actor.name == actor && may_be_refused(record))
    };
    let result =
        crate::status::cached(&repo, &select).unwrap_or_else(crate::result::BayResult::failed);
    let json = result
        .to_json()
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    let mut out = view
        .as_deref()
        .map(|id| compact(id, &json))
        .unwrap_or_default();
    if let Some(id) = view.as_deref() {
        out.push_str(&overlap_lines(&repo, id));
    } else {
        out.push_str(&orientation(&repo, &actor));
    }
    if let Some(line) = crate::talk::known::no_talks(&repo, &actor) {
        let _ = writeln!(out, "bay: {line}.");
    }
    for change in json["detail"]["changes"].as_array().into_iter().flatten() {
        let Some(id) = change["change"].as_str() else {
            continue;
        };
        if view.as_deref() != Some(id) && open_refusal(change).is_some() {
            out.push_str(&compact(id, &json));
        }
    }
    out
}

/// G651, G870: what a session outside any view hears first in a repository that merges with
/// bay. A session whose actor falls back to the user name is told so, as work under that name
/// reads as no one's in particular. A named session hears nothing here: what needs its actor
/// reaches it without a read, its open refusals in [`session_start`] and its talks and outcomes
/// as notices at its next step (G870: the line that sent every session to `bay status` was read
/// again in every later call of every session, whether or not anything waited). Empty where main
/// holds no policy: bay is not how that repository merges.
fn orientation(repo: &Repo, actor: &str) -> String {
    if crate::change::actor_source() == crate::change::ActorSource::Env {
        return String::new();
    }
    let policy = format!(
        "{}:{}",
        repo.trunk_tracking_ref(),
        crate::policy::POLICY_PATH
    );
    if repo.git.run(&["cat-file", "-e", &policy]).is_err() {
        return String::new();
    }
    format!(
        "bay: you act as {actor}, the user name, as BAY_ACTOR is not set: set it to the name \
         your changes should carry.\n"
    )
}

/// The most characters of an overlap line.
const MAX_OVERLAP_LINE: usize = 300;

/// NEW-8: one line for each live change whose declared paths overlap those of change `id`, from
/// the chains this repository holds (`crate::overlap`), or one line saying they could not be
/// read. Each line has no control character and at most [`MAX_OVERLAP_LINE`] characters.
fn overlap_lines(repo: &Repo, id: &str) -> String {
    let listed = crate::change::Chain::new(&repo.git)
        .read(id)
        .map_err(|error| error.message())
        .and_then(|(_, record)| {
            crate::overlap::overlaps(repo, id, &crate::inputs::paths(&record.declared_inputs))
        });
    let Ok(overlaps) = listed else {
        return format!("bay: change {id}: overlapping changes unread\n");
    };
    let mut out = String::new();
    for overlap in &overlaps {
        let paths: Vec<&str> = overlap["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let text = format!(
            "bay: change {id} overlaps live change {} (intent {}, actor {}) on {}",
            overlap["change"].as_str().unwrap_or("?"),
            overlap["intent"].as_str().unwrap_or("?"),
            overlap["actor"]["name"].as_str().unwrap_or("?"),
            paths.join(", ")
        );
        out.extend(
            text.chars()
                .filter(|char| !char.is_control())
                .take(MAX_OVERLAP_LINE),
        );
        out.push('\n');
    }
    out
}

/// A change whose chain alone allows an open refusal: not closed, latest operation refused.
/// Whether it landed is read from trunk afterwards.
fn may_be_refused(record: &ChangeRecord) -> bool {
    !matches!(
        record.state,
        ChangeState::Landed
            | ChangeState::Abandoned
            | ChangeState::Superseded
            | ChangeState::NoEffect
    ) && record
        .operations
        .last()
        .is_some_and(|op| matches!(op.state, OpState::Blocked | OpState::Failed))
}

/// The open refusal of one change in a `bay status` result: its latest operation ended blocked
/// or failed with a reason code, and the change has not landed or closed since. A newer
/// submission replaces it as the latest operation.
fn open_refusal(change: &Value) -> Option<String> {
    let state = change["state"].as_str().unwrap_or("unknown");
    let operation = &change["operation"];
    let op_id = operation["op_id"].as_str()?;
    let op_state = operation["state"].as_str().unwrap_or("unknown");
    if matches!(state, "merged" | "landed" | "abandoned" | "superseded")
        || !matches!(op_state, "blocked" | "failed")
    {
        return None;
    }
    let reason = operation["outcome"].as_str().and_then(Reason::from_code)?;
    let allowed = if reason.allowed().is_empty() {
        "none needed".to_owned()
    } else {
        reason.allowed().join(", ")
    };
    Some(format!(
        "bay: refused {} on {op_id}: allowed {allowed}; retry when {}\n",
        reason.code(),
        reason.operation_retry_when()
    ))
}

/// The compact state of one change from its `bay status` result: one line for the change, one
/// for its latest operation, one for an open refusal.
fn compact(id: &str, status: &Value) -> String {
    let Some(change) = status["detail"]["changes"]
        .as_array()
        .and_then(|changes| changes.iter().find(|change| change["change"] == id))
    else {
        let why = status["detail"].as_str().unwrap_or("no status");
        return format!("bay: change {id}: state unavailable ({why})\n");
    };
    let state = change["state"].as_str().unwrap_or("unknown");
    let mut out = format!(
        "bay: change {id} (intent {}): {state}",
        change["intent"].as_str().unwrap_or("?")
    );
    if let Some(main) = status["freshness"]["main"].as_str() {
        let _ = write!(out, "; main {}", &main[..main.len().min(12)]);
        match status["freshness"]["fetched_at"].as_str() {
            Some(crate::status::CACHED) => out.push_str(" (local cache; bay status fetches)"),
            Some(at) if at.starts_with("not fetched") => {
                out.push_str(" (not fetched: remote unreachable)");
            }
            _ => {}
        }
    }
    out.push('\n');
    let operation = &change["operation"];
    if let Some(op_id) = operation["op_id"].as_str() {
        let op_state = operation["state"].as_str().unwrap_or("unknown");
        let _ = write!(out, "bay: operation {op_id}: {op_state}");
        if let Some(outcome) = operation["outcome"].as_str() {
            let _ = write!(out, ", outcome {outcome}");
        }
        out.push('\n');
        if let Some(refusal) = open_refusal(change) {
            out.push_str(&refusal);
        }
        if let Some(conflict) = early_conflict(operation) {
            out.push_str(&conflict);
        }
    }
    out
}

/// G177: the early merge conflict a queued operation was noted with (`operation.conflict` in
/// `bay status`), as one line with its paths.
fn early_conflict(operation: &Value) -> Option<String> {
    let conflict = operation.get("conflict")?;
    let reason = conflict["reason"].as_str().and_then(Reason::from_code)?;
    let paths: Vec<&str> = conflict["conflicts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|path| !path.chars().any(char::is_control))
        .collect();
    Some(format!(
        "bay: {} with main while it waits in the queue, on {}: allowed {}; retry when {}\n",
        reason.code(),
        paths.join(", "),
        reason.allowed().join(", "),
        reason.retry_when()
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::compact;

    #[test]
    fn a_blocked_operation_is_an_open_refusal() {
        let status = json!({"detail": {"changes": [{
            "change": "abcd2345", "intent": "CARD-1", "state": "open",
            "operation": {"op_id": "abcd2345.1", "state": "blocked", "outcome": "CHECK_FAILED"},
        }]}, "freshness": {"main": "0123456789abcdef", "fetched_at": "2026-10-18T00:00:00Z"}});
        let text = compact("abcd2345", &status);
        assert!(
            text.contains("bay: change abcd2345 (intent CARD-1): open; main 0123456789ab\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "bay: refused CHECK_FAILED on abcd2345.1: allowed repair; retry when after_fix\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn a_landed_change_has_no_open_refusal() {
        let status = json!({"detail": {"changes": [{
            "change": "abcd2345", "intent": "CARD-1", "state": "merged",
            "operation": {"op_id": "abcd2345.1", "state": "blocked", "outcome": "CHECK_FAILED"},
        }]}});
        assert!(!compact("abcd2345", &status).contains("refused"));
    }

    #[test]
    fn a_failed_status_still_names_the_change() {
        let status = json!({"decision": "failed", "detail": "no such change"});
        assert_eq!(
            compact("abcd2345", &status),
            "bay: change abcd2345: state unavailable (no such change)\n"
        );
    }
}
