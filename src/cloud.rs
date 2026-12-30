//! G1411 (a person asked, 2026-12-30: an agent in a hosted session had to know a page of Git
//! commands to use bay): with `BAY_CLOUD=1` in the environment, bay runs where it may push nothing
//! but branches. `bay merge` pushes the session's work to a branch the runners merge (`[runner]
//! merge_branches`, [`crate::branches`]), waits, and gives the runner's answer as its own result;
//! `bay status` reads that answer again. A runner elsewhere does the checking and the merging.
//!
//! - The setting is the environment's alone: no other session pays one read for it.
//! - Nothing is kept in the clone: a session that starts again from a fresh clone of its pushed
//!   branch asks the same and hears the same.
//! - A command that needs more than a branch says so before it does anything.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::branches::{self, Answer, State};
use crate::git::Git;
use crate::names::BRANCH;
use crate::repo::{Fetch, Repo};
use crate::result::{BayResult, Decision, Reason};

/// The environment variable that turns the mode on.
pub const VAR: &str = "BAY_CLOUD";

/// How long `bay merge` waits when nobody says: hosted sessions commonly end a command after two
/// minutes.
const WAIT: Duration = Duration::from_secs(90);

/// How long a bare `--wait` waits: the most such a session lets a command run is about ten minutes.
pub const WAIT_MOST: Duration = Duration::from_secs(540);

/// How often a wait asks the remote for the answer.
const ASK_EVERY: Duration = Duration::from_secs(5);

/// Whether this session may push branches only.
#[must_use]
pub fn on() -> bool {
    std::env::var(VAR).is_ok_and(|value| value == "1")
}

/// The refusal of `command`, which needs more than a branch.
#[must_use]
pub fn refused(command: &str) -> BayResult {
    let why = format!("`bay {command}` needs more than this session may push ({VAR}=1)");
    let next = "Work in this checkout with plain Git, then `bay merge -m \"<what you did>\"`; `bay status` reads the answer.";
    refusal(&why, next)
}

fn refusal(why: &str, next: &str) -> BayResult {
    let mut result = BayResult::blocked(Reason::CloudRefused).with_detail(json!({"why": why}));
    result.next = Some(next.to_owned());
    result.human = Some(format!("Not done: {why}.\nNext: {next}"));
    result
}

/// Where the work of this checkout goes.
struct Work {
    repo: Repo,
    /// Git on the checkout itself.
    git: Git,
    /// The branch the runners merge.
    branch: String,
    /// The checkout's commit.
    tip: String,
}

/// The result a command ends with before its work is done.
type Stop = Box<BayResult>;

fn stop(why: &str, next: &str) -> Stop {
    Box::new(refusal(why, next))
}

fn failed(error: impl Into<String>) -> Stop {
    Box::new(BayResult::failed(error))
}

fn open(dir: &Path) -> Result<Work, Stop> {
    let repo = Repo::open_with(dir, Fetch::First).map_err(|error| Box::new(error.into_result()))?;
    let git = Git::new(dir);
    let patterns = repo.config.merge_branches();
    let Some(first) = patterns.first() else {
        return Err(stop(
            "no runner here merges pushed branches",
            "Tell the user: main's `.bay/config.toml` needs `[runner] merge_branches = [\"merge/*\"]`.",
        ));
    };
    let (code, here, _) = git
        .run_status(&["symbolic-ref", "-q", "--short", "HEAD"])
        .map_err(|error| failed(error.message()))?;
    let here = here.trim();
    if code != 0 || here == repo.trunk() {
        let name = first.replace('*', "<name>");
        return Err(stop(
            "this work is on no branch of its own",
            &format!("`git switch -c {name}`, then `bay merge` again."),
        ));
    }
    // A name the runners do not take keeps its own: the same work goes to one they do.
    let branch = if patterns
        .iter()
        .any(|pattern| branches::names(pattern, here))
    {
        here.to_owned()
    } else {
        first.replace('*', &here.replace('/', "-"))
    };
    let tip = head(&git)?;
    Ok(Work {
        repo,
        git,
        branch,
        tip,
    })
}

fn head(git: &Git) -> Result<String, Stop> {
    git.run(&["rev-parse", "--verify", "HEAD^{commit}"])
        .map(|tip| tip.trim().to_owned())
        .map_err(|error| failed(error.message()))
}

