//! How often a session fetches its talks (G54): a live session at most once per
//! [`BAY_TALK_POLL_S`], and an idle wait every [`BAY_TALK_POLL_S`], doubling after each
//! [`BACKOFF_AFTER`] empty polls up to [`MAX_POLL_S`], ending (exit 2, the wake) at the first talk
//! it accepts. No resident daemon: the wait is a command an asynchronous hook runs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::watch::{AWAY_S, Poll};
use crate::repo::Repo;

/// The poll interval of a live session and the first interval of an idle wait.
pub const BAY_TALK_POLL_S: u64 = 30;
/// Empty polls before an idle wait doubles its interval.
pub const BACKOFF_AFTER: u32 = 10;
/// The longest interval of an idle wait. An urgent send waits longer than this
/// ([`super::urgent`], G1317), so an idle agent reads it in time.
pub const MAX_POLL_S: u64 = 60;
/// The longest an idle wait goes on without a word while an operation its session left queued
/// waits: then it wakes the session with what still waits.
pub const STILL_S: u64 = 3600;

use crate::version::TEST_HOOKS;

/// The interval after `empty` empty polls, in seconds.
#[must_use]
pub fn interval(empty: u32) -> u64 {
    (0..empty / BACKOFF_AFTER).fold(BAY_TALK_POLL_S, |at, _| (at * 2).min(MAX_POLL_S))
}

/// One second of the schedule, as the clock sleeps it: a second, or in a test build
/// `BAY_TEST_TALK_POLL_MS` milliseconds, so G54 runs the schedule fast.
fn tick() -> Duration {
    let millis = std::env::var("BAY_TEST_TALK_POLL_MS")
        .ok()
        .filter(|_| TEST_HOOKS)
        .and_then(|text| text.parse().ok())
        .unwrap_or(1000);
    Duration::from_millis(millis)
}

/// [`tick`] in milliseconds.
pub(super) fn second_ms() -> u64 {
    u64::try_from(tick().as_millis()).unwrap_or(1000)
}

/// G1408: `seconds`, or up to a fifth less, so the waits of a machine that started together do not
/// go on asking together.
pub(super) fn spread(seconds: u64) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| u64::from(since.subsec_nanos()) / 1000);
    seconds - (nanos.wrapping_add(u64::from(std::process::id()))) % (seconds / 5 + 1)
}

/// The time of `actor`'s last fetch of its talks, under `bay/` of the clone that holds them.
/// G1331: each actor has its own. With one per clone, a fetch by one of the thirty agents that
/// share a clone put off those of all the others, and a busy agent read a talk 15 minutes late.
#[must_use]
pub fn state_name(actor: &str) -> String {
    format!("talk-poll-{}.json", super::home::key_of(actor))
}

/// [`state_name`] of this actor, in this clone or, with a talk home, in the home's clone, which
/// every repository on the machine shares.
fn state_file(repo: &Repo) -> PathBuf {
    let name = state_name(&crate::change::actor_name());
    let dir = super::home::held(repo)
        .map_or_else(|| repo.common_dir.clone(), |home| home.common_dir.clone());
    dir.join("bay").join(name)
}

/// Whether what `path` records was last done `every` seconds or more before `now`, or `always`;
/// when it is, `now` is recorded.
pub(crate) fn once_in(path: &Path, now: u64, every: u64, always: bool) -> bool {
    if !always && read_last(path).is_some_and(|last| now < last.saturating_add(every)) {
        return false;
    }
    write_last(path, now);
    true
}

fn read_last(path: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&text).ok()?["last"].as_u64()
}

fn write_last(path: &Path, last: u64) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, json!({"last": last}).to_string()).is_ok() {
        let _ = crate::durable::rename(&tmp, path);
    }
}

/// F1: whether a session's poll may fetch the key registry its clone does not hold, at most once
/// per [`BAY_TALK_POLL_S`], so a repository with no registry pays one fetch per poll interval and
/// never one per command. Records the fetch when it is due.
#[must_use]
pub fn registry_due(repo: &Repo, now: u64) -> bool {
    let path = repo.common_dir.join("bay").join("talk-registry.json");
    once_in(&path, now, BAY_TALK_POLL_S, false)
}

/// G1315: how often the idle waits of one clone, together, fetch the runners' logs.
const LOGS_POLL_S: u64 = 300;

/// G1315: fetches the runners' logs, which name the owner of each red of main, when no wait of
/// this clone did in the last [`LOGS_POLL_S`]. Whether the logs may hold what this wait has not
/// heard: another wait's fetch counts for two polls, as it may not have ended at the first (G1408).
#[must_use]
pub fn logs(repo: &Repo, now: u64) -> bool {
    let path = repo.common_dir.join("bay").join("logs-poll.json");
    // A test that scales the schedule scales this too.
    let every = if tick() < Duration::from_secs(1) {
        1
    } else {
        LOGS_POLL_S
    };
    if once_in(&path, now, every, false) {
        crate::log::fetch(repo);
    }
    every == 1 || read_last(&path).is_none_or(|last| now < last.saturating_add(2 * MAX_POLL_S))
}

/// Whether a live session's poll ([`live`]) is due at `now`. Reads only.
#[must_use]
pub fn due(repo: &Repo, now: u64) -> bool {
    read_last(&state_file(repo)).is_none_or(|last| now >= last.saturating_add(BAY_TALK_POLL_S))
}

