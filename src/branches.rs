//! G1390 (a team asked, 2026-12-29: its agents run where bay cannot, in a hosted session that
//! pushes only branches, so each finished branch waited for a person to land it): with
//! `[runner] merge_branches = ["merge/*"]` in `.bay/config.toml`, a runner merges each branch of
//! those names that plain Git pushed. The push is the submit: the runner runs `bay merge --from
//! <branch>`, so the branch waits in the same line and passes the same checks as every change. A
//! new push to the branch is taken in as the change's new draft (G1389).
//!
//! What bay did with the branch is its answer: the newest commit on `refs/bay/branch/<branch>`
//! ([`ANSWER_FILE`] in its tree, the same in words as its message), which the session that pushed it
//! reads with plain Git. Each new answer is an event too, told to the notify adapter.
//!
//! - One runner takes a branch: it first writes that it took it, by compare-and-swap, and a
//!   second one leaves a branch whose take may still run, or is younger than the takeover window.
//! - Every runner takes branches as one actor, [`ACTOR`], so any of them takes the next push in.
//!   Where requests are signed, each signs with its machine's agent key, as
//!   `<ACTOR>@<the key's name>`, and still goes on with another's change at once.
//! - An answer follows the very commit it submitted ([`Answer::revision`]): a change also merges an
//!   older push of its branch, and a push that did not merge is taken in again.
//! - An answer names the commit it is for. A branch whose tip has its answer is left alone; a
//!   fault is no answer, and is tried again after [`RETRY_S`], then less often; one of bay's own
//!   that stays ([`TRIES_MOST`]) is a refusal, so somebody hears of it.
//! - bay deletes no branch. Once a person or the host deleted it, its answer goes too.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::change::{Chain, ChangeState, OpState, Operation};
use crate::merge::{Merge, merge_onto};
use crate::names::{BRANCH, BRANCH_TIP};
use crate::registry::{KeyClass, Registry};
use crate::repo::Repo;
use crate::result::Reason;
use crate::signing::Keys;

/// The actor every runner takes a branch in as. A policy may name it as any other actor.
pub const ACTOR: &str = "bay-branches";

/// The one file of an answer's tree.
pub const ANSWER_FILE: &str = "answer.json";

/// The kind of the event each new answer is.
pub const KIND: &str = "branch";

/// How long one branch may take: its take-in, and the merge of one that no check covers.
const TAKE_BOUND: Duration = Duration::from_secs(300);

/// How long one pass may spend taking branches in; the rest wait for the next pass.
const PASS_BOUND: Duration = Duration::from_secs(120);

/// How long a branch that met a fault waits before a runner tries it again; each wait after is
/// twice as long, up to the most.
const RETRY_S: u64 = 120;
const RETRY_MOST_S: u64 = 3600;

/// How many times bay may fail on one commit before the answer is that a person must look.
const TRIES_MOST: u32 = 5;

/// How many files in conflict an answer names.
const PATHS_MOST: usize = 100;

/// How many units that did not pass an answer names, and how much of each one's output.
const FAILED_MOST: usize = 10;
const OUTPUT_MOST: usize = 4000;

/// What bay did with a branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// A runner is taking it in.
    Taken,
    /// Its change waits in the line.
    Waiting,
    /// A fault: no answer yet, and a runner tries it again.
    Retrying,
    Merged,
    Refused,
}

impl State {
    const fn word(self) -> &'static str {
        match self {
            Self::Taken => "taken",
            Self::Waiting => "waiting",
            Self::Retrying => "retrying",
            Self::Merged => "merged",
            Self::Refused => "refused",
        }
    }
}

/// One unit of a check that did not pass, and the end of what it printed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub unit: String,
    pub output: String,
}

/// `bay.branch/1`: the answer to one branch at one commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub schema: String,
    pub branch: String,
    /// The branch's tip this answers.
    pub commit: String,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    /// The commit on main, once merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What happened, in words.
    pub say: String,
    /// What the session that pushed the branch does next.
    pub next: String,
    /// The files that conflict with main.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    /// What did not pass in a check, with what it printed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<Failed>,
    /// How many times a runner took this commit in.
    #[serde(default)]
    pub tries: u32,
    /// The commit the change was submitted at: what becomes of that commit is this answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Whether bay itself failed, rather than something it waits for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fault: bool,
    /// The runner that wrote it.
    pub by: String,
}

