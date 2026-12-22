//! The wake adapter (G58, G53; `INTERFACES` § 4; ruling T4 and the wake contract in
//! `plans/drafts/talk-vs-oz-say.md` § 4).
//!
//! On the recipient's machine, when it accepts a talk, bay asks the configured `[plugin.wake] command`
//! once to wake the recipient's session: `bay.wake/1` on stdin, `bay.wake-result/1` on stdout,
//! within [`WAKE_TIMEOUT`]. The answer goes on the ack as `wake: {result, reason}`, so the sender
//! sees it after a fetch. The adapter's word is recorded as the adapter's, never as bay's proof.
//!
//! - No `[plugin.wake]` table: `not_attempted`, `NO_WAKE_ADAPTER`.
//! - A box that starts no program a repository names (`bay.repoPrograms = none`, G1141):
//!   `not_attempted`, `REPO_PROGRAMS_NONE`, and on an outcome's or a red's record a `why`
//!   naming the setting. The box chose it: not a miss.
//! - An exit other than 0, no valid document, or no answer within the bound: `uncertain`,
//!   `WAKE_ADAPTER_FAILED`. bay never calls `wake` twice for one talk: an ack is written once.
//!
//! `[plugin.wake] command` is a program path relative to the work tree, then its arguments, run from the
//! work tree with only `PATH` and `HOME` from bay's environment (`crate::run`).
//!
//! G307: the executor asks the same adapter once for an outcome a session must act on (a
//! landing, or a block whose next step is the author's), through the same [`ask`]: the request
//! names `cause: "outcome"` ([`outcome_request`]) where a talk's names `cause: "talk"`, and every
//! field a talk's request had before stays as it was, so a connector that reads talks still works.
//!
//! 0.6.3: the executor asks it once more for the owner of a red post check of main
//! (`crate::red_owner`), with `cause: "red"` ([`red_request`]).
//!
//! `bay plugin test wake` (`crate::adapter`) runs these same parts against a connector.

use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::Talk;
use crate::change::Actor;
use crate::repo::Repo;
use crate::result::{Decision, Reason};
use crate::run::Fault;

/// How long the wake adapter has to answer.
pub const WAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// The results an ack's `wake` may carry.
pub const RESULTS: [&str; 4] = ["woken", "skipped", "not_attempted", "uncertain"];

/// The results the adapter itself may answer.
pub const ANSWERS: [&str; 3] = ["woken", "skipped", "uncertain"];

/// The schema of the adapter's answer.
pub const RESULT_SCHEMA: &str = "bay.wake-result/1";

/// What bay records when the adapter fails, answers late, or answers no valid document.
#[must_use]
pub fn failed() -> Value {
    json!({"result": "uncertain", "reason": "WAKE_ADAPTER_FAILED"})
}

/// Asks the wake adapter to wake `me`'s session for `talk`, and returns the ack's `wake` field.
#[must_use]
pub fn wake(repo: &Repo, talk: &Talk, me: &Actor) -> Value {
    let request = request(
        &talk.id,
        me,
        &crate::live::machine(&repo.git).unwrap_or_default(),
        talk.body["urgent"].as_bool().unwrap_or(false),
        talk.body["what"].as_str().unwrap_or_default(),
    );
    asked(repo, &request, false)
}

/// One outcome the executor reached that a session must act on (G307): operation `op_id` of
/// `change` ended in `decision`, for `reason` when it was refused, and `actor` is the session
/// the change record names as the one to wake.
pub struct Outcome<'a> {
    pub change: &'a str,
    /// The change's intent, which its `line` names it by.
    pub intent: &'a str,
    pub op_id: &'a str,
    pub decision: Decision,
    pub reason: Option<Reason>,
    pub actor: &'a Actor,
}

