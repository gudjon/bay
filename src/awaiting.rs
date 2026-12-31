//! G873 (b; a token-economy measurement, 2026-11-23: seats read `bay status` again
//! and again to learn whether their change merged, and each read costs a turn): the operations a
//! session left queued, so its idle wait (`bay hook talk-wait`, an asynchronous Stop hook) wakes
//! it once with each one's outcome.
//!
//! A command run by an agent's session (`BAY_SESSION`, or the session a hook named for the
//! agent's process, `crate::agent_pid`) that answers `queued` for an operation leaves a marker,
//! `<common dir>/bay/awaiting/<actor>/<op id>`, which holds the session. Any other answer of a
//! command for that operation removes it: the session read the outcome itself. A person's
//! command names no session and leaves none.
//!
//! The wait reads its actor's markers: its own session's, and those of a session no longer live
//! on this machine (as notices do), so a seat that restarts hears what the session
//! before it left. It fetches their chains in one round trip and gives one line for each
//! operation that ended: merged, once main holds its commit (G875: a record alone does not prove a
//! landing); no merge needed; or refused, failed or superseded, with its reason. A refusal that
//! clears without the agent (its retry is `by_itself` or `after_wait`) is no end: the runner
//! goes on with it. A line removes its marker, so each outcome wakes once. The marker of an
//! operation whose change has a later operation is removed untold: the later one has its own.
//! An operation whose change has ended is no longer waited for, whatever state its own record
//! was left in (G880): merged when main holds one of its attempts' commits, else removed untold.
//! G1052: so is one whose change neither the remote nor this store holds any more. Retention
//! removes a change's ref once the change has ended, and its marker is removed untold.
//!
//! G1041: where the repository sets `[view] refresh_on_conflict`, the line of a
//! `MERGE_CONFLICT` refusal is followed by the refresh the agent would run next. The wait runs
//! `bay start <change>` itself when its session is idle and the change's view here is this actor's,
//! and a second line says that main is in the view and which paths hold the conflict markers. The
//! refresh stops before the view moves when a write reached the view since its checkpoint, or the
//! session started a turn, and the line says why (`crate::start::refresh_for_wait`).
//!
//! G1362 (seen 2026-12-28: seats at work in one repository merged into another, and no result of
//! those merges woke them): a marker also names its repository in this box's state,
//! `<state>/awaiting/<actor>/<repository key>`, and the wait reads its actor's markers in each
//! repository named there ([`hear_elsewhere`]).
//!
//! G1420 (seen 2026-12-31: a session at work in one repository broke main in another, whose runner
//! wrote it a notice that nothing read for 20 minutes): `bay start` and every answer for an
//! operation name the repository too, and begin the session's place in its logs, so the wait also
//! hears the reds of main there that the session's changes own (`crate::notice::MainReds`).
//!
//! A line is bay's own words, as a notice is: the change and operation ids, a reason
//! code bay knows, and a commit id; never text from the record.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::change::{Chain, ChainError, ChangeState, OpState};
use crate::repo::Repo;
use crate::result::{BayResult, Decision, Reason};

/// What one poll of the wait heard besides talks.
#[derive(Debug, Default)]
pub struct Heard {
    /// The lines to wake the session with, one per operation that ended; empty for none.
    pub lines: String,
    /// One line per operation that still waits, told if the wait ends while it does.
    pub still: String,
    /// How many of the session's operations still wait.
    pub waiting: usize,
    /// G1358: the operations [`Self::lines`] tells of, for the session's record.
    pub told: Vec<String>,
    /// The session's agent has ended: the wait ends too, and leaves its markers to the next.
    pub ended: bool,
}

impl Heard {
    /// Adds what the same poll heard in another repository (G1362).
    fn add(&mut self, other: Self) {
        self.lines.push_str(&other.lines);
        self.still.push_str(&other.still);
        self.waiting += other.waiting;
        self.told.extend(other.told);
    }
}

fn actor_dir(common: &Path, actor: &str) -> PathBuf {
    common
        .join("bay")
        .join("awaiting")
        .join(crate::names::talk_name(actor))
}

