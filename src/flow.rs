//! Flow (G309) and the review queue (G310), derived on read from the change chains this
//! repository holds, never stored.
//!
//! `bay status` names the flow of work under `detail.flow`: how many changes are live, by
//! actor, beside the WIP limit the policy sets (`[agent] max_live_changes`, G264); how many
//! landed in the last 7 days; the cycle time, start to landing, of those same landings;
//! the oldest live change; and how many live changes wait for a person's approval. It reads the
//! chains and landed markers as the WIP limit reads them ([`crate::overlap::read_chains`],
//! [`crate::overlap::counts_live`]), so the two never disagree on what is live, and makes at most
//! two more git calls: one `cat-file --batch` of the commits whose times it needs and one
//! first-parent walk of the chains it times. No fetch beyond what `bay status` already makes.
//!
//! G316: the flow also names the queue wait and the check time of those landings, p50 and p90.
//! It does not time them again: each operation's terminal record already holds its queue wait
//! and its check runs ([`crate::timing`]), so the flow reads the published records of the
//! changes landed in the last 7 days from the executor logs, in three more git calls however
//! long the logs are ([`crate::log::published_of`]), and none when nothing landed then.
//!
//! A record keeps no clock of its own, so each time is the committer time of the commit that
//! recorded the event: a change starts at the earliest commit of its chain's first-parent line
//! above its first base (its first draft, or its first state commit); it lands at the
//! publication its landed marker names, or, without a marker here, at its chain head once the
//! chain says landed; and it waits for an approval since the state commit that carries its land
//! request (`Request-Id`).
//!
//! G310: under `[limits] max_waiting_approvals = N`, [`review_queue`] is what `bay merge` counts
//! before it submits a change whose paths need an approval check.

use std::collections::{BTreeSet, HashMap};

use serde_json::{Value, json};

use crate::change::{ChangeState, HeldChain};
use crate::git::Git;
use crate::repo::Repo;

/// One day, in seconds.
const DAY_S: u64 = 86_400;
/// The window `landed` counts over.
const LANDED_DAYS: u64 = 7;
/// The window `cycle_time_s`, `queue_wait_s` and `check_time_s` are judged over: the same week
/// `landed` counts (G701: over 30 days, a fleet's percentiles still showed the slower weeks before
/// its fixes, and read as today's speed).
const CYCLE_DAYS: u64 = 7;
/// [`CYCLE_DAYS`] in seconds: the window a metric of the week names ([`crate::otlp`]).
pub const CYCLE_S: u64 = CYCLE_DAYS * DAY_S;

/// The live changes that wait for a person's approval, and the oldest of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Review {
    /// How many live changes wait for an approval (`APPROVAL_PENDING`).
    pub waiting: u64,
    /// The one that has waited longest, by the time of its land request.
    pub oldest: Option<String>,
    /// How long that one has waited, in seconds.
    pub age_s: Option<u64>,
}

/// G310: the live changes of this repository, other than `except`, whose last operation waits
/// for a person's approval ([`crate::publish::awaits_approval`]), by the chains this repository
/// holds, as the WIP limit counts live changes. No fetch.
///
/// # Errors
///
/// The chains, the landed markers or the request commits cannot be read.
pub fn review_queue(repo: &Repo, except: Option<&str>) -> Result<Review, String> {
    let (chains, landed) = crate::overlap::read_chains(repo)?;
    let waiting: Vec<&HeldChain> = chains
        .iter()
        .filter(|held| Some(held.id.as_str()) != except)
        .filter(|held| crate::overlap::counts_live(held, &landed) && awaits_approval(held))
        .collect();
    let requests: Vec<String> = waiting.iter().filter_map(|held| request_of(held)).collect();
    let times = commit_times(&repo.git, &requests)?;
    Ok(review_of(&waiting, &times, crate::live::unix_now()))
}

