//! `bay talk --show <id>` (G453, T6): one talk and every reply to it, read with no `git show`.
//!
//! It fetches as `bay status` does for talks ([`super::poll::command`]: this actor's talks, and
//! the ack of each that arrived), then that one talk wherever it lives, so a talk this actor
//! neither sent nor answers reads too. It writes no entry of its own. The result (`state:
//! "shown"`) holds the talk's row as `bay status --since` reads it, how it closed, its body, and
//! each entry in order: its number `n`, `kind`, who wrote it (`by`), when (`at`), and its own
//! fields (an answer's `value`, a backbrief's `status` and `evidence`, a close's `state`). Its
//! human text is the same, a line each. This is data the actor asked for, so it carries the
//! talk's text; a notice never does.
//!
//! A talk compaction moved off its ref (G1034) reads from its shard's record
//! ([`super::compact::kept`]): `kept` names the shard commit, and `signed` is null, since the
//! record keeps no commit of the talk.
//!
//! [`contract`] is the reader contract of a talk (U5, G454), `bay help --json`'s `talk`.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::standing::{Standing, follow, reader_now};
use super::{
    BAY_TALK_MAX_BYTES, ENTRIES_DIR, ENTRY_COMMON, ENTRY_FIELDS, FIELDS, KINDS, Refusal,
    STATUS_WORDS, TALK_FILE, TALK_PREFIX, TALK_SCHEMA, Talk, batch, entry_name, is_talk_id,
    talks_matching,
};
use crate::repo::Repo;
use crate::result::BayResult;

/// `bay talk --show <id>`.
#[must_use]
pub fn show(dir: &Path, id: &str) -> BayResult {
    match show_talk(dir, id) {
        Ok(result) => result,
        Err(Stop::Refused(refusal)) => refusal.result(),
        Err(Stop::Failed(why)) => BayResult::failed(why),
    }
}

/// Why a show stopped: a refusal, or a fault.
enum Stop {
    Refused(Refusal),
    Failed(String),
}

impl From<super::send::Stop> for Stop {
    fn from(stop: super::send::Stop) -> Self {
        match stop {
            super::send::Stop::Refused(refusal) => Self::Refused(refusal),
            super::send::Stop::Failed(why) => Self::Failed(why),
        }
    }
}

