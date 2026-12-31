//! Accept and ack: what a fetching bay command does on the recipient's machine.
//!
//! The recipient is this machine's actor, judged by its agent key: the registry must enrol the
//! key for the actor's name, or nothing is accepted here. Under `[policy] signing = "approvals"`
//! (G445) the recipient and the sender are their names: no key is asked, and the ack is
//! unsigned. Accept fetches the actor's talk refs
//! (`refs/bay/talk/<actor>/*`), checks each talk without an ack (the body's rules, the
//! registry actors, the root commit signed by the sender's agent key at `sent`), and writes the ack
//! on the same chain, signed by the recipient's key and naming its session. A talk that fails
//! accept is listed as refused and gets no ack. A closed talk, and a question this very session
//! asked a person, get no ack and wake nothing (G903). An accepted talk that supersedes another of this
//! recipient's talks closes that one as `superseded`, naming its successor. A
//! reviewer's talk about a change that stands beside another open talk of that reviewer about
//! that change, one this box acked or an earlier one, is refused (G149b). An acked
//! delivery talk about a change closes as `answered` once a landing on trunk names that change in
//! `Fixes:`, `Reverts:` or `Supersedes:`, naming the landing (G148). An acked reliability talk
//! closes as `done` once its latest backbrief says `done` or `validated` and its `evidence` names
//! a commit on trunk, naming that commit. A talk read after its
//! `expires` (its ack's commit time is later) closes as `expired`: the ack keeps arrival a fact,
//! and no backbrief is owed (G52). Then every
//! chain this machine moved is pushed. A push the host refuses (another session acked first)
//! takes the host's chain instead; one the remote cannot take now stays for the next accept. A
//! chain the remote lacks that its shard records was compacted by a runner: it goes from here,
//! and is never pushed back (G1064).
//!
//! The same pass fetches the talks this actor sent, so the sender sees acks after its own fetch.
//!
//! The outcome, `detail.talk_accept`, has one shape on every path: `state` (`accepted`,
//! `skipped` with `why`, `not_fetched`, `not_due` with `why` (a fetching command inside the
//! poll interval, G445), `off` with `why` (the policy on main does not turn talk on: nothing is
//! fetched or written), or `error` with `why`: never an empty inbox in disguise), and the lists
//! `acked`, `closed`, `refused` (a talk that fails accept, or one the `[talk]` table does not
//! allow) and `failed` (a talk
//! whose entry could not be written here), and `pushed`; and `fetched: false` when the fetch of the
//! talks failed, so one may be missing here (G1408). One talk that fails never stops the
//! others.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::{Value, json};

use super::send::{Pushed, agent_key, fetch_matching, push};
use super::{
    ANSWERS, Known, TALK_PREFIX, TALK_SCHEMA, Talk, Trust, check_body, check_parties,
    entry_commit_as, evidence_on_trunk, files, open_findings, open_talks, split_values, talks_but,
    talks_matching,
};
use crate::change::{Actor, Chain, change_ref};
use crate::clock::{now_rfc3339, unix_of};
use crate::ids::is_change_id;
use crate::registry::{KeyClass, REGISTRY_REF, Registry};
use crate::repo::Repo;
use crate::result::Reason;
use crate::signing;

/// Accepts this actor's new talks and acks them. Under `[policy] signing = "approvals"` (N-21,
/// G445) no registry is read: talks are judged by name and acked unsigned. Under `all`, `None`
/// without a registry here, where no talk can be judged. The value is the outcome: see the
/// module doc.
#[must_use]
pub fn receive(repo: &Repo) -> Option<Value> {
    receive_with(repo, Reader::Command)
}

/// Who reads the talks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reader<'a> {
    /// A command that fetches (`bay status`).
    Command,
    /// A live session's poll.
    Session,
    /// The wait of an idle session, which each talk it accepts wakes.
    Idle,
    /// A hosted session that read this one talk (G1419).
    One(&'a str),
}

/// [`receive`] for a session's poll ([`super::poll`]): under `all`, a clone that holds no
/// registry fetches it first, at most once per poll interval (F1). A command (`bay status`)
/// never does, so a repository with no registry pays nothing there.
#[must_use]
pub fn receive_polled(repo: &Repo) -> Option<Value> {
    receive_with(repo, Reader::Session)
}

/// [`receive_polled`] for an idle session's wait. G1344: it leaves each talk that wakes no one
/// ([`super::wakes_no_one`]) unread, for the session's next turn to take and tell.
#[must_use]
pub fn receive_idle(repo: &Repo) -> Option<Value> {
    receive_with(repo, Reader::Idle)
}

/// G1419: accepts the talk `id` alone. A hosted session reads its talks one by one, and says which.
#[must_use]
pub fn receive_one(repo: &Repo, id: &str) -> Option<Value> {
    receive_with(repo, Reader::One(id))
}