/// Asks the wake adapter, once, to wake the session `outcome` names, and returns the outcome
/// event's `wake` field, as [`wake`] returns a talk ack's.
#[must_use]
pub fn wake_outcome(repo: &Repo, outcome: &Outcome) -> Value {
    let machine = crate::live::machine(&repo.git).unwrap_or_default();
    asked(repo, &outcome_request(outcome, &machine), true)
}

/// 0.6.3 (`crate::red_owner`): the change that owns a red post check of main, whose session is
/// woken once to fix it. `event` is the `red_owner` event's id, `said` what it tells the red is,
/// and `fix` the command that opens the fix. Item 98 (`crate::red_undo`): `undo` is the change a
/// runner opened to undo it, on the `red_undo` event's wake.
pub struct RedOwner<'a> {
    pub change: &'a str,
    pub check: &'a str,
    pub event: &'a str,
    pub actor: &'a Actor,
    pub said: &'a str,
    pub fix: &'a str,
    pub undo: Option<&'a str>,
}

/// Asks the wake adapter, once, to wake the session that owns a red ([`red_request`]), and
/// returns the `red_owner` event's `wake` field, as [`wake_outcome`] returns an outcome's.
#[must_use]
pub fn wake_red(repo: &Repo, red: &RedOwner) -> Value {
    let machine = crate::live::machine(&repo.git).unwrap_or_default();
    asked(repo, &red_request(red, &machine), true)
}

/// Whether a `[plugin.wake] command` is configured. Without one nothing is asked.
#[must_use]
pub fn configured(repo: &Repo) -> bool {
    repo.config
        .plugin
        .wake
        .as_ref()
        .is_some_and(|wake| wake.command.is_some())
}

/// Runs the configured adapter once with `request`, and returns what bay records of its
/// answer: the one path a talk's wake and an outcome's take. An outcome's record names why a
/// failed wake failed (`with_why`); a talk's ack keeps its two fields.
fn asked(repo: &Repo, request: &Value, with_why: bool) -> Value {
    let plugin = repo.config.plugin.wake.as_ref();
    let timeout = plugin.map_or(WAKE_TIMEOUT, |plugin| plugin.timeout(WAKE_TIMEOUT));
    let deadline = Instant::now() + timeout;
    let Some(command) = plugin
        .and_then(|wake| wake.command.as_deref())
        .filter(|command| !command.trim().is_empty())
    else {
        return json!({"result": "not_attempted", "reason": "NO_WAKE_ADAPTER"});
    };
    if let Some(why) = crate::run::repo_programs_refused() {
        let mut skipped =
            json!({"result": "not_attempted", "reason": crate::run::REPO_PROGRAMS_NONE});
        if with_why {
            skipped["why"] = json!(why);
        }
        return skipped;
    }
    let Some(made) = crate::run::at_trunk(repo, "wake adapter", command, "wake", deadline) else {
        return json!({"result": "not_attempted", "reason": "NO_WAKE_ADAPTER"});
    };
    // A script not on main, or one bay cannot start here (a `#!` script on Windows), fails as
    // an adapter that cannot start does.
    let made = match made {
        Ok(made) => made,
        Err(why) if with_why => return failed_because(&format!("it did not start: {why}"), &[]),
        Err(_) => return failed(),
    };
    let answer = ask(made.command, request, timeout);
    if with_why {
        recorded_with_why(&answer, timeout)
    } else {
        recorded(&answer, timeout)
    }
}

/// The most characters of a talk's or a red's own text that a wake line shows.
const LINE_TEXT: usize = 200;

/// `text` as a wake line shows it: whole when it has at most [`LINE_TEXT`] characters. A longer
/// one is cut at its last space within them, marked `…`, and followed by `whole`, which says
/// where to read all of it (BACKLOG 217, a fleet finding of 2026-11-02: three talks were cut at
/// exactly 200 of 365, 205 and 341 characters with no mark, and their readers took half a
/// sentence for the whole ask).
fn shown(text: &str, whole: &str) -> String {
    if text.chars().count() <= LINE_TEXT {
        return text.to_owned();
    }
    let cut: String = text.chars().take(LINE_TEXT).collect();
    let kept = match cut.rfind(char::is_whitespace) {
        Some(at) if at >= cut.len() / 2 => &cut[..at],
        _ => &cut[..],
    };
    format!("{}… {whole}", kept.trim_end())
}

