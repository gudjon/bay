//! G1073 (BACKLOG 505 R5): the serve's relay pass. The origin reads the requests a machine that
//! cannot reach it wrote to the hosted remote ([`crate::relay`]), applies each one to itself as
//! one atomic push of its writes and its answer, so the origin's own hook judges and forwards
//! them as it judges any push, and sends the answer to the hosted remote once the hosted remote
//! holds what the request wrote. A request is applied once: the origin holds its answer from the
//! push that applied it, and a request whose answer it holds is never applied again.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{
    Mode, REFUSED_BACKOFF, SPLIT_PUSHES, TAIL_STATE, Update, absent, held, mark_commit, push,
    read_state, refused_whole, seconds, send, tailed,
};
use crate::git::Git;
use crate::names;
use crate::relay::client::PENDING_FOR;
use crate::relay::{Answer, KEEP_KEY, Request};
use crate::result::GIT_NETWORK_TIMEOUT;

/// G1129 (a fleet origin, 2026-12-11: the answers it kept a week stood as 2,751 refs on the hosted
/// remote, while a machine waits on its request a day, [`PENDING_FOR`], so it reads no answer older
/// than that): how long an origin keeps an answer whose request is gone, unless [`KEEP_KEY`] says:
/// the day a machine waits, and an hour.
const KEEP_S: u64 = PENDING_FOR.as_secs() + 3_600;
/// G1129: the most deletes one push sends, as [`ANSWER_BATCH`] limits answers: a pass that removes
/// a day of answers sends the hosted remote no push it takes too long to answer.
const DELETE_BATCH: usize = 64;

/// G1121 (a fleet origin, 2026-12-11 from 02:32Z: the hosted remote answered no push of 103
/// answers or more within [`GIT_NETWORK_TIMEOUT`] and refused smaller ones whole, naming only
/// their first answers, so no answer went, and each round waited out the push before its tail
/// went again): the most answers one push sends.
const ANSWER_BATCH: usize = 16;
/// G1121: the most time one pass gives its pushes of answers. The answers left go the next pass.
const ANSWER_TIME: Duration = GIT_NETWORK_TIMEOUT;

/// G1121: the time one pass has for its pushes of answers.
struct Clock {
    /// When the pass began: an answer the hosted remote refused waits from then.
    now: Instant,
    /// When the pass's pushes of answers end.
    until: Instant,
    /// The least time a push of answers is given, a sixth of the pass's: with less left, the pass
    /// sends no more.
    least: Duration,
}

impl Clock {
    /// The clock of the pass that began at `now`. A test build takes its time from
    /// `BAY_TEST_RELAY_ANSWER_S`.
    fn new(now: Instant) -> Self {
        let time = std::env::var("BAY_TEST_RELAY_ANSWER_S")
            .ok()
            .filter(|_| crate::version::TEST_HOOKS)
            .and_then(|seconds| seconds.parse().ok())
            .map_or(ANSWER_TIME, Duration::from_secs);
        Self {
            now,
            until: Instant::now() + time,
            least: time / 6,
        }
    }

    /// The time the next push of answers may take: none when too little is left.
    fn left(&self) -> Option<Duration> {
        let left = self.until.saturating_duration_since(Instant::now());
        (left >= self.least).then_some(left)
    }
}

/// G1120: the answers the hosted remote refused, each with when it may go again and how long it
/// waited last. An origin's serve keeps them from one round to the next.
#[derive(Debug, Default)]
pub(super) struct Declined(HashMap<String, (Instant, Duration)>);

impl Declined {
    /// Whether the answer `name` waits out a refusal at `now`.
    fn waits(&self, name: &str, now: Instant) -> bool {
        self.0.get(name).is_some_and(|(until, _)| *until > now)
    }