/// G1318: in the talk home when the repository names one, and in the repository itself while a
/// talk of the time before is open there ([`super::home::old_due`]).
fn receive_with(repo: &Repo, reader: Reader<'_>) -> Option<Value> {
    let home = match super::home::polled(repo) {
        Ok(Some(home)) => home,
        Ok(None) => return receive_in(repo, reader),
        Err(why) => return Some(Outcome::new("error").why(why).value()),
    };
    let mut outcome = receive_in(&home, reader);
    if super::home::old_due(repo, crate::live::unix_now())
        && let Some(old) = receive_in(repo, reader)
    {
        outcome = match outcome {
            Some(new) if old["state"] == "accepted" => Some(both(new, &old)),
            None if old["state"] == "accepted" => Some(old),
            // G1408: the old place did not answer, so a talk of it may be missing here.
            Some(mut new) if old["state"] == "not_fetched" => {
                new["fetched"] = json!(false);
                Some(new)
            }
            outcome => outcome,
        };
    }
    outcome
}

/// `new` with what the accept of the old place, `old`, did.
fn both(mut new: Value, old: &Value) -> Value {
    for list in ["acked", "closed", "refused", "failed"] {
        if let (Some(new), Some(old)) = (new[list].as_array_mut(), old[list].as_array()) {
            new.extend(old.iter().cloned());
        }
    }
    if old["pushed"] == true {
        new["pushed"] = json!(true);
    }
    if old["fetched"] == false {
        new["fetched"] = json!(false);
    }
    new
}

fn receive_in(repo: &Repo, reader: Reader<'_>) -> Option<Value> {
    let trust = match Trust::current(&repo.git) {
        Ok(Some(trust)) => trust,
        Ok(None)
            if reader != Reader::Command
                && super::poll::registry_due(repo, crate::live::unix_now()) =>
        {
            repo.fetch_registry();
            match Trust::current(&repo.git) {
                Ok(Some(trust)) => trust,
                Ok(None) => return None,
                Err(why) => return Some(Outcome::new("error").why(why).value()),
            }
        }
        Ok(None) => return None,
        Err(why) => return Some(Outcome::new("error").why(why).value()),
    };
    Some(
        accept(repo, &trust, reader)
            .unwrap_or_else(|why| Outcome::new("error").why(why))
            .value(),
    )
}

/// A fetching command's outcome inside the poll interval (G445): nothing fetched, the last fetch
/// `now - last` seconds ago. `None` where no talk can exist here, as [`receive`] says.
pub(crate) fn not_due(repo: &Repo, last: u64, now: u64) -> Option<Value> {
    let due = last.saturating_add(super::poll::BAY_TALK_POLL_S);
    matches!(Trust::current(&repo.git), Ok(Some(_))).then(|| {
        Outcome::new("not_due")
            .why(format!(
                "this actor's talks were fetched {} s ago; the next fetch is due in {} s",
                now.saturating_sub(last),
                due.saturating_sub(now)
            ))
            .value()
    })
}

/// F1: `trust` with the registry fetched again when the remote's tip, `remote`, is not the one
/// this clone holds: a sender enrolled since the last fetch is judged on the remote's registry,
/// never refused. The tip comes from the listing accept makes anyway, so an unchanged registry
/// costs no round trip.
fn refreshed(repo: &Repo, trust: Trust, remote: Option<&str>) -> Result<Trust, String> {
    if !matches!(trust, Trust::Keys(_)) {
        return Ok(trust);
    }
    let local = repo
        .git
        .ref_target(REGISTRY_REF)
        .map_err(|error| error.message())?;
    if remote.is_none() || remote == local.as_deref() {
        return Ok(trust);
    }
    repo.fetch_registry();
    Ok(Trust::current(&repo.git)?.unwrap_or(trust))
}

/// What one accept did.
struct Outcome {
    state: &'static str,
    why: Option<String>,
    acked: Vec<String>,
    closed: Vec<Value>,
    refused: Vec<Value>,
    failed: Vec<Value>,
    pushed: bool,
    /// Whether the fetch brought what the remote holds (G1408).
    fetched: bool,
}

impl Outcome {
    fn new(state: &'static str) -> Self {
        Self {
            state,
            why: None,
            acked: Vec::new(),
            closed: Vec::new(),
            refused: Vec::new(),
            failed: Vec::new(),
            pushed: false,
            fetched: true,
        }
    }

    fn why(mut self, why: String) -> Self {
        self.why = Some(why);
        self
    }

    fn value(self) -> Value {
        let mut value = json!({"state": self.state, "acked": self.acked, "closed": self.closed,
            "refused": self.refused, "failed": self.failed, "pushed": self.pushed});
        if let Some(why) = self.why {
            value["why"] = json!(why);
        }
        if !self.fetched {
            value["fetched"] = json!(false);
        }
        value
    }
}

/// The remote's tips under `prefix` and its shard indexes (G1064), and its registry's tip, in
/// one listing; `None` when the remote did not answer.
fn remote_tips(repo: &Repo, prefix: &str) -> Option<(BTreeMap<String, String>, Option<String>)> {
    let listed = repo
        .git
        .run(&[
            "ls-remote",
            repo.remote(),
            &format!("{prefix}*"),
            &format!("{}*", crate::compact::INDEX_PREFIX),
            REGISTRY_REF,
        ])
        .ok()?;
    let mut tips: BTreeMap<String, String> = listed
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(tip, name)| (name.to_owned(), tip.to_owned()))
        .collect();
    let registry = tips.remove(REGISTRY_REF);
    Some((tips, registry))
}

