//! G985 (BACKLOG 406): a worktree that follows main.
//!
//! A session runs in its worktree for hours and days, and main moves on under it: the
//! instruction files the session read and the code it reads age, and G155 can only say so. A
//! worktree that opts in with `bay follow` is moved to the newest main this clone has fetched,
//! now and at each session's start (a compacted or resumed session starts again too), when the
//! move loses and disturbs nothing:
//!
//! - HEAD is detached, so no branch moves;
//! - no Git operation is in progress (a rebase, a merge, a cherry-pick, a revert, a bisect);
//! - the tracked files are as HEAD has them (an untracked file Git would overwrite stops the
//!   move in Git itself);
//! - main contains HEAD, so no commit of the worktree's own is left behind;
//! - no process outside the session's own runs in the worktree (`agent_pid::others_in`); a
//!   process is the session's only below the agent's process its hook named (G992);
//! - at a session's start, main is at most [`MOST_FILES`] changed files ahead, so the move ends
//!   well inside the hook's time; `bay follow` moves any distance.
//!
//! Otherwise the worktree stays where it is and the session is told why, in one line. The main
//! worktree never follows (it moves only as its owners promote it), and neither does a bay view
//! (`bay start <change>` brings main into it). Local refs only: a session's start never fetches.
//! The opt-in is a marker file in the worktree's own Git folder, so it is the worktree's alone and
//! dies with it.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::git::Git;
use crate::repo::Repo;
use crate::result::BayResult;

/// The marker's name in the worktree's own Git folder.
const MARKER: &str = "bay-follow";

/// The most changed files a session's start moves the worktree across.
pub const MOST_FILES: usize = 10_000;

/// How long `bay follow`'s own move may take.
const MOVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// The files whose presence in a worktree's Git folder means an operation is in progress.
const IN_PROGRESS: &[&str] = &[
    "rebase-merge",
    "rebase-apply",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
    "sequencer",
    "index.lock",
];

/// What a follow did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The worktree is at main's tip already.
    Current,
    /// The worktree moved from one commit of main to a later one.
    Followed {
        from: String,
        to: String,
        commits: u64,
        /// The instruction files (`[agent] instructions`) the move changed.
        changed: Vec<String>,
    },
    /// The worktree stayed where it is, for this reason.
    Held(String),
}

impl Outcome {
    /// The session line's field and its value: `followed` or `follow_held`; none when current.
    #[must_use]
    pub fn field(&self) -> Option<(&'static str, Value)> {
        match self {
            Self::Current => None,
            Self::Followed {
                from,
                to,
                commits,
                changed,
            } => Some((
                "followed",
                json!({"from": from, "to": to, "commits": commits, "instructions_changed": changed}),
            )),
            Self::Held(why) => Some(("follow_held", Value::String(why.clone()))),
        }
    }

    /// The one line a session is told; empty when current.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Current => String::new(),
            Self::Followed {
                from,
                to,
                commits,
                changed,
            } => {
                let reread = if changed.is_empty() {
                    String::new()
                } else {
                    let them = if changed.len() == 1 { "it" } else { "them" };
                    format!("; it changed {}: read {them} again", changed.join(", "))
                };
                format!(
                    "bay: this worktree followed main from {} to {} ({commits} commit{}){reread}\n",
                    short(from),
                    short(to),
                    if *commits == 1 { "" } else { "s" },
                )
            }
            Self::Held(why) => format!("bay: this worktree did not follow main: {why}\n"),
        }
    }
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// A worktree's place: its own Git folder, its common folder and its top folder.
struct Place {
    git_dir: PathBuf,
    common: PathBuf,
    top: PathBuf,
}

fn place(dir: &Path) -> Option<Place> {
    let out = Git::new(dir)
        .run(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
            "--show-toplevel",
        ])
        .ok()?;
    let mut lines = out.lines().map(PathBuf::from);
    let (git_dir, common, top) = (lines.next()?, lines.next()?, lines.next()?);
    Some(Place {
        git_dir,
        common,
        top: top.canonicalize().unwrap_or(top),
    })
}

/// Why a worktree can never follow; `None` when it can.
fn never(repo: &Repo, place: &Place) -> Option<&'static str> {
    let same = |a: &Path, b: &Path| {
        a.canonicalize()
            .ok()
            .zip(b.canonicalize().ok())
            .is_some_and(|(a, b)| a == b)
    };
    if same(&place.git_dir, &place.common) {
        return Some("the main worktree moves only as its owners promote it, never by a follow");
    }
    if repo.view_change(&place.top).is_some() {
        return Some("a bay view takes in main by bay start <change>, never by a follow");
    }
    None
}