/// G1362: where this box's state names the repositories that hold markers of `actor`, one file for
/// each, which holds the repository's git common directory. `None` with no state directory.
fn repositories_dir(actor: &str) -> Option<PathBuf> {
    Some(
        crate::update::state_dir()?
            .join("awaiting")
            .join(crate::names::talk_name(actor)),
    )
}

/// G1362: names the repository at `common` as one that holds a marker of `actor`. Best effort:
/// with none named, a wait in another repository hears nothing of it, as before.
fn name_repository(common: &Path, actor: &str) {
    let (Some(dir), Ok(common)) = (repositories_dir(actor), std::fs::canonicalize(common)) else {
        return;
    };
    let path = dir.join(crate::check::repository_key(&common));
    let Some(text) = common.to_str().filter(|_| !path.exists()) else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let part = path.with_extension(format!("part-{}", std::process::id()));
    if std::fs::write(&part, text).is_ok() && crate::durable::rename(&part, &path).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

/// The change of operation id `op`, when `op` has the form bay gives one: `<change>.<n>`.
fn change_of(op: &str) -> Option<&str> {
    let (change, n) = op.rsplit_once('.')?;
    (crate::ids::is_change_id(change)
        && !n.is_empty()
        && n.bytes().all(|byte| byte.is_ascii_digit()))
    .then_some(change)
}

fn seq(op: &str) -> Option<u64> {
    op.rsplit_once('.')?.1.parse().ok()
}

/// The agent's session that runs this command, if any: `BAY_SESSION`, else the session a hook
/// named for an ancestor of this process.
fn caller_session(common: &Path) -> Option<String> {
    std::env::var("BAY_SESSION")
        .ok()
        .or_else(|| crate::agent_pid::session_of_caller(common))
        .filter(|session| crate::session::SessionId::parse(session).is_some())
}

/// The git common directories of this box's repositories, but for `home`, in which a command of
/// `actor` started a change or answered for an operation.
pub(crate) fn others(home: &Repo, actor: &str) -> Vec<PathBuf> {
    let Some(named) = repositories_dir(actor).and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return Vec::new();
    };
    let here = std::fs::canonicalize(&home.common_dir).ok();
    let mut others: Vec<PathBuf> = named
        .flatten()
        .filter(|entry| entry.path().extension().is_none())
        .filter_map(|entry| {
            std::fs::read_to_string(entry.path())
                .ok()
                .map(PathBuf::from)
        })
        .filter(|common| common.is_absolute() && Some(common) != here.as_ref())
        .collect();
    others.sort();
    others
}