fn accept(repo: &Repo, trust: &Trust, reader: Reader<'_>) -> Result<Outcome, String> {
    let me = crate::change::talk_actor(&repo.caller().common_dir)?;
    if let Err(why) = crate::names::operator_name(&me.name) {
        return Ok(
            Outcome::new("skipped").why(format!("the actor name is not a talk recipient: {why}"))
        );
    }
    // G445: under approvals no key signs the ack; the recipient is its actor name.
    if let Trust::Keys(registry) = trust
        && let Err(refusal) = agent_key(&repo.caller().git, registry, &me.name)
    {
        return Ok(Outcome::new("skipped").why(refusal.why));
    }
    // The decided 2026-10-25): with talk off on main, an accept fetches and writes nothing.
    let table = crate::registry::talk_policy(&repo.git)?;
    if !table.on() {
        return Ok(Outcome::new("off").why(format!(
            "talk is off: the policy on main ({}) does not say `[talk] enabled = true`",
            crate::policy::POLICY_PATH
        )));
    }
    let prefix = format!("{TALK_PREFIX}{}/", me.name);
    // G612: one fetch brings this actor's talks and the ones it sent, and the listing of what
    // the remote holds runs beside it: two round trips at once, not three in turn.
    let (fetched, listed) = std::thread::scope(|scope| {
        let fetched = scope.spawn(|| fetch_talks(repo, &prefix, &me.name));
        let listed = remote_tips(repo, &prefix);
        let fetched = fetched
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        (fetched, listed)
    });
    let fetched = fetched?;
    let Some((remote, registry_tip)) = listed else {
        return Ok(Outcome::new("not_fetched")
            .why("the remote did not list this actor's talks".to_owned()));
    };
    let trust = refreshed(repo, trust.clone(), registry_tip.as_deref())?;
    let mut outcome = Outcome::new("accepted");
    outcome.fetched = fetched;
    outcome.failed = super::kept::send(repo);
    let talks = talks_matching(&repo.git, &prefix)?;
    let key = match &trust {
        Trust::Keys(registry) => match agent_key(&repo.caller().git, registry, &me.name) {
            Ok(key) => Some(key),
            Err(refusal) => return Ok(Outcome::new("skipped").why(refusal.why)),
        },
        Trust::Names => None,
    };
    let key = key.as_deref();
    let waiting = super::kept::waiting(repo);
    for talk in &talks {
        // A talk that is not sent yet is read once it is: the host may still refuse it.
        if talk.has("ack") || waiting.contains(&talk.name) {
            continue;
        }
        // G903: a closed talk has nothing left to read, and the session that asked a person waits
        // for the answer in its own dialog: neither is acked here, so neither wakes this session.
        if talk.closed() || asked_here(&talk.body, &me) {
            continue;
        }
        if matches!(reader, Reader::One(id) if id != talk.id) {
            continue;
        }
        if reader == Reader::Idle && super::wakes_no_one(&talk.body) {
            continue;
        }
        // A talk the `[talk]` table does not allow (its kind, sender or recipient) is not acked.
        if let Some(why) = table.refusal(&talk.body) {
            outcome.refused.push(json!({"talk": talk.id, "why": why}));
            continue;
        }
        match verify(repo, &trust, talk, &me.name, &talks) {
            Ok(()) => {
                // G58, G53: the wake adapter is asked once, at accept, and its answer is on the
                // ack, so the sender sees whether its talk woke the recipient. Under `[talk] wake
                // = false` talks arrive and nothing is woken.
                let wake = woken(repo, talk, &me, table.wakes());
                let ack = json!({"schema": TALK_SCHEMA, "entry": "ack", "talk": talk.id,
                    "ack": true, "actor": {"name": me.name, "session": me.session},
                    "at": now_rfc3339(), "wake": wake});
                // One talk whose ack cannot be written here (a sibling session moved its ref,
                // a lock) is that talk's failure, not the whole accept's.
                match append(repo, talk, &ack, key, &me.name) {
                    Ok(()) => outcome.acked.push(talk.id.clone()),
                    Err(why) => outcome.failed.push(json!({"talk": talk.id, "why": why})),
                }
            }
            Err(why) => outcome.refused.push(json!({"talk": talk.id, "why": why})),
        }
    }
    close_superseded(repo, &prefix, key, &me, &mut outcome)?;
    close_expired(repo, &prefix, key, &me, &mut outcome)?;
    close_read(repo, &prefix, key, &me, &mut outcome)?;
    close_answered(repo, &prefix, key, &me, &mut outcome)?;
    close_evidenced(repo, &prefix, key, &me, &mut outcome)?;
    outcome.pushed = push_moved(repo, &prefix, &remote)?;
    Ok(outcome)
}

