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
use crate::names::{BRANCH, ORIGIN_TRUNK};
use crate::repo::{Bootstrap, BootstrapError, Fetch, Repo};
use crate::result::{BayResult, Decision, Reason};

/// The environment variable that turns the mode on.
pub const VAR: &str = "BAY_CLOUD";

/// How long `bay merge` waits when nobody says: hosted sessions commonly end a command after two
/// minutes.
const WAIT: Duration = Duration::from_secs(90);

/// How long a bare `--wait` waits, and the most any does: such a session ends a command after about
/// ten minutes.
const WAIT_MOST: Duration = Duration::from_secs(540);

/// How long past its wait a command may still talk to the remote, and the least it may at all:
/// inside the two and ten minutes such a session gives a command.
const MARGIN: Duration = Duration::from_secs(20);
const LEAST: Duration = Duration::from_secs(80);

/// How often a wait asks the remote for the answer.
const ASK_EVERY: Duration = Duration::from_secs(5);

/// Whether this session may push branches only.
#[must_use]
pub fn on() -> bool {
    std::env::var(VAR).is_ok_and(|value| value == "1")
}

/// How long `--wait` with `seconds` waits: the host ends a longer command, and its answer with it.
#[must_use]
pub fn wait(seconds: Option<u64>) -> Duration {
    seconds.map_or(WAIT_MOST, |seconds| {
        Duration::from_secs(seconds).min(WAIT_MOST)
    })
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
    /// The branch this checkout is on.
    here: String,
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

/// Names main in a clone that holds one other branch alone: Git wrote no default branch there.
fn name_main(dir: &Path) -> Result<(), Stop> {
    if !matches!(Bootstrap::of(dir), Some(Err(BootstrapError::Missing(_)))) {
        return Ok(());
    }
    let git = Git::new(dir);
    let run = |args: &[&str]| git.run(args).map_err(|error| failed(error.message()));
    let listed = run(&["ls-remote", "--symref", "origin", "HEAD"])?;
    let main = listed.lines().find_map(|line| {
        line.strip_prefix("ref: refs/heads/")?
            .strip_suffix("\tHEAD")
    });
    // With no name there either, the open below says what to do.
    let Some(main) = main else {
        return Ok(());
    };
    let refspec = format!("+refs/heads/{main}:refs/remotes/origin/{main}");
    run(&["fetch", "-q", "--no-tags", "origin", &refspec])?;
    run(&["remote", "set-head", "origin", main]).map(drop)
}

fn open(dir: &Path) -> Result<Work, Stop> {
    name_main(dir)?;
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
    // A name the runners do not take keeps its own: the same work goes to one they do. Two dashes,
    // so `a/b` and `a-b` stay two branches.
    let branch = if patterns
        .iter()
        .any(|pattern| branches::names(pattern, here))
    {
        here.to_owned()
    } else {
        first.replace('*', &here.replace('/', "--"))
    };
    let tip = head(&git)?;
    let here = here.to_owned();
    Ok(Work {
        repo,
        git,
        here,
        branch,
        tip,
    })
}

/// The repository of this checkout and the branch it is on, for a session that talks (G1419).
pub(crate) fn opened(dir: &Path) -> Result<(Repo, String), Stop> {
    open(dir).map(|work| (work.repo, work.here))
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
    let began = Instant::now();
    let until = began + wait.unwrap_or(WAIT);
    crate::deadline::set(until.max(began + LEAST) + MARGIN);
    let mut work = open(dir)?;
    let read = |args: &[&str]| work.git.run(args).map_err(|error| failed(error.message()));
    // `git add` would call each of them settled, its conflict marks in it.
    let unsettled = read(&["diff", "--name-only", "--diff-filter=U"])?;
    if !unsettled.trim().is_empty() {
        let files = unsettled.trim().replace('\n', ", ");
        return Err(stop(
            &format!("a merge in this checkout is not settled: {files}"),
            "Settle those files and `git add` them, then `bay merge -m \"<what you did>\"`.",
        ));
    }
    let edits = read(&["status", "--porcelain"])?;
    let mut committed = false;
    // A merge that is settled and not committed is work too, even when it changes no file.
    let merging = read(&["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok();
    if merging || !edits.trim().is_empty() {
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
        committed = true;
        work.tip = head(&work.git)?;
    }
    sent(&work, wait.is_some(), until).map_err(|stopped| {
        // "Nothing was changed" is false once the edits are in a commit.
        if committed && stopped.decision == Decision::Failed {
            let why = format!("the edits are committed, not sent: {}", why_of(&stopped));
            return stop(&why, "`bay merge` again; if it fails again, tell the user.");
        }
        stopped
    })
}

/// Why `stopped` did, in words.
fn why_of(stopped: &BayResult) -> String {
    let why = stopped.detail.as_ref();
    why.map_or_else(String::new, |why| {
        why.as_str().map_or_else(|| why.to_string(), str::to_owned)
    })
}

/// Sends the committed work, unless it has its answer, and waits until `until` for its answer; `asked` says whether the
/// session named that wait.
fn sent(work: &Work, asked: bool, until: Instant) -> Result<BayResult, Stop> {
    // The same work asked again hears the same answer, and one that ended is pushed no more.
    if let Some(answer) = answer(work)?.filter(ended) {
        let older = own_branch_there(work).filter(|there| is_older(work, there));
        let open = older
            .filter(|_| answer.state == State::Merged)
            .map(|_| still_open(work));
        return Ok(with_warning(told(work, &answer), open));
    }
    let trunk = work
        .repo
        .read_trunk()
        .map_err(|error| failed(error.message()))?;
    if work.git.is_ancestor(&work.tip, &trunk).map_err(failed)? {
        if left_behind(work, &trunk)? {
            return Err(not_here(work));
        }
        let mut result = BayResult::ok(json!({"commit": work.tip, "work_sent": "nothing_new"}));
        result.state = Some("no_effect".to_owned());
        result.human = Some(format!(
            "Nothing to merge: {} has all of it.",
            work.repo.trunk()
        ));
        return Ok(result);
    }
    if let Some(cut_off) = push(work)? {
        return Ok(cut_off);
    }
    // After the work itself, which it must never hold up.
    let behind = own_branch(work);
    let result = awaited(work, asked, until);
    // Merged meanwhile: the runner's answer closed no pull request of a branch that is behind.
    let merged = result.decision == Decision::Landed;
    let behind = behind.map(|behind| if merged { still_open(work) } else { behind });
    Ok(with_warning(result, behind))
}

/// How long the session's own branch may take: it is worth less than the wait for the answer.
const OWN_BRANCH_MOST: Duration = Duration::from_secs(15);

/// G1412: brings the session's own branch on the remote to this commit when the runners merge
/// another name. A pull request is made of that branch: without the last commit it shows older work,
/// and stays open. Only a branch that ends in a commit this very clone made, and no target: any
/// other may be shared, and the session decides. The warning when it stays behind, or came too late
/// for the merge, which stops no merge.
fn own_branch(work: &Work) -> Option<Value> {
    let name = format!("refs/heads/{}", work.here);
    // A target moves by a promotion alone, whoever pushed it before, and is no pull request.
    let mut targets = work.repo.config.targets.iter();
    if targets.any(|target| target.reference() == name) {
        return None;
    }
    let there = own_branch_there(work)?;
    let (here, remote) = (&work.here, work.repo.remote());
    if !is_older(work, &there) {
        let note = format!(
            "{here} there holds other work than this: a pull request of it does not show what was sent."
        );
        return Some(behind(work, "it holds other work", &note));
    }
    let why = if made_here(work, &there) {
        let refspec = format!("{}:{name}", work.tip);
        let push = ["push", "-q", remote, &refspec];
        match work.git.run_status_for(&push, OWN_BRANCH_MOST) {
            Ok((0, ..)) => {
                // G1414: a runner may have merged the work while this push ran.
                let merged = matches!(answer(work), Ok(Some(told)) if told.state == State::Merged);
                return merged.then(|| still_open(work));
            }
            Ok((_, _, said)) => said.trim().to_owned(),
            Err(error) => error.message(),
        }
    } else {
        "its last commit was not made in this clone".to_owned()
    };
    let note = format!(
        "{here} may lack this commit there, and a pull request of it then shows older work. If it is this session's own: `git push {remote} {here}`."
    );
    Some(behind(work, &why, &note))
}

fn behind(work: &Work, why: &str, note: &str) -> Value {
    json!({"code": "own_branch_behind", "branch": work.here, "why": why, "note": note})
}

/// The warning once the work is merged and the session's own branch lacked its last commit then.
fn still_open(work: &Work) -> Value {
    let note = format!(
        "bay merged the work before {} had its last commit there: a pull request of it may still be open. Close it.",
        work.here
    );
    behind(work, "the work merged first", &note)
}

/// The commit the session's own branch has on the remote, when the runners merge another name and
/// it is not this commit. `None` too when it is not there, or the remote does not say.
fn own_branch_there(work: &Work) -> Option<String> {
    if work.here == work.branch {
        return None;
    }
    let there = listed(work, &format!("refs/heads/{}", work.here)).ok()??;
    (there != work.tip).then_some(there)
}

/// Whether `there` is part of this checkout's work; a commit this clone does not have is not.
fn is_older(work: &Work, there: &str) -> bool {
    work.repo.git.exists(there) && work.git.is_ancestor(there, &work.tip).unwrap_or(false)
}

/// Whether this clone made the commit `there`: Git's own log of the checkout says so, also in a
/// clone of one branch, which keeps no log of what it pushed.
fn made_here(work: &Work, there: &str) -> bool {
    let log = work.git.run(&["reflog", "show", "--format=%H %gs", "HEAD"]);
    log.is_ok_and(|log| {
        log.lines()
            .filter_map(|line| line.split_once(' '))
            .any(|(commit, how)| {
                commit == there && (how.starts_with("commit") || how.contains("Merge made by"))
            })
    })
}

/// `result` with `warning` in its detail, and its note in the words before the next step.
fn with_warning(mut result: BayResult, warning: Option<Value>) -> BayResult {
    let Some(warning) = warning else {
        return result;
    };
    let note = warning["note"].as_str().unwrap_or_default();
    let human = result.human.take().unwrap_or_default();
    let (said, next) = human
        .rfind("\nNext: ")
        .map_or((human.as_str(), ""), |at| human.split_at(at));
    result.human = Some(format!("{said}\n{note}{next}"));
    let mut detail = result.detail.take().unwrap_or_else(|| json!({}));
    if let Some(warnings) = detail["warnings"].as_array_mut() {
        warnings.push(warning);
    } else {
        detail["warnings"] = json!([warning]);
    }
    result.detail = Some(detail);
    result
}

/// Waits until `until` for the answer to the work that is sent.
fn awaited(work: &Work, asked: bool, until: Instant) -> BayResult {
    // With no runner alive the answer comes to nobody who waits a minute: said at once, unless the
    // session named how long it waits (a runner may start for this very push).
    if !asked && runner_gone(work).is_some() {
        return unanswered(work);
    }
    loop {
        // The work is sent: a read that fails now is tried again, and never hides that.
        let (answer, unread) = match answer(work) {
            Ok(answer) => (answer, None),
            Err(error) => (None, Some(why_of(&error))),
        };
        if let Some(answer) = answer.as_ref().filter(|answer| stands(answer)) {
            return told(work, answer);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return match (answer, unread) {
                (Some(answer), _) => told(work, &answer),
                (None, None) => unanswered(work),
                (None, Some(why)) => unread_yet(work, &why),
            };
        }
        std::thread::sleep(ASK_EVERY.min(left));
    }
}

/// Pushes the work; the result to end with when nobody can tell whether the remote took it.
fn push(work: &Work) -> Result<Option<BayResult>, Stop> {
    let refspec = format!("{}:refs/heads/{}", work.tip, work.branch);
    let Err(error) = work.git.run(&["push", "-q", work.repo.remote(), &refspec]) else {
        return Ok(None);
    };
    let why = error.message();
    if why.contains("non-fast-forward") || why.contains("fetch first") {
        return Err(not_here(work));
    }
    // A push that is cut off may have arrived: the remote says so, or nobody can.
    match listed(work, &format!("refs/heads/{}", work.branch)) {
        Ok(Some(there)) if there == work.tip => Ok(None),
        Ok(_) => Err(failed(format!(
            "{} could not be pushed: {why}",
            work.branch
        ))),
        Err(_) => Ok(Some(cut_off(work, &why))),
    }
}

/// The result when the push ended with an error and the remote answers no more.
fn cut_off(work: &Work, why: &str) -> BayResult {
    let next = "`bay status` in a minute says whether it is sent; if it is not, `bay merge` again.";
    let detail =
        json!({"branch": work.branch, "commit": work.tip, "work_sent": "unknown", "why": why});
    let mut result = BayResult::new(Decision::Queued).with_detail(detail);
    result.next = Some(next.to_owned());
    result.human = Some(format!(
        "The push was cut off, so the work may be sent or not: {why}.\nNext: {next}"
    ));
    result
}

/// The refusal while the branch holds work this checkout lacks: this session's own from before it
/// started anew, or another's.
fn not_here(work: &Work) -> Stop {
    let why = format!("{} has work this checkout lacks", work.branch);
    stop(&why, &not_here_next(work))
}

fn not_here_next(work: &Work) -> String {
    let there = listed(work, &format!("refs/heads/{}", work.branch));
    if let Ok(Some(there)) = there {
        // A runner merges the work as a new commit of main, so the branch stays behind.
        if let Ok(Some(answer)) = answer_to(work, &there)
            && answer.state == State::Merged
        {
            return "That earlier work is merged, and its branch name is used up: `git switch -c <another name>`, then `bay merge`.".to_owned();
        }
        // An amend or a rebase: merging the old commit would bring back what it took out.
        let had = work.git.run(&["reflog", "show", "--format=%H", "HEAD"]);
        if had.is_ok_and(|had| had.lines().any(|commit| commit == there)) {
            return format!(
                "This checkout made that work and then rewrote it. To send only what is here now, `git merge -s ours {there}`; to keep both, `git merge {there}`. Then `bay merge`."
            );
        }
    }
    format!(
        "Is it this session's own (`git fetch {remote} {branch} && git log FETCH_HEAD`)? Then `git merge FETCH_HEAD` and `bay merge`. If not, `git switch -c <another name>` and `bay merge`.",
        remote = work.repo.remote(),
        branch = work.branch
    )
}

/// Whether the branch on the remote holds work that neither this checkout nor main has, and that
/// no runner merged. A hosted session that starts again gets a fresh clone, which may lack it.
fn left_behind(work: &Work, trunk: &str) -> Result<bool, Stop> {
    let name = format!("refs/heads/{}", work.branch);
    let Some(sent) = listed(work, &name)?.filter(|sent| *sent != work.tip) else {
        return Ok(false);
    };
    if answer_to(work, &sent)?.is_some_and(|answer| answer.state == State::Merged) {
        return Ok(false);
    }
    if !work.repo.git.exists(&sent) {
        work.repo
            .git
            .run(&["fetch", "-q", "--no-tags", work.repo.remote(), &name])
            .map_err(|error| failed(error.message()))?;
    }
    let held = |by: &str| work.repo.git.is_ancestor(&sent, by).map_err(failed);
    Ok(!held(&work.tip)? && !held(trunk)?)
}

/// `bay status`: what a runner made of this checkout's work so far.
#[must_use]
pub fn status(dir: &Path) -> BayResult {
    let shown = || -> Result<BayResult, Stop> {
        crate::deadline::set(Instant::now() + LEAST + MARGIN);
        let work = open(dir)?;
        if let Some(answer) = answer(&work)? {
            return Ok(told(&work, &answer));
        }
        let name = format!("refs/heads/{}", work.branch);
        if listed(&work, &name)?.as_deref() == Some(&work.tip) {
            return Ok(unanswered(&work));
        }
        let trunk = work
            .repo
            .read_trunk()
            .map_err(|error| failed(error.message()))?;
        let (sent, next) = if left_behind(&work, &trunk)? {
            ("not_here", not_here_next(&work))
        } else {
            let next = "`bay merge` sends this work; nothing of it is sent yet.";
            ("no", next.to_owned())
        };
        let mut result =
            BayResult::ok(json!({"branch": work.branch, "commit": work.tip, "work_sent": sent}));
        result.next = Some(next.clone());
        result.human = Some(next);
        Ok(result)
    };
    let mut result = shown().unwrap_or_else(|stopped| *stopped);
    if let Some((talks, text)) = crate::cloud_talk::open_talks(dir) {
        let mut detail = result.detail.take().unwrap_or_else(|| json!({}));
        detail["talk"] = talks;
        result.detail = Some(detail);
        result.human = result.human.map(|human| human + &text);
    }
    result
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
    answer_to(work, &work.tip)
}

fn answer_to(work: &Work, tip: &str) -> Result<Option<Answer>, Stop> {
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
    Ok(branches::answer_at(&work.repo, &commit).filter(|answer| answer.commit == tip))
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
            "Start the next work on a new branch: `git fetch {remote} {trunk} && git switch -c <name> FETCH_HEAD`."
        ),
        State::Refused if reason == Some(Reason::MergeConflict) => format!(
            "`git fetch {remote} {trunk} && git merge FETCH_HEAD`, settle the files named here, commit, then `bay merge` again."
        ),
        State::Refused if answer.given_up() => {
            "Somebody gave this work up: ask the user before you send it again. To send it: `git commit --allow-empty -m \"again\"`, then `bay merge`.".to_owned()
        }
        // Nothing here to mend, and an answered commit is not taken again.
        State::Refused if answer.fault || branches::of_bays_own(answer.reason.as_deref()) => {
            format!(
                "bay failed on it {} times, not this work: tell the user. To ask again: `git commit --allow-empty -m \"again\"`, then `bay merge`.",
                answer.tries
            )
        }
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
    if !crate::fleet::fetch(&work.repo) {
        return None;
    }
    let gone = crate::presence::no_live_executor(&work.repo, 1)?;
    // G1417: an origin in `main` mode shows no runner there, alive or not.
    let hidden = !matches!(listed(work, ORIGIN_TRUNK), Ok(None));
    (!hidden).then_some(gone)
}

/// The result when the work is sent and the last read of its answer failed.
fn unread_yet(work: &Work, why: &str) -> BayResult {
    let next = "`bay status` reads the answer in a minute.";
    let detail =
        json!({"branch": work.branch, "commit": work.tip, "work_sent": "unread", "why": why});
    let mut result = BayResult::new(Decision::Queued).with_detail(detail);
    result.next = Some(next.to_owned());
    result.human = Some(format!(
        "It is sent, but its answer could not be read: {why}.\nNext: {next}"
    ));
    result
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

#[cfg(test)]
mod tests {
    use super::{BayResult, Decision, WAIT_MOST, wait, with_warning};
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn no_wait_is_longer_than_the_host_lets_a_command_run() {
        assert_eq!(wait(None), WAIT_MOST);
        assert_eq!(wait(Some(3600)), WAIT_MOST);
        assert_eq!(wait(Some(60)), Duration::from_secs(60));
    }

    #[test]
    fn a_warning_stands_before_the_next_step() {
        let mut result = BayResult::new(Decision::Queued);
        result.human = Some("It is sent.\nNext: wait".to_owned());
        let warned = with_warning(result, Some(json!({"note": "It is behind."})));
        assert_eq!(
            warned.human.as_deref(),
            Some("It is sent.\nIt is behind.\nNext: wait")
        );
        assert_eq!(
            warned.detail.unwrap()["warnings"][0]["note"],
            "It is behind."
        );
    }
}
