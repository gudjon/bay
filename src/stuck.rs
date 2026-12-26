//! `bay status --stuck` (G1298): everything of the repository that stands still, each with the one
//! command that moves it, the one that holds the most first.
//!
//! An agent that keeps a group of agents working had to put this together from `bay status --all`,
//! the red checks, each change's refusal and the runners' logs. This read answers it once, for
//! every actor and machine, and its exit code says whether anything stands still: 0 for nothing,
//! 10 (`WORK_STOPPED`) for something. So a timer can call it and act only then.
//!
//! `detail.stuck` holds one row a thing, at most [`SHOWN`] of them, of `detail.stopped` in all:
//! `kind`, `name`, `actor` (of a change), `age_s`, `why` and `next`. In this order, the oldest of
//! a kind first:
//!
//! 1. `red`: a check main fails. It touches every change on its paths.
//! 2. `runner`: a runner whose last pass is too old, and that did not say it stopped for good.
//! 3. `place`: a place that says what it runs, and that a merge has waited for longer than a day,
//!    or than the `within_s` its own record names ([`crate::waits`], G1326).
//! 4. `worker`: a submitted change no live runner takes.
//! 5. `approval`: a change that waits for a person's yes.
//! 6. `refused`: a change whose actor did not answer its refusal.
//! 7. `paused`: a change whose actor said what it waits for (`bay pause`).
//! 8. `idle`: an open change with no work.
//!
//! A change counts once nothing was done on it for [`STOPPED_S`], or [`IDLE_S`] for one never
//! submitted, and its actor shows no work on it either ([`crate::live::beating`]). One that waits
//! its turn, or that a runner checks, is moving and never listed.

use std::path::Path;

use serde_json::{Value, json};

use crate::change::{HeldChain, OpState};
use crate::repo::Repo;
use crate::result::{BayResult, Reason};

/// How long a submitted, refused or paused change stands still before it is listed: an hour, so
/// one its actor answers at once never is.
const STOPPED_S: u64 = 3600;
/// The same for an open change that was never submitted: a day, as work on it may be long.
const IDLE_S: u64 = 86_400;
/// The most rows shown; `detail.stopped` counts them all.
const SHOWN: usize = 50;

/// One thing that stands still.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stuck {
    kind: Kind,
    name: String,
    actor: Option<String>,
    age_s: Option<u64>,
    why: String,
    next: String,
}

/// What kind of thing it is, the one that holds the most first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Red,
    Runner,
    Place,
    Worker,
    Approval,
    Refused,
    Paused,
    Idle,
}

impl Kind {
    const fn word(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Runner => "runner",
            Self::Place => "place",
            Self::Worker => "worker",
            Self::Approval => "approval",
            Self::Refused => "refused",
            Self::Paused => "paused",
            Self::Idle => "idle",
        }
    }
}

impl Stuck {
    fn row(&self) -> Value {
        json!({"kind": self.kind.word(), "name": self.name, "actor": self.actor,
            "age_s": self.age_s, "why": self.why, "next": self.next})
    }
}

#[must_use]
pub fn stuck(dir: &Path) -> BayResult {
    run(dir).unwrap_or_else(BayResult::failed)
}

fn run(dir: &Path) -> Result<BayResult, String> {
    let repo = match Repo::open_fetched(dir) {
        Ok(repo) => repo,
        Err(error) => return Ok(error.into_result()),
    };
    let git = &repo.git;
    let trunk = repo.fetch_trunk().map_err(|error| error.message())?;
    repo.fetch_registry();
    repo.fetch_evidence_once(&crate::signing::Keys::load(git));
    let unread = repo.fetch_chains().map_err(|error| error.message())?;
    crate::fleet::fetch(&repo);
    let live = format!("+{p}*:{p}*", p = crate::live::LIVE_PREFIX);
    let _ = git.run(&["fetch", "-q", "--no-tags", repo.remote(), &live]);

    let mut stopped = red(&repo, &trunk)?;
    let runners = crate::fleet::executors(&repo)?;
    stopped.extend(runners.iter().flatten().filter_map(runner));
    stopped.extend(crate::waits::behind(&repo, &trunk)?.into_iter().map(place));
    stopped.extend(changes(&repo, &trunk, runners.as_deref())?);
    let detail = json!({
        "trunk": trunk,
        "stopped": stopped.len(),
        "stuck": ranked(stopped),
        // What this read could not see is never read as moving.
        "unread": unread.iter().map(|(change, why)| json!({"change": change, "why": why}))
            .collect::<Vec<_>>(),
        "runners_read": runners.is_some(),
    });
    let mut result = if detail["stopped"] == 0 {
        BayResult::ok(detail)
    } else {
        BayResult::blocked(Reason::WorkStopped).with_detail(detail)
    };
    result.freshness = repo.freshness();
    Ok(result)
}

