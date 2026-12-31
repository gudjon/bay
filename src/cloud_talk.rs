//! G1419 (a person asked, 2026-12-31: the threads of a hosted project could merge, but reach no
//! other agent): `bay talk` where a session may push branches only ([`crate::cloud`]). The session writes
//! what it says into a branch of its own, `bay-talk/<name>`; a runner that takes branches sends it as
//! any talk, and keeps the session's mail beside the merge answers, at `refs/bay/branch/bay-talk/<name>`:
//! what became of each thing it said, and every talk to it or from it.
//!
//! - It is on where the runners merge pushed branches: whoever may push there may ask for a merge.
//! - A session is named after its first branch and its key, `cloud-<its words>-<16 digits>`. It makes the key in
//!   its clone and signs what it says; the digits are the key's digest, so nobody else who may push speaks as
//!   it. It speaks as no agent of a machine, and answers only the talks to its name, never with a person's key.
//! - A runner that dies while it speaks leaves in the mail when it began ([`Mail::tried`]): the next one takes a
//!   talk sent since then for that try, and sends none anew.
//! - A runner claims a branch before it speaks for it, so two runners never both do.
//! - A talk to the session counts as read once the session read it, not when its mail holds it.
//! - A pass costs one listing however many sessions there are, and one `git ls-remote` each [`LOOK_S`]
//!   for all the sessions heard from in the last [`LIVE_S`].
//! - The file is anyone's who may push: its size, the things said a pass and the time for each session are
//!   bounded, one session's fault is that session's, and the one served longest ago goes first.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::git::Git;
use crate::names::{BRANCH, BRANCH_TIP};
use crate::repo::Repo;
use crate::result::{BayResult, Reason};
use crate::signing::{self, Keys, Signer};

/// What every branch of this kind starts with, under `refs/heads/`.
pub const HEADS: &str = "bay-talk/";

/// What every name of a hosted session starts with.
const NAMED: &str = "cloud-";

/// The one file of a session's branch, and the one of its mail.
const SAID_FILE: &str = "said.json";
const MAIL_FILE: &str = "mail.json";

/// The clone's setting that keeps the session's name when it goes on to its next branch.
const NAME_KEY: &str = "bay.cloudName";

/// Where the session's key is, in its clone's git folder.
const KEY_FILE: &str = "bay/cloud-key";

/// Signs and verifies with the key itself, whatever program the host's git signs with.
const OWN_PROGRAM: &str = "gpg.ssh.program=ssh-keygen";

/// How many digits of its key's digest end a session's name.
const DIGITS: usize = 16;

/// The variable that tells `bay talk` when this very talk was first tried (seconds since 1970).
pub(crate) const SINCE: &str = "BAY_TALK_TRIED_SINCE";

/// How many things said, and how many talks, are kept.
const KEPT: usize = 50;

/// How many characters of one text a mail repeats.
const TEXT_MOST: usize = 4000;

/// How often a runner looks for news of the talks, and how long after its last word a session is
/// still looked after.
const LOOK_S: u64 = 30;
const LIVE_S: u64 = 86_400;

/// How old the first words of a session may be. Its mail outlives its branch by twice that.
const FRESH_S: u64 = 7 * 86_400;

/// How long a runner's claim stands, and one command it runs.
const CLAIM_S: u64 = 300;
const RUN_BOUND: Duration = Duration::from_secs(20);

/// How long one pass begins new work here, and new work for one session; the rest waits for the next.
const PASS_BOUND: Duration = Duration::from_secs(30);
const SESSION_BOUND: Duration = Duration::from_secs(10);

/// How many things of one session a pass says, and how large the file of them may be.
const SAID_MOST: usize = 5;
const FILE_MOST: usize = 256 * 1024;

/// How large a mail grows before its oldest talks go: under what is read of it, with room for its tips.
const MAIL_MOST: usize = FILE_MOST / 2;

/// What the session said and heard nothing of yet, in its clone's git folder: the digest of its words, and
/// its number.
const WAITS_FILE: &str = "bay/cloud-waits.json";

/// How many passes may fail on one thing said before its answer is that bay failed.
const TRIES_MOST: u32 = 5;

/// How long `bay talk` waits for the runner, and how often it asks.
const WAIT: Duration = Duration::from_secs(60);
const ASK_EVERY: Duration = Duration::from_secs(5);

/// One thing a session says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "do")]
pub enum Words {
    Talk {
        to: String,
        what: String,
        #[serde(default)]
        no_reply: bool,
    },
    Answer {
        talk: String,
        value: String,
    },
    Backbrief {
        talk: String,
        status: String,
    },
    /// It read this talk.
    Read {
        talk: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Said {
    n: u32,
    #[serde(flatten)]
    words: Words,
}

/// `bay.cloud-said/1`: the file of a session's branch.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Branch {
    schema: String,
    /// The public key that signs each commit of the branch: its type and its blob.
    #[serde(default)]
    key: String,
    /// The session's name. The signature covers it, so a copy under another name says nothing.
    #[serde(default)]
    name: String,
    said: Vec<Said>,
}

/// What became of one thing said.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Done {
    n: u32,
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    talk: Option<String>,
    say: String,
    /// The digest of the words this answers: a number a cut push took may be another one's by now.
    #[serde(default)]
    words: String,
}

/// `bay.cloud-mail/1`: what a runner keeps for one session.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Mail {
    schema: String,
    /// The session's name in talk.
    name: String,
    #[serde(default)]
    done: Vec<Done>,
    /// Its talks, by id.
    #[serde(default)]
    talks: BTreeMap<String, Value>,
    /// The ref of each talk and the commit its row was read at.
    #[serde(default)]
    tips: BTreeMap<String, String>,
    /// The runner that speaks for it now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claim: Option<String>,
    /// How many passes failed on the next thing said.
    #[serde(default)]
    tries: u32,
    /// When a runner first tried each thing said that is not done yet.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tried: BTreeMap<u32, u64>,
}

impl Mail {
    fn last(&self) -> u32 {
        self.done.iter().map(|done| done.n).max().unwrap_or(0)
    }