    /// Whether the hosted remote refused the answer `name` before.
    fn before(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// Notes that the hosted remote refused the answer `name` at `now`. Refused in a push of its
    /// own, it waits twice as long as it waited last, from [`REFUSED_BACKOFF`] up to
    /// [`PENDING_FOR`], the time a machine waits on its request; refused with other answers, it
    /// waits as long as it waited last, since another answer may be the one refused.
    fn refuse(&mut self, name: &str, alone: bool, now: Instant) {
        let wait = match self.0.get(name) {
            Some((_, last)) if alone => last.saturating_mul(2).min(PENDING_FOR),
            Some((_, last)) => *last,
            None => REFUSED_BACKOFF,
        };
        self.0.insert(name.to_owned(), (now + wait, wait));
    }
}

/// What one relay pass did.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Relayed {
    /// Requests the hosted remote held.
    requests: usize,
    /// Requests whose writes the origin took.
    taken: usize,
    /// Requests the origin refused, each answered with why.
    refused: usize,
    /// Requests the origin had answered before: never applied again.
    replayed: usize,
    /// Answers sent to the hosted remote.
    answered: usize,
    /// Requests removed from the hosted remote: answered, or no request of the relay.
    deleted: usize,
    /// Answers removed past [`KEEP_KEY`] once their request was gone.
    expired: usize,
    /// G1120: answers the hosted remote refused.
    declined: usize,
    /// G1120: answers that wait out an earlier refusal.
    waiting: usize,
    /// G1120: pushes of answers made by halving a push the hosted remote refused whole.
    split: usize,
    /// G1121: answers the pass had no time left to send: they go the next pass.
    unsent: usize,
}

impl Relayed {
    pub(super) fn quiet(self) -> bool {
        self.requests + self.answered + self.deleted + self.expired + self.declined == 0
    }

    pub(super) fn detail(self) -> Value {
        json!({
            "requests": self.requests,
            "taken": self.taken,
            "refused": self.refused,
            "replayed": self.replayed,
            "answered": self.answered,
            "deleted": self.deleted,
            "expired": self.expired,
            "declined": self.declined,
            "waiting": self.waiting,
            "split": self.split,
            "unsent": self.unsent,
        })
    }
}

/// Reads the requests and answers the hosted remote at `url` holds into the origin at `dir`,
/// then applies each request the origin has not answered. A request that fails for a reason of
/// its own is said on stderr and leaves the others to go.
///
/// # Errors
///
/// The hosted remote could not be read, or the origin's refs could not.
pub(super) fn apply(git: &Git, dir: &Path, url: &str) -> Result<Relayed, String> {
    fetch(git, url)?;
    let requests = held(git, &[names::RELAY])?;
    let answers = held(git, &[names::RELAY_DONE])?;
    let mut relayed = Relayed {
        requests: requests.len(),
        ..Relayed::default()
    };
    let mut malformed = Vec::new();
    // G1192: each machine that wrote a request there, for `trunk` mode's record.
    let mut machines = Vec::new();
    for (name, value) in &requests {
        let answer = answer_name(name);
        let message = match crate::relay::request_of(&answer) {
            Some((_, id)) if id == value.as_str() => commit_message(git, id)?,
            _ => None,
        };
        let Some(message) = message else {
            malformed.push(Update {
                name: name.clone(),
                old: value.clone(),
                new: String::new(),
            });
            continue;
        };
        if answers.contains_key(&answer) {
            relayed.replayed += 1;
            continue;
        }
        machines.extend(machine_of(name).map(super::trunk::relayed));
        match apply_one(git, dir, &answer, value, &message, machine_of(name)) {
            Ok(true) => relayed.taken += 1,
            Ok(false) => relayed.refused += 1,
            Err(why) => crate::stderr_line!("bay origin: the relay did not apply {name}: {why}"),
        }
    }
    if let Err(why) = super::trunk::note(dir, machines) {
        crate::stderr_line!("bay origin: {why}");
    }
    // A name that is no request, or a request that is no commit, can be given no answer.
    if !malformed.is_empty() {
        match push(git, url, &malformed, false, GIT_NETWORK_TIMEOUT) {
            Ok(pushed) => relayed.deleted += pushed.taken.len(),
            Err(why) => {
                crate::stderr_line!(
                    "bay origin: the relay kept no request it cannot answer: {why}"
                );
            }
        }
    }
    Ok(relayed)
}