/// A live session's hook (`UserPromptSubmit`, `PostToolUse`): accepts this actor's talks when
/// the last fetch was [`BAY_TALK_POLL_S`] or more ago, and returns what it accepted; `None`
/// when it was not due.
#[must_use]
pub fn live(repo: &Repo, now: u64) -> Option<Value> {
    once_in(&state_file(repo), now, BAY_TALK_POLL_S, false)
        .then(|| super::accept::receive_polled(repo))
        .flatten()
}

/// A fetching command (`bay status`, `bay status --since`): accepts this actor's talks as a live
/// session's hook does, at most once per [`BAY_TALK_POLL_S`] and on the same state, so a status
/// right after a prompt fetches nothing again (G445). Inside the interval the outcome is
/// `not_due`, naming the last fetch; `None` where no talk can exist here, or when the read only looks
/// at the store (G1346).
#[must_use]
pub fn command(repo: &Repo, now: u64) -> Option<Value> {
    if crate::sweeper::looks() {
        return None;
    }
    if TEST_HOOKS && std::env::var_os("BAY_TEST_TALK_COMMAND_UNBOUNDED").is_some() {
        return crate::talk::receive(repo);
    }
    let path = state_file(repo);
    if let Some(last) = read_last(&path).filter(|last| now < last.saturating_add(BAY_TALK_POLL_S)) {
        return super::accept::not_due(repo, last, now);
    }
    write_last(&path, now);
    crate::talk::receive(repo)
}

/// `bay talk wait`: polls this actor's talks on the schedule of [`interval`] for at most
/// `max_s` seconds. Returns 2 (the wake) with the accepted talks when one arrives, else 0; 0 at
/// once while the policy on main turns talk off, so a wait wired for every session costs
/// nothing where talk is off.
#[must_use]
pub fn wait(repo: &Repo, max_s: u64) -> (u8, Value) {
    wait_for(repo, max_s, &mut |_| crate::awaiting::Heard::default())
}

/// G873: [`wait`], which also wakes on what `heard` hears at each poll (the outcomes of the
/// operations the session left queued, `crate::awaiting`, and the replies to its talks, G1321). With talk off, it waits only while one does. A
/// wait that reaches [`STILL_S`] (or `max_s`) while one still waits wakes the session with what
/// still waits, so the wait its next stop starts goes on listening; one that reaches `max_s` with
/// nothing to tell says `limit`; one whose agent ended (`ended`) ends.
///
/// G1408: a poll reads the talks in full only when a ref that concerns the actor moved
/// ([`super::watch`]). `heard` is told whether it did.
#[must_use]
pub fn wait_for(
    repo: &Repo,
    max_s: u64,
    heard: &mut dyn FnMut(bool) -> crate::awaiting::Heard,
) -> (u8, Value) {
    let talk = super::home::on(repo);
    let mut polls = 0u32;
    let mut empty = 0u32;
    let mut slept = 0u64;
    let mut watch = super::watch::Watch::new();
    let mut found = if talk { watch.poll(0) } else { Poll::Unchanged };
    loop {
        let read = found == Poll::Read;
        let outcome = read.then(|| super::accept::receive_idle(repo)).flatten();
        if read {
            watch.read(repo, outcome.as_ref());
        }
        let accepted = outcome.filter(|outcome| {
            outcome["acked"]
                .as_array()
                .is_some_and(|acked| !acked.is_empty())
        });
        polls += u32::from(talk);
        let now = heard(read || !talk);
        if now.ended {
            return (0, json!({"woken": false, "polls": polls, "ended": true}));
        }
        if accepted.is_some() || !now.lines.is_empty() {
            let mut woken = json!({"woken": true, "polls": polls});
            if let Some(outcome) = accepted {
                woken["accepted"] = outcome;
            }
            if !now.lines.is_empty() {
                woken["outcomes"] = Value::from(now.lines);
                woken["told"] = json!(now.told);
            }
            return (2, woken);
        }
        if !talk && now.waiting == 0 {
            return (0, json!({"woken": false, "polls": polls, "off": true}));
        }
        empty += 1;
        let step = spread(interval(empty));
        let bound = if now.waiting > 0 {
            max_s.min(STILL_S)
        } else {
            max_s
        };
        if slept + step > bound {
            if now.waiting > 0 {
                return (
                    2,
                    json!({"woken": true, "polls": polls, "outcomes": now.still}),
                );
            }
            return (0, json!({"woken": false, "polls": polls, "limit": true}));
        }
        // With no listing to go by, it looks again within the step.
        let mut left = step;
        while left > 0 {
            let part = if found == Poll::Away {
                left.min(AWAY_S)
            } else {
                left
            };
            std::thread::sleep(tick() * u32::try_from(part).unwrap_or(u32::MAX));
            left -= part;
            slept += part;
            if talk {
                found = watch.poll(part);
            }
            if found != Poll::Away {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BACKOFF_AFTER, BAY_TALK_POLL_S, MAX_POLL_S, interval};

    /// G54: ten empty polls double the interval, up to the bound.
    #[test]
    fn ten_empty_polls_double_the_interval_up_to_the_bound() {
        assert_eq!(interval(0), BAY_TALK_POLL_S);
        assert_eq!(interval(BACKOFF_AFTER - 1), BAY_TALK_POLL_S);
        assert_eq!(interval(BACKOFF_AFTER), BAY_TALK_POLL_S * 2);
        assert_eq!(interval(BACKOFF_AFTER * 10), MAX_POLL_S);
    }
}
