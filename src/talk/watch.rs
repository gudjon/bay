//! Whether an idle wait has anything to read (G1408).
//!
//! Each poll of an idle session's wait read its talks in full: about 22 Git processes, twice a
//! minute for each agent, to learn that nothing had come. (A measurement, 2026-12-30: 43 waits on one
//! machine, one talk a minute in the whole fleet.) The usual rules for such a load hold here:
//!
//! - One reader for the machine. The waits of a clone share one listing of the remote's talk refs,
//!   at most [`LIST_S`] old. One of them asks for it; the others read the file it writes.
//! - A full read only on a change. A wait compares the refs that concern its agent with those it
//!   last read in full, which starts no process.
//! - A bounded wait for what no ref shows. Every [`RESYNC_S`] a wait reads in full anyway.
//! - A remote that does not answer is asked less often, not more ([`fresh_for`]), by one wait.
//!
//! No daemon and no state to trust: the listing says when it was asked for, one that is old, cut
//! or from the future is asked for again, and a full read decides on the remote's own answer.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{TALK_PREFIX, talks_but};
use crate::repo::Repo;

/// How old a listing may be that a wait still uses, in seconds of the poll schedule. With
/// [`super::poll::MAX_POLL_S`] it stays under [`super::urgent::URGENT_WAIT_S`].
pub(super) const LIST_S: u64 = 15;
/// The longest a wait goes on with no full read, in seconds of the poll schedule.
pub(super) const RESYNC_S: u64 = 600;
/// How soon a wait looks again for a listing it did not get: another wait is asking, or the remote
/// did not answer. A look starts no process while a listing, or a failed try, is still fresh.
pub(super) const AWAY_S: u64 = 5;
/// How often a wait reads in full for a talk kept here that the host does not take yet.
const KEPT_S: u64 = 120;
/// Whether this process is a wait: what it pushes itself is no news to it.
static WAITS: AtomicBool = AtomicBool::new(false);

/// The last line of a whole listing: a cut file lacks it.
const END: &str = "end";

/// For how long a listing answers after `failed` tries in a row that the remote did not answer.
fn fresh_for(failed: u32) -> u64 {
    LIST_S << failed.saturating_sub(1).min(2)
}

/// One listing of a remote's talk refs, as every wait of the clone reads it.
#[derive(Debug, PartialEq, Eq)]
struct Listing {
    /// When it was asked for, before the remote answered, or when a failed try ended, in milliseconds.
    at: u64,
    /// How many tries in a row the remote did not answer, this one the last.
    failed: u32,
    /// The refs, as `ls-remote` writes them; empty after a failed try.
    refs: String,
}

impl Listing {
    fn read(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let (head, rest) = text.split_once('\n')?;
        let (at, failed) = head.split_once(' ')?;
        Some(Self {
            at: at.parse().ok()?,
            failed: failed.parse().ok()?,
            refs: rest.strip_suffix(END)?.to_owned(),
        })
    }

    fn write(&self, path: &Path) {
        let tmp = path.with_extension("tmp");
        let text = format!("{} {}\n{}{END}", self.at, self.failed, self.refs);
        if std::fs::write(&tmp, text).is_ok() {
            let _ = crate::durable::rename_cache(&tmp, path);
        }
    }

    /// Whether it was asked for less than `seconds` of the schedule before `now`.
    fn within(&self, seconds: u64, now: u64) -> bool {
        self.at <= now && now - self.at < seconds.saturating_mul(super::poll::second_ms())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or_default()
}

fn list_file(place: &Repo) -> PathBuf {
    place.common_dir.join("bay").join("talk-list")
}

/// The clone's shared listing, asked for again when it is too old. `None` while another wait asks:
/// an older one would hide a talk for one more poll, which is longer than an urgent send waits.
fn listing(place: &Repo) -> Option<Listing> {
    let path = list_file(place);
    let usable = |found: &Listing| found.within(fresh_for(found.failed), now_ms());
    if let Some(found) = Listing::read(&path).filter(usable) {
        return Some(found);
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .ok()?;
    if lock.try_lock().is_err() {
        return None;
    }
    // Another wait may have written it between the read and the lock.
    let last = Listing::read(&path);
    if last.as_ref().is_some_and(usable) {
        let _ = lock.unlock();
        return last;
    }
    let at = now_ms();
    let asked = place.git.run(&[
        "ls-remote",
        place.remote(),
        &format!("{TALK_PREFIX}*"),
        crate::registry::REGISTRY_REF,
    ]);
    let found = match asked {
        Ok(refs) => Listing {
            at,
            failed: 0,
            refs,
        },
        // From its end: a remote that hangs answers no sooner for the next wait.
        Err(_) => Listing {
            at: now_ms(),
            failed: last.map_or(0, |last| last.failed).saturating_add(1),
            refs: String::new(),
        },
    };
    found.write(&path);
    // By word, not by its close: a process this one starts meanwhile holds a copy of the open file
    // until it runs its own program, and the lock with it.
    let _ = lock.unlock();
    Some(found)
}

/// What a wait does at one poll.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Poll {
    /// Something may have come: it reads its talks in full.
    Read,
    /// Nothing that concerns its agent moved.
    Unchanged,
    /// The remote did not answer the machine's last try, or another wait asks it now.
    Away,
}

/// One place whose talk refs a wait watches.
struct Place {
    repo: Repo,
    /// The refs of the talks its agent asked, as of the last full read.
    asked: HashSet<String>,
}

/// What an idle wait last read in full.
pub(super) struct Watch {
    me: String,
    places: Vec<Place>,
    /// For each place, the digest of what concerned the agent before the last full read; empty
    /// when that read left something to do again.
    seen: Vec<String>,
    /// The digests as of this poll, for [`Watch::read`] to keep.
    now: Vec<String>,
    /// The seconds of the schedule since the last full read, and those it may go without one.
    since: u64,
    resync: u64,
}

impl Watch {
    pub(super) fn new() -> Self {
        WAITS.store(true, Ordering::Relaxed);
        Self {
            me: crate::change::talk_actor_name(),
            places: Vec::new(),
            seen: Vec::new(),
            now: Vec::new(),
            since: 0,
            resync: 0,
        }
    }

