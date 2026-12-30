//! `bay talk --waiting <agent>` (G1332): the open talks that wait for an agent, read by anyone.
//!
//! `bay status` lists the caller's own talks, and its fetch acks them, so a tool that watches over
//! other agents (is a message unread, may this agent be stopped now) could not ask it as them, and
//! the map of `bay status --all` lists only as many talks as its budget holds. This read lists
//! every talk that waits for the agents named, oldest first, and writes nothing: no ack, no close.
//!
//! A talk waits for an agent while that agent owes its reply, or, a talk that owes none, until it
//! was read; an expired one waits for nobody. `ack_age_s` is null while the agent's bay has not read it.
//!
//! It never answers from what this clone last saw: the remote lists the talks first, and a remote
//! that does not answer, or a listed talk that did not arrive here, fails the read. An empty list
//! means that nothing waits.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use super::send::{Stop, finish, open_to_read};
use super::standing::{reader_now, rows_under};
use super::{Refusal, TALK_PREFIX, refs_of};
use crate::repo::Repo;
use crate::result::BayResult;

/// `bay talk --waiting <agent>`, for each of `agents`.
#[must_use]
pub fn waiting(dir: &Path, agents: &[String]) -> BayResult {
    finish(list(dir, agents))
}

fn list(dir: &Path, agents: &[String]) -> Result<BayResult, Stop> {
    let agents: &[String] = &agents
        .iter()
        .map(|name| crate::names::talk_name(name))
        .collect::<Vec<_>>();
    for name in agents {
        crate::names::operator_name(name).map_err(Refusal::invalid)?;
    }
    let repo = open_to_read(dir)?;
    let mut rows = waiting_in(&repo, agents)?;
    // G1318: a talk of the time before the repository had a home is still in the repository.
    if repo.is_home() {
        rows.extend(waiting_in(repo.caller(), agents)?);
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row["age_s"].as_u64()));
    let human = text(&rows);
    let mut result = BayResult::ok(json!({"agents": agents, "talks": rows}));
    // A read: its sentence never says anything was sent (`result.rs` `talk_say`).
    result.state = Some("shown".to_owned());
    result.human = Some(human);
    Ok(result)
}

/// The rows of the talks in `place` that wait for one of `agents`.
fn waiting_in(place: &Repo, agents: &[String]) -> Result<Vec<Value>, String> {
    let patterns: Vec<String> = agents
        .iter()
        .map(|name| format!("{TALK_PREFIX}{name}/*"))
        .collect();
    let listed = fetched(place, &patterns)?;
    let now = reader_now();
    let mut found = Vec::new();
    for pattern in &patterns {
        // A talk the remote no longer lists was closed and compacted, whatever this clone holds.
        let rows = rows_under(&place.git, pattern, now, |talk| {
            listed.contains_key(&talk.name)
        })?;
        found.extend(rows.into_iter().filter(|row| {
            row["standing"] != "expired"
                && (row["owes"] == row["who"]
                    || (row["no_reply"] == true && row["ack_age_s"].is_null()))
        }));
    }
    Ok(found)
}

/// The remote's talks under `patterns`, name to tip, each held here once this returns.
fn fetched(place: &Repo, patterns: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut args = vec!["ls-remote", place.remote()];
    args.extend(patterns.iter().map(String::as_str));
    let listed: BTreeMap<String, String> = place
        .git
        .run(&args)
        .map_err(|error| error.message())?
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(tip, name)| (name.to_owned(), tip.to_owned()))
        .collect();
    let held = |patterns: &[String]| -> Result<BTreeMap<String, String>, String> {
        let mut held = BTreeMap::new();
        for pattern in patterns {
            held.extend(refs_of(&place.git, pattern)?);
        }
        Ok(held)
    };
    let here = held(patterns)?;
    if listed.iter().all(|(name, tip)| here.get(name) == Some(tip)) {
        return Ok(listed);
    }
    let specs: Vec<String> = patterns
        .iter()
        .map(|pattern| format!("{pattern}:{pattern}"))
        .collect();
    let mut args = vec!["fetch", "-q", "--no-tags", place.remote()];
    args.extend(specs.iter().map(String::as_str));
    // Judged by what is here after it: an entry kept here to be sent later fails one ref of it.
    let _ = place.git.run(&args);
    let here = held(patterns)?;
    for (name, tip) in &listed {
        let arrived = here.get(name).is_some_and(|mine| {
            mine == tip || matches!(place.git.is_ancestor(tip, mine), Ok(true))
        });
        if !arrived {
            return Err(format!(
                "the remote holds {name} at {tip}, and the fetch did not bring it here"
            ));
        }
    }
    Ok(listed)
}

fn text(rows: &[Value]) -> String {
    if rows.is_empty() {
        return "no talk waits".to_owned();
    }
    let word = |value: &Value| value.as_str().unwrap_or("-").to_owned();
    let mut out = String::new();
    for row in rows {
        let read = if row["ack_age_s"].is_null() {
            "not read"
        } else {
            "read"
        };
        let _ = writeln!(
            out,
            "{} waits for {}, from {}, sent {}, {read}: {}",
            word(&row["talk"]),
            word(&row["who"]),
            word(&row["from"]),
            word(&row["sent"]),
            word(&row["what"]),
        );
    }
    out.truncate(out.trim_end().len());
    out
}