impl Answer {
    fn new(branch: &str, commit: &str, state: State, say: String, by: &str) -> Self {
        Self {
            schema: "bay.branch/1".to_owned(),
            branch: branch.to_owned(),
            commit: commit.to_owned(),
            state,
            change: None,
            merged: None,
            reason: None,
            say,
            next: String::new(),
            conflicts: Vec::new(),
            failed: Vec::new(),
            tries: 0,
            revision: None,
            fault: false,
            by: by.to_owned(),
        }
    }

    /// Whether somebody gave its change up (`bay abandon`): nothing here is to mend.
    pub(crate) fn given_up(&self) -> bool {
        self.state == State::Refused && self.reason.as_deref() == Some("abandoned")
    }

    /// The answer in words: the message of its commit.
    pub(crate) fn message(&self) -> String {
        let mut text = format!(
            "{}: {} at {}\n\n{}\n",
            self.state.word(),
            self.branch,
            self.commit.get(..12).unwrap_or(&self.commit),
            self.say
        );
        if !self.conflicts.is_empty() {
            text.push_str("\nFiles in conflict with main:\n");
            for path in &self.conflicts {
                text.push_str("- ");
                text.push_str(path);
                text.push('\n');
            }
        }
        for failed in &self.failed {
            let _ = write!(text, "\n{}:\n", failed.unit);
            for line in failed.output.lines() {
                let _ = writeln!(text, "    {line}"); // never a trailer of the commit
            }
        }
        text.push_str("\nNext: ");
        text.push_str(&self.next);
        text.push('\n');
        text
    }

    /// The same answer with what its session does next, for main's branch `trunk`.
    fn with_next(mut self, trunk: &str) -> Self {
        self.next = match self.state {
            State::Waiting if self.reason.as_deref() == Some(Reason::ApprovalPending.code()) => {
                "a person must approve it; read this again later.".to_owned()
            }
            State::Waiting if self.reason.is_some() => format!(
                "read this again later; if it stays so, push {} again.",
                self.branch
            ),
            State::Refused if self.given_up() => format!(
                "somebody gave it up: ask whoever you work for before you push {} again.",
                self.branch
            ),
            State::Refused if self.fault => format!(
                "bay failed on it {} times: ask whoever runs bay here, then push {} again.",
                self.tries, self.branch
            ),
            State::Taken | State::Waiting => "nothing to do; read this again later.".to_owned(),
            State::Retrying => "nothing to do; bay tries again by itself.".to_owned(),
            State::Merged => {
                format!("start your next change on a new branch from the new {trunk}.")
            }
            State::Refused if self.reason.as_deref() == Some(Reason::MergeConflict.code()) => {
                format!(
                    "merge {trunk} into {branch}, settle the conflict, and push {branch} again.",
                    branch = self.branch
                )
            }
            State::Refused => format!(
                "fix it on {branch} and push {branch} again; bay takes each new push.",
                branch = self.branch
            ),
        };
        self
    }
}

/// An answer the remote holds, and when it was written.
struct Held {
    at: u64,
    answer: Answer,
}

/// Takes in each branch `[runner] merge_branches` names whose tip has no answer yet, before the
/// pass reads the changes, so the same pass checks them. A note for the pass, or `None` when the
/// key is absent or no branch was due.
pub(crate) fn take(repo: &Repo) -> Option<Value> {
    let patterns = repo.config.merge_branches();
    if patterns.is_empty() {
        return None;
    }
    noted(taken(repo, patterns).and_then(|mut rows| {
        rows.extend(crate::cloud_talk::take(repo)?);
        Ok(rows)
    }))
}

/// Brings the answer of each branch whose change waited up to what became of it, at a pass's end.
pub(crate) fn settle(repo: &Repo) -> Option<Value> {
    if repo.config.merge_branches().is_empty() {
        return None;
    }
    noted(settled(repo))
}