    /// What to do at this poll, `slept` seconds of the schedule after the last.
    pub(super) fn poll(&mut self, slept: u64) -> Poll {
        self.since = self.since.saturating_add(slept);
        self.now = Vec::new();
        if self.places.is_empty() {
            return Poll::Read;
        }
        let due = self.since >= self.resync;
        let mut now = Vec::new();
        for (at, place) in self.places.iter().enumerate() {
            let mut digest = Sha256::new();
            match listing(&place.repo).filter(|listing| listing.failed == 0) {
                Some(listing) => {
                    digest.update(concerning(&listing.refs, &self.me, &place.asked));
                }
                None if at == 0 => return if due { Poll::Read } else { Poll::Away },
                None => {}
            }
            digest.update(local(&place.repo, &self.me));
            let digest = crate::agent_settings::hex(&digest.finalize());
            let moved = self.seen.get(at).is_some_and(|seen| *seen != digest);
            now.push(digest);
            // What moved in the home does not wait for the place before it, which may hang.
            if moved && at + 1 < self.places.len() {
                return Poll::Read;
            }
        }
        // A talk kept here goes to the remote with a full read; one the host does not take yet
        // makes no wait of the machine read at every poll.
        let kept = self.since >= KEPT_S
            && self
                .places
                .iter()
                .any(|place| !super::kept::waiting(&place.repo).is_empty());
        let same = !due && !kept && self.seen == now;
        self.now = now;
        if same { Poll::Unchanged } else { Poll::Read }
    }

