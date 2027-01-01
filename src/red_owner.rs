//! 0.6.3 (seen 2026-10-29: a red post check held every change on its paths, and
//! nothing told the session whose merge first failed it; the fix waited until someone read
//! `bay status`): the change that owns a red post check is told so, once.
//!
//! Each runner pass, after it reads the remote's post records, writes one `red_owner` event per
//! red check of main and change that owns it to its log: the culprit when the evidence pins one,
//! else each merge on its paths since it last passed (G634, below), which stay the same while the
//! red stands. The event's id is a digest of the check, its environment and that change, so one red
//! is one event however many runners see it, and a log that holds it is never written again. A new
//! event asks the wake adapter once to wake that change's session (`cause: "red"`), and is told to
//! the notify adapter; the session's hook tells it as a notice line (`crate::notice`). The event's
//! `line` names the check, where it failed and the exact fix to run. A red a fix already answers
//! (its run not passed yet) tells no one, and a red whose failing landing names no change has no
//! one to tell.
//!
//! G630 (seen 2026-11-02: a red came back on another unit after a fix landed, and the
//! session of the merge that broke the new unit was told nothing, because the red's owner stays
//! its first failure): a red that fails on units its first failure did not is told again, to the
//! merges on the check's paths between the run where those units first failed and the failing run
//! before it, or to that landing when none was on its paths. Each is told once per check, in an
//! event with the units; the evidence does not prove which of them broke the units, and the line
//! says so.
//!
//! G634 (seen 2026-11-02: a red with no culprit was told to its first failure, a
//! merge of three documents no path of the check names, and not to the one merge on its paths
//! since it last passed): when the evidence pins no landing, the red is told to the merges on the
//! check's paths since it last passed, up to its first failure, once each, or to that failure
//! when none was on its paths. The line says how many there were, and that none is a proven
//! cause.
//!
//! G826 (seen 2026-11-20: 95 of 557 `red_owner` events in eight days were written
//! again by a second or third runner, each before it could read the first one's log, and each
//! woke the session again): one runner tells a red, chosen as G822 chooses the runner of a post
//! check, while its presence reads live.
//!
//! G827 (seen 2026-11-20: a bisection pinned the culprit of a red whose range was
//! told, and the culprit was never told it broke the check, because its event's id was the one it
//! had as a merge of the range): a culprit's event has its own id, so it is told once more, that
//! it broke the check.
//!
//! G930 (seen 2026-11-27: one runner wrote 4 of another's 5 `red_owner` events again
//! in 24 h, 35 to 50 s after it, with the same ids, each about 45 s after both had run the check
//! and found it red): a runner read the logs once, before it read the owners, which took tens of
//! seconds on a loaded machine, and wrote an event another runner had pushed meanwhile. The
//! logs, with the presences, are read after the owners and just before the first write, and
//! only when this store's logs lack an event the runner would write: the teller reads them, not
//! every runner on every pass while a red stands. A runner that does not serve the red's environment
//! is never its teller while one that serves it reads live.
//!
//! G1051 (seen 2026-12-04: a post check went red on the landing that added a failing
//! test, and the merge before it, which had edited the check's adapter, was told it was where the
//! check was first seen failing; the landing that added the test was told nothing): when the
//! evidence pins no landing and the range ends at a merge that changed the check (G947), that
//! merge is told it changed the check and that no run of the changed check passed before the
//! first failure, and the merges on the check's paths after it, up to that failure, are told as
//! G634 tells a range (or that failure, when none was on its paths). The merge that changed the
//! check stays the red's fix name ([`Red::fixes`]).
//!
//! G1077 (seen 2026-12-06: a merge off the check's paths, the first failure after the
//! merge that changed the check, was told to fix the red with its own change): with no merge on
//! the check's paths after the change of the check, that change alone is told. The first failure
//! is told only when the merge that changed the check has no change, so that someone hears of it.
//!
//! G1268 (a fleet measurement, 2026-12-22: 121 of 332 `red_owner` wakes in eight days asked a
//! session that the same red had just woken for another of its changes, 16 at once the most, each
//! with a fix of its own to run): a red is told once to a session, for one of the changes it
//! names; the events of its other changes are written with `told_with`, the change that was told,
//! and wake no one ([`leads`]). A culprit is told whatever else its session was told.
//!
//! G1422 (seen 2027-01-01: a merge moved a folder and named the new one in its check's policy
//! entry; its own run, judged by the entry from before it, failed, and seven merges were told of
//! the red, which the next run cleared): while the newest failure of a red is a run of the old
//! check on the merge that changed it, and the changed check has not failed there, that merge
//! alone is told of what failed first in that run, and no session is woken. It is the rule
//! `crate::red_undo` has (G1060). The range is told once the changed check fails, or half
//! an hour later.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::canonical::digest;
use crate::change::{Chain, ChangeRecord};
use crate::evidence::{self, CheckId, EvidenceRecord, Verdict};
use crate::git::Git;
use crate::red::{Mark, Red, Suspect};
use crate::registry::Registry;
use crate::repo::Repo;
use crate::signing::{Keys, Signer};

/// The event kind.
pub const KIND: &str = "red_owner";

/// Writes the `red_owner` event of each red check of `trunk` that no log holds yet. Returns one
/// note per event written, or one note naming the fault, for the pass's notes.
#[must_use]
pub fn tell(repo: &Repo, trunk: &str) -> Vec<Value> {
    told(repo, trunk).unwrap_or_else(|error| vec![json!({"red_owner": null, "error": error})])
}