fn noted(answered: Result<Vec<Value>, String>) -> Option<Value> {
    match answered {
        Ok(rows) if rows.is_empty() => None,
        Ok(rows) => Some(json!({"branches": rows})),
        Err(error) => {
            crate::stderr_line!("bay runner: branches: {error}");
            Some(json!({"branches": null, "error": error}))
        }
    }
}

fn taken(repo: &Repo, patterns: &[String]) -> Result<Vec<Value>, String> {
    fetch(repo, patterns)?;
    // The store keeps the tips a config of before named: no runner acts on those.
    let named = |branch: &String| {
        !crate::cloud_talk::is_mailbox(branch)
            && patterns.iter().any(|pattern| names(pattern, branch))
    };
    let mut tips = refs(repo, BRANCH_TIP)?;
    tips.retain(|branch, _| named(branch));
    let answers = refs(repo, BRANCH)?;
    for (branch, commit) in &answers {
        if named(branch) && !tips.contains_key(branch) {
            forget(repo, branch, commit);
        }
    }
    let ended = ended(repo)?;
    let mut due = Vec::new();
    let runner = Keys::load(&repo.git).executor_name;
    // Another runner's take may run for its whole bound, and stands for as long.
    let window = repo.config.takeover().max(TAKE_BOUND * 2).as_secs();
    for (branch, tip) in &tips {
        if ended
            .get(branch)
            .is_some_and(|short| tip.starts_with(short))
        {
            continue;
        }
        let commit = answers.get(branch).map(String::as_str);
        let held = commit.and_then(|commit| read(repo, commit));
        if held
            .as_ref()
            .is_none_or(|held| is_due(held, tip, &runner, crate::live::unix_now(), window))
        {
            due.push((branch, tip, commit, held));
        }
    }
    if due.is_empty() {
        return Ok(Vec::new());
    }
    // A clone's first pass holds no registry yet, and would sign nothing.
    repo.fetch_registry();
    // A machine that can sign no request takes no branch: another runner does, or the pass says so.
    let taker = Taker {
        actor: actor(repo)?,
        runner,
    };
    let began = Instant::now();
    let mut rows = Vec::new();
    for (branch, tip, parent, held) in due {
        if began.elapsed() >= PASS_BOUND {
            break;
        }
        let tries = held
            .filter(|held| held.answer.commit == *tip)
            .map_or(0, |held| held.answer.tries);
        match take_one(repo, &taker, (branch, tip), parent, tries + 1) {
            Ok(None) => {}
            Ok(Some(answer)) => rows.push(row(&answer)),
            // One branch's fault never keeps the others waiting.
            Err(error) => rows.push(fault(branch, &error)),
        }
        // What the take-in pushed is read afresh by this pass.
        repo.forget_reads();
    }
    Ok(rows)
}

/// Who takes branches in on this machine: the runner, and the actor of its changes.
struct Taker {
    actor: String,
    runner: String,
}

/// The actor this machine takes branches in as: [`ACTOR`], and where requests are signed,
/// `<ACTOR>@<the name its agent key is enrolled under>`, which that key signs for.
fn actor(repo: &Repo) -> Result<String, String> {
    let registry = Registry::current(&repo.git)?;
    let Some(registry) = registry.filter(Registry::signs_all) else {
        return Ok(ACTOR.to_owned());
    };
    let key = Keys::load(&repo.git).agent.ok_or(
        "this machine has no agent key (git config bay.agentKey), so it can take no branch in: requests here must be signed",
    )?;
    let (key_type, blob) = crate::signing::public_key(&key)?;
    let holds = |name: &str| registry.holds(KeyClass::Agent, name, &key_type, &blob);
    if holds(ACTOR) {
        return Ok(ACTOR.to_owned());
    }
    registry
        .principals(KeyClass::Agent)
        .into_iter()
        .find(|name| holds(name))
        .map(|name| format!("{ACTOR}@{name}"))
        .ok_or_else(|| {
            "this machine's agent key is not enrolled, so it can take no branch in".to_owned()
        })
}

/// Whether `actor` is one that takes branches in: any runner's goes on with another's change at
/// once, as they are one actor on several machines.
#[must_use]
pub(crate) fn takes_branches(actor: &str) -> bool {
    actor.split('@').next() == Some(ACTOR)
}

