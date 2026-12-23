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
//! - `check`: the last attempt's checks;
//! - `to_main`: the rest of the time from the last claim to main (`final_s` less `check`).
//!
//! `to_running` is one row for each place that says what it runs. Deployment stays outside bay
//! (`DESIGN` § 13): the tool that deploys writes a `running` record about the commit of main the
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
//! - A record's `waits`, a list of `{"why", "seconds"}` the tool may add with `--body`, are summed
//!   by reason: they are the time of one deploy, never of each landing it carried.
//! - A record with the verdict `unknown` and a `--why` says the place does not run the commit yet
//!   and what holds it. The row's `held` names the newest one while no `pass` came after it.
//!
//! `before_submit` stands outside the ranking: the time from a change's start to its first land
//! request holds the work itself, and bay cannot tell work from waiting.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde_json::{Value, json};

use crate::change::HeldChain;
use crate::evidence::{self, EvidenceRecord, Verdict};
use crate::git::Git;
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
}

/// One wait: the time of each landing it is over for, and the time so far of each it is not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Wait {
    done: Vec<(u64, String)>,
    open: Vec<(u64, String)>,
}

impl Wait {
    fn total(&self) -> u64 {
        self.each().map(|(time, _)| time).sum()
    }

    /// The time of every landing, over or not, with its change.
    fn each(&self) -> impl Iterator<Item = &(u64, String)> {
        self.done.iter().chain(&self.open)
    }

    /// Its row, with `all` the total of every ranked wait.
    fn row(&self, name: &str, all: u64) -> Value {
        let mut each: Vec<&(u64, String)> = self.each().filter(|(time, _)| *time > 0).collect();
        each.sort_unstable_by(|a, b| b.cmp(a));
        let longest: Vec<Value> = each
            .iter()
            .take(LONGEST)
            .map(|(time, change)| json!({"change": change, "waited_s": time}))
            .collect();
        let mut times: Vec<u64> = self.each().map(|(time, _)| *time).collect();
        times.sort_unstable();
        let total = self.total();
        let oldest = self.open.iter().max();
        json!({
            "wait": name,
            "total_s": total,
            "share_pct": (all > 0).then(|| (total * 100 + all / 2) / all),
            "merged": times.len(),
            "p50_s": (!times.is_empty()).then(|| crate::flow::percentile(&times, 50)),
            "p90_s": (!times.is_empty()).then(|| crate::flow::percentile(&times, 90)),
            "longest": longest,
            "waiting": self.open.len(),
            "oldest": oldest.map(|(age, change)| json!({"change": change, "age_s": age})),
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
    let ran = ran_since(git, now.saturating_sub(PLACE_DAYS * DAY_S))?;
    let order = line(git, &trunk)?;
    let landings = landings(&published);
    let places = to_running(&landings, &ran, &order, now);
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
        "waits": ranked(rows, &ran, since),
        "before_submit": before_submit(&before),
    }));
    result.freshness = repo.freshness();
    Ok(result)
}

/// The rows of `waits`, the longest total first; a wait nothing met is left out.
fn ranked(waits: Vec<(String, Option<String>, Wait)>, ran: &[Ran], since: u64) -> Vec<Value> {
    let all: u64 = waits.iter().map(|(_, _, wait)| wait.total()).sum();
    let mut waits: Vec<_> = waits
        .into_iter()
        .filter(|(_, place, wait)| wait.total() > 0 || place.is_some())
        .collect();
    waits.sort_by_key(|(name, place, wait)| (Reverse(wait.total()), name.clone(), place.clone()));
    waits
        .iter()
        .map(|(name, place, wait)| {
            let mut row = wait.row(name, all);
            if let Some(place) = place {
                let here = || ran.iter().filter(|ran| ran.place == *place);
                let runs = here()
                    .filter(|ran| ran.held.is_none())
                    .max_by_key(|ran| ran.at);
                let held = here()
                    .filter(|ran| runs.is_none_or(|runs| ran.at > runs.at))
                    .max_by_key(|ran| ran.at);
                row["place"] = json!(place);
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
                row["reasons"] = json!(reasons(ran, place, since));
            }
            row
        })
        .collect()
}