/// Applies the request `id` with `message` to the origin at `dir`: its writes and the answer
/// `answer` that it took them, all or none. `true` when the origin took them; `false` when it
/// refused them, and then the answer says why.
///
/// # Errors
///
/// Git could not write the answer, the origin took neither the writes nor the refusal, or the
/// push of the writes failed without a refusal (the origin's disk, its time): then no answer is
/// given, and the next pass applies the request again.
fn apply_one(
    git: &Git,
    dir: &Path,
    answer: &str,
    id: &str,
    message: &str,
    machine: Option<&str>,
) -> Result<bool, String> {
    let origin = dir.to_string_lossy();
    let request = match Request::read(message) {
        Ok(request) => request,
        Err(why) => {
            let refusal = Answer {
                said: vec![why],
                ..Answer::default()
            };
            return give(git, &origin, answer, id, &refusal).map(|()| false);
        }
    };
    let taken = Answer {
        taken: true,
        ..Answer::default()
    };
    let mark = mark_commit(git, &[id], &taken.message())?;
    let mut args: Vec<String> = vec![
        "push".to_owned(),
        "--porcelain".to_owned(),
        "--atomic".to_owned(),
    ];
    let mut specs = Vec::with_capacity(request.writes.len() + 1);
    let own = machine.map(crate::live::live_ref);
    // Each write goes as the machine pushed it: under its lease, else forced or a fast-forward.
    for write in &request.writes {
        let mut lease = write.old.clone();
        // G1171: the origin keeps each live ref to itself, so the machine's lease on its own
        // live ref is the hosted remote's value, never the origin's: it goes under the origin's
        // value now, when it summarises a later time than that value does.
        if own.as_deref() == Some(write.name.as_str()) && !absent(&write.new) {
            let Some(old) = own_lease(git, &write.name, &write.new)? else {
                let refusal = Answer {
                    said: vec![format!("{}: the origin holds a summary as new", write.name)],
                    ..Answer::default()
                };
                return give(git, &origin, answer, id, &refusal).map(|()| false);
            };
            lease = Some(old);
        }
        if let Some(old) = &lease {
            let expect = if absent(old) { "" } else { old };
            args.push(format!("--force-with-lease={}:{expect}", write.name));
        }
        specs.push(if absent(&write.new) {
            format!(":{}", write.name)
        } else if write.force && lease.is_none() {
            format!("+{}:{}", write.new, write.name)
        } else {
            format!("{}:{}", write.new, write.name)
        });
    }
    args.push(format!("--force-with-lease={answer}:"));
    args.push(origin.to_string());
    args.extend(specs);
    args.push(format!("{mark}:{answer}"));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let pushed = send(git, &args, GIT_NETWORK_TIMEOUT)?;
    if pushed.rejected.is_empty() {
        return Ok(true);
    }
    let refusal = Answer {
        taken: false,
        rejected: pushed
            .rejected
            .into_iter()
            .filter(|(name, _)| name != answer)
            .collect(),
        said: pushed.said,
    };
    give(git, &origin, answer, id, &refusal).map(|()| false)
}

/// Writes `refusal` to the origin at `origin` as the answer `answer` to the request `id`,
/// unless an answer stands there already.
fn give(git: &Git, origin: &str, answer: &str, id: &str, refusal: &Answer) -> Result<(), String> {
    let update = Update {
        name: answer.to_owned(),
        old: String::new(),
        new: mark_commit(git, &[id], &refusal.message())?,
    };
    let pushed = push(git, origin, &[update], false, GIT_NETWORK_TIMEOUT)?;
    // A create of a name the origin holds is refused as stale: an answer stands.
    if pushed
        .rejected
        .iter()
        .all(|(_, why)| why.contains("stale info"))
    {
        return Ok(());
    }
    Err(format!(
        "the origin did not take the answer {answer}: {}",
        pushed.refusals()
    ))
}