/// The ack's `wake` for `talk`: the wake adapter's answer, unless the `[talk]` table wakes no one
/// (`wakes`) or the talk itself does not (G1344).
fn woken(repo: &Repo, talk: &Talk, me: &Actor, wakes: bool) -> Value {
    if !wakes {
        return json!({"result": "not_attempted", "reason": "TALK_WAKE_OFF"});
    }
    if super::wakes_no_one(&talk.body) {
        return json!({"result": "not_attempted", "reason": "TALK_WAKES_NO_ONE"});
    }
    super::wake::wake(repo.caller(), talk, me)
}

/// G903 (seen 2026-11-25: a session's own accept acked the two questions it had
/// asked a person, and its wake gave each back to it as a peer's ask): whether `body` is a
/// question this very session asked a person. Another session of the same actor
/// still receives it.
fn asked_here(body: &Value, me: &crate::change::Actor) -> bool {
    super::asks_a_person(body)
        && body["from"]["name"] == me.name.as_str()
        && body["from"]["session"] == me.session.as_str()
}

fn append(
    repo: &Repo,
    talk: &Talk,
    entry: &Value,
    key: Option<&std::path::Path>,
    name: &str,
) -> Result<(), String> {
    let commit = entry_commit_as(&repo.git, &talk.tip, entry, key, name)?;
    repo.git
        .run(&["update-ref", &talk.name, &commit, &talk.tip])
        .map(|_| ())
        .map_err(|error| error.message())
}

/// Closes the question talks `ids` to this actor as `ended`, once the question tool
/// that asked them ended here (answered at the terminal, or the session went on), and pushes
/// them. G1131: each close says whether the tool took the talk's answer (those in `taken`), and
/// when not, why: an answer came after the tool ended, or none came. A talk that holds a close
/// already, or one this clone does not hold, is passed. Best effort: a close that cannot be written
/// now is written by no later run, and the talk stays open on the remote until its `follow_up`.
pub fn end_questions(repo: &Repo, ids: &[String], taken: &[String]) {
    if let Some(home) = super::home::held(repo) {
        let me = crate::change::talk_actor_name();
        let (new, old): (Vec<String>, Vec<String>) = ids.iter().cloned().partition(|id| {
            matches!(
                home.git.ref_target(&crate::talk::talk_ref(&me, id)),
                Ok(Some(_))
            )
        });
        end_in(&home, &new, taken);
        end_in(repo, &old, taken);
    } else {
        end_in(repo, ids, taken);
    }
}

fn end_in(repo: &Repo, ids: &[String], taken: &[String]) {
    if ids.is_empty() {
        return;
    }
    let Ok(Some(trust)) = Trust::current(&repo.git) else {
        return;
    };
    let Ok(me) = crate::change::talk_actor(&repo.caller().common_dir) else {
        return;
    };
    let key = match &trust {
        Trust::Keys(registry) => match agent_key(&repo.caller().git, registry, &me.name) {
            Ok(key) => Some(key),
            Err(_) => return,
        },
        Trust::Names => None,
    };
    let prefix = format!("{TALK_PREFIX}{}/", me.name);
    let Some((remote, _)) = remote_tips(repo, &prefix) else {
        return;
    };
    fetch_matching(repo, &format!("{prefix}*"));
    for id in ids {
        let name = crate::talk::talk_ref(&me.name, id);
        let Ok(Some(tip)) = repo.git.ref_target(&name) else {
            continue;
        };
        let Ok(talk) = Talk::read(&repo.git, &name, &tip) else {
            continue;
        };
        // An answer closes a discovery talk for its readers, yet the host takes one close after
        // it (it refuses entries after a close only): the close that says what became of it.
        if talk.has("close") {
            continue;
        }
        let took = taken.contains(id);
        let mut close = json!({"schema": TALK_SCHEMA, "entry": "close", "talk": talk.id,
            "actor": {"name": me.name, "session": me.session}, "state": "ended",
            "taken": took, "at": now_rfc3339()});
        if !took {
            let late = super::verified_answer(&repo.git, &trust, &talk).is_some();
            close["reason"] = Value::from(if late {
                super::ANSWER_LATE
            } else {
                super::NO_ANSWER
            });
        }
        let _ = append(repo, &talk, &close, key.as_deref(), &me.name);
    }
    let _ = push_moved(repo, &prefix, &remote);
}

