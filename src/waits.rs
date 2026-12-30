//! `bay status --waits` (G1290): what the changes merged in the last [`DAYS`] days waited for,
//! from their first land request until each place ran them, one row a wait, the longest total
//! first. A team that wants to be faster reads its first row: it names what costs the most time
//! now, so the next fix goes there, and the same read after the fix says whether it helped.
//!
//! The waits before main are read from each landing's published terminal record
//! ([`crate::timing`]), never timed again:
//!
//! - `refused`: from the first land request to the last one, when a refusal was answered;
//! - `in_line`: until a runner first took it (`queue_wait_s`);
//! - `redone`: work done again, from the first claim to the last (`rework_s`);
//! - `check`: the last attempt's checks, or, in a batch, its batch's, as far as they ran since
//!   its last claim;
//! - `to_main`: the rest of the time from the last claim to main (`final_s` less `check`).
//!
//! `to_running` is one row for each place that says what it runs. Deployment stays outside bay:
//! the tool that deploys writes a `running` record about the commit of main the
//! place now runs, or needs nothing from (`bay evidence record --kind running --verdict pass
//! --commit <commit> --environment <place>`), and one record covers every landing at or before
//! that commit. So a tool whose place needs nothing from a landing records it only when no
//! earlier landing still waits there. Records count as every reader counts them
//! ([`crate::evidence::counted`]).
//!
//! - The newest record says what the place runs. A landing it does not cover still waits, also one
//!   the place ran before it went back: its time so far is in the total, so a deploy that never
//!   ends is not hidden.
//! - The records of the last [`PLACE_DAYS`] days are read. A place's first one starts its measure:
//!   how long the landings it covers waited is not known, so they are left out.
//! - A place that installs a part of the repository says which: `"paths"` in the `--body` of its
//!   records, globs read as `when_paths` reads them. The newest `pass` decides (G1295). A landing
//!   that changed none of them never waits there; the row counts it under `elsewhere`. With no
//!   `paths`, the place waits for every landing.
//! - A place whose landings may wait longer than a day by plan says so: `"within_s"` in the
//!   `--body`, in seconds (G1326). Past it `bay status --stuck` names the place ([`behind`]).
//! - A record's `waits`, a list of `{"why", "seconds"}` the tool may add with `--body`, are summed
//!   by reason: they are the time of one deploy, never of each landing it carried.
//! - A record with the verdict `unknown` and a `--why` says the place does not run the commit yet
//!   and what holds it. The row's `held` names the newest one while no `pass` came after it.
//!
//! `before_submit` stands outside the ranking: the time from a change's start to its first land
//! request holds the work itself. G1300 splits it ([`crate::pause`]): `session` is what the
//! sessions that submitted did in that time, for the changes whose session left a record, and
//! `paused` what the actors said their changes waited for, by kind, the longest first.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde_json::{Value, json};

use crate::change::{ChangeRecord, HeldChain};
use crate::evidence::{self, EvidenceRecord, Verdict};
use crate::git::Git;
use crate::pause::Spent;
use crate::registry::Registry;
use crate::repo::Repo;
use crate::result::BayResult;

/// The window, in days: the week `detail.flow` of `bay status` reads.
pub const DAYS: u64 = 7;
/// How far back a place's records are read: a place nothing ran at for longer has no row.
pub const PLACE_DAYS: u64 = 30;
/// How many changes a row names: a few landings often hold most of a wait.
const LONGEST: usize = 3;
/// One day, in seconds.
const DAY_S: u64 = 86_400;
/// The field of a `running` record that names what its place installs, as globs.
pub const PATHS: &str = "paths";
/// The field of a `running` record that says how long a landing may wait for its place, in
/// seconds; [`DAY_S`] for a place that says nothing.
pub const WITHIN: &str = "within_s";

/// The paths each commit changed.
type Changed = HashMap<String, Vec<String>>;

/// One landing of the window: its change, its commit on main and when it got there.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Landing {
    change: String,
    commit: String,
    at: u64,
}

/// One `running` record: the place, the commit it runs, when, what the tool waited for, and, when
/// the place does not run it yet, what holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Ran {
    place: String,
    commit: String,
    at: u64,
    waits: Vec<(String, u64)>,
    held: Option<String>,
    /// The globs of what the place installs; `None` for a place that installs everything.
    paths: Option<Vec<String>>,
    /// How long a landing may wait there, in seconds, when the place says it.
    within_s: Option<u64>,
}