/// G309: `detail.flow` of `bay status`, judged at `trunk` (whose policy sets the WIP limit):
///
/// - `live`: how many changes are live (not landed, abandoned or superseded; a lane change
///   counts), as the WIP limit counts them;
/// - `by_actor`: for each actor holding a live change or with a change landed in the last 7
///   days, in name order, `{actor, live, limit, landed, cycle_time_s, submits}`: `limit` the
///   policy's `[agent] max_live_changes` (null when it sets none), and `landed`, `cycle_time_s`
///   and `submits` as below, of that actor's changes alone (G965, G1222);
/// - `landed`: how many changes landed in the last 7 days;
/// - `cycle_time_s`: `{p50, p90, sum, landed}`, the median and 90th percentile in seconds from
///   start to landing of the changes landed in the last 7 days, their sum, and how many those
///   are; null when none landed then;
/// - `submits` (G1222): `{p50, p90, sum, landed}`, how many land requests each of those same
///   changes took ([`submits_of`]): one, and one more for each refusal an agent answered; null
///   when none landed then;
/// - `queue_wait_s` (G316): `{p50, p90, sum, landed}`, the median and 90th percentile in seconds
///   of the queue wait of the changes landed in the last 7 days, and how many carry one; null when
///   none does. Each is the `queue_wait_s` of the change's published terminal record
///   ([`crate::timing`]): from the state commit that gave it a queue place (`queued <op>`), or
///   from its land request when it never queued, to its first claim after that, when it became
///   the head an executor works on. A landing whose record carries none is left out;
/// - `check_time_s` (G316): `{p50, p90, sum, runs}`, the median and 90th percentile in seconds of
///   the check runs of those same landings, and how many runs; null when none is timed. A run is one
///   attempt row (`checks[]`) of the published terminal record: from its candidate commit to the
///   chain state that first records it checked or blocked;
/// - `cpu_s` (S5): `{p50, p90, landed, sum}`, the CPU seconds of each landing's checks
///   ([`cpu_per_landing`]); null when none carries it;
/// - `carried` (S5): `{runs, carried}`, how many of those landings' check records were carried
///   rather than run ([`carried_runs`]); null when none says;
/// - `oldest_live`: `{change, age_s}`, the live change that started first and its age in
///   seconds; null when none is live;
/// - `waiting_approval`: `{count, oldest, age_s}`, how many live changes wait for a person's
///   approval, the one that has waited longest and for how long since its land request.
///
/// # Errors
///
/// A git fault reading the chains, the markers, the policy or the commit times.
pub fn flow(repo: &Repo, trunk: &str) -> Result<Value, String> {
    let now = crate::live::unix_now();
    let (chains, landed) = crate::overlap::read_chains(repo)?;
    let live: Vec<&HeldChain> = chains
        .iter()
        .filter(|held| crate::overlap::counts_live(held, &landed))
        .collect();
    let waiting: Vec<&HeldChain> = live
        .iter()
        .copied()
        .filter(|held| awaits_approval(held))
        .collect();
    let mut wanted: Vec<String> = chains
        .iter()
        .filter_map(|held| landed.get(&held.id).cloned())
        .collect();
    wanted.extend(waiting.iter().filter_map(|held| request_of(held)));
    let times = commit_times(&repo.git, &wanted)?;
    // Each change that landed, with when; the ones in the cycle window are to_time from start.
    let ended: Vec<(&HeldChain, u64)> = chains
        .iter()
        .filter_map(|held| {
            let at = match landed.get(&held.id) {
                Some(publication) => times.get(publication).copied(),
                None => (held.record.state == ChangeState::Landed).then_some(held.committed),
            };
            at.map(|at| (held, at))
        })
        .collect();
    let recent: Vec<(&HeldChain, u64)> = ended
        .iter()
        .copied()
        .filter(|(_, at)| at.saturating_add(CYCLE_DAYS * DAY_S) >= now)
        .collect();
    let to_time: Vec<&HeldChain> = live
        .iter()
        .copied()
        .chain(recent.iter().map(|(held, _)| *held))
        .collect();
    let started = started(&repo.git, &to_time);
    let landed_lately: Vec<&HeldChain> = ended
        .iter()
        .filter(|(_, at)| at.saturating_add(LANDED_DAYS * DAY_S) >= now)
        .map(|(held, _)| *held)
        .collect();
    let landing_cycles: Vec<(&HeldChain, u64)> = recent
        .iter()
        .map(|&(held, at)| (held, at.saturating_sub(start_of(&started, held))))
        .collect();
    let landed_count = landed_lately.len();
    let mut cycles: Vec<u64> = landing_cycles.iter().map(|(_, cycle)| *cycle).collect();
    let mut submits: Vec<u64> = recent
        .iter()
        .filter_map(|(held, _)| submits_of(held))
        .collect();
    let recent_ids: BTreeSet<&str> = recent.iter().map(|(held, _)| held.id.as_str()).collect();
    let published = crate::log::published_of(&repo.git, &recent_ids)?;
    let oldest_live = live
        .iter()
        .map(|&held| (start_of(&started, held), held.id.clone()))
        .min()
        .map_or(
            Value::Null,
            |(start, change)| json!({"change": change, "age_s": now.saturating_sub(start)}),
        );
    let review = review_of(&waiting, &times, now);
    Ok(json!({
        "live": live.len(),
        "by_actor": by_actor(repo, trunk, &live, &landed_lately, &landing_cycles)?,
        "landed": landed_count,
        "cycle_time_s": spread(&mut cycles, "landed"),
        "submits": spread(&mut submits, "landed"),
        "queue_wait_s": queue_wait(&published),
        "check_time_s": check_time(&published),
        "cpu_s": cpu_per_landing(&published),
        "carried": carried_runs(&published),
        "units": reused_units(&published),
        "recent": lately(&published, now),
        "configurations": by_configuration(&published),
        "environments": environments(repo, trunk, &chains, &published, now),
        "oldest_live": oldest_live,
        "waiting_approval": {
            "count": review.waiting,
            "oldest": review.oldest,
            "age_s": review.age_s,
        },
    }))
}