/// `bay follow`: this worktree follows main from now, and moves now; `--stop` ends it.
#[must_use]
pub fn verb(dir: &Path, stop: bool) -> BayResult {
    let repo = match Repo::open_quick(dir) {
        Ok(repo) => repo,
        Err(why) => return BayResult::failed(why),
    };
    let Some(place) = place(dir) else {
        return BayResult::failed("Nothing was done: this folder is in no Git worktree.");
    };
    if let Some(why) = never(&repo, &place) {
        return BayResult::failed(format!("Nothing was done: {why}."));
    }
    let marker = place.git_dir.join(MARKER);
    if stop {
        return match std::fs::remove_file(&marker) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                BayResult::failed(format!("Nothing was done: {error}"))
            }
            _ => BayResult::ok(json!({"following": false, "worktree": place.top})),
        };
    }
    if let Err(error) = std::fs::write(&marker, "") {
        return BayResult::failed(format!("Nothing was done: {error}"));
    }
    let mut detail = json!({"following": true, "worktree": place.top});
    match move_to_main(&repo, &place, None, MOVE_TIMEOUT).field() {
        Some((key, value)) => detail[key] = value,
        None => detail["at_main"] = Value::Bool(true),
    }
    BayResult::ok(detail)
}

/// At a session's start in `tree`: the follow of a worktree that asked for one; `None` for one
/// that did not.
#[must_use]
pub fn at_start(repo: &Repo, tree: &Path) -> Option<Outcome> {
    let place = place(tree)?;
    if !place.git_dir.join(MARKER).is_file() {
        return None;
    }
    if let Some(why) = never(repo, &place) {
        return Some(Outcome::Held(why.to_owned()));
    }
    Some(move_to_main(
        repo,
        &place,
        Some(MOST_FILES),
        crate::result::GIT_CALL_TIMEOUT,
    ))
}

/// Moves the worktree at `place` to main's tip as this clone last fetched it, when that loses
/// and disturbs nothing; at most `most_files` changed files when given.
fn move_to_main(
    repo: &Repo,
    place: &Place,
    most_files: Option<usize>,
    timeout: std::time::Duration,
) -> Outcome {
    match judge(repo, place, most_files) {
        Ok((head, tip)) => {
            if head == tip {
                return Outcome::Current;
            }
            let git = Git::new(&place.top);
            let commits = git
                .run(&["rev-list", "--count", &format!("{head}..{tip}")])
                .ok()
                .and_then(|count| count.parse().ok())
                .unwrap_or(0);
            match git.run_status_for(&["checkout", "-q", "--detach", &tip], timeout) {
                Ok((0, _, _)) => Outcome::Followed {
                    changed: changed_instructions(repo, &git, &head, &tip),
                    from: head,
                    to: tip,
                    commits,
                },
                Ok((_, _, stderr)) => {
                    Outcome::Held(format!("Git refused the move: {}", refusal(&stderr)))
                }
                Err(error) => Outcome::Held(format!("Git did not move it: {}", error.message())),
            }
        }
        Err(why) => Outcome::Held(why),
    }
}

/// G992: Git's reason for refusing a move, on one line: its first line and, when Git lists
/// paths (one to a line, after a tab), how many and the first.
fn refusal(stderr: &str) -> String {
    let first = stderr.lines().next().unwrap_or("no reason given");
    let first = first
        .strip_prefix("error: ")
        .unwrap_or(first)
        .trim_end_matches(':');
    let paths: Vec<&str> = stderr
        .lines()
        .filter_map(|line| line.strip_prefix('\t'))
        .collect();
    match paths.first() {
        None => first.to_owned(),
        Some(path) => format!(
            "{first}: {} path{} (first: {path})",
            paths.len(),
            if paths.len() == 1 { "" } else { "s" }
        ),
    }
}