/// Sends the hosted remote at `url` each answer the origin at `dir` holds that it lacks, once
/// it holds what the request wrote; then removes from it each request it holds the answer of,
/// and from both each answer older than [`KEEP_KEY`] whose request is gone. `mode` is the
/// origin's mode and `trunk` its trunk.
///
/// # Errors
///
/// The origin's refs could not be read, or the hosted remote did not answer.
pub(super) fn answer(
    git: &Git,
    dir: &Path,
    url: &str,
    mode: Mode,
    trunk: &str,
    declined: &mut Declined,
    relayed: &mut Relayed,
) -> Result<(), String> {
    let answers = dated(git)?;
    let mut hosted: BTreeMap<String, String> = held(git, &[names::RELAY_SEEN])?
        .into_iter()
        .filter_map(|(name, value)| {
            let rest = name.strip_prefix(names::RELAY_SEEN)?;
            Some((format!("{}{rest}", names::RELAY_DONE), value))
        })
        .collect();
    let state = read_state(&dir.join(TAIL_STATE));
    let now = Instant::now();
    let mut fresh = Vec::new();
    let mut again = Vec::new();
    for (name, (value, _)) in &answers {
        if hosted.get(name) == Some(value) {
            continue;
        }
        if declined.waits(name, now) {
            relayed.waiting += 1;
            continue;
        }
        if ready(git, value, mode, trunk, state.as_ref())? {
            let send = Update {
                name: name.clone(),
                old: hosted.get(name).cloned().unwrap_or_default(),
                new: value.clone(),
            };
            if declined.before(name) {
                again.push(send);
            } else {
                fresh.push(send);
            }
        }
    }
    // G1121: fresh answers go in pushes of at most ANSWER_BATCH, so the hosted remote answers each
    // in time; an answer it refused before goes in a push of its own, so it keeps back no other.
    let batches: Vec<&[Update]> = fresh.chunks(ANSWER_BATCH).chain(again.chunks(1)).collect();
    send_answers(
        git,
        url,
        batches,
        &Clock::new(now),
        &mut hosted,
        declined,
        relayed,
    );
    declined.0.retain(|name, _| {
        answers
            .get(name)
            .is_some_and(|(value, _)| hosted.get(name) != Some(value))
    });
    let requests = held(git, &[names::RELAY])?;
    let mut deletes: Vec<Update> = requests
        .iter()
        .filter(|(name, _)| hosted.contains_key(&answer_name(name)))
        .map(|(name, value)| Update {
            name: name.clone(),
            old: value.clone(),
            new: String::new(),
        })
        .collect();
    let keep = seconds(git, KEEP_KEY, KEEP_S).as_secs();
    let now = super::unix_now();
    let expiring: Vec<(&String, &String)> = answers
        .iter()
        .filter(|(name, (_, at))| {
            at.saturating_add(keep) < now && !requests.contains_key(&request_name(name))
        })
        .map(|(name, (value, _))| (name, value))
        .collect();
    deletes.extend(expiring.iter().filter_map(|(name, _)| {
        hosted.get(*name).map(|value| Update {
            name: (*name).clone(),
            old: value.clone(),
            new: String::new(),
        })
    }));
    let mut taken = Vec::new();
    for batch in deletes.chunks(DELETE_BATCH) {
        let pushed = push(git, url, batch, false, GIT_NETWORK_TIMEOUT)?;
        relayed.deleted += pushed
            .taken
            .iter()
            .filter(|name| name.starts_with(names::RELAY))
            .count();
        taken.extend(pushed.taken);
    }
    // An answer leaves the origin only once the hosted remote holds it no longer.
    for (name, value) in expiring {
        if hosted.contains_key(name) && !taken.contains(name) {
            continue;
        }
        git.run(&["update-ref", "-d", name, value])
            .map_err(|error| error.message())?;
        relayed.expired += 1;
    }
    Ok(())
}