/// G786d (a fleet finding, 2026-11-18: changes waited 67 minutes for the one runner of a check
/// environment): `environments` of [`flow`], one row for each environment a check of the policy
/// at `trunk` runs in (a person's approval runs in none), in name order:
/// - `checks`: each check there and how long it ran (`p50_s`, `p90_s`, `runs`) at the last
///   attempt of the landings of the estimate's window ([`crate::eta::WINDOW_S`]); null when none
///   ran;
/// - `runners`: `{live, busy}`, the live runners that serve it, and how many hold a change now;
///   null when this store recorded no fetch of the runners' presence;
/// - `waiting`: the places in line whose change may wake a check there
///   ([`crate::eta::environments_of`]);
/// - `adds_s`: what it adds to one change, the slowest of its checks' `p50_s`; null when none ran;
/// - `clears_in_s`: how long its runners take to check every change waiting for it, `waiting`
///   times `adds_s` shared by the live runners; null with no live runner or no `adds_s`.
///
/// Empty when the policy has no check or cannot be read.
fn environments(
    repo: &Repo,
    trunk: &str,
    chains: &[HeldChain],
    published: &[Value],
    now: u64,
) -> Vec<Value> {
    let Ok(Some(policy)) = crate::policy::load_at(&repo.git, trunk) else {
        return Vec::new();
    };
    let mut names: Vec<&str> = policy
        .checks
        .iter()
        .filter(|check| !check.is_approval())
        .map(|check| check.environment.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    if names.is_empty() {
        return Vec::new();
    }
    let runs = crate::eta::check_runs(published, now);
    let runners = crate::fleet::executors(repo).ok().flatten();
    let places = crate::queue::Queue::live_here(repo).unwrap_or_default();
    let records: HashMap<&str, &crate::change::ChangeRecord> = chains
        .iter()
        .map(|held| (held.id.as_str(), &held.record))
        .collect();
    let waits: Vec<Vec<String>> = places
        .iter()
        .filter_map(|place| records.get(place.entry.change.as_str()))
        .map(|record| crate::eta::environments_of(&policy, record))
        .collect();
    names
        .into_iter()
        .map(|name| {
            let checks: Vec<Value> = policy
                .checks
                .iter()
                .filter(|check| check.environment == name && !check.is_approval())
                .map(|check| {
                    let spread = runs
                        .get(&(name.to_owned(), check.id.clone()))
                        .map_or(Value::Null, |runs| crate::eta::run_spread(runs));
                    json!({"check": check.id, "ran": spread})
                })
                .collect();
            let adds = checks
                .iter()
                .filter_map(|check| check["ran"]["p50_s"].as_u64())
                .max();
            let serving = runners.as_ref().and_then(|rows| serving(rows, name));
            let waiting = waits
                .iter()
                .filter(|needs| needs.iter().any(|need| need == name))
                .count() as u64;
            let clears = serving
                .filter(|(live, _)| *live > 0)
                .zip(adds)
                .map(|((live, _), adds)| (waiting * adds).div_ceil(live));
            json!({
                "environment": name,
                "checks": checks,
                "runners": serving.map(|(live, busy)| json!({"live": live, "busy": busy})),
                "waiting": waiting,
                "adds_s": adds,
                "clears_in_s": clears,
            })
        })
        .collect()
}

/// G786d: how many of the runner rows `rows` ([`crate::fleet::executors`]) are live and serve
/// `environment`, and how many of those hold a change now. A live runner that declares nothing
/// serves every environment, as `crate::presence` reads it. G1100: `None` when the copy of the
/// runners the rows come from is too old to judge any of them live ([`copy_too_old`]): an
/// unknown count is never zero.
#[must_use]
pub fn serving(rows: &[Value], environment: &str) -> Option<(u64, u64)> {
    if copy_too_old(rows) {
        return None;
    }
    let live: Vec<&Value> = rows
        .iter()
        .filter(|row| row["readable"] == true && row["stale"] == false)
        .filter(|row| serves(row, environment))
        .collect();
    let busy = live.iter().filter(|row| !row["holding"].is_null()).count();
    Some((live.len() as u64, busy as u64))
}

/// G1100 (a fleet finding, 2026-12-08: `bay status` told an agent that no live runner served
/// a change's environments together and to tell the user, while two live runners on one box
/// served them; it judged them on the presence refs of its store, which no status read fetches
/// and which were 18 minutes old): whether one live runner of `rows` serves every one of
/// `environments`, judged on the copy of the runners a status read fetches. `None` when that
/// copy is too old to judge ([`copy_too_old`]) and none of it reads live.
#[must_use]
pub fn served_together(rows: &[Value], environments: &[String]) -> Option<bool> {
    let together = rows
        .iter()
        .filter(|row| row["readable"] == true && row["stale"] == false)
        .any(|row| {
            environments
                .iter()
                .all(|environment| serves(row, environment))
        });
    (together || !copy_too_old(rows)).then_some(together)
}

/// G1100: whether `rows` come from a copy of the runners too old to judge whether any is live:
/// `crate::fleet` marks each readable row of such a copy `stale: null` (BACKLOG 292), and a row
/// that was live when the copy was fetched (G1125).
#[must_use]
pub fn copy_too_old(rows: &[Value]) -> bool {
    rows.iter()
        .any(|row| row["readable"] == true && row["stale"].is_null())
}

/// Whether runner row `row` serves `environment` ([`crate::presence::environments_serve`]).
fn serves(row: &Value, environment: &str) -> bool {
    crate::presence::environments_serve(&row["environments"], environment)
}

/// `by_actor` of [`flow`]: each actor's live changes, in name order, beside the WIP limit of the
/// policy at `trunk` ([`crate::policy::max_live_changes_at`], what `bay start` enforces); and
/// G965 (a fleet ask, 2026-11-28: a person's panel shows their flow through bay from the one
/// `bay status` it already reads, and derives no bay figure of its own), how many of the actor's
/// changes landed in the last 7 days (`landed`) and the cycle time of those (`cycle_time_s`,
/// each change's from `timed`), as [`flow`] gives them for all actors. An actor with no live
/// change and one landed is listed with `live` 0. The policy is read only when an actor is listed.
fn by_actor(
    repo: &Repo,
    trunk: &str,
    live: &[&HeldChain],
    landed: &[&HeldChain],
    timed: &[(&HeldChain, u64)],
) -> Result<Vec<Value>, String> {
    #[derive(Default)]
    struct Actor {
        live: u64,
        landed: u64,
        cycles: Vec<u64>,
        submits: Vec<u64>,
    }
    fn name(held: &HeldChain) -> &str {
        held.record.actor.name.as_str()
    }
    let mut actors: std::collections::BTreeMap<&str, Actor> = std::collections::BTreeMap::new();
    for held in live {
        actors.entry(name(held)).or_default().live += 1;
    }
    for held in landed {
        actors.entry(name(held)).or_default().landed += 1;
    }
    for (held, cycle) in timed {
        actors.entry(name(held)).or_default().cycles.push(*cycle);
    }
    for (held, _) in timed {
        actors
            .entry(name(held))
            .or_default()
            .submits
            .extend(submits_of(held));
    }
    if actors.is_empty() {
        return Ok(Vec::new());
    }
    let limit = crate::policy::max_live_changes_at(&repo.git, trunk)?;
    Ok(actors
        .into_iter()
        .map(|(actor, mut counts)| {
            json!({
                "actor": actor,
                "live": counts.live,
                "limit": limit,
                "landed": counts.landed,
                "cycle_time_s": spread(&mut counts.cycles, "landed"),
                "submits": spread(&mut counts.submits, "landed"),
            })
        })
        .collect())
}

/// G1222 (the owner's ask, 2026-12-17: what does an agent wait for): how many land requests
/// `held` took, the `n` of its last operation's id (`<change>.<n>`, allocated in turn as each
/// request is appended), so one, and one more for each refusal its agent answered. None when it
/// holds no operation.
fn submits_of(held: &HeldChain) -> Option<u64> {
    let last = held.record.operations.last()?;
    last.op_id.rsplit_once('.')?.1.parse().ok()
}

/// When `held` started, as [`started`] read it, or, when it read none, its chain head's time.
fn start_of(started: &HashMap<String, u64>, held: &HeldChain) -> u64 {
    started.get(&held.id).copied().unwrap_or(held.committed)
}

/// Whether the last operation of `held` waits for a person's approval.
fn awaits_approval(held: &HeldChain) -> bool {
    held.record
        .operations
        .last()
        .is_some_and(crate::publish::awaits_approval)
}

/// The state commit that carries the land request of the last operation of `held`.
fn request_of(held: &HeldChain) -> Option<String> {
    held.record.operations.last()?.request_id.clone()
}

/// The [`Review`] of `waiting`: each waits since its land request (`times`), or, when that time
/// is not read, since its chain head was written.
fn review_of(waiting: &[&HeldChain], times: &HashMap<String, u64>, now: u64) -> Review {
    let oldest = waiting
        .iter()
        .map(|&held| {
            let since = request_of(held)
                .and_then(|request| times.get(&request).copied())
                .unwrap_or(held.committed);
            (since, held.id.clone())
        })
        .min();
    Review {
        waiting: u64::try_from(waiting.len()).unwrap_or(u64::MAX),
        age_s: oldest.as_ref().map(|(since, _)| now.saturating_sub(*since)),
        oldest: oldest.map(|(_, change)| change),
    }
}

/// `queue_wait_s` of [`flow`]: the `queue_wait_s` each published terminal record in
/// `published` carries ([`crate::timing`]), the one home of an operation's queue wait.
fn queue_wait(published: &[Value]) -> Value {
    let mut waits: Vec<u64> = published
        .iter()
        .filter_map(|record| record["queue_wait_s"].as_u64())
        .collect();
    spread(&mut waits, "landed")
}

/// G759: the window `recent` reads, in seconds: the last six hours, so a busy morning reads as
/// that morning, not as the week.
pub const RECENT_S: u64 = 6 * 3600;

/// G759 (owner, 2026-11-16: "make sure we are doing all the right measurements to measure the
/// velocity, throughput, each wait time"): `recent` of [`flow`], the landings of the last
/// [`RECENT_S`], from their published terminal records ([`crate::timing`]): how many and how many
/// an hour; the spread of their time from request to main (`total_s`), of the wait for a first
/// claim (`queue_wait_s`), of the time between first and last claim, where work was done again
/// (`rework_s`), and of the time from the last claim to main (`final_s`); each part's share of
/// the summed time, in whole percent; and the rework by cause. Null when none landed; a record
/// written before G759 counts in `landed` and `total_s` only.
///
/// G1221: `unused_checks`, the check time of these landings no landing used ([`unused_checks`]).
///
/// G786c (owner, 2026-11-18: the estimate's accuracy is visible, so it improves): `estimates`,
/// how well the estimate of when a change is on main ([`crate::eta`]) held for these landings,
/// replayed from the landings before each ([`crate::eta::held`]).
fn lately(published: &[Value], now: u64) -> Value {
    let since = now.saturating_sub(RECENT_S);
    let records: Vec<&Value> = published
        .iter()
        .filter(|record| {
            record["published_at"]
                .as_u64()
                .is_some_and(|at| at >= since)
        })
        .collect();
    if records.is_empty() {
        return Value::Null;
    }
    let field = |key: &str| -> Vec<u64> {
        records
            .iter()
            .filter_map(|record| record[key].as_u64())
            .collect()
    };
    let (mut total, mut wait, mut redo, mut last) = (
        field("total_s"),
        field("queue_wait_s"),
        field("rework_s"),
        field("final_s"),
    );
    // Shares over the landings that carry all three parts, so the parts sum to their total.
    let whole: Vec<(u64, u64, u64)> = records
        .iter()
        .filter_map(|record| {
            Some((
                record["queue_wait_s"].as_u64()?,
                record["rework_s"].as_u64()?,
                record["final_s"].as_u64()?,
            ))
        })
        .collect();
    let parts = whole.iter().fold((0u64, 0u64, 0u64), |acc, part| {
        (acc.0 + part.0, acc.1 + part.1, acc.2 + part.2)
    });
    let all = parts.0 + parts.1 + parts.2;
    let share = |part: u64| (all > 0).then(|| (part * 100 + all / 2) / all);
    let cause = |key: &str| -> u64 {
        records
            .iter()
            .filter_map(|record| record["rework"][key].as_u64())
            .sum()
    };
    let landed = records.len() as u64;
    // The replay reads the window before each landing, and the line before that.
    let reach = since.saturating_sub(2 * crate::eta::WINDOW_S);
    let replayed: Vec<Value> = published
        .iter()
        .filter(|record| {
            record["published_at"]
                .as_u64()
                .is_some_and(|at| at >= reach)
        })
        .cloned()
        .collect();
    json!({
        "window_s": RECENT_S,
        "estimates": crate::eta::held(&replayed, since),
        "landed": landed,
        "per_hour": (landed * 3600 + RECENT_S / 2) / RECENT_S,
        "total_s": spread(&mut total, "landed"),
        "queue_wait_s": spread(&mut wait, "landed"),
        "rework_s": spread(&mut redo, "landed"),
        "final_s": spread(&mut last, "landed"),
        "share_pct": {
            "queue_wait": share(parts.0),
            "rework": share(parts.1),
            "final": share(parts.2),
            "landed": whole.len(),
        },
        "rework": {
            "main_moved": cause("main_moved"),
            "member_left": cause("member_left"),
            "other": cause("other"),
            "yields": cause("yields"),
            "policy_changed": cause("policy_changed"),
        },
        "unused_checks": unused_checks(&records),
    })
}

/// G1221 (owner, 2026-12-17: is bay measuring what a fleet of a hundred agents needs to see what
/// to improve; a check no landing used is capacity the line lost): `unused_checks` of
/// [`lately`], read from the terminal records in `records` ([`crate::timing`]): the check
/// seconds they name (`check_s`: each attempt's and each other check's, G1032), the part no
/// landing used (`unused_s`: each attempt before the last, whose candidate landed, and each
/// other check), that part's share of `check_s` in whole percent, and the part by kind:
/// `redone` (an attempt checked again), `stopped` (a check main's move stopped), `batch` (a
/// batch round that did not land) and `other`. A record with an attempt whose time is unknown
/// counts in none; `landed` counts the records read. Wall seconds: the CPU of a check no
/// landing used is not recorded. G1242: the last attempts of a batch's members are one check,
/// counted once.
fn unused_checks(records: &[&Value]) -> Value {
    let (mut all, mut read) = (0u64, 0u64);
    let (mut redone, mut stopped, mut batch, mut other) = (0u64, 0u64, 0u64, 0u64);
    let mut batches = BTreeSet::new();
    for record in records {
        let Some(attempts) = record["checks"].as_array().and_then(|rows| {
            rows.iter()
                .map(|row| row["seconds"].as_u64())
                .collect::<Option<Vec<u64>>>()
        }) else {
            continue;
        };
        read += 1;
        if let Some((last, earlier)) = attempts.split_last() {
            let earlier: u64 = earlier.iter().sum();
            redone += earlier;
            all += earlier;
            if record["batch"]["id"]
                .as_str()
                .is_none_or(|id| batches.insert(id))
            {
                all += last;
            }
        }
        for row in record["other_checks"].as_array().into_iter().flatten() {
            let seconds = row["seconds"].as_u64().unwrap_or(0);
            all += seconds;
            match row["kind"].as_str() {
                Some("stopped") => stopped += seconds,
                Some("batch") => batch += seconds,
                _ => other += seconds,
            }
        }
    }
    let unused = redone + stopped + batch + other;
    json!({
        "landed": read,
        "check_s": all,
        "unused_s": unused,
        "unused_pct": (all > 0).then(|| (unused * 100 + all / 2) / all),
        "by_kind": {"redone": redone, "stopped": stopped, "batch": batch, "other": other},
    })
}

/// G1219: the most rows `configurations` of [`flow`] holds.
const CONFIGURATIONS: usize = 8;

/// G1219 (owner, 2026-12-17: the figures of a pipeline vary with how it is configured):
/// `configurations` of [`flow`], the landings in `published` split by the configuration their
/// terminal records name (`configuration` of [`crate::timing`]: the bay version and the
/// policy's revision and manifest digest), so the effect of a change of configuration is read,
/// not worked out by hand. One row for each, the newest last landing first, at most
/// [`CONFIGURATIONS`]: the configuration; its first and last landing (`from_at`, `to_at`);
/// how many landed, and how many an hour over that span (null under a minute); the spread of
/// `total_s`, `queue_wait_s` and `rework_s`; and its `unused_checks` ([`unused_checks`]).
/// Records written before G1219 share a row whose configuration is null.
fn by_configuration(published: &[Value]) -> Value {
    let mut groups: Vec<(Value, Vec<&Value>)> = Vec::new();
    for record in published {
        let key = record.get("configuration").cloned().unwrap_or(Value::Null);
        match groups.iter_mut().find(|(seen, _)| *seen == key) {
            Some((_, records)) => records.push(record),
            None => groups.push((key, vec![record])),
        }
    }
    let at = |record: &&Value| record["published_at"].as_u64().unwrap_or(0);
    let mut rows: Vec<(u64, Value)> = groups
        .into_iter()
        .map(|(configuration, records)| {
            let from = records.iter().map(at).min().unwrap_or(0);
            let to = records.iter().map(at).max().unwrap_or(0);
            let field = |key: &str| -> Vec<u64> {
                records
                    .iter()
                    .filter_map(|record| record[key].as_u64())
                    .collect()
            };
            let (mut total, mut wait, mut redo) =
                (field("total_s"), field("queue_wait_s"), field("rework_s"));
            let landed = records.len() as u64;
            let span = to - from;
            let row = json!({
                "configuration": configuration,
                "from_at": from,
                "to_at": to,
                "landed": landed,
                "per_hour": (span >= 60).then(|| (landed * 3600 + span / 2) / span),
                "total_s": spread(&mut total, "landed"),
                "queue_wait_s": spread(&mut wait, "landed"),
                "rework_s": spread(&mut redo, "landed"),
                "unused_checks": unused_checks(&records),
            });
            (to, row)
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.0));
    Value::Array(
        rows.into_iter()
            .take(CONFIGURATIONS)
            .map(|(_, row)| row)
            .collect(),
    )
}

/// `check_time_s` of [`flow`]: the `seconds` of each attempt row (`checks[]`) the published
/// terminal records in `published` carry ([`crate::timing`]), one check run each. An attempt an
/// unchecked policy judged ran nothing, so it is no run (G329). G1242: the rows of a batch's
/// members name one run, its batch's, so a batch counts once.
fn check_time(published: &[Value]) -> Value {
    let mut batches = BTreeSet::new();
    let mut runs: Vec<u64> = published
        .iter()
        .filter_map(|record| record["checks"].as_array())
        .flatten()
        .filter(|row| row["verdict"] != crate::publish::UNCHECKED)
        .filter_map(|row| Some((row["batch"].as_str(), row["seconds"].as_u64()?)))
        .filter(|(batch, _)| batch.is_none_or(|batch| batches.insert(batch)))
        .map(|(_, seconds)| seconds)
        .collect();
    spread(&mut runs, "runs")
}

/// S5 (plan row S5, "CPU per landing"): `cpu_s` of [`flow`], `{p50, p90, landed, sum}` in whole
/// seconds: the CPU of each landing's checks, the summed `cpu_s` of the check records at its last
/// attempt (`runs[]`, [`crate::timing`]; none there is a landing whose checks all reused a
/// result: no CPU). A landing with a record that carries no `cpu_s` (written off Linux or by an
/// older bay) is left out rather than read low. A post check runs after its landing, so it is not
/// counted. Null when no landing qualifies. G1242: a batch's checks served each of its members,
/// so each member's share is its batch's CPU over its size; a member whose record names no run
/// (written before 0.7.143) is left out, never read as a landing that used no CPU. G1294: what
/// a check says it used on other machines (`remote_cpu_s`) counts with what bay measured here.
fn cpu_per_landing(published: &[Value]) -> Value {
    let mut landings: Vec<u64> = published
        .iter()
        .filter_map(|record| {
            let runs = record["checks"].as_array()?.last()?["runs"].as_array()?;
            let size = record["batch"]["size"].as_u64();
            if size.is_some() && runs.is_empty() {
                return None;
            }
            let cpu = runs
                .iter()
                .map(|run| {
                    Some(run["cpu_s"].as_f64()? + run["remote_cpu_s"].as_f64().unwrap_or(0.0))
                })
                .sum::<Option<f64>>()?;
            let members = u32::try_from(size.unwrap_or(1).max(1)).unwrap_or(u32::MAX);
            Some(cpu / f64::from(members))
        })
        .map(whole_seconds)
        .collect();
    spread(&mut landings, "landed")
}

/// S5: `cpu` seconds, never negative, rounded to whole seconds.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole_seconds(cpu: f64) -> u64 {
    cpu.max(0.0).round() as u64
}