/// `bay merge`: pushes this checkout's work and waits `wait` for what a runner made of it.
#[must_use]
pub fn merge(dir: &Path, message: Option<&str>, wait: Option<Duration>) -> BayResult {
    merged(dir, message, wait).unwrap_or_else(|stopped| *stopped)
}

fn merged(dir: &Path, message: Option<&str>, wait: Option<Duration>) -> Result<BayResult, Stop> {
    let mut work = open(dir)?;
    let edits = work
        .git
        .run(&["status", "--porcelain"])
        .map_err(|error| failed(error.message()))?;
    if !edits.trim().is_empty() {
        let Some(message) = message else {
            return Err(stop(
                "this checkout holds edits that are in no commit",
                "`bay merge -m \"<what you did>\"` commits them and goes on.",
            ));
        };
        for args in [&["add", "--all"][..], &["commit", "-q", "-m", message][..]] {
            // No name to commit under, or a commit hook that says no: the session's own to settle.
            work.git.run(args).map_err(|error| {
                let why = format!("Git did not commit these edits: {}", error.message());
                stop(&why, "Commit them with plain Git, then `bay merge` again.")
            })?;
        }
        work.tip = head(&work.git)?;
    }
    // The same work asked again hears the same answer, and one that ended is pushed no more.
    if let Some(answer) = answer(&work)?.filter(ended) {
        return Ok(told(&work, &answer));
    }
    let trunk = work
        .repo
        .read_trunk()
        .map_err(|error| failed(error.message()))?;
    if work.git.is_ancestor(&work.tip, &trunk).map_err(failed)? {
        let mut result = BayResult::ok(json!({"commit": work.tip, "work_sent": "nothing_new"}));
        result.state = Some("no_effect".to_owned());
        result.human = Some(format!(
            "Nothing to merge: {} has all of it.",
            work.repo.trunk()
        ));
        return Ok(result);
    }
    push(&work)?;
    // With no runner alive the answer comes to nobody who waits a minute: said at once, unless the
    // session named how long it waits (a runner may start for this very push).
    if wait.is_none() && runner_gone(&work).is_some() {
        return Ok(unanswered(&work));
    }
    let until = Instant::now() + wait.unwrap_or(WAIT);
    loop {
        let answer = answer(&work)?;
        if let Some(answer) = answer.as_ref().filter(|answer| stands(answer)) {
            return Ok(told(&work, answer));
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(answer.map_or_else(|| unanswered(&work), |answer| told(&work, &answer)));
        }
        std::thread::sleep(ASK_EVERY.min(left));
    }
}

fn push(work: &Work) -> Result<(), Stop> {
    let refspec = format!("{}:refs/heads/{}", work.tip, work.branch);
    let Err(error) = work.git.run(&["push", "-q", work.repo.remote(), &refspec]) else {
        return Ok(());
    };
    let why = error.message();
    if why.contains("non-fast-forward") || why.contains("fetch first") {
        let next = format!(
            "`git fetch {remote} {branch} && git merge FETCH_HEAD`, then `bay merge` again.",
            remote = work.repo.remote(),
            branch = work.branch
        );
        let why = format!("{} has work this checkout lacks", work.branch);
        return Err(stop(&why, &next));
    }
    Err(failed(format!(
        "{} could not be pushed: {why}",
        work.branch
    )))
}

/// `bay status`: what a runner made of this checkout's work so far.
#[must_use]
pub fn status(dir: &Path) -> BayResult {
    let shown = || -> Result<BayResult, Stop> {
        let work = open(dir)?;
        if let Some(answer) = answer(&work)? {
            return Ok(told(&work, &answer));
        }
        let name = format!("refs/heads/{}", work.branch);
        if listed(&work, &name)?.as_deref() == Some(&work.tip) {
            return Ok(unanswered(&work));
        }
        let mut result =
            BayResult::ok(json!({"branch": work.branch, "commit": work.tip, "work_sent": "no"}));
        let next = "`bay merge` sends this work; nothing of it is sent yet.";
        result.next = Some(next.to_owned());
        result.human = Some(next.to_owned());
        Ok(result)
    };
    shown().unwrap_or_else(|stopped| *stopped)
}

/// What the ref `name` holds on the remote now.
fn listed(work: &Work, name: &str) -> Result<Option<String>, Stop> {
    let listed = work
        .git
        .run(&["ls-remote", work.repo.remote(), name])
        .map_err(|error| failed(error.message()))?;
    // A pattern names every ref that ends in it.
    Ok(listed
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(_, found)| *found == name)
        .map(|(commit, _)| commit.to_owned()))
}

