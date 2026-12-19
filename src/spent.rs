//! G738 (a measurement, 2026-11-15: where agents wait on bay could be read only from the agents'
//! own transcripts, call by call, and they never said where a command's time went). Each bay
//! command run in a repository appends one line to `bay/spent/<day>.jsonl` under the store's
//! common directory: the command, its decision, its wall time, its time in Git and on the
//! network, its slowest Git commands, what a host said on each call tried again, and what it
//! wrote (G893: how it chose its output, and its bytes on stdout and stderr), and (G1001) how
//! old the view of the remote it answered with was, so the store alone says how stale each read
//! was. BACKLOG 434 part B: and its network Git time by the ref families each call named
//! (`network_by_refs`: `fetch queue+queue-done`), so a line says which reads and writes of the
//! remote its time went to. BACKLOG 447: and that time by the tier each call went to
//! (`network_by_tier`: `origin`, `origin-down` or `direct`), so a store's lines say what share of
//! its calls the LAN tier served. G1062 (BACKLOG 491): a looping runner, which does not end,
//! writes its line once an hour and as it returns (`crate::executor`'s `Roll`). G1187 (BACKLOG
//! 447): and its cache lookups by tier (`cache`: `{"refs": [hits, misses]}`, [`crate::cache`]),
//! which `bay doctor`'s `caches` row sums for the last day ([`lines_since`]); G1250: with its
//! lookups that found new data apart (`cache_new`: `{"refs": new}`). G1222: and the
//! actor whose command it was, so `bay status --otlp` names each actor's wait on this machine
//! ([`crate::otlp::machine`]). One `write` of
//! one line, so commands that end together never mix their lines. A day's file is removed after
//! [`KEPT_DAYS`] days. Best effort: a store that cannot be written records nothing, and nothing
//! ever reads it to decide.