/// The rows of `stopped`: by kind, the oldest first, at most [`SHOWN`].
fn ranked(mut stopped: Vec<Stuck>) -> Vec<Value> {
    stopped.sort_by(|a, b| {
        (a.kind, std::cmp::Reverse(a.age_s), &a.name).cmp(&(
            b.kind,
            std::cmp::Reverse(b.age_s),
            &b.name,
        ))
    });
    stopped.iter().take(SHOWN).map(Stuck::row).collect()
}

/// The checks main fails. One whose fix is on main and only waits for its run moves by itself.
fn red(repo: &Repo, trunk: &str) -> Result<Vec<Stuck>, String> {
    let registry = crate::registry::Registry::current(&repo.git)?;
    let judged = crate::red::shown(&repo.git, trunk, registry.as_ref())?;
    Ok(judged
        .red
        .iter()
        .map(|red| Stuck {
            kind: Kind::Red,
            name: red.check.clone(),
            actor: None,
            age_s: None,
            why: red
                .say()
                .unwrap_or_else(|| format!("main fails {}", red.check)),
            next: format!(
                "bay start \"fix {0}\" --fixes {0} --paths <paths>",
                red.check
            ),
        })
        .collect())
}

/// Runner presence `row` when its last pass is too old; one that retired, or whose copy is too
/// old to judge, is none.
fn runner(row: &Value) -> Option<Stuck> {
    if row["stale"] != true || row["retired"] == true {
        return None;
    }
    let machine = row["machine"].as_str().unwrap_or("its machine");
    Some(Stuck {
        kind: Kind::Runner,
        name: row["runner"].as_str()?.to_owned(),
        actor: None,
        age_s: row["age_s"].as_u64(),
        why: format!("no pass on {machine} for longer than a live runner takes"),
        next: format!("on {machine}, in the runner's clone: bay doctor --role runner"),
    })
}

/// A place that merges have waited for too long.
fn place(behind: crate::waits::Behind) -> Stuck {
    let place = &behind.place;
    let holds = match &behind.held {
        Some(why) => format!("held: {why}"),
        None => "its deploy tool says nothing holds it".to_owned(),
    };
    Stuck {
        kind: Kind::Place,
        why: format!(
            "{} merges wait there; it runs {}; {holds}",
            behind.waiting, behind.running
        ),
        next: format!(
            "deploy main to {place}, then: bay evidence record --kind running --verdict pass --commit <commit> --environment {place}"
        ),
        name: behind.place,
        actor: None,
        age_s: Some(behind.age_s),
    }
}

/// The live changes that stand still.
fn changes(repo: &Repo, trunk: &str, runners: Option<&[Value]>) -> Result<Vec<Stuck>, String> {
    let git = &repo.git;
    let now = crate::live::unix_now();
    let (chains, landed) = crate::overlap::read_chains(repo)?;
    let agents = crate::live::agents_file(git)?;
    let tips = crate::live::tips(git)?;
    let mut stopped = Vec::new();
    for held in &chains {
        if !crate::overlap::counts_live(held, &landed) || held.record.lane.is_some() {
            continue;
        }
        let Some((kind, why, next)) = standing(repo, trunk, runners, held) else {
            continue;
        };
        let after = if kind == Kind::Idle {
            IDLE_S
        } else {
            STOPPED_S
        };
        let age = |at: u64| now.saturating_sub(at);
        let since = match held.record.paused() {
            Some(pause) if kind == Kind::Paused => pause.since,
            _ => crate::publish::last_work(git, &held.head).map_or(held.committed, |(_, at)| at),
        };
        if age(since) < after {
            continue;
        }
        let actor = &held.record.actor.name;
        // A person's yes, a worker or a named wait is not in the actor's hands: its work on the
        // change says nothing about them.
        if matches!(kind, Kind::Refused | Kind::Idle)
            && crate::live::beating(git, &tips, &held.id, actor, agents.as_deref(), STOPPED_S)?
        {
            continue;
        }
        stopped.push(Stuck {
            kind,
            name: held.id.clone(),
            actor: Some(actor.clone()),
            age_s: Some(age(since)),
            why,
            next,
        });
    }
    Ok(stopped)
}