/// Accept's check of a talk to `me`: the body's rules, its parties, and the root commit:
/// `talk.json` alone, the same body, committed at `sent`, and under `signing = "all"` signed by
/// the sender's agent key. A reviewer's talk also stands beside no other open talk of that
/// reviewer about its change, among `talks` (G149b). Under `approvals` (G445) the sender is its
/// name, and no key is asked.
fn verify(repo: &Repo, trust: &Trust, talk: &Talk, me: &str, talks: &[Talk]) -> Result<(), String> {
    check_body(&talk.body).map_err(|refusal| refusal.text())?;
    check_parties(trust, &talk.body).map_err(|refusal| refusal.text())?;
    if talk.body["who"] != me || talk.body["id"] != talk.id.as_str() || talk.who != me {
        return Err(format!(
            "{} does not hold a talk to {me} with its id",
            talk.name
        ));
    }
    let git = &repo.git;
    let roots = git
        .run(&["rev-list", "--max-parents=0", &talk.tip])
        .map_err(|error| error.message())?;
    let [root] = roots.lines().collect::<Vec<_>>()[..] else {
        return Err(format!("{} has more than one root", talk.name));
    };
    let root_files = files(git, root)?;
    if !matches!(root_files.as_slice(), [file] if file.oid == talk.body_blob) {
        return Err(format!("{root} does not hold the talk's body alone"));
    }
    if let Trust::Keys(registry) = trust {
        signed_by_sender(repo, registry, talk, root, talks)?;
    }
    let time = git
        .run(&["show", "-s", "--format=%ct", root])
        .map_err(|error| error.message())?;
    if time.parse::<u64>().ok() != talk.body["sent"].as_str().and_then(unix_of) {
        return Err(format!("{root} is not committed at the talk's `sent`"));
    }
    Ok(())
}

/// Under `signing = "all"`: `root` is signed by its sender's agent key, or a reviewer's delivery
/// talk by its reviewer key, standing on its review record of the change's landing and beside no
/// other open talk of that reviewer about that change (G149, G149b).
fn signed_by_sender(
    repo: &Repo,
    registry: &Registry,
    talk: &Talk,
    root: &str,
    talks: &[Talk],
) -> Result<(), String> {
    let git = &repo.git;
    let from = talk.from_name();
    // G149: a reviewer's delivery talk is signed by its reviewer key and stands on its review
    // record of the change's landing; every other talk by the sender's agent key.
    let class = super::sender_class(registry, &talk.body).unwrap_or(KeyClass::Agent);
    let signers = registry.class_file(git, class)?;
    let enrolled = if class == KeyClass::Agent {
        registry.agent_of(from)
    } else {
        from
    };
    if signing::verify_commit(git, root, &signers)
        .map_err(|error| error.message())?
        .as_deref()
        != Some(enrolled)
    {
        return Err(format!(
            "{root} is not signed by its sender {from}'s {} key",
            class.file()
        ));
    }
    if class == KeyClass::Reviewer {
        // The reviewer's record is on its own notes ref, which this box may not hold yet. A
        // reviewer's name is never a producer's or an agent's (Q12), so this is never this
        // box's own ref.
        let Some(about) = super::home::about(repo, talk) else {
            return Err(format!(
                "{}: a reviewer's talk about another repository is read there",
                talk.name
            ));
        };
        let _ = about.fetch_refs(&[crate::evidence::notes_ref(from)]);
        super::reviewed(
            &about.git,
            registry,
            &about.trunk_tracking_ref(),
            &talk.body,
        )
        .map_err(|refusal| refusal.text())?;
        // G149b: one open talk per reviewer and change. Of two that a host without bay's hook let
        // through, the one this box already acked, or else the earlier one, stands.
        let all: Vec<&Talk> = talks.iter().collect();
        if let Some(open) = open_findings(&all, &talk.body)
            .into_iter()
            .find(|open| open.has("ack") || (open.sent(), &open.id) < (talk.sent(), &talk.id))
        {
            return Err(format!(
                "{}: reviewer {from} holds open talk {} about change {}; a reviewer holds one open talk per change, and a later finding supersedes it",
                Reason::TalkRefused.code(),
                open.id,
                talk.body["change"].as_str().unwrap_or_default()
            ));
        }
    }
    Ok(())
}

/// Closes each acked, open talk of this recipient that an acked talk of the same sender (or its
/// `decides`) supersedes.
fn close_superseded(
    repo: &Repo,
    prefix: &str,
    key: Option<&std::path::Path>,
    me: &Actor,
    outcome: &mut Outcome,
) -> Result<(), String> {
    let talks = talks_matching(&repo.git, prefix)?;
    for successor in talks.iter().filter(|talk| talk.has("ack")) {
        let Some(old) = successor.body["supersedes"].as_str() else {
            continue;
        };
        let Some(talk) = talks.iter().find(|talk| talk.id == old) else {
            continue;
        };
        if talk.has("close")
            || !talk.has("ack")
            || !talk.superseded_by_allowed(successor.from_name())
        {
            continue;
        }
        let close = json!({"schema": TALK_SCHEMA, "entry": "close", "talk": old,
            "actor": {"name": me.name, "session": me.session}, "state": "superseded",
            "by": successor.id, "at": now_rfc3339()});
        match append(repo, talk, &close, key, &me.name) {
            Ok(()) => outcome
                .closed
                .push(json!({"talk": old, "state": "superseded", "by": successor.id})),
            Err(why) => outcome.failed.push(json!({"talk": old, "why": why})),
        }
    }
    Ok(())
}