/// A place that some landing has waited for longer than it may.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Behind {
    pub place: String,
    /// The commit it runs.
    pub running: String,
    /// How many landings wait there.
    pub waiting: usize,
    /// How long the oldest of them has waited, in seconds.
    pub age_s: u64,
    /// What its deploy tool says holds it, when it said so since.
    pub held: Option<String>,
}

/// How long one landing waited, and when that ended; for one that still waits, now.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Time {
    seconds: u64,
    change: String,
    until: u64,
}

/// One wait: the time of each landing it is over for, and the time so far of each it is not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Wait {
    done: Vec<Time>,
    open: Vec<Time>,
    /// How many landings of the window changed nothing the place installs.
    elsewhere: usize,
}

impl Wait {
    fn total(&self) -> u64 {
        self.each().map(|time| time.seconds).sum()
    }

    /// The time of every landing, over or not, with its change.
    fn each(&self) -> impl Iterator<Item = &Time> {
        self.done.iter().chain(&self.open)
    }

    /// Its row, with `all` the total of every ranked wait and `day` the start of the last day.
    fn row(&self, name: &str, all: u64, day: u64) -> Value {
        let mut each: Vec<&Time> = self.each().filter(|time| time.seconds > 0).collect();
        each.sort_unstable_by(|a, b| b.cmp(a));
        let longest: Vec<Value> = each
            .iter()
            .take(LONGEST)
            .map(|time| json!({"change": time.change, "waited_s": time.seconds}))
            .collect();
        let mut times: Vec<u64> = self.each().map(|time| time.seconds).collect();
        times.sort_unstable();
        let total = self.total();
        let oldest = self.open.iter().max();
        json!({
            "wait": name,
            "total_s": total,
            "last_day_s": self
                .each()
                .filter(|time| time.until >= day)
                .map(|time| time.seconds)
                .sum::<u64>(),
            "share_pct": (all > 0).then(|| (total * 100 + all / 2) / all),
            "merged": times.len(),
            "p50_s": (!times.is_empty()).then(|| crate::flow::percentile(&times, 50)),
            "p90_s": (!times.is_empty()).then(|| crate::flow::percentile(&times, 90)),
            "longest": longest,
            "waiting": self.open.len(),
            "oldest": oldest.map(|time| json!({"change": time.change, "age_s": time.seconds})),
        })
    }
}

#[must_use]
pub fn waits(dir: &Path) -> BayResult {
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
    repo.fetch_evidence(&crate::signing::Keys::load(git));
    crate::log::fetch(&repo);
    let now = crate::live::unix_now();
    let since = now.saturating_sub(DAYS * DAY_S);
    let published = crate::log::published_since(git, since)?;
    let (chains, _) = crate::overlap::read_chains(&repo)?;
    let (before, refused) = around_requests(git, &chains, &published)?;

    let mut rows: Vec<(String, Option<String>, Wait)> = before_main(&published);
    rows.push(("refused".to_owned(), None, refused));
    let landings = landings(&published);
    let (places, ran) = places(git, &trunk, &landings, now)?;
    rows.extend(
        places
            .into_iter()
            .map(|(place, wait)| ("to_running".to_owned(), Some(place), wait)),
    );
    let mut result = BayResult::ok(json!({
        "trunk": trunk,
        "days": DAYS,
        "since": crate::clock::rfc3339_of(since),
        "merged": landings.len(),
        "waits": ranked(rows, &ran, now),
        "before_submit": before_submit(&before),
    }));
    result.freshness = repo.freshness();
    Ok(result)
}

/// The `to_running` wait of each place over `landings`, and the records it was read from.
fn places(
    git: &Git,
    trunk: &str,
    landings: &[Landing],
    now: u64,
) -> Result<(BTreeMap<String, Wait>, Vec<Ran>), String> {
    let ran = ran_since(git, now.saturating_sub(PLACE_DAYS * DAY_S))?;
    let order = line(git, trunk)?;
    let changed = changed_by(git, trunk, landings, &ran, &order)?;
    let places = to_running(landings, &ran, (&order, &changed), now);
    Ok((places, ran))
}

/// G1326 (a request, 2026-12-26: one machine ran a commit of two days before, and nobody was
/// told; the read that shows it, `--waits`, is only read by someone who asks): the places some
/// landing of the last [`PLACE_DAYS`] days has waited for longer than it may.
///
/// # Errors
///
/// A git fault.
pub fn behind(repo: &Repo, trunk: &str) -> Result<Vec<Behind>, String> {
    let git = &repo.git;
    crate::log::fetch(repo);
    let now = crate::live::unix_now();
    let published = crate::log::published_since(git, now.saturating_sub(PLACE_DAYS * DAY_S))?;
    let (places, ran) = places(git, trunk, &landings(&published), now)?;
    Ok(late(&places, &ran))
}

