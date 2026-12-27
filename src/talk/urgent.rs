//! An urgent send tells its sender whether it reached its recipient (G1317).
//!
//! A talk reaches its recipient when that agent's session accepts it: at its next tool call, or
//! by the idle wait that wakes it ([`super::poll`]). An agent whose session ended accepts
//! nothing, and its sender was told `sent` all the same. An ack says that a bay of the agent took
//! the talk; an agent in a long tool call is told of it when that call ends (G1338). So `bay talk --urgent` waits up to
//! [`URGENT_WAIT_S`] for the ack: read, the result says so and carries the ack's `wake`; not
//! read, it is `TALK_UNREAD` (exit 10), naming who did not read it. The talk stays sent either
//! way, and the same command again sends nothing new and waits again.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Known, talks_matching};
use crate::repo::Repo;
use crate::result::{BayResult, Reason};
use crate::version::TEST_HOOKS;

/// How long an urgent send waits for its ack: longer than an idle wait's longest interval
/// ([`super::poll::MAX_POLL_S`]) and the accept after it.
pub const URGENT_WAIT_S: u64 = 90;
/// How often it asks the remote whether the talk moved.
const PROBE: Duration = Duration::from_secs(2);

/// The bound, or in a test build `BAY_TEST_TALK_URGENT_MS`.
fn bound() -> Duration {
    std::env::var("BAY_TEST_TALK_URGENT_MS")
        .ok()
        .filter(|_| TEST_HOOKS)
        .and_then(|text| text.parse().ok())
        .map_or(Duration::from_secs(URGENT_WAIT_S), Duration::from_millis)
}

/// `result`, a send that is done, once its talk (or each talk of its round) was read or the
/// bound passed: each says `read` and, when read, its ack's `wake`.
pub(super) fn answered(repo: &Repo, mut result: BayResult) -> BayResult {
    let Some(detail) = result.detail.as_mut() else {
        return result;
    };
    let began = Instant::now();
    let mut talks: Vec<&mut Value> = match detail.get("talks") {
        Some(_) => detail["talks"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .collect(),
        None => vec![&mut *detail],
    };
    let bound = bound();
    loop {
        let waiting: Vec<String> = talks
            .iter()
            .filter(|talk| talk["read"] != true && talk["pushed"] == true)
            .filter_map(|talk| talk["ref"].as_str().map(str::to_owned))
            .collect();
        for name in moved(repo, &waiting) {
            super::send::fetch_matching(repo, &name);
        }
        for talk in &mut talks {
            if talk["read"] != true
                && let Some(wake) = talk["ref"].as_str().and_then(|name| acked(repo, name))
            {
                talk["read"] = json!(true);
                talk["wake"] = wake;
            }
        }
        let left = bound.saturating_sub(began.elapsed());
        if left.is_zero()
            || !talks
                .iter()
                .any(|talk| talk["read"] != true && talk["pushed"] == true)
        {
            break;
        }
        std::thread::sleep(left.min(PROBE));
    }
    let mut unread: Vec<Value> = Vec::new();
    for talk in &mut talks {
        if talk["read"] != true {
            talk["read"] = json!(false);
            unread.push(talk["who"].clone());
        }
    }
    if unread.is_empty() {
        return result;
    }
    detail["unread"] = json!(unread);
    detail["waited_s"] = json!(began.elapsed().as_secs());
    let mut blocked = BayResult::blocked(Reason::TalkUnread);
    blocked.detail = result.detail.take();
    blocked
}

/// The talks among `names` whose tip on the remote is not the one this store holds: one
/// `ls-remote`, none for none. A remote that does not answer moved nothing.
fn moved(repo: &Repo, names: &[String]) -> Vec<String> {
    if names.is_empty() {
        return Vec::new();
    }
    let mut args = vec!["ls-remote", repo.remote()];
    args.extend(names.iter().map(String::as_str));
    let listing = repo.git.run(&args).unwrap_or_default();
    listing
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(tip, name)| repo.git.ref_target(name).ok().flatten().as_deref() != Some(*tip))
        .map(|(_, name)| name.to_owned())
        .collect()
}

/// The `wake` of the ack the talk `name` holds in this store; `None` with no ack.
fn acked(repo: &Repo, name: &str) -> Option<Value> {
    let talk = talks_matching(&repo.git, name).ok()?.pop()?;
    let ack = talk.last_entry(&repo.git, &Known::new(), "ack").ok()??;
    Some(ack["wake"].clone())
}