impl From<String> for Stop {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

fn show_talk(dir: &Path, id: &str) -> Result<BayResult, Stop> {
    let refused = |why: String| Stop::Refused(Refusal::invalid(why));
    if !is_talk_id(id) {
        return Err(refused(format!("{id:?} is not a talk id")));
    }
    let repo = Repo::open(dir)?;
    let accept = if crate::cloud_talk::is_session(&crate::change::talk_actor_name()) {
        super::accept::receive_one(&repo, id)
    } else {
        super::poll::command(&repo, crate::live::unix_now())
    };
    let repo = super::send::holding(super::home::mailbox(repo)?, id)?;
    let pattern = format!("{TALK_PREFIX}*/{id}");
    super::send::fetch_matching(&repo, &pattern);
    let talk = match talks_matching(&repo.git, &pattern)?.into_iter().next() {
        Some(talk) => talk,
        None => super::compact::kept(&repo, id)?.ok_or_else(|| {
            refused(format!(
                "no talk {id} is here, on the remote or in the remote's shards"
            ))
        })?,
    };
    let followed = follow(&repo.git, &talk, reader_now())?;
    let mut detail = followed.row;
    detail["ref"] = json!(talk.name);
    detail["kept"] = json!(talk.kept);
    detail["closed"] = json!(followed.closed);
    detail["body"] = talk.body.clone();
    let entries = entries(&repo.git, &talk)?;
    detail["answer"] = answer(&repo, &talk, &entries);
    detail["entries"] = Value::from(entries);
    if let Some(accept) = accept {
        detail["talk_accept"] = accept;
    }
    let human = text(&detail);
    let mut result = BayResult::ok(detail);
    result.state = Some("shown".to_owned());
    result.human = Some(human);
    Ok(result)
}

/// G1135: the talk's standing answer as bay judges it ([`super::answer_verdict`]): its `value`,
/// `by`, `counts`, `verified` (a key signed it), `signer`: `person` for an approver or registry
/// key, `agent` for a party's agent key, null where no key was read (a party's answer under
/// `signing = "approvals"` counts by its name, which is a claim: G1340), and `same_session`: the
/// session that asked wrote it (G1341). Null with no answer. A compacted talk's record keeps no commit
/// of the talk, so nothing is judged there: the other fields are null, as `signed` is.
fn answer(repo: &Repo, talk: &Talk, entries: &[Value]) -> Value {
    if talk.kept.is_some() {
        return entries
            .iter()
            .rev()
            .find(|entry| entry["kind"] == "answer")
            .map_or(Value::Null, |entry| {
                json!({"value": entry["value"], "by": entry["by"], "counts": null, "verified": null,
                    "signer": null, "same_session": null})
            });
    }
    let trust = super::Trust::current(&repo.git).ok().flatten();
    super::answer_verdict(&repo.git, trust.as_ref(), talk)
        .map_or(Value::Null, |answer| answer.to_json())
}

/// Each entry of `talk`, in order: its number, kind, writer and time, then its own fields.
fn entries(git: &crate::git::Git, talk: &Talk) -> Result<Vec<Value>, String> {
    let blobs: Vec<String> = talk
        .entries
        .iter()
        .map(|entry| entry.blob.clone())
        .collect();
    talk.entries
        .iter()
        .zip(batch(git, &blobs)?)
        .map(|(entry, object)| {
            let unread = |why: &str| format!("{}: {} {why}", talk.name, entry.path);
            let (_, data) = object.ok_or_else(|| unread("is missing"))?;
            let Ok(Value::Object(fields)) = serde_json::from_slice(&data) else {
                return Err(unread("is not a JSON object"));
            };
            let mut shown = Map::new();
            shown.insert(
                "n".to_owned(),
                json!(entry_name(&entry.path).map(|(n, _)| n)),
            );
            shown.insert("kind".to_owned(), json!(entry.kind));
            shown.insert(
                "by".to_owned(),
                fields
                    .get("actor")
                    .map_or(Value::Null, |actor| actor["name"].clone()),
            );
            shown.insert(
                "at".to_owned(),
                fields.get("at").cloned().unwrap_or(Value::Null),
            );
            for (key, field) in fields {
                if !ENTRY_COMMON.contains(&key.as_str()) {
                    shown.insert(key, field);
                }
            }
            Ok(Value::Object(shown))
        })
        .collect()
}

/// The shown talk as lines a person reads: the talk, its ask, then an entry a line.
fn text(detail: &Value) -> String {
    let word = |value: &Value| value.as_str().unwrap_or("-").to_owned();
    let mut out = format!(
        "talk {} ({}) from {} to {}, sent {}: {}",
        word(&detail["talk"]),
        word(&detail["kind"]),
        word(&detail["from"]),
        word(&detail["who"]),
        word(&detail["sent"]),
        word(&detail["standing"]),
    );
    if let Some(state) = detail["closed"].as_str() {
        let _ = write!(out, " ({state})");
    }
    if detail["kept"].is_string() {
        out.push_str(" (compacted)");
    }
    let _ = write!(out, "\n  {}", word(&detail["what"]));
    // G1319: whose ask a passed-on talk is, and what its passer added.
    if let Some(asker) = detail["body"]["for"].as_str() {
        let _ = write!(out, "\n  passed on for {asker}, who hears the replies");
        if let Some(note) = detail["body"]["note"].as_str() {
            let _ = write!(out, ": {note}");
        }
    }
    let entries = detail["entries"].as_array().map_or(&[][..], Vec::as_slice);
    let standing = entries.iter().rposition(|entry| entry["kind"] == "answer");
    for (at, entry) in entries.iter().enumerate() {
        let _ = write!(
            out,
            "\n  {:04} {} by {} at {}",
            entry["n"].as_u64().unwrap_or(0),
            word(&entry["kind"]),
            word(&entry["by"]),
            word(&entry["at"]),
        );
        let said =
            match entry["kind"].as_str() {
                Some("answer") => entry["value"].as_str().map(str::to_owned),
                Some("backbrief") => entry["status"]
                    .as_str()
                    .map(|status| match entry["evidence"].as_str() {
                        Some(evidence) => format!("{status} (evidence {evidence})"),
                        None => status.to_owned(),
                    }),
                Some("close") => entry["state"]
                    .as_str()
                    .map(|state| match entry["to"].as_str() {
                        Some(to) => format!("{state} to {to}"),
                        None => state.to_owned(),
                    }),
                _ => None,
            };
        if let Some(said) = said {
            let _ = write!(out, ": {said}");
        }
        if Some(at) == standing {
            out.push_str(&verdict(&detail["answer"]));
        }
    }
    out
}

/// G1135: how the standing answer's line ends: ` (verified, person)`, ` (verified, agent)`,
/// ` (name not verified)` where it counts by its name alone (G1340), ` (not verified)`; nothing
/// where it was not judged. G1341: an answer no key signed that the asking session wrote says so.
fn verdict(answer: &Value) -> String {
    let word = match (answer["counts"].as_bool(), answer["signer"].as_str()) {
        (Some(true), Some(signer)) => return format!(" (verified, {signer})"),
        (Some(true), None) => "name not verified",
        (Some(false), _) => "not verified",
        (None, _) => return String::new(),
    };
    if answer["same_session"] == true {
        format!(" ({word}; written by the session that asked)")
    } else {
        format!(" ({word})")
    }
}

/// U5 (G454): the reader contract of a talk, `bay help --json`'s `talk`: its schema, where it
/// lives, its body's fields, each kind with its target fields, each entry with its fields, the
/// status words and the standings, each read from the table bay judges talks by.
#[must_use]
pub fn contract() -> Value {
    json!({
        "schema": TALK_SCHEMA,
        "ref": format!("{TALK_PREFIX}<who>/<id>"),
        "chain": format!(
            "one commit chain per talk: the root commit holds {TALK_FILE}, the body; each later commit adds one {ENTRIES_DIR}/<nnnn>-<entry>.json and keeps every earlier file"
        ),
        "max_bytes": BAY_TALK_MAX_BYTES,
        "body": FIELDS.as_slice(),
        "kinds": KINDS
            .iter()
            .map(|(kind, targets)| json!({"kind": kind, "targets": targets}))
            .collect::<Vec<_>>(),
        "entries": ENTRY_FIELDS
            .iter()
            .map(|(entry, own)| {
                json!({"entry": entry, "fields": ENTRY_COMMON.iter().chain(own.iter()).collect::<Vec<_>>()})
            })
            .collect::<Vec<_>>(),
        "status_words": STATUS_WORDS,
        "standings": Standing::ALL.map(Standing::as_str),
    })
}
