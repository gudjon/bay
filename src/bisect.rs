//! G244d: culprit finding on a red post check, by first-parent bisection with a rerun at the
//! suspect (the prior art: a trunk-wide test service that finds the breaking change by
//! bisecting the landed range, and runs the suspect again before it names it).
//!
//! A post check (`stage = "post"`, G91) that tests only some trunk tips leaves a [`Suspect`]
//! range: the landings after its newest pass up to its first failure. Off by default, with
//! `[runner] bisect_post = true` in `.bay/config.toml` at trunk, an executor pass narrows it:
//!
//! - Only a red check whose range holds more than one landing, with a pass below it (in the
//!   `[red] window`, or past it down to `[red] reach`) or a base not run yet,
//!   on a box that serves the check's environment (`bay.checkEnvironment`), and only when the
//!   check's `producers` list, if any, names this box's producer.
//! - (A load-run finding: a post check failed on its first runs, after the merge that
//!   broke it, so its range had no good end, and no culprit or undo came): a range with no pass
//!   below it is run once on its base, its oldest landing (the one that added the check, or the
//!   oldest read), as a change of nothing on it under that landing's own policy. A pass there is
//!   the range's good end, and the next pass bisects above it. A failure there makes the red the
//!   check's own (`crate::red`): no merge is bisected or named.
//! - G627 (seen 2026-11-02: a canary merge and a card merge were each named the
//!   culprit of a flaky test on one failing record): a range of one landing whose culprit stands
//!   on fewer than two records of the check in its tree takes the rerun at the suspect too, so
//!   a flaky first failure is found before it holds the line.
//! - It runs the check on the range's midpoint landing, first parent, through the same adapter
//!   and sandbox path as every check (`crate::check::run_all`): the policy and adapter at the
//!   landing's first parent, the landing's own tree, every path required. Each run is ordinary
//!   post evidence, signed by this box's producer key outside the sandbox and
//!   pushed on its notes ref; its body carries `bisect`, the range it was run for.
//! - A failure keeps the older half, a pass the newer one. Anything else is no verdict, and no
//!   pass runs that landing again: the next step runs the landing nearest the midpoint that this
//!   box never ran, as `git bisect skip` passes one by (G1020). With none left, the bisect stops
//!   `undecided`, and the plan says why once, with no run.
//! - At one landing left, it runs the check there once more. A second failure confirms it: the
//!   pass below and the failure pin it, so the red judgement (`crate::red`) names it `culprit`
//!   and it owns the red. A pass makes that landing `flaky`, which decides nothing: the range
//!   widens again, and no culprit is named.
//! - At most ⌈log2(n)⌉ + 1 runs for a range of n landings.
//! - G1004 (a load-run finding, 2026-12-01: a red batch of 16 named its culprit in 4 or 5 runs
//!   one after the other, 179 s of the 272 s from the bad landing to its undo): a box whose
//!   runner runs k = `[runner] parallel_checks` checks at once (`Repo::parallel_checks`) runs
//!   a round of k probes side by side, at the landings nearest the k points that split the
//!   others into k + 1 equal parts, each one this box never ran. The lowest failure of the round
//!   keeps the landings up to it, and the highest pass below that failure the landings above
//!   it; a pass above a failure of the same round decides nothing. At most ⌈log_{k+1}(n)⌉
//!   rounds, then the rerun at the suspect. k = 1 is the bisection above, one probe a round.
//! - G1147 (seen 2026-12-12: a merge changed every check's adapter, the
//!   new check failed on it, and the red called itself the check's own, while the merge that
//!   broke the code sat below it): when the new check failed on the merge that changed it and
//!   merges lie between it and the old check's pass (`crate::red`, `old_unrun`), the old check
//!   runs once on it as a bisect step: its first parent's policy, its own tree. A failure there
//!   moves the range below the change, and the next pass bisects it; a pass leaves the red with
//!   the change.
//! - G857: of the live runners that serve the check's environment, one bisects a red: the one
//!   that runs the check on main's tip (G822). Another bisects it once that one's presence reads
//!   stale, or no producer answered the check in the range for twice its timeout.
//!
//! - G1433 (seen 2027-01-01: a bisect of 657 s, while the repair of its red landed; 27 of the 84
//!   bisects of that week ran over 60 s): before each step after its first, a bisect reads main and the
//!   evidence again, and stops `ended` once main holds the red no more. It names no culprit: a
//!   check that passes on main holds no merge and needs no undo.
//!
//! Nothing is stored but the evidence: the culprit is judged from the records on each read.
//!
//! #123: the runner's post work is planned here ([`plan`]) and run elsewhere (`crate::executor`)
//! as [`Piece`]s, one environment each: a post check on main's tip, the warm runs, or the
//! bisects of red post checks. A pass plans at most one piece for each environment this box
//! serves and no running piece holds, so the post work of different environments runs side by
//! side, and the work of one environment runs one piece at a time.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::check::{self, Candidate};
use crate::evidence::{self, CheckId, EvidenceRecord, Verdict};
use crate::git::Git;
use crate::red::{Mark, Red, Suspect};
use crate::registry::Registry;
use crate::repo::Repo;
use crate::signing::{Keys, Signer};

/// A bisect's outcome when the range narrowed to one landing that failed twice.
pub const CULPRIT: &str = "culprit";

/// A bisect's outcome when main ended its red meanwhile (G1433).
pub const ENDED: &str = "ended";

/// The post work one pass plans ([`plan`]).
pub struct Plan {
    /// What needs no run, by kind (`post`, `warm` or `bisect`): a stage's fault as
    /// `{"error": why}`, or the bisects that cannot run here.
    pub rows: Vec<(&'static str, Value)>,
    /// The pieces to run, at most one for each environment.
    pub pieces: Vec<Piece>,
}

/// One piece of post work, in one environment, run on its own thread ([`Piece::run`]).
pub struct Piece {
    /// The environment the piece runs checks of.
    pub environment: String,
    /// `post`, `warm` or `bisect`: the kind of its rows.
    pub kind: &'static str,
    job: Job,
    keys: Keys,
    writer: Writer,
}

/// One post check on main's tip, asked what changed since `since`, and its `rerun` units.
struct TipRun {
    id: CheckId,
    tip: String,
    since: String,
    /// G1421: where the paths the run is asked about start ([`range_start`]).
    from: String,
    post: Value,
    rerun: Vec<String>,
}

enum Job {
    /// A post check on main's tip.
    Tip(Box<TipRun>),
    /// Each of `ids`, an observed pre check, as a candidate of no change on `tip`.
    Warm { tip: String, ids: Vec<CheckId> },
    /// The bisect of each red post check.
    Bisect(Vec<Red>),
}

impl Piece {
    /// G981: the checks the piece runs, by id.
    #[must_use]
    pub fn checks(&self) -> Vec<String> {
        match &self.job {
            Job::Tip(run) => vec![run.id.id.clone()],
            Job::Warm { ids, .. } => ids.iter().map(|id| id.id.clone()).collect(),
            Job::Bisect(reds) => reds.iter().map(|red| red.check.clone()).collect(),
        }
    }

    /// Runs the piece: an array of what each of its runs did, or `{"error": why}` for a fault
    /// that ends it. A fault is reported, never fatal to the runner.
    #[must_use]
    pub fn run(self, repo: &Repo) -> Value {
        let Self {
            environment,
            job,
            keys,
            writer,
            ..
        } = self;
        let mut reports = Vec::new();
        match job {
            Job::Tip(run) => {
                let TipRun {
                    id,
                    tip,
                    since,
                    from,
                    post,
                    rerun,
                } = *run;
                // One check's fault is that check's, said in its row.
                let verdict = match run_at(
                    repo,
                    &keys,
                    &writer,
                    (&id, ("post", post)),
                    (&tip, Some((&since, &from)), &rerun),
                    Under::FirstParent,
                ) {
                    Ok(Ok(answer)) => answer.word(),
                    Ok(Err(why)) | Err(why) => json!({"not_run": why}),
                };
                reports.push(json!({"check": id.id, "environment": environment, "tip": tip, "verdict": verdict}));
            }
            Job::Warm { tip, ids } => {
                for id in ids {
                    let verdict = match run_at(
                        repo,
                        &keys,
                        &writer,
                        (&id, ("warm", json!({"tip": tip}))),
                        (&tip, None, &[]),
                        Under::Itself,
                    ) {
                        Ok(Ok(answer)) => answer.word(),
                        Ok(Err(why)) => json!({"not_run": why}),
                        Err(why) => return json!({"error": why}),
                    };
                    reports.push(json!({"check": id.id, "environment": id.environment, "tip": tip, "verdict": verdict}));
                }
            }
            Job::Bisect(reds) => {
                for (at, red) in reds.iter().enumerate() {
                    let Some(suspect) = &red.suspect else {
                        continue;
                    };
                    // G1433: the bisects before this one took their time.
                    if at > 0 && over(repo, &keys, red) {
                        reports.push(json!({"check": red.check, "environment": red.environment,
                            "outcome": ENDED, "culprit": null, "tested": [], "runs": 0}));
                        continue;
                    }
                    match bisect(repo, &keys, &writer, red, suspect) {
                        Ok(report) => reports.push(report),
                        Err(why) => return json!({"error": why}),
                    }
                }
            }
        }
        Value::Array(reports)
    }
}

/// What one stage plans: its rows that need no run, and its pieces.
type Planned = (Vec<Value>, Vec<Piece>);

/// One stage of the post work, given the environments it may not plan a piece in.
type Stage = fn(&Repo, &BTreeSet<String>, &mut Fresh) -> Result<Planned, String>;

/// G860 (a fleet measurement, 2026-11-22: a runner's post pass fetched main twice, the registry
/// and the evidence notes once a stage, milliseconds apart): what a plan read from the remote,
/// read once for all its stages. Each stage reads main, the registry and the notes as the first
/// stage that needed them fetched them.
#[derive(Default)]
struct Fresh {
    tip: Option<String>,
    registry: bool,
    evidence: bool,
    presences: bool,
    /// G932: the presences that were members when the plan's fetch brought them ([`Fresh::live`]).
    live: Option<Vec<Value>>,
}

impl Fresh {
    /// Main's tip on the remote: fetched by the plan's first stage that reads it.
    fn tip(&mut self, repo: &Repo) -> Result<String, String> {
        if let Some(tip) = &self.tip {
            return Ok(tip.clone());
        }
        let tip = repo.fetch_trunk().map_err(|error| error.message())?;
        self.tip = Some(tip.clone());
        Ok(tip)
    }

    /// The registry, fetched once for the plan.
    fn registry(&mut self, repo: &Repo) {
        if !std::mem::replace(&mut self.registry, true) {
            repo.fetch_registry();
        }
    }

    /// Every other writer's evidence notes, fetched once for the plan, and with `presences` the
    /// runners' presences in the same fetch (G822).
    fn evidence(&mut self, repo: &Repo, keys: &Keys, presences: bool) {
        if self.evidence && (self.presences || !presences) {
            return;
        }
        let more = if presences {
            vec![crate::presence::refspec()]
        } else {
            Vec::new()
        };
        repo.fetch_evidence_with(keys, &more);
        self.evidence = true;
        self.presences |= presences;
        if presences {
            self.live = Some(crate::presence::members(&repo.git, repo.config.lease()));
        }
    }

