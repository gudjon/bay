//! The timing of one operation, for its terminal record (`ROADMAP` § 3: queue wait, separately
//! from check time).
//!
//! Every time is a commit time in Unix seconds, read from a commit bay already wrote and signed;
//! no wall clock is read here. Each field names its source:
//!
//! - `submitted_at`: the land request commit (agent-signed).
//! - `queued_at`: the first chain state (executor-signed) that records the operation holding a
//!   queue place (`queued <op> at <seq>`). Absent when it never queued.
//! - `head_at`: the first claim (`claim <op> epoch <n>`, the state that raised its epoch) after
//!   `queued_at`; the first claim when it never queued.
//! - `checks[]`: one row per attempt. `started_at` is its candidate commit's; `finished_at` the
//!   chain state that first records the attempt checked or blocked. The last attempt's row also
//!   holds `runs[]`, the evidence records on its candidate, each with the worker wall time bay
//!   measured around the check (`seconds`), the CPU seconds of its processes (`cpu_s`, S5) and
//!   whether it was carried from another candidate rather than run (`carried`). G1242: the row of
//!   a batch member names its `batch`, and its runs are its batch's ([`answering`]). Its
//!   candidate is built only after they ended, so its two times are theirs ([`ran_in`]). G1223: each
//!   run names its record's `id`, the span its `TRACEPARENT` named, and `at`, when its record
//!   was written (Unix seconds), so its span ends there ([`crate::trace`]).
//! - `published_at` (outcome `published`): the chain state `landed <op>`, written right after
//!   the trunk push. `ended_at` (any other outcome): the first chain state that records the
//!   operation in a terminal state.
//! - `attempts`: how many candidates were checked.
//! - `other_checks[]` and `other_check_s` (G1032), written by the runner beside these: the checks
//!   its visit ran that no attempt records (a head's batch rounds, a check main's move stopped),
//!   each with its wall `seconds`, and their sum.
//! - `configuration` (G1219): what the operation ran under: `bay`, the version that wrote
//!   the record, and `policy_revision` and `manifest_digest`, the policy its last candidate's
//!   evidence names (null when it holds none).
//!
//! Derived, each only when its inputs are present: `queue_wait_s` is `head_at` less `queued_at`
//! (less `submitted_at` when it never queued); `check_s` the sum of every attempt's
//! `finished_at` less `started_at`; `total_s` the end less `submitted_at`.
//!
//! The cost is a constant number of `git` spawns, however many heartbeats the chain holds: one
//! `git log` over the chain's first parents (commit ids, times and subjects), one `git log` of
//! the request and candidate commits' times, the evidence of the last candidate (two) and of each
//! batch it was in (three: its batch's base tree too), and, for an outcome other than
//! `published` only, one `cat-file --batch` of the few records that may hold the terminal state.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::change::{Attempt, ChangeRecord, Operation, RECORD_FILE};
use crate::evidence::EvidenceRecord;
use crate::git::Git;

/// The timing fields a terminal record may carry, as `bay status` copies them onto the
/// operation row.
pub const FIELDS: &[&str] = &[
    "started_at",
    "submitted_at",
    "queued_at",
    "head_at",
    "published_at",
    "ended_at",
    "attempts",
    "checks",
    "queue_wait_s",
    "check_s",
    "total_s",
    "claims",
    "last_claim_at",
    "rework_s",
    "final_s",
    "rework",
    "other_checks",
    "other_check_s",
    "configuration",
];

/// The most chain states read back from the head.
const MAX_STATES: usize = 4096;

/// One chain state: its commit, commit time and subject.
struct State {
    commit: String,
    at: u64,
    subject: String,
}

/// The chain states from the request of `op` to `head`, oldest first, in one `git log` over
/// the first parents. The walk stops at the operation's revision, so it never reads trunk.
fn states(git: &Git, head: &str, op: &Operation) -> Vec<State> {
    let max = format!("--max-count={MAX_STATES}");
    let not = format!("^{}", op.revision);
    let Ok(text) = git.run(&[
        "log",
        "--first-parent",
        &max,
        "--format=%H%x09%ct%x09%s",
        head,
        &not,
    ]) else {
        return Vec::new();
    };
    let request = format!("request {}", op.op_id);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut fields = line.splitn(3, '\t');
        let (Some(commit), Some(Ok(at)), subject) = (
            fields.next(),
            fields.next().map(str::parse::<u64>),
            fields.next().unwrap_or_default(),
        ) else {
            continue;
        };
        out.push(State {
            commit: commit.to_owned(),
            at,
            subject: subject.to_owned(),
        });
        if subject == request {
            break;
        }
    }
    out.reverse();
    out
}