/// What live change `held` stands on, why, and the command that moves it; `None` for one that
/// moves by itself.
fn standing(
    repo: &Repo,
    trunk: &str,
    runners: Option<&[Value]>,
    held: &HeldChain,
) -> Option<(Kind, String, String)> {
    let (id, record) = (&held.id, &held.record);
    if let Some(pause) = record.paused() {
        let why = match &pause.why {
            Some(why) => format!("waits for {}: {why}", pause.waits_for),
            None => format!("waits for {}", pause.waits_for),
        };
        return Some((Kind::Paused, why, format!("bay start {id}")));
    }
    let Some(op) = record.operations.last() else {
        let intent = &record.intent.reference;
        return Some((
            Kind::Idle,
            format!("never submitted: {intent}"),
            format!("bay start {id}"),
        ));
    };
    if crate::publish::awaits_approval(op) {
        return Some((
            Kind::Approval,
            "waits for a person's yes".to_owned(),
            format!("bay approve {id}"),
        ));
    }
    if matches!(op.state, OpState::Blocked | OpState::Failed) {
        let code = op.outcome.as_deref().unwrap_or("refused");
        let why = match &op.blocked_why {
            Some(why) => format!("{code}: {why}"),
            None => code.to_owned(),
        };
        return Some((Kind::Refused, why, format!("bay start {id}")));
    }
    op.unavailable.as_ref()?;
    let whole = crate::publish::waits_whole(repo, record, op, Some(trunk));
    // Unknown is never "no runner": without a judged copy of the runners it is not listed.
    if crate::flow::served_together(runners?, &whole.environments) != Some(false) {
        return None;
    }
    let names = whole.environments.join(", ");
    Some((
        Kind::Worker,
        format!("no live runner serves {names} together"),
        format!(
            "in a runner's clone, for each of {names}: git config --add bay.checkEnvironment <name>"
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::{Kind, Stuck, ranked, runner};
    use serde_json::json;

    fn stuck(kind: Kind, name: &str, age_s: u64) -> Stuck {
        Stuck {
            kind,
            name: name.to_owned(),
            actor: None,
            age_s: Some(age_s),
            why: String::new(),
            next: String::new(),
        }
    }

    #[test]
    fn what_holds_the_most_is_first_and_the_oldest_of_a_kind() {
        let rows = ranked(vec![
            stuck(Kind::Idle, "a", 900_000),
            stuck(Kind::Refused, "b", 4000),
            stuck(Kind::Refused, "c", 9000),
            stuck(Kind::Red, "suite", 0),
            stuck(Kind::Place, "east", 90_000),
            stuck(Kind::Runner, "box", 5000),
        ]);
        let names: Vec<&str> = rows.iter().filter_map(|row| row["name"].as_str()).collect();
        assert_eq!(names, ["suite", "box", "east", "c", "b", "a"]);
    }

    #[test]
    fn a_live_a_retired_and_an_unjudged_runner_are_not_stuck() {
        let row = |stale: serde_json::Value, retired: bool| {
            runner(&json!({"runner": "one", "machine": "m", "age_s": 9000,
                "stale": stale, "retired": retired}))
        };
        assert!(row(json!(true), false).is_some());
        assert!(row(json!(true), true).is_none());
        assert!(row(json!(false), false).is_none());
        assert!(row(json!(null), false).is_none());
    }
}