fn told(repo: &Repo, trunk: &str) -> Result<Vec<Value>, String> {
    let git = &repo.git;
    let registry = Registry::current(git)?;
    let reds = crate::red::judged(git, trunk, registry.as_ref())?.red;
    if reds.is_empty() {
        return Ok(Vec::new());
    }
    let keys = Keys::load(git);
    // N-21: executor logs are signed only where the registry signs everything.
    let signer = match registry.as_ref().filter(|registry| registry.signs_all()) {
        None => None,
        Some(_) => Some(keys.executor.clone().ok_or(
            "the repository has a key registry and this machine has no runner key (git config bay.runnerKey)",
        )?),
    };
    let chain = Chain::new(git);
    let live = crate::presence::members(git, repo.config.lease());
    // G930: the logs this store holds; the remote's are read only for an event none of them holds.
    let held = crate::log::held_events(git)?;
    let mut notes = Vec::new();
    let mut due = Vec::new();
    let mut seen = BTreeSet::new();
    for red in &reds {
        if teller(red, &keys.executor_name, &live) != keys.executor_name {
            continue;
        }
        // A change whose record cannot be read is told nothing, so its range is.
        let old = old_check_run(git, red, &held).filter(|mark| {
            let change = mark.change.as_ref();
            change.is_some_and(|change| chain.read(change).is_ok())
        });
        // A fault reading the range leaves the red's own owner told.
        let mut owners = match range_owners(git, red, old) {
            Ok(Some(owners)) => owners,
            Ok(None) => red_owner(red),
            Err(error) => {
                notes.push(json!({"red_owner": null, "check": red.check, "error": error}));
                red_owner(red)
            }
        };
        // A fault reading the units leaves the red's own owner told.
        match unit_owners(git, registry.as_ref(), red, old) {
            Ok(more) => owners.extend(more),
            Err(error) => {
                notes.push(json!({"red_owner": null, "check": red.check, "error": error}));
            }
        }
        for (owner, owns) in owners {
            let id = event_id(red, &owner, &owns)?;
            if !held.contains(&id) && seen.insert(id.clone()) {
                due.push((red, owner, owns, id));
            }
        }
    }
    if due.is_empty() {
        return Ok(notes);
    }
    // G930: the logs and the presences as the remote holds them now, read after the owners and
    // just before the first write: another runner may have told the red, or come live, meanwhile.
    crate::log::fetch_with(repo, &[crate::presence::refspec()]);
    let held = crate::log::held_events(git)?;
    let live = crate::presence::members(git, repo.config.lease());
    let mut told = Vec::new();
    for (red, owner, owns, id) in &due {
        if held.contains(id) || teller(red, &keys.executor_name, &live) != keys.executor_name {
            continue;
        }
        if let Ok((_, record)) = chain.read(owner) {
            told.push((*red, owns, id, record));
        }
    }
    let one_of: Vec<_> = told
        .iter()
        .map(|(red, owns, _, record)| {
            let session = (&red.check, &red.environment, &record.actor);
            let named = shares_a_session(owns, red.culprit().is_some())?;
            Some((session, named))
        })
        .collect();
    let leads = leads(&one_of);
    for (at, (red, owns, id, record)) in told.iter().enumerate() {
        let with = match leads[at] {
            lead if lead == at => With::Told {
                more: leads.iter().filter(|lead| **lead == at).count() - 1,
            },
            lead => With::Other(&told[lead].3.id),
        };
        told_one(
            repo,
            (&keys, signer.as_ref()),
            red,
            (id, owns, record, &with),
        )?;
        notes.push(json!({"red_owner": record.id, "check": red.check, "event": id}));
    }
    Ok(notes)
}

/// G1268: how one red's event reaches the session of its change.
enum With<'a> {
    /// It is told, for its change and `more` other changes of the session that the red names.
    Told { more: usize },
    /// The session is told by the event of this change.
    Other(&'a str),
}

/// G1268: whether the line of an event that `owns` names its change alone; `None` for one that is
/// told whatever else its session is told: a culprit's, and (G1422) the one of an old check's run,
/// which wakes no one, so it stands for no other event either.
const fn shares_a_session(owns: &Owns, culprit: bool) -> Option<bool> {
    match owns {
        Owns::OldCheck => None,
        Owns::Red if culprit => None,
        Owns::Red | Owns::Changed { .. } => Some(true),
        _ => Some(false),
    }
}

/// G1268: for each event to tell, the place of the one that tells its session. `events` holds,
/// oldest first, the red and session of each and whether its line names its change alone (the
/// merge that changed the check, or the red's own owner); `None` for a culprit, which is always
/// told. Of one red and session the newest that names its change alone tells, else the newest.
fn leads<K: PartialEq>(events: &[Option<(K, bool)>]) -> Vec<usize> {
    events
        .iter()
        .enumerate()
        .map(|(at, event)| {
            let Some((session, _)) = event else {
                return at;
            };
            events
                .iter()
                .enumerate()
                .filter_map(|(other, event)| {
                    let (one, named) = event.as_ref()?;
                    (one == session).then_some((*named, other))
                })
                .max()
                .map_or(at, |(_, lead)| lead)
        })
        .collect()
}