/// G1120 (a fleet origin, 2026-12-11 from 00:15Z: the hosted remote refused whole each push of
/// the ready answers, so it took none, and each machine that wrote through the relay read
/// UNKNOWN though the origin took its writes): sends each of `batches` to the hosted remote at
/// `url`, in order, while `clock` leaves time; the answers left go the next pass. A push it
/// refuses whole goes again in halves while the pass has pushes left, as the tail's does (G1115).
/// Each answer it takes goes into `hosted`; each it refuses, but for a ref that moved there, into
/// `declined`. G1121: a push it does not answer in time ends the pass's pushes, and each of its
/// answers waits as one it refused.
fn send_answers(
    git: &Git,
    url: &str,
    mut batches: Vec<&[Update]>,
    clock: &Clock,
    hosted: &mut BTreeMap<String, String>,
    declined: &mut Declined,
    relayed: &mut Relayed,
) {
    // The first batch is at the end, so it pops first.
    batches.reverse();
    while let Some(batch) = batches.pop() {
        let Some(within) = clock.left() else {
            relayed.unsent += batch.len() + batches.iter().copied().flatten().count();
            return;
        };
        let pushed = match push(git, url, batch, false, within) {
            Ok(pushed) => pushed,
            Err(why) => {
                crate::stderr_line!(
                    "bay origin: the hosted remote did not answer a push of {} answers: {why}",
                    batch.len()
                );
                for send in batch {
                    declined.refuse(&send.name, batch.len() == 1, clock.now);
                }
                relayed.declined += batch.len();
                relayed.unsent += batches.iter().copied().flatten().count();
                return;
            }
        };
        if batch.len() > 1 && relayed.split + 2 <= SPLIT_PUSHES && refused_whole(batch, &pushed) {
            let (first, second) = batch.split_at(batch.len() / 2);
            batches.extend([second, first]);
            relayed.split += 2;
            continue;
        }
        for send in batch
            .iter()
            .filter(|send| pushed.taken.contains(&send.name))
        {
            hosted.insert(send.name.clone(), send.new.clone());
            relayed.answered += 1;
        }
        for (name, why) in &pushed.rejected {
            if !crate::git::ref_moved(why) {
                declined.refuse(name, batch.len() == 1, clock.now);
                relayed.declined += 1;
            }
        }
        if !pushed.rejected.is_empty() {
            crate::stderr_line!(
                "bay origin: the hosted remote did not take every answer: {}",
                pushed.refusals()
            );
        }
    }
}

/// Whether the answer `answer` may go to the hosted remote: a refusal goes at once, as does any
/// answer of an origin in `through` mode, whose hook sent the writes before it took them; a
/// taken answer of an origin that tails goes once the tail state `state` says the hosted
/// remote holds the origin's value of each ref the request wrote that the tail sends.
fn ready(
    git: &Git,
    answer: &str,
    mode: Mode,
    trunk: &str,
    state: Option<&BTreeMap<String, String>>,
) -> Result<bool, String> {
    if mode == Mode::Through {
        return Ok(true);
    }
    let taken = commit_message(git, answer)?
        .and_then(|message| Answer::read(&message).ok())
        .is_some_and(|read| read.taken);
    let request = commit_message(git, &format!("{answer}^1"))?
        .and_then(|message| Request::read(&message).ok());
    let Some(request) = request.filter(|_| taken) else {
        return Ok(true);
    };
    let Some(state) = state else {
        return Ok(false);
    };
    let sent: Vec<&str> = request
        .writes
        .iter()
        .map(|write| write.name.as_str())
        // G1192: in `trunk` mode the hosted remote keeps none of bay's records, so only the trunk
        // waits for the tail.
        .filter(|name| (mode != Mode::Trunk && tailed(name)) || (mode.mirrors() && *name == trunk))
        .collect();
    if sent.is_empty() {
        return Ok(true);
    }
    let origin = held(git, &sent)?;
    Ok(sent
        .iter()
        .all(|name| state.get(*name) == origin.get(*name)))
}

/// Reads the hosted remote's requests into [`names::RELAY`] and its answers into
/// [`names::RELAY_SEEN`], each a copy of what it holds now.
fn fetch(git: &Git, url: &str) -> Result<(), String> {
    let requests = format!("+{0}*:{0}*", names::RELAY);
    let answers = format!("+{}*:{}*", names::RELAY_DONE, names::RELAY_SEEN);
    let (code, out, err) = git
        .run_status_for(
            &[
                "fetch",
                "--prune",
                "--no-tags",
                "--quiet",
                url,
                &requests,
                &answers,
            ],
            GIT_NETWORK_TIMEOUT,
        )
        .map_err(|error| error.message())?;
    if code != 0 {
        return Err(format!(
            "the relay could not read the hosted remote: {}",
            if err.is_empty() { out } else { err }
        ));
    }
    Ok(())
}