/// The places of `places` whose oldest open wait is longer than the place says it may be.
fn late(places: &BTreeMap<String, Wait>, ran: &[Ran]) -> Vec<Behind> {
    places
        .iter()
        .filter_map(|(place, wait)| {
            let runs = runs_at(ran, place)?;
            let age_s = wait.open.iter().max()?.seconds;
            (age_s > runs.within_s.unwrap_or(DAY_S)).then(|| Behind {
                place: place.clone(),
                running: runs.commit.clone(),
                waiting: wait.open.len(),
                age_s,
                held: held_at(ran, place).and_then(|ran| ran.held.clone()),
            })
        })
        .collect()
}

/// The rows of `waits`, the longest total first; a wait nothing met is left out.
fn ranked(waits: Vec<(String, Option<String>, Wait)>, ran: &[Ran], now: u64) -> Vec<Value> {
    let all: u64 = waits.iter().map(|(_, _, wait)| wait.total()).sum();
    let mut waits: Vec<_> = waits
        .into_iter()
        .filter(|(_, place, wait)| wait.total() > 0 || place.is_some())
        .collect();
    waits.sort_by_key(|(name, place, wait)| (Reverse(wait.total()), name.clone(), place.clone()));
    waits
        .iter()
        .map(|(name, place, wait)| {
            let mut row = wait.row(name, all, now.saturating_sub(DAY_S));
            if let Some(place) = place {
                let runs = runs_at(ran, place);
                let held = held_at(ran, place);
                row["place"] = json!(place);
                row["elsewhere"] = json!(wait.elsewhere);
                row["running"] = json!(runs.map(|ran| {
                    json!({"commit": ran.commit, "at": crate::clock::rfc3339_of(ran.at)})
                }));
                row["held"] = json!(held.map(|ran| {
                    json!({
                        "commit": ran.commit,
                        "why": ran.held,
                        "said_at": crate::clock::rfc3339_of(ran.at),
                    })
                }));
                row["reasons"] = json!(reasons(
                    ran,
                    place,
                    now.saturating_sub(DAYS * DAY_S),
                    now.saturating_sub(DAY_S)
                ));
            }
            row
        })
        .collect()
}

/// The newest record that says what `place` runs.
fn runs_at<'a>(ran: &'a [Ran], place: &str) -> Option<&'a Ran> {
    ran.iter()
        .filter(|ran| ran.place == place && ran.held.is_none())
        .max_by_key(|ran| ran.at)
}

/// The newest record that says what holds `place`, while it ran nothing after it.
fn held_at<'a>(ran: &'a [Ran], place: &str) -> Option<&'a Ran> {
    let runs = runs_at(ran, place);
    ran.iter()
        .filter(|ran| ran.place == place)
        .filter(|ran| runs.is_none_or(|runs| ran.at > runs.at))
        .max_by_key(|ran| ran.at)
}

/// What the deploys to `place` since `since` said they waited for, summed by reason, the longest
/// first, each with its part since `day`: a cause mended this week shows 0 there.
fn reasons(ran: &[Ran], place: &str, since: u64, day: u64) -> Vec<Value> {
    let mut sums: BTreeMap<&str, (u64, u64, u64)> = BTreeMap::new();
    for (at, (why, seconds)) in ran
        .iter()
        .filter(|ran| ran.place == place && ran.at >= since)
        .flat_map(|ran| ran.waits.iter().map(move |wait| (ran.at, wait)))
    {
        let sum = sums.entry(why).or_default();
        sum.0 += seconds;
        sum.1 += 1;
        if at >= day {
            sum.2 += seconds;
        }
    }
    let mut sums: Vec<_> = sums.into_iter().collect();
    sums.sort_by_key(|(why, (total, ..))| (Reverse(*total), *why));
    sums.into_iter()
        .map(|(why, (total, times, last_day))| {
            json!({"why": why, "total_s": total, "last_day_s": last_day, "times": times})
        })
        .collect()
}