/// The committer time of each of `commits`, in one `git log`; a commit this store lacks is
/// left out.
fn commit_times(git: &Git, commits: &[&str]) -> HashMap<String, u64> {
    if commits.is_empty() {
        return HashMap::new();
    }
    let mut args = vec![
        "log",
        "--no-walk=unsorted",
        "--ignore-missing",
        "--format=%H %ct",
    ];
    args.extend(commits);
    git.run(&args)
        .map(|text| {
            text.lines()
                .filter_map(|line| {
                    let (commit, at) = line.split_once(' ')?;
                    Some((commit.to_owned(), at.trim().parse().ok()?))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The change record of each of `states`, in one `cat-file --batch`; `None` for one that
/// cannot be read.
fn records(git: &Git, states: &[&State]) -> Vec<Option<ChangeRecord>> {
    if states.is_empty() {
        return Vec::new();
    }
    let mut input = String::new();
    for state in states {
        input.push_str(&state.commit);
        input.push(':');
        input.push_str(RECORD_FILE);
        input.push('\n');
    }
    let Ok(bytes) = git.run_bytes(&["cat-file", "--batch"], &[], Some(input.as_bytes())) else {
        return states.iter().map(|_| None).collect();
    };
    let mut rest = bytes.as_slice();
    let mut out = Vec::with_capacity(states.len());
    for _ in states {
        let Some(end) = rest.iter().position(|byte| *byte == b'\n') else {
            out.push(None);
            continue;
        };
        let header = String::from_utf8_lossy(&rest[..end]).into_owned();
        rest = &rest[end + 1..];
        // `<oid> <type> <size>`, or `<name> missing`.
        let fields: Vec<&str> = header.split(' ').collect();
        let size = match fields[..] {
            [_, "blob", size] => size.parse::<usize>().ok(),
            _ => None,
        };
        let Some(size) = size else {
            out.push(None);
            continue;
        };
        let body = rest.get(..size).unwrap_or_default();
        rest = rest.get(size + 1..).unwrap_or_default();
        out.push(serde_json::from_slice(body).ok());
    }
    out
}

/// The commit time of the first state that records `op_id` in a terminal state, for an
/// outcome other than a publication: read from the records of only the states whose subject
/// is not a claim, a queue place or a heartbeat.
fn ended_at(git: &Git, states: &[State], op_id: &str) -> Option<u64> {
    let routine = [
        format!("claim {op_id} "),
        format!("queued {op_id} "),
        format!("heartbeat {op_id} "),
    ];
    let candidates: Vec<&State> = states
        .iter()
        .filter(|state| {
            !routine
                .iter()
                .any(|prefix| state.subject.starts_with(prefix))
        })
        .collect();
    candidates
        .iter()
        .zip(records(git, &candidates))
        .find(|(_, record)| {
            record.as_ref().is_some_and(|record| {
                record
                    .operations
                    .iter()
                    .any(|op| op.op_id == op_id && op.state.is_terminal())
            })
        })
        .map(|(state, _)| state.at)
}

/// The check records at the last attempt of each terminal record in `records` (`runs[]`). G1242:
/// each member of a batch names its batch's records, so a batch's are taken once.
#[must_use]
pub fn last_runs<'a>(records: impl IntoIterator<Item = &'a Value>) -> Vec<&'a Value> {
    let mut batches = std::collections::BTreeSet::new();
    records
        .into_iter()
        .filter(|record| {
            record["batch"]["id"]
                .as_str()
                .is_none_or(|batch| batches.insert(batch))
        })
        .filter_map(|record| record["checks"].as_array()?.last()?["runs"].as_array())
        .flatten()
        .collect()
}

/// The check records that answer `attempt`. A candidate checked alone has them on its own tree,
/// under its own commit. G1242 (a fleet measurement, 2026-12-17: the terminal records of 163 of
/// 1868 landings in a week named no run, each a batch member): a batch's checks ran on a candidate
/// of its tree that no member's chain names, so a member's are the records on its batch's tree
/// judged against the base its batch landed on.
fn answering(git: &Git, attempt: &Attempt) -> Vec<EvidenceRecord> {
    let (tree, base_tree) = match &attempt.batch {
        None => (attempt.tree.as_str(), None),
        Some(batch) => {
            let Ok(base_tree) = git.run(&["rev-parse", &format!("{}^{{tree}}", batch.base)]) else {
                return Vec::new();
            };
            (batch.tree.as_str(), Some(base_tree))
        }
    };
    crate::evidence::records_for(git, tree)
        .unwrap_or_default()
        .into_iter()
        .filter(|record| {
            record.kind == crate::evidence::KIND_CHECK
                && match &base_tree {
                    None => record.subject.commit == attempt.commit,
                    Some(base_tree) => {
                        record.subject.tree == tree && record.subject.base_tree == *base_tree
                    }
                }
        })
        .collect()
}

/// When the checks in `records` started and ended, in Unix seconds: the earliest start and the
/// latest end of those that ran, not carried. `None` when none did, or none says how long it took.
fn ran_in(records: &[EvidenceRecord]) -> Option<(u64, u64)> {
    records
        .iter()
        .filter(|record| !crate::throughput::carried(record))
        .filter_map(|record| {
            let ended = crate::clock::unix_of(&record.at)?;
            let took = std::time::Duration::try_from_secs_f64(record.seconds?).ok()?;
            Some((ended.saturating_sub(took.as_secs()), ended))
        })
        .reduce(|(first, last), (started, ended)| (first.min(started), last.max(ended)))
}

/// One row per attempt of `op`, the sum of their check seconds (`None` when one cannot be
/// read), and the policy that judged the last candidate: the revision and manifest digest its
/// evidence names (`None` when it holds none).
fn checks(
    git: &Git,
    op: &Operation,
    states: &[State],
    times: &HashMap<String, u64>,
) -> (Vec<Value>, Option<u64>, Option<(u64, String)>) {
    let mut check_s = Some(0_u64);
    let mut judged_by = None;
    let mut rows = Vec::with_capacity(op.attempts.len());
    for (index, attempt) in op.attempts.iter().enumerate() {
        let mut started_at = times.get(&attempt.commit).copied();
        let mut done = vec![
            format!("checked {}", attempt.candidate_id),
            format!("blocked {}", attempt.candidate_id),
        ];
        // G1242: a batch member's candidate is linked into its chain as checked in its batch.
        if let Some(batch) = &attempt.batch {
            done.push(format!(
                "checked {} in batch {}",
                attempt.candidate_id, batch.id
            ));
        }
        let mut finished_at = states
            .iter()
            .find(|state| done.contains(&state.subject))
            .map(|state| state.at);
        // Only the evidence of the last candidate and of a batch is read: a few spawns, however
        // many attempts.
        let last = index + 1 == op.attempts.len();
        let records = if last || attempt.batch.is_some() {
            answering(git, attempt)
        } else {
            Vec::new()
        };
        // The commit of a batch member's candidate is newer than its checks, so from it on only
        // the recording is timed, and the check itself read as time on the way to main.
        if attempt.batch.is_some()
            && let Some((started, ended)) = ran_in(&records)
        {
            (started_at, finished_at) = (Some(started), Some(ended));
        }
        let seconds = started_at
            .zip(finished_at)
            .map(|(started, finished)| finished.saturating_sub(started));
        check_s = check_s.zip(seconds).map(|(sum, seconds)| sum + seconds);
        let mut row = json!({
            "candidate": attempt.candidate_id,
            "started_at": started_at,
            "finished_at": finished_at,
            "seconds": seconds,
            "verdict": attempt.verdict,
        });
        if let Some(batch) = &attempt.batch {
            row["batch"] = json!(batch.id);
        }
        if last {
            judged_by = records
                .first()
                .map(|record| (record.policy_revision, record.manifest_digest.clone()));
            let runs: Vec<Value> = records
                .into_iter()
                .map(|record| {
                    json!({
                        "id": record.id,
                        "at": crate::clock::unix_of(&record.at),
                        "check": record.check.id,
                        "environment": record.check.environment,
                        "producer": record.producer.name,
                        "verdict": record.verdict,
                        "seconds": record.seconds,
                        // S5: the CPU its processes used, and whether it was carried, not run.
                        "cpu_s": record.cpu_s,
                        // G1294: and what the check says it used on other machines.
                        "remote_cpu_s": record.unknown.get(crate::evidence::REMOTE_CPU),
                        "carried": crate::throughput::carried(&record),
                        // S5: how many units it holds, and how many it reused, not ran.
                        "units": record.unit_count(),
                        "units_reused": record.units_reused(),
                    })
                })
                .collect();
            row["runs"] = json!(runs);
        }
        rows.push(row);
    }
    (rows, check_s, judged_by)
}

/// The timing of operation `op`, read from the chain ending at `head`, as the fields of its
/// terminal record with `outcome`. Fields whose source cannot be read are left out.
#[must_use]
pub fn of(git: &Git, head: &str, op: &Operation, outcome: &str) -> Map<String, Value> {
    let states = states(git, head, op);
    let op_id = op.op_id.as_str();
    let queued_prefix = format!("queued {op_id} at ");
    let queued = states
        .iter()
        .position(|state| state.subject.starts_with(&queued_prefix));
    let claim = format!("claim {op_id} epoch ");
    let head_at = states
        .iter()
        .enumerate()
        .find(|(index, state)| {
            state.subject.starts_with(&claim) && queued.is_none_or(|queued| *index > queued)
        })
        .map(|(_, state)| state.at);
    let queued_at = queued.map(|index| states[index].at);

    let mut commits: Vec<&str> = op.request_id.iter().map(String::as_str).collect();
    commits.extend(op.attempts.iter().map(|attempt| attempt.commit.as_str()));
    let times = commit_times(git, &commits);
    let submitted_at = op
        .request_id
        .as_ref()
        .and_then(|request| times.get(request).copied());
    let (end_key, end_at) = if outcome == "published" {
        let landed = format!("landed {op_id}");
        let at = states
            .iter()
            .find(|state| state.subject == landed)
            .map(|state| state.at);
        ("published_at", at)
    } else {
        ("ended_at", ended_at(git, &states, op_id))
    };
    let (rows, check_s, judged_by) = checks(git, op, &states, &times);

    let mut out = Map::new();
    let mut put = |key: &str, value: Option<u64>| {
        if let Some(value) = value {
            out.insert(key.to_owned(), json!(value));
        }
    };
    put("submitted_at", submitted_at);
    put("queued_at", queued_at);
    put("head_at", head_at);
    put(end_key, end_at);
    put(
        "queue_wait_s",
        head_at
            .zip(queued_at.or(submitted_at))
            .map(|(head, from)| head.saturating_sub(from)),
    );
    put("check_s", check_s);
    put(
        "total_s",
        end_at
            .zip(submitted_at)
            .map(|(end, from)| end.saturating_sub(from)),
    );
    // G759 (owner, 2026-11-16: "make sure we are doing all the right measurements … so we can
    // learn where to best improve"; by hand, 82% of six hours' cycle time was the wait before a
    // change's work counted, much of it checked work thrown away): the claims it took, the time
    // between its first and its last claim (work done again), the time from its last claim to
    // its end, and each cause its work was given back for, from the same chain states.
    let claims: Vec<u64> = states
        .iter()
        .filter(|state| state.subject.starts_with(&claim))
        .map(|state| state.at)
        .collect();
    let last_claim_at = claims.last().copied();
    put_after(&mut out, "last_claim_at", last_claim_at);
    put_after(
        &mut out,
        "rework_s",
        last_claim_at
            .zip(head_at)
            .map(|(last, first)| last.saturating_sub(first)),
    );
    put_after(
        &mut out,
        "final_s",
        end_at
            .zip(last_claim_at)
            .map(|(end, last)| end.saturating_sub(last)),
    );
    out.insert("claims".to_owned(), json!(claims.len()));
    out.insert(
        "rework".to_owned(),
        rework(&states, op_id, op.policy_changed),
    );
    out.insert("attempts".to_owned(), json!(op.attempts.len()));
    out.insert("checks".to_owned(), json!(rows));
    // G1219 (owner, 2026-12-17: how bay's figures vary by configuration): the configuration this
    // operation ran under, so a reading splits by it, not by a hand read of journals: the
    // version of the bay that wrote this record, and the policy that judged its last candidate.
    let (policy_revision, manifest_digest) = judged_by.unzip();
    out.insert(
        "configuration".to_owned(),
        json!({
            "bay": crate::version::BAY,
            "policy_revision": policy_revision,
            "manifest_digest": manifest_digest,
        }),
    );
    out
}

/// G759: inserts `key` when `value` is known.
fn put_after(out: &mut Map<String, Value>, key: &str, value: Option<u64>) {
    if let Some(value) = value {
        out.insert(key.to_owned(), json!(value));
    }
}

/// G759: why operation `op_id`'s work was given back, by cause, read from its chain states: a
/// head that yielded (`yielded <op> at <seq>: <cause>`) and a claim given back after a fault
/// (`released <op> epoch <n> after a fault: <cause>`). Each counts as `main_moved`,
/// `member_left` (a batch member left before its push) or `other`. G1032: a head that built
/// again in place on main's move (`main moved under <op> at <seq>: built again on <main>`) gave
/// its stopped check back too, and counts as `main_moved`. G1225 (a fleet finding, 2026-12-17:
/// two changes did 11.1 and 6.0 minutes of work again with no cause counted; each met a policy
/// change on main as the head): `policy_changed`, the operation's own count of candidates checked
/// again because main's policy changed while they were checked.
fn rework(states: &[State], op_id: &str, policy_changed: u32) -> Value {
    let yielded = format!("yielded {op_id} ");
    let released = format!("released {op_id} ");
    let built_again = format!("main moved under {op_id} at ");
    let (mut main_moved, mut member_left, mut other, mut yields) = (0u64, 0u64, 0u64, 0u64);
    for state in states {
        let cause = if state.subject.starts_with(&yielded) {
            yields += 1;
            state.subject.split_once(": ").map(|(_, cause)| cause)
        } else if state.subject.starts_with(&released) {
            state
                .subject
                .split_once("after a fault: ")
                .map(|(_, cause)| cause)
        } else if state.subject.starts_with(&built_again) {
            Some(state.subject.as_str())
        } else {
            None
        };
        match cause {
            Some(cause) if cause.contains("main moved") => main_moved += 1,
            Some(cause) if cause.contains("member left") => member_left += 1,
            Some(_) => other += 1,
            None => {}
        }
    }
    json!({
        "main_moved": main_moved,
        "member_left": member_left,
        "other": other,
        "yields": yields,
        "policy_changed": policy_changed,
    })
}

/// The timing fields terminal record `record` carries, as one object; `None` on a record
/// written before they were kept.
#[must_use]
pub fn from_terminal(record: &Value) -> Option<Value> {
    let object = record.as_object()?;
    let timing: Map<String, Value> = FIELDS
        .iter()
        .filter_map(|field| {
            object
                .get(*field)
                .map(|value| ((*field).to_owned(), value.clone()))
        })
        .collect();
    (!timing.is_empty()).then_some(Value::Object(timing))
}

#[cfg(test)]
mod tests {
    /// G759: work given back is counted by cause, from the chain's subjects alone.
    #[test]
    fn rework_counts_each_cause_of_work_given_back() {
        let state = |subject: &str| super::State {
            commit: String::new(),
            at: 0,
            subject: subject.to_owned(),
        };
        let states = vec![
            state("claim c.1 epoch 1 by r"),
            state("released c.1 epoch 1 after a fault: main moved under the batch"),
            state("released c.1 epoch 2 after a fault: a member left the batch before its push"),
            state("yielded c.1 at 7: main moved"),
            state("released c.1 epoch 3 after a fault: the host refused"),
            state("released c.10 epoch 1 after a fault: main moved under the batch"),
            state("main moved under c.1 at 9: built again on 0123456789"),
            state("main moved under c.10 at 9: built again on 0123456789"),
        ];
        let counted = super::rework(&states, "c.1", 2);
        assert_eq!(counted["main_moved"], 3, "{counted}");
        assert_eq!(counted["member_left"], 1, "{counted}");
        assert_eq!(counted["other"], 1, "{counted}");
        assert_eq!(counted["yields"], 1, "{counted}");
        assert_eq!(counted["policy_changed"], 2, "{counted}");
    }
}