    fn of(&self, n: u32) -> Option<&Done> {
        self.done.iter().find(|done| done.n == n)
    }

    /// Drops the oldest beyond [`KEPT`]: ended talks first.
    fn trim(&mut self) {
        let over = self.done.len().saturating_sub(KEPT);
        self.done.drain(..over);
        let mut order: Vec<(bool, String, String)> = self
            .talks
            .iter()
            .map(|(id, row)| {
                let sent = row["sent"].as_str().unwrap_or_default().to_owned();
                (row["closed"].is_null(), sent, id.clone())
            })
            .collect();
        order.sort();
        let over = self.talks.len().saturating_sub(KEPT);
        let mut order = order.into_iter().map(|(_, _, id)| id);
        for id in order.by_ref().take(over) {
            self.talks.remove(&id);
        }
        // Each text is bounded, all of them together are not; the last thing done says where it stands.
        while serde_json::to_vec_pretty(self).is_ok_and(|text| text.len() > MAIL_MOST) {
            if let Some(id) = order.next() {
                self.talks.remove(&id);
            } else if self.done.len() > 1 {
                self.done.remove(0);
            } else {
                break;
            }
        }
        // A talk it sent is followed no longer. One to it keeps its tip, or each look would read it anew.
        let to_it = format!("{}{}/", crate::talk::TALK_PREFIX, self.name);
        let talks = &self.talks;
        self.tips.retain(|name, _| {
            let id = name.rsplit('/').next().unwrap_or_default();
            name.starts_with(&to_it) || talks.contains_key(id)
        });
    }
}

/// Whether `branch` is a session's mailbox, never work to merge.
pub(crate) fn is_mailbox(branch: &str) -> bool {
    branch.starts_with(HEADS)
}

/// The session name `branch` gives; `None` for a name a hosted session may not have.
fn speaker(branch: &str) -> Option<&str> {
    let name = branch.strip_prefix(HEADS)?;
    is_session(name).then_some(name)
}