/// S5 (plan row S5, the tier "check records carried by stamp"): `carried` of [`flow`],
/// `{runs, carried}`: of the check records at the last attempt of each landing (`runs[]`) that
/// say whether they were carried, how many there are and how many were carried from another
/// candidate rather than run ([`crate::throughput::carried`]). Null when there are none.
fn carried_runs(published: &[Value]) -> Value {
    let runs: Vec<&Value> = crate::timing::last_runs(published)
        .into_iter()
        .filter(|run| run["carried"].is_boolean())
        .collect();
    if runs.is_empty() {
        return Value::Null;
    }
    let carried = runs.iter().filter(|run| run["carried"] == true).count();
    json!({"runs": runs.len(), "carried": carried})
}

/// S5 (plan row S5, the tier "test units"): `units` of [`flow`], `{total, reused}`: of the
/// check records at the last attempt of each landing (`runs[]`) that say how many units they
/// hold, how many units there are and how many of them were reused from an earlier record
/// rather than run (`reuse = "units"`, [`crate::evidence::REUSED`]). Null when there are none.
fn reused_units(published: &[Value]) -> Value {
    let runs: Vec<&Value> = crate::timing::last_runs(published)
        .into_iter()
        .filter(|run| run["units"].is_u64())
        .collect();
    if runs.is_empty() {
        return Value::Null;
    }
    let total: u64 = runs.iter().filter_map(|run| run["units"].as_u64()).sum();
    let reused: u64 = runs
        .iter()
        .filter_map(|run| run["units_reused"].as_u64())
        .sum();
    json!({"total": total, "reused": reused})
}