/// The `bay.wake/1` request for `talk` to `me` on `machine`; a `line` of more than
/// [`LINE_TEXT`] characters is cut and names the command that reads the whole talk.
#[must_use]
pub fn request(talk: &str, me: &Actor, machine: &str, urgent: bool, line: &str) -> Value {
    let whole = format!(
        "(read all of it: `git show {}{}/{talk}:{}`)",
        super::TALK_PREFIX,
        me.name,
        super::TALK_FILE,
    );
    let line = shown(line, &whole);
    json!({
        "schema": "bay.wake/1", "op": "wake", "cause": "talk", "talk": talk,
        "actor": {"name": me.name, "session": me.session},
        "machine": machine,
        "urgent": urgent,
        "line": line,
    })
}

/// The `bay.wake/1` request for `outcome`, asked from `machine` (G307): `cause: "outcome"`, the
/// change, the operation, the decision and its reason code, and the actor and session to wake,
/// with the `actor`, `machine`, `urgent` and `line` fields a talk's request has, so a connector
/// that reads only those still wakes the right session. An outcome is never urgent.
#[must_use]
pub fn outcome_request(outcome: &Outcome, machine: &str) -> Value {
    let reason = outcome.reason.map(Reason::code);
    let decision = outcome.decision.word();
    let named = crate::change::shown(outcome.intent, outcome.change);
    let line = match reason {
        Some(code) => format!("change {named} {decision}: {code}"),
        None => format!("change {named} {decision}"),
    };
    json!({
        "schema": "bay.wake/1", "op": "wake", "cause": "outcome",
        "change": outcome.change,
        "op_id": outcome.op_id,
        "decision": decision,
        "reason": reason,
        "actor": {"name": outcome.actor.name, "session": outcome.actor.session},
        "machine": machine,
        "urgent": false,
        "line": line,
    })
}

/// The `bay.wake/1` request for the owner of a red, asked from `machine` (0.6.3): `cause:
/// "red"`, the change, the check and the event, with the `actor`, `machine`, `urgent` and `line`
/// fields a talk's request has. A red holds every change on its paths, so it is urgent. Its
/// `line` keeps the fix command whole, after what the red is: that part is cut as a talk's text
/// is, and then says `bay status` names the red.
#[must_use]
pub fn red_request(red: &RedOwner, machine: &str) -> Value {
    let said = shown(red.said, "(`bay status` names the red)");
    let line = crate::red_owner::with_fix(&said, red.fix);
    let mut request = json!({
        "schema": "bay.wake/1", "op": "wake", "cause": "red",
        "change": red.change,
        "check": red.check,
        "event": red.event,
        "actor": {"name": red.actor.name, "session": red.actor.session},
        "machine": machine,
        "urgent": true,
        "line": line,
    });
    if let Some(undo) = red.undo {
        request["undo"] = json!(undo);
    }
    request
}

/// What the adapter did with one request.
#[derive(Debug)]
pub struct Answer {
    /// Its exit status; `None` when it did not start or ran past the bound.
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub elapsed: Duration,
    /// It ran past the bound and was killed.
    pub timed_out: bool,
    /// Why there is no status.
    pub error: Option<String>,
}