/// Whether `name` is a hosted session's: `cloud-<words>-<16 hex digits>`. No person stands behind it.
pub(crate) fn is_session(name: &str) -> bool {
    let digits = |digits: &str| {
        digits.len() == DIGITS
            && digits
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    crate::names::operator_name(name).is_ok()
        && name
            .strip_prefix(NAMED)
            .and_then(|rest| rest.rsplit_once('-'))
            .is_some_and(|(words, end)| !words.is_empty() && digits(end))
}

/// The digits a name ends in for `key` (its type and blob).
fn digits_of(key: &str) -> String {
    crate::agent_settings::hex(&Sha256::digest(key.as_bytes())[..DIGITS / 2])
}

/// Whether the session `name` made `commit`: `key` is the one its name ends in, and signed it.
fn made_by(git: &Git, name: &str, key: &str, commit: &str) -> bool {
    let one_line = !key.contains(['\n', '\r']);
    if !one_line || name.rsplit('-').next() != Some(digits_of(key).as_str()) {
        return false;
    }
    let Ok(dir) = signing::tempdir() else {
        return false;
    };
    let allowed = dir.join("allowed_signers");
    let setting = format!("gpg.ssh.allowedSignersFile={}", allowed.display());
    let args = [
        "-c",
        OWN_PROGRAM,
        "-c",
        &setting,
        "verify-commit",
        "--raw",
        commit,
    ];
    let good = format!("Good \"git\" signature for {name} with ");
    let made = std::fs::write(&allowed, format!("{name} {key}\n")).is_ok()
        && git.run_status(&args).is_ok_and(|(code, out, err)| {
            code == 0
                && out
                    .lines()
                    .chain(err.lines())
                    .any(|line| line.starts_with(&good))
        });
    let _ = std::fs::remove_dir_all(&dir);
    made
}

/// The name of the session whose first branch is `here` and whose key is `key`.
fn name_for(here: &str, key: &str) -> String {
    let plain = here.rsplit('/').next().unwrap_or(here).to_ascii_lowercase();
    let mut slug = String::new();
    for letter in plain.chars() {
        if letter.is_ascii_alphanumeric() {
            slug.push(letter);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(9);
    let digest = digits_of(key);
    let words = slug.trim_end_matches('-');
    let words = if words.is_empty() { "session" } else { words };
    format!("{NAMED}{words}-{digest}")
}

/// The JSON `file` of `commit`.
fn read<T: DeserializeOwned>(git: &Git, commit: &str, file: &str) -> Option<T> {
    let text = git
        .run(&["cat-file", "blob", &format!("{commit}:{file}")])
        .ok()?;
    serde_json::from_str(&text).ok()
}

/// The tree that holds `value` alone, as `file`.
fn tree(git: &Git, file: &str, value: &impl Serialize) -> Result<String, String> {
    let mut text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    text.push('\n');
    let blob = git
        .run_with(
            &["hash-object", "-w", "--stdin"],
            &[],
            Some(text.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let entry = format!("100644 blob {}\t{file}\n", blob.trim());
    git.run_with(&["mktree"], &[], Some(entry.as_bytes()))
        .map(|tree| tree.trim().to_owned())
        .map_err(|error| error.message())
}

fn cut(text: &str) -> String {
    text.chars().take(TEXT_MOST).collect()
}

// ---- The runner's side ----

/// One mailbox in this runner's store.
struct Mailbox<'a> {
    branch: &'a str,
    /// Its mail's commit, and when that was written.
    held: Option<(String, u64)>,
    mail: Mail,
}

/// Speaks for each hosted session that said something new, and brings the mail of the live ones up
/// to date. The tips are here: [`crate::branches`] fetches them with the branches it merges.
pub(crate) fn take(repo: &Repo) -> Result<Vec<Value>, String> {
    let tip_names = format!("{BRANCH_TIP}{HEADS}");
    let mail_names = format!("{BRANCH}{HEADS}");
    let all = dated(repo, &[&tip_names, &mail_names])?;
    let under = |prefix: &str| -> BTreeMap<String, (String, u64)> {
        all.iter()
            .filter_map(|(name, held)| Some((name.strip_prefix(prefix)?.to_owned(), held.clone())))
            .collect()
    };
    let (tips, mails) = (under(&tip_names), under(&mail_names));
    let now = crate::live::unix_now();
    // It says what was said already: a branch deleted and pushed again says none of that anew. Once it is
    // forgotten, what it covered is too old to be said ([`Due::fresh`]).
    for (name, (commit, at)) in &mails {
        if !tips.contains_key(name) && now.saturating_sub(*at) > 2 * FRESH_S {
            crate::branches::forget(repo, &format!("{HEADS}{name}"), commit);
        }
    }
    let mut due: Vec<Due> = tips
        .into_iter()
        .filter(|(name, _)| is_session(name))
        .map(|(name, (tip, heard))| Due {
            // A date to come would keep it live for good.
            heard: if heard > now + CLAIM_S { 0 } else { heard },
            held: mails.get(&name).cloned(),
            name,
            tip,
        })
        .filter(|due| match &due.held {
            Some((_, at)) => due.live(now) || *at < due.heard,
            None => due.fresh(now),
        })
        .collect();
    due.sort_by_key(|due| due.held.as_ref().map_or(due.heard, |(_, at)| *at));
    let files = files(repo, &due)?;
    let began = Instant::now();
    let me = Keys::load(&repo.git).executor_name;
    let mut rows = Vec::new();
    let mut live = Vec::new();
    let mut spoke = false;
    for due in due {
        let branch = format!("{HEADS}{}", due.name);
        let mail: Option<Mail> = due
            .held
            .as_ref()
            .and_then(|(commit, _)| parsed(&files, commit, MAIL_FILE));
        if mail.is_none() && due.held.is_some() {
            // Begun anew, it would say all of the branch again.
            rows.push(json!({"branch": branch, "error": "its mail cannot be read"}));
            continue;
        }
        let mut mailbox = Mailbox {
            branch: &branch,
            mail: mail.unwrap_or_default(),
            held: due.held.clone(),
        };
        let last = mailbox.mail.last();
        let Branch {
            key,
            name: signed_for,
            said,
            ..
        } = parsed(&files, &due.tip, SAID_FILE).unwrap_or_default();
        let mut new: Vec<Said> = said.into_iter().filter(|said| said.n > last).collect();
        new.truncate(SAID_MOST);
        if !new.is_empty() && began.elapsed() < PASS_BOUND {
            if signed_for != due.name || !made_by(&repo.git, &due.name, &key, &due.tip) {
                rows.push(
                    json!({"branch": branch, "error": "not signed by the key its name ends in"}),
                );
                continue;
            }
            match speak(repo, &mut mailbox, &new, &me, now) {
                Ok(true) => rows.push(json!({"branch": branch, "said": new.len()})),
                Ok(false) => continue,
                // One session's fault never keeps the others waiting.
                Err(error) => {
                    rows.push(json!({"branch": branch, "error": error}));
                    continue;
                }
            }
            spoke = true;
        }
        if due.live(now) {
            live.push((due.name, mailbox.held.map(|held| held.0), mailbox.mail));
        }
    }
    let looked = repo.common_dir.join("bay").join("cloud-talk.json");
    if !live.is_empty() && crate::talk::poll::once_in(&looked, now, LOOK_S, spoke) {
        rows.extend(look(repo, live)?);
    }
    Ok(rows)
}

/// A session whose mailbox a pass reads.
struct Due {
    name: String,
    tip: String,
    /// When it last said something, by its own clock.
    heard: u64,
    /// Its mail's commit, and when that was written.
    held: Option<(String, u64)>,
}

impl Due {
    fn live(&self, now: u64) -> bool {
        now.saturating_sub(self.heard) < LIVE_S
    }

    /// Whether a session with no mail may still be heard.
    fn fresh(&self, now: u64) -> bool {
        now.saturating_sub(self.heard) < FRESH_S
    }
}

/// Each ref under `prefixes` in this store: its commit and when that was written, 0 where it says
/// no time.
fn dated(repo: &Repo, prefixes: &[&str]) -> Result<BTreeMap<String, (String, u64)>, String> {
    let mut args = vec![
        "for-each-ref",
        "--format=%(refname) %(objectname) %(committerdate:unix)",
    ];
    args.extend(prefixes);
    let listed = repo.git.run(&args).map_err(|error| error.message())?;
    Ok(listed
        .lines()
        .filter_map(|line| {
            let mut words = line.split(' ');
            let (name, commit) = (words.next()?, words.next()?);
            let at = words.next().and_then(|at| at.parse().ok()).unwrap_or(0);
            Some((name.to_owned(), (commit.to_owned(), at)))
        })
        .collect())
}

/// The file of each branch and mail of `due`, by `<commit>:<file>`: one reading for all of them. A
/// file over [`FILE_MOST`] is none.
fn files(repo: &Repo, due: &[Due]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut names: Vec<String> = Vec::new();
    for due in due {
        names.push(format!("{}:{SAID_FILE}", due.tip));
        names.extend(
            due.held
                .iter()
                .map(|(mail, _)| format!("{mail}:{MAIL_FILE}")),
        );
    }
    if names.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut input = names.join("\n");
    input.push('\n');
    let sizes = repo
        .git
        .run_with(
            &["cat-file", "--batch-check=%(objecttype) %(objectsize)"],
            &[],
            Some(input.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let fits = |line: &str| {
        let size = line
            .strip_prefix("blob ")
            .and_then(|size| size.parse().ok());
        size.is_some_and(|size: usize| size <= FILE_MOST)
    };
    // One line answers each name, in their order.
    let names: Vec<String> = names
        .into_iter()
        .zip(sizes.lines())
        .filter(|(_, line)| fits(line))
        .map(|(name, _)| name)
        .collect();
    let read = crate::talk::batch(&repo.git, &names)?;
    Ok(names
        .into_iter()
        .zip(read)
        .filter_map(|(name, object)| Some((name, object?.1)))
        .collect())
}

fn parsed<T: DeserializeOwned>(
    files: &BTreeMap<String, Vec<u8>>,
    commit: &str,
    file: &str,
) -> Option<T> {
    serde_json::from_slice(files.get(&format!("{commit}:{file}"))?).ok()
}

/// Does what `new` says, in order, as the session. False when another runner has the claim.
fn speak(
    repo: &Repo,
    mailbox: &mut Mailbox,
    new: &[Said],
    me: &str,
    now: u64,
) -> Result<bool, String> {
    let name = speaker(mailbox.branch).unwrap_or_default().to_owned();
    let claimed = |held: &(String, u64)| now.saturating_sub(held.1) < CLAIM_S;
    if mailbox.mail.claim.as_deref().is_some_and(|by| by != me)
        && mailbox.held.as_ref().is_some_and(claimed)
    {
        return Ok(false);
    }
    "bay.cloud-mail/1".clone_into(&mut mailbox.mail.schema);
    mailbox.mail.name.clone_from(&name);
    mailbox.mail.claim = Some(me.to_owned());
    let before = mailbox.mail.tried.clone();
    let mut noted = new.first().map(|first| first.n);
    if let Some(first) = noted {
        mailbox.mail.tried.entry(first).or_insert(now);
    }
    if !keep(repo, mailbox, "claimed")? {
        return Ok(false);
    }
    let began = Instant::now();
    for said in new {
        if began.elapsed() >= SESSION_BOUND {
            break;
        }
        if let Some(why) = not_its_own(&name, &mailbox.mail, &said.words) {
            mailbox.mail.done.push(Done {
                n: said.n,
                ok: false,
                talk: None,
                say: why,
                words: digest(&said.words),
            });
            continue;
        }
        // Noted just before it is tried, and only then: one never tried is no retry.
        let talk = matches!(said.words, Words::Talk { .. });
        if talk && noted != Some(said.n) && !before.contains_key(&said.n) {
            noted = Some(said.n);
            let at = crate::live::unix_now();
            mailbox.mail.tried.insert(said.n, at);
            if !keep(repo, mailbox, "trying")? {
                return Ok(false);
            }
        }
        let since = before.get(&said.n).map(u64::to_string);
        let since: Vec<(&str, &str)> = since.iter().map(|at| (SINCE, at.as_str())).collect();
        let words = args(&said.words);
        let result =
            crate::red_undo::as_runner_with(repo, &name, "talk", &words, &since, RUN_BOUND);
        let (mut result, fault) = match result {
            Ok(result) => {
                // A talk this runner's store keeps is as good as sent: another runner cannot see it.
                let kept = result["state"] == "not_pushed";
                let talk = matches!(said.words, Words::Talk { .. });
                let fault = result["decision"] == "failed" || (kept && !talk);
                (result, fault)
            }
            Err(error) => (json!({"say": error}), true),
        };
        // A retry says since when it was tried, so a talk already sent is not sent again.
        mailbox.mail.tries += u32::from(fault);
        if fault && mailbox.mail.tries < TRIES_MOST {
            break;
        }
        mailbox.mail.tries = 0;
        // This runner's store holds it, and sends it once the remote takes it: it is not to be said again.
        let kept = result["state"] == "not_pushed";
        if kept {
            result["say"] = json!("A runner keeps it, and sends it once the remote takes it.");
        }
        let ok = kept || (!fault && result["decision"] == "ok");
        let mut say = result["say"]
            .as_str()
            .unwrap_or("bay gave no words.")
            .to_owned();
        for more in ["why", "warning"] {
            if let Some(more) = result["detail"][more].as_str() {
                let _ = write!(say, " {more}");
            }
        }
        let talk = result["detail"]["talk"].as_str().map(str::to_owned);
        // Only a talk it began: an id it was never given shows it nothing.
        let began_it = ok && matches!(said.words, Words::Talk { .. });
        if let (true, Some(talk), Some(name)) = (began_it, &talk, result["detail"]["ref"].as_str())
        {
            // Looked at from now on; its row is read by the look of this very pass.
            mailbox.mail.tips.insert(name.to_owned(), String::new());
            mailbox
                .mail
                .talks
                .entry(talk.clone())
                .or_insert(Value::Null);
        }
        mailbox.mail.done.push(Done {
            n: said.n,
            ok,
            talk,
            say: cut(&say),
            words: digest(&said.words),
        });
    }
    mailbox.mail.claim = None;
    let done = mailbox.mail.last();
    mailbox.mail.tried.retain(|n, _| *n > done);
    mailbox.mail.trim();
    keep(repo, mailbox, "said")
}

/// Why the session `name` may not do `words`: it replies only to the talks to it. An id is in the refs
/// for all to read, so naming a talk proves nothing.
fn not_its_own(name: &str, mail: &Mail, words: &Words) -> Option<String> {
    let (Words::Answer { talk, .. } | Words::Backbrief { talk, .. } | Words::Read { talk }) = words
    else {
        return None;
    };
    let its = mail
        .talks
        .get(talk)
        .is_some_and(|row| row["who"] == json!(name));
    (!its).then(|| {
        format!(
            "talk {} is not to {name}, so it has no reply to give",
            id(talk)
        )
    })
}

/// The command that does `words`. Each text stands after `--`: none of it is an option.
fn args(words: &Words) -> Vec<&str> {
    match words {
        Words::Talk { to, what, no_reply } => {
            let mut args = vec!["talk"];
            if *no_reply {
                args.push("--no-reply");
            }
            args.extend(["--", to, what]);
            args
        }
        Words::Answer { talk, value } => vec!["talk", "--answer", id(talk), "--", value],
        Words::Backbrief { talk, status } => vec!["talk", "--backbrief", id(talk), "--", status],
        Words::Read { talk } => vec!["talk", "--show", id(talk)],
    }
}

/// `talk` where it is an id, else a word that is none, which bay refuses.
fn id(talk: &str) -> &str {
    if crate::talk::is_talk_id(talk) {
        talk
    } else {
        "none"
    }
}

/// Writes the mail on the one held, by compare-and-swap; false when another runner was first.
fn keep(repo: &Repo, mailbox: &mut Mailbox, how: &str) -> Result<bool, String> {
    let git = &repo.git;
    let tree = tree(git, MAIL_FILE, &mailbox.mail)?;
    let signer = crate::log::own_signer(repo)?;
    let parent = mailbox.held.as_ref().map(|held| held.0.as_str());
    let subject = format!("mail: {} ({how})", mailbox.branch);
    let commit = crate::log::commit_tree(repo, signer.as_ref(), &tree, &subject, parent)?;
    let name = format!("{BRANCH}{}", mailbox.branch);
    let lease = format!("--force-with-lease={name}:{}", parent.unwrap_or_default());
    let refspec = format!("{commit}:{name}");
    if let Err(error) = git.run(&["push", "-q", &lease, repo.remote(), &refspec]) {
        let why = error.message();
        if crate::git::ref_moved(&why) {
            return Ok(false);
        }
        return Err(format!("{name} could not be pushed: {why}"));
    }
    git.run(&["update-ref", &name, &commit])
        .map_err(|error| error.message())?;
    mailbox.held = Some((commit, crate::live::unix_now()));
    Ok(true)
}

type Live = (String, Option<String>, Mail);

/// Reads each talk of a live session that moved since its mail was written: one question to the
/// remote for all of them, and one process for each that did.
fn look(repo: &Repo, live: Vec<Live>) -> Result<Vec<Value>, String> {
    let home = crate::talk::home::polled(repo)?;
    let place = home.as_ref().unwrap_or(repo);
    let mut patterns = BTreeSet::new();
    for (name, _, mail) in &live {
        let to_it = format!("{}{name}/", crate::talk::TALK_PREFIX);
        let sent = mail.tips.keys().filter(|talk| !talk.starts_with(&to_it));
        patterns.extend(sent.cloned());
        patterns.insert(to_it + "*");
    }
    let mut args = vec!["ls-remote", place.remote()];
    args.extend(patterns.iter().map(String::as_str));
    let listed = place.git.run(&args).map_err(|error| error.message())?;
    let there: BTreeMap<&str, &str> = listed
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(tip, name)| (name, tip))
        .collect();
    let began = Instant::now();
    let mut rows = Vec::new();
    for (name, held, mut mail) in live {
        let to_it = format!("{}{name}/", crate::talk::TALK_PREFIX);
        let mut moved = false;
        for (talk, tip) in &there {
            let known = mail.tips.get(*talk).map(String::as_str);
            let mine = known.is_some() || talk.starts_with(&to_it);
            if !mine || known == Some(*tip) || began.elapsed() >= PASS_BOUND {
                continue;
            }
            let id = talk.rsplit('/').next().unwrap_or_default();
            let show = ["talk", "--show", id];
            // As the runner: the session itself has not read it.
            let shown =
                crate::red_undo::as_runner(repo, crate::branches::ACTOR, "talk", &show, RUN_BOUND);
            let Ok(shown) = shown.map(|shown| shown["detail"].clone()) else {
                continue;
            };
            if shown["body"].is_null() {
                continue;
            }
            mail.talks.insert(id.to_owned(), told(&shown));
            mail.tips.insert((*talk).to_owned(), (*tip).to_owned());
            moved = true;
        }
        // A talk that left the remote ended and was put away: its last row stays.
        let gone =
            |talk: &String, tip: &String| !tip.is_empty() && !there.contains_key(talk.as_str());
        let before = mail.tips.len();
        mail.tips.retain(|talk, tip| !gone(talk, tip));
        if !moved && mail.tips.len() == before {
            continue;
        }
        if mail.name.is_empty() {
            "bay.cloud-mail/1".clone_into(&mut mail.schema);
            mail.name.clone_from(&name);
        }
        mail.trim();
        let branch = format!("{HEADS}{name}");
        let mut mailbox = Mailbox {
            branch: &branch,
            held: held.map(|held| (held, 0)),
            mail,
        };
        match keep(repo, &mut mailbox, "news") {
            Ok(true) => rows.push(json!({"branch": branch, "news": true})),
            Ok(false) => {}
            Err(error) => rows.push(json!({"branch": branch, "error": error})),
        }
    }
    Ok(rows)
}

/// A talk as a mail holds it, from the detail of `bay talk --show`.
fn told(shown: &Value) -> Value {
    let body = &shown["body"];
    let text = |value: &Value| value.as_str().map(cut);
    let replies: Vec<Value> = shown["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| {
            ["answer", "backbrief", "pass"].contains(&entry["kind"].as_str().unwrap_or(""))
        })
        .map(|entry| {
            json!({"kind": entry["kind"], "by": entry["by"], "at": entry["at"],
                "value": text(&entry["value"]), "status": entry["status"]})
        })
        .collect();
    let read = |entry: &Value| entry["kind"] == "ack";
    json!({
        "from": body["from"]["name"],
        "who": body["who"],
        "kind": body["kind"],
        "what": text(&body["what"]),
        "sent": body["sent"],
        "follow_up": body["follow_up"],
        "standing": shown["standing"],
        "owes": shown["owes"],
        "closed": shown["closed"],
        "read": shown["entries"].as_array().is_some_and(|entries| entries.iter().any(read)),
        "replies": replies,
    })
}

// ---- The session's side ----

/// The refusal of a talk with more in it than a hosted session says.
#[must_use]
pub fn unknown() -> BayResult {
    let next = "`bay talk <agent> \"<what>\"` (`--no-reply` when none is owed), `bay talk --show <id>`, `bay talk --answer <id> \"<answer>\"` or `bay talk --backbrief <id> <status>`.";
    let why = "a hosted session says a plain talk or a reply, with no other option";
    let mut result = BayResult::blocked(Reason::CloudRefused).with_detail(json!({"why": why}));
    result.next = Some(next.to_owned());
    result.human = Some(format!("Not done: {why}.\nNext: {next}"));
    result
}

/// Where a session's words go.
struct Session {
    git: Git,
    remote: String,
    branch: String,
    /// Its name and its key.
    signer: Signer,
    /// The public half: its type and its blob.
    key: String,
    /// The file of what it waits for ([`WAITS_FILE`]).
    waits: PathBuf,
}

fn digest(words: &Words) -> String {
    crate::agent_settings::hex(&Sha256::digest(json!(words).to_string().as_bytes()))
}

type Stop = Box<BayResult>;

fn failed(error: impl Into<String>) -> Stop {
    Box::new(BayResult::failed(error))
}

/// Makes the session's key at `path`, whole or not at all: another worktree may do so now, and the first
/// one placed is the key.
fn new_key(path: &Path) -> Result<(), String> {
    let id = crate::ids::new_change_id().map_err(|error| error.to_string())?;
    let mine = path.with_file_name(format!("cloud-key-{id}"));
    crate::setup::ensure_key(&mine, "a hosted session of bay")?;
    // A link to words not on the disk yet would be an empty key after a crash.
    std::fs::File::open(&mine)
        .and_then(|key| key.sync_all())
        .map_err(|error| format!("bay could not write {}: {error}", mine.display()))?;
    let placed = match std::fs::hard_link(&mine, path) {
        Err(_) if !path.exists() => crate::durable::rename(&mine, path),
        _ => Ok(()),
    };
    let _ = std::fs::remove_file(&mine);
    let _ = std::fs::remove_file(mine.with_extension("pub"));
    placed.map_err(|error| format!("bay could not place {}: {error}", path.display()))
}

impl Session {
    fn open(dir: &Path) -> Result<Self, Stop> {
        let (repo, here) = crate::cloud::opened(dir)?;
        let git = Git::new(dir);
        let path = repo.common_dir.join(KEY_FILE);
        if !path.exists() {
            new_key(&path).map_err(failed)?;
        }
        let (kind, blob) = signing::public_key(&path).map_err(failed)?;
        let key = format!("{kind} {blob}");
        let kept = git
            .config_get(NAME_KEY)
            .map_err(|error| failed(error.message()))?;
        let digits = digits_of(&key);
        let known = kept.filter(|name| is_session(name) && name.ends_with(&digits));
        let name = known.unwrap_or_else(|| name_for(&here, &key));
        Ok(Self {
            git,
            remote: repo.remote().to_owned(),
            branch: format!("{HEADS}{name}"),
            signer: Signer { key: path, name },
            key,
            waits: repo.common_dir.join(WAITS_FILE),
        })
    }

    fn name(&self) -> &str {
        &self.signer.name
    }

    /// The commits of the session's branch and of its mail, each here once this returns.
    fn there(&self) -> Result<(Option<String>, Option<String>), Stop> {
        let names = [
            format!("refs/heads/{}", self.branch),
            format!("{BRANCH}{}", self.branch),
        ];
        let listed = self
            .git
            .run(&["ls-remote", &self.remote, &names[0], &names[1]])
            .map_err(|error| failed(error.message()))?;
        let mut found = names.iter().map(|name| {
            let line = |line: &str| {
                line.split_once('\t')
                    .filter(|(_, found)| found == name)
                    .map(|(tip, _)| tip.to_owned())
            };
            let tip = listed.lines().find_map(line);
            if let Some(tip) = &tip
                && !self.git.exists(tip)
            {
                self.git
                    .run(&["fetch", "-q", "--no-tags", &self.remote, name])
                    .map_err(|error| failed(error.message()))?;
            }
            Ok::<Option<String>, Stop>(tip)
        });
        Ok((
            found.next().transpose()?.flatten(),
            found.next().transpose()?.flatten(),
        ))
    }

    fn mail(&self) -> Result<Option<Mail>, Stop> {
        let (_, mail) = self.there()?;
        Ok(mail.and_then(|commit| read(&self.git, &commit, MAIL_FILE)))
    }

    /// Says `words`: its number.
    fn say(&self, words: &Words) -> Result<u32, Stop> {
        let (tip, mail) = self.there()?;
        let mail: Mail = mail
            .and_then(|commit| read(&self.git, &commit, MAIL_FILE))
            .unwrap_or_default();
        // What another one pushed there is not this session's, and never gets its signature.
        let own = tip
            .as_ref()
            .filter(|tip| made_by(&self.git, self.name(), &self.key, tip));
        let mut file: Branch = own
            .and_then(|tip| read(&self.git, tip, SAID_FILE))
            .unwrap_or_default();
        // Said and not heard of yet: asked again, it is waited for, not said twice.
        let told = |n: u32| {
            file.said
                .iter()
                .any(|said| said.n == n && said.words == *words)
        };
        let asked = digest(words);
        let waited = self.waits().get(&asked).copied();
        let heard = |n: u32| mail.of(n).is_some_and(|done| done.words == asked);
        if let Some(n) = waited.filter(|n| heard(*n) || told(*n)) {
            return Ok(n);
        }
        let open = |said: &&Said| said.words == *words && mail.of(said.n).is_none();
        if let Some(said) = file.said.iter().find(open) {
            return Ok(said.n);
        }
        let last = file.said.iter().map(|said| said.n).max().unwrap_or(0);
        let n = last.max(mail.last()).saturating_add(1);
        "bay.cloud-said/1".clone_into(&mut file.schema);
        file.key.clone_from(&self.key);
        self.name().clone_into(&mut file.name);
        file.said.push(Said {
            n,
            words: words.clone(),
        });
        file.said.retain(|said| said.n > mail.last());
        let large = serde_json::to_vec_pretty(&file).is_ok_and(|text| text.len() >= FILE_MOST);
        if large {
            let why = "nothing was said: with what waits for a runner it is over 256 KiB; say it shorter, or later";
            return Err(failed(why));
        }
        let tree = tree(&self.git, SAID_FILE, &file).map_err(failed)?;
        let subject = format!("bay talk: {} says {n}", self.name());
        let signing = self.signer.config_args();
        let mut args: Vec<&str> = signing.iter().map(String::as_str).collect();
        args.extend([
            "-c",
            OWN_PROGRAM,
            "commit-tree",
            "-S",
            &tree,
            "-m",
            &subject,
        ]);
        if let Some(tip) = own {
            args.extend(["-p", tip]);
        }
        let identity = self.signer.identity();
        let identity: Vec<(&str, &str)> = identity
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let commit = self
            .git
            .run_with(&args, &identity, None)
            .map_err(|error| failed(error.message()))?;
        let commit = commit.trim();
        if !made_by(&self.git, self.name(), &self.key, commit) {
            let why = "nothing was said: this machine's git cannot sign with the session's key; it needs git 2.34 and ssh-keygen";
            return Err(failed(why));
        }
        let name = format!("refs/heads/{}", self.branch);
        let lease = format!(
            "--force-with-lease={name}:{}",
            tip.as_deref().unwrap_or_default()
        );
        let refspec = format!("{commit}:{name}");
        let waited = !matches!(words, Words::Read { .. });
        if waited {
            self.wait_for(words, Some(n));
        }
        if let Err(error) = self
            .git
            .run(&["push", "-q", &lease, &self.remote, &refspec])
        {
            // The number may be another worktree's by now.
            self.wait_for(words, None);
            return Err(failed(format!("nothing was said: {}", error.message())));
        }
        // The name stays this session's when it goes on to its next branch.
        let _ = self.git.run(&["config", NAME_KEY, self.name()]);
        Ok(n)
    }

    fn waits(&self) -> BTreeMap<String, u32> {
        std::fs::read(&self.waits)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    /// Notes that `words` wait under the number `n`, or no longer do. Best effort: the branch holds them.
    fn wait_for(&self, words: &Words, n: Option<u32>) {
        let mut waits = self.waits();
        match n {
            Some(n) => waits.insert(digest(words), n),
            None => waits.remove(&digest(words)),
        };
        // Read whole or not at all, by another worktree too.
        let mine = self.waits.with_extension(std::process::id().to_string());
        if std::fs::write(&mine, json!(waits).to_string()).is_ok() {
            let _ = crate::durable::rename_cache(&mine, &self.waits);
        }
    }
}

/// `bay talk` with `words`: says them, and waits a minute for the runner that does it.
#[must_use]
pub fn talk(dir: &Path, words: &Words) -> BayResult {
    let said = || -> Result<BayResult, Stop> {
        let until = Instant::now() + WAIT;
        crate::deadline::set(until + Duration::from_secs(30));
        let session = Session::open(dir)?;
        let n = session.say(words)?;
        loop {
            // It is said: a read that fails now is tried again.
            if let Ok(Some(mail)) = session.mail()
                && let Some(done) = mail.of(n)
            {
                session.wait_for(words, None);
                return Ok(outcome(&session, done));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(ASK_EVERY.min(left));
        }
        let next = "`bay status` in a minute says what became of it; the same command again waits on, and never says it twice.";
        Ok(result(
            json!({"name": session.name(), "said": n, "sent": "unanswered"}),
            "handed_on",
            "A runner of this project has it to send, and said nothing of it yet.",
            next,
        ))
    };
    said().unwrap_or_else(|stopped| *stopped)
}

fn outcome(session: &Session, done: &Done) -> BayResult {
    let detail = json!({"name": session.name(), "said": done.n, "id": done.talk});
    if !done.ok {
        let next = "Mend what it says, then say it again.";
        let mut result = BayResult::blocked(Reason::TalkRefused)
            .with_detail(json!({"name": session.name(), "why": done.say}));
        result.next = Some(next.to_owned());
        result.human = Some(format!("Not sent: {}\nNext: {next}", done.say));
        return result;
    }
    let next = match &done.talk {
        Some(talk) => format!("`bay status` shows a reply; `bay talk --show {talk}` reads it."),
        None => "Go on with your work.".to_owned(),
    };
    result(detail, "sent", &done.say, &next)
}

fn result(detail: Value, state: &str, said: &str, next: &str) -> BayResult {
    let mut result = BayResult::ok(detail);
    result.state = Some(state.to_owned());
    result.next = Some(next.to_owned());
    result.human = Some(format!("{said}\nNext: {next}"));
    result
}

/// `bay talk --show <id>`: a talk of this session's mail. One to it is read from then on.
#[must_use]
pub fn show(dir: &Path, id: &str) -> BayResult {
    let shown = || -> Result<BayResult, Stop> {
        crate::deadline::set(Instant::now() + WAIT);
        let session = Session::open(dir)?;
        let mail = session.mail()?.unwrap_or_default();
        let found = mail
            .talks
            .iter()
            .find(|(talk, _)| talk.starts_with(id) && id.len() >= 8);
        let Some((talk, row)) = found else {
            let why = format!("this session's mail holds no talk {id}");
            let mut result =
                BayResult::blocked(Reason::TalkRefused).with_detail(json!({"why": why}));
            result.human = Some(format!("Not here: {why}. `bay status` lists its talks."));
            return Ok(result);
        };
        if row["who"] == json!(session.name()) && row["read"] != true {
            // Best effort: the next look at it says so again.
            let _ = session.say(&Words::Read { talk: talk.clone() });
        }
        let mut detail = row.clone();
        detail["id"] = json!(talk);
        let mut result = BayResult::ok(detail);
        result.state = Some("shown".to_owned());
        result.human = Some(line(session.name(), talk, row));
        Ok(result)
    };
    shown().unwrap_or_else(|stopped| *stopped)
}

/// One talk in words, with what the session may do next.
fn line(me: &str, id: &str, row: &Value) -> String {
    let word = |value: &Value| value.as_str().unwrap_or("-").to_owned();
    let mut text = if row["who"] == json!(me) {
        format!(
            "From {}, {}: {}",
            word(&row["from"]),
            word(&row["sent"]),
            word(&row["what"])
        )
    } else {
        format!(
            "To {}, {}: {}",
            word(&row["who"]),
            word(&row["sent"]),
            word(&row["what"])
        )
    };
    for reply in row["replies"].as_array().into_iter().flatten() {
        let said = reply["value"].as_str().or_else(|| reply["status"].as_str());
        let _ = write!(
            text,
            "\n  {} from {}: {}",
            word(&reply["kind"]),
            word(&reply["by"]),
            said.unwrap_or("-")
        );
    }
    if row["owes"] == json!(me) {
        let how = if row["kind"] == "discovery" {
            "--answer"
        } else {
            "--backbrief"
        };
        let what = if row["kind"] == "discovery" {
            "\"<your answer>\""
        } else {
            "<ready, validated or done>"
        };
        let _ = write!(text, "\nNext: `bay talk {how} {id} {what}`");
    }
    text
}

/// The session's open talks for `bay status`, and the words for them; `None` when it never talked, or
/// the remote does not say.
pub(crate) fn open_talks(dir: &Path) -> Option<(Value, String)> {
    // One that never talked has no name yet, and gets no key by asking.
    Git::new(dir).config_get(NAME_KEY).ok()??;
    let session = Session::open(dir).ok()?;
    let mail = session.mail().ok()??;
    let mut rows = Vec::new();
    let mut text = String::new();
    for (id, row) in &mail.talks {
        let to_me = row["who"] == json!(session.name());
        let answered = !to_me && row["replies"].as_array().is_some_and(|all| !all.is_empty());
        if row.is_null() || (!row["closed"].is_null() && !answered && row["read"] == true) {
            continue;
        }
        let mut shown = row.clone();
        shown["id"] = json!(id);
        rows.push(shown);
        let what = if to_me {
            format!("{} asks", row["from"].as_str().unwrap_or("-"))
        } else if answered {
            format!("{} answered", row["who"].as_str().unwrap_or("-"))
        } else {
            format!("{} has it", row["who"].as_str().unwrap_or("-"))
        };
        let _ = write!(text, "\nTalk {id}: {what}; `bay talk --show {id}`");
    }
    let refused: Vec<&Done> = mail.done.iter().filter(|done| !done.ok).collect();
    Some((
        json!({"name": session.name(), "talks": rows, "refused": refused}),
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::{Done, HEADS, KEPT, MAIL_MOST, Mail, Words, args, name_for, not_its_own, speaker};
    use serde_json::json;

    #[test]
    fn a_session_is_named_after_its_branch_and_never_as_another_agent() {
        let name = name_for(
            "claude/Fix_the login--of a very long title",
            "ssh-ed25519 A",
        );
        assert!(name.starts_with("cloud-fix-the-l-"), "{name}");
        assert!(name.len() <= 32, "{name}");
        assert_eq!(speaker(&format!("{HEADS}{name}")), Some(name.as_str()));
        assert_ne!(
            name_for("a", "ssh-ed25519 A"),
            name_for("a", "ssh-ed25519 B")
        );
        for odd in ["claude/---", "é", "claude/x"] {
            let name = name_for(odd, "ssh-ed25519 A");
            assert!(
                speaker(&format!("{HEADS}{name}")).is_some(),
                "{odd}: {name}"
            );
        }
        for other in [
            "steward",
            "cloud-",
            "cloud-ops",
            "cloud-a-a1b2c3",
            "cloud-A-0123456789abcdef",
            "cloud-a/b-0123456789abcdef",
        ] {
            assert_eq!(speaker(&format!("{HEADS}{other}")), None, "{other}");
        }
    }

    #[test]
    fn no_text_of_a_session_is_an_option() {
        let to = Words::Talk {
            to: "--first-time".to_owned(),
            what: "--urgent".to_owned(),
            no_reply: false,
        };
        assert_eq!(args(&to), ["talk", "--", "--first-time", "--urgent"]);
        let answer = Words::Answer {
            talk: "--show".to_owned(),
            value: "yes".to_owned(),
        };
        assert_eq!(args(&answer), ["talk", "--answer", "none", "--", "yes"]);
    }

    #[test]
    fn a_session_replies_only_to_the_talks_to_it() {
        let mut mail = Mail::default();
        for (id, who) in [("mine", "cloud-a-0123456789abcdef"), ("theirs", "ann")] {
            mail.talks.insert(id.to_owned(), json!({"who": who}));
        }
        let refused = |talk: &str| {
            let talk = talk.to_owned();
            let answer = Words::Answer {
                talk: talk.clone(),
                value: "yes".to_owned(),
            };
            let read = Words::Read { talk };
            [answer, read]
                .map(|words| not_its_own("cloud-a-0123456789abcdef", &mail, &words).is_some())
        };
        assert_eq!(refused("mine"), [false, false]);
        assert_eq!(refused("theirs"), [true, true]);
        assert_eq!(refused("unknown"), [true, true]);
    }

    #[test]
    fn a_mail_never_outgrows_what_is_read_of_it() {
        let mut mail = Mail::default();
        for n in 0..KEPT {
            let closed = (n % 2 == 0).then_some("answered");
            let row =
                json!({"sent": format!("{n:03}"), "closed": closed, "what": "x".repeat(8000)});
            mail.talks.insert(format!("{n:03}"), row);
        }
        mail.done.push(Done {
            n: 9,
            ok: true,
            talk: None,
            say: "sent".to_owned(),
            words: String::new(),
        });
        mail.trim();
        assert!(serde_json::to_vec_pretty(&mail).unwrap().len() <= MAIL_MOST);
        assert!(!mail.talks.is_empty());
        assert!(mail.talks.values().all(|row| row["closed"].is_null()));
        assert_eq!(mail.last(), 9, "what was said is never said again");
    }

    #[test]
    fn a_full_mail_drops_ended_talks_first() {
        let mut mail = Mail::default();
        let sent = format!("refs/bay/talk/steward/{KEPT:03}");
        mail.tips.insert(sent, String::new());
        for n in 0..=KEPT {
            let closed = if n == KEPT {
                json!("answered")
            } else {
                json!(null)
            };
            mail.talks.insert(
                format!("{n:03}"),
                json!({"sent": format!("{n:03}"), "closed": closed}),
            );
        }
        mail.trim();
        assert_eq!(mail.talks.len(), KEPT);
        assert!(!mail.talks.contains_key(&format!("{KEPT:03}")));
        assert!(mail.tips.is_empty(), "it is followed no longer");
    }
}