/// The waits a published terminal record names: in line, work done again, the last check, and
/// the rest of the way to main.
fn before_main(published: &[Value]) -> Vec<(String, Option<String>, Wait)> {
    let (mut line, mut redone, mut check, mut to_main) = (
        Wait::default(),
        Wait::default(),
        Wait::default(),
        Wait::default(),
    );
    for record in published {
        let change = record["change"].as_str().unwrap_or_default();
        let until = record["published_at"].as_u64().unwrap_or(0);
        let of = |seconds: u64| Time {
            seconds,
            change: change.to_owned(),
            until,
        };
        line.done.extend(record["queue_wait_s"].as_u64().map(of));
        redone.done.extend(record["rework_s"].as_u64().map(of));
        let Some(last) = record["final_s"].as_u64() else {
            continue;
        };
        let checked = record["checks"]
            .as_array()
            .and_then(|rows| rows.last()?["seconds"].as_u64())
            // A batch whose record says no time: the member that led it waited for its run from
            // its claim on.
            .unwrap_or(if record["batch"].is_object() { last } else { 0 })
            .min(last);
        check.done.push(of(checked));
        to_main.done.push(of(last - checked));
    }
    vec![
        ("in_line".to_owned(), None, line),
        ("redone".to_owned(), None, redone),
        ("check".to_owned(), None, check),
        ("to_main".to_owned(), None, to_main),
    ]
}

/// The landings `published` names, each commit once.
fn landings(published: &[Value]) -> Vec<Landing> {
    let mut seen = BTreeSet::new();
    published
        .iter()
        .filter_map(|record| {
            Some(Landing {
                change: record["change"].as_str()?.to_owned(),
                commit: record["published"].as_str()?.to_owned(),
                at: record["published_at"].as_u64()?,
            })
        })
        .filter(|landing| seen.insert(landing.commit.clone()))
        .collect()
}

/// The `to_running` wait of each place `ran` names, over `landings`, with `order` the place of
/// each commit on main's first-parent line. A landing runs at a place from the first record about
/// a commit at or after it with none about an earlier commit since. The landings a place's first
/// record covers are left out ([module doc](self)), and so is a record or a landing not on that
/// line. One that `changed` nothing the place installs is counted, and waits for nothing there.
fn to_running(
    landings: &[Landing],
    ran: &[Ran],
    (order, changed): (&HashMap<String, usize>, &Changed),
    now: u64,
) -> BTreeMap<String, Wait> {
    let mut places: BTreeMap<String, Vec<(u64, usize)>> = BTreeMap::new();
    for record in ran.iter().filter(|ran| ran.held.is_none()) {
        if let Some(&at) = order.get(&record.commit) {
            places
                .entry(record.place.clone())
                .or_default()
                .push((record.at, at));
        }
    }
    places
        .into_iter()
        .map(|(place, mut records)| {
            records.sort_unstable();
            let first = records[0].1;
            let mut wait = Wait::default();
            let installs = runs_at(ran, &place).and_then(|runs| runs.paths.as_deref());
            for landing in landings {
                let Some(&spot) = order.get(&landing.commit).filter(|spot| **spot > first) else {
                    continue;
                };
                if !installed(installs, changed.get(&landing.commit)) {
                    wait.elsewhere += 1;
                    continue;
                }
                let covering = records
                    .iter()
                    .rev()
                    .take_while(|(_, covers)| *covers >= spot);
                match covering.last() {
                    Some((at, _)) => wait.done.push(Time {
                        seconds: at.saturating_sub(landing.at),
                        change: landing.change.clone(),
                        until: *at,
                    }),
                    None => wait.open.push(Time {
                        seconds: now.saturating_sub(landing.at),
                        change: landing.change.clone(),
                        until: now,
                    }),
                }
            }
            (place, wait)
        })
        .collect()
}

/// Whether a place that installs the globs `installs` takes anything of a landing that changed
/// `paths`. It does when either is not known: a wait is never hidden by a guess.
fn installed(installs: Option<&[String]>, paths: Option<&Vec<String>>) -> bool {
    let (Some(installs), Some(paths)) = (installs, paths) else {
        return true;
    };
    paths
        .iter()
        .any(|path| crate::policy::globs_match(installs, path))
}

/// The paths each landing changed against main before it, read by one walk of main back to the
/// oldest of them; nothing is read when no place says what it installs.
fn changed_by(
    git: &Git,
    trunk: &str,
    landings: &[Landing],
    ran: &[Ran],
    order: &HashMap<String, usize>,
) -> Result<Changed, String> {
    let oldest = landings
        .iter()
        .filter_map(|landing| order.get(&landing.commit))
        .min();
    let Some(oldest) = oldest.filter(|_| ran.iter().any(|ran| ran.paths.is_some())) else {
        return Ok(Changed::new());
    };
    let log = git
        .run(&[
            "log",
            "--first-parent",
            "--diff-merges=first-parent",
            "--root",
            "--no-renames",
            "--name-only",
            "-z",
            "--format=%x01%H",
            &format!("--max-count={}", order.len() - oldest),
            trunk,
        ])
        .map_err(|error| error.message())?;
    Ok(changed_in(&log))
}