/// `{p50, p90, sum, <count>}` of `values` in seconds, sorted here, `count` naming how many they
/// are; null when there are none. G1218: the sum makes the spread an OpenTelemetry Summary
/// ([`crate::otlp`]), whose mean a reader takes as `sum / count`.
fn spread(values: &mut [u64], count: &str) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    values.sort_unstable();
    let mut out = json!({
        "p50": percentile(values, 50),
        "p90": percentile(values, 90),
        "sum": values.iter().sum::<u64>(),
    });
    out[count] = json!(values.len());
    out
}

/// The `percent`th percentile of `sorted` (ascending, not empty), by nearest rank.
pub(crate) fn percentile(sorted: &[u64], percent: usize) -> u64 {
    let rank = (sorted.len() * percent).div_ceil(100).max(1);
    sorted[rank.min(sorted.len()) - 1]
}

/// The committer time of each of `commits` this repository holds, in Unix seconds, read by one
/// `git cat-file --batch`; a commit it does not hold is left out. No git call when `commits` is
/// empty.
///
/// # Errors
///
/// A git fault reading the batch.
pub fn commit_times(git: &Git, commits: &[String]) -> Result<HashMap<String, u64>, String> {
    let mut names: Vec<String> = commits.to_vec();
    names.sort();
    names.dedup();
    let texts = git.objects(&names).map_err(|error| error.message())?;
    Ok(names
        .into_iter()
        .zip(texts)
        .filter_map(|(name, text)| {
            let text = String::from_utf8(text?).ok()?;
            Some((name, committer_time(&text)?))
        })
        .collect())
}