/// Whether `branch` is one that `pattern` names: its one `*` stands for anything, as Git reads it.
pub(crate) fn names(pattern: &str, branch: &str) -> bool {
    pattern.split_once('*').is_some_and(|(before, after)| {
        branch.len() >= before.len() + after.len()
            && branch.starts_with(before)
            && branch.ends_with(after)
    })
}

/// Whether a runner takes a branch whose tip is `tip` and whose answer is `held`: the tip has no
/// answer yet, the runner that took it left it, or the wait after a fault is over.
fn is_due(held: &Held, tip: &str, runner: &str, now: u64, window: u64) -> bool {
    let age = now.saturating_sub(held.at);
    let Answer {
        state,
        tries,
        ref by,
        ref commit,
        ..
    } = held.answer;
    match state {
        // A runner makes one pass at a time, so its own open take was cut short.
        State::Taken if by == runner => tries < 2 || age >= retry_s(tries),
        State::Taken => age >= window.max(retry_s(tries)),
        State::Retrying => commit != tip || age >= retry_s(tries),
        State::Waiting | State::Merged | State::Refused => commit != tip,
    }
}

/// How long a tip taken `tries` times waits for its next one: twice as long each time.
fn retry_s(tries: u32) -> u64 {
    match tries {
        // Not a fault: its change merged without this commit, so it is taken again at once.
        0 => 0,
        _ => (RETRY_S << (tries - 1).min(10)).min(RETRY_MOST_S),
    }
}

/// Takes `branch` in at `tip` and writes the answer; `None` when another runner took it first.
fn take_one(
    repo: &Repo,
    taker: &Taker,
    (branch, tip): (&str, &str),
    parent: Option<&str>,
    tries: u32,
) -> Result<Option<Answer>, String> {
    let new = |state, say: &str| {
        let mut answer = Answer::new(branch, tip, state, say.to_owned(), &taker.runner);
        answer.tries = tries;
        answer
    };
    let taking = new(State::Taken, "bay is taking the branch in.");
    let Some(mine) = write(repo, parent, taking)? else {
        return Ok(None);
    };
    let from = format!("--from={branch}");
    let trunk = repo.fetch_trunk().map_err(|error| error.message())?;
    let mut answer = if repo.git.run(&["merge-base", &trunk, tip]).is_err() {
        let say = format!("{branch} shares no history with {}.", repo.trunk());
        new(State::Refused, &say)
    } else {
        let args = ["merge", &from];
        match crate::red_undo::as_runner(repo, &taker.actor, "take", &args, TAKE_BOUND) {
            Ok(result) => answered(new(State::Retrying, ""), &result),
            Err(error) => Answer {
                fault: true,
                ..new(State::Retrying, &error)
            },
        }
    };
    if let Some(change) = &answer.change
        && let Ok((_, record)) = Chain::new(&repo.git).read(change)
    {
        answer.revision = record.operations.last().map(|op| op.revision.clone());
        // The merge reads the branch again: a push in between is answered at its own commit.
        if record.from.is_some_and(|from| from.commit != tip) {
            answer.state = State::Retrying;
            answer.fault = true;
            "The branch moved while bay took it in.".clone_into(&mut answer.say);
        }
    }
    if answer.state == State::Waiting && answer.revision.is_none() {
        // Nothing would ever settle it.
        answer.state = State::Retrying;
        answer.fault = true;
    }
    if answer.state == State::Retrying && answer.fault && tries >= TRIES_MOST {
        answer.state = State::Refused;
    }
    write(repo, Some(&mine), answer.clone())?;
    Ok(Some(answer))
}

/// `answer` with what `result`, the `bay.result/1` of its branch's merge, says.
fn answered(mut answer: Answer, result: &Value) -> Answer {
    answer.state = match result["decision"].as_str() {
        Some("merged") => State::Merged,
        // Main already held all of it.
        Some("ok") if result["state"] == "no_effect" => State::Merged,
        Some("queued") => State::Waiting,
        Some("blocked")
            if for_the_session(&result["retry_when"])
                && !of_bays_own(result["reason"].as_str()) =>
        {
            State::Refused
        }
        // Nothing for the session to mend: another holds the change, a setting, or a fault.
        _ => State::Retrying,
    };
    answer.fault = result["decision"] == "failed";
    result["say"]
        .as_str()
        .unwrap_or("bay gave no words.")
        .clone_into(&mut answer.say);
    answer.change = result["change"].as_str().map(str::to_owned);
    answer.reason = result["reason"].as_str().map(str::to_owned);
    answer.merged = result["detail"]["commit"].as_str().map(str::to_owned);
    answer.conflicts = paths(&result["detail"]["conflicts"]);
    answer
}