/// The answers the origin holds, by name: each one's value and the second it was written.
fn dated(git: &Git) -> Result<BTreeMap<String, (String, u64)>, String> {
    let out = git
        .run(&[
            "for-each-ref",
            "--format=%(objectname) %(committerdate:unix) %(refname)",
            names::RELAY_DONE,
        ])
        .map_err(|error| error.message())?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut words = line.splitn(3, ' ');
            let value = words.next()?.to_owned();
            let at = words.next()?.parse::<u64>().unwrap_or(0);
            Some((words.next()?.to_owned(), (value, at)))
        })
        .collect())
}

/// The message of the commit `what` names; `None` when it names no commit.
fn commit_message(git: &Git, what: &str) -> Result<Option<String>, String> {
    match git.run_status(&["cat-file", "commit", what]) {
        Ok((0, out, _)) => Ok(Some(
            out.split_once("\n\n")
                .map_or("", |(_, message)| message)
                .to_owned(),
        )),
        Ok(_) => Ok(None),
        Err(error) => Err(error.message()),
    }
}

/// G1171: the machine that wrote the request `name`, `refs/bay-relay/<machine>/<id>`.
fn machine_of(name: &str) -> Option<&str> {
    let (machine, _) = name.strip_prefix(names::RELAY)?.rsplit_once('/')?;
    (!machine.is_empty()).then_some(machine)
}

/// G1171: the lease a write of the live ref `name` to `new` goes under at the origin `git`:
/// the origin's value now, empty when it holds none; `None` when that value's summary is as
/// new as `new`'s or newer, so a request applied late never takes a summary back.
fn own_lease(git: &Git, name: &str, new: &str) -> Result<Option<String>, String> {
    let Some(old) = held(git, &[name])?.remove(name) else {
        return Ok(Some(String::new()));
    };
    let at =
        |commit: &str| -> Result<Option<u64>, String> {
            Ok(crate::live::summary_at(git, commit)?
                .and_then(|summary| crate::live::unix_at(&summary)))
        };
    Ok((at(new)? > at(&old)?).then_some(old))
}

/// The answer to the request `name`.
fn answer_name(name: &str) -> String {
    let rest = name.strip_prefix(names::RELAY).unwrap_or(name);
    format!("{}{rest}", names::RELAY_DONE)
}

/// The request the answer `name` answers.
fn request_name(name: &str) -> String {
    let rest = name.strip_prefix(names::RELAY_DONE).unwrap_or(name);
    format!("{}{rest}", names::RELAY)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Declined, PENDING_FOR, REFUSED_BACKOFF, answer_name, request_name};

    #[test]
    fn an_answer_refused_alone_waits_twice_as_long_each_time_up_to_a_day() {
        let mut declined = Declined::default();
        let now = Instant::now();
        let name = "refs/bay-relay-done/laptop-a/0123abcd";
        assert!(!declined.before(name));
        declined.refuse(name, true, now);
        assert!(declined.before(name));
        assert!(declined.waits(name, now));
        assert!(!declined.waits(name, now + REFUSED_BACKOFF));
        declined.refuse(name, true, now);
        assert!(declined.waits(name, now + REFUSED_BACKOFF));
        assert!(!declined.waits(name, now + REFUSED_BACKOFF * 2));
        // Refused with other answers, it waits as long as it waited last.
        declined.refuse(name, false, now);
        assert!(!declined.waits(name, now + REFUSED_BACKOFF * 2));
        for _ in 0..12 {
            declined.refuse(name, true, now);
        }
        let last = now + PENDING_FOR.saturating_sub(Duration::from_secs(1));
        assert!(declined.waits(name, last));
        assert!(!declined.waits(name, now + PENDING_FOR));
    }

    #[test]
    fn a_request_and_its_answer_name_each_other() {
        let request = "refs/bay-relay/laptop-a/0123abcd";
        let answer = "refs/bay-relay-done/laptop-a/0123abcd";
        assert_eq!(answer_name(request), answer);
        assert_eq!(request_name(answer), request);
    }
}