/// G826: the runner that tells `red`: of the runners that are members (`live`,
/// [`crate::presence::members`], G940) and that serve the red's environment, the one whose name weighs
/// most with the check and its environment, as the runner that runs a post check is chosen
/// (G822, [`crate::bisect::rendezvous`]); `me` when none does. Every runner names the same one;
/// once it is no longer a member, the next one tells. G930: `me` is not one of them unless its
/// own presence is: a runner that does not serve the environment named itself beside the one
/// that does.
pub(crate) fn teller<'a>(red: &Red, me: &'a str, live: &'a [Value]) -> &'a str {
    live.iter()
        .filter(|record| crate::presence::serves(record, &red.environment))
        .filter_map(|record| record["executor"].as_str())
        .max_by_key(|runner| {
            let weight = crate::bisect::rendezvous(&red.check, &red.environment, runner);
            (weight, *runner)
        })
        .unwrap_or(me)
}

/// Writes the `red_owner` event `id` of `red` to `record`'s change, wakes its session once and
/// tells the notify adapter, unless another event tells that session of the red (G1268).
fn told_one(
    repo: &Repo,
    (keys, signer): (&Keys, Option<&Signer>),
    red: &Red,
    (id, owns, record, with): (&str, &Owns, &ChangeRecord, &With),
) -> Result<(), String> {
    let mut event = event(id, red, owns, record);
    match with {
        With::Told { more: 0 } => {}
        With::Told { more } => event["more_of_yours"] = json!(more),
        // The log holds every change the red names; its session hears of the red once.
        With::Other(change) => {
            event["told_with"] = json!(change);
            return crate::log::append(repo, &keys.executor_name, signer, &event).map(|_| ());
        }
    }
    // G1422: the next run of the changed check decides, so there is nothing to wake for yet.
    if *owns != Owns::OldCheck && crate::talk::wake::configured(repo) {
        event["wake"] = crate::talk::wake::wake_red(
            repo,
            &crate::talk::wake::RedOwner {
                change: &record.id,
                check: &red.check,
                event: id,
                actor: &record.actor,
                said: &said(red, owns, record),
                fix: &fix_command(record),
                undo: None,
            },
        );
    }
    crate::log::append(repo, &keys.executor_name, signer, &event)?;
    let _ = crate::notify::notify(repo, &event);
    Ok(())
}

/// What a `red_owner` event tells its change.
#[derive(Debug, PartialEq, Eq)]
enum Owns {
    /// The red: [`Red::fixes`] names the change.
    Red,
    /// G634: the red, which the evidence pins on no landing. The change is one of `among` merges
    /// on the check's paths since it last passed; `among` is 0 when none was, and the change is
    /// where it was first seen failing.
    Range { among: usize },
    /// G630: the units that failed first after the red's first failure. The change is one of
    /// `among` merges on the check's paths since the failing run before; `among` is 0 when none
    /// was, and the change is where they were first seen failing.
    Units { units: Vec<String>, among: usize },
    /// G1051: the red, which the evidence pins on no landing, of a check the change changed
    /// (G947): no run of the changed check passed before its first failure, at landing `failed`.
    Changed { failed: String },
    /// G1051: one of `among` merges on the check's paths after the merge that changed it, up to
    /// its first failure; `among` is 0 when none was and that merge has no change (G1077), and
    /// the change is that failure.
    SinceChange { among: usize },
    /// G1422: the red, whose newest failure is a run of the old check on the change, which
    /// changed the check.
    OldCheck,
}

/// G1422: how long a red of the old check is told only to the merge that changed it, from that
/// event: a run of the changed check that never answers, or that no runner starts, hides the red
/// from its range no longer.
const NEW_CHECK_WAIT: std::time::Duration = std::time::Duration::from_mins(30);

/// G1422: the merge that changed `red`'s check and whose own run, judged by the check from before
/// it (G91), is the red's newest failure, while no run of the changed check on it failed and its
/// event of that is not older than [`NEW_CHECK_WAIT`] (a test build honours
/// `BAY_TEST_NEW_CHECK_WAIT_S`, a release build never does). `None` also when that merge names no
/// change or the event cannot be read: the range is then told, so that someone hears of the red.
fn old_check_run<'a>(git: &Git, red: &'a Red, held: &BTreeSet<String>) -> Option<&'a Mark> {
    if !red.changed_check || red.new_check_failed {
        return None;
    }
    let newest = &red.suspect.as_ref()?.newest_failed;
    let id = event_id(red, newest.change.as_ref()?, &Owns::OldCheck).ok()?;
    if !held.contains(&id) {
        return Some(newest);
    }
    let told = crate::log::event(git, &id).ok()??;
    let told = told["at"].as_str().and_then(crate::clock::unix_of)?;
    let wait = std::env::var("BAY_TEST_NEW_CHECK_WAIT_S")
        .ok()
        .filter(|_| crate::version::TEST_HOOKS)
        .and_then(|secs| secs.parse().ok())
        .unwrap_or(NEW_CHECK_WAIT.as_secs());
    let now = crate::clock::unix_of(&crate::clock::now_rfc3339())?;
    // Another machine's clock may be ahead of this one's: by a little, or so far that only the
    // distance ends the wait.
    (now.abs_diff(told) < wait).then_some(newest)
}

/// G1422: `mark`'s change, told of `old`'s run alone, when `mark` is that merge.
fn old_check_owner(old: Option<&Mark>, mark: &Mark) -> Option<(String, Owns)> {
    let old = old.filter(|old| old.landing == mark.landing)?;
    Some((old.change.clone()?, Owns::OldCheck))
}