/// Whether a refusal with this `retry_when` waits for a new push of its branch.
fn for_the_session(retry_when: &Value) -> bool {
    retry_when == "after_fix"
}

/// Whether a change stopped for `outcome` stopped for what bay met in the line, with nothing in
/// the branch to mend: the same commit goes again.
pub(crate) fn of_bays_own(outcome: Option<&str>) -> bool {
    outcome.and_then(Reason::from_code).is_some_and(|reason| {
        matches!(
            reason,
            Reason::QueueDeadlineExceeded
                | Reason::PublishRetryExhausted
                | Reason::PolicyChanged
                | Reason::BranchDiverged
        )
    })
}

/// The paths a result lists, as names or as rows with a `path`.
fn paths(listed: &Value) -> Vec<String> {
    listed
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row.as_str().or_else(|| row["path"].as_str()))
        .map(str::to_owned)
        .take(PATHS_MOST)
        .collect()
}

/// What did not pass in the evidence `records` of a status row: at most [`FAILED_MOST`] units,
/// each with the last [`OUTPUT_MOST`] characters it printed, where a tool names its error.
fn failed(records: &Value) -> Vec<Failed> {
    let mut seen: Vec<Failed> = Vec::new();
    for reason in records
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|record| record["reasons"].as_array())
        .flatten()
    {
        let (Some(unit), Some(output)) = (reason["unit"].as_str(), reason["reason"].as_str())
        else {
            continue;
        };
        let skip = output.chars().count().saturating_sub(OUTPUT_MOST);
        let found = Failed {
            unit: unit.to_owned(),
            output: output.chars().skip(skip).collect(),
        };
        if !seen.contains(&found) && seen.len() < FAILED_MOST {
            seen.push(found);
        }
    }
    seen
}

fn settled(repo: &Repo) -> Result<Vec<Value>, String> {
    let merged = ended(repo)?;
    let began = Instant::now();
    let mut rows = Vec::new();
    for (branch, commit) in &refs(repo, BRANCH)? {
        if merged.contains_key(branch) || crate::cloud_talk::is_mailbox(branch) {
            continue;
        }
        if began.elapsed() >= PASS_BOUND {
            break;
        }
        let Some(held) = read(repo, commit).filter(|held| held.answer.state == State::Waiting)
        else {
            continue;
        };
        match settle_one(repo, &held.answer) {
            Ok(None) => {}
            Ok(Some(answer)) => {
                rows.push(row(&answer));
                if let Err(error) = write(repo, Some(commit), answer) {
                    rows.push(fault(branch, &error));
                }
            }
            Err(error) => rows.push(fault(branch, &error)),
        }
    }
    Ok(rows)
}

