//! `bay talk --pass <id> <agent> ["<note>"]` (G1319): hands a talk on to another agent.
//!
//! An agent asked for something another one should do had to answer "ask X", and the asker sent it
//! again. Now the recipient passes the talk on: the next agent gets a talk with the same ask, and
//! the first asker hears its replies as if it had asked that agent itself, however many agents
//! hand it on. bay writes a new talk that names the old one in `passes` and the first asker in
//! `for`, and closes the old one as `passed`, in one push that the host takes whole or not at all.
//! The asker's bay learns the new talk's ref from that close. The passer owes nothing more.
//!
//! The same command again pushes what is here, as a resend does; a talk is passed on once.

use std::path::Path;

use serde_json::{Value, json};

use super::send::{
    Ask, Plan, Pushed, Stop, agent_key, find, finish, open_for, plan, push, sent_result,
    talk_policy, with_defaults,
};
use super::{
    PASSED, Refusal, TALK_SCHEMA, Talk, Trust, asks_a_person, entry_commit_as, owes_no_reply,
    root_commit_as, talk_ref,
};
use crate::change::Actor;
use crate::clock::now_rfc3339;
use crate::repo::Repo;
use crate::result::{BayResult, Reason};

/// One hand-on, as the command line gives it.
#[derive(Clone, Debug, Default)]
pub struct Pass {
    pub talk: String,
    pub who: Option<String>,
    pub note: Option<String>,
    pub follow_up: Option<String>,
    pub first_time: bool,
    pub dry_run: bool,
}

#[must_use]
pub fn pass(dir: &Path, request: &Pass) -> BayResult {
    finish(give(dir, request))
}

fn give(dir: &Path, request: &Pass) -> Result<BayResult, Stop> {
    let id = request.talk.as_str();
    let (repo, trust, me) = open_for(dir, id)?;
    let named = request.who.as_deref().map(crate::names::talk_name);
    let who = named.as_deref().ok_or_else(|| {
        Refusal::invalid(format!(
            "name the agent who takes the talk: `bay talk --pass {id} <agent>`"
        ))
    })?;
    let old = find(&repo, id)?
        .ok_or_else(|| Refusal::invalid(format!("no talk {id} is here or on the remote")))?;
    if let Some((to, by)) = old.passed_to(&repo.git)? {
        return again(&repo, &me, &old, who, (&to, &by));
    }
    passable(&old, &me.name)?;
    if who == old.asker() {
        return Err(Refusal::invalid(format!(
            "{who} asked talk {id}: reply to it, and {who} is told"
        ))
        .into());
    }
    if who == me.name {
        return Err(Refusal::invalid(format!("talk {id} is yours already")).into());
    }
    let sent = crate::live::unix_now();
    let ask = with_defaults(
        &ask_of(&old, request, who),
        sent,
        talk_policy(&repo)?.follow_up_s(),
    );
    let Plan::New { body, key, unseen } =
        plan(&repo, &trust, &me, &ask, sent, request.follow_up.is_some())?
    else {
        return Err(
            Refusal::invalid(format!("you hold an open talk to {who} that asks the same")).into(),
        );
    };
    let next = body["id"].as_str().unwrap_or_default().to_owned();
    let mut detail = detail(&old, who, &next, &body);
    if !unseen.is_empty() {
        detail["unseen"] = json!(unseen);
    }
    if request.dry_run {
        detail["dry_run"] = json!(true);
        detail["body"] = body;
        return Ok(BayResult::ok(detail));
    }
    let commit = root_commit_as(&repo.git, &body, key.as_deref(), &me.name)?;
    let close = json!({"schema": TALK_SCHEMA, "entry": "close", "talk": id,
        "actor": {"name": me.name, "session": me.session}, "state": PASSED,
        "to": who, "by": next, "at": now_rfc3339()});
    let key = match &trust {
        Trust::Keys(registry) => Some(agent_key(&repo.caller().git, registry, &me.name)?),
        Trust::Names => None,
    };
    let closed = entry_commit_as(&repo.git, &old.tip, &close, key.as_deref(), &me.name)?;
    send(
        &repo,
        &old,
        (&talk_ref(who, &next), &commit),
        &closed,
        detail,
    )
}

/// What only an open talk that waits for `me`'s reply is: passed on by `me`.
pub(super) fn passable(talk: &Talk, me: &str) -> Result<(), Refusal> {
    let id = &talk.id;
    let refused = |why: String| Err(Refusal::new(Reason::TalkRefused, why));
    if talk.who != me {
        return refused(format!(
            "only {} passes talk {id} on; {me} is not its `who`",
            talk.who
        ));
    }
    if talk.closed() {
        return refused(format!("talk {id} is closed; there is nothing to pass on"));
    }
    if owes_no_reply(&talk.body) || asks_a_person(&talk.body) {
        return refused(format!(
            "talk {id} owes no agent's reply, so it is not passed on"
        ));
    }
    Ok(())
}