use std::io::{Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;

/// How many days of lines are kept.
const KEPT_DAYS: u64 = 7;

/// How many of the slowest Git commands a line names.
const SLOWEST: usize = 5;

/// The Git commands that ask the remote.
const NETWORK: [&str; 3] = ["fetch", "push", "ls-remote"];

/// BACKLOG 434 part B: how many network calls, by command and ref families, a line names.
const NETWORK_NAMED: usize = 8;

/// In a test build, `BAY_TEST_SPENT=off` records nothing.
fn off() -> bool {
    crate::version::TEST_HOOKS && std::env::var("BAY_TEST_SPENT").is_ok_and(|value| value == "off")
}

/// What a command wrote when it ended (G893): `how` it chose its output (`terminal`, `pipe`,
/// `json` or `error`), its bytes on stdout and stderr, and whether stderr is a terminal. An
/// agent that reads both streams of a piped command reads both texts.
pub struct Output {
    pub how: &'static str,
    pub stdout: usize,
    pub stderr: usize,
    pub stderr_terminal: bool,
    /// G1001: how old, in seconds, the view of the remote its answer was read from was
    /// (`detail.stale_s`); `None` when the answer names none.
    pub stale_s: Option<u64>,
}

/// G1001: how old the view of the remote an answer was read from was, as its `detail` names it:
/// `stale_s`, else (G1015, BACKLOG 436) the fleet map's `fetch_age_s`, since `bay status --all`
/// reads the store as its last fetch left it.
#[must_use]
pub fn stale_of(detail: &serde_json::Value) -> Option<u64> {
    detail["stale_s"]
        .as_u64()
        .or_else(|| detail["fetch_age_s"].as_u64())
}

/// Records that `command` run in `dir` ended with `decision` and wrote `output`, `began`
/// being when it began.
pub fn record(dir: &Path, command: &str, decision: &str, began: Instant, output: &Output) {
    record_parts(
        dir,
        command,
        decision,
        began,
        output,
        serde_json::Value::Null,
    );
}

/// [`record`], and, when `parts` is not null, the line carries it as `parts`: what the command's
/// own steps took, as it names them. G1042 (BACKLOG 445): a host's `pre-receive` names its own
/// judgement (`judge_ms`) and its forward to the hosted remote (`forward_ms`).
pub fn record_parts(
    dir: &Path,
    command: &str,
    decision: &str,
    began: Instant,
    output: &Output,
    parts: serde_json::Value,
) {
    if off() {
        return;
    }
    let Some(common) = common_of(dir) else {
        return;
    };
    let folder = common.join("bay").join("spent");
    let times = crate::git::process_times();
    let git: Duration = times.iter().map(|(_, spent, _)| *spent).sum();
    let network: Duration = times
        .iter()
        .filter(|(command, _, _)| NETWORK.contains(&command.as_str()))
        .map(|(_, spent, _)| *spent)
        .sum();
    let mut slowest = times.clone();
    slowest.sort_by_key(|(_, spent, _)| std::cmp::Reverse(*spent));
    let slowest: Vec<_> = slowest
        .iter()
        .take(SLOWEST)
        .map(|(command, spent, count)| json!([command, spent.as_millis(), count]))
        .collect();
    let mut by_refs = crate::git::process_families();
    by_refs.sort_by_key(|(_, spent, _)| std::cmp::Reverse(*spent));
    let by_refs: Vec<_> = by_refs
        .iter()
        .take(NETWORK_NAMED)
        .map(|(call, spent, count)| json!([call, spent.as_millis(), count]))
        .collect();
    let by_tier: Vec<_> = crate::git::process_tiers()
        .iter()
        .map(|(tier, spent, count)| json!([tier, spent.as_millis(), count]))
        .collect();
    let now = crate::clock::now_rfc3339();
    let mut line = json!({
        "at": now,
        "command": command,
        "decision": decision,
        // G1222: whose wait the line counts.
        "actor": crate::change::actor_name(),
        "ms": began.elapsed().as_millis(),
        "git_ms": git.as_millis(),
        "git_calls": times.iter().map(|(_, _, count)| u64::from(*count)).sum::<u64>(),
        "network_ms": network.as_millis(),
        "slowest": slowest,
        "network_by_refs": by_refs,
        "network_by_tier": by_tier,
        "retried": crate::git::process_retries(),
        "cache": crate::cache::process_counts(),
        "cache_new": crate::cache::process_new(),
        "stale_s": output.stale_s,
        "shown": {
            "as": output.how,
            "stdout": output.stdout,
            "stderr": output.stderr,
            "stderr_terminal": output.stderr_terminal,
        },
    });
    if !parts.is_null() {
        line["parts"] = parts;
    }
    let day = now.get(..10).unwrap_or("unknown");
    let file = folder.join(format!("{day}.jsonl"));
    let fresh = !file.exists();
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    if let Ok(mut out) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
    {
        let _ = out.write_all(format!("{line}\n").as_bytes());
    }
    if fresh {
        prune(&folder);
    }
}

/// G1187: the lines the store `dir` is in wrote at or after `since` (Unix seconds), oldest
/// first, and whether they are all of them: at most `most` bytes are read, the newest first, so
/// a cut leaves out the oldest. None when the store or its folder cannot be read.
#[must_use]
pub fn lines_since(dir: &Path, since: u64, most: u64) -> (Vec<String>, bool) {
    let Some(folder) = common_of(dir).map(|common| common.join("bay").join("spent")) else {
        return (Vec::new(), true);
    };
    let from = crate::clock::rfc3339_of(since);
    let first_day = from.get(..10).unwrap_or_default();
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return (Vec::new(), true);
    };
    let mut days: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|day| day >= first_day)
        })
        .collect();
    days.sort();
    let (mut left, mut whole) = (most, true);
    let mut newest_first: Vec<Vec<String>> = Vec::new();
    for day in days.iter().rev() {
        if left == 0 {
            whole = false;
            break;
        }
        let Some((text, cut)) = tail_of(day, left) else {
            continue;
        };
        left = left.saturating_sub(u64::try_from(text.len()).unwrap_or(u64::MAX));
        whole &= !cut;
        let lines = text.lines().skip(usize::from(cut));
        newest_first.push(
            lines
                // A line begins with its time (`{"at":"<time>"`); one in another form is kept.
                .filter(|line| {
                    line.strip_prefix("{\"at\":\"")
                        .and_then(|rest| rest.get(..20))
                        .is_none_or(|at| at >= from.as_str())
                })
                .map(str::to_owned)
                .collect(),
        );
    }
    (newest_first.into_iter().rev().flatten().collect(), whole)
}

/// The last `most` bytes of the file `path`, and whether that cut its start (its first line is
/// then a part).
fn tail_of(path: &Path, most: u64) -> Option<(String, bool)> {
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let cut = size > most;
    if cut {
        file.seek(std::io::SeekFrom::Start(size - most)).ok()?;
    }
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes).ok()?;
    Some((String::from_utf8_lossy(&bytes).into_owned(), cut))
}

/// The common directory of the store `dir` is in, found with no Git: `dir` itself when it is a
/// repository's own directory, else the nearest `.git` directory, or the `commondir` a linked
/// worktree's `.git` file leads to. G1042: a host's hook runs in its bare repository (its
/// `GIT_DIR`), which is its own common directory.
fn common_of(dir: &Path) -> Option<std::path::PathBuf> {
    let dir = dir.canonicalize().ok()?;
    if dir.join("HEAD").is_file() && dir.join("objects").is_dir() {
        return Some(dir);
    }
    let root = dir.ancestors().find(|root| root.join(".git").exists())?;
    let git = root.join(".git");
    if git.is_dir() {
        return Some(git);
    }
    let link = std::fs::read_to_string(&git).ok()?;
    let own = root.join(link.trim().strip_prefix("gitdir:")?.trim());
    let common = std::fs::read_to_string(own.join("commondir")).ok()?;
    own.join(common.trim()).canonicalize().ok()
}

/// Removes the day files of `folder` older than [`KEPT_DAYS`] days.
fn prune(folder: &Path) {
    let Some(cutoff) =
        std::time::SystemTime::now().checked_sub(Duration::from_secs(KEPT_DAYS * 86_400))
    else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| modified < cutoff);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