/// The newer answer of a branch whose change waited, or `None` while it waits on. It is about
/// the very commits this branch submitted: a change also merges an older push of its branch, or
/// what a person made of it.
fn settle_one(repo: &Repo, old: &Answer) -> Result<Option<Answer>, String> {
    let (Some(change), Some(revision)) = (&old.change, &old.revision) else {
        return Ok(None);
    };
    let Ok((_, record)) = Chain::new(&repo.git).read(change) else {
        return Ok(None);
    };
    let mine = |op: &&Operation| op.revision == *revision;
    let own = record.operations.iter().rev().find(mine);
    let own = own.filter(|op| op.state != OpState::Superseded);
    // Once a newer revision took its place, what stops that one stops this one too.
    let op = own.or(record.operations.last());
    let outcome = op.and_then(|op| op.outcome.clone());
    let landed = matches!(record.state, ChangeState::Landed | ChangeState::NoEffect);
    let state = match op.map(|op| op.state) {
        Some(OpState::Published | OpState::NoEffect) if landed && own.is_some() => State::Merged,
        _ if landed => State::Retrying,
        _ if record.ended() => State::Refused,
        // An approval, or a check that gave no answer: nothing new to say of it.
        Some(OpState::Blocked) if outcome == old.reason => return Ok(None),
        Some(OpState::Blocked) if waits_elsewhere(outcome.as_deref()) => State::Waiting,
        // The same commit goes again, but not for ever.
        Some(OpState::Blocked) if of_bays_own(outcome.as_deref()) && old.tries < TRIES_MOST => {
            State::Retrying
        }
        Some(OpState::Blocked | OpState::Failed) => State::Refused,
        // Under way.
        _ => return Ok(None),
    };
    let args = ["status", change];
    let result = crate::red_undo::as_runner(repo, ACTOR, "take", &args, TAKE_BOUND)?;
    let shown = &result["detail"]["changes"][0];
    let say = shown["say"].as_str().or_else(|| result["say"].as_str());
    let mut answer = Answer {
        state,
        say: say.unwrap_or("bay gave no words.").to_owned(),
        reason: None,
        by: Keys::load(&repo.git).executor_name,
        ..old.clone()
    };
    match state {
        State::Merged => answer.merged = shown["merged"].as_str().map(str::to_owned),
        State::Retrying if landed => {
            answer.say = format!("{change} merged without the newest commits of this branch.");
            answer.tries = 0;
        }
        _ => {
            answer.fault = of_bays_own(outcome.as_deref());
            answer.failed = failed(&shown["evidence"]["records"]);
            if outcome.as_deref() == Some(Reason::MergeConflict.code()) {
                let trunk = repo.read_trunk().map_err(|error| error.message())?;
                if let Ok(Merge::Conflict(paths, _)) = merge_onto(&repo.git, &trunk, revision) {
                    answer.conflicts = paths.into_iter().take(PATHS_MOST).collect();
                }
            }
            answer.reason = outcome;
        }
    }
    Ok(Some(answer))
}

/// Whether an operation blocked for `outcome` waits for something other than a new push: a person's
/// approval, or a runner that asks its check again.
fn waits_elsewhere(outcome: Option<&str>) -> bool {
    outcome
        .and_then(Reason::from_code)
        .is_some_and(|reason| !for_the_session(&json!(reason.operation_retry_when())))
}

/// The row of a branch that met a fault, for the pass's result and its log.
fn fault(branch: &str, error: &str) -> Value {
    crate::stderr_line!("bay runner: branch {branch}: {error}");
    json!({"branch": branch, "error": error})
}

fn row(answer: &Answer) -> Value {
    json!({"branch": answer.branch, "commit": answer.commit, "state": answer.state,
        "change": answer.change, "reason": answer.reason})
}

/// Brings the tips of the branches and the answers from the remote, and drops this store's copy
/// of each one that is gone there.
fn fetch(repo: &Repo, patterns: &[String]) -> Result<(), String> {
    let mailboxes = format!("{}*", crate::cloud_talk::HEADS);
    let mut specs: Vec<String> = patterns
        .iter()
        .chain([&mailboxes])
        .map(|pattern| format!("+refs/heads/{pattern}:{BRANCH_TIP}{pattern}"))
        .collect();
    specs.push(format!("+{BRANCH}*:{BRANCH}*"));
    let mut args = vec!["fetch", "-q", "--no-tags", "--prune", repo.remote()];
    args.extend(specs.iter().map(String::as_str));
    repo.git
        .run(&args)
        .map(drop)
        .map_err(|error| error.message())
}

/// The refs under `prefix` in this store, by the branch each names.
pub(crate) fn refs(repo: &Repo, prefix: &str) -> Result<BTreeMap<String, String>, String> {
    let listed = repo
        .git
        .run(&["for-each-ref", "--format=%(objectname) %(refname)", prefix])
        .map_err(|error| error.message())?;
    Ok(listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter_map(|(commit, name)| {
            Some((name.strip_prefix(prefix)?.to_owned(), commit.to_owned()))
        })
        .collect())
}