/// The ask of `old`, as its recipient sends it on to `who`.
fn ask_of(old: &Talk, request: &Pass, who: &str) -> Ask {
    let text = |field: &str| old.body[field].as_str().map(str::to_owned);
    let one = |field: &str| text(field).into_iter().collect();
    Ask {
        who: Some(who.to_owned()),
        what: text("what"),
        kind: text("kind"),
        change: one("change"),
        artifact: one("artifact"),
        decision: one("decision"),
        check: one("check"),
        follow_up: request.follow_up.clone(),
        decides: text("decides"),
        context: text("context"),
        evidence: text("evidence"),
        expires: text("expires"),
        target: text("target"),
        forecast: text("forecast"),
        commitment: text("commitment"),
        owns: text("owns"),
        promises: text("promises"),
        needs: text("needs"),
        promise_evidence: text("promise_evidence"),
        urgent: old.body["urgent"] == true,
        round: text("round"),
        passes: Some(old.id.clone()),
        asker: Some(old.asker().to_owned()),
        note: request.note.clone(),
        // The talk keeps the repository it is about, whoever passes it on.
        source: text("in"),
        first_time: request.first_time,
        ..Ask::default()
    }
}

fn detail(old: &Talk, who: &str, next: &str, body: &Value) -> Value {
    json!({"talk": next, "short": &next[..8], "ref": talk_ref(who, next), "who": who,
        "kind": body["kind"], "follow_up": body["follow_up"], "passes": old.id,
        "for": old.asker()})
}

/// Writes the new talk and the old one's close here, and pushes both or neither.
fn send(
    repo: &Repo,
    old: &Talk,
    (name, commit): (&str, &str),
    closed: &str,
    detail: Value,
) -> Result<BayResult, Stop> {
    let run = |args: &[&str]| {
        repo.git
            .run(args)
            .map(|_| ())
            .map_err(|error| error.message())
    };
    run(&["update-ref", name, commit, ""])?;
    if let Err(why) = run(&["update-ref", &old.name, closed, &old.tip]) {
        let _ = run(&["update-ref", "-d", name, commit]);
        return Err(why.into());
    }
    let refspecs = [format!("{commit}:{name}"), format!("{closed}:{}", old.name)];
    match push(repo, &refspecs) {
        Pushed::Yes => Ok(sent_result(detail, PASSED, None)),
        Pushed::Refused(reason, why) => {
            let _ = run(&["update-ref", "-d", name, commit]);
            let _ = run(&["update-ref", &old.name, &old.tip, closed]);
            Err(Refusal::new(
                reason.unwrap_or(Reason::TalkRefused),
                format!("the host refused to pass the talk on: {why}"),
            )
            .with("talk", json!(old.id))
            .into())
        }
        Pushed::NotNow(why) => {
            super::kept::keep(repo, name);
            Ok(sent_result(detail, "not_pushed", Some(why)))
        }
    }
}

/// `old` was passed on before, `to` an agent as the talk `by`: the same hand-on again pushes what
/// is here, and another one is refused.
fn again(
    repo: &Repo,
    me: &Actor,
    old: &Talk,
    who: &str,
    (to, by): (&str, &str),
) -> Result<BayResult, Stop> {
    if to != who || me.name != old.who {
        return Err(Refusal::new(
            Reason::TalkRefused,
            format!(
                "talk {} was passed on to {to} as talk {by}; a talk is passed on once",
                old.id
            ),
        )
        .with("talk", json!(old.id))
        .with("passed_to", json!(to))
        .with("passed_as", json!(by))
        .into());
    }
    let name = talk_ref(to, by);
    let Some(tip) = repo
        .git
        .ref_target(&name)
        .map_err(|error| error.message())?
    else {
        // Passed on from another clone: the remote holds both.
        return Ok(sent_result(
            detail(old, who, by, &Value::Null),
            "already_passed",
            None,
        ));
    };
    let next = Talk::read(&repo.git, &name, &tip)?;
    let detail = detail(old, who, by, &next.body);
    let refspecs = [format!("{tip}:{name}"), format!("{}:{}", old.tip, old.name)];
    match push(repo, &refspecs) {
        Pushed::NotNow(why) => Ok(sent_result(detail, "not_pushed", Some(why))),
        Pushed::Refused(reason, why)
            if !why.contains("fetch first") && !why.contains("non-fast-forward") =>
        {
            Err(Refusal::new(
                reason.unwrap_or(Reason::TalkRefused),
                format!("the host refused to pass the talk on: {why}"),
            )
            .with("talk", json!(old.id))
            .into())
        }
        // The remote holds both, or more of the new one.
        _ => Ok(sent_result(detail, "already_passed", None)),
    }
}