/// G52: closes each acked, open talk of this recipient that was read after its
/// `expires`, as `expired`. The read is the ack, judged by its commit time
/// ([`Talk::expired_known`]), never by this machine's clock now: a talk read in time still owes
/// its backbrief.
fn close_expired(
    repo: &Repo,
    prefix: &str,
    key: Option<&std::path::Path>,
    me: &Actor,
    outcome: &mut Outcome,
) -> Result<(), String> {
    let talks = open_talks(&repo.git, prefix, |talk| talk.has("ack"))?;
    for talk in talks.iter().filter(|talk| talk.expires().is_some()) {
        match talk.expired_known(&repo.git, &Known::new()) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(why) => {
                outcome.failed.push(json!({"talk": talk.id, "why": why}));
                continue;
            }
        }
        let close = json!({"schema": TALK_SCHEMA, "entry": "close", "talk": talk.id,
            "actor": {"name": me.name, "session": me.session}, "state": "expired",
            "at": now_rfc3339()});
        match append(repo, talk, &close, key, &me.name) {
            Ok(()) => outcome.closed.push(
                json!({"talk": talk.id, "state": "expired", "expires": talk.body["expires"]}),
            ),
            Err(why) => outcome.failed.push(json!({"talk": talk.id, "why": why})),
        }
    }
    Ok(())
}

/// G1316: closes each acked, open talk of this recipient that owes no reply, as [`super::READ`],
/// beside its ack and in the same push.
fn close_read(
    repo: &Repo,
    prefix: &str,
    key: Option<&std::path::Path>,
    me: &Actor,
    outcome: &mut Outcome,
) -> Result<(), String> {
    let talks = open_talks(&repo.git, prefix, |talk| talk.has("ack"))?;
    for talk in talks.iter().filter(|talk| super::owes_no_reply(&talk.body)) {
        let close = json!({"schema": TALK_SCHEMA, "entry": "close", "talk": talk.id,
            "actor": {"name": me.name, "session": me.session}, "state": super::READ,
            "at": now_rfc3339()});
        match append(repo, talk, &close, key, &me.name) {
            Ok(()) => outcome
                .closed
                .push(json!({"talk": talk.id, "state": super::READ})),
            Err(why) => outcome.failed.push(json!({"talk": talk.id, "why": why})),
        }
    }
    Ok(())
}

/// G148: closes each acked, open delivery talk of this recipient about a change that a landing on
/// trunk names (`Fixes:`, `Reverts:` or `Supersedes:`), as `answered`, naming the first such
/// landing and its relation. Only the trunk this command already fetched is read; a talk whose
/// change chain cannot be read here waits for a later accept.
fn close_answered(
    repo: &Repo,
    prefix: &str,
    key: Option<&std::path::Path>,
    me: &Actor,
    outcome: &mut Outcome,
) -> Result<(), String> {
    // G1318: the merges are in the repository the talk is about, which this command runs in.
    let about = repo.caller();
    let talks = open_talks(&repo.git, prefix, |talk| talk.has("ack"))?;
    let open: Vec<(&Talk, &str)> = talks
        .iter()
        .filter(|talk| super::home::about(repo, talk).is_some_and(|its| std::ptr::eq(its, about)))
        .filter_map(|talk| {
            talk.about_change()
                .filter(|change| is_change_id(change))
                .map(|change| (talk, change))
        })
        .collect();
    if open.is_empty() {
        return Ok(());
    }
    let Some(trunk) = trunk_of(about) else {
        return Ok(());
    };
    let mut answers: BTreeMap<&str, Option<Answer>> = BTreeMap::new();
    for (talk, change) in open {
        if !answers.contains_key(change) {
            let found = answering_landing(about, change, &trunk)?;
            answers.insert(change, found);
        }
        let Some(Some(answer)) = answers.get(change) else {
            continue;
        };
        let mut close = json!({"schema": TALK_SCHEMA, "entry": "close", "talk": talk.id,
            "actor": {"name": me.name, "session": me.session}, "state": "answered",
            "landing": answer.landing, "at": now_rfc3339()});
        close[answer.relation] = json!(answer.by);
        match append(repo, talk, &close, key, &me.name) {
            Ok(()) => {
                let mut closed = json!({"talk": talk.id, "state": "answered",
                    "landing": answer.landing});
                closed[answer.relation] = json!(answer.by);
                outcome.closed.push(closed);
            }
            Err(why) => outcome.failed.push(json!({"talk": talk.id, "why": why})),
        }
    }
    Ok(())
}

/// The tip of main, as `repo` last fetched it.
fn trunk_of(repo: &Repo) -> Option<String> {
    repo.git
        .run(&["rev-parse", "--verify", "-q", &repo.trunk_tracking_ref()])
        .ok()
}