/// The branches whose answer is `merged`, each with the short name of the tip that merged, read
/// from the subjects alone: their number grows, and a pass reads no more of them than this.
fn ended(repo: &Repo) -> Result<BTreeMap<String, String>, String> {
    let listed = repo
        .git
        .run(&["for-each-ref", "--format=%(contents:subject)", BRANCH])
        .map_err(|error| error.message())?;
    Ok(listed
        .lines()
        .filter_map(|subject| subject.strip_prefix("merged: ")?.rsplit_once(" at "))
        .map(|(branch, short)| (branch.to_owned(), short.to_owned()))
        .collect())
}

/// The answer at `commit`; `None` when it is not one this bay reads, so the branch is taken again.
fn read(repo: &Repo, commit: &str) -> Option<Held> {
    let at = repo
        .git
        .run(&["show", "-s", "--format=%ct", commit])
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let text = repo
        .git
        .run(&["cat-file", "blob", &format!("{commit}:{ANSWER_FILE}")])
        .ok()?;
    Some(Held {
        at,
        answer: serde_json::from_str(&text).ok()?,
    })
}

/// The answer at `commit`, for the session that pushed the branch (G1411).
pub(crate) fn answer_at(repo: &Repo, commit: &str) -> Option<Answer> {
    read(repo, commit).map(|held| held.answer)
}