/// After a command in `dir`: a `queued` answer for an operation leaves its marker when an
/// agent's session ran the command; any other answer for it removes the marker. Best effort: a
/// marker that cannot be written leaves the session as it was before G873. That answer, and the
/// one that names a change's view, make the session's wait hear the reds of this repository (G1420).
pub fn note(dir: &Path, result: &BayResult) {
    let op = result.op_id.as_deref().filter(|op| change_of(op).is_some());
    let names_a_view = || {
        let detail = result.detail.as_ref();
        detail.is_some_and(|detail| detail["view"].is_string())
    };
    if op.is_none() && !names_a_view() {
        return;
    }
    let at = dir;
    let git = crate::git::Git::new(dir);
    let Some(common) = git
        .common_dir_on_disk()
        .or_else(|| git.common_dir().ok().map(PathBuf::from))
    else {
        return;
    };
    let actor = crate::change::actor_name();
    if crate::names::operator_name(&crate::names::talk_name(&actor)).is_err() {
        return;
    }
    let session = caller_session(&common);
    if let Some(session) = &session {
        name_repository(&common, &actor);
        crate::notice::follow(at, &common, session);
    }
    let Some(op) = op else {
        return;
    };
    let dir = actor_dir(&common, &actor);
    let path = dir.join(op);
    if result.decision != Decision::Queued {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let Some(session) = session else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    // Written beside its place, then renamed: a reader never sees half a marker. The part's name
    // is no operation id, so a wait never reads it.
    let part = dir.join(format!("{op}.part-{}", std::process::id()));
    if std::fs::write(&part, format!("{session}\n")).is_ok()
        && crate::durable::rename(&part, &path).is_err()
    {
        let _ = std::fs::remove_file(&part);
    }
}

/// One poll of the wait of `session`, an agent's session of `actor`, in `repo` and in this box's
/// other repositories that hold its markers (G1362): the lines of the marked
/// operations that ended, each marker removed as its line is made, and the ones that still wait.
#[must_use]
pub fn hear(repo: &Repo, actor: &str, session: Option<&str>) -> Heard {
    let mut heard = hear_in(repo, actor, session, &[]);
    heard.add(hear_elsewhere(repo, actor, session));
    heard
}

/// G1362: as [`hear_in`], for the other repositories this box's state names for `actor`. `home` is the
/// repository the wait runs in: a session live there is live, whichever repository holds its
/// marker. A repository with no marker costs one directory read; one that does not open is left
/// for the next poll.
fn hear_elsewhere(home: &Repo, actor: &str, session: Option<&str>) -> Heard {
    let mut heard = Heard::default();
    let others: Vec<PathBuf> = others(home, actor)
        .into_iter()
        .filter(|common| {
            std::fs::read_dir(actor_dir(common, actor))
                .is_ok_and(|mut markers| markers.next().is_some())
        })
        .collect();
    if others.is_empty() {
        return heard;
    }
    let live = crate::notice::live_sessions(home);
    for common in others {
        let Some(Ok(repo)) = common.parent().map(Repo::open) else {
            continue;
        };
        heard.add(hear_in(&repo, actor, session, &live));
    }
    heard
}

/// [`hear`] in `repo` alone, where the sessions `also_live` are live too.
fn hear_in(repo: &Repo, actor: &str, session: Option<&str>, also_live: &[String]) -> Heard {
    let Ok(entries) = std::fs::read_dir(actor_dir(&repo.common_dir, actor)) else {
        return Heard::default();
    };
    let found: Vec<(String, PathBuf, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let op = entry.file_name().to_str()?.to_owned();
            change_of(&op)?;
            let holder = std::fs::read_to_string(entry.path()).ok()?;
            Some((op, entry.path(), holder.trim().to_owned()))
        })
        .collect();
    if found.is_empty() {
        return Heard::default();
    }
    // F2: this session's own operations, and those of a session no longer live.
    let live = crate::notice::live_sessions(repo);
    let mut marked: Vec<(String, PathBuf)> = found
        .into_iter()
        .filter(|(_, _, holder)| {
            session == Some(holder.as_str())
                || !(live.contains(holder) || also_live.contains(holder))
        })
        .map(|(op, path, _)| (op, path))
        .collect();
    if marked.is_empty() {
        return Heard::default();
    }
    marked.sort();
    let mut changes: Vec<String> = marked
        .iter()
        .filter_map(|(op, _)| change_of(op).map(str::to_owned))
        .collect();
    changes.dedup();
    // One round trip for every marked chain. A chain the remote cannot answer is read as this
    // store holds it, and its operation waits on. G1052: a chain the remote answered it lacks is
    // gone, once this store lacks it too.
    let unread = repo.remote_chains(&changes);
    let chain = Chain::new(&repo.git);
    let mut heard = Heard::default();
    for (op, path) in marked {
        let change = change_of(&op).unwrap_or_default();
        let gone = unread
            .iter()
            .any(|(unread, why)| unread == change && retired(change, why));
        match ended(repo, &chain, change, &op, gone) {
            End::Waits(state) => {
                heard.waiting += 1;
                let _ = writeln!(
                    heard.still,
                    "bay: change {change}: {op} is still {state} at the end of this wait; nothing to do, the next wait goes on"
                );
            }
            End::Passed => {
                let _ = std::fs::remove_file(&path);
            }
            // Only the wait that removed the marker tells the line.
            End::Told(told) => {
                if std::fs::remove_file(&path).is_ok() {
                    heard.lines.push_str(&told);
                    heard.told.push(op);
                }
            }
            // G1041: and after a conflict's line, the refresh the agent would run next.
            End::Conflict(told) => {
                if std::fs::remove_file(&path).is_ok() {
                    heard.lines.push_str(&told);
                    heard
                        .lines
                        .push_str(&refreshed(repo, actor, session, change));
                    heard.told.push(op);
                }
            }
        }
    }
    heard
}