/// The change [`Red::fixes`] names, told that it owns `red`.
fn red_owner(red: &Red) -> Vec<(String, Owns)> {
    red.fixes()
        .map(|owner| (owner.clone(), Owns::Red))
        .into_iter()
        .collect()
}

/// G634: the changes to tell of `red` when the evidence pins no landing: the merges on the
/// check's paths after the newest pass, up to the first failure, oldest first, or that failure
/// when none was on its paths. `None` when [`Red::fixes`] names the owner: the evidence pins a
/// culprit or the landing that added the check, or found no pass, and the range then runs to the
/// oldest landing read (B5).
fn range_owners(
    git: &Git,
    red: &Red,
    old: Option<&Mark>,
) -> Result<Option<Vec<(String, Owns)>>, String> {
    let Some(suspect) = &red.suspect else {
        return Ok(None);
    };
    if suspect.culprit.is_some() {
        return Ok(None);
    }
    if let Some(changer) = old_check_owner(old, &suspect.failed) {
        return Ok(Some(vec![changer]));
    }
    if suspect.changed {
        return changed_owners(git, red, suspect);
    }
    if suspect.added.is_some() || suspect.passed.is_none() {
        return Ok(None);
    }
    let marks: Vec<&Mark> = suspect.landings.iter().collect();
    let changed = changed_of(git, &marks)?;
    let (to_tell, among) = on_paths(red, suspect.landings.iter().zip(&changed), &suspect.failed);
    Ok(Some(
        to_tell
            .into_iter()
            .filter_map(|mark| mark.change.clone())
            .map(|change| (change, Owns::Range { among }))
            .collect(),
    ))
}

/// G1051: the changes to tell of `red` when the evidence pins no landing and its range ends at
/// `suspect.added`, a merge that changed the check (G947). `None` when that merge is the first
/// failure, or a run of the new check failed on it: it is then where the check was
/// first seen failing, and [`red_owner`] tells it so.
fn changed_owners(
    git: &Git,
    red: &Red,
    suspect: &Suspect,
) -> Result<Option<Vec<(String, Owns)>>, String> {
    let Some(added) = &suspect.added else {
        return Ok(None);
    };
    // The new check failed on `added` itself, so it is where it was first seen
    // failing, and no merge after it is a cause.
    if suspect.base_failed.is_some() {
        return Ok(None);
    }
    // The range runs from `added`, its oldest landing, up to the first failure.
    let after: Vec<&Mark> = suspect
        .landings
        .iter()
        .filter(|mark| mark.landing != added.landing)
        .collect();
    if after.is_empty() {
        return Ok(None);
    }
    let changed = changed_of(git, &after)?;
    Ok(Some(changed_told(
        red,
        added,
        after.into_iter().zip(&changed),
        &suspect.failed,
    )))
}

/// G1051: the merge `added` that changed the check, told so with the first failure `failed`,
/// then the marks of `after` (the landings after it up to `failed`) told as [`on_paths`] reads
/// them. A mark of `added`'s own change is told once, as the merge that changed the check.
/// G1077: with none of them on the check's paths, `added`'s change alone is told; the first
/// failure is told only when `added` has no change to tell.
fn changed_told<'m, 'c>(
    red: &Red,
    added: &'m Mark,
    after: impl Iterator<Item = (&'m Mark, &'c Vec<String>)>,
    failed: &'m Mark,
) -> Vec<(String, Owns)> {
    let (to_tell, among) = on_paths(red, after, failed);
    let changer = added.change.as_ref();
    // G1077 (seen 2026-12-06: a change off the check's paths, the first failure after
    // a merge that changed the check, was told to fix the red the changer owned, so two seats
    // were told to fix one red, the first with a fix that names its own change).
    let to_tell = if among == 0 && changer.is_some() {
        Vec::new()
    } else {
        to_tell
    };
    changer
        .map(|change| {
            let failed = failed.landing.clone();
            (change.clone(), Owns::Changed { failed })
        })
        .into_iter()
        .chain(
            to_tell
                .into_iter()
                .filter_map(|mark| mark.change.clone())
                .filter(|change| Some(change) != changer)
                .map(|change| (change, Owns::SinceChange { among })),
        )
        .collect()
}

/// The paths each of `marks` changed against its first parent, in their order: one
/// `git rev-parse` and one read of the changed paths.
fn changed_of(git: &Git, marks: &[&Mark]) -> Result<Vec<Vec<String>>, String> {
    let names: Vec<String> = marks
        .iter()
        .map(|mark| format!("{}^1", mark.landing))
        .collect();
    let parents = rev_parse(git, &names)?;
    let pairs: Vec<(&str, &str)> = marks
        .iter()
        .zip(&parents)
        .map(|(mark, parent)| (mark.landing.as_str(), parent.as_str()))
        .collect();
    crate::check::changed_paths_many(git, &pairs)
}

/// The marks of `range` whose changed paths meet `red`'s check, oldest first, and how many;
/// `last` alone, and 0, when none does.
fn on_paths<'m, 'c>(
    red: &Red,
    range: impl Iterator<Item = (&'m Mark, &'c Vec<String>)>,
    last: &'m Mark,
) -> (Vec<&'m Mark>, usize) {
    let on: Vec<&Mark> = range
        .filter(|(_, changed)| red.covers(changed))
        .map(|(mark, _)| mark)
        .collect();
    match on.len() {
        0 => (vec![last], 0),
        among => (on, among),
    }
}