/// The commits of `log`, each `\x01<commit>` and then the paths it changed, NUL between them.
fn changed_in(log: &str) -> Changed {
    let mut changed = Changed::new();
    let mut commit = String::new();
    for part in log.split('\0').map(|part| part.trim_start_matches('\n')) {
        if let Some(next) = part.strip_prefix('\u{1}') {
            next.trim_end().clone_into(&mut commit);
            changed.entry(commit.clone()).or_default();
        } else if !part.is_empty()
            && let Some(paths) = changed.get_mut(&commit)
        {
            paths.push(part.to_owned());
        }
    }
    changed
}

/// Where each commit of main's first-parent line stands on it, the oldest at 0.
fn line(git: &Git, trunk: &str) -> Result<HashMap<String, usize>, String> {
    Ok(git
        .run(&["rev-list", "--first-parent", "--reverse", trunk])
        .map_err(|error| error.message())?
        .lines()
        .enumerate()
        .map(|(spot, commit)| (commit.to_owned(), spot))
        .collect())
}

/// The counted `running` records written at or after `since` that name a place.
fn ran_since(git: &Git, since: u64) -> Result<Vec<Ran>, String> {
    let registry = Registry::current(git)?;
    let records = evidence::running_since(git, since)?;
    Ok(evidence::counted(git, records, registry.as_ref())?
        .iter()
        .filter_map(ran_of)
        .collect())
}