/// Where one marked operation stands.
enum End {
    /// Under way, or merged where main does not hold it yet: in this state.
    Waits(&'static str),
    /// A later operation of its change carries it, or its change is gone: removed untold.
    Passed,
    /// Ended: the line to tell.
    Told(String),
    /// Refused `MERGE_CONFLICT`: the line to tell, and then the refresh (G1041).
    Conflict(String),
}

/// G1052: Git's answer when the remote holds no ref of `change`'s chain. Retention removes that
/// ref once the change has ended. Any other failure (the network, a refused read) is no such
/// answer, and the operation waits on.
fn retired(change: &str, why: &str) -> bool {
    why.contains(&format!(
        "couldn't find remote ref {}",
        crate::change::change_ref(change)
    ))
}

/// Where operation `op` of `change` stands; `gone` when the remote answered that it holds no
/// chain of the change ([`retired`]).
fn ended(repo: &Repo, chain: &Chain, change: &str, op: &str, gone: bool) -> End {
    let record = match chain.read(change) {
        Ok((_, record)) => record,
        // G1052: neither the remote nor this store holds the change: it ended, and retention
        // removed it. Before, its operation waited `unread` at the end of every wait.
        Err(ChainError::NotFound) if gone => return End::Passed,
        Err(_) => return End::Waits("unread"),
    };
    let Some(operation) = record
        .operations
        .iter()
        .find(|operation| operation.op_id == op)
    else {
        return End::Waits("unread");
    };
    let later = record
        .operations
        .iter()
        .any(|other| seq(&other.op_id) > seq(op));
    let outcome = operation.outcome.as_deref();
    match operation.state {
        OpState::Published => match operation.attempts.last() {
            Some(attempt) if crate::publish::main_holds(repo, &attempt.commit) => {
                End::Told(merged_line(change, op, &attempt.commit))
            }
            // G875: not merged until main holds it.
            _ => End::Waits("published"),
        },
        _ if later => End::Passed,
        OpState::NoEffect => End::Told(no_merge_line(change, op)),
        // G880: an older state left on an ended change's operation is no work.
        // A batch landed the change, and the operation's record still reads `admitted`: it is
        // merged once main holds one of its attempts' commits, and is no more to wait for.
        _ if record.ended() && !operation.state.is_terminal() => match record.state {
            ChangeState::Landed => operation
                .attempts
                .iter()
                .rev()
                .find(|attempt| crate::publish::main_holds(repo, &attempt.commit))
                .map_or(End::Passed, |attempt| {
                    End::Told(merged_line(change, op, &attempt.commit))
                }),
            ChangeState::NoEffect => End::Told(no_merge_line(change, op)),
            _ => End::Passed,
        },
        OpState::Blocked
            if outcome.and_then(Reason::from_code).is_some_and(|reason| {
                matches!(reason.operation_retry_when(), "by_itself" | "after_wait")
            }) =>
        {
            End::Waits("blocked")
        }
        OpState::Blocked if outcome == Some(Reason::MergeConflict.code()) => {
            End::Conflict(crate::notice::op_line(change, "refused", outcome, op))
        }
        OpState::Blocked => End::Told(crate::notice::op_line(change, "refused", outcome, op)),
        OpState::Failed => End::Told(crate::notice::op_line(change, "failed", outcome, op)),
        OpState::Superseded => End::Told(crate::notice::op_line(change, "superseded", outcome, op)),
        OpState::Submitted => End::Waits("submitted"),
        OpState::Admitted => End::Waits("admitted"),
        OpState::Running => End::Waits("running"),
        OpState::Checked => End::Waits("checked"),
    }
}

/// Why the wait's refresh stopped when its session started a turn (G1041).
const TURN_STARTED: &str = "the session started a turn";

/// G1041 (plan S8): after the line of a `MERGE_CONFLICT` refusal of `change`, the
/// refresh the agent would run next, `bay start <change>`, run by the wait itself when the
/// repository sets `[view] refresh_on_conflict`, the wait's `session` is idle and the change's
/// view here is `actor`'s. Empty when the key is off or a guard does not hold: then the refusal's
/// line is all the session hears, as before.
fn refreshed(repo: &Repo, actor: &str, session: Option<&str>, change: &str) -> String {
    let Some(session) = session.filter(|_| repo.config.refresh_on_conflict()) else {
        return String::new();
    };
    let idle = || crate::session::state_of(repo, session) == Some("idle");
    let view = repo.view_path(change);
    if !idle() || crate::view::actor_at(&view).is_none_or(|(_, owner)| owner != actor) {
        return String::new();
    }
    let busy = || (!idle()).then(|| TURN_STARTED.to_owned());
    let result = crate::start::refresh_for_wait(&repo.opened_in, change, &busy);
    refreshed_line(change, &result)
}

/// The line of the wait's refresh of `change` (G1041), in bay's own words: commit ids, the view's
/// path, a reason code, a why bay wrote, and last the paths with markers, so a cut at the line's
/// length drops paths and never the next step.
fn refreshed_line(change: &str, result: &BayResult) -> String {
    let detail = result.detail.clone().unwrap_or_default();
    let short = |key: &str| {
        let sha = detail[key].as_str().unwrap_or_default();
        if sha.len() >= 12 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            sha[..12].to_owned()
        } else {
            "its tip".to_owned()
        }
    };
    let ran = format!("bay: change {change}: bay ran `bay start {change}`");
    let not_run = |why: &str| {
        format!(
            "bay: change {change}: bay did not refresh its view: {why}; run bay start {change} yourself"
        )
    };
    let text = match (&result.decision, result.reason.as_ref()) {
        (_, Some(Reason::MergeConflict)) => {
            let paths: Vec<&str> = detail["conflicts"]
                .as_array()
                .map(|paths| paths.iter().filter_map(serde_json::Value::as_str).collect())
                .unwrap_or_default();
            format!(
                "{ran}: main {} is in its view {}; resolve the conflict markers there, then bay merge; markers in {}",
                short("trunk"),
                detail["view"].as_str().unwrap_or("here"),
                if paths.is_empty() {
                    "the paths bay status lists".to_owned()
                } else {
                    paths.join(", ")
                }
            )
        }
        (Decision::Ok, _) => format!(
            "{ran}: main {} is in its view, and the change merges onto it with no conflict now; run bay merge",
            short("base")
        ),
        (_, Some(reason)) => not_run(reason.code()),
        _ => not_run(
            detail
                .as_str()
                .filter(|why| {
                    [
                        TURN_STARTED,
                        crate::start::WRITE_DURING_REFRESH,
                        crate::start::IN_THE_WAY,
                    ]
                    .contains(why)
                })
                .unwrap_or("an error"),
        ),
    };
    let mut out: String = text
        .chars()
        .filter(|char| !char.is_control())
        .take(crate::notice::MAX_LINE)
        .collect();
    out.push('\n');
    out
}