/// The object id of each of `names`, in their order, read by one `git rev-parse`.
fn rev_parse(git: &Git, names: &[String]) -> Result<Vec<String>, String> {
    let mut args = vec!["rev-parse"];
    args.extend(names.iter().map(String::as_str));
    let out = git.run(&args).map_err(|error| error.message())?;
    let ids: Vec<String> = out.lines().map(str::to_owned).collect();
    if ids.len() != names.len() {
        return Err(format!(
            "git rev-parse gave {} of {} names",
            ids.len(),
            names.len()
        ));
    }
    Ok(ids)
}

/// G630: the changes to tell of `red`'s units that its first failure did not fail, each with
/// them, oldest first. The failing runs are read at the first failure and each landing after
/// it, in one read of their evidence ([`evidence::records_for_many`]) and one of their changed
/// paths ([`crate::check::changed_paths_many`]). The red's own owner is never one of them.
fn unit_owners(
    git: &Git,
    registry: Option<&Registry>,
    red: &Red,
    old: Option<&Mark>,
) -> Result<Vec<(String, Owns)>, String> {
    let Some(suspect) = &red.suspect else {
        return Ok(Vec::new());
    };
    if suspect.failing.is_empty() {
        return Ok(Vec::new());
    }
    let marks: Vec<&Mark> = std::iter::once(&suspect.failed)
        .chain(&suspect.failing)
        .collect();
    // One `rev-parse`: each landing's tree, then the first parent of each landing after the
    // first failure.
    let mut names: Vec<String> = marks
        .iter()
        .map(|mark| format!("{}^{{tree}}", mark.landing))
        .collect();
    names.extend(marks[1..].iter().map(|mark| format!("{}^1", mark.landing)));
    let ids = rev_parse(git, &names)?;
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let (trees, parents) = ids.split_at(marks.len());
    let id = CheckId::new(&red.check, &red.environment);
    let mut runs = Vec::with_capacity(marks.len());
    for records in evidence::records_for_many(git, trees)? {
        runs.push(evidence::counted(git, records, registry)?);
    }
    let failed: Vec<Option<Vec<String>>> = runs
        .iter()
        .map(|records| failed_units(records, &id))
        .collect();
    let fresh = new_units(&failed, |at, unit| {
        evidence::unit_passed(&runs[at], &id, unit)
    });
    if fresh.is_empty() {
        return Ok(Vec::new());
    }
    let pairs: Vec<(&str, &str)> = marks[1..]
        .iter()
        .zip(parents)
        .map(|(mark, parent)| (mark.landing.as_str(), *parent))
        .collect();
    let changed = crate::check::changed_paths_many(git, &pairs)?;
    let mut owners = Vec::new();
    for NewUnits { since, at, units } in fresh {
        if let Some(changer) = old_check_owner(old, marks[at]) {
            owners.push(changer);
            continue;
        }
        // `changed[n]` is the paths of `marks[n + 1]`.
        let (to_tell, among) = on_paths(
            red,
            (since + 1..=at).map(|n| (marks[n], &changed[n - 1])),
            marks[at],
        );
        for mark in to_tell {
            if let Some(change) = &mark.change
                && Some(change) != red.fixes()
            {
                add_units(&mut owners, change, &units, among);
            }
        }
    }
    Ok(owners)
}

/// Tells `change` of `units`, in the one event it has of a red's new units: with the units `owners`
/// already names it for, and the wider of the two ranges.
fn add_units(owners: &mut Vec<(String, Owns)>, change: &str, units: &[String], among: usize) {
    for (owner, owns) in owners.iter_mut() {
        if let Owns::Units {
            units: held,
            among: widest,
        } = owns
            && owner == change
        {
            held.extend_from_slice(units);
            held.sort();
            held.dedup();
            *widest = among.max(*widest);
            return;
        }
    }
    let units = units.to_vec();
    owners.push((change.to_owned(), Owns::Units { units, among }));
}

/// The units that failed first at landing `at` of a red, after landing `since`.
#[derive(Debug, PartialEq, Eq)]
struct NewUnits {
    since: usize,
    at: usize,
    units: Vec<String>,
}

/// G630: the units each run of `failed` (the units that failed at each landing of a red, oldest
/// first; `None` where the check did not fail) failed and no run before it did, since the failing
/// run before.
///
/// G1422 (seen 2027-01-01: a red told six merges of a unit that a fix had passed 50 minutes
/// before, since the red's own units were not run between): a unit that `passed(landing, unit)` at
/// a later landing is no part of the red. One that fails again after it is new again, since that
/// pass.
fn new_units(
    failed: &[Option<Vec<String>>],
    passed: impl Fn(usize, &str) -> bool,
) -> Vec<NewUnits> {
    let Some(Some(first)) = failed.first() else {
        return Vec::new();
    };
    let mut known: BTreeSet<&str> = first.iter().map(String::as_str).collect();
    let mut since = 0;
    let mut fresh = Vec::new();
    for (at, units) in failed.iter().enumerate().skip(1) {
        known.retain(|unit| !passed(at, unit));
        let Some(units) = units else {
            continue;
        };
        let mut new: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for unit in units {
            if known.contains(unit.as_str()) || (at + 1..failed.len()).any(|at| passed(at, unit)) {
                continue;
            }
            let mended = (since + 1..at).rev().find(|&at| passed(at, unit));
            new.entry(mended.unwrap_or(since))
                .or_default()
                .push(unit.clone());
        }
        known.extend(units.iter().map(String::as_str));
        fresh.extend(
            new.into_iter()
                .map(|(since, units)| NewUnits { since, at, units }),
        );
        since = at;
    }
    fresh
}