    /// G932 (seen 2026-11-27: a runner ran a post check of 640-700 s on every tip its
    /// owner ran it on too): the runners' presences that read live, judged as the plan's fetch
    /// brought them. A stage judges its checks up to a minute after that
    /// fetch, by when every peer's last beat in it read stale, so the runner elected itself to
    /// every check its peers owned. A plan that fetched no presences reads the store now. G940:
    /// a peer counts while it is a member ([`crate::presence::members`]), for its lease, since
    /// its presence can reach this store a minute late.
    fn live(&self, repo: &Repo) -> Vec<Value> {
        self.live
            .clone()
            .unwrap_or_else(|| crate::presence::members(&repo.git, repo.config.lease()))
    }
}

/// #123: the post work this pass starts, after its queue's work, in the environments none of
/// `busy` (the environments of the pieces still running) names. Its stages, in order: the
/// runner's own post checks on main's tip ([`tips`]), the warm runs ([`warm`]), and the culprit
/// of a red post check ([`culprits`]); a stage plans no piece in an environment an earlier one
/// took. A stage's fault is its row, and the stages after it wait for the next pass.
#[must_use]
pub fn plan(repo: &Repo, busy: &BTreeSet<String>) -> Plan {
    let stages: [(&'static str, Stage); 3] = [("post", tips), ("warm", warm), ("bisect", culprits)];
    let mut plan = Plan {
        rows: Vec::new(),
        pieces: Vec::new(),
    };
    let mut fresh = Fresh::default();
    for (kind, stage) in stages {
        let mut taken = busy.clone();
        taken.extend(plan.pieces.iter().map(|piece| piece.environment.clone()));
        match stage(repo, &taken, &mut fresh) {
            Ok((rows, pieces)) => {
                if !rows.is_empty() {
                    plan.rows.push((kind, Value::Array(rows)));
                }
                plan.pieces.extend(pieces);
            }
            Err(why) => {
                plan.rows.push((kind, json!({"error": why})));
                break;
            }
        }
    }
    plan
}

/// Whether this box serves the environment of at least one of `policy`'s post checks that none
/// of `taken` names.
fn serves_a_post_check(
    policy: &crate::policy::Policy,
    served: &check::Served,
    taken: &BTreeSet<String>,
) -> bool {
    !post_checks(policy, served, taken).is_empty()
}

/// `policy`'s post checks this box runs ([`check::Served::runs`]) whose environment none of
/// `taken` names.
fn post_checks<'a>(
    policy: &'a crate::policy::Policy,
    served: &check::Served,
    taken: &BTreeSet<String>,
) -> Vec<&'a crate::policy::CheckEntry> {
    policy
        .checks
        .iter()
        .filter(|entry| {
            entry.stage == crate::policy::Stage::Post
                && served.runs(entry)
                && !taken.contains(&entry.environment)
        })
        .collect()
}

/// Whether this box serves the environment of at least one post check of
/// the policy at `commit`. A box that serves none judges nothing for post work.
pub(crate) fn serves_post_work(git: &Git, commit: &str) -> bool {
    match crate::policy::load_at(git, commit) {
        Ok(Some(policy)) => {
            serves_a_post_check(&policy, &check::Served::read(git), &BTreeSet::new())
        }
        Ok(None) | Err(_) => false,
    }
}

/// The runner's own post checks (`[runner] post`): after its queue's work, each post check of the
/// policy at main's newest tip's first parent runs once on that tip when this box serves its
/// environment, holds no record of it there yet, no other producer answered it there
/// ([`answered_elsewhere`], G625), and no other live runner runs it ([`left_to`], G822). One run
/// answers every landing since the last run's tip: a pass,
/// or a red the red judgement (`crate::red`) ranges and `[runner] bisect_post` narrows. A red check
/// runs again on each new tip (G492), and its request names `rerun`: the units that failed in its
/// newest failing record (G540). One piece for each environment none of `taken` names: its first
/// check in the order [`in_turn`] gives. G951: a machine that could not run a check lately
/// leaves it to the others, and no runner elects it ([`electors`]).
#[allow(clippy::too_many_lines)]
fn tips(repo: &Repo, taken: &BTreeSet<String>, fresh: &mut Fresh) -> Result<Planned, String> {
    if !repo.config.post_tips() {
        return Ok((Vec::new(), Vec::new()));
    }
    let git = &repo.git;
    let tip = fresh.tip(repo)?;
    let Ok(base) = rev(git, &format!("{tip}^1")) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let Some(policy) = crate::policy::load_at(git, &base).map_err(String::from)? else {
        return Ok((Vec::new(), Vec::new()));
    };
    let served = check::Served::read(git);
    // (Seen 2026-10-28: runners that serve no post check's environment
    // spent 140-166 s of every pass here, fetching evidence and judging main in full, and a new
    // change waited for that pass to end before any runner visited it): a box that can run none
    // of the policy's post checks, or whose every such environment runs a piece, reads nothing.
    let entries = post_checks(&policy, &served, taken);
    if entries.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let keys = Keys::load(git);
    fresh.registry(repo);
    fresh.evidence(repo, &keys, true);
    let registry = Registry::current(git)?;
    let tree = tree_of(git, &tip)?;
    let writer = Writer::of(git, &keys, registry.as_ref())?;
    // Seen (2026-10-28: a scripts check stayed red for three hours after both of its
    // causes were fixed in files off its paths, and every change on its paths waited on it): a
    // red check runs again on each new tip, first (after a check starved for half the red
    // window, G582), even when nothing on its paths changed, so a fix that landed anywhere can
    // clear it.
    //
    // E39 (seen 2026-10-29: once a fix named a Python check's owner, its next post runs
    // asked about one landing alone and named no failed unit, so five known failing units went
    // unrun): a check whose fix waits for its run (`pending_fix`) is asked what a red check is
    // asked, so the run that answers the fix runs the failing units.
    let reds = crate::red::standing(git, &tip, registry.as_ref()).unwrap_or_default();
    let red_of = |entry: &crate::policy::CheckEntry| {
        reds.iter()
            .find(|red| red.check == entry.id && red.environment == entry.environment)
    };
    let trust = (&writer, &policy);
    let landings = main_line(git, registry.as_ref(), &tip);
    // Read once a pass, when the first check asks.
    let read = std::cell::OnceCell::new();
    let diffs =
        || -> &[crate::policy::Landed] { read.get_or_init(|| landed_line(git, &tip, &landings)) };
    let (entries, ran) = in_turn(
        git,
        (registry.as_ref(), trust),
        (&tip, &landings, &diffs),
        entries,
        &reds,
    );
    // The tip's records, which the line holds; a line bay could not read is read here again, so
    // its fault is told.
    let here = match landings.first() {
        Some((_, noted)) => std::sync::Arc::clone(noted),
        None => std::sync::Arc::new(Noted::of(
            git,
            registry.as_ref(),
            evidence::records_for(git, &tree)?,
        )?),
    };
    let elsewhere = answered_elsewhere(trust, &entries, (&tip, &here));
    let live = fresh.live(repo);
    let now = crate::presence::reader_now();
    let landed = git
        .run(&["log", "-1", "--format=%ct", &tip])
        .ok()
        .and_then(|time| time.trim().parse::<u64>().ok());
    let machine = crate::live::machine(git).ok();
    let mut pieces: Vec<Piece> = Vec::new();
    let span = RAN_SPAN.min(repo.config.red_reach());
    for entry in entries {
        if pieces
            .iter()
            .any(|piece| piece.environment == entry.environment)
        {
            continue;
        }
        let id = CheckId::new(&entry.id, &entry.environment);
        if writer.records(git, &tree, &id)? > 0 || elsewhere.contains(&id) {
            continue;
        }
        let last = ran.get(&(entry.id.clone(), entry.environment.clone()));
        // G1133: a check with an interval waits it out, unless it is red.
        if red_of(entry).is_none() && in_interval(git, entry, last, &landings, now) {
            continue;
        }
        let unable = unable_machines(
            &landings,
            &id,
            (&writer.name, machine.as_deref()),
            &live,
            now,
        );
        let Some(electors) = electors(entry, machine.as_deref(), &live, &unable) else {
            continue;
        };
        let due = || overdue(git, &policy, entry, (&tip, &diffs), now);
        // G1409: how many landings lie past the check's last answer: all of them with none.
        let since_answer = last
            .and_then(|last| last.answered)
            .unwrap_or(landings.len());
        let turn = own_turn(span);
        let late = || {
            red_of(entry).is_none()
                && since_answer >= span
                && landings
                    .get(span - turn)
                    .and_then(|(commit, _)| crate::red::landed_at(git, commit))
                    .is_some_and(|at| at.saturating_add(entry.timeout_s) <= now)
        };
        let slow = slower(
            &landings,
            entry,
            (&keys.executor_name, &writer.name),
            &electors,
        );
        if left_to(
            entry,
            (&keys.executor_name, &electors, &slow),
            last,
            (landed, now),
            (due, late),
        )
        .is_some()
        {
            continue;
        }
        // A check no worker answered here lately waits, and this pass runs the
        // next one; a red check waits less (G573).
        if waits_for_a_worker(repo, &id, red_of(entry).is_some()).is_some() {
            continue;
        }
        // G439: not run when nothing in the range it is asked about wakes it.
        let (since, failing) = asked(
            git,
            registry.as_ref(),
            red_of(entry),
            (last, &landings),
            (&tip, &id),
        )?;
        // G1409: a check its paths seldom wake runs before its last answer leaves the span, woken or
        // not: the green tip reads back to that answer and names none past its reach (`[red]
        // reach`), and a policy change no longer runs each check on the way.
        let unrun = since_answer >= turn;
        if red_of(entry).is_none() && !unrun {
            let to_since = diffs()
                .iter()
                .position(|landed| landed.commit == since)
                .and_then(|at| diffs().get(..=at));
            if to_since.is_some_and(|line| !policy.waits(git, entry, line)) {
                continue;
            }
        }
        let from = range_start(git, &policy, entry, (&since, diffs()));
        let (post, rerun) = post_request(failing.units, &tip);
        let from = if rerun.is_empty() {
            // Run since its last answer, and answered nothing there.
            let unanswered =
                last.is_some_and(|last| last.answered.is_none_or(|answered| last.ago < answered));
            last_woken(git, entry, diffs(), (from, unanswered))
        } else {
            from
        };
        // One post check an environment a pass: the next pass plans the next (#123).
        pieces.push(Piece {
            environment: entry.environment.clone(),
            kind: "post",
            job: Job::Tip(Box::new(TipRun {
                id,
                tip: tip.clone(),
                since,
                from,
                post,
                rerun,
            })),
            keys: keys.clone(),
            writer: writer.clone(),
        });
    }
    Ok((Vec::new(), pieces))
}

/// G1421: the commit from which a post run of `entry` is asked what changed, when it last answered
/// on `since`: `since` itself, or its first parent when that landing changed the check. The answer
/// there is the old check's ([`crate::policy::Policy::waits`]), so the new check is asked about that
/// landing too: the path that wakes it is in no later landing.
fn range_start(
    git: &Git,
    policy: &crate::policy::Policy,
    entry: &crate::policy::CheckEntry,
    (since, line): (&str, &[crate::policy::Landed]),
) -> String {
    line.iter()
        .find(|landed| landed.commit == since)
        .filter(|landed| policy.redefines(git, entry, landed))
        .and_then(|landed| landed.parent.clone())
        .unwrap_or_else(|| since.to_owned())
}

/// G1424: how many landings [`last_woken`] reads past the line of a pass.
const WOKEN_REACH: usize = 1000;

/// G1424: `from`, or an older start when no landing after it woke `entry`: the first parent of the
/// newest landing that did. A landing that edits only the check's policy entry owes it a run, and so
/// does a check no landing woke for a span (G1409); an adapter that picks its tests by changed paths
/// picks none there, answers nothing, and would be asked the same on every tip after. A landing that
/// changed one of its adapter's paths counts too, until a run there answered nothing (`unanswered`).
/// After such a run the whole line is asked, when a landing of it woke the check: the newest may
/// have changed a path the adapter has no test for. `from` stays when no landing in reach woke the
/// check.
fn last_woken(
    git: &Git,
    entry: &crate::policy::CheckEntry,
    line: &[crate::policy::Landed],
    (from, unanswered): (String, bool),
) -> String {
    let Some(oldest) = line.last() else {
        return from;
    };
    // The range ends before the landing `from`.
    let start = match line.iter().position(|landed| landed.commit == from) {
        Some(start) => start,
        None if oldest.parent.as_ref() == Some(&from) => line.len(),
        None => return from,
    };
    let (asked, before) = line.split_at(start);
    if asked.iter().any(|landed| {
        entry.wakes(&landed.changed)
            || !unanswered && crate::policy::any_covers(&entry.adapter, &landed.changed)
    }) {
        return from;
    }
    let woke = |landed: &&crate::policy::Landed| entry.wakes(&landed.changed);
    let held = before.iter().find(woke);
    if held.is_some() && unanswered {
        return oldest.parent.as_ref().unwrap_or(&oldest.commit).clone();
    }
    held.cloned()
        .or_else(|| {
            let reach = WOKEN_REACH.to_string();
            let args = ["rev-list", "--first-parent", "--max-count", &reach];
            let older = git.run(&[&args[..], &[oldest.parent.as_deref()?]].concat());
            let older: Vec<&str> = older.as_deref().ok()?.lines().collect();
            landings_of(git, &older).iter().find(woke).cloned()
        })
        .and_then(|landed| landed.parent)
        .unwrap_or(from)
}

/// G1421: each path a landing of main after `from`, up to `tip`, changed, sorted. A path one landing
/// changed and a later one put back is in it: each landing owes the check its run
/// ([`crate::policy::Policy::waits`]), and the two ends show no change.
fn changed_since(git: &Git, from: &str, tip: &str) -> Result<Vec<String>, String> {
    let line = git
        .run(&[
            "log",
            "--first-parent",
            "--format=%H %P",
            &format!("{from}..{tip}"),
        ])
        .map_err(|error| error.message())?;
    let pairs: Vec<(&str, &str)> = line
        .lines()
        .filter_map(|row| {
            let mut ids = row.split(' ');
            Some((ids.next()?, ids.next()?))
        })
        .collect();
    let paths: BTreeSet<String> = check::changed_paths_many(git, &pairs)?
        .into_iter()
        .flatten()
        .collect();
    Ok(paths.into_iter().collect())
}

/// What a post run of `id` on `tip` is asked: the landing it asks what changed since, and the
/// units a red check runs again. `last` is where this box last ran it ([`last_runs`]).
///
/// G439 (seen 2026-10-28): a post run on the tip was asked about the tip's last
/// landing alone, so a check whose adapter picks its tests by changed paths ran nothing
/// ("collected 0 of 1") unless that one landing touched them. It is asked what changed since
/// this box last answered it; with no answer here, the whole span.
///
/// G495 (seen 2026-10-29: once red, a Python check answered "collected 0 of 1" on
/// four tips in a row, so it could never pass again): a red check's last record is the previous
/// tip, often a run that collected nothing, so the range was one landing and an adapter that
/// picks its tests by changed paths ran none of the failing ones. A red check is asked what
/// changed since its newest pass before the failure, a range that holds the paths that chose
/// the failing tests; with no pass in the window, the whole span.
///
/// G629 (seen 2026-11-02: after its red, a Python check ran 2,073 units on each new
/// tip, in 627-645 s, because the culprit's paths stayed in every tip's range and picked a whole
/// service): a red check whose newest failing run was asked its failed units again and answered
/// each one is asked what changed since that run's landing. That run already tested the range
/// before it; this one runs the failed units ([`post_request`]) and what the landings after it
/// wake. Not after a run there that found every asked unit gone and ran none ([`all_gone`]).
fn asked(
    git: &Git,
    registry: Option<&Registry>,
    red: Option<&Red>,
    (last, line): (Option<&LastRun>, &[Landing]),
    (tip, id): (&str, &CheckId),
) -> Result<(String, Failing), String> {
    let failing = match red {
        Some(red) => failing(git, registry, red, id)?,
        None => Failing::default(),
    };
    let since = match red {
        Some(red) => match (&red.suspect, failing.answered_rerun) {
            (Some(suspect), true) if !all_gone(line, &suspect.newest_failed.landing, id) => {
                suspect.newest_failed.landing.clone()
            }
            (suspect, _) => suspect
                .as_ref()
                .and_then(|suspect| suspect.passed.as_ref())
                .map_or_else(|| span_start(git, tip), |passed| Ok(passed.landing.clone()))?,
        },
        // G1091: since its last answer, not its last run.
        None => last.and_then(|last| last.answered).map_or_else(
            || span_start(git, tip),
            |answered| rev(git, &format!("{tip}~{answered}")),
        )?,
    };
    Ok((since, failing))
}

/// (Seen 2026-11-29: to move a check to a new runner, its owners wanted
/// one pass from that runner first, and no act gave "this check, this tip, this runner, once":
/// the post election (G822) gave the check to the old runner on every tip while it was live, and
/// G625 left a tip one producer answered to it). The post check `check` on `tip` (main's tip
/// when `None`), run once by this runner as its producer, outside the election and G625: asked
/// what a check never answered here is asked, and a red check its failed units. It writes one
/// record, read by every runner as any record is, and changes no runner's claims.
///
/// # Errors
///
/// Why it cannot run: `tip` is not on main's first-parent line, the policy there names no such
/// post check, this runner serves none of its environments, this shell does not set a variable
/// the check declares in `env` (G1071), or this runner runs it now.
pub fn named(repo: &Repo, check: &str, tip: Option<&str>) -> Result<Piece, String> {
    let git = &repo.git;
    let main = repo.fetch_trunk().map_err(|error| error.message())?;
    let tip = match tip {
        Some(tip) => rev(git, &format!("{tip}^{{commit}}"))?,
        None => main.clone(),
    };
    if !on_main_line(git, &tip, &main)? {
        return Err(format!(
            "{tip} is not on main's first-parent line: post checks run on the merges of main"
        ));
    }
    let base = rev(git, &format!("{tip}^1"))?;
    let Some(policy) = crate::policy::load_at(git, &base).map_err(String::from)? else {
        return Err(format!("no policy at {base}, the parent of {tip}"));
    };
    let entries: Vec<&crate::policy::CheckEntry> = policy
        .checks
        .iter()
        .filter(|entry| entry.id == check && entry.stage == crate::policy::Stage::Post)
        .collect();
    if entries.is_empty() {
        return Err(format!(
            "the policy at {base}, the parent of {tip}, names no post check {check}"
        ));
    }
    let served = check::Served::read(git);
    let Some(entry) = entries
        .iter()
        .find(|entry| served.serves(&entry.environment))
    else {
        let declared: Vec<&str> = entries
            .iter()
            .map(|entry| entry.environment.as_str())
            .collect();
        return Err(format!(
            "this runner serves no environment of {check}: the policy declares it in {}",
            declared.join(", ")
        ));
    };
    // G1071 (seen 2026-12-06: a named run from a seat's shell, which
    // lacks the variables the runner's service sets, ran the check without them and wrote an
    // infrastructure failure for the tip): a variable the check declares in `env` that this
    // process does not set refuses the run before it reads anything, so no record is written.
    let unset: Vec<&str> = entry
        .env
        .iter()
        .filter(|name| std::env::var_os(name).is_none())
        .map(String::as_str)
        .collect();
    if !unset.is_empty() {
        return Err(format!(
            "this shell does not set {}, which the policy declares in env for {check}: run it in the runner's environment, which sets them",
            unset.join(", ")
        ));
    }
    let keys = Keys::load(git);
    // G981: a run beside this runner's own run of the check would share its scratch.
    let me = crate::presence::members(git, repo.config.lease());
    if me.iter().any(|record| {
        record["executor"].as_str() == Some(keys.executor_name.as_str()) && runs(record, entry)
    }) {
        return Err(format!(
            "this runner runs {check} in {} now; ask again once it ends",
            entry.environment
        ));
    }
    repo.fetch_registry();
    repo.fetch_evidence_with(&keys, &[]);
    let registry = Registry::current(git)?;
    let writer = Writer::of(git, &keys, registry.as_ref())?;
    let reds = crate::red::standing(git, &tip, registry.as_ref()).unwrap_or_default();
    let red = reds
        .iter()
        .find(|red| red.check == entry.id && red.environment == entry.environment);
    let id = CheckId::new(&entry.id, &entry.environment);
    let line = main_line(git, registry.as_ref(), &tip);
    let (since, failing) = asked(git, registry.as_ref(), red, (None, &line), (&tip, &id))?;
    let diffs = landed_line(git, &tip, &line);
    let from = range_start(git, &policy, entry, (&since, &diffs));
    let (post, rerun) = post_request(failing.units, &tip);
    Ok(Piece {
        environment: entry.environment.clone(),
        kind: "post",
        job: Job::Tip(Box::new(TipRun {
            id,
            tip,
            since,
            from,
            post,
            rerun,
        })),
        keys,
        writer,
    })
}

/// Whether `tip` is `main` or a commit of its first-parent line.
fn on_main_line(git: &Git, tip: &str, main: &str) -> Result<bool, String> {
    if tip == main {
        return Ok(true);
    }
    if git
        .run(&["merge-base", "--is-ancestor", tip, main])
        .is_err()
    {
        return Ok(false);
    }
    let after = git
        .run(&["rev-list", "--first-parent", main, &format!("^{tip}")])
        .map_err(|error| error.message())?;
    Ok(after
        .lines()
        .last()
        .is_some_and(|next| rev(git, &format!("{next}^1")).ok().as_deref() == Some(tip)))
}

/// `entries` in the order their post runs come in, and how many landings back this box last
/// recorded each, or another producer answered it ([`last_runs`]): a check no box has answered
/// for half the red window first (G582), then a red check (G492), then the one answered longest
/// ago (G433), then the ones no landing in the red window answers (`crate::red`'s pending).
fn in_turn<'a, 'd>(
    git: &Git,
    (registry, trust): (Option<&Registry>, (&Writer, &crate::policy::Policy)),
    (tip, line, diffs): (&str, &[Landing], &impl Fn() -> &'d [crate::policy::Landed]),
    mut entries: Vec<&'a crate::policy::CheckEntry>,
    reds: &[Red],
) -> (
    Vec<&'a crate::policy::CheckEntry>,
    std::collections::HashMap<(String, String), LastRun>,
) {
    // Seen (2026-10-27, 0.5.29): with one post check a pass and main moving every few
    // minutes, each new tip began again at the policy's first post check, and the later ones never
    // ran. The checks no landing in the red window answers (`crate::red`'s pending) go first.
    let pending: Vec<(String, String)> = crate::red::judged(git, tip, registry)
        .map(|judged| {
            judged
                .pending
                .into_iter()
                .map(|pending| (pending.check, pending.environment))
                .collect()
        })
        .unwrap_or_default();
    // G433 (seen 2026-10-28): a check that only ever answers `unknown` stays pending,
    // so it went first on every tip, and a check in the policy's tail (a Python check, fifth on its
    // box) ran on no tip for eight hours. The check this box ran longest ago goes first; ties
    // keep the rule above.
    let ran = last_runs(git, trust, (line, diffs()), &entries);
    // G582 (seen 2026-10-30: with one runner for its environment and red Python check
    // runs of ~30 min, a scripts check ran on no tip for 49 merges and passed the red window, so a
    // failure there could no longer be ranged): a red check goes first on each new tip, and one
    // piece an environment a pass, so the other checks of its environment starved. A check this
    // box has not answered for half the window goes before a red one, while a run still ranges
    // its gap. Only an order: a window bay cannot read counts as the default.
    let starved_at =
        (crate::red::window(git, tip).unwrap_or(crate::red::DEFAULT_WINDOW) / 2).max(1);
    entries.sort_by_key(|entry| {
        let is_red = reds
            .iter()
            .any(|red| red.check == entry.id && red.environment == entry.environment);
        let pending = pending
            .iter()
            .any(|(check, environment)| *check == entry.id && *environment == entry.environment);
        let ago = ran
            .get(&(entry.id.clone(), entry.environment.clone()))
            .map_or(usize::MAX, |last| last.ago);
        let starved = !is_red && ago >= starved_at;
        (!starved, !is_red, std::cmp::Reverse(ago), !pending)
    });
    (entries, ran)
}

/// The body of a post run on `tip` and the units it asks to run again: none, or, for a red
/// check, the units that failed in the red's newest failing record ([`failing`]). The body names
/// them too, so the record says what its run was asked.
fn post_request(rerun: Vec<String>, tip: &str) -> (Value, Vec<String>) {
    let mut body = json!({"tip": tip});
    if !rerun.is_empty() {
        body["rerun"] = json!(rerun);
    }
    (body, rerun)
}

/// G1061 (seen 2026-12-05: a check's unit existed only while it failed. After its
/// fix landed, each post run was asked that unit again and what changed since the failure; the
/// adapter named the unit gone and ran nothing, so each run was `unknown`, and the red stood on
/// every tip whose landings changed none of the check's paths): whether a run of `id` on a
/// landing of `line` newer than `newest_failed` was asked units again, named each one gone, and
/// ran no unit. The range since the failure then decided nothing, so the next run is asked what
/// changed since the red's last pass (G495). Zero units is never a pass.
fn all_gone(line: &[Landing], newest_failed: &str, id: &CheckId) -> bool {
    line.iter()
        .take_while(|(commit, _)| commit != newest_failed)
        .flat_map(|(_, noted)| &noted.records)
        .any(|record| {
            let asked = strings(
                record
                    .unknown
                    .get("post")
                    .and_then(|post| post.get("rerun")),
            );
            let gone = strings(record.unknown.get(check::GONE));
            record.kind == evidence::KIND_CHECK
                && record.check == *id
                && record.unit_count() == 0
                && !asked.is_empty()
                && asked.iter().all(|unit| gone.contains(unit))
        })
}

/// What a red check's newest failing record says about its next run ([`failing`]).
#[derive(Default)]
struct Failing {
    /// The units that failed, sorted, once each.
    units: Vec<String>,
    /// G629: the record's own run was asked to run units again (`post.rerun`), and the record
    /// answers each of them, as a unit or in `gone`.
    answered_rerun: bool,
}

/// G540 (seen 2026-10-29: a scripts check failed on 3 units, and every later post run
/// asked its adapter only about the files changed since, which no test read, so the red stood):
/// the units that failed in `red`'s newest failing record of `id`, read from the records the red
/// judgement counts at its newest failing landing, and whether that record answered the units
/// its own run was asked again (G629). Empty when that record names no failing unit.
///
/// G1045 (seen 2026-12-04: the newest failing landing of a red held one record, the
/// run before its merge, judged against its base. Its own verdict was a pass, and on main a
/// failure (G677). The next change on the check's paths was asked none of the red's units. Its
/// changed-only run passed on paths that no failing unit read, and that pass cleared the red
/// on main while the failure stood): a record is read by its verdict on main
/// ([`EvidenceRecord::verdict_on_main`]).
fn failing(
    git: &Git,
    registry: Option<&Registry>,
    red: &Red,
    id: &CheckId,
) -> Result<Failing, String> {
    let Some(suspect) = &red.suspect else {
        return Ok(Failing::default());
    };
    let tree = tree_of(git, &suspect.newest_failed.landing)?;
    let records = evidence::counted(git, evidence::records_for(git, &tree)?, registry)?;
    let Some(newest) = records
        .iter()
        .filter(|record| {
            record.kind == evidence::KIND_CHECK
                && record.check == *id
                && record.verdict_on_main() == Verdict::ProductFailure
        })
        .max_by(|one, other| one.at.cmp(&other.at))
    else {
        return Ok(Failing::default());
    };
    let mut units: Vec<String> = newest
        .units
        .iter()
        .filter(|unit| unit.verdict == Verdict::ProductFailure)
        .map(|unit| unit.id.clone())
        .collect();
    units.sort();
    units.dedup();
    let asked = strings(
        newest
            .unknown
            .get("post")
            .and_then(|post| post.get("rerun")),
    );
    let gone = strings(newest.unknown.get(check::GONE));
    let answered_rerun = !units.is_empty()
        && !asked.is_empty()
        && asked
            .iter()
            .all(|unit| gone.contains(unit) || newest.ran(unit));
    Ok(Failing {
        units,
        answered_rerun,
    })
}

/// G815: the units that failed in `red`'s newest failing record ([`failing`]): what a run of
/// its check on a candidate before the merge asks again.
///
/// # Errors
///
/// As [`failing`].
pub(crate) fn red_units(
    git: &Git,
    registry: Option<&Registry>,
    red: &Red,
) -> Result<(CheckId, Vec<String>), String> {
    let id = CheckId::new(&red.check, &red.environment);
    let units = failing(git, registry, red, &id)?.units;
    Ok((id, units))
}

/// The strings of a JSON list; none for anything else.
fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// A landing of main's first-parent line and the check records on its tree ([`main_line`]).
type Landing = (String, std::sync::Arc<Noted>);

/// The check records of a tree, as a runner's pass reads them on main's line.
#[derive(Debug, Default)]
struct Noted {
    /// Without what each check was seen to read (`throughput::FOOTPRINT`) and without the
    /// signature, so none of them can be verified again.
    records: Vec<EvidenceRecord>,
    /// The ids of the `records` that do not verify under the registry.
    unverified: BTreeSet<String>,
}

impl Noted {
    /// The check records of `records`, each verified under `registry` while it is whole.
    ///
    /// # Errors
    ///
    /// A class file cannot be written.
    fn of(
        git: &Git,
        registry: Option<&Registry>,
        mut records: Vec<EvidenceRecord>,
    ) -> Result<Self, String> {
        records.retain(|record| record.kind == evidence::KIND_CHECK);
        let mut noted = Self::default();
        for (mut record, verified) in evidence::tagged(git, records, registry)? {
            if verified == evidence::Verified::Unverifiable {
                noted.unverified.insert(record.id.clone());
            }
            record.unknown.remove(crate::throughput::FOOTPRINT);
            record.signature = None;
            noted.records.push(record);
        }
        Ok(noted)
    }
}

/// What [`noted_on`] read last, for the next pass of this process.
struct Kept {
    /// The store, and the registry its records were verified under ([`Registry::judged_key`]).
    under: (std::path::PathBuf, Option<String>),
    /// Each producer's evidence tip before the read.
    tips: BTreeMap<String, String>,
    trees: std::collections::HashMap<String, std::sync::Arc<Noted>>,
}

/// How many trees' notes [`noted_on`] holds whole at once: all 64 of a line took 1 GB on a store
/// whose checks observe what they read, and most of it stayed with the process.
const READ_AT_ONCE: usize = 4;

/// The check records on each of `trees`, in their order.
///
/// G1287 (a fleet measurement, 2026-12-23: idle runners used a quarter of a core each, all day.
/// Every pass read and parsed all the notes of main's newest 64 landings again, 140 MB on a store
/// whose checks observe what they read): a tree's records are kept from one pass to the next, and
/// only a tree whose note moved since, or one new on the line, is read. A tree with a record that
/// did not verify is not kept: `ssh-keygen` may have failed for a reason of the moment (G731).
///
/// # Errors
///
/// A git fault, an unreadable note, or a class file that cannot be written.
fn noted_on(
    git: &Git,
    registry: Option<&Registry>,
    trees: &[&str],
) -> Result<Vec<std::sync::Arc<Noted>>, String> {
    static KEPT: std::sync::Mutex<Option<Kept>> = std::sync::Mutex::new(None);
    let under = (git.dir().to_path_buf(), registry.map(Registry::judged_key));
    // Before the notes: one that moves while they are read is read again by the next pass.
    let tips = crate::red::evidence_tips(git)?;
    let mut kept = KEPT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut held = kept
        .take()
        .filter(|last| last.under == under)
        .and_then(|mut last| {
            let moved = crate::red::noted_since(git, &last.tips, &tips)?;
            last.trees.retain(|tree, _| !moved.contains(tree));
            Some(last.trees)
        })
        .unwrap_or_default();
    let unread: BTreeSet<&str> = trees
        .iter()
        .copied()
        .filter(|tree| !held.contains_key(*tree))
        .collect();
    if !unread.is_empty() {
        let unread: Vec<&str> = unread.into_iter().collect();
        for some in unread.chunks(READ_AT_ONCE) {
            for (tree, records) in some.iter().zip(evidence::records_for_many(git, some)?) {
                let noted = Noted::of(git, registry, records)?;
                held.insert((*tree).to_owned(), std::sync::Arc::new(noted));
            }
        }
    }
    let noted = trees
        .iter()
        .filter_map(|tree| held.get(*tree).cloned())
        .collect();
    held.retain(|tree, noted| trees.contains(&tree.as_str()) && noted.unverified.is_empty());
    *kept = Some(Kept {
        under,
        tips,
        trees: held,
    });
    Ok(noted)
}

/// Main's newest [`RAN_SPAN`] first-parent landings from `tip`, newest first, each with the
/// check records on its tree ([`noted_on`]). Empty when the line or a note cannot be read, which
/// [`last_runs`] and [`unable_machines`] read as no record, never as no post work.
fn main_line(git: &Git, registry: Option<&Registry>, tip: &str) -> Vec<Landing> {
    let span = RAN_SPAN.to_string();
    let Ok(line) = git.run(&["log", "--first-parent", "-n", &span, "--format=%H %T", tip]) else {
        return Vec::new();
    };
    let landings: Vec<(&str, &str)> = line.lines().filter_map(|l| l.split_once(' ')).collect();
    let trees: Vec<&str> = landings.iter().map(|(_, tree)| *tree).collect();
    let Ok(records) = noted_on(git, registry, &trees) else {
        return Vec::new();
    };
    landings
        .into_iter()
        .map(|(commit, _)| commit.to_owned())
        .zip(records)
        .collect()
}

/// The landings of `line` ([`main_line`]), newest first, each with its first parent, which is the
/// landing before it, and its own diff. A `line` whose records bay could not read is empty, and is
/// read here again from `tip`, without them. Empty when Git cannot read the landings: the runner
/// then runs a check rather than leave it.
fn landed_line(git: &Git, tip: &str, line: &[Landing]) -> Vec<crate::policy::Landed> {
    let line: Vec<String> = if line.is_empty() {
        let span = RAN_SPAN.to_string();
        git.run(&["rev-list", "--first-parent", "--max-count", &span, tip])
            .map(|out| out.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    } else {
        line.iter().map(|(commit, _)| commit.clone()).collect()
    };
    let line: Vec<&str> = line.iter().map(String::as_str).collect();
    landings_of(git, &line)
}

/// The landings `line`, main's first-parent commits in a row, newest first, as [`landed_line`].
fn landings_of(git: &Git, line: &[&str]) -> Vec<crate::policy::Landed> {
    let mut parents: Vec<Option<String>> = line
        .iter()
        .skip(1)
        .map(|commit| Some((*commit).to_owned()))
        .collect();
    if let Some(oldest) = line.last() {
        parents.push(rev(git, &format!("{oldest}^1")).ok());
    }
    let pairs: Vec<(&str, &str)> = line
        .iter()
        .zip(&parents)
        .filter_map(|(commit, parent)| Some((*commit, parent.as_deref()?)))
        .collect();
    let Ok(changed) = check::changed_paths_many(git, &pairs) else {
        return Vec::new();
    };
    // Only the oldest may have no parent, so the diffs are in the order of `line`.
    let mut changed = changed.into_iter();
    line.iter()
        .zip(parents)
        .map(|(commit, parent)| crate::policy::Landed {
            commit: (*commit).to_owned(),
            changed: changed.next().unwrap_or_default(),
            parent,
        })
        .collect()
}

/// How many landings back from the tip this box last recorded each of `entries` (G433), or
/// another producer answered it there ([`answered_elsewhere`], G625), on main's line from the
/// tip (`line`); a check answered on none is absent. With it, where it was last answered
/// (G1091, [`LastRun::answered`]): a record of this box that answered nothing ([`answers`])
/// is a run, so the order of [`in_turn`] counts it, but no answer.
///
/// G1409: another producer's record on a landing is read under the policy that landing was judged
/// by, its first parent's, which `diffs` says changed: read under the tip's, each edit of one
/// check hid what the other runners had answered of every check, and this box ran them all again.
fn last_runs(
    git: &Git,
    (writer, policy): (&Writer, &crate::policy::Policy),
    (line, diffs): (&[Landing], &[crate::policy::Landed]),
    entries: &[&crate::policy::CheckEntry],
) -> std::collections::HashMap<(String, String), LastRun> {
    let mut ran: std::collections::HashMap<(String, String), LastRun> =
        std::collections::HashMap::new();
    let mut judged_by = Some(std::borrow::Cow::Borrowed(policy));
    for (ago, (commit, noted)) in line.iter().enumerate() {
        let records = &noted.records;
        if ran.len() == entries.len() && ran.values().all(|last| last.answered.is_some()) {
            break;
        }
        // The landing before this one was judged by the policy this one left.
        if ago > 0
            && let Some(landed) = diffs.get(ago)
            && judged_by
                .as_ref()
                .is_none_or(|policy| policy.policy_change(&landed.changed))
        {
            judged_by = landed
                .parent
                .as_deref()
                .and_then(|base| crate::policy::load_at(git, base).ok().flatten())
                .map(std::borrow::Cow::Owned);
        }
        let own: Vec<(CheckId, bool)> = records
            .iter()
            .filter(|record| {
                record.producer.name == writer.name && record.kind == evidence::KIND_CHECK
            })
            .map(|record| (record.check.clone(), answers(record)))
            .collect();
        let times: Vec<(CheckId, u64)> = records
            .iter()
            .filter(|record| record.kind == evidence::KIND_CHECK)
            .filter_map(|record| Some((record.check.clone(), crate::clock::unix_of(&record.at)?)))
            .collect();
        let elsewhere = judged_by.as_deref().map_or_else(Vec::new, |policy| {
            answered_elsewhere((writer, policy), entries, (commit, noted))
        });
        for (check, answer) in own
            .into_iter()
            .chain(elsewhere.into_iter().map(|check| (check, true)))
        {
            if entries
                .iter()
                .any(|entry| check == CheckId::new(&entry.id, &entry.environment))
            {
                let at = times
                    .iter()
                    .filter(|(answered, _)| *answered == check)
                    .map(|(_, at)| *at)
                    .max();
                let last = ran.entry((check.id, check.environment)).or_insert(LastRun {
                    ago,
                    at,
                    answered: None,
                });
                if answer && last.answered.is_none() {
                    last.answered = Some(ago);
                }
            }
        }
    }
    ran
}

/// G1133: whether `entry`, a post check with `every_s`, waits on main's tip now: the landing of
/// main's line (`line`, newest first) it was last answered on ([`LastRun::answered`]) landed
/// less than `every_s` before `now`. The interval counts from that landing's commit time, the
/// clock the green-tip read judges the landings after it by ([`crate::red::green_tip`]), so a
/// run that starts late does not move the next one. A check with no interval, with no answer on
/// main's line, or whose landing time bay cannot read does not wait.
fn in_interval(
    git: &Git,
    entry: &crate::policy::CheckEntry,
    last: Option<&LastRun>,
    line: &[Landing],
    now: u64,
) -> bool {
    let (Some(every), Some(at)) = (entry.every_s, last.and_then(|last| last.answered)) else {
        return false;
    };
    let Some((commit, _)) = line.get(at) else {
        return false;
    };
    crate::red::landed_at(git, commit).is_some_and(|landed| now < landed.saturating_add(every))
}

/// Where a check was last run on main's line, and last answered ([`last_runs`]).
#[derive(Clone, Copy, Debug)]
struct LastRun {
    /// How many landings back from the tip.
    ago: usize,
    /// G822: when the newest record of the check there was written, in Unix seconds.
    at: Option<u64>,
    /// G1091: how many landings back from the tip it was last answered, with a pass or a
    /// product failure ([`answers`]); `None` when no landing of the line answers it.
    answered: Option<usize>,
}

/// G822 (seen 2026-11-19: three runners served one environment, and each ran each
/// post check on the same tip within seconds of the others, before any had recorded the answer
/// [`answered_elsewhere`] reads; in a day, 23.0 of 49.1 post runner-hours were second and third
/// runs of one check on one tip): the other live runner that runs `entry` on main's tip, if one
/// does, so `me` does not. Of the runners that are members now ([`crate::presence::members`])
/// and serve the check's environment, and whose producer the check lists when it lists any,
/// `me` among them, the check goes to the one whose name weighs most with it ([`weight`],
/// rendezvous hashing): it stays with one runner while that runner stays live, and only the checks
/// of a runner that leaves move.
///
/// `None`, so `me` runs it, when one of the check's own timeouts has passed since both its newest
/// answer on main's newest [`RAN_SPAN`] landings (`last`) and main's tip (`landed`, the tip's
/// commit time): a runner that reads live and does not run the check (its worker busy or down,
/// say) leaves it to the others after that long. With no answer there, since a landing there that
/// wakes the check (`overdue`, G1019).
///
/// G829 (seen 2026-11-20: a check last answered 14 min before a new tip landed ran
/// on the tip on both runners of its environment, 4 min after it landed, under a 15 min timeout):
/// the timeout counted from the check's newest answer alone, so once that answer was older than
/// the timeout when a runner came to the tip, every runner ran the check there. It counts from
/// the tip's landing too, the first moment the check's owner could run it on the tip.
///
/// G1019 (seen 2026-12-02: a post check that wakes on its own paths had
/// no answer on main's newest 64 landings, so both runners of its environment ran it on one tip,
/// 587 s each, 4 s apart): with no answer there, the check goes to its owner too, until a landing
/// that wakes it is as old as its timeout ([`overdue`], read only when the owner is another).
///
/// G1176 (seen 2026-12-14: 64 landings after a periodic check's last answer, a
/// second runner of its environment ran it on a new tip while its owner had run it 2,228 s on an
/// older one; the second run found the first run's tree held and answered nothing): with no
/// answer on main's newest landings, [`overdue`] handed the check on even while its owner ran it.
/// An owner whose presence says it runs the check now ([`runs_within`]) keeps it, whatever
/// answered it, until that run ends; the runner cuts a run at the check's timeout.
///
/// G1431 (seen 2027-01-01: the repair of a red post check landed while one runner bisected the
/// red for 657 s; the other runner of the environment ran nothing, and the check never ran on
/// the repair): a bisect runs the check on older landings, so it says nothing of main's tip. A
/// runner that bisects the check is busy in its environment here, at once ([`busy_for`]).
///
/// G1409: a check no landing wakes goes to its owner before its last answer leaves the span
/// ([`own_turn`]), and to any runner once it has left it and the landing the owner's turn began on
/// is as old as the check's timeout (`late`). Main's tip may never be that old in a busy fleet.
fn left_to(
    entry: &crate::policy::CheckEntry,
    (me, live, slow): (&str, &[Value], &BTreeSet<String>),
    last: Option<&LastRun>,
    (landed, now): (Option<u64>, u64),
    (overdue, late): (impl FnOnce() -> bool, impl FnOnce() -> bool),
) -> Option<String> {
    let owner = owner_among(entry, me, (live, slow), runs_on_tip);
    if owner == me {
        return None;
    }
    if live
        .iter()
        .any(|record| record["executor"].as_str() == Some(owner) && runs_within(record, entry))
    {
        return Some(owner.to_owned());
    }
    match last {
        Some(last) => {
            let at = last.at?;
            if now.saturating_sub(at.max(landed.unwrap_or(0))) >= entry.timeout_s {
                return None;
            }
        }
        None if overdue() => return None,
        None => {}
    }
    (!late()).then(|| owner.to_owned())
}

/// G1019: whether a landing on main's newest [`RAN_SPAN`] landings from `tip` that is at least
/// `entry`'s timeout old (by `now`) wakes it under `policy`: then the check has waited that
/// long for an answer on main's line, and [`left_to`] lets any runner run it. A line bay cannot
/// read is overdue, so the runner runs the check.
fn overdue<'a>(
    git: &Git,
    policy: &crate::policy::Policy,
    entry: &crate::policy::CheckEntry,
    (tip, landed): (&str, &impl Fn() -> &'a [crate::policy::Landed]),
    now: u64,
) -> bool {
    let span = RAN_SPAN.to_string();
    let Ok(out) = git.run(&[
        "log",
        "--first-parent",
        "--max-count",
        &span,
        "--format=%H %ct",
        tip,
    ]) else {
        return true;
    };
    let line: Vec<(&str, u64)> = out
        .lines()
        .filter_map(|row| {
            let (commit, at) = row.split_once(' ')?;
            Some((commit, at.trim().parse().ok()?))
        })
        .collect();
    let Some(&(start, _)) = line.last() else {
        return true;
    };
    let before = now.saturating_sub(entry.timeout_s);
    let Some(&(old, _)) = line.iter().find(|(_, at)| *at <= before) else {
        return false;
    };
    let at = |commit: &str| landed().iter().position(|landed| landed.commit == commit);
    old != start
        && at(old)
            .zip(at(start))
            .and_then(|(old, start)| landed().get(old..=start))
            .is_none_or(|line| policy.waits(git, entry, line))
}

/// G822: the runner that runs `entry`: of `me` and the runners whose presence reads live
/// (`live`) and serves the check's environment, and whose producer the check lists when it lists
/// any, the one whose name weighs most with it ([`weight`]). G857 elects the runner that
/// bisects a red of the check by the same rule ([`bisected_by`]).
///
/// G981 (seen 2026-11-29: a runner ran a post check for 2,683 s, and
/// a sibling check of its environment, elected to it, wrote no record for 110 min while the
/// other runner of the environment ran nothing there): a presence names the post pieces its
/// runner runs ([`crate::presence::Posting`]). A runner that runs `entry` now keeps it; a runner
/// that runs another piece in the check's environment does not stand, so the check goes to a
/// runner free there, and back to its weight once that piece ends. `me` stands: a runner plans
/// only in the environments where it runs no piece.
///
/// G1122 (a fleet measurement, 2026-12-11: two runners of one box ran the same post check at
/// once 23 times in three days, 4.1 h of one worker): a runner 5 s into another piece did not
/// stand, so a lighter runner took the check, and the heavier one took it too once its piece
/// ended, before the lighter one's presence said it ran it. A busy runner now stands while its
/// piece is younger, by the runner's own clock, than its live window
/// ([`crate::presence::live_window_s`]), so only a long piece hands its checks on. A piece that
/// says no start does not stand, as before.
///
/// The runners `slow` names stand behind every other (G1265): one of them runs the check only
/// when no other runner is free for it.
///
/// G1431: a runner whose presence `keeps` says has the work keeps it: [`runs_on_tip`] when the
/// work is the run on main's tip, [`bisects_now`] when it is the bisect of a red. So while one
/// runner bisects a check, another may run it on main's tip.
fn owner_among<'a>(
    entry: &crate::policy::CheckEntry,
    me: &'a str,
    (live, slow): (&'a [Value], &BTreeSet<String>),
    keeps: fn(&Value, &crate::policy::CheckEntry) -> bool,
) -> &'a str {
    let others: Vec<&Value> = live
        .iter()
        .filter(|record| {
            record["executor"].as_str() != Some(me)
                && crate::presence::runs(record, &entry.id, &entry.environment)
                && lists(entry, record)
        })
        .collect();
    if let Some(running) = heaviest(
        entry,
        others
            .iter()
            .filter(|record| keeps(record, entry))
            .filter_map(|record| record["executor"].as_str()),
    ) {
        return running;
    }
    let free = || {
        others
            .iter()
            .filter(|record| !busy_for(record, entry))
            .filter_map(|record| record["executor"].as_str())
            .chain([me])
    };
    heaviest(entry, free().filter(|runner| !slow.contains(*runner)))
        .or_else(|| heaviest(entry, free()))
        .unwrap_or(me)
}

/// G1265: how many answers of a check a runner needs on main's line before its time is compared.
const TIMED_RUNS: usize = 3;

/// G1265 (a fleet measurement, 2026-12-22: the names gave a 14 min check to a loaded machine on
/// 42 of 45 runs in a day, and a machine that ran it in 7 min stood idle; another check ran past
/// its timeout on that machine on 7 of 16 runs and on no other): the runners of `live`, and `me`
/// (its name and its producer's), that ran `entry` clearly slower than another. Each runner's
/// time is the median of its runs of the check on main's newest landings (`landings`); one with
/// fewer than [`TIMED_RUNS`] is not compared. A runner is slow when its time is more than one
/// and a half times the least. A run counts when it answered ([`answers`]) or reached the check's
/// timeout: a machine that fails at once is not fast. A runner whose producer has no name of its
/// own is not compared, for itself or for the others, so each runner elects the same one: an
/// unnamed runner that read itself slow left the check to runners that left it to its name. A
/// slow runner's records leave the line as main moves, and then it stands and is timed again.
///
/// G1270 (seen 2026-12-22: the names gave a post check to a machine that reached its
/// 300 s timeout on 16 runs in a row, while another machine passed it in 76 s; that one never had
/// the runs to be compared, since the first kept the check): a runner whose newest run of the
/// check reached the timeout with no answer is slow too, whatever the others' times.
fn slower(
    landings: &[Landing],
    entry: &crate::policy::CheckEntry,
    (me, own_producer): (&str, &str),
    live: &[Value],
) -> BTreeSet<String> {
    let mut runner_of: BTreeMap<&str, &str> = live
        .iter()
        .filter_map(|record| Some((record["producer"].as_str()?, record["executor"].as_str()?)))
        .collect();
    if own_producer != crate::signing::UNNAMED {
        runner_of.insert(own_producer, me);
    }
    let limit = std::time::Duration::from_secs(entry.timeout_s).as_secs_f64();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut times: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    // G1270: each runner's newest counted run, and whether the timeout cut it.
    let mut newest: BTreeMap<&str, (Option<u64>, bool)> = BTreeMap::new();
    for record in landings.iter().flat_map(|(_, noted)| &noted.records) {
        let (Some(runner), Some(seconds)) = (
            runner_of.get(record.producer.name.as_str()).copied(),
            record.seconds,
        ) else {
            continue;
        };
        if record.kind == evidence::KIND_CHECK
            && record.check.id == entry.id
            && record.check.environment == entry.environment
            && (answers(record) || seconds >= limit)
            && seen.insert(record.id.as_str())
        {
            times.entry(runner).or_default().push(seconds);
            let run = (crate::clock::unix_of(&record.at), !answers(record));
            let last = newest.entry(runner).or_insert(run);
            *last = run.max(*last);
        }
    }
    let mut slow: BTreeSet<String> = newest
        .into_iter()
        .filter(|(_, (_, cut))| *cut)
        .map(|(runner, _)| runner.to_owned())
        .collect();
    let medians: Vec<(&str, f64)> = times
        .into_iter()
        .filter(|(_, runs)| runs.len() >= TIMED_RUNS)
        .map(|(runner, mut runs)| {
            runs.sort_unstable_by(f64::total_cmp);
            (runner, runs[runs.len() / 2])
        })
        .collect();
    if let Some(least) = medians
        .iter()
        .map(|(_, median)| *median)
        .min_by(f64::total_cmp)
    {
        slow.extend(
            medians
                .into_iter()
                .filter(|(_, median)| *median > least * 1.5)
                .map(|(runner, _)| runner.to_owned()),
        );
    }
    slow
}

/// Of `runners`, the one whose name weighs most with `entry` ([`weight`]).
fn heaviest<'a>(
    entry: &crate::policy::CheckEntry,
    runners: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    runners.max_by_key(|runner| (weight(entry, runner), *runner))
}

/// G981: the post pieces that presence `record` says its runner runs.
fn posting(record: &Value) -> impl Iterator<Item = &Value> {
    record["posting"].as_array().into_iter().flatten()
}

/// G981: presence `record` says its runner runs a post piece in `entry`'s environment. G1122: one
/// that has run its live window or longer by the presence's own `at`, or that says no start.
/// G1431: or a bisect of `entry`, however young: each of its steps runs the check, so main's tip
/// would wait about one such run or longer. A bisect that ends as another runner takes the tip
/// may cost a second run there.
fn busy_for(record: &Value, entry: &crate::policy::CheckEntry) -> bool {
    let at = record["at"].as_str().and_then(crate::clock::unix_of);
    let window = crate::presence::live_window_s(record);
    posting(record)
        .filter(|piece| piece["environment"] == entry.environment.as_str())
        .any(|piece| {
            let since = piece["since"].as_str().and_then(crate::clock::unix_of);
            bisects(piece, entry)
                || at
                    .zip(since)
                    .is_none_or(|(at, since)| at.saturating_sub(since) >= window)
        })
}

/// G981: presence `record` says its runner runs `entry` now.
fn runs(record: &Value, entry: &crate::policy::CheckEntry) -> bool {
    posting(record).any(|piece| piece_runs(piece, entry))
}

/// G1431: presence `record` says its runner runs `entry` on main's tip now, so not to bisect it.
fn runs_on_tip(record: &Value, entry: &crate::policy::CheckEntry) -> bool {
    posting(record).any(|piece| tip_runs(piece, entry))
}

/// G1431: post piece `piece` runs `entry` ([`piece_runs`]), and is no bisect of it.
fn tip_runs(piece: &Value, entry: &crate::policy::CheckEntry) -> bool {
    piece_runs(piece, entry) && !bisects(piece, entry)
}

/// G1431: presence `record` says its runner bisects a red of `entry` now.
fn bisects_now(record: &Value, entry: &crate::policy::CheckEntry) -> bool {
    posting(record).any(|piece| bisects(piece, entry))
}

/// G1431: post piece `piece` bisects a red of `entry`.
fn bisects(piece: &Value, entry: &crate::policy::CheckEntry) -> bool {
    piece["kind"] == "bisect" && piece_runs(piece, entry)
}

/// G1176: presence `record` says its runner runs `entry` on main's tip now ([`tip_runs`]), for
/// less than the check's timeout by the presence's own `at`: the runner cuts a run at that
/// timeout, so an older piece is a run that ended. A piece that says no start, or a presence with
/// no `at`, runs it.
fn runs_within(record: &Value, entry: &crate::policy::CheckEntry) -> bool {
    let at = record["at"].as_str().and_then(crate::clock::unix_of);
    posting(record)
        .filter(|piece| tip_runs(piece, entry))
        .any(|piece| {
            let since = piece["since"].as_str().and_then(crate::clock::unix_of);
            at.zip(since)
                .is_none_or(|(at, since)| at.saturating_sub(since) < entry.timeout_s)
        })
}

/// G981: post piece `piece` of a presence runs `entry`: its environment, and its check among
/// the piece's checks.
fn piece_runs(piece: &Value, entry: &crate::policy::CheckEntry) -> bool {
    piece["environment"] == entry.environment.as_str()
        && piece["checks"]
            .as_array()
            .is_some_and(|checks| checks.iter().any(|id| id == entry.id.as_str()))
}

/// G822: `entry` lists the producer that the presence `record` names, or lists no producer.
fn lists(entry: &crate::policy::CheckEntry, record: &Value) -> bool {
    entry.producers.as_ref().is_none_or(|producers| {
        record["producer"]
            .as_str()
            .is_some_and(|producer| producers.iter().any(|it| it == producer))
    })
}

/// G951: how long a machine that could not run a check leaves the check to the other machines
/// after its newest such record ([`unable_machines`]): one day. A machine that gets its fix
/// outside main runs the check again within that time.
const UNABLE_FOR_S: u64 = 24 * 60 * 60;

/// G951: `record` says that its machine could not run the check. Its verdict is an
/// `infra_failure`; or its verdict is unknown, at least one unit is an `infra_failure`, and
/// every unit that did not pass is an `infra_failure` (the G950 gap).
fn could_not_run(record: &EvidenceRecord) -> bool {
    match record.verdict {
        Verdict::InfraFailure => true,
        Verdict::Unknown => {
            record
                .units
                .iter()
                .any(|unit| unit.verdict == Verdict::InfraFailure)
                && record
                    .units
                    .iter()
                    .all(|unit| matches!(unit.verdict, Verdict::Pass | Verdict::InfraFailure))
        }
        Verdict::Pass | Verdict::ProductFailure => false,
    }
}

/// G1091 (seen 2026-11-28: a runner with no node kit ran a post check on
/// main's tip, and every unit was an `infra_failure`; that record counted as the check's last
/// run, so the run on the next tip was asked only what changed after that tip, and an adapter
/// that picks its units by changed paths never ran the units of the tip that tested nothing):
/// `record` answered its check, with a pass or a product failure. A run that answered nothing
/// (an unknown verdict, or [`could_not_run`]) is no answer ([`LastRun::answered`]), so the next
/// run is asked what changed since the check's last answer ([`asked`]). It is still a run: the
/// order of post checks (G433, [`in_turn`]) and the election's wait ([`left_to`]) count it.
fn answers(record: &EvidenceRecord) -> bool {
    matches!(record.verdict, Verdict::Pass | Verdict::ProductFailure)
}

/// G951 (seen 2026-11-27): on one machine, a post check had a unit that could not
/// load a native addon. That unit was an `infra_failure` on every run, and the check passed on
/// the other machines. The election ([`owner_among`]) gave the check to a runner on that machine,
/// so the other runners left the check to it, and main stayed without an answer for hours.
///
/// Returns the machines that could not run `id` lately. For each such machine, its two newest
/// records of `id` on main's line (`landings`) both say that it could not run the check
/// ([`could_not_run`]), or (G1014) its newest one failed it on a tree that passed elsewhere
/// ([`APART`]), and the newest record is less than [`UNABLE_FOR_S`] old. Each record
/// names its machine through its producer: this runner's own producer (`own`), or the
/// producer that a live presence (`live`) names. A record whose producer is not mapped to a
/// machine is ignored. The result changes placement only: when a machine's records leave the
/// line, or become old, that machine runs the check again.
fn unable_machines(
    landings: &[Landing],
    id: &CheckId,
    (own_producer, own_machine): (&str, Option<&str>),
    live: &[Value],
    now: u64,
) -> BTreeSet<String> {
    let mut machine_of: BTreeMap<&str, &str> = live
        .iter()
        .filter_map(|record| Some((record["producer"].as_str()?, record["machine"].as_str()?)))
        .collect();
    if let Some(machine) = own_machine {
        machine_of.insert(own_producer, machine);
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    // Each record's time, whether it could not run the check, and whether it is a failure at a
    // red's pass that is the machine's (G1014).
    let mut runs: BTreeMap<&str, Vec<(u64, bool, bool)>> = BTreeMap::new();
    for record in landings.iter().flat_map(|(_, noted)| &noted.records) {
        if record.kind != evidence::KIND_CHECK
            || record.check != *id
            || !seen.insert(record.id.as_str())
        {
            continue;
        }
        let (Some(machine), Some(at)) = (
            machine_of.get(record.producer.name.as_str()).copied(),
            crate::clock::unix_of(&record.at),
        ) else {
            continue;
        };
        runs.entry(machine).or_default().push((
            at,
            could_not_run(record),
            record.unknown.contains_key(APART),
        ));
    }
    runs.into_iter()
        .filter_map(|(machine, mut runs)| {
            // G1014: a failure at a red's pass follows the failure it judges, so of two records
            // in one second it is the newer.
            runs.sort_unstable_by_key(|run| std::cmp::Reverse((run.0, run.2)));
            let (newest, _, apart) = *runs.first()?;
            let unable = apart || (runs.len() >= 2 && runs[..2].iter().all(|run| run.1));
            (unable && now.saturating_sub(newest) < UNABLE_FOR_S).then(|| machine.to_owned())
        })
        .collect()
}

/// G951: the runners that the election for `entry` weighs ([`owner_among`]): the live runners
/// (`live`) that are not on a machine in `unable`. Returns `None`, so this runner leaves the
/// check, when this runner's machine (`machine`) is in `unable` and a live runner on another
/// machine, not in `unable`, serves the check. When no such runner is live, the election uses
/// all of `live`, as before G951.
fn electors(
    entry: &crate::policy::CheckEntry,
    machine: Option<&str>,
    live: &[Value],
    unable: &BTreeSet<String>,
) -> Option<Vec<Value>> {
    let able: Vec<Value> = live
        .iter()
        .filter(|record| {
            record["machine"]
                .as_str()
                .is_none_or(|it| !unable.contains(it))
        })
        .cloned()
        .collect();
    if !machine.is_some_and(|it| unable.contains(it)) {
        return Some(able);
    }
    // `able` holds no runner on this machine, which is in `unable`.
    let elsewhere = able.iter().any(|record| {
        crate::presence::runs(record, &entry.id, &entry.environment) && lists(entry, record)
    });
    (!elsewhere).then(|| live.to_vec())
}

/// G822: `runner`'s rendezvous weight for `entry`: the first eight bytes of the SHA-256 of the
/// check, its environment and the runner's name, so every runner, of any version that has it,
/// weighs the same.
fn weight(entry: &crate::policy::CheckEntry, runner: &str) -> u64 {
    rendezvous(&entry.id, &entry.environment, runner)
}

/// [`weight`], by the check's id and environment: G826 elects the runner that tells a red of
/// the check by it too (`crate::red_owner`).
pub(crate) fn rendezvous(check: &str, environment: &str, runner: &str) -> u64 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{check}\0{environment}\0{runner}"));
    let mut first = [0_u8; 8];
    first.copy_from_slice(&digest[..8]);
    u64::from_be_bytes(first)
}

/// G625 (E87, seen 2026-11-01: two runner boxes served one environment, and each
/// ran every post check on each tip: 62 runs on 46 tips in three hours, no verdict different,
/// 36 of them after the other box had recorded its answer): the checks of `entries` that another
/// producer's `records` on `commit`'s tree already answer, as the red judgment counts them (the
/// producers a check lists, verified under the registry, this policy's manifest, and `commit`
/// for a check keyed by it), with a verdict that is not unknown. Only a record already there
/// answers, so two runners that start one run together would both run it: G822 ([`left_to`])
/// leaves each check to one of them.
fn answered_elsewhere(
    (writer, policy): (&Writer, &crate::policy::Policy),
    entries: &[&crate::policy::CheckEntry],
    (commit, noted): (&str, &Noted),
) -> Vec<CheckId> {
    let ids: Vec<CheckId> = entries
        .iter()
        .map(|entry| CheckId::new(&entry.id, &entry.environment))
        .collect();
    let others: Vec<EvidenceRecord> = noted
        .records
        .iter()
        .filter(|record| {
            record.producer.name != writer.name
                && ids.contains(&record.check)
                && !noted.unverified.contains(&record.id)
        })
        .cloned()
        .collect();
    if others.is_empty() {
        return Vec::new();
    }
    let counted = policy.answering(others);
    ids.into_iter()
        .filter(|id| {
            // A post check runs on main's own commit (`crate::policy::CheckEntry::key`).
            let key = policy.key(id, (commit, None));
            evidence::combine(&counted, id, &policy.manifest_digest, key)
                != evidence::Combined::Unknown
        })
        .collect()
}

/// How far back main's line [`last_runs`] reads: a check this box ran on none of these many
/// landings goes before every one it ran on.
const RAN_SPAN: usize = 64;

/// G1409: how many landings past its last answer a post check runs on its owner though none of
/// them wakes it: three quarters of `span`, so another runner still has the last quarter.
fn own_turn(span: usize) -> usize {
    (span * 3 / 4).max(1)
}

/// G439: the oldest commit of main's newest [`RAN_SPAN`] first-parent commits from `tip`, the
/// start of the range a post check that this box never answered there is asked about.
fn span_start(git: &Git, tip: &str) -> Result<String, String> {
    let span = RAN_SPAN.to_string();
    git.run(&["rev-list", "--first-parent", "--max-count", &span, tip])
        .map_err(|error| error.message())?
        .lines()
        .last()
        .map(str::to_owned)
        .ok_or_else(|| format!("{tip} has no history"))
}

/// The runner warms results on main's tip (`[runner] warm`). After its queue's
/// work, each pre check with `footprint = "observed"` in the policy at main's newest tip runs
/// once on that tip as a candidate of no change (the tip, on the tip, under its own policy),
/// on a box that serves its environment, when this box holds no record of it there yet. A
/// later candidate on that tip carries the record for every check whose observed reads its
/// change does not touch, so a change runs only the checks it reaches. One piece for each
/// environment none of `taken` names, with every such check of it.
fn warm(repo: &Repo, taken: &BTreeSet<String>, fresh: &mut Fresh) -> Result<Planned, String> {
    if !repo.config.warm() {
        return Ok((Vec::new(), Vec::new()));
    }
    let git = &repo.git;
    let tip = fresh.tip(repo)?;
    let Some(policy) = crate::policy::load_at(git, &tip).map_err(String::from)? else {
        return Ok((Vec::new(), Vec::new()));
    };
    let served = check::Served::read(git);
    let warmed = |entry: &&crate::policy::CheckEntry| {
        entry.stage == crate::policy::Stage::Pre
            && entry.footprint == crate::policy::FootprintMode::Observed
            && served.runs(entry)
            && !taken.contains(&entry.environment)
    };
    if !policy.checks.iter().any(|entry| warmed(&entry)) {
        return Ok((Vec::new(), Vec::new()));
    }
    let keys = Keys::load(git);
    fresh.registry(repo);
    fresh.evidence(repo, &keys, false);
    let registry = Registry::current(git)?;
    let tree = tree_of(git, &tip)?;
    let writer = Writer::of(git, &keys, registry.as_ref())?;
    let mut ids: BTreeMap<String, Vec<CheckId>> = BTreeMap::new();
    for entry in policy.checks.iter().filter(warmed) {
        let id = CheckId::new(&entry.id, &entry.environment);
        if writer.records(git, &tree, &id)? == 0 {
            ids.entry(entry.environment.clone()).or_default().push(id);
        }
    }
    let pieces = ids
        .into_iter()
        .map(|(environment, ids)| Piece {
            environment,
            kind: "warm",
            job: Job::Warm {
                tip: tip.clone(),
                ids,
            },
            keys: keys.clone(),
            writer: writer.clone(),
        })
        .collect();
    Ok((Vec::new(), pieces))
}

/// The largest number of check runs one bisect of `landings` landings makes with `slots` probes
/// a round (G1004): its rounds, each of at most `slots` probes and never more than the landings
/// not yet known to fail, and one rerun at the suspect. ⌈log2(n)⌉ + 1 with one slot.
#[must_use]
pub fn bound(landings: usize, slots: usize) -> usize {
    let open = landings.saturating_sub(1);
    rounds(landings, slots)
        .saturating_mul(slots.max(1).min(open.max(1)))
        .saturating_add(1)
}

/// ⌈log_{k+1}(n)⌉ for k = `slots`: the rounds that narrow `n` landings, the newest known to fail,
/// to one, when a round splits them into k + 1 parts (G1004). ⌈log2(n)⌉ with one slot.
fn rounds(landings: usize, slots: usize) -> usize {
    let parts = slots.max(1).saturating_add(1);
    let mut reach = 1_usize;
    let mut rounds = 0;
    while reach < landings {
        reach = reach.saturating_mul(parts);
        rounds += 1;
    }
    rounds
}

/// G244d (`[runner] bisect_post`): after the queue's work, never ahead of it, the culprit of
/// each red post check over more than one landing. One piece for each environment this box
/// serves that none of `taken` names, with every such red check of it; a check that cannot be
/// bisected here is its row.
#[allow(clippy::too_many_lines)]
fn culprits(repo: &Repo, taken: &BTreeSet<String>, fresh: &mut Fresh) -> Result<Planned, String> {
    if !repo.config.bisect_post() {
        return Ok((Vec::new(), Vec::new()));
    }
    let git = &repo.git;
    let trunk = fresh.tip(repo)?;
    // A box that can run none of the policy's post checks finds no culprit, so it
    // judges nothing for them.
    let policy = match crate::policy::load_at(git, &trunk) {
        Ok(Some(policy)) => policy,
        // An invalid policy has no post check to bisect, as the red judgement reads it.
        Ok(None) | Err(crate::policy::LoadError::Invalid(_)) => {
            return Ok((Vec::new(), Vec::new()));
        }
        Err(crate::policy::LoadError::Git(why)) => return Err(why),
    };
    let served = check::Served::read(git);
    // G1139: whether this box runs a red's check, as the policy names it.
    let runs = |red: &Red| {
        policy
            .checks
            .iter()
            .find(|entry| entry.id == red.check && entry.environment == red.environment)
            .map_or_else(
                || served.serves(&red.environment),
                |entry| served.runs(entry),
            )
    };
    if !serves_a_post_check(&policy, &served, taken) {
        return Ok((Vec::new(), Vec::new()));
    }
    let keys = Keys::load(git);
    fresh.registry(repo);
    fresh.evidence(repo, &keys, false);
    let registry = Registry::current(git)?;
    let judgement = crate::red::judged(git, &trunk, registry.as_ref())?;
    let live = fresh.live(repo);
    let now = crate::presence::reader_now();
    let mut rows = Vec::new();
    let mut reds: BTreeMap<String, Vec<Red>> = BTreeMap::new();
    for red in judgement.red {
        let Some(suspect) = red.suspect.as_ref() else {
            continue;
        };
        // G1138: the units the red failed, which each bisect run asks again.
        let asked = failing(
            git,
            registry.as_ref(),
            &red,
            &CheckId::new(&red.check, &red.environment),
        )?
        .units;
        // A newest failure that changed the check was a run of the old check, so the
        // new check runs on it first, whatever the range is.
        let new_check = red.changed_check
            && !red.new_check_failed
            && runs(&red)
            && !ran_on(
                git,
                &Writer::of(git, &keys, registry.as_ref())?,
                (&red, &asked),
                &suspect.newest_failed,
                Under::Itself,
            )?;
        // G1147: the merge that changed the check failed the new check, and the old check has
        // not run on it here: it runs there first.
        let old_check = !new_check
            && runs(&red)
            && match &suspect.old_unrun {
                Some(change) => !ran_on(
                    git,
                    &Writer::of(git, &keys, registry.as_ref())?,
                    (&red, &asked),
                    change,
                    Under::FirstParent,
                )?,
                None => false,
            };
        // G1014: a pass and a first failure that share no producer run once at the pass, on a
        // runner of a producer that failed.
        let apart = !new_check
            && !old_check
            && suspect.apart.is_some()
            && apart_here(
                git,
                &Writer::of(git, &keys, registry.as_ref())?,
                (&red, &asked),
                suspect,
            )?;
        if !new_check
            && !old_check
            && !apart
            && suspect.landings.len() < 2
            && !unconfirmed(git, &red, suspect)?
        {
            continue;
        }
        if !new_check
            && !old_check
            && let Some(base) = &suspect.base_failed
            && (suspect.old_unrun.is_none() || runs(&red))
        {
            let why = match &suspect.old_unrun {
                Some(change) => old_check_undecided(change),
                None => format!(
                    "the check failed at {} as well, the base of its range, so the red is the \
                     check's own and no merge is bisected",
                    base.named()
                ),
            };
            rows.push(not_run(&red, &why, &[]));
        } else if !runs(&red) {
            rows.push(not_run(
                &red,
                "this box does not run the check: it does not serve its environment, or does not set a variable it names in env",
                &[],
            ));
        } else if !new_check
            && !old_check
            && let (None, Some(base)) = (&suspect.passed, suspect.landings.first())
            && ran_on(
                git,
                &Writer::of(git, &keys, registry.as_ref())?,
                (&red, &asked),
                base,
                Under::Itself,
            )?
        {
            let why = format!(
                "this box ran the check at {}, the base of its range, and the run decided nothing",
                base.named()
            );
            rows.push(not_run(&red, &why, &[]));
        } else if !new_check
            && !apart
            && suspect.passed.is_some()
            && suspect.landings.len() > 1
            && probe(
                git,
                &Writer::of(git, &keys, registry.as_ref())?,
                (&CheckId::new(&red.check, &red.environment), &asked),
                (&suspect.landings, 1),
            )?
            .is_empty()
        {
            // G1020: the bisect would stop at once, with no run, each pass.
            rows.push(not_run(
                &red,
                "this box ran the check at each landing below the range's newest failure, and \
                 no run decided anything",
                &[],
            ));
        } else if !taken.contains(&red.environment) {
            let entry = policy
                .checks
                .iter()
                .find(|entry| entry.id == red.check && entry.environment == red.environment);
            // G1014: the run at the pass is this producer's own, so no runner is elected for it.
            let owner = if apart {
                None
            } else {
                bisected_by(
                    git,
                    entry,
                    (&red, suspect),
                    (&keys.executor_name, &live),
                    now,
                )?
            };
            match owner {
                Some(owner) => rows.push(not_run(&red, &format!("runner {owner} bisects it"), &[])),
                None => reds.entry(red.environment.clone()).or_default().push(red),
            }
        }
    }
    let mut pieces = Vec::new();
    for (environment, reds) in reds {
        pieces.push(Piece {
            environment,
            kind: "bisect",
            job: Job::Bisect(reds),
            keys: keys.clone(),
            writer: Writer::of(git, &keys, registry.as_ref())?,
        });
    }
    Ok((rows, pieces))
}

/// Whether this box ran `red`'s check on `base` `under` a policy already: under its
/// own, the base of a range with no pass, or a newest failure that changed the
/// check; under its first parent's (G1147), the merge that changed the check, whose new check
/// failed there. Its run there decided nothing (an infra failure, say), or the range would have a
/// good end, be the check's own or be answered, so it is not run again, as a bisect step that
/// decided nothing is not ([`bisect`]).
///
/// G947: only a run under that policy counts, as only it answers the judgement
/// ([`crate::publish::own_answers`], or [`crate::publish::post_answers_many`] under the first
/// parent's): the post run of a merge that changed the check ran the old check, under its first
/// parent's policy, and says nothing of the new one, and a run of the new one nothing of the old.
fn ran_on(
    git: &Git,
    writer: &Writer,
    (red, asked): (&Red, &[String]),
    base: &Mark,
    under: Under,
) -> Result<bool, String> {
    let id = CheckId::new(&red.check, &red.environment);
    let judged = match under {
        Under::Itself => base.landing.clone(),
        Under::FirstParent => rev(git, &format!("{}^1", base.landing))?,
    };
    let own = match crate::policy::load_at(git, &judged) {
        Ok(Some(policy)) => Some(policy.manifest_digest),
        Ok(None) | Err(crate::policy::LoadError::Invalid(_)) => None,
        Err(crate::policy::LoadError::Git(why)) => return Err(why),
    };
    Ok(
        evidence::producer_records(git, &writer.name, &tree_of(git, &base.landing)?)?
            .iter()
            .any(|record| {
                record.kind == evidence::KIND_CHECK
                    && record.check == id
                    && own
                        .as_ref()
                        .is_none_or(|own| &record.manifest_digest == own)
                    && asked_or_ran(record, asked)
            }),
    )
}

/// G857 (seen 2026-11-22: two runners that served one environment each ran the same
/// bisect runs of a red post check, about 40 % of its bisect runs in an afternoon): the other live
/// runner that bisects `red` (its `suspect` range), if one does, so `me` does not. It is the
/// one that bisects the check now, else the one the rule of the run on main's tip elects
/// ([`owner_among`], G822), so one red is bisected on one box while that box reads live. G1431: a
/// runner that runs the check on main's tip does not bisect it: it stands by its weight only until
/// that run is as old as its live window.
///
/// `None`, so `me` bisects, when the policy at main has no entry for the check, or no producer
/// answered the check on a landing of the range or after it for twice its timeout: one timeout for
/// the owner to come to it, one for its run. A runner that reads live and does not bisect (its
/// worker busy with the queue, say) leaves the red to the others after that long.
fn bisected_by(
    git: &Git,
    entry: Option<&crate::policy::CheckEntry>,
    (red, suspect): (&Red, &Suspect),
    (me, live): (&str, &[Value]),
    now: u64,
) -> Result<Option<String>, String> {
    let Some(entry) = entry else {
        return Ok(None);
    };
    let owner = owner_among(entry, me, (live, &BTreeSet::new()), bisects_now);
    if owner == me {
        return Ok(None);
    }
    let quiet = last_answered(git, red, suspect)?
        .is_none_or(|at| now.saturating_sub(at) >= entry.timeout_s.saturating_mul(2));
    Ok((!quiet).then(|| owner.to_owned()))
}

/// G857: when a producer last answered `red`'s check on a landing of its `suspect` range or
/// after it, in Unix seconds: its bisect runs and its failures there.
fn last_answered(git: &Git, red: &Red, suspect: &Suspect) -> Result<Option<u64>, String> {
    let id = CheckId::new(&red.check, &red.environment);
    let mut landings: Vec<&str> = suspect
        .landings
        .iter()
        .chain(&suspect.failing)
        .chain([&suspect.newest_failed])
        .map(|mark| mark.landing.as_str())
        .collect();
    landings.sort_unstable();
    landings.dedup();
    let trees = landings
        .iter()
        .map(|landing| tree_of(git, landing))
        .collect::<Result<Vec<String>, String>>()?;
    let trees: Vec<&str> = trees.iter().map(String::as_str).collect();
    Ok(evidence::records_for_many(git, &trees)?
        .into_iter()
        .flatten()
        .filter(|record| record.kind == evidence::KIND_CHECK && record.check == id)
        .filter_map(|record| crate::clock::unix_of(&record.at))
        .max())
}

/// G627: whether the culprit of `suspect`, a range of one landing, stands on fewer than two
/// records of `red`'s check in its tree, of any producer: one rerun there confirms it or makes
/// it flaky ([`bisect`]). With two, it ran again already, and is never run a third time here.
fn unconfirmed(git: &Git, red: &Red, suspect: &Suspect) -> Result<bool, String> {
    let Some(culprit) = &suspect.culprit else {
        return Ok(false);
    };
    let id = CheckId::new(&red.check, &red.environment);
    let records = evidence::records_for(git, &tree_of(git, &culprit.mark.landing)?)?;
    let count = records
        .iter()
        .filter(|record| record.kind == evidence::KIND_CHECK && record.check == id)
        .count();
    Ok(count < 2)
}

/// The producer this box records as, and its signer when the repository has a registry.
#[derive(Clone)]
struct Writer {
    name: String,
    signer: Option<Signer>,
}

impl Writer {
    fn of(git: &Git, keys: &Keys, registry: Option<&Registry>) -> Result<Self, String> {
        let signer = match (Registry::signing(registry), &keys.producer) {
            (None, _) => {
                // G297: unsigned evidence goes under this clone's own name.
                return Ok(Self {
                    name: crate::signing::own_producer_name(git),
                    signer: None,
                });
            }
            (Some(_), Some(signer)) => Some(signer.clone()),
            (Some(_), None) => {
                return Err(
                    "the repository has a key registry and this machine has no producer key (git config bay.producerKey)"
                        .to_owned(),
                );
            }
        };
        Ok(Self {
            name: keys.producer_name.clone(),
            signer,
        })
    }