/// Runs `cmd` with `request` on stdin; once `bound` has passed, its whole process group is
/// killed (`crate::run::bounded`).
#[must_use]
pub fn ask(cmd: Command, request: &Value, bound: Duration) -> Answer {
    let input = format!("{request}\n");
    let started = Instant::now();
    let ran = crate::run::captured(cmd, Some(input.as_bytes()), bound);
    let elapsed = started.elapsed();
    let (timed_out, error) = match ran {
        Ok(ran) => {
            return Answer {
                status: Some(ran.status),
                stdout: ran.stdout,
                stderr: ran.stderr,
                elapsed,
                timed_out: false,
                error: None,
            };
        }
        // `Fault::Spawn` reads "it did not start: <why>".
        Err(Fault::Timeout(..)) => (
            true,
            format!("it did not answer within {} s", bound.as_secs_f64()),
        ),
        Err(other) => (false, other.to_string()),
    };
    Answer {
        status: None,
        stdout: Vec::new(),
        stderr: Vec::new(),
        elapsed,
        timed_out,
        error: Some(error),
    }
}

/// The ack's `wake` field from the adapter's answer, timing aside; or why bay records
/// [`failed`] instead.
///
/// # Errors
///
/// The adapter did not start, exited other than 0, or printed no `bay.wake-result/1` whose
/// `result` is one of [`ANSWERS`].
pub fn answered(answer: &Answer) -> Result<Value, String> {
    if let Some(error) = &answer.error {
        return Err(error.clone());
    }
    if let Some(status) = answer.status.filter(|status| !status.success()) {
        return Err(format!("it exited with {status}"));
    }
    let document: Value = serde_json::from_slice(&answer.stdout)
        .map_err(|error| format!("its stdout is not one JSON document: {error}"))?;
    let result = document["result"].as_str().unwrap_or_default();
    if document["schema"] != RESULT_SCHEMA || !ANSWERS.contains(&result) {
        return Err(format!(
            "its document is no {RESULT_SCHEMA} whose result is {}",
            ANSWERS.join(", ")
        ));
    }
    let reason = kept_reason(document["reason"].as_str().unwrap_or_default());
    Ok(
        json!({"result": result, "reason": if reason.is_empty() { Value::Null } else { json!(reason) }}),
    )
}

/// What bay keeps of the adapter's `reason`: its upper-case letters and `_`, at most 64.
#[must_use]
pub fn kept_reason(reason: &str) -> String {
    reason
        .chars()
        .filter(|c| c.is_ascii_uppercase() || *c == '_')
        .take(64)
        .collect()
}

/// What bay records on the ack for `answer`: the adapter's answer when it came within `limit`,
/// else [`failed`].
#[must_use]
pub fn recorded(answer: &Answer, limit: Duration) -> Value {
    if answer.elapsed > limit {
        return failed();
    }
    answered(answer).unwrap_or_else(|_| failed())
}

/// [`recorded`] for an outcome's wake on an executor's log, which names why a failed wake
/// failed ([`failed_because`]). A talk's ack keeps [`recorded`]'s two fields: its shape is
/// signed and judged by every reader (`crate::talk`).
#[must_use]
pub fn recorded_with_why(answer: &Answer, limit: Duration) -> Value {
    if answer.elapsed > limit && answer.error.is_none() {
        return failed_because(
            &format!("it answered after {} s", limit.as_secs_f64()),
            &answer.stderr,
        );
    }
    answered(answer).unwrap_or_else(|why| failed_because(&why, &answer.stderr))
}

/// [`failed`], naming why (a fleet finding, 2026-10-26: 67 wakes failed in a day, each recorded
/// only as `WAKE_ADAPTER_FAILED`, and nobody could tell why from the record): bay's cause and
/// the first line the adapter wrote on stderr, at most 200 characters in all.
#[must_use]
pub fn failed_because(why: &str, stderr: &[u8]) -> Value {
    let said = String::from_utf8_lossy(stderr);
    let first = said.lines().map(str::trim).find(|line| !line.is_empty());
    let why: String = match first {
        Some(line) => format!("{why}: {line}"),
        None => why.to_owned(),
    }
    .chars()
    .take(200)
    .collect();
    let mut value = failed();
    value["why"] = json!(why);
    value
}

