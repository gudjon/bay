//! (Seen 2026-11-02: "`UserPromptSubmit` hook [... `bay hook
//! turn.start`] timed out after 30s — output discarded", too often): a hook does its work with
//! the remote in a child it does not wait for. The hook polled its talks (G54), fetched the
//! fleet's presence (G427) and closed its question talks itself, one call after
//! another, each with the network bound of its own (180 s, [`crate::result::GIT_NETWORK_TIMEOUT`]).
//! One slow remote held the hook past the product's timeout, and the product dropped what the
//! hook said. Now the hook starts `bay live poll` detached and waits for it at most [`JOIN`]: a
//! poll that ends in time is told on this hook, as before; a later one is told at a later hook
//! (G147). One poll of an actor's talks runs at a time in a clone, and one of the fleet, so a slow
//! remote never piles them up.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::repo::Repo;
use crate::result::{BayResult, GIT_NETWORK_TIMEOUT};

/// How long a hook waits for its poll to end.
pub const JOIN: Duration = Duration::from_secs(3);

/// How often a hook looks whether its poll ended.
const STEP: Duration = Duration::from_millis(25);

use crate::version::TEST_HOOKS;

/// How long the hook of `event` waits for its poll: [`JOIN`], and nothing at `step.end` (G704),
/// or in a test build `BAY_TEST_POLL_JOIN_S`, else the hook's whole budget, so a test reads what
/// the poll brought on the hook that ran it; `BAY_TEST_RELEASE_JOIN=1` waits as a release does.
fn join(event: &str) -> Duration {
    let release = || {
        // G704 (a measurement, 2026-11-12: a poll was due on 40% of tool batches and each held
        // the batch for the full 3 s, 9 minutes of an 83-minute session): a tool batch's hook
        // never waits for its poll; what the poll brings is told at the next hook (G147).
        if event == "step.end" {
            Duration::ZERO
        } else {
            JOIN
        }
    };
    if !TEST_HOOKS || std::env::var("BAY_TEST_RELEASE_JOIN").is_ok_and(|on| on == "1") {
        return release();
    }
    std::env::var("BAY_TEST_POLL_JOIN_S")
        .ok()
        .and_then(|text| text.parse().ok())
        .map_or(Duration::MAX, Duration::from_secs)
}

/// The age after which a poll's lock is stale: a poll makes at most four calls to the remote,
/// each with its own bound.
const STALE: Duration = Duration::from_secs(GIT_NETWORK_TIMEOUT.as_secs() * 4 + 60);

/// The lock of the one poll of the fleet's presence a clone runs.
fn fleet_lock(repo: &Repo) -> PathBuf {
    repo.common_dir.join("bay").join("hook-poll.lock")
}

/// The lock of the one poll of `actor`'s talks a clone runs. G1331: the agents of a shared clone
/// do not wait for one another.
#[must_use]
pub fn talk_lock_name(actor: &str) -> String {
    format!("{}.lock", crate::talk::poll::state_name(actor))
}

fn talk_lock(repo: &Repo) -> PathBuf {
    let name = talk_lock_name(&crate::change::actor_name());
    repo.common_dir.join("bay").join(name)
}

/// Whether the fleet's presence record is older than the presence window (G427), at the two
/// moments that tell whether a runner runs (`notice::no_executor`).
fn fleet_due(repo: &Repo, event: &str) -> bool {
    let window = repo.config.takeover().as_secs();
    matches!(event, "session.start" | "turn.start")
        && crate::fleet::fetched_age_s(repo).is_none_or(|age| age > window)
}

/// `bay hook <event>` in `dir`: starts the poll that is due, and waits for it at most [`join`]
/// within the hook's deadline. `questions` are the session's question talks to close as `ended`,
/// each with whether its question tool took the answer (G1131). With nothing due,
/// nothing starts. The poll acts as `session` (G1338): once this hook ends, the poll has no
/// agent's process above it to name one.
pub fn start(dir: &Path, event: &str, session: Option<&str>, questions: &[(String, bool)]) {
    // G810: in the hook's own process, which answers before the tool call goes on.
    let Ok(repo) = Repo::open_quick(dir) else {
        return;
    };
    let mut args = vec!["--json".to_owned(), "live".to_owned(), "poll".to_owned()];
    if matches!(event, "turn.start" | "step.end")
        && crate::talk::poll::due(&repo, crate::live::unix_now())
        && !crate::live::lock_is_held(&talk_lock(&repo), STALE)
    {
        args.push("--talks".to_owned());
    }
    if fleet_due(&repo, event) && !crate::live::lock_is_held(&fleet_lock(&repo), STALE) {
        args.push("--fleet".to_owned());
    }
    for (talk, taken) in questions {
        args.extend(["--end-question".to_owned(), talk.clone()]);
        if *taken {
            args.extend(["--answer-taken".to_owned(), talk.clone()]);
        }
    }
    if args.len() == 3 {
        return;
    }
    let Some(bay) = crate::update::own_binary() else {
        return;
    };
    let mut cmd = Command::new(bay);
    // G653: the poll accepts the talks of this session's actor, whatever names it here.
    if crate::change::actor_source() == crate::change::ActorSource::Env {
        cmd.env("BAY_ACTOR", crate::change::actor_name());
    }
    if let Some(session) = session {
        cmd.env("BAY_SESSION", session);
    }
    cmd.arg("-C")
        .arg(dir)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::platform::detach(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let wait = join(event).min(crate::agent_hook::BUDGET);
    let until = crate::deadline::bounded(wait).map(|wait| Instant::now() + wait);
    while until.is_some_and(|until| Instant::now() < until) {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(STEP);
    }
    crate::platform::reap(child);
}

/// `bay live poll`: the poll a hook started. `talks` accepts this actor's talks (G54), `fleet`
/// fetches the fleet's presence (G427) and `questions` are closed as `ended`, those
/// in `taken` as ones whose answer the question tool took (G1131). The talks and the fleet wait
/// for no other poll: while one of the same runs, this one leaves it to that one.
#[must_use]
pub fn run(
    dir: &Path,
    talks: bool,
    fleet: bool,
    questions: &[String],
    taken: &[String],
) -> BayResult {
    let repo = match Repo::open(dir) {
        Ok(repo) => repo,
        Err(why) => return BayResult::failed(why),
    };
    if !questions.is_empty() {
        crate::talk::end_questions(&repo, questions, taken);
    }
    if !talks && !fleet {
        return BayResult::ok(json!({"polled": false, "ended": questions}));
    }
    let _ = std::fs::create_dir_all(repo.common_dir.join("bay"));
    let mut polled = false;
    let mut accepted = None;
    let lock = talk_lock(&repo);
    if talks && crate::live::acquire(&lock, STALE) {
        polled = true;
        accepted = crate::talk::poll::live(&repo, crate::live::unix_now());
        let _ = std::fs::remove_file(&lock);
    }
    let mut fetched = false;
    let lock = fleet_lock(&repo);
    if fleet && crate::live::acquire(&lock, STALE) {
        polled = true;
        fetched = fleet_due(&repo, "turn.start");
        if fetched {
            crate::fleet::fetch(&repo);
        }
        let _ = std::fs::remove_file(&lock);
    }
    if !polled {
        return BayResult::ok(
            json!({"polled": false, "ended": questions, "why": "another poll is running"}),
        );
    }
    BayResult::ok(
        json!({"polled": true, "accepted": accepted, "fleet_fetched": fetched,
        "ended": questions}),
    )
}
