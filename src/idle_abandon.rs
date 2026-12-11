//! G1143 (a fleet ask, 2026-12-11): an open change its actor never submitted and then left
//! stood until a person gave it up by hand, and each one kept its place in the overlap read and
//! in its actor's count of live changes. With `[runner] abandon_idle_days = N` in
//! `.bay/config.toml`, a runner's idle pass gives up each open change that was never submitted,
//! whose chain holds no work of the last N days, and whose actor wrote no heartbeat naming it in
//! that time. It runs `bay abandon <change> --adopt --why <reason>` as the runner (G1142), so the
//! change's record names the runner as the actor that gave it up, the actor it took it from, and
//! the reason.
//!
//! - One runner gives up a change: the runner whose shards hold its chain
//!   ([`crate::compact::owned_here`], G1083). A second one to try it is answered that it already
//!   ended.
//! - The wait is N days or the takeover window, the longer, so the takeover the abandon makes
//!   never watches the change (G697).
//! - A pass reads at most once an hour ([`EVERY_S`]) and gives up at most [`PER_PASS`] changes,
//!   the longest idle first; the rest wait for the next hour.
//! - A key registry that signs every request gives up none: a runner key cannot sign a
//!   change's requests (as `crate::red_undo`).

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::change::{ChangeRecord, ChangeState, HeldChain};
use crate::registry::Registry;
use crate::repo::Repo;
use crate::signing::Keys;

/// How often a runner reads for idle changes: once an hour.
const EVERY_S: u64 = 3600;

/// The most changes one pass gives up.
const PER_PASS: usize = 5;

/// How long one give-up may run: it takes the change over and writes its abandon request.
const GIVE_UP_BOUND: Duration = Duration::from_secs(120);

/// How long one pass may spend giving up changes; the rest wait for the next hour.
const PASS_BOUND: Duration = Duration::from_secs(300);

/// The runner's state file that holds when it last read.
const READ_FILE: &str = "idle-abandon-read";

/// Whether `record` may be given up as idle: open and never submitted. A change with an
/// operation, failed or not, was submitted and is its actor's to end.
#[must_use]
pub fn never_submitted(record: &ChangeRecord) -> bool {
    record.state == ChangeState::Open && record.operations.is_empty()
}

/// G1143: gives up the changes of `chains` that are idle past `[runner] abandon_idle_days`, at
/// most once an hour. `None` when the key is absent, the hour has not passed, or none is due.
pub(crate) fn sweep(repo: &Repo, chains: &[HeldChain]) -> Option<Value> {
    let days = repo.config.abandon_idle_days()?;
    let marker = crate::compact::state_file(repo, READ_FILE)?;
    let now = crate::live::unix_now();
    let last = std::fs::read_to_string(&marker)
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    if last.is_some_and(|last| now < last.saturating_add(EVERY_S)) {
        return None;
    }
    std::fs::create_dir_all(marker.parent()?).ok()?;
    std::fs::write(&marker, now.to_string()).ok()?;
    match given_up(repo, chains, days, now) {
        Ok(given) if given.is_empty() => None,
        Ok(given) => {
            crate::stderr_line!("bay runner: gave up {} idle changes", given.len());
            Some(json!({"given_up": given}))
        }
        Err(error) => {
            crate::stderr_line!("bay runner: idle changes: {error}");
            Some(json!({"given_up": null, "error": error}))
        }
    }
}