    /// Records the full read this poll made and its `outcome`. One that left something to do
    /// again (a fetch that failed, a talk it refused, an entry the remote did not take) is made
    /// again at the next poll.
    pub(super) fn read(&mut self, repo: &Repo, outcome: Option<&Value>) {
        let none = |list: &Value| list.as_array().is_some_and(Vec::is_empty);
        let done = outcome.is_some_and(|outcome| {
            outcome["state"] == "accepted"
                && outcome["fetched"] != false
                && outcome["pushed"] == true
                && none(&outcome["refused"])
                && none(&outcome["failed"])
        });
        let now = std::mem::take(&mut self.now);
        self.seen = if done { now } else { Vec::new() };
        self.since = 0;
        self.resync = super::poll::spread(RESYNC_S);
        // A read that failed keeps the places: a remote that is away is then asked by one wait.
        if done || self.places.is_empty() {
            let places = super::home::placed(repo, &self.me)
                .into_iter()
                .map(|place| asked(&place, &self.me).map(|asked| Place { repo: place, asked }));
            self.places = places.collect::<Result<_, _>>().unwrap_or_default();
        }
    }
}

/// The lines of `refs` that concern `me`: the talks to it, those it `asked`, and the key registry.
fn concerning(refs: &str, me: &str, asked: &HashSet<String>) -> String {
    refs.lines()
        .filter(|line| {
            let name = line.split_once('\t').map_or("", |(_, name)| name);
            name.strip_prefix(TALK_PREFIX).is_none_or(|talk| {
                talk.split_once('/').is_none_or(|(who, _)| who == me) || asked.contains(name)
            })
        })
        .flat_map(|line| [line, "\n"])
        .collect()
}

/// The talks `me` asked that this clone holds and that may still get an entry: an answered one
/// too, whose answer may be superseded.
fn asked(place: &Repo, me: &str) -> Result<HashSet<String>, String> {
    let talks = talks_but(
        &place.git,
        TALK_PREFIX,
        |closed| closed.asker != me || closed.close,
        |talk| talk.asker() == me && !talk.has("close"),
    )?;
    Ok(talks.into_iter().map(|talk| talk.name).collect())
}

/// What this machine did since: the last push of a talk by an agent named `me` here, which the talks
/// it asked may have grown by, and the last talk kept for a later push or refused at one.
fn local(place: &Repo, me: &str) -> String {
    let pushed = std::fs::read_to_string(pushed_file(place, me)).unwrap_or_default();
    let changed = |dir: PathBuf| std::fs::metadata(dir).and_then(|dir| dir.modified()).ok();
    let kept = changed(super::kept::dir(place));
    let refused = changed(super::kept::refused_dir(place));
    format!("{pushed} {kept:?} {refused:?}\n")
}

fn pushed_file(place: &Repo, me: &str) -> PathBuf {
    let me = super::home::key_of(me);
    place
        .common_dir
        .join("bay")
        .join(format!("talk-pushed-{me}"))
}

/// Tells the wait of this agent that a session of it pushes a talk now.
pub(super) fn pushing(place: &Repo) {
    if WAITS.load(Ordering::Relaxed) {
        return;
    }
    let file = pushed_file(place, &crate::change::talk_actor_name());
    let _ = std::fs::write(file, format!("{} {}", now_ms(), std::process::id()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_and_the_oldest_listing_stay_under_an_urgent_sends_wait() {
        const {
            assert!(
                super::super::poll::MAX_POLL_S + LIST_S + AWAY_S
                    < super::super::urgent::URGENT_WAIT_S
            );
        }
    }

    #[test]
    fn a_remote_that_does_not_answer_is_asked_less_often() {
        assert_eq!([0, 1, 2, 9].map(fresh_for), [15, 15, 30, 60]);
    }

    #[test]
    fn only_the_refs_of_an_agent_concern_it() {
        let refs = "a\trefs/bay/talk/me/1\nb\trefs/bay/talk/other/2\nc\trefs/bay/talk/other/3\nd\trefs/bay/registry\n";
        let asked = HashSet::from(["refs/bay/talk/other/3".to_owned()]);
        assert_eq!(
            concerning(refs, "me", &asked),
            "a\trefs/bay/talk/me/1\nc\trefs/bay/talk/other/3\nd\trefs/bay/registry\n"
        );
    }

    #[test]
    fn one_wait_asks_for_all_and_a_remote_that_is_away_is_asked_once() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let run = std::process::Command::new("git")
                .args(args)
                .output()
                .unwrap();
            assert!(run.status.success(), "{run:?}");
        };
        let origin = dir.path().join("origin.git");
        let clone = dir.path().join("clone");
        let (from, to) = (origin.to_str().unwrap(), clone.to_str().unwrap());
        git(&["init", "-q", "--bare", from]);
        git(&["clone", "-q", from, to]);
        std::fs::create_dir_all(clone.join(".bay")).unwrap();
        std::fs::write(clone.join(".bay/config.toml"), "main = \"main\"\n").unwrap();
        git(&["-C", to, "add", "."]);
        let me = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
        git(&[&["-C", to], &me[..], &["commit", "-q", "-m", "config"]].concat());
        git(&["-C", to, "push", "-q", "origin", "HEAD:main"]);
        git(&["-C", to, "config", "bay.main", "main"]);
        std::fs::create_dir_all(clone.join(".git/bay")).unwrap();
        let place = Repo::open_quick(&clone).unwrap();
        let first = listing(&place).unwrap();
        assert_eq!(first.failed, 0);
        std::fs::remove_dir_all(&origin).unwrap();
        // The next wait reads the same listing, though the remote is gone.
        assert_eq!(listing(&place).unwrap(), first);
        // Too old, it is asked for again: the remote does not answer, and the next wait does not ask.
        let old = Listing { at: 0, ..first };
        old.write(&list_file(&place));
        let away = listing(&place).unwrap();
        assert_eq!(away.failed, 1);
        assert_eq!(listing(&place).unwrap(), away);
    }

    #[test]
    fn a_listing_that_is_cut_old_or_from_the_future_does_not_answer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("talk-list");
        let listing = Listing {
            at: 50_000,
            failed: 0,
            refs: "a\trefs/bay/talk/me/1\n".to_owned(),
        };
        listing.write(&path);
        assert_eq!(Listing::read(&path).as_ref(), Some(&listing));
        let whole = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, &whole[..whole.len() - 6]).unwrap();
        assert_eq!(Listing::read(&path), None);
        assert!(listing.within(LIST_S, 64_999));
        assert!(!listing.within(LIST_S, 65_000));
        assert!(!listing.within(LIST_S, 49_999));
    }
}
