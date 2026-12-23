//! `bay pause` (G1300): the actor of an open change says what it waits for, and the time from a
//! change's start to its first submit is split into work and waiting.
//!
//! A team that ranks its waits (`bay status --waits`, [`crate::waits`]) found most of a change's
//! time before its submit, where bay knew only that the change was open. Two things say more:
//!
//! - The session records the agent hook keeps ([`crate::session`]): at the first submit bay sums
//!   how long the session that holds the change worked, was idle, or waited on a person
//!   ([`Spent`]), with no word from anyone.
//! - The actor's own word for what bay cannot see: a person's answer, another change, a machine
//!   or a release ([`Pause`]). `bay status` shows it beside the change's age. It ends when the
//!   actor picks the change up (`bay start <change>`), submits it, or says `bay pause --over`.
//!
//! A change with no pause is one its actor still has work on: that is the default, never a wait.
//! A submitted change is refused, since bay itself says why it waits.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::change::{Chain, ChangeRecord, OpState, change_ref};
use crate::repo::Repo;
use crate::result::BayResult;

/// What a change may wait for, as `--for` takes it.
pub const KINDS: [&str; 5] = ["person", "change", "machine", "release", "other"];

/// The writes tried again when a runner wrote the chain between the read and the push.
const ATTEMPTS: usize = 3;

/// One wait its actor named: what for, why, and from when until when (Unix seconds), open while
/// `until` is absent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    /// One of [`KINDS`]; a text, so a bay that knows more kinds writes a record this one reads.
    #[serde(rename = "for")]
    pub waits_for: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
}

/// How the time from a change's start to its first submit was spent by the session that
/// submitted it, in seconds. What its record does not cover is `unseen_s`: another session held
/// the change, or no hook ran. A session may work on other things too: bay cannot tell which.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub working_s: u64,
    pub idle_s: u64,
    pub person_s: u64,
    pub unseen_s: u64,
}

impl Spent {
    /// The time from `from` to `until` split by `states`, the times a session's state was
    /// recorded, oldest first: each state holds until the next one.
    #[must_use]
    pub fn of(states: &[(u64, &str)], from: u64, until: u64) -> Self {
        let mut spent = Self::default();
        let mut unseen_until = until;
        for (index, (at, state)) in states.iter().enumerate() {
            let next = states.get(index + 1).map_or(until, |(next, _)| *next);
            let (start, end) = ((*at).max(from), next.min(until));
            if index == 0 {
                unseen_until = start.min(until);
            }
            let seconds = end.saturating_sub(start);
            match *state {
                "working" => spent.working_s += seconds,
                "waiting" => spent.person_s += seconds,
                "idle" => spent.idle_s += seconds,
                _ => spent.unseen_s += seconds,
            }
        }
        spent.unseen_s += unseen_until.saturating_sub(from);
        spent
    }
}

impl ChangeRecord {
    /// The wait its actor named that is not over.
    #[must_use]
    pub fn paused(&self) -> Option<&Pause> {
        self.pauses.last().filter(|pause| pause.until.is_none())
    }

    /// Ends the open pause at `now`; says whether there was one.
    pub fn end_pause(&mut self, now: u64) -> bool {
        match self.pauses.last_mut() {
            Some(pause) if pause.until.is_none() => {
                pause.until = Some(now.max(pause.since));
                true
            }
            _ => false,
        }
    }

    /// The change is submitted at `now`: its pause is over, and at its first submit the time
    /// since its start is split ([`Spent`]).
    pub fn submitted(&mut self, repo: &Repo, now: u64) {
        self.end_pause(now);
        if let Some(started) = self.started_at.filter(|_| self.operations.is_empty()) {
            self.spent = crate::session::states_since(repo, &self.actor.session, started)
                .map(|states| Spent::of(&states, started, now));
        }
    }
}

/// `bay pause [CHANGE] --for <kind> [--why <text>]`, and `--over` (`waits_for` is `None`).
#[must_use]
pub fn pause(
    dir: &Path,
    change: Option<&str>,
    waits_for: Option<&str>,
    why: Option<&str>,
) -> BayResult {
    let repo = match Repo::open_fetched(dir) {
        Ok(repo) => repo,
        Err(error) => return error.into_result(),
    };
    let Some(id) = change.map(str::to_owned).or_else(|| repo.view_change(dir)) else {
        return BayResult::failed("run bay pause in a change's view, or name the change");
    };
    let mut moved = String::new();
    for _ in 0..ATTEMPTS {
        match write(&repo, &id, waits_for, why) {
            Ok(result) => return result,
            Err(error) if crate::git::ref_moved(&error) => moved = error,
            Err(error) => return BayResult::failed(error).with_change(&id),
        }
    }
    BayResult::failed(moved).with_change(&id)
}