/// Closes each acked open reliability talk to `me` as `done` once its latest
/// backbrief says `done` or `validated` and its `evidence` names a commit on trunk, naming that
/// commit in full (`evidence`). A reliability talk names a check, not a change, so no landing
/// answers it (G148), and without `expires` nothing else closed it. A delivery talk
/// closes the same way when that commit is a merge (`is_merge`): only its recipient knows the
/// delivery happened, and the change that delivered it may name it in no trailer. A talk whose
/// backbrief or evidence cannot be read here stays open.
fn close_evidenced(
    repo: &Repo,
    prefix: &str,
    key: Option<&std::path::Path>,
    me: &Actor,
    outcome: &mut Outcome,
) -> Result<(), String> {
    let about = repo.caller();
    let talks = open_talks(&repo.git, prefix, |talk| talk.has("ack"))?;
    let known = Known::new();
    let ended: Vec<(&Talk, String)> = talks
        .iter()
        .filter(|talk| {
            matches!(talk.body["kind"].as_str(), Some("reliability" | "delivery"))
                && super::home::about(repo, talk).is_some_and(|its| std::ptr::eq(its, about))
        })
        .filter_map(|talk| match talk.end_evidence(&repo.git, &known) {
            Ok(Some(evidence)) => Some((talk, evidence)),
            Ok(None) | Err(_) => None,
        })
        .collect();
    if ended.is_empty() {
        return Ok(());
    }
    let Some(trunk) = trunk_of(about) else {
        return Ok(());
    };
    for (talk, evidence) in ended {
        let Ok(Some(commit)) = evidence_on_trunk(&about.git, &evidence, &trunk) else {
            continue;
        };
        if talk.body["kind"] == "delivery" && !matches!(is_merge(about, &commit), Ok(true)) {
            continue;
        }
        let close = json!({"schema": TALK_SCHEMA, "entry": "close", "talk": talk.id,
            "actor": {"name": me.name, "session": me.session}, "state": "done",
            "evidence": commit, "at": now_rfc3339()});
        match append(repo, talk, &close, key, &me.name) {
            Ok(()) => outcome
                .closed
                .push(json!({"talk": talk.id, "state": "done", "evidence": commit})),
            Err(why) => outcome.failed.push(json!({"talk": talk.id, "why": why})),
        }
    }
    Ok(())
}

/// Whether trunk commit `commit` is a merge: its `Change-Id:` names a change and it
/// verifies as a registered runner's publication, as G148's answering merge must.
fn is_merge(repo: &Repo, commit: &str) -> Result<bool, String> {
    let read = repo
        .git
        .run(&[
            "log",
            "-1",
            "--format=%(trailers:key=Change-Id,valueonly,separator=%x2c)%x1f%(trailers:key=Registry-Id,valueonly,separator=%x2c)%x1f%cn",
            commit,
        ])
        .map_err(|error| error.message())?;
    let fields: Vec<&str> = read.trim().split('\u{1f}').map(str::trim).collect();
    let [change, registry_id, committer] = fields.as_slice() else {
        return Ok(false);
    };
    Ok(is_change_id(change)
        && crate::publish::verify_publication(&repo.git, commit, registry_id, committer))
}

/// A landing that answers a change (G148).
struct Answer {
    /// The close field: `fixed_by`, `undone_by` or `superseded_by`.
    relation: &'static str,
    /// The answering change.
    by: String,
    /// Its publication commit.
    landing: String,
}

/// The first executor-verified publication in `base_first..trunk` (first parent, oldest first)
/// whose `Fixes:`, `Reverts:` or `Supersedes:` names `change`. The walk starts at the change's
/// own `base_first`, since anything that names it landed after it did. `None` when none does, or
/// when the change's chain cannot be read here.
fn answering_landing(repo: &Repo, change: &str, trunk: &str) -> Result<Option<Answer>, String> {
    let name = change_ref(change);
    if repo.git.ref_target(&name).ok().flatten().is_none()
        && repo.fetch_refs(std::slice::from_ref(&name)).is_err()
    {
        return Ok(None);
    }
    let Ok((_, record)) = Chain::new(&repo.git).read(change) else {
        return Ok(None);
    };
    let mut shape = "--format=%H%x1f%(trailers:key=Change-Id,valueonly,separator=%x2c)%x1f%(trailers:key=Registry-Id,valueonly,separator=%x2c)%x1f%cn".to_owned();
    for (_, trailer) in ANSWERS {
        let _ = write!(
            shape,
            "%x1f%(trailers:key={trailer},valueonly,separator=%x2c)"
        );
    }
    shape.push_str("%x1e");
    let log = repo
        .git
        .run(&[
            "log",
            "--first-parent",
            "--reverse",
            &shape,
            &format!("{}..{trunk}", record.base_first),
        ])
        .map_err(|error| error.message())?;
    for entry in log.split('\u{1e}') {
        let fields: Vec<&str> = entry.trim().split('\u{1f}').map(str::trim).collect();
        let [commit, by, registry_id, committer, named @ ..] = fields.as_slice() else {
            continue;
        };
        let Some((relation, _)) = ANSWERS
            .iter()
            .zip(named)
            .find(|(_, values)| split_values(values).iter().any(|value| value == change))
            .map(|(answer, _)| *answer)
        else {
            continue;
        };
        if !is_change_id(by)
            || !crate::publish::verify_publication(&repo.git, commit, registry_id, committer)
        {
            continue;
        }
        return Ok(Some(Answer {
            relation,
            by: (*by).to_owned(),
            landing: (*commit).to_owned(),
        }));
    }
    Ok(None)
}