/// What `record` says runs where, or is held there: a `pass`, or an `unknown` with its reason.
fn ran_of(record: &EvidenceRecord) -> Option<Ran> {
    let place = record.check.environment.as_str();
    let held = match record.verdict {
        Verdict::Pass => None,
        Verdict::Unknown => Some(record.why.clone()?),
        Verdict::ProductFailure | Verdict::InfraFailure => return None,
    };
    if place.is_empty() {
        return None;
    }
    let waits = record
        .unknown
        .get("waits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|wait| Some((wait["why"].as_str()?.to_owned(), wait["seconds"].as_u64()?)))
        .collect();
    Some(Ran {
        place: place.to_owned(),
        commit: record.subject.commit.clone(),
        at: crate::clock::unix_of(&record.at)?,
        waits,
        held,
        paths: record.unknown.get(PATHS).and_then(globs_in),
        within_s: record.unknown.get(WITHIN).and_then(Value::as_u64),
    })
}

/// The globs a `running` record names under [`PATHS`]: a list of one or more texts, none empty.
#[must_use]
pub fn globs_in(paths: &Value) -> Option<Vec<String>> {
    let globs: Vec<String> = serde_json::from_value(paths.clone()).ok()?;
    (!globs.is_empty() && globs.iter().all(|glob| !glob.trim().is_empty())).then_some(globs)
}

/// For each landing of `published` whose chain this store holds: the time from its start to its
/// first land request, and the `refused` wait, from that request to the one that landed.
fn around_requests(
    git: &Git,
    chains: &[HeldChain],
    published: &[Value],
) -> Result<(Vec<Before>, Wait), String> {
    let last: HashMap<&str, u64> = published
        .iter()
        .filter_map(|record| Some((record["change"].as_str()?, record["submitted_at"].as_u64()?)))
        .collect();
    // A chain whose first operation retention cut no longer says when it was first asked for.
    let asked: Vec<(&HeldChain, String)> = chains
        .iter()
        .filter(|held| last.contains_key(held.id.as_str()))
        .filter_map(|held| {
            let first = held.record.operations.first()?;
            first
                .op_id
                .ends_with(".1")
                .then(|| first.request_id.clone())
                .flatten()
                .map(|request| (held, request))
        })
        .collect();
    let requests: Vec<String> = asked.iter().map(|(_, request)| request.clone()).collect();
    let times = crate::flow::commit_times(git, &requests)?;
    let held: Vec<&HeldChain> = asked.iter().map(|(held, _)| *held).collect();
    let started = crate::flow::started(git, &held);
    let (mut before, mut refused) = (Vec::new(), Wait::default());
    for (held, request) in &asked {
        let Some(&first) = times.get(request) else {
            continue;
        };
        if let Some(start) = started.get(&held.id) {
            before.push(Before::of(
                &held.id,
                first.saturating_sub(*start),
                &held.record,
            ));
        }
        let until = last[held.id.as_str()];
        refused.done.push(Time {
            seconds: until.saturating_sub(first),
            change: held.id.clone(),
            until,
        });
    }
    Ok((before, refused))
}

/// One landing's time from its start to its first land request, and what is known of it.
struct Before {
    change: String,
    seconds: u64,
    spent: Option<Spent>,
    /// Each wait its actor named that is over: what for, and the seconds.
    paused: Vec<(String, u64)>,
}

impl Before {
    fn of(change: &str, seconds: u64, record: &ChangeRecord) -> Self {
        Self {
            change: change.to_owned(),
            seconds,
            spent: record.spent,
            paused: record
                .pauses
                .iter()
                .filter_map(|pause| {
                    let seconds = pause.until?.saturating_sub(pause.since);
                    Some((pause.waits_for.clone(), seconds))
                })
                .collect(),
        }
    }
}

/// `detail.before_submit`: the time from start to first land request, null when none is known.
fn before_submit(before: &[Before]) -> Value {
    if before.is_empty() {
        return Value::Null;
    }
    let mut times: Vec<u64> = before.iter().map(|one| one.seconds).collect();
    times.sort_unstable();
    // A few changes held open can be most of it (seen 2026-12-30: 5 of 752 held 79% of the idle time).
    let mut longest: Vec<&Before> = before.iter().collect();
    longest.sort_by_key(|one| (Reverse(one.seconds), one.change.as_str()));
    let longest: Vec<Value> = longest
        .into_iter()
        .take(LONGEST)
        .map(|one| {
            json!({
                "change": one.change,
                "took_s": one.seconds,
                "idle_s": one.spent.map(|spent| spent.idle_s),
            })
        })
        .collect();
    let mut paused: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for (kind, seconds) in before.iter().flat_map(|one| &one.paused) {
        let sum = paused.entry(kind).or_default();
        *sum = (sum.0 + seconds, sum.1 + 1);
    }
    let mut paused: Vec<Value> = paused
        .into_iter()
        .map(|(kind, (seconds, times))| json!({"for": kind, "total_s": seconds, "times": times}))
        .collect();
    paused.sort_by_key(|row| Reverse(row["total_s"].as_u64()));
    let spent: Vec<Spent> = before.iter().filter_map(|one| one.spent).collect();
    let sum = |part: fn(&Spent) -> u64| spent.iter().map(part).sum::<u64>();
    json!({
        "total_s": times.iter().sum::<u64>(),
        "merged": times.len(),
        "p50_s": crate::flow::percentile(&times, 50),
        "p90_s": crate::flow::percentile(&times, 90),
        "session": (!spent.is_empty()).then(|| json!({
            "merged": spent.len(),
            "working_s": sum(|one| one.working_s),
            "idle_s": sum(|one| one.idle_s),
            "person_s": sum(|one| one.person_s),
            "unseen_s": sum(|one| one.unseen_s),
        })),
        "longest": longest,
        "paused": paused,
        "means": "work and waiting together; session splits it where the agent's session left a record, and may hold work on other changes",
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::{Changed, DAY_S, Landing, Ran, Time, Wait};
    use super::{before_main, changed_in, globs_in, late, ranked, to_running};

    fn time(seconds: u64, change: &str, until: u64) -> Time {
        Time {
            seconds,
            change: change.to_owned(),
            until,
        }
    }

    fn landing(commit: &str, at: u64) -> Landing {
        Landing {
            change: format!("change-{commit}"),
            commit: commit.to_owned(),
            at,
        }
    }

    fn ran(place: &str, commit: &str, at: u64) -> Ran {
        Ran {
            place: place.to_owned(),
            commit: commit.to_owned(),
            at,
            waits: vec![("in use".to_owned(), 5)],
            held: None,
            paths: None,
            within_s: None,
        }
    }

    /// GIVEN a landing that waits for a place, and what the place says
    /// WHEN the late places are read
    /// THEN it is late past a day, or past the time its newest record names, with what holds it
    #[test]
    fn a_place_is_late_past_a_day_or_past_the_time_it_names() {
        let landings = [landing("b", 200), landing("c", 300)];
        let late_at = |records: &[Ran], now: u64| {
            let read = (&order(), &Changed::new());
            late(&to_running(&landings, records, read, now), records)
        };
        let mut records = vec![ran("east", "a", 150)];
        assert_eq!(late_at(&records, 200 + DAY_S), []);
        let found = late_at(&records, 201 + DAY_S);
        assert_eq!((found[0].waiting, found[0].age_s), (2, DAY_S + 1));
        assert_eq!((&*found[0].running, &found[0].held), ("a", &None));
        records[0].within_s = Some(2 * DAY_S);
        assert_eq!(late_at(&records, 201 + DAY_S), []);
        records[0].within_s = Some(10);
        let mut hold = ran("east", "b", 300);
        hold.held = Some("a match is on".to_owned());
        records.push(hold);
        let found = late_at(&records, 400);
        assert_eq!(found[0].held.as_deref(), Some("a match is on"));
        records.push(ran("east", "c", 500));
        assert_eq!(late_at(&records, 9 * DAY_S), []);
    }

    fn order() -> HashMap<String, usize> {
        ["a", "b", "c", "d"]
            .iter()
            .enumerate()
            .map(|(spot, commit)| ((*commit).to_owned(), spot))
            .collect()
    }

    /// GIVEN four landings and a place that ran the first, then the third
    /// WHEN its wait is read
    /// THEN one record covers the landings before it, the first record's own are left out, and
    /// the landing nothing covers still waits
    #[test]
    fn a_record_covers_the_landings_before_it_and_an_uncovered_one_still_waits() {
        let landings = [
            landing("a", 100),
            landing("b", 200),
            landing("c", 300),
            landing("d", 400),
        ];
        let records = [ran("east", "c", 350), ran("east", "a", 150)];
        let places = to_running(&landings, &records, (&order(), &Changed::new()), 1_000);
        assert_eq!(
            places["east"],
            Wait {
                done: vec![time(150, "change-b", 350), time(50, "change-c", 350)],
                open: vec![time(600, "change-d", 1_000)],
                elsewhere: 0,
            }
        );
    }

    /// GIVEN landings that changed a service, only its notes, or a path not known
    /// WHEN the wait of a place that installs the service without its notes is read
    /// THEN only the landing known to change nothing there is left out, and it is counted; an
    /// older record's list decides nothing
    #[test]
    fn a_landing_that_changes_nothing_a_place_installs_never_waits_there() {
        let landings = [landing("b", 200), landing("c", 300), landing("d", 400)];
        let globs = json!(["service/", "!service/*.md"]);
        let mut first = ran("east", "a", 150);
        first.paths = globs_in(&globs);
        let changed = changed_in("\u{1}c\0\nservice/notes.md\0docs/x.md\0\u{1}b\0\nservice/a.rs\0");
        let read = |records: &[Ran]| {
            to_running(&landings, records, (&order(), &changed), 1_000)["east"].clone()
        };
        let wait = read(&[first.clone()]);
        assert_eq!(
            wait.open,
            [time(800, "change-b", 1_000), time(600, "change-d", 1_000)]
        );
        assert_eq!(wait.elsewhere, 1);
        let wait = read(&[first, ran("east", "a", 160)]);
        assert_eq!((wait.open.len(), wait.elsewhere), (3, 0));
        for wrong in [json!([]), json!([" "]), json!("service/"), json!([1])] {
            assert_eq!(globs_in(&wrong), None, "{wrong}");
        }
    }

    /// GIVEN a place that went back to an older commit, and a record of a commit not on main
    /// WHEN its wait is read
    /// THEN the landing it no longer runs waits again until it runs it again, and the stray
    /// record says nothing
    #[test]
    fn a_landing_waits_again_when_its_place_goes_back_and_a_commit_off_main_counts_for_nothing() {
        let landings = [landing("b", 200)];
        let mut records = vec![
            ran("east", "a", 150),
            ran("east", "b", 260),
            ran("east", "a", 300),
            ran("west", "stray", 300),
        ];
        let places = to_running(&landings, &records, (&order(), &Changed::new()), 1_000);
        assert_eq!(places["east"].done.len(), 0);
        assert_eq!(places["east"].open, [time(800, "change-b", 1_000)]);
        assert!(!places.contains_key("west"));
        records.push(ran("east", "c", 500));
        let places = to_running(&landings, &records, (&order(), &Changed::new()), 1_000);
        assert_eq!(places["east"].done, [time(300, "change-b", 500)]);
        assert_eq!(places["east"].open.len(), 0);
    }

    /// GIVEN a place that says what holds its next commit
    /// WHEN the waits are ranked, then again after it runs that commit
    /// THEN the row names the hold only while it holds, and a hold never counts as running
    #[test]
    fn a_hold_is_named_until_the_place_runs_the_commit() {
        let landings = [landing("b", 200)];
        let mut hold = ran("east", "b", 300);
        hold.held = Some("a match is on".to_owned());
        hold.waits.clear();
        let mut records = vec![ran("east", "a", 150), hold];
        let rows = |records: &[Ran]| {
            let places = to_running(&landings, records, (&order(), &Changed::new()), 1_000);
            let waits = places
                .into_iter()
                .map(|(place, wait)| ("to_running".to_owned(), Some(place), wait))
                .collect();
            ranked(waits, records, 1_000)
        };
        let row = &rows(&records)[0];
        assert_eq!(row["held"]["why"], "a match is on");
        assert_eq!(row["running"]["commit"], "a");
        assert_eq!(row["waiting"], 1);
        records.push(ran("east", "b", 400));
        let row = &rows(&records)[0];
        assert!(row["held"].is_null());
        assert_eq!(row["total_s"], 200);
    }

    /// GIVEN a landing's record, whose last claim to main holds its check
    /// WHEN the waits are ranked with a place's
    /// THEN no second is counted twice, the longest is first, and the shares are of the whole
    #[test]
    fn the_longest_wait_is_first_and_no_second_is_counted_twice() {
        let mut rows = before_main(&[json!({
            "change": "y", "published_at": 60, "queue_wait_s": 10, "rework_s": 0, "final_s": 50,
            "checks": [{"seconds": 9}, {"seconds": 40}],
        })]);
        let place = Wait {
            done: vec![],
            open: vec![time(100, "x", DAY_S * 2)],
            elsewhere: 0,
        };
        // A batch whose record holds no time: all since the claim counts as the check's.
        let batched = before_main(&[json!({
            "change": "z", "final_s": 70, "batch": {"position": 1}, "checks": [{"seconds": null}],
        })]);
        let times: Vec<u64> = batched.iter().map(|(_, _, wait)| wait.total()).collect();
        assert_eq!(times, [0, 0, 70, 0]);
        rows.push(("to_running".to_owned(), Some("east".to_owned()), place));
        let rows = ranked(
            rows,
            &[ran("east", "a", 150), ran("east", "b", 160)],
            DAY_S * 2,
        );
        let read: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row["wait"].as_str().unwrap(),
                    row["total_s"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                ("to_running", 100),
                ("check", 40),
                ("in_line", 10),
                ("to_main", 10)
            ]
        );
        assert_eq!(rows[0]["share_pct"], 63);
        // The check was over before the last day began.
        assert_eq!(
            (&rows[0]["last_day_s"], &rows[1]["last_day_s"]),
            (&100.into(), &0.into())
        );
        assert_eq!(rows[0]["waiting"], 1);
        assert_eq!(rows[0]["oldest"]["change"], "x");
        assert_eq!(rows[1]["longest"], json!([{"change": "y", "waited_s": 40}]));
        assert_eq!(
            rows[0]["reasons"],
            json!([{"why": "in use", "total_s": 10, "last_day_s": 0, "times": 2}])
        );
        // Of two deploys, the last day holds the newer one.
        let ran = [ran("east", "a", 150), ran("east", "b", 160)];
        assert_eq!(super::reasons(&ran, "east", 0, 155)[0]["last_day_s"], 5);
    }

    /// GIVEN more changes than a row names, one of them with no session record
    /// WHEN the time before their first submit is summed
    /// THEN the longest are named, longest first, and an unknown idle time stays unknown
    #[test]
    fn the_changes_open_longest_before_their_submit_are_named_first() {
        let before = |change: &str, seconds: u64, idle: Option<u64>| super::Before {
            change: change.to_owned(),
            seconds,
            spent: idle.map(|idle_s| super::Spent {
                idle_s,
                ..super::Spent::default()
            }),
            paused: Vec::new(),
        };
        let read = super::before_submit(&[
            before("a", 10, Some(1)),
            before("b", 40, Some(30)),
            before("c", 20, None),
            before("d", 30, Some(5)),
        ]);
        assert_eq!(
            read["longest"],
            json!([
                {"change": "b", "took_s": 40, "idle_s": 30},
                {"change": "d", "took_s": 30, "idle_s": 5},
                {"change": "c", "took_s": 20, "idle_s": null},
            ])
        );
    }
}