/// One write of the pause, or of its end, on the change's chain and its push.
fn write(
    repo: &Repo,
    id: &str,
    waits_for: Option<&str>,
    why: Option<&str>,
) -> Result<BayResult, String> {
    repo.remote_chain(id).map_err(|error| error.message())?;
    let mut chain = Chain::new(&repo.git);
    let (head, mut record) = chain.read(id).map_err(|error| error.message())?;
    if let Some(refusal) = refused(repo, id, &record)? {
        return Ok(refusal);
    }
    let now = crate::live::unix_now();
    let was_open = record.end_pause(now);
    let message = match waits_for {
        Some(kind) => {
            record.pauses.push(Pause {
                waits_for: kind.to_owned(),
                why: why.map(str::to_owned),
                since: now,
                until: None,
            });
            format!("pause {id}: waits for {kind}")
        }
        // Nothing to end: said, and nothing written.
        None if !was_open => return Ok(said(id, &record, now)),
        None => format!("pause over {id}"),
    };
    chain.sign_with(crate::start::agent_signer(repo, &record.actor.name)?);
    let draft = chain.latest_draft(id).map_err(|error| error.message())?;
    let written = chain
        .append(&head, &record, &draft, &message)
        .map_err(|error| error.message())?;
    let name = change_ref(id);
    if let Err(error) = repo
        .git
        .run(&["push", "-q", repo.remote(), &format!("{name}:{name}")])
    {
        let _ = repo.git.run(&["update-ref", &name, &head, &written]);
        return Err(error.message());
    }
    Ok(said(id, &record, now))
}

/// The answer: the pause that holds now, null when none does.
fn said(id: &str, record: &ChangeRecord, now: u64) -> BayResult {
    BayResult::ok(json!({"event": "paused", "paused": row(record, now)})).with_change(id)
}

/// Why this caller cannot pause `record`'s change now, if so.
fn refused(repo: &Repo, id: &str, record: &ChangeRecord) -> Result<Option<BayResult>, String> {
    let me = crate::change::current_actor(&repo.common_dir)?;
    let why = if me.name != record.actor.name {
        format!(
            "{} holds this change and you are {}: only its own actor says what it waits for",
            record.actor.name, me.name
        )
    } else if !record.state.is_live()
        || record
            .operations
            .iter()
            .any(|op| op.state == OpState::Published)
    {
        "this change has ended: it waits for nothing".to_owned()
    } else if record
        .operations
        .last()
        .is_some_and(|op| !op.state.is_terminal() && op.state != OpState::Blocked)
    {
        format!("this change is submitted: bay status {id} says what it waits for")
    } else {
        return Ok(None);
    };
    Ok(Some(BayResult::failed(why).with_change(id)))
}

/// `paused` of a change's row in `bay status`: `{for, why, since, for_s}`, null when its actor
/// named no wait.
#[must_use]
pub fn row(record: &ChangeRecord, now: u64) -> Value {
    record.paused().map_or(Value::Null, |pause| {
        json!({
            "for": pause.waits_for,
            "why": pause.why,
            "since": crate::clock::rfc3339_of(pause.since),
            "for_s": now.saturating_sub(pause.since),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::Spent;

    /// GIVEN a session that began after the change did, worked, asked a person and went idle
    /// WHEN the time to the submit is split
    /// THEN each part has its own seconds, the time before its record is unseen, and the parts
    /// add up to the whole
    #[test]
    fn the_time_to_the_submit_is_split_by_what_the_session_did() {
        let states = [
            (50, "working"),
            (120, "working"),
            (150, "waiting"),
            (160, "idle"),
            (190, "working"),
        ];
        let spent = Spent::of(&states, 100, 200);
        assert_eq!(
            spent,
            Spent {
                working_s: 60,
                idle_s: 30,
                person_s: 10,
                unseen_s: 0,
            }
        );
        let spent = Spent::of(&states[1..], 100, 200);
        assert_eq!((spent.unseen_s, spent.working_s), (20, 40));
        assert_eq!(Spent::of(&[], 100, 200).unseen_s, 100);
        let after = Spent::of(&[(300, "working")], 100, 200);
        assert_eq!((after.unseen_s, after.working_s), (100, 0));
    }
}