#[cfg(test)]
mod outcome_tests {
    use super::{LINE_TEXT, Outcome, RedOwner, outcome_request, red_request, request};
    use crate::change::Actor;
    use crate::result::Decision;

    /// BACKLOG 217. A red's wake line keeps the fix command whole, however long what it says the
    /// red is: before, a line over 200 characters lost the command its reader had to run.
    #[test]
    fn a_long_red_line_keeps_its_fix_command() {
        let me = Actor {
            name: "seat-a".to_owned(),
            session: "s1".to_owned(),
        };
        let said = "main is red on suite and holds the changes on its paths. ".repeat(5);
        let red = RedOwner {
            change: "abcd2345",
            check: "suite",
            event: "e1",
            actor: &me,
            said: &said,
            fix: "bay start the fix --fixes abcd2345",
            undo: None,
        };
        let told = red_request(&red, "m");
        assert_eq!(told.get("undo"), None, "{told}");
        let line = told["line"].as_str().unwrap();
        assert!(
            line.ends_with(
                "… (`bay status` names the red) Fix it: bay start the fix --fixes abcd2345"
            ),
            "{line}"
        );
        let short = RedOwner {
            said: "main is red on suite.",
            ..red
        };
        assert_eq!(
            red_request(&short, "m")["line"],
            "main is red on suite. Fix it: bay start the fix --fixes abcd2345"
        );
        // Item 98: the wake of a runner's undo names the undo.
        let undone = RedOwner {
            undo: Some("efgh6789"),
            ..short
        };
        let told = red_request(&undone, "m");
        assert_eq!(told["undo"], "efgh6789", "{told}");
        assert_eq!(told["cause"], "red", "{told}");
    }

    /// BACKLOG 217. A talk's text of at most 200 characters is its line as it stands. A longer
    /// one is cut at a word, marked, and names the command that reads all of it, so no reader
    /// takes the cut line for the whole ask.
    #[test]
    fn a_long_talk_line_is_marked_cut_and_names_where_to_read_it() {
        let me = Actor {
            name: "seat-a".to_owned(),
            session: "s1".to_owned(),
        };
        let short = "Rebase onto the new parser";
        let told = request("tjouognjf6vzvo2r", &me, "m", false, short);
        assert_eq!(told["line"], short);
        let exact = "x".repeat(LINE_TEXT);
        let told = request("tjouognjf6vzvo2r", &me, "m", false, &exact);
        assert_eq!(told["line"], exact.as_str(), "200 characters are not cut");

        let long = "Main checkouts: server1 is 89 commits behind devs. ".repeat(8);
        let told = request("tjouognjf6vzvo2r", &me, "m", false, &long);
        let line = told["line"].as_str().unwrap();
        let (text, whole) = line.split_once("… ").expect("a cut line is marked");
        assert!(text.chars().count() <= LINE_TEXT, "{line}");
        assert!(
            long.starts_with(text) && text.ends_with("behind"),
            "cut at a word: {line}"
        );
        assert_eq!(
            whole,
            "(read all of it: `git show refs/bay/talk/seat-a/tjouognjf6vzvo2r:talk.json`)"
        );
    }

    #[test]
    fn an_outcome_line_names_the_change_by_its_intent() {
        let actor = Actor {
            name: "seat".to_owned(),
            session: "s1".to_owned(),
        };
        let request = outcome_request(
            &Outcome {
                change: "abcd1234",
                intent: "CARD-7 the ball lane",
                op_id: "abcd1234.1",
                decision: Decision::Landed,
                reason: None,
                actor: &actor,
            },
            "box",
        );
        assert_eq!(request["change"], "abcd1234");
        assert!(
            request["line"]
                .as_str()
                .is_some_and(|line| line.starts_with("change CARD-7 the ball lane (abcd1234)")),
            "{request}"
        );
    }
}