/// The units the newest `product_failure` record of `id` among `records` failed, sorted, once
/// each; `None` when no such record is there (the check did not run, or did not fail).
fn failed_units(records: &[EvidenceRecord], id: &CheckId) -> Option<Vec<String>> {
    let newest = records
        .iter()
        .filter(|record| {
            record.kind == evidence::KIND_CHECK
                && record.check == *id
                && record.verdict == Verdict::ProductFailure
        })
        .max_by(|one, other| one.at.cmp(&other.at))?;
    let mut units: Vec<String> = newest
        .units
        .iter()
        .filter(|unit| unit.verdict == Verdict::ProductFailure)
        .map(|unit| unit.id.clone())
        .collect();
    units.sort();
    units.dedup();
    Some(units)
}

/// The id of the `red_owner` event of `red`, owned by `owner`: one red, one event. A change told
/// of units (G630) is told once per check too; its id is not the one it would have as the red's
/// owner, so a later red that it owns is still told. A merge of a red's range (G634) owns the red:
/// its id is the one it has as the red's owner. G827: a culprit is told that it broke the check,
/// which its range's line did not say, so its id is its own.
fn event_id(red: &Red, owner: &str, owns: &Owns) -> Result<String, String> {
    let mut fields = json!({
        "kind": KIND,
        "check": red.check,
        "environment": red.environment,
        "owner": owner,
    });
    match owns {
        Owns::Units { .. } => fields["owns"] = json!("units"),
        // Its own id, so the change is still told of the red when the changed check fails.
        Owns::OldCheck => fields["owns"] = json!("old_check"),
        Owns::Red if red.culprit().is_some() => fields["owns"] = json!("culprit"),
        // G1051: the merge that changed the check keeps the id it had as the red's own owner, so
        // a red told before is not told to it again.
        Owns::Red | Owns::Range { .. } | Owns::Changed { .. } | Owns::SinceChange { .. } => {}
    }
    let id = digest(&fields)?;
    Ok(format!("evt_{}", &id.trim_start_matches("sha256:")[..20]))
}

/// Item 98: the id of the `red_owner` event that told `culprit`, the change `red`'s evidence
/// pins, that it broke the check (G827).
///
/// # Errors
///
/// The fields cannot be digested.
pub(crate) fn culprit_event(red: &Red, culprit: &str) -> Result<String, String> {
    event_id(red, culprit, &Owns::Red)
}

/// The `red_owner` event `id` of `red`, for `record`, the change it tells.
fn event(id: &str, red: &Red, owns: &Owns, record: &ChangeRecord) -> Value {
    let mut event = json!({
        "schema": crate::log::EVENT_SCHEMA,
        "id": id,
        "at": crate::clock::now_rfc3339(),
        "kind": KIND,
        "change": record.id,
        "actor": record.actor,
        "check": red.check,
        "environment": red.environment,
        "landing": red.landing,
        "culprit": *owns == Owns::Red && red.culprit().is_some(),
        "fix": fix_command(record),
        "line": match owns {
            // G1422: no fix is due yet.
            Owns::OldCheck => said(red, owns, record),
            _ => with_fix(&said(red, owns, record), &fix_command(record)),
        },
        "detail": red.to_json(),
        "recurrence_key": format!("{KIND}/{}/{}", red.check, red.environment),
    });
    // G1256: the hook's notice tells it from this field alone (`crate::notice`).
    if red.passed_by_units() {
        event["passed_by_units"] = json!(true);
    }
    match owns {
        Owns::Red => {}
        Owns::Range { among } => event["among"] = json!(among),
        // G1051: the hook's notice tells it from these fields alone (`crate::notice`).
        Owns::SinceChange { among } => {
            event["among"] = json!(among);
            event["since_change"] = json!(true);
        }
        Owns::Changed { failed } => event["first_failure"] = json!(failed),
        Owns::OldCheck => event["old_check"] = json!(true),
        Owns::Units { units, among } => {
            event["units"] = json!(units);
            event["among"] = json!(among);
        }
    }
    event
}

/// The command that opens the fix: a new change of the owner's intent that names it.
pub(crate) fn fix_command(record: &ChangeRecord) -> String {
    format!(
        "bay start {} --fixes {}",
        record.intent.reference, record.id
    )
}

/// The line the owner's session is told: what the red is ([`said`]), then the fix to run.
#[must_use]
pub fn with_fix(said: &str, fix: &str) -> String {
    format!("{said} Fix it: {fix}")
}