/// Pushes every chain under `prefix` whose local tip is not the remote's, but a talk a runner
/// compacted ([`compacted_talks`]) or one kept with the talk that passes it on. Whether all went.
fn push_moved(
    repo: &Repo,
    prefix: &str,
    remote: &BTreeMap<String, String>,
) -> Result<bool, String> {
    let listed = repo
        .git
        .run(&["for-each-ref", "--format=%(refname) %(objectname)", prefix])
        .map_err(|error| error.message())?;
    let moved: Vec<(&str, &str)> = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(name, tip)| remote.get(*name).is_none_or(|held| held != tip))
        .collect();
    let compacted = compacted_talks(repo, &moved, remote);
    let passing = super::kept::passing(repo);
    let moved: Vec<&str> = moved
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| !compacted.contains(*name) && !passing.contains(*name))
        .collect();
    if moved.is_empty() {
        return Ok(true);
    }
    let refspecs: Vec<String> = moved.iter().map(|name| format!("{name}:{name}")).collect();
    match push(repo, &refspecs) {
        Pushed::Yes => Ok(true),
        Pushed::Refused(..) => {
            // The host holds another chain (a sibling session acked first): take it.
            let force: Vec<String> = moved.iter().map(|name| format!("+{name}:{name}")).collect();
            let mut args = vec!["fetch", "-q", "--no-tags", repo.remote()];
            args.extend(force.iter().map(String::as_str));
            let _ = repo.git.run(&args);
            Ok(false)
        }
        Pushed::NotNow(_) => Ok(false),
    }
}

/// G1064 (seen 2026-12-05: talk refs a runner had compacted came back to
/// the host, about 1,300 a day): the names of `moved` (a talk here and its tip) the remote lacks
/// that the remote's shard records, among `remote`'s indexes, forgotten here after one fetch of
/// those shards. A runner compacted each, and a push put it back on a host with no bay hook to
/// refuse it, where the next compaction moved it again. While the shards cannot be read, each
/// name the remote lacks counts, so none is pushed: the next accept asks again.
fn compacted_talks(
    repo: &Repo,
    moved: &[(&str, &str)],
    remote: &BTreeMap<String, String>,
) -> std::collections::HashSet<String> {
    let lacking: Vec<(String, String)> = moved
        .iter()
        .filter(|(name, _)| {
            !remote.contains_key(*name)
                && remote.contains_key(crate::compact::index_ref(name).as_str())
        })
        .map(|(name, tip)| ((*name).to_owned(), (*tip).to_owned()))
        .collect();
    crate::compact::forget_compacted(repo, &lacking)
        .unwrap_or_else(|_| lacking.into_iter().map(|(name, _)| name).collect())
}

/// The most sent talks one accept fetches: the newest open ones.
const SENT_FETCH_MAX: usize = 64;

/// Fetches, fast-forward only and in one round trip, this actor's own talks (every ref under
/// `own`) and the talks it sent to others that hold no close here, the newest
/// [`SENT_FETCH_MAX`], so it sees their acks and answers. A chain takes no entry after its
/// close, so there is nothing more to fetch; the list stays flat however many talks the actor has
/// sent. An answered discovery talk is still fetched: a later answer may supersede its answer.
/// G1064: each sent talk is asked by a pattern of its name, which matches nothing once a runner
/// compacted the talk. A name the remote lacks fails the whole fetch, this actor's own talks with
/// it: no talk to this actor arrived while a talk it sent was compacted before its close came here.
/// The talks it sent are those it asked: one passed on for it (G1319) is fetched as its own is.
/// Whether the fetch went.
fn fetch_talks(repo: &Repo, own: &str, me: &str) -> Result<bool, String> {
    let now = crate::live::unix_now();
    let recent = |moved: u64| super::replies::recent(moved, now);
    let asked = talks_but(
        &repo.git,
        TALK_PREFIX,
        |closed| closed.asker != me || (closed.close && !recent(closed.moved)),
        |talk| {
            !talk.name.starts_with(own)
                && talk.asker() == me
                && (!talk.has("close") || recent(talk.moved(&repo.git)))
        },
    )?;
    let (closed, mut sent): (Vec<Talk>, Vec<Talk>) =
        asked.into_iter().partition(|talk| talk.has("close"));
    sent.sort_by(|a, b| (b.sent(), &b.id).cmp(&(a.sent(), &a.id)));
    let mut refspecs = vec![format!("{own}*:{own}*")];
    refspecs.extend(
        sent.iter()
            .take(SENT_FETCH_MAX)
            .map(|talk| format!("{0}*:{0}*", talk.name)),
    );
    // G1319: a talk passed on goes on as another one, which its asker learns of from the close.
    for talk in &closed {
        let Some((to, by)) = talk.passed_to(&repo.git)? else {
            continue;
        };
        let next = super::talk_ref(&to, &by);
        if repo
            .git
            .ref_target(&next)
            .map_err(|error| error.message())?
            .is_none()
        {
            refspecs.push(format!("{next}*:{next}*"));
        }
    }
    let mut args = vec!["fetch", "-q", "--no-tags", repo.remote()];
    args.extend(refspecs.iter().map(String::as_str));
    Ok(repo.git.run(&args).is_ok())
}