/// The runner's answer to this very commit; one to an older push of the branch is none.
fn answer(work: &Work) -> Result<Option<Answer>, Stop> {
    let name = format!("{BRANCH}{}", work.branch);
    let Some(commit) = listed(work, &name)? else {
        return Ok(None);
    };
    if !work.repo.git.exists(&commit) {
        work.repo
            .git
            .run(&["fetch", "-q", "--no-tags", work.repo.remote(), &name])
            .map_err(|error| failed(error.message()))?;
    }
    Ok(branches::answer_at(&work.repo, &commit).filter(|answer| answer.commit == work.tip))
}

const fn ended(answer: &Answer) -> bool {
    matches!(answer.state, State::Merged | State::Refused)
}

/// Whether waiting on would tell the session nothing: the work ended, or it waits for a person.
fn stands(answer: &Answer) -> bool {
    ended(answer) || for_a_person(answer)
}

fn for_a_person(answer: &Answer) -> bool {
    answer.state == State::Waiting
        && answer.reason.as_deref() == Some(Reason::ApprovalPending.code())
}

/// `answer` as the result of the command, with what this session does next in bay's own words.
fn told(work: &Work, answer: &Answer) -> BayResult {
    let (remote, trunk) = (work.repo.remote(), work.repo.trunk());
    let reason = answer.reason.as_deref().and_then(Reason::from_code);
    let next = match answer.state {
        State::Merged => format!(
            "Start the next work on a new branch: `git fetch {remote} && git switch -c <name> {remote}/{trunk}`."
        ),
        State::Refused if reason == Some(Reason::MergeConflict) => format!(
            "`git fetch {remote} && git merge {remote}/{trunk}`, settle the files named here, commit, then `bay merge` again."
        ),
        // bay itself failed on it, over and over: its own words say whom to ask.
        State::Refused if reason.is_none() => answer.next.clone(),
        State::Refused => {
            "Fix it in this checkout, then `bay merge -m \"<what you did>\"` again.".to_owned()
        }
        State::Waiting if for_a_person(answer) => {
            "Tell the user: a person must approve it. `bay status` reads the answer.".to_owned()
        }
        State::Taken | State::Waiting | State::Retrying => {
            "Nothing to do: bay goes on without this session. `bay status` reads the answer."
                .to_owned()
        }
    };
    let mut result = match answer.state {
        State::Merged => BayResult::new(Decision::Landed),
        State::Refused => BayResult::blocked(reason.unwrap_or(Reason::CloudRefused)),
        State::Taken | State::Waiting | State::Retrying => BayResult::new(Decision::Queued),
    };
    let mut detail = serde_json::to_value(answer).unwrap_or(Value::Null);
    detail["next"] = json!(next);
    if result.reason == Some(Reason::CloudRefused) {
        detail["why"] = json!(answer.say);
    }
    result.change.clone_from(&answer.change);
    let mut said = answer.clone();
    said.next.clone_from(&next);
    result.human = Some(said.message().trim_end().to_owned());
    result.next = Some(next);
    result.with_detail(detail)
}

/// The warning that no runner of this project was seen lately; `None` too when nobody can tell.
fn runner_gone(work: &Work) -> Option<Value> {
    let fetched = crate::presence::fetch(&work.repo);
    crate::presence::no_live_executor(&work.repo, 1).filter(|_| fetched)
}

/// The result while no runner said a word of this work: with no runner alive, nobody will.
fn unanswered(work: &Work) -> BayResult {
    let mut detail = json!({"branch": work.branch, "commit": work.tip, "work_sent": "unanswered"});
    let (said, next) = if let Some(warning) = runner_gone(work) {
        detail["work_sent"] = json!("no_runner");
        detail["warnings"] = json!([warning]);
        (
            "It is sent, but no runner of this project was seen lately, so nobody merges it now.",
            "Tell the user: a machine must run `bay runner run`. The work stays sent, and merges once one does.",
        )
    } else {
        (
            "It is sent; no runner answered it yet.",
            "Nothing to do: `bay status` reads the answer in a minute.",
        )
    };
    let mut result = BayResult::new(Decision::Queued).with_detail(detail);
    result.next = Some(next.to_owned());
    result.human = Some(format!("{said}\nNext: {next}"));
    result
}