fn given_up(repo: &Repo, chains: &[HeldChain], days: u64, now: u64) -> Result<Vec<Value>, String> {
    let window = days
        .saturating_mul(86_400)
        .max(repo.config.takeover().as_secs());
    let runner = Keys::load(&repo.git).executor_name;
    let owned = crate::compact::owned_here(&repo.git, &crate::presence::presence_ref(&runner));
    let mut idle: Vec<(u64, &HeldChain)> = chains
        .iter()
        .filter(|chain| never_submitted(&chain.record))
        .filter(|chain| crate::compact::chain_owned(&owned, &chain.id))
        .filter_map(|chain| {
            let (_, at) = crate::publish::last_work(&repo.git, &chain.head)?;
            (now.saturating_sub(at) >= window).then_some((at, chain))
        })
        .collect();
    if idle.is_empty() {
        return Ok(Vec::new());
    }
    if Registry::current(&repo.git)?
        .as_ref()
        .is_some_and(Registry::signs_all)
    {
        return Err(
            "the key registry signs every request and a runner key cannot sign a \
                    change's requests, so bay gives up no idle change"
                .to_owned(),
        );
    }
    idle.sort_by(|(a_at, a), (b_at, b)| a_at.cmp(b_at).then_with(|| a.id.cmp(&b.id)));
    let live = format!("+{p}*:{p}*", p = crate::live::LIVE_PREFIX);
    let _ = repo
        .git
        .run(&["fetch", "-q", "--no-tags", repo.remote(), &live]);
    let agents = crate::live::agents_file(&repo.git)?;
    let tips = crate::live::tips(&repo.git)?;
    let why = format!(
        "never submitted, and no work or heartbeat of its actor for {days} days \
         ([runner] abandon_idle_days)"
    );
    let began = Instant::now();
    let mut given = Vec::new();
    for (at, chain) in idle {
        if given.len() >= PER_PASS || began.elapsed() >= PASS_BOUND {
            break;
        }
        let actor = &chain.record.actor.name;
        if crate::live::beating(
            &repo.git,
            &tips,
            &chain.id,
            actor,
            agents.as_deref(),
            window,
        )? {
            continue;
        }
        let result = crate::red_undo::as_runner(
            repo,
            &runner,
            "idle-abandon",
            &["abandon", &chain.id, "--adopt", "--why", &why],
            GIVE_UP_BOUND,
        );
        let entry = match result {
            // Another runner gave it up first.
            Ok(result) if result["detail"]["event"] == crate::start::ALREADY_ENDED => continue,
            Ok(result) if result["detail"]["state"] == "abandoned" => json!({
                "change": chain.id,
                "from": actor,
                "idle_s": now.saturating_sub(at),
                "request": result["detail"]["request"],
            }),
            Ok(result) => json!({
                "change": chain.id,
                "from": actor,
                "refused": result["reason"].as_str().or_else(|| result["decision"].as_str()),
            }),
            Err(error) => json!({"change": chain.id, "from": actor, "error": error}),
        };
        given.push(entry);
    }
    Ok(given)
}

#[cfg(test)]
mod tests {
    use super::never_submitted;
    use crate::change::{ChangeRecord, ChangeState};

    fn record(state: ChangeState, operations: usize) -> ChangeRecord {
        let operations: Vec<serde_json::Value> = (1..=operations)
            .map(|n| {
                serde_json::json!({
                    "op_id": format!("c.{n}"), "revision": "r", "request_digest": "d",
                    "state": "failed", "epoch": 0,
                })
            })
            .collect();
        let mut record: ChangeRecord = serde_json::from_value(serde_json::json!({
            "schema": "bay.change/1", "id": "c",
            "intent": {"reference": "c", "revision": "1"},
            "actor": {"name": "agent", "session": "s"},
            "base_first": "b", "base": "b", "observed_remote": "b",
            "declared_inputs": [], "state": "open",
            "operations": operations,
        }))
        .unwrap();
        record.state = state;
        record
    }

    #[test]
    fn only_an_open_change_with_no_operation_was_never_submitted() {
        assert!(never_submitted(&record(ChangeState::Open, 0)));
        assert!(!never_submitted(&record(ChangeState::Open, 1)));
        for state in [
            ChangeState::Invalidated,
            ChangeState::Repairing,
            ChangeState::Ready,
            ChangeState::Landed,
            ChangeState::Superseded,
            ChangeState::Abandoned,
            ChangeState::NoEffect,
        ] {
            assert!(!never_submitted(&record(state, 0)), "{state:?}");
        }
    }
}