/// What the owner's session is told the red is: the check, whether the evidence proves the
/// change broke it or only saw it failing there, and what the red holds.
fn said(red: &Red, owns: &Owns, record: &ChangeRecord) -> String {
    let named = crate::change::shown(&record.intent.reference, &record.id);
    let how = match owns {
        Owns::Red if red.culprit().is_some() && red.passed_by_units() => {
            "broke it: the units that fail on it did not fail on the merge before it".to_owned()
        }
        Owns::Red if red.culprit().is_some() => {
            "broke it: the check passed on the merge before it and failed on it".to_owned()
        }
        Owns::Red | Owns::Range { among: 0 } => {
            "is where it was first seen failing, not a proven cause".to_owned()
        }
        Owns::Range { among } => {
            let place = match among {
                1 => "is the one merge".to_owned(),
                n => format!("is one of {n} merges"),
            };
            let passed = if red.passed_by_units() {
                "its failing units"
            } else {
                "it"
            };
            format!("{place} on its paths since {passed} last passed, not a proven cause")
        }
        Owns::Changed { failed } => format!(
            "changed the check, and no run of the changed check passed before it failed at {}, \
             not a proven cause",
            failed.get(..12).unwrap_or(failed)
        ),
        Owns::OldCheck => {
            "changed the check, and its own run, judged by the check from before it, \
            failed: the next run of the changed check decides, and a fix is due only if that fails"
                .to_owned()
        }
        Owns::SinceChange { among: 0 } => "is where it was first seen failing after another merge \
            changed the check, not a proven cause"
            .to_owned(),
        Owns::SinceChange { among: 1 } => {
            "is the one merge on its paths since the check changed, not a proven cause".to_owned()
        }
        Owns::SinceChange { among } => {
            format!(
                "is one of {among} merges on its paths since the check changed, not a proven cause"
            )
        }
        Owns::Units { units, among } => {
            let more = match units.len() {
                1 => "1 more unit".to_owned(),
                n => format!("{n} more units"),
            };
            let place = match among {
                0 => "is where they were first seen failing".to_owned(),
                1 => "is the one merge on its paths since the failing run before".to_owned(),
                n => format!("is one of {n} merges on its paths since the failing run before"),
            };
            format!("{place}: it now fails on {more}, not a proven cause")
        }
    };
    format!(
        "main is red on {}; your change {named} {how}. Changes on its paths run it before they merge.",
        red.check
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// G1422: a change whose new units count from two landings is told of them all in one event.
    #[test]
    fn a_change_is_told_of_all_its_new_units_in_one_event() {
        let mut owners = vec![("b".to_owned(), Owns::Red)];
        add_units(&mut owners, "b", &["c".to_owned()], 3);
        add_units(&mut owners, "a", &["a".to_owned()], 1);
        add_units(&mut owners, "b", &["a".to_owned()], 2);
        let units = |units: &[&str], among| Owns::Units {
            units: units.iter().map(|&unit| unit.to_owned()).collect(),
            among,
        };
        let told = [
            ("b".to_owned(), Owns::Red),
            ("b".to_owned(), units(&["a", "c"], 3)),
            ("a".to_owned(), units(&["a"], 1)),
        ];
        assert_eq!(owners, told);
    }

    /// G1422: only the merge whose own run was the old check's is told of that run alone: a merge
    /// whose run failed before it is told of its new units as before.
    #[test]
    fn an_old_check_s_run_speaks_for_its_own_merge_alone() {
        let old = mark("b");
        let told = Some(("b".to_owned(), Owns::OldCheck));
        assert_eq!(old_check_owner(Some(&old), &mark("b")), told);
        assert_eq!(old_check_owner(Some(&old), &mark("a")), None);
        assert_eq!(old_check_owner(None, &mark("b")), None);
    }

    /// G1422: the event of an old check's run, which wakes no one, stands for no other event of
    /// its session, and is hidden by none.
    #[test]
    fn an_old_check_s_event_shares_no_session() {
        assert_eq!(shares_a_session(&Owns::OldCheck, false), None);
        assert_eq!(shares_a_session(&Owns::Red, true), None);
        assert_eq!(shares_a_session(&Owns::Red, false), Some(true));
        assert_eq!(
            shares_a_session(&Owns::Range { among: 2 }, true),
            Some(false)
        );
    }

    fn mark(landing: &str) -> Mark {
        Mark {
            landing: landing.to_owned(),
            change: Some(landing.to_owned()),
        }
    }

    /// G634, G630: the marks whose paths meet the check are told, oldest first, with how many;
    /// with none on its paths, the last mark alone, and 0.
    #[test]
    fn the_merges_on_the_paths_are_told_else_the_last() {
        let red = Red {
            check: "suite".to_owned(),
            environment: "local".to_owned(),
            paths: Some(vec!["src/**".to_owned()]),
            landing: "c".to_owned(),
            change: None,
            suspect: None,
            fix: None,
            changed_check: false,
            new_check_failed: false,
            fix_changed_check: false,
            told_only: false,
        };
        let marks = [mark("a"), mark("b"), mark("c")];
        let changed = [
            vec!["src/a.rs".to_owned()],
            vec!["conf/b".to_owned()],
            vec!["src/c.rs".to_owned()],
        ];
        let told = on_paths(&red, marks.iter().zip(&changed), &marks[2]);
        assert_eq!(told, (vec![&marks[0], &marks[2]], 2));
        let off = [
            vec!["conf/a".to_owned()],
            Vec::new(),
            vec!["docs/c.md".to_owned()],
        ];
        let told = on_paths(&red, marks.iter().zip(&off), &marks[2]);
        assert_eq!(told, (vec![&marks[2]], 0));
    }

    /// G630, G1422: a unit the first failure did not fail is new at its first failure, since the
    /// failing run before; one that passed at a later landing is not told, and is new again when it
    /// fails after that.
    #[test]
    fn a_unit_that_passed_since_is_no_new_unit() {
        let units = |names: &[&str]| Some(names.iter().map(|&name| name.to_owned()).collect());
        let new = |since, at, names: &[&str]| NewUnits {
            since,
            at,
            units: names.iter().map(|&name| name.to_owned()).collect(),
        };
        let failed: Vec<Option<Vec<String>>> =
            vec![units(&["a"]), units(&["b"]), None, units(&["a", "c"])];
        assert_eq!(
            new_units(&failed, |_, _| false),
            [new(0, 1, &["b"]), new(1, 3, &["c"])]
        );
        // `b` passed at landing 2: only `c` is told.
        assert_eq!(
            new_units(&failed, |at, unit| at == 2 && unit == "b"),
            [new(1, 3, &["c"])]
        );
        // `a` passed at landing 2 and failed again at 3.
        assert_eq!(
            new_units(&failed, |at, unit| at == 2 && unit == "a"),
            [new(0, 1, &["b"]), new(1, 3, &["c"]), new(2, 3, &["a"])]
        );
    }

    /// G1051: after a merge that changed the check, that merge is told it changed it, with the
    /// first failure, and the merges on the check's paths after it are told as a range; with none
    /// on its paths, the changer alone (G1077), or the first failure and 0 when the changer has no
    /// change. A mark of the changer's own change is not told twice.
    #[test]
    fn a_change_of_the_check_is_told_apart_from_the_merges_after_it() {
        let red = Red {
            check: "suite".to_owned(),
            environment: "local".to_owned(),
            paths: Some(vec!["src/**".to_owned()]),
            landing: "c".to_owned(),
            change: None,
            suspect: None,
            fix: None,
            changed_check: false,
            new_check_failed: false,
            fix_changed_check: false,
            told_only: false,
        };
        let added = mark("a");
        let after = [mark("b"), mark("c")];
        let on = [vec!["conf/b".to_owned()], vec!["src/c.rs".to_owned()]];
        let told = changed_told(&red, &added, after.iter().zip(&on), &after[1]);
        assert_eq!(
            told,
            vec![
                (
                    "a".to_owned(),
                    Owns::Changed {
                        failed: "c".to_owned()
                    }
                ),
                ("c".to_owned(), Owns::SinceChange { among: 1 }),
            ]
        );
        // G1077: none on the check's paths: the changer alone, unless it has no change.
        let off = [vec!["conf/b".to_owned()], vec!["docs/c.md".to_owned()]];
        let told = changed_told(&red, &added, after.iter().zip(&off), &after[1]);
        assert_eq!(
            told,
            vec![(
                "a".to_owned(),
                Owns::Changed {
                    failed: "c".to_owned()
                }
            )]
        );
        let pushed = Mark {
            landing: "a".to_owned(),
            change: None,
        };
        let told = changed_told(&red, &pushed, after.iter().zip(&off), &after[1]);
        assert_eq!(told, vec![("c".to_owned(), Owns::SinceChange { among: 0 })]);
        let same = Mark {
            landing: "b".to_owned(),
            change: Some("a".to_owned()),
        };
        let told = changed_told(&red, &added, [(&same, &on[1])].into_iter(), &same);
        assert_eq!(
            told,
            vec![(
                "a".to_owned(),
                Owns::Changed {
                    failed: "b".to_owned()
                }
            )]
        );
    }

    /// G1268: one event of a red tells a session: the newest that names its change alone, else the
    /// newest. Another session, another red and a culprit each have their own.
    #[test]
    fn a_session_is_told_a_red_by_one_event() {
        let range = |session: &'static str| Some((session, false));
        let named = |session: &'static str| Some((session, true));
        assert_eq!(leads(&[range("a"), range("b"), range("a")]), [2, 1, 2]);
        assert_eq!(leads(&[named("a"), range("a"), range("a")]), [0, 0, 0]);
        assert_eq!(leads(&[range("a"), None, range("a")]), [2, 1, 2]);
        assert_eq!(leads::<&str>(&[None, None]), [0, 1]);
    }

    /// G930: a live runner that serves the red's environment tells it, whatever a runner that
    /// does not serve it weighs; with none live, the reader does.
    #[test]
    fn a_red_is_told_by_a_live_runner_that_serves_it_never_by_one_that_does_not() {
        let red = Red {
            check: "suite".to_owned(),
            environment: "local".to_owned(),
            paths: None,
            landing: "c".to_owned(),
            change: None,
            suspect: None,
            fix: None,
            changed_check: false,
            new_check_failed: false,
            fix_changed_check: false,
            told_only: false,
        };
        let weight = |runner: &str| crate::bisect::rendezvous("suite", "local", runner);
        let heavier = ["b", "c", "d", "e", "f", "g", "h", "i"]
            .into_iter()
            .find(|runner| weight(runner) > weight("a"))
            .unwrap();
        let presence = |runner: &str, environment: &str| json!({"executor": runner, "environments": {"source": "declared", "declared": [environment]}});
        let live = [presence("a", "local"), presence(heavier, "other")];
        assert_eq!(teller(&red, heavier, &live), "a");
        assert_eq!(teller(&red, "a", &live), "a");
        let both = [presence("a", "local"), presence(heavier, "local")];
        assert_eq!(teller(&red, "a", &both), heavier);
        assert_eq!(teller(&red, "a", &[]), "a");
    }
}