    /// This producer's records of `check` on `tree`.
    fn records(&self, git: &Git, tree: &str, check: &CheckId) -> Result<usize, String> {
        Ok(evidence::producer_records(git, &self.name, tree)?
            .iter()
            .filter(|record| record.kind == evidence::KIND_CHECK && &record.check == check)
            .count())
    }

    /// G1138: whether this producer ran `check` on `tree` for a red that failed the units
    /// `asked`: a record of it that asked them or ran a unit ([`asked_or_ran`]).
    fn ran(
        &self,
        git: &Git,
        tree: &str,
        (check, asked): (&CheckId, &[String]),
    ) -> Result<bool, String> {
        Ok(evidence::producer_records(git, &self.name, tree)?
            .iter()
            .any(|record| {
                record.kind == evidence::KIND_CHECK
                    && &record.check == check
                    && asked_or_ran(record, asked)
            }))
    }
}

/// G1138 (seen 2026-12-11: a red post check's range had no pass, the run on its base
/// asked no unit, the adapter picked units by the changed paths of a run that changed none, ran
/// none and decided nothing, and the bisect never ran again): whether `record` answers a red that
/// failed the units `asked`. It does when the red named none, when it ran each of them, or when its
/// run asked them, as a bisect step or a post run (its `rerun`). A run that asked no unit and ran
/// none said nothing of the failure, so a bisect runs there again, and asks them. G1202: nor did a
/// run that picks its units by the changed paths and ran others.
fn asked_or_ran(record: &EvidenceRecord, asked: &[String]) -> bool {
    asked.is_empty()
        || asked.iter().all(|unit| record.ran(unit))
        || ["bisect", "post"].iter().any(|field| {
            !strings(
                record
                    .unknown
                    .get(*field)
                    .and_then(|body| body.get("rerun")),
            )
            .is_empty()
        })
}

/// G1020 (seen 2026-12-02: a red post check's bisect ran one landing of twelve, the
/// run decided nothing, and the bisect stopped; the red stood with no culprit, so no undo came,
/// and each pass started the same bisect again, which ran nothing): the landings of `range`,
/// oldest first, that a bisect round runs next, the newest already known to fail. With one slot
/// it is the one nearest the midpoint of the others that this box never ran: a landing whose
/// run here decided nothing is passed by, as `git bisect skip` passes one by, and never run
/// again. G1004: with k = `slots`, one such landing for each of the k points that split the
/// others into k + 1 equal parts, no landing twice. In order, oldest first; none when this box
/// ran each one.
fn probe(
    git: &Git,
    writer: &Writer,
    (id, asked): (&CheckId, &[String]),
    (range, slots): (&[Mark], usize),
) -> Result<Vec<usize>, String> {
    let open = range.len().saturating_sub(1);
    let parts = slots.max(1).saturating_add(1);
    let mut ran: BTreeMap<usize, bool> = BTreeMap::new();
    let mut picked: Vec<usize> = Vec::new();
    for part in 1..parts {
        let point = part.saturating_mul(open) / parts;
        let mut order: Vec<usize> = (0..open).filter(|at| !picked.contains(at)).collect();
        order.sort_by_key(|at| (at.abs_diff(point), *at > point));
        for at in order {
            let done = if let Some(done) = ran.get(&at).copied() {
                done
            } else {
                let done = writer.ran(git, &tree_of(git, &range[at].landing)?, (id, asked))?;
                ran.insert(at, done);
                done
            };
            if !done {
                picked.push(at);
                break;
            }
        }
    }
    picked.sort_unstable();
    Ok(picked)
}

/// G1004: `run` on each of `marks`, side by side, one thread each; their answers in `marks`'
/// order. A run's evidence is written and pushed under `evidence::writing`, so runs on
/// different landings never write over each other's note. One mark runs on this thread.
fn side_by_side<T: Send>(marks: &[Mark], run: &(impl Fn(&Mark) -> T + Sync)) -> Vec<T> {
    if marks.len() < 2 {
        return marks.iter().map(run).collect();
    }
    std::thread::scope(|scope| {
        let runs: Vec<_> = marks
            .iter()
            .map(|mark| scope.spawn(move || run(mark)))
            .collect();
        runs.into_iter()
            .map(|handle| match handle.join() {
                Ok(answer) => answer,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    })
}

/// Bisects `red` over `suspect`'s landings, oldest first, the newest known to fail.
#[allow(clippy::too_many_lines)]
fn bisect(
    repo: &Repo,
    keys: &Keys,
    writer: &Writer,
    red: &Red,
    suspect: &Suspect,
) -> Result<Value, String> {
    let window = json!({
        "last_passed": suspect.passed.as_ref().map(|mark| mark.landing.clone()),
        "first_failed": suspect.failed.landing,
    });
    let git = &repo.git;
    let id = CheckId::new(&red.check, &red.environment);
    // G1138: each run asks again the units the red failed, as a post run on main's tip does
    // (G540): an adapter that picks units by the changed paths may otherwise run none of them.
    let asked = failing(git, Registry::current(git)?.as_ref(), red, &id)?.units;
    if red.changed_check
        && !red.new_check_failed
        && !ran_on(
            git,
            writer,
            (red, &asked),
            &suspect.newest_failed,
            Under::Itself,
        )?
    {
        return once(
            repo,
            (keys, writer),
            (red, &id, &asked),
            (window, &suspect.newest_failed),
            (NEW_CHECK, Under::Itself),
        );
    }
    // G1147: before the change of the check owns the red, the old check runs on it once.
    if let Some(change) = &suspect.old_unrun {
        if ran_on(git, writer, (red, &asked), change, Under::FirstParent)? {
            return Ok(not_run(red, &old_check_undecided(change), &[]));
        }
        return once(
            repo,
            (keys, writer),
            (red, &id, &asked),
            (window, change),
            (OLD_CHECK, Under::FirstParent),
        );
    }
    if let (None, Some(base)) = (&suspect.passed, suspect.landings.first()) {
        // G1279: the newest pass read past runs first, asked the red's units: when it passes them,
        // only the merges above it are left, and the base, often hundreds back, never runs.
        let near = match read_past(suspect) {
            Some(mark) if !ran_on(git, writer, (red, &asked), mark, Under::FirstParent)? => {
                let report = once(
                    repo,
                    (keys, writer),
                    (red, &id, &asked),
                    (window.clone(), mark),
                    (READ_PAST, Under::FirstParent),
                )?;
                if report["outcome"] == READ_PAST.0 {
                    return Ok(report);
                }
                report["tested"].as_array().cloned().unwrap_or_default()
            }
            _ => Vec::new(),
        };
        let mut report = once(
            repo,
            (keys, writer),
            (red, &id, &asked),
            (window, base),
            (ON_BASE, Under::Itself),
        )?;
        // One pass runs both, so a red whose passes all fail its units costs one such run.
        if !near.is_empty() {
            let mut tested = near;
            tested.extend(report["tested"].as_array().cloned().unwrap_or_default());
            report["runs"] = json!(tested.len());
            report["bound"] = json!(2);
            report["tested"] = json!(tested);
        }
        return Ok(report);
    }
    if let (Some(apart), Some(passed)) = (&suspect.apart, &suspect.passed)
        && apart_here(git, writer, (red, &asked), suspect)?
    {
        return at_pass(
            repo,
            (keys, writer),
            (red, &id, &asked),
            (window, passed),
            apart,
        );
    }
    let run = |mark: &Mark| {
        run_at(
            repo,
            keys,
            writer,
            (&id, ("bisect", window.clone())),
            (&mark.landing, None, &asked),
            Under::FirstParent,
        )
    };
    let mut range: Vec<Mark> = suspect.landings.clone();
    // G1004: as many probes a round as this box's runner runs checks at once.
    let slots = repo.parallel_checks().max(1);
    let bound = bound(range.len(), slots);
    let rounds = rounds(range.len(), slots);
    let mut tested: Vec<Value> = Vec::new();
    let mut round = 0;
    let mut stopped = None;
    while range.len() > 1 && round < rounds {
        if round > 0 && over(repo, keys, red) {
            stopped = Some(ENDED);
            break;
        }
        round += 1;
        // The newest landing of the range already failed: the ones nearest the points that
        // split the others into `slots` + 1 parts that this box never ran.
        let ats = probe(git, writer, (&id, &asked), (&range, slots))?;
        if ats.is_empty() {
            stopped = Some("undecided");
            break;
        }
        let marks: Vec<Mark> = ats.iter().map(|at| range[*at].clone()).collect();
        let mut failed = None;
        let mut passed = None;
        let mut not_ran = None;
        for ((at, mark), answer) in ats.iter().zip(&marks).zip(side_by_side(&marks, &run)) {
            let verdict = match answer? {
                Ok(answer) => answer.verdict,
                Err(why) => {
                    if not_ran.is_none() {
                        not_ran = Some(why);
                    }
                    continue;
                }
            };
            tested.push(tested_json(mark, verdict));
            match verdict {
                Verdict::ProductFailure if failed.is_none() => failed = Some(*at),
                Verdict::Pass if failed.is_none() => passed = Some(*at),
                // A failure above the lowest, and a pass above it, decide nothing. G1020: no
                // verdict decides nothing either, and its record passes it by from now on.
                Verdict::ProductFailure
                | Verdict::Pass
                | Verdict::InfraFailure
                | Verdict::Unknown => {}
            }
        }
        if let Some(why) = not_ran {
            return Ok(not_run(red, &why, &tested));
        }
        if let Some(at) = failed {
            range.truncate(at + 1);
        }
        if let Some(at) = passed {
            range = range.split_off(at + 1);
        }
    }
    let outcome = match stopped {
        Some(outcome) => outcome,
        None if range.len() > 1 => "bounded",
        None if round > 0 && over(repo, keys, red) => ENDED,
        None => {
            // One rerun at the suspect rules out a flake before it is named.
            let mark = range[0].clone();
            let verdict = match run(&mark)? {
                Ok(answer) => answer.verdict,
                Err(why) => return Ok(not_run(red, &why, &tested)),
            };
            tested.push(tested_json(&mark, verdict));
            match verdict {
                Verdict::ProductFailure => CULPRIT,
                Verdict::Pass => "flaky",
                Verdict::InfraFailure | Verdict::Unknown => "undecided",
            }
        }
    };
    let culprit = (outcome == CULPRIT).then(|| mark_json(&range[0]));
    Ok(json!({
        "check": red.check,
        "environment": red.environment,
        "outcome": outcome,
        "culprit": culprit,
        "tested": tested,
        "runs": tested.len(),
        "rounds": round,
        "bound": bound,
    }))
}

/// G1433: whether main's tip, read again with every writer's evidence, no longer holds `red`
/// ([`stands`]). A read that fails ends nothing, nor does a policy bay cannot read: the bisect
/// goes on, as before it.
fn over(repo: &Repo, keys: &Keys, red: &Red) -> bool {
    let mut fresh = Fresh::default();
    let Ok(trunk) = fresh.tip(repo) else {
        return false;
    };
    if !matches!(crate::policy::load_at(&repo.git, &trunk), Ok(Some(_))) {
        return false;
    }
    fresh.registry(repo);
    fresh.evidence(repo, keys, false);
    Registry::current(&repo.git)
        .and_then(|registry| crate::red::judged(&repo.git, &trunk, registry.as_ref()))
        .is_ok_and(|now| !stands(&now, red))
}

/// G1433: whether `now` still holds `red`, or cannot tell that it ended: a repair that has not
/// run yet may still fail, and a check with no answer in the window has not passed.
fn stands(now: &crate::red::Judgement, red: &Red) -> bool {
    let same =
        |check: &str, environment: &str| check == red.check && environment == red.environment;
    now.red
        .iter()
        .chain(&now.fixing)
        .any(|held| same(&held.check, &held.environment))
        || now.pending.iter().any(|held| {
            held.state == crate::red::PENDING_BEYOND_WINDOW && same(&held.check, &held.environment)
        })
}

/// G1014: the record field of a run at a red's pass by a producer that failed the first failure
/// ([`at_pass`]), on a run that failed there: the producers that passed it there. The run's
/// verdict is then an `infra_failure`: the tree passed elsewhere, so the failure is the
/// machine's, and the machine leaves the check to the others ([`unable_machines`]).
pub(crate) const APART: &str = "apart";

/// G1014: whether this box's producer (`writer`) failed `red`'s check at the first failure of
/// `suspect`, right above a pass no producer of the failure shares ([`crate::red::Apart`]), and
/// has no record of the check at the pass yet. Its one run there tells its machine from the
/// merge, and is never run twice.
fn apart_here(
    git: &Git,
    writer: &Writer,
    (red, asked): (&Red, &[String]),
    suspect: &Suspect,
) -> Result<bool, String> {
    let (Some(apart), Some(passed)) = (&suspect.apart, &suspect.passed) else {
        return Ok(false);
    };
    if !apart.failed_by.contains(&writer.name) {
        return Ok(false);
    }
    let id = CheckId::new(&red.check, &red.environment);
    Ok(!writer.ran(git, &tree_of(git, &passed.landing)?, (&id, asked))?)
}

/// The outcomes of [`at_pass`]: a pass, and a failure that is the machine's (G1014).
const AT_PASS: (&str, &str) = ("apart_passed", "apart_failed");

/// G1014: the one run of `red`'s check (`id`) at its pass (`mark`), judged as its post run was
/// (G91), by a producer that failed the first failure right above it while `apart`'s producers
/// passed the pass. A pass makes this producer answer both trees, so the next judgement names the
/// culprit as before. A failure is recorded as an `infra_failure` with [`APART`] (`run_at`):
/// the pass stands, and this machine leaves the check to the others.
fn at_pass(
    repo: &Repo,
    (keys, writer): (&Keys, &Writer),
    (red, id, asked): (&Red, &CheckId, &[String]),
    (window, mark): (Value, &Mark),
    apart: &crate::red::Apart,
) -> Result<Value, String> {
    let mut window = window;
    window[APART] = json!(apart.passed_by);
    let answer = match run_at(
        repo,
        keys,
        writer,
        (id, ("bisect", window)),
        (&mark.landing, None, asked),
        Under::FirstParent,
    )? {
        Ok(answer) => answer,
        Err(why) => return Ok(not_run(red, &why, &[])),
    };
    let outcome = match answer.verdict {
        Verdict::Pass => AT_PASS.0,
        Verdict::InfraFailure if answer.apart => AT_PASS.1,
        Verdict::ProductFailure | Verdict::InfraFailure | Verdict::Unknown => "undecided",
    };
    Ok(json!({
        "check": red.check,
        "environment": red.environment,
        "outcome": outcome,
        "culprit": null,
        "tested": [tested_json(mark, answer.verdict)],
        "runs": 1,
        "bound": 1,
    }))
}

/// The outcomes of [`once`] on the base of a range with no pass: a pass, and a
/// failure.
const ON_BASE: (&str, &str) = ("base_passed", "base_failed");

/// The outcomes of [`once`] on the newest pass a red's walk read past (G1279).
const READ_PAST: (&str, &str) = ("read_past_passed", "read_past_failed");

/// G1279: the newest pass the walk of `suspect` read past, when it lies in the red's range or
/// above it; one below the range says nothing of it.
fn read_past(suspect: &Suspect) -> Option<&Mark> {
    let mark = &suspect.unran.as_ref()?.mark;
    suspect
        .landings
        .iter()
        .chain(&suspect.failing)
        .any(|landing| landing.landing == mark.landing)
        .then_some(mark)
}

/// The outcomes of [`once`] on a newest failure that changed the check.
const NEW_CHECK: (&str, &str) = ("new_check_passed", "new_check_failed");

/// The outcomes of [`once`] of the old check on the merge that changed it, whose new check
/// failed there (G1147).
const OLD_CHECK: (&str, &str) = ("old_check_passed", "old_check_failed");

/// G1147: why a runner that ran the old check on `change`, the merge that changed it, runs
/// nothing there again: that run decided nothing (an infra failure, say).
fn old_check_undecided(change: &Mark) -> String {
    format!(
        "this box ran the old check at {}, the merge that changed it, and the run decided nothing",
        change.named()
    )
}

/// The one run of `red`'s check (`id`) on `mark` `under` a policy, named by `outcomes` (a
/// pass, a failure): as a change of nothing on it under its own policy (and 402), or
/// as a bisect step under its first parent's (G1147).
///
/// `mark` is the oldest landing of a range with no pass; the
/// landing that added the check has no first parent whose policy lists it. A pass makes it the
/// range's good end, and the next pass bisects above it; a failure at the landing that added the
/// check, or at main's first landing, makes the red the check's own, and one at the oldest
/// landing read, with main going on below it, makes the judgement read on past it
/// (`crate::red`, G944).
///
/// `mark` is the newest failure, a merge that changed the check,
/// whose post run judged it with the old check (G91). A pass answers the check there, and the red
/// clears with no other merge; a failure is the new check's own, and the red names it.
///
/// G1147 ([`OLD_CHECK`]): `mark` is the merge that changed the check, where the new check failed,
/// with merges between it and the old check's pass. A failure there is the old
/// check's, so the range moves below the change and the next pass bisects it; a pass leaves the
/// red with the change (`crate::red`).
fn once(
    repo: &Repo,
    (keys, writer): (&Keys, &Writer),
    (red, id, asked): (&Red, &CheckId, &[String]),
    (window, mark): (Value, &Mark),
    ((passed, failed), under): ((&str, &str), Under),
) -> Result<Value, String> {
    let verdict = match run_at(
        repo,
        keys,
        writer,
        (id, ("bisect", window)),
        (&mark.landing, None, asked),
        under,
    )? {
        Ok(answer) => answer.verdict,
        Err(why) => return Ok(not_run(red, &why, &[])),
    };
    let outcome = match verdict {
        Verdict::Pass => passed,
        Verdict::ProductFailure => failed,
        Verdict::InfraFailure | Verdict::Unknown => "undecided",
    };
    Ok(json!({
        "check": red.check,
        "environment": red.environment,
        "outcome": outcome,
        "culprit": null,
        "tested": [tested_json(mark, verdict)],
        "runs": 1,
        "bound": 1,
    }))
}

/// How long at most a check that no worker answered on this box waits before this box tries it
/// again (seen 2026-10-28: the one post runner waited 383-400 s on each of
/// eight worker tickets that never started, and wrote no record, so the same check came first
/// in every pass and its other post checks were silent for two hours). A record of the check
/// ends the wait.
const UNAVAILABLE_WAIT: std::time::Duration = std::time::Duration::from_hours(1);

/// How long at least such a check waits (G633, seen 2026-11-02: one try that ended
/// unanswered after 12 s held a post check for the whole hour). Between the two, it waits
/// [`UNAVAILABLE_COST_FACTOR`] times what its try cost, so tries no worker answers take at most a
/// tenth of the box's time. It is longer than [`HOLDING_UNAVAILABLE_WAIT`], the wait `run_at`
/// checks again, so `tips` alone decides a green check's wait.
const UNAVAILABLE_FLOOR: std::time::Duration = std::time::Duration::from_mins(10);

/// How many times its try's cost a check no worker answered waits.
const UNAVAILABLE_COST_FACTOR: u64 = 10;

/// How long a check that holds changes waits instead: a red check, or one whose fix waits for its
/// run (G573, seen 2026-10-29: a scripts check's fix waited for its run, one worker did
/// not answer it, and ten changes on its paths waited the whole hour for the next try). Each
/// other post check of its environment still gets the passes in between.
const HOLDING_UNAVAILABLE_WAIT: std::time::Duration = std::time::Duration::from_mins(5);

/// [`HOLDING_UNAVAILABLE_WAIT`] when the check `holds` changes, else [`UNAVAILABLE_COST_FACTOR`]
/// times `cost_s`, from [`UNAVAILABLE_FLOOR`] to [`UNAVAILABLE_WAIT`]; a test build honours
/// `BAY_TEST_HOLDING_UNAVAILABLE_WAIT_S` and `BAY_TEST_UNAVAILABLE_FLOOR_S`, a release build never
/// does.
fn unavailable_wait(holds: bool, cost_s: u64) -> std::time::Duration {
    let knob = |var: &str, wait: std::time::Duration| {
        if crate::version::TEST_HOOKS
            && let Some(secs) = std::env::var(var).ok().and_then(|secs| secs.parse().ok())
        {
            return std::time::Duration::from_secs(secs);
        }
        wait
    };
    if holds {
        return knob(
            "BAY_TEST_HOLDING_UNAVAILABLE_WAIT_S",
            HOLDING_UNAVAILABLE_WAIT,
        );
    }
    let floor = knob("BAY_TEST_UNAVAILABLE_FLOOR_S", UNAVAILABLE_FLOOR);
    std::time::Duration::from_secs(cost_s.saturating_mul(UNAVAILABLE_COST_FACTOR))
        .max(floor)
        .min(UNAVAILABLE_WAIT)
}

/// When no worker answered a check on this box, to the Unix second, and what that try cost.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Unanswered {
    at: u64,
    cost_s: u64,
}

/// The file where this box notes the checks no worker answered: `<check>@<environment>` to its
/// [`Unanswered`].
fn unavailable_file(repo: &Repo) -> std::path::PathBuf {
    repo.common_dir.join("bay").join("post-unavailable.json")
}

fn unavailable_key(id: &CheckId) -> String {
    format!("{}@{}", id.id, id.environment)
}

/// The notes in [`unavailable_file`]; none when it cannot be read, so a check is tried once
/// more.
fn unavailable_notes(repo: &Repo) -> std::collections::BTreeMap<String, Unanswered> {
    std::fs::read_to_string(unavailable_file(repo))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Records that no worker answered `id` (`Some`), or, with `None`, that it has a record again.
/// One piece at a time reads and writes the file (#123), so no piece drops another's note.
fn note_unavailable(repo: &Repo, id: &CheckId, now: Option<Unanswered>) {
    static NOTING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _noting = NOTING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut notes = unavailable_notes(repo);
    let key = unavailable_key(id);
    let changed = match now {
        Some(now) => notes.insert(key, now) != Some(now),
        None => notes.remove(&key).is_some(),
    };
    if !changed {
        return;
    }
    let path = unavailable_file(repo);
    let tmp = path.with_extension("tmp");
    if let Ok(text) = serde_json::to_string(&notes)
        && std::fs::write(&tmp, text).is_ok()
    {
        let _ = crate::durable::rename(&tmp, &path);
    }
}

/// The seconds `id` still waits, when no worker answered it here within [`unavailable_wait`];
/// shorter when the check `holds` changes.
fn waits_for_a_worker(repo: &Repo, id: &CheckId, holds: bool) -> Option<u64> {
    let note = *unavailable_notes(repo).get(&unavailable_key(id))?;
    let left = note
        .at
        .saturating_add(unavailable_wait(holds, note.cost_s).as_secs())
        .saturating_sub(crate::live::unix_now());
    (left > 0).then_some(left)
}

/// The policy a run on a landing is judged under.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Under {
    /// The landing's first parent's, as its post check is (G91): a post run and a bisect step.
    FirstParent,
    /// The landing's own, as a change of nothing on it: a warm run on the tip, and the run on the
    /// base of a red's range, whose first parent's policy may not list the check.
    Itself,
}

/// Runs `red`'s post check on landing `commit` `under` a policy and records its verdict as this
/// box's post evidence on the landing's tree, pushed. `Ok(Err(why))` when it cannot run here.
#[allow(clippy::too_many_lines)]
fn run_at(
    repo: &Repo,
    keys: &Keys,
    writer: &Writer,
    (id, why): (&CheckId, (&'static str, Value)),
    (commit, since, rerun): (&str, Option<(&str, &str)>, &[String]),
    under: Under,
) -> Result<Result<Answer, String>, String> {
    let (field, mut body) = why;
    // G1138: a bisect step's record names the units it asked, so a run that asked them is told
    // from one of an older bay that asked none ([`asked_or_ran`]).
    if field == "bisect" && !rerun.is_empty() && body.is_object() {
        body["rerun"] = json!(rerun);
    }
    // A post run and a bisect step judge a red check (a post run of a green one passed the
    // longer wait in `tips`); a warm run holds nothing.
    if let Some(left) = waits_for_a_worker(repo, id, field != "warm") {
        return Ok(Err(format!(
            "no worker answered the check here lately; it is tried again in {left} s"
        )));
    }
    let git = &repo.git;
    // A warm run, and the run on a red's base, is a candidate of no change on its commit, judged
    // as one on it: its base is the commit itself. A post run and a bisect step judge a landing
    // under its first parent.
    let warm = field == "warm";
    let base = match under {
        Under::Itself => commit.to_owned(),
        Under::FirstParent => rev(git, &format!("{commit}^1"))?,
    };
    let tree = tree_of(git, commit)?;
    let base_tree = tree_of(git, &base)?;
    let stage = if warm {
        crate::policy::Stage::Pre
    } else {
        crate::policy::Stage::Post
    };
    let mut only = match alone(git, writer, id, &base, stage)? {
        Ok(only) => only,
        Err(why) => return Ok(Err(why)),
    };
    // A bisect step asks whether one landing fails, once: its own rerun at the suspect rules
    // out a flake ([`bisect`]), so a post check's retries (0.6.6) are for its run on the tip.
    if field == "bisect" {
        for entry in &mut only.checks {
            entry.retry_on_failure = 0;
        }
    }
    // A post run on the tip names what changed since `since` (G439, G1421); a bisect step names
    // its landing's own change, which is what it judges.
    let changed = match since {
        Some((_, from)) => changed_since(git, from, commit)?,
        None => check::changed_paths(git, &base, commit)?,
    };
    let run = writer.records(git, &tree, id)? + 1;
    let short = commit.get(..12).unwrap_or(commit);
    // Seen (2026-10-27): the id named no check, so the second post check on a tip
    // took the first one's evidence id, its record was refused as a second record under one id,
    // and every later post check of that tip never ran: four of five were silent for 22 hours.
    // #123: two checks of one id in two environments run side by side on one tip, so the id,
    // and the scratch it names, names the environment too.
    let word = |text: &str| -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let candidate_id = format!(
        "{field}-{}-{}-{short}-{run}",
        word(&id.id),
        word(&id.environment)
    );
    let scratch = check::scratch_root(&repo.common_dir)?.join(&candidate_id);
    let _cleanup = crate::run::Scratch(scratch.clone());
    let mut keep = |record: &mut EvidenceRecord| -> Result<(), String> {
        // Post evidence, as a post producer writes it: no pre-publication provenance. A warm
        // record is pre-publication evidence of the tip, and keeps it, so a candidate carries it.
        if !warm {
            record.policy_provenance = None;
        }
        // G1014: a run at a red's pass by a producer that failed the first failure ([`at_pass`])
        // carries the producers that passed there, which its record keeps on a failure alone.
        let mut body = body.clone();
        let apart = body.as_object_mut().and_then(|body| body.remove(APART));
        record.unknown.insert(field.to_owned(), body);
        if let Some(apart) = apart
            && fails(record, rerun)
        {
            let passed_by: Vec<&str> = apart
                .as_array()
                .map(|names| names.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let failed = record
                .why
                .take()
                .map(|why| format!(": {why}"))
                .unwrap_or_default();
            record.verdict = Verdict::InfraFailure;
            record.why = Some(format!(
                "this machine failed the check on a tree that passed on {}, so the failure is the \
                 machine's, not the code's{failed}",
                passed_by.join(", ")
            ));
            record.unknown.insert(APART.to_owned(), apart);
        }
        // The producer signs outside the check's sandbox, after reading its output.
        if let Some(signer) = &writer.signer {
            record.sign(&signer.key)?;
        }
        evidence::append(git, &writer.name, record)
    };
    // S5: a post run on main's tip is offered groups of units from the newest
    // record of a check with `reuse = "units"` on the landing's first parent or on the tip it
    // last ran on (`since`); a bisect step and a warm run judge their commit whole.
    let reusable = if field == "post" && only.checks.iter().any(|entry| entry.reuse.is_some()) {
        let mut trees = vec![base_tree.clone()];
        if let Some((since, _)) = since {
            let since_tree = tree_of(git, since)?;
            if !trees.contains(&since_tree) {
                trees.push(since_tree);
            }
        }
        let names: Vec<&str> = trees.iter().map(String::as_str).collect();
        let registry = Registry::current(git)?;
        let read: Vec<evidence::EvidenceRecord> = evidence::records_for_many(git, &names)?
            .into_iter()
            .flatten()
            .collect();
        evidence::counted(git, read, registry.as_ref())?
    } else {
        Vec::new()
    };
    let started = std::time::Instant::now();
    let ran = check::run_all(
        git,
        &scratch,
        &only,
        &Candidate {
            commit,
            tree: &tree,
            base: &base,
            base_tree: &base_tree,
            onto: &base,
            change: None,
            changed_paths: &changed,
            id: &candidate_id,
            policy_provenance: crate::policy::Provenance::Bay,
            inputs: &[],
            // G821 (seen 2026-11-19): an adapter that picks tests by changed paths
            // keeps its whole suite for a bisect step, whose range is not the one it judges.
            turn: Some(field),
            rerun,
            retry: 0,
            may_lack: &[],
            only: false,
        },
        &writer.name,
        &check::Limits {
            budget: None,
            finished: Vec::new(),
            asked: Vec::new(),
            heartbeat: None,
            hidden: check::hidden_for(repo, keys),
            sandbox: check::Sandbox::here().of_box(git),
            // Bisection asks whether each commit fails, whole: no base excuses a failure.
            baseline: None,
            reusable,
            parallel: 1,
            halt: None,
        },
        &mut check::Hooks {
            keep: &mut keep,
            beat: &mut || {},
            seen: None,
            base_again: None,
        },
    );
    let _ = check::remove_tree(&scratch);
    // G1256: a bisect step answers the units it asked, not the others its run failed.
    let asked: &[String] = if field == "bisect" { rerun } else { &[] };
    answered(repo, writer, (id, asked), (ran?, started.elapsed()))
}

/// What `ran` answered for `id`, or for its units `asked`, in `took`: its verdict, its record
/// pushed; or why it gave none. A check no worker answers is noted with what its try cost, so this
/// box waits before it tries it again.
fn answered(
    repo: &Repo,
    writer: &Writer,
    (id, asked): (&CheckId, &[String]),
    (ran, took): (check::Ran, std::time::Duration),
) -> Result<Result<Answer, String>, String> {
    if let Some((_, reason)) = ran.unavailable {
        let note = Unanswered {
            at: crate::live::unix_now(),
            cost_s: took.as_secs(),
        };
        note_unavailable(repo, id, Some(note));
        return Ok(Err(format!("no worker answers the check: {reason}")));
    }
    let Some(answer) = Answer::of(&ran.records, asked) else {
        return Ok(Err("the check wrote no record".to_owned()));
    };
    note_unavailable(repo, id, None);
    crate::publish::push_written(repo, &writer.name, &ran.records).map_err(|error| {
        format!("the post check's record is written here but not pushed: {error}")
    })?;
    Ok(Ok(answer))
}

/// What one run of a check answered on its tree, its reruns with it, as evidence combines a
/// tree's records: a `product_failure` with a later `pass` is `flaky` (0.6.6: a post check's
/// retry that passed), a `product_failure` alone a failure, a `pass` alone a pass, and a run
/// that neither passed nor failed its last record's verdict.
///
/// G1256 (seen 2026-12-21: a bisect step whose run failed another unit and passed the
/// red's was read as a failure of the red, so the bisect went on in the older half and named a
/// merge that broke nothing of it): a run that asked units answers for them alone. A failure of
/// other units is no failure of them ([`fails`]): it is a pass when a record passed each one, and
/// `unknown` when none did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Answer {
    verdict: Verdict,
    flaky: bool,
    /// G1014: a record of the run is a failure at a red's pass made the machine's ([`APART`]).
    apart: bool,
}

/// G1256: whether `record` is a failure of the units `asked`: it failed one of them, or it names
/// no unit it failed, or none was asked.
fn fails(record: &EvidenceRecord, asked: &[String]) -> bool {
    let mut named = record
        .units
        .iter()
        .filter(|unit| unit.verdict == Verdict::ProductFailure)
        .peekable();
    record.verdict == Verdict::ProductFailure
        && (asked.is_empty()
            || named.peek().is_none()
            || named.any(|unit| asked.contains(&unit.id)))
}

impl Answer {
    fn of(records: &[EvidenceRecord], asked: &[String]) -> Option<Self> {
        let last = match records.last()? {
            record if record.verdict == Verdict::ProductFailure && !fails(record, asked) => {
                Verdict::Unknown
            }
            record => record.verdict,
        };
        let failed = records.iter().any(|record| fails(record, asked));
        let passed = records.iter().any(|record| {
            record.verdict == Verdict::Pass
                || (record.verdict == Verdict::ProductFailure
                    && !fails(record, asked)
                    && asked.iter().all(|unit| record.passed_unit(unit)))
        });
        let verdict = if failed {
            Verdict::ProductFailure
        } else if passed {
            Verdict::Pass
        } else {
            last
        };
        Some(Self {
            verdict,
            flaky: failed && passed,
            apart: records
                .iter()
                .any(|record| record.unknown.contains_key(APART)),
        })
    }

    /// The word a post work row says: the verdict, or `flaky`.
    fn word(self) -> Value {
        if self.flaky {
            json!("flaky")
        } else {
            json!(self.verdict)
        }
    }
}

/// The policy at `base` with check `id` alone, a required post check whatever the landing's
/// diff: a bisect asks what each tree does. The manifest digest stays the base's, so the
/// record answers the check there. `Ok(Err(why))` when it cannot answer it.
fn alone(
    git: &Git,
    writer: &Writer,
    id: &CheckId,
    base: &str,
    stage: crate::policy::Stage,
) -> Result<Result<crate::policy::Policy, String>, String> {
    // G91: a landing's post check is judged in the policy at its first parent.
    let Some(policy) = crate::policy::load_at(git, base).map_err(String::from)? else {
        return Ok(Err(format!("{base} has no policy to run the check under")));
    };
    let Some(entry) = policy.check(id).filter(|entry| entry.stage == stage) else {
        return Ok(Err(format!(
            "the policy at {base} has no {stage:?} check {} in {}",
            id.id, id.environment
        )));
    };
    // G163: a record from a producer the check does not list answers nothing.
    if entry
        .producers
        .as_ref()
        .is_some_and(|names| !names.contains(&writer.name))
    {
        return Ok(Err(format!(
            "the check's producers do not list {}, so its runs would answer nothing",
            writer.name
        )));
    }
    let listed = if stage == crate::policy::Stage::Post {
        &policy.post
    } else {
        &policy.manifest
    };
    let Some(manifest) = listed
        .iter()
        .find(|post| post.id == id.id && post.environment == id.environment)
        .cloned()
    else {
        return Ok(Err(format!("the check {} is quarantined at {base}", id.id)));
    };
    let mut entry = entry.clone();
    entry.history_paths = entry.when_paths.take();
    let mut only = policy;
    only.checks = vec![entry];
    only.manifest = vec![manifest];
    Ok(Ok(only))
}

fn not_run(red: &Red, why: &str, tested: &[Value]) -> Value {
    json!({
        "check": red.check,
        "environment": red.environment,
        "outcome": "not_run",
        "why": why,
        "tested": tested,
        "runs": tested.len(),
    })
}

fn mark_json(mark: &Mark) -> Value {
    json!({"landing": mark.landing, "change": mark.change})
}

fn tested_json(mark: &Mark, verdict: Verdict) -> Value {
    json!({"landing": mark.landing, "change": mark.change, "verdict": verdict})
}

fn rev(git: &Git, name: &str) -> Result<String, String> {
    git.run(&["rev-parse", "--verify", "-q", name])
        .map(|out| out.trim().to_owned())
        .map_err(|_| format!("{name} is not a commit here"))
}

fn tree_of(git: &Git, commit: &str) -> Result<String, String> {
    rev(git, &format!("{commit}^{{tree}}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// G1433: only a check that answered since ends a bisect: not a red, a repair that has not
    /// run, or an answer older than the window. Another environment's red is another red.
    #[test]
    fn a_bisect_ends_only_when_its_red_did() {
        let red = |environment: &str| -> Red {
            serde_json::from_value(json!({"check": "suite", "environment": environment,
                "paths": null, "landing": "1", "change": null}))
            .unwrap()
        };
        let pending = |state| crate::red::Pending {
            check: "suite".to_owned(),
            environment: "lab".to_owned(),
            paths: None,
            state,
            window: 1,
            oldest: None,
            fix: None,
        };
        let mut now = crate::red::Judgement::default();
        assert!(!stands(&now, &red("lab")));
        now.red = vec![red("lab")];
        assert!(stands(&now, &red("lab")));
        assert!(!stands(&now, &red("desk")));
        now.fixing = std::mem::take(&mut now.red);
        assert!(stands(&now, &red("lab")));
        now.fixing.clear();
        now.pending = vec![pending(crate::red::PENDING_BEYOND_WINDOW)];
        assert!(stands(&now, &red("lab")));
        // A newer landing whose run has not come yet takes nothing from the pass below it.
        now.pending = vec![pending(crate::red::PENDING)];
        assert!(!stands(&now, &red("lab")));
    }

    /// The runner that runs `entry` on main's tip, with no runner slow.
    fn owner_of<'a>(entry: &crate::policy::CheckEntry, me: &'a str, live: &'a [Value]) -> &'a str {
        owner_among(entry, me, (live, &BTreeSet::new()), runs_on_tip)
    }

    /// G981: a post check stays with the runner that runs it, and leaves a runner that runs
    /// another piece in its environment for one free there.
    #[test]
    fn a_runner_busy_in_the_environment_does_not_stand_for_its_checks() {
        let entry: crate::policy::CheckEntry = toml::from_str(
            "id = \"suite\"\nenvironment = \"lab\"\nstage = \"post\"\ncommand = \"c\"\n\
             adapter = [\"c\"]\nexpected_minimum = 1\ntimeout_s = 60\n",
        )
        .unwrap();
        let names = ["runner-a", "runner-b", "runner-c"];
        let heavy = *names
            .iter()
            .max_by_key(|runner| (weight(&entry, runner), **runner))
            .unwrap();
        let light: Vec<&str> = names.iter().copied().filter(|it| *it != heavy).collect();
        let (me, peer) = (light[0], light[1]);
        let presence = |name: &str, posting: Value| json!({"executor": name, "environments": {"source": "default"}, "posting": posting});
        let idle = |name: &str| presence(name, json!([]));
        let busy = |name: &str, check: &str, environment: &str| {
            presence(
                name,
                json!([{"environment": environment, "kind": "post", "checks": [check]}]),
            )
        };
        // G822 as before: the heaviest runner owns the check.
        assert_eq!(owner_of(&entry, me, &[idle(heavy), idle(peer)]), heavy);
        // Busy with another check of the environment: the heavier of the others.
        let other = heaviest_of(&entry, me, peer);
        assert_eq!(
            owner_of(&entry, me, &[busy(heavy, "slow", "lab"), idle(peer)]),
            other
        );
        assert_eq!(other, heaviest(&entry, [me, peer].into_iter()).unwrap());
        // Busy in another environment: it still owns the check.
        assert_eq!(
            owner_of(&entry, me, &[busy(heavy, "slow", "elsewhere"), idle(peer)]),
            heavy
        );
        // Every other runner busy in the environment: `me`.
        assert_eq!(
            owner_of(
                &entry,
                me,
                &[busy(heavy, "slow", "lab"), busy(peer, "other", "lab")]
            ),
            me
        );
        // A runner that runs the check keeps it, whatever it weighs.
        assert_eq!(
            owner_of(&entry, me, &[idle(heavy), busy(peer, "suite", "lab")]),
            peer
        );
        // A presence from before G981 names no piece: it stands.
        let old = json!({"executor": heavy, "environments": {"source": "default"}});
        assert_eq!(owner_of(&entry, me, &[old, idle(peer)]), heavy);
        // `me`'s own presence never takes `me` out.
        assert_eq!(
            owner_of(&entry, heavy, &[busy(heavy, "slow", "lab"), idle(peer)]),
            heavy
        );
    }

    /// G1122: a runner busy in the environment still stands for its checks while its piece is
    /// younger than its live window, as a piece that short may have ended already.
    #[test]
    fn a_busy_runner_stands_while_its_piece_is_younger_than_its_live_window() {
        let entry: crate::policy::CheckEntry = toml::from_str(
            "id = \"suite\"\nenvironment = \"lab\"\nstage = \"post\"\ncommand = \"c\"\n\
             adapter = [\"c\"]\nexpected_minimum = 1\ntimeout_s = 60\n",
        )
        .unwrap();
        let names = ["runner-a", "runner-b", "runner-c"];
        let heavy = *names
            .iter()
            .max_by_key(|runner| (weight(&entry, runner), **runner))
            .unwrap();
        let light: Vec<&str> = names.iter().copied().filter(|it| *it != heavy).collect();
        let (me, peer) = (light[0], light[1]);
        let other = heaviest_of(&entry, me, peer);
        let idle = json!({"executor": peer, "environments": {"source": "default"}, "posting": []});
        // Beaten at 10:01:00 with a cadence of 10 s: a live window of 60 s.
        let busy = |since: Option<&str>| {
            let mut piece = json!({"environment": "lab", "kind": "post", "checks": ["slow"]});
            if let Some(since) = since {
                piece["since"] = json!(since);
            }
            json!({
                "executor": heavy,
                "environments": {"source": "default"},
                "at": "2026-12-11T10:01:00Z",
                "cadence_s": 10,
                "posting": [piece],
            })
        };
        // 5 s into its piece (the fleet case): it stands, so `me` leaves the check to it.
        let young = busy(Some("2026-12-11T10:00:55Z"));
        assert_eq!(owner_of(&entry, me, &[young, idle.clone()]), heavy);
        // One second short of its window: it still stands.
        let nearly = busy(Some("2026-12-11T10:00:01Z"));
        assert_eq!(owner_of(&entry, me, &[nearly, idle.clone()]), heavy);
        // A whole window into its piece (G981's long run): a runner free there takes the check.
        let long = busy(Some("2026-12-11T10:00:00Z"));
        assert_eq!(owner_of(&entry, me, &[long, idle.clone()]), other);
        // A piece that says no start, from before G1122: as G981.
        assert_eq!(owner_of(&entry, me, &[busy(None), idle]), other);
    }

    /// G1176: an owner that runs the check now keeps it when no answer is on main's newest
    /// landings and the check is overdue; an owner idle there, or one whose piece is as old as the
    /// check's timeout, leaves it to `me` as G1019 does.
    #[test]
    fn an_owner_that_runs_the_check_keeps_it_when_it_is_overdue() {
        let entry: crate::policy::CheckEntry = toml::from_str(
            "id = \"suite\"\nenvironment = \"lab\"\nstage = \"post\"\ncommand = \"c\"\n\
             adapter = [\"c\"]\nexpected_minimum = 1\ntimeout_s = 3360\n",
        )
        .unwrap();
        let names = ["runner-a", "runner-b"];
        let heavy = *names
            .iter()
            .max_by_key(|runner| (weight(&entry, runner), **runner))
            .unwrap();
        let me = *names.iter().find(|it| **it != heavy).unwrap();
        let presence = |posting: Value| {
            json!({
                "executor": heavy,
                "environments": {"source": "default"},
                "at": "2026-12-14T01:42:51Z",
                "cadence_s": 10,
                "posting": posting,
            })
        };
        let running = |since: &str| {
            presence(
                json!([{"environment": "lab", "kind": "post", "checks": ["suite"], "since": since}]),
            )
        };
        let now = crate::clock::unix_of("2026-12-14T01:42:51Z").unwrap();
        let ask = |live: &[Value]| {
            left_to(
                &entry,
                (me, live, &BTreeSet::new()),
                None,
                (Some(now - 60), now),
                (|| true, || true),
            )
        };
        // 2,228 s into its run (the fleet case): it keeps the check.
        assert_eq!(
            ask(&[running("2026-12-14T01:05:43Z")]).as_deref(),
            Some(heavy)
        );
        // A run as old as the check's timeout has ended: `me` runs it, as G1019.
        assert_eq!(ask(&[running("2026-12-14T00:46:51Z")]), None);
        // An idle owner, and the check overdue: `me` runs it, as G1019.
        assert_eq!(ask(&[presence(json!([]))]), None);
        // An owner that runs another check of the environment does not stand (G981): `me` runs it.
        let other = presence(
            json!([{"environment": "lab", "kind": "post", "checks": ["slow"], "since": "2026-12-14T01:05:43Z"}]),
        );
        assert_eq!(ask(&[other]), None);
    }

    /// G1431: a runner that bisects a check leaves its run on main's tip to a runner free there
    /// at once, and keeps the bisect itself.
    #[test]
    fn a_runner_that_bisects_a_check_leaves_its_run_on_the_tip_to_a_free_one() {
        let entry: crate::policy::CheckEntry = toml::from_str(
            "id = \"suite\"\nenvironment = \"lab\"\nstage = \"post\"\ncommand = \"c\"\n\
             adapter = [\"c\"]\nexpected_minimum = 1\ntimeout_s = 3360\n",
        )
        .unwrap();
        let names = ["runner-a", "runner-b"];
        let heavy = *names
            .iter()
            .max_by_key(|runner| (weight(&entry, runner), **runner))
            .unwrap();
        let light = *names.iter().find(|it| **it != heavy).unwrap();
        // Beaten with a cadence of 10 s: a live window of 60 s.
        let running = |name: &str, kind: &str, since: &str| {
            json!({
                "executor": name,
                "environments": {"source": "default"},
                "at": "2027-01-01T21:53:00Z",
                "cadence_s": 10,
                "posting": [
                    {"environment": "lab", "kind": kind, "checks": ["suite"], "since": since}
                ],
            })
        };
        let now = crate::clock::unix_of("2027-01-01T21:53:00Z").unwrap();
        let tip = |me: &str, live: &[Value]| {
            left_to(
                &entry,
                (me, live, &BTreeSet::new()),
                None,
                (Some(now - 60), now),
                (|| false, || false),
            )
        };
        let long = "2027-01-01T21:47:55Z";
        // The fleet case: whichever runner bisects, the other runs the check on the tip.
        assert_eq!(tip(light, &[running(heavy, "bisect", long)]), None);
        assert_eq!(tip(heavy, &[running(light, "bisect", long)]), None);
        // And the bisect stays with the runner that runs it, and waits for no long run on the tip.
        let bisector = |me: &str, live: &[Value]| {
            owner_among(&entry, me, (live, &BTreeSet::new()), bisects_now).to_owned()
        };
        assert_eq!(bisector(heavy, &[running(light, "bisect", long)]), light);
        assert_eq!(bisector(light, &[running(heavy, "bisect", long)]), heavy);
        assert_eq!(bisector(heavy, &[running(light, "post", long)]), heavy);
        assert_eq!(bisector(light, &[running(heavy, "post", long)]), light);
        // A bisect younger than the live window too: a tip run of that age still stands (G1122).
        let young = "2027-01-01T21:52:55Z";
        assert_eq!(tip(light, &[running(heavy, "bisect", young)]), None);
        assert_eq!(
            tip(light, &[running(heavy, "post", young)]).as_deref(),
            Some(heavy)
        );
        // A run on the tip keeps the check, as before (G981).
        assert_eq!(
            tip(heavy, &[running(light, "post", long)]).as_deref(),
            Some(light)
        );
    }

    /// The heavier of `a` and `b` for `entry`, by hand.
    fn heaviest_of<'a>(entry: &crate::policy::CheckEntry, a: &'a str, b: &'a str) -> &'a str {
        if (weight(entry, a), a) >= (weight(entry, b), b) {
            a
        } else {
            b
        }
    }

    /// G1061: a run newer than the newest failure that was asked units again, named each one
    /// gone and ran none is seen; one that kept or ran a unit, was asked nothing, ran another
    /// check, or ran on the failing landing itself is not.
    #[test]
    fn a_run_that_found_every_asked_unit_gone_and_ran_none_is_seen() {
        let id = CheckId::new("suite", "lab");
        let run = |check: &str, units: Value, rerun: &[&str], gone: &[&str]| -> EvidenceRecord {
            serde_json::from_value(json!({
                "schema": evidence::EVIDENCE_SCHEMA, "id": "ci/1", "kind": "check",
                "subject": {"tree": "t", "commit": "c", "base_tree": "b"},
                "check": {"id": check, "environment": "lab"},
                "policy_revision": 1, "manifest_digest": "m",
                "producer": {"name": "ci", "version": "1"},
                "verdict": "unknown", "at": "now", "units": units,
                "post": {"rerun": rerun}, "gone": gone,
            }))
            .unwrap()
        };
        let noted = |records: Vec<EvidenceRecord>| {
            std::sync::Arc::new(Noted {
                records,
                unverified: BTreeSet::new(),
            })
        };
        let after = |record: EvidenceRecord| {
            vec![
                ("new".to_owned(), noted(vec![record])),
                ("failed".to_owned(), noted(Vec::new())),
            ]
        };
        let ran = json!([{"id": "u3", "verdict": "pass"}]);
        assert!(all_gone(
            &after(run("suite", json!([]), &["u1"], &["u1"])),
            "failed",
            &id
        ));
        for kept in [
            run("suite", json!([]), &["u1", "u2"], &["u1"]),
            run("suite", ran, &["u1"], &["u1"]),
            run("suite", json!([]), &[], &[]),
            run("other", json!([]), &["u1"], &["u1"]),
        ] {
            assert!(!all_gone(&after(kept), "failed", &id));
        }
        let on_the_failure = vec![
            ("new".to_owned(), noted(Vec::new())),
            (
                "failed".to_owned(),
                noted(vec![run("suite", json!([]), &["u1"], &["u1"])]),
            ),
        ];
        assert!(!all_gone(&on_the_failure, "failed", &id));
    }

    /// G1287: a tree's records are read once, and again only when its note moves; a record that
    /// did not verify is asked again each time.
    #[test]
    fn a_trees_records_are_read_again_only_when_its_note_moved() {
        // GIVEN two trees, each with the record of one producer
        let dir = std::env::temp_dir().join(format!("bay-bisect-noted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = Git::new(&dir);
        git.run(&["init", "-q"]).unwrap();
        git.run(&["config", "user.name", "t"]).unwrap();
        git.run(&["config", "user.email", "t@example.com"]).unwrap();
        let tree = |text: &str| -> String {
            std::fs::write(dir.join("f"), text).unwrap();
            git.run(&["add", "f"]).unwrap();
            git.run(&["write-tree"]).unwrap().trim().to_owned()
        };
        let (one, two) = (tree("1"), tree("2"));
        let note = |producer: &str, tree: &str, verdict: &str| {
            let record = json!([{
                "schema": evidence::EVIDENCE_SCHEMA, "id": format!("{producer}/1"), "kind": "check",
                "subject": {"tree": tree, "commit": "c", "base_tree": "b"},
                "check": {"id": "suite", "environment": "lab"},
                "policy_revision": 1, "manifest_digest": "m",
                "producer": {"name": producer, "version": "1"},
                "verdict": verdict, "at": "now", "signature": "s",
                "footprint": {"read": ["a", "b"]}, "gone": ["u1"],
            }]);
            let name = format!("--ref={}", evidence::notes_ref(producer));
            git.run(&["notes", &name, "add", "-f", "-m", &record.to_string(), tree])
                .unwrap();
        };
        note("ci", &one, "pass");
        note("ci", &two, "pass");
        let trees = [one.as_str(), two.as_str()];
        let verdicts = |noted: &Noted| -> Vec<(String, Verdict)> {
            noted
                .records
                .iter()
                .map(|record| (record.id.clone(), record.verdict))
                .collect()
        };

        // WHEN they are read, THEN each record is there without what its check read
        let first = noted_on(&git, None, &trees).unwrap();
        assert_eq!(verdicts(&first[1]), [("ci/1".to_owned(), Verdict::Pass)]);
        let record = &first[0].records[0];
        assert!(!record.unknown.contains_key("footprint") && record.signature.is_none());
        assert!(record.unknown.contains_key("gone"));

        // AND a read after nothing moved reads no note
        let again = noted_on(&git, None, &trees).unwrap();
        assert!(
            first
                .iter()
                .zip(&again)
                .all(|(a, b)| std::sync::Arc::ptr_eq(a, b))
        );

        // AND once one note moves, and another producer answers there, that tree alone is read
        note("ci", &two, "product_failure");
        note("other", &two, "pass");
        let moved = noted_on(&git, None, &trees).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first[0], &moved[0]));
        assert_eq!(
            verdicts(&moved[1]),
            [
                ("ci/1".to_owned(), Verdict::ProductFailure),
                ("other/1".to_owned(), Verdict::Pass)
            ]
        );

        // AND under a registry that names no such key each record is unverified, and is not kept
        let empty = git.run_with(&["mktree"], &[], Some(b"")).unwrap();
        let registry = git
            .run(&["commit-tree", "--no-gpg-sign", "-m", "r", empty.trim()])
            .unwrap();
        let registry = Registry::load_at(&git, registry.trim()).unwrap();
        let unverified = noted_on(&git, Some(&registry), &trees).unwrap();
        assert_eq!(unverified[1].records.len(), 2);
        assert_eq!(unverified[1].unverified.len(), 2);
        let again = noted_on(&git, Some(&registry), &trees).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&unverified[0], &again[0]));

        // AND a tree off the line is kept no more
        let whole = noted_on(&git, None, &trees).unwrap();
        noted_on(&git, None, &trees[1..]).unwrap();
        let back = noted_on(&git, None, &trees).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&whole[0], &back[0]));
        assert!(std::sync::Arc::ptr_eq(&whole[1], &back[1]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_bound_is_log2_of_the_range_and_one_rerun() {
        for (landings, runs) in [(2, 2), (3, 3), (4, 3), (5, 4), (8, 4), (9, 5)] {
            assert_eq!(bound(landings, 1), runs, "{landings} landings");
        }
    }

    /// G1004: with k probes a round, ⌈log_{k+1}(n)⌉ rounds of at most k runs, never more runs a
    /// round than the landings not yet known to fail, and one rerun.
    #[test]
    fn with_k_probes_a_round_the_rounds_are_log_k_plus_1_of_the_range() {
        for (landings, slots, rounds_of) in [
            (1, 4, 0),
            (2, 4, 1),
            (5, 4, 1),
            (6, 4, 2),
            (16, 4, 2),
            (25, 4, 2),
            (26, 4, 3),
            (16, 3, 2),
            (17, 3, 3),
            (16, 1, 4),
            (16, 0, 4),
        ] {
            assert_eq!(
                rounds(landings, slots),
                rounds_of,
                "{landings} landings, {slots} slots"
            );
        }
        assert_eq!(bound(2, 4), 2, "one landing to probe, one rerun");
        assert_eq!(
            bound(4, 4),
            4,
            "three landings to probe in one round, one rerun"
        );
        assert_eq!(bound(16, 4), 9, "two rounds of four, one rerun");
    }
}