/// The committer time of a commit object's text: the next to last word of its `committer`
/// header line (`committer <name> <<email>> <time> <zone>`).
pub(crate) fn committer_time(text: &str) -> Option<u64> {
    text.lines()
        .take_while(|line| !line.is_empty())
        .find_map(|line| line.strip_prefix("committer "))
        .and_then(|line| line.split_whitespace().rev().nth(1))
        .and_then(|time| time.parse().ok())
}

/// When each change of `chains` started: the earliest committer time on its chain head's
/// first-parent line above its first base (`base_first`), read by one first-parent walk of
/// every head at once, the bases excluded. A change whose line cannot be read is left out, and
/// a walk git refuses (an object missing here) leaves every one out: [`flow`] then times them
/// from their chain head.
pub(crate) fn started(git: &Git, chains: &[&HeldChain]) -> HashMap<String, u64> {
    if chains.is_empty() {
        return HashMap::new();
    }
    let mut input = String::new();
    for held in chains {
        input.push_str(&held.head);
        input.push('\n');
    }
    input.push_str("--not\n");
    for held in chains {
        input.push_str(&held.record.base_first);
        input.push('\n');
    }
    // G624: `rev-list --timestamp --parents` reads the time and parents from the commit-graph;
    // `log --format` read every commit object of the walk, about four times the CPU (37,687
    // commits on a fleet's store, 2026-11-01: 0.44 s against 0.10 s).
    let Ok(out) = git.run_with(
        &[
            "rev-list",
            "--first-parent",
            "--timestamp",
            "--parents",
            "--stdin",
        ],
        &[],
        Some(input.as_bytes()),
    ) else {
        return HashMap::new();
    };
    // Each commit the walk saw: its time and its first parent.
    let line: HashMap<&str, (u64, Option<&str>)> = out
        .lines()
        .filter_map(|entry| {
            let mut words = entry.split_whitespace();
            let time = words.next()?.parse().ok()?;
            let commit = words.next()?;
            Some((commit, (time, words.next())))
        })
        .collect();
    chains
        .iter()
        .filter_map(|held| {
            let mut at = Some(held.head.as_str());
            let mut earliest = None;
            // Each commit at most once, so a line that loops (it cannot) still ends.
            for _ in 0..=line.len() {
                let Some((time, parent)) = at.and_then(|commit| line.get(commit)) else {
                    break;
                };
                earliest = Some(earliest.map_or(*time, |seen: u64| seen.min(*time)));
                at = *parent;
            }
            earliest.map(|time| (held.id.clone(), time))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{committer_time, percentile, served_together, serving};
    use serde_json::{Value, json};

    #[test]
    fn a_percentile_is_by_nearest_rank() {
        assert_eq!(percentile(&[7], 50), 7);
        assert_eq!(percentile(&[7], 90), 7);
        assert_eq!(percentile(&[1, 2, 3, 4], 50), 2);
        assert_eq!(percentile(&[1, 2, 3, 4], 90), 4);
        let ten: Vec<u64> = (1..=10).collect();
        assert_eq!(percentile(&ten, 50), 5);
        assert_eq!(percentile(&ten, 90), 9);
    }

    #[test]
    fn the_committer_time_is_read_from_the_header() {
        let text = "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor bay <bay@bay.invalid> 100 +0000\ncommitter bay <bay@bay.invalid> 1700000000 +0100\n\ncommitter 5 +0000\n";
        assert_eq!(committer_time(text), Some(1_700_000_000));
        assert_eq!(committer_time("tree x\n\nbody\n"), None);
    }

    fn row(declared: &[&str], stale: Option<bool>) -> Value {
        json!({"readable": true, "stale": stale, "holding": null,
            "environments": {"source": "config", "declared": declared}})
    }

    #[test]
    fn a_copy_too_old_to_judge_counts_no_runner_and_says_unknown() {
        let both = ["env-a".to_owned(), "env-b".to_owned()];
        // GIVEN a fresh copy: one live runner for each environment, none for both
        let fresh = [row(&["env-a"], Some(false)), row(&["env-b"], Some(false))];
        // THEN each is served once and none serves both
        assert_eq!(serving(&fresh, "env-a"), Some((1, 0)));
        assert_eq!(served_together(&fresh, &both), Some(false));
        // AND a live runner for both serves them together
        let with_both = [fresh[0].clone(), row(&["env-a", "env-b"], Some(false))];
        assert_eq!(served_together(&with_both, &both), Some(true));
        // AND a runner known stale serves nothing
        let dead = [row(&["env-a", "env-b"], Some(true))];
        assert_eq!(served_together(&dead, &both), Some(false));
        assert_eq!(serving(&dead, "env-a"), Some((0, 0)));
        // WHEN the copy is too old to judge (its rows read `stale: null`)
        let old = [row(&["env-a", "env-b"], None), row(&["env-a"], None)];
        // THEN neither the count nor the togetherness is read as none
        assert_eq!(serving(&old, "env-a"), None);
        assert_eq!(served_together(&old, &both), None);
    }
    /// G1221: the check time no landing used is each attempt before the last and each other
    /// check, by kind; a record with an attempt of unknown time counts in none.
    #[test]
    fn the_check_time_no_landing_used_is_counted_by_kind() {
        // GIVEN a landing checked twice, with a check main's move stopped and a batch round
        let redone = json!({"checks": [{"seconds": 60}, {"seconds": 30}],
            "other_checks": [{"kind": "stopped", "seconds": 20}, {"kind": "batch", "seconds": 10}]});
        // AND a landing checked once, and one whose first attempt's time is unknown
        let once = json!({"checks": [{"seconds": 40}]});
        let unknown = json!({"checks": [{"seconds": null}, {"seconds": 5}]});
        // WHEN the time no landing used is read
        let unused = super::unused_checks(&[&redone, &once, &unknown]);
        // THEN the earlier attempt and the other checks are unused, by kind
        assert_eq!(unused["landed"], 2, "{unused}");
        assert_eq!(unused["check_s"], 160, "{unused}");
        assert_eq!(unused["unused_s"], 90, "{unused}");
        assert_eq!(unused["unused_pct"], 56, "{unused}");
        assert_eq!(unused["by_kind"]["redone"], 60, "{unused}");
        assert_eq!(unused["by_kind"]["stopped"], 20, "{unused}");
        assert_eq!(unused["by_kind"]["batch"], 10, "{unused}");
        assert_eq!(unused["by_kind"]["other"], 0, "{unused}");
        // AND with no check time there is no share
        assert_eq!(super::unused_checks(&[])["unused_pct"], Value::Null);
    }
    /// G1242: the members of a batch share its checks: each takes its share of the batch's CPU,
    /// its last attempt counts once in the check time no landing used, and a member whose
    /// record names no run is left out of the CPU, never read as none.
    #[test]
    fn a_batchs_checks_count_once_and_its_cpu_is_shared() {
        let member = |id: &str, size: u64, cpu: &[f64]| {
            let runs: Vec<Value> = cpu.iter().map(|cpu| json!({"cpu_s": cpu})).collect();
            json!({"batch": {"id": id, "size": size},
                "checks": [{"seconds": 30, "batch": id, "runs": runs}]})
        };
        // GIVEN a batch of two whose checks used 10 s of CPU, a landing alone that used 4 s, 3 of
        // them on another machine,
        // and a member of an older batch whose record names no run
        let published = [
            member("x", 2, &[6.0, 4.0]),
            member("x", 2, &[6.0, 4.0]),
            json!({"checks": [{"seconds": 20, "runs": [{"cpu_s": 1.0, "remote_cpu_s": 3.0}]}]}),
            member("old", 3, &[]),
        ];
        // WHEN the CPU of each landing is read
        let cpu = super::cpu_per_landing(&published);
        // THEN each member takes half the batch's, the older member is left out
        assert_eq!(cpu["landed"], 3, "{cpu}");
        assert_eq!(cpu["sum"], 14, "{cpu}");
        assert_eq!(cpu["p90"], 5, "{cpu}");
        // AND the batch's check counts once in the check time and the time no landing used
        let check_time = super::check_time(&published);
        assert_eq!(check_time["runs"], 3, "{check_time}");
        let refs: Vec<&Value> = published.iter().collect();
        assert_eq!(super::unused_checks(&refs)["check_s"], 80);
        // AND its runs count once
        assert_eq!(crate::timing::last_runs(&published).len(), 3);
    }
    /// G1219: landings are split by the configuration their records name, newest first, and a
    /// record that names none counts in a row of its own.
    #[test]
    fn landings_are_split_by_their_configuration() {
        let one = json!({"bay": "1", "policy_revision": 5, "manifest_digest": "a"});
        let two = json!({"bay": "2", "policy_revision": 5, "manifest_digest": "a"});
        let landing = |configuration: &Value, at: u64, total: u64| json!({"configuration": configuration, "published_at": at, "total_s": total});
        // GIVEN two landings under one configuration an hour apart, one under another, and an
        // old record that names none
        let published = [
            landing(&one, 1_000, 100),
            json!({"published_at": 10, "total_s": 9}),
            landing(&two, 5_000, 50),
            landing(&one, 4_600, 300),
        ];
        // WHEN they are split
        let rows = super::by_configuration(&published);
        // THEN each configuration has its row, the newest last landing first
        assert_eq!(rows.as_array().map(Vec::len), Some(3), "{rows}");
        assert_eq!(rows[0]["configuration"], two, "{rows}");
        assert_eq!(rows[0]["landed"], 1, "{rows}");
        assert_eq!(rows[0]["per_hour"], Value::Null, "{rows}");
        assert_eq!(rows[1]["configuration"], one, "{rows}");
        assert_eq!(rows[1]["landed"], 2, "{rows}");
        assert_eq!(rows[1]["from_at"], 1_000, "{rows}");
        assert_eq!(rows[1]["to_at"], 4_600, "{rows}");
        assert_eq!(rows[1]["per_hour"], 2, "{rows}");
        assert_eq!(rows[1]["total_s"]["p90"], 300, "{rows}");
        assert_eq!(rows[2]["configuration"], Value::Null, "{rows}");
    }
}