/// Writes `answer` on `parent`, the answer this store holds, and pushes it by compare-and-swap;
/// a new end or wait is then an event, told to the notify adapter. The answer's commit, or `None`
/// when another runner answered the branch first.
fn write(repo: &Repo, parent: Option<&str>, answer: Answer) -> Result<Option<String>, String> {
    let git = &repo.git;
    let answer = answer.with_next(repo.trunk());
    let mut json = serde_json::to_string_pretty(&answer).map_err(|error| error.to_string())?;
    json.push('\n');
    let blob = git
        .run_with(
            &["hash-object", "-w", "--stdin"],
            &[],
            Some(json.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let entry = format!("100644 blob {blob}\t{ANSWER_FILE}\n");
    let tree = git
        .run_with(&["mktree"], &[], Some(entry.as_bytes()))
        .map_err(|error| error.message())?;
    let signer = crate::log::own_signer(repo)?;
    let commit = crate::log::commit_tree(repo, signer.as_ref(), &tree, &answer.message(), parent)?;
    let name = format!("{BRANCH}{}", answer.branch);
    let lease = format!("--force-with-lease={name}:{}", parent.unwrap_or_default());
    let refspec = format!("{commit}:{name}");
    if let Err(error) = git.run(&["push", "-q", &lease, repo.remote(), &refspec]) {
        let why = error.message();
        if crate::git::ref_moved(&why) {
            return Ok(None);
        }
        return Err(format!("{name} could not be pushed: {why}"));
    }
    git.run(&["update-ref", &name, &commit])
        .map_err(|error| error.message())?;
    if !matches!(answer.state, State::Taken | State::Retrying) {
        tell(repo, &answer, signer.as_ref())?;
    }
    Ok(Some(commit))
}

/// Writes the event of `answer` to this runner's log once, and tells the notify adapter.
fn tell(
    repo: &Repo,
    answer: &Answer,
    signer: Option<&crate::signing::Signer>,
) -> Result<(), String> {
    let state = answer.state.word();
    let event = json!({
        "schema": crate::log::EVENT_SCHEMA,
        "id": format!("{KIND}/{}/{}/{state}", answer.branch, answer.commit),
        "at": crate::clock::now_rfc3339(),
        "kind": KIND,
        "branch": answer.branch,
        "commit": answer.commit,
        "state": state,
        "change": answer.change,
        "reason": answer.reason,
        "merged": answer.merged,
        "line": answer.say,
        "next": answer.next,
        "conflicts": answer.conflicts,
        "main": repo.trunk(),
    });
    if crate::log::append_event(repo, &answer.by, signer, &event)? {
        let _ = crate::notify::notify(repo, &event);
    }
    Ok(())
}

/// Removes the answer `commit` of a branch the remote no longer has. Best effort: the next pass
/// reads it again.
pub(crate) fn forget(repo: &Repo, branch: &str, commit: &str) {
    let name = format!("{BRANCH}{branch}");
    let lease = format!("--force-with-lease={name}:{commit}");
    let gone = format!(":{name}");
    if repo
        .git
        .run(&["push", "-q", &lease, repo.remote(), &gone])
        .is_ok()
    {
        let _ = repo.git.run(&["update-ref", "-d", &name, commit]);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Answer, Held, RETRY_MOST_S, RETRY_S, State, answered, is_due, names, of_bays_own, retry_s,
        takes_branches, waits_elsewhere,
    };
    use serde_json::json;

    fn answer(state: State) -> Answer {
        Answer::new("merge/a", "old", state, "s".to_owned(), "one")
    }

    #[test]
    fn a_branch_is_due_once_per_tip_and_again_after_a_fault_or_a_left_take() {
        let due = |state, tries, tip: &str, runner: &str, now| {
            let answer = Answer {
                tries,
                ..answer(state)
            };
            is_due(&Held { at: 1000, answer }, tip, runner, now, 90)
        };
        for state in [State::Waiting, State::Merged, State::Refused] {
            assert!(!due(state, 1, "old", "one", 9_999_999), "{state:?}");
            assert!(due(state, 1, "new", "two", 1000), "{state:?}");
        }
        assert!(!due(State::Retrying, 1, "old", "one", 1000 + RETRY_S - 1));
        assert!(due(State::Retrying, 1, "old", "one", 1000 + RETRY_S));
        assert!(!due(State::Retrying, 2, "old", "one", 1000 + RETRY_S));
        assert!(due(State::Retrying, 1, "new", "one", 1000));
        // A runner's own take was cut short; one that was cut short before waits, as a fault does.
        assert!(due(State::Taken, 1, "old", "one", 1000));
        assert!(!due(State::Taken, 2, "old", "one", 1000));
        // Another runner's take stands for the takeover window, also over a newer tip.
        assert!(!due(State::Taken, 1, "new", "two", 1089));
        assert!(due(State::Taken, 1, "old", "two", 1000 + RETRY_S));
        assert_eq!(
            [0, 1, 2, 3, 99].map(retry_s),
            [0, RETRY_S, 2 * RETRY_S, 4 * RETRY_S, RETRY_MOST_S]
        );
    }

    #[test]
    fn a_result_is_an_answer_only_when_the_session_can_act_on_it() {
        let read = |decision: &str, retry: &str| {
            let result = json!({"decision": decision, "retry_when": retry, "say": "s"});
            answered(answer(State::Taken), &result)
        };
        assert_eq!(read("merged", "").state, State::Merged);
        assert_eq!(read("queued", "").state, State::Waiting);
        assert_eq!(read("blocked", "after_fix").state, State::Refused);
        assert_eq!(read("blocked", "after_wait").state, State::Retrying);
        let failed = read("failed", "");
        assert!(failed.fault && failed.state == State::Retrying);
        assert!(!read("blocked", "after_setup").fault);
        assert!(waits_elsewhere(Some("APPROVAL_PENDING")));
        assert!(waits_elsewhere(Some("CHECK_UNKNOWN")));
        assert!(!waits_elsewhere(Some("CHECK_FAILED")));
        assert!(of_bays_own(Some("MERGE_RETRY_EXHAUSTED")));
        assert!(!of_bays_own(Some("CHECK_FAILED")) && !of_bays_own(None));
    }

    #[test]
    fn a_conflict_names_its_files_and_the_way_out_in_words() {
        let result = json!({"decision": "blocked", "reason": "MERGE_CONFLICT",
            "retry_when": "after_fix", "say": "No.",
            "detail": {"conflicts": ["a.txt", {"path": "b.txt"}]}});
        let text = answered(answer(State::Taken), &result)
            .with_next("main")
            .message();
        assert!(
            text.starts_with("refused: merge/a at old\n\nNo.\n"),
            "{text}"
        );
        assert!(text.contains("- a.txt\n- b.txt\n"), "{text}");
        assert!(text.contains("merge main into merge/a"), "{text}");
    }

    #[test]
    fn a_pattern_names_what_gits_does_and_a_taker_is_one_on_every_machine() {
        assert!(names("merge/*", "merge/a/b"));
        assert!(!names("merge/*", "land/a"));
        assert!(!names("a*a", "a"));
        assert!(takes_branches("bay-branches") && takes_branches("bay-branches@one"));
        assert!(!takes_branches("bay-branches-x") && !takes_branches("ann@bay-branches"));
    }
}