/// The instruction files (`[agent] instructions`) that differ between `from` and `to`.
fn changed_instructions(repo: &Repo, git: &Git, from: &str, to: &str) -> Vec<String> {
    let files: Vec<String> = repo
        .config
        .instructions()
        .into_iter()
        .filter(|file| !file.chars().any(char::is_control) && !file.starts_with('-'))
        .collect();
    if files.is_empty() {
        return Vec::new();
    }
    let mut args = vec!["diff", "--name-only", from, to, "--"];
    args.extend(files.iter().map(String::as_str));
    git.run(&args)
        .map(|out| out.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// HEAD and main's tip when the move may go ahead; else why not.
fn judge(
    repo: &Repo,
    place: &Place,
    most_files: Option<usize>,
) -> Result<(String, String), String> {
    let git = Git::new(&place.top);
    if let Some(busy) = IN_PROGRESS
        .iter()
        .find(|name| place.git_dir.join(name).exists())
    {
        return Err(format!("a Git operation is in progress here ({busy})"));
    }
    if let Ok(branch) = git.run(&["symbolic-ref", "-q", "--short", "HEAD"]) {
        return Err(format!(
            "HEAD is on branch {branch}, and a follow moves no branch"
        ));
    }
    let head = git
        .run(&["rev-parse", "--verify", "-q", "HEAD^{commit}"])
        .map_err(|_| "this worktree has no commit at HEAD".to_owned())?;
    let main = repo.trunk_tracking_ref();
    let tip = git
        .run(&["rev-parse", "--verify", "-q", &format!("{main}^{{commit}}")])
        .map_err(|_| format!("this clone has no copy of main ({main}); fetch it"))?;
    if head == tip {
        return Ok((head, tip));
    }
    match git.run_status(&["merge-base", "--is-ancestor", &head, &tip]) {
        Ok((0, _, _)) => {}
        Ok((1, _, _)) => {
            return Err(
                "HEAD has commits main does not, and a follow leaves none behind".to_owned(),
            );
        }
        _ => return Err("Git could not compare HEAD with main".to_owned()),
    }
    let changed = git
        .run(&["status", "--porcelain", "--untracked-files=no"])
        .map_err(|error| {
            format!(
                "Git could not read the worktree's files: {}",
                error.message()
            )
        })?;
    let changed = changed.lines().count();
    if changed > 0 {
        return Err(format!(
            "{changed} tracked file{} changed here",
            if changed == 1 { " is" } else { "s are" }
        ));
    }
    // bay's own processes (a runner, a waiting `bay merge`) read no file of the worktree once
    // they run, so a follow disturbs none of them. G992: known by the file they run, not by
    // their name.
    let others: Vec<(u32, String)> = crate::agent_pid::others_in(&place.top, &repo.common_dir)
        .ok_or_else(|| "this system cannot list the processes in this worktree".to_owned())?
        .into_iter()
        .filter(|(pid, name)| !crate::agent_pid::runs_this_program(*pid, name))
        .collect();
    if let Some((pid, name)) = others.first() {
        let one = others.len() == 1;
        return Err(format!(
            "{} other process{} run{} here (first: {pid} {name})",
            others.len(),
            if one { "" } else { "es" },
            if one { "s" } else { "" },
        ));
    }
    if let Some(most) = most_files {
        let files = git
            .run(&["diff", "--name-only", "-z", &head, &tip])
            .map_err(|error| format!("Git could not compare HEAD with main: {}", error.message()))?
            .split('\0')
            .filter(|path| !path.is_empty())
            .count();
        if files > most {
            return Err(format!(
                "main is {files} changed files ahead, more than a session's start moves \
                 ({most}); run bay follow"
            ));
        }
    }
    Ok((head, tip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_follow_tells_its_line_and_its_field() {
        let followed = Outcome::Followed {
            from: "a".repeat(40),
            to: "b".repeat(40),
            commits: 1,
            changed: vec!["AGENTS.md".to_owned()],
        };
        assert_eq!(
            followed.text(),
            "bay: this worktree followed main from aaaaaaaaaaaa to bbbbbbbbbbbb (1 commit); it \
             changed AGENTS.md: read it again\n"
        );
        assert_eq!(followed.field().unwrap().0, "followed");
        let held = Outcome::Held("2 tracked files are changed here".to_owned());
        assert_eq!(
            held.text(),
            "bay: this worktree did not follow main: 2 tracked files are changed here\n"
        );
        assert_eq!(held.field().unwrap().0, "follow_held");
        assert_eq!(Outcome::Current.text(), "");
        assert!(Outcome::Current.field().is_none());
    }

    #[test]
    fn a_refusal_says_how_many_paths_are_in_the_way_and_the_first() {
        let stderr = "error: The following untracked working tree files would be overwritten by \
                      checkout:\n\tsrc/b.rs\n\tsrc/c.rs\nPlease move or remove them before you switch \
                      branches.\nAborting\n";
        assert_eq!(
            refusal(stderr),
            "The following untracked working tree files would be overwritten by checkout: 2 \
             paths (first: src/b.rs)"
        );
        assert_eq!(
            refusal("fatal: reference is not a tree: abc\n"),
            "fatal: reference is not a tree: abc"
        );
        assert_eq!(refusal(""), "no reason given");
    }
}