/// What the deploys to `place` since `since` said they waited for, summed by reason, the longest
/// first.
fn reasons(ran: &[Ran], place: &str, since: u64) -> Vec<Value> {
    let mut sums: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for (why, seconds) in ran
        .iter()
        .filter(|ran| ran.place == place && ran.at >= since)
        .flat_map(|ran| &ran.waits)
    {
        let sum = sums.entry(why).or_default();
        sum.0 += seconds;
        sum.1 += 1;
    }
    let mut sums: Vec<_> = sums.into_iter().collect();
    sums.sort_by_key(|(why, (total, _))| (Reverse(*total), *why));
    sums.into_iter()
        .map(|(why, (total, times))| json!({"why": why, "total_s": total, "times": times}))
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
        let of = |time: u64| (time, change.to_owned());
        line.done.extend(record["queue_wait_s"].as_u64().map(of));
        redone.done.extend(record["rework_s"].as_u64().map(of));
        let Some(last) = record["final_s"].as_u64() else {
            continue;
        };
        let checked = record["checks"]
            .as_array()
            .and_then(|rows| rows.last()?["seconds"].as_u64())
            .unwrap_or(0)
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
/// line.
fn to_running(
    landings: &[Landing],
    ran: &[Ran],
    order: &HashMap<String, usize>,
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
            for landing in landings {
                let Some(&spot) = order.get(&landing.commit).filter(|spot| **spot > first) else {
                    continue;
                };
                let covering = records
                    .iter()
                    .rev()
                    .take_while(|(_, covers)| *covers >= spot);
                match covering.last() {
                    Some((at, _)) => wait
                        .done
                        .push((at.saturating_sub(landing.at), landing.change.clone())),
                    None => wait
                        .open
                        .push((now.saturating_sub(landing.at), landing.change.clone())),
                }
            }
            (place, wait)
        })
        .collect()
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
    })
}

/// For each landing of `published` whose chain this store holds: the time from its start to its
/// first land request, and the `refused` wait, from that request to the one that landed.
fn around_requests(
    git: &Git,
    chains: &[HeldChain],
    published: &[Value],
) -> Result<(Vec<u64>, Wait), String> {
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
            before.push(first.saturating_sub(*start));
        }
        refused.done.push((
            last[held.id.as_str()].saturating_sub(first),
            held.id.clone(),
        ));
    }
    Ok((before, refused))
}

/// `detail.before_submit`: the time from start to first land request, null when none is known.
fn before_submit(times: &[u64]) -> Value {
    if times.is_empty() {
        return Value::Null;
    }
    let mut times = times.to_vec();
    times.sort_unstable();
    json!({
        "total_s": times.iter().sum::<u64>(),
        "merged": times.len(),
        "p50_s": crate::flow::percentile(&times, 50),
        "p90_s": crate::flow::percentile(&times, 90),
        "means": "work and waiting together: bay cannot tell them apart",
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::{Landing, Ran, Wait, before_main, ranked, to_running};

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
        }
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
        let places = to_running(&landings, &records, &order(), 1_000);
        assert_eq!(
            places["east"],
            Wait {
                done: vec![(150, "change-b".to_owned()), (50, "change-c".to_owned())],
                open: vec![(600, "change-d".to_owned())],
            }
        );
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
        let places = to_running(&landings, &records, &order(), 1_000);
        assert_eq!(places["east"].done.len(), 0);
        assert_eq!(places["east"].open, [(800, "change-b".to_owned())]);
        assert!(!places.contains_key("west"));
        records.push(ran("east", "c", 500));
        let places = to_running(&landings, &records, &order(), 1_000);
        assert_eq!(places["east"].done, [(300, "change-b".to_owned())]);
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
            let places = to_running(&landings, records, &order(), 1_000);
            let waits = places
                .into_iter()
                .map(|(place, wait)| ("to_running".to_owned(), Some(place), wait))
                .collect();
            ranked(waits, records, 0)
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
            "change": "y", "queue_wait_s": 10, "rework_s": 0, "final_s": 50,
            "checks": [{"seconds": 9}, {"seconds": 40}],
        })]);
        let place = Wait {
            done: vec![],
            open: vec![(100, "x".to_owned())],
        };
        rows.push(("to_running".to_owned(), Some("east".to_owned()), place));
        let rows = ranked(rows, &[ran("east", "a", 150), ran("east", "b", 160)], 0);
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
        assert_eq!(rows[0]["waiting"], 1);
        assert_eq!(rows[0]["oldest"]["change"], "x");
        assert_eq!(rows[1]["longest"], json!([{"change": "y", "waited_s": 40}]));
        assert_eq!(
            rows[0]["reasons"],
            json!([{"why": "in use", "total_s": 10, "times": 2}])
        );
    }
}