/// The line of an operation that needed no merge.
fn no_merge_line(change: &str, op: &str) -> String {
    format!(
        "bay: change {change}: {op} needed no merge, main already holds its tree; nothing more to do\n"
    )
}

/// The line of a merged operation: its commit's first twelve hex digits, or a fixed word for a
/// commit id of another form.
fn merged_line(change: &str, op: &str, commit: &str) -> String {
    let shown = if commit.len() >= 12 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        &commit[..12]
    } else {
        "a commit"
    };
    format!("bay: change {change}: merged {op} as {shown}; nothing more to do\n")
}

#[cfg(test)]
mod tests {
    use super::{change_of, retired, seq};

    #[test]
    fn an_operation_id_names_its_change() {
        assert_eq!(change_of("abcd2345.1"), Some("abcd2345"));
        assert_eq!(change_of("abcd2345.12"), Some("abcd2345"));
        assert_eq!(change_of("abcd2345.1.part-77"), None);
        assert_eq!(change_of("abcd2345."), None);
        assert_eq!(change_of("../x.1"), None);
        assert!(seq("abcd2345.2") > seq("abcd2345.1"));
    }

    /// G1052: only the remote's answer that it holds no chain of this change ends its wait.
    #[test]
    fn only_a_missing_chain_on_the_remote_reads_as_retired() {
        let missing = "fatal: couldn't find remote ref refs/bay/changes/abcd2345";
        assert!(retired("abcd2345", missing));
        assert!(!retired("abcd2346", missing));
        assert!(!retired(
            "abcd2345",
            "git fetch failed: fatal: unable to access 'https://h/r/': Could not resolve host: h"
        ));
        assert!(!retired("abcd2345", "no such change"));
    }
}
