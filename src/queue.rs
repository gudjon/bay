//! The publication queue (`DESIGN` § 6): no livelock, and no shared tip to contend on.
//!
//! Each reservation is one create-only ref `refs/bay/queue/<seq>` whose commit names the
//! operation; each release is one create-only ref `refs/bay/queue-done/<seq>`. The reservation
//! ref is the sequence claim: a joiner creates the next number, and if another joiner took it
//! first the create fails and it tries the next one. The head is the first reservation with no
//! release, in line order: by rank, then by number. A place's rank is its number, or, G862, for a
//! place an operation takes again after a check with no clear answer released its last one, that
//! place's rank, which the entry names and the host checks. The head publishes with one atomic
//! push of trunk, its release and the landed marker; every other outcome of the head creates its
//! release at once.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};

use crate::change::RECORD_IDENTITY;
use crate::git::Git;
use crate::repo::Repo;
use crate::signing::Signer;

pub const QUEUE_PREFIX: &str = crate::names::QUEUE;
pub const DONE_PREFIX: &str = crate::names::QUEUE_DONE;

/// The release reason of a head that could not start its check because no worker answered
/// (`CHECK_UNAVAILABLE`, `DESIGN` § 6). It counts toward neither `QUEUE_DEADLINE_EXCEEDED`
/// nor `MERGE_RETRY_EXHAUSTED`.
pub const UNAVAILABLE: &str = "unavailable";

/// The release reason of a head whose check gave no clear answer (`CHECK_UNKNOWN`). G862: when
/// its operation takes a place again, the place keeps the operation's rank.
pub const UNKNOWN: &str = "check_unknown";

/// BACKLOG 326: the release reason of an expedite's place that lost a race with another grant
/// (one live expedite, `[expedite] per_day` a day): its operation takes a plain place again.
pub const EXPEDITE_OVER: &str = "expedite_over";

/// BACKLOG 326: what an expedite's entry names besides its operation: the rank and the place of
/// the head it stands right behind, and the ask (`crate::expedite::Ask`).
#[derive(Clone, Debug)]
pub struct Grant {
    pub rank: u64,
    pub after: u64,
    pub expedite: Value,
}

/// One reservation's entry.
#[derive(Clone, Debug)]
pub struct Entry {
    pub seq: u64,
    pub commit: String,
    pub op_id: String,
    pub change: String,
    /// G862: where the place stands in line. It is the place's own number, or, for a place its
    /// operation took again after a check that gave no clear answer released the last one, the
    /// rank of that place (`rank` in its entry), so the operation keeps its turn.
    pub rank: u64,
    /// BACKLOG 326: the place is an expedite's (`expedite` in its entry): it ranks right behind
    /// the head it was granted behind, runs alone, and ends a batch before it.
    pub expedite: bool,
    /// When the change took the place: the reservation's committer time, in Unix seconds.
    pub joined: u64,
}

impl Entry {
    /// The place's order in line (G862): by rank, then by number.
    #[must_use]
    pub const fn key(&self) -> (u64, u64) {
        (self.rank, self.seq)
    }
}

/// The queue as the remote holds it.
#[derive(Clone, Debug, Default)]
pub struct Queue {
    pub entries: BTreeMap<u64, Entry>,
    pub released: BTreeSet<u64>,
    /// The reason each release names (`published`, `deadline`, `check_failed`, …).
    pub release_reasons: BTreeMap<u64, String>,
    /// Each release's commit and its committer time in Unix seconds, for retention (§ 10a).
    pub release_commits: BTreeMap<u64, (String, u64)>,
}

/// The JSON `file` at `commit`: `None` when the commit holds none or it is not JSON. G104b: a
/// file the commit holds that cannot be read is an error naming it, never a blank entry.
fn entry_json(git: &Git, commit: &str, file: &str) -> Result<Option<Value>, String> {
    Ok(git
        .file_at(commit, file)
        .map_err(|error| error.message())?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

/// One queue ref as `for-each-ref` lists it.
struct Listed {
    seq: u64,
    commit: String,
    release: bool,
}

/// G999d: the committer time of each queue commit this process read, by its id.
static COMMIT_TIMES: std::sync::LazyLock<Mutex<HashMap<String, u64>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// The most commit times [`COMMIT_TIMES`] keeps; past it, it starts again empty.
const COMMIT_TIMES_KEPT: usize = 65_536;

/// G999d (a measurement, 2026-11-30: in a traced load run, a runner listed the queue 928 times,
/// 8.8 s, and each listing read every queue commit for its time; a listing took 3.1 ms at the
/// start and 15.3 ms at the end, as the line's history grew): the committer time of each of `commits`,
/// in Unix seconds. A commit is named for good, so its time never changes: this process reads
/// each one once, by its open reader.
///
/// # Errors
///
/// A commit this store cannot read, or a git fault.
fn commit_times<'a>(
    git: &Git,
    commits: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, u64>, String> {
    let mut times = HashMap::new();
    let mut unread = Vec::new();
    {
        let kept = COMMIT_TIMES.lock().unwrap_or_else(PoisonError::into_inner);
        for commit in commits {
            match kept.get(commit) {
                Some(time) => {
                    times.insert(commit.to_owned(), *time);
                }
                None => unread.push(commit.to_owned()),
            }
        }
    }
    unread.sort();
    unread.dedup();
    if unread.is_empty() {
        return Ok(times);
    }
    let texts = git.objects(&unread).map_err(|error| error.message())?;
    let mut kept = COMMIT_TIMES.lock().unwrap_or_else(PoisonError::into_inner);
    if kept.len() + unread.len() > COMMIT_TIMES_KEPT {
        kept.clear();
    }
    for (commit, text) in unread.into_iter().zip(texts) {
        let text = text.ok_or_else(|| format!("the queue commit {commit} cannot be read"))?;
        let time = committer_time(&text);
        kept.insert(commit.clone(), time);
        times.insert(commit, time);
    }
    Ok(times)
}

/// The committer time a commit's text names, in Unix seconds, as `%(committerdate:unix)`
/// gives it: 0 when the text names none.
fn committer_time(commit: &[u8]) -> u64 {
    String::from_utf8_lossy(commit)
        .lines()
        .take_while(|line| !line.is_empty())
        .find_map(|line| line.strip_prefix("committer "))
        .and_then(|line| line.rsplit(' ').nth(1))
        .and_then(|time| time.parse().ok())
        .unwrap_or(0)
}

impl Listed {
    const fn file(&self) -> &'static str {
        if self.release {
            "release.json"
        } else {
            "entry.json"
        }
    }

    /// The reservation's entry, from its `entry.json` (`None` when the commit holds none) and
    /// its commit's time.
    fn entry(&self, json: Option<Value>, joined: u64) -> Entry {
        let entry = json.unwrap_or(Value::Null);
        Entry {
            seq: self.seq,
            commit: self.commit.clone(),
            op_id: entry["op_id"].as_str().unwrap_or_default().to_owned(),
            change: entry["change"].as_str().unwrap_or_default().to_owned(),
            rank: entry["rank"]
                .as_u64()
                .filter(|rank| *rank <= self.seq)
                .unwrap_or(self.seq),
            expedite: entry["expedite"].is_object(),
            joined,
        }
    }
}

/// Every queue ref this repository holds, by one `for-each-ref` that reads no commit
/// ([`commit_times`] reads their times).
fn list(git: &Git) -> Result<Vec<Listed>, String> {
    let refs = git
        .run(&[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            QUEUE_PREFIX,
            DONE_PREFIX,
        ])
        .map_err(|error| error.message())?;
    Ok(refs
        .lines()
        .filter_map(|line| {
            let (commit, name) = line.split_once(' ')?;
            let commit = commit.to_owned();
            let (release, seq) = match name.strip_prefix(QUEUE_PREFIX) {
                Some(seq) => (false, seq),
                None => (true, name.strip_prefix(DONE_PREFIX)?),
            };
            Some(Listed {
                seq: seq.parse().ok()?,
                commit,
                release,
            })
        })
        .collect())
}

/// The places of an `ls-remote` listing of the queue refs that no release names: the depth of
/// the live line ([`Queue::depth_remote`]).
fn live_count(listed: &str) -> usize {
    let mut places = BTreeSet::new();
    let mut released = BTreeSet::new();
    for name in listed
        .lines()
        .filter_map(|line| line.split_once('\t').map(|(_, name)| name))
    {
        if let Some(seq) = name.strip_prefix(QUEUE_PREFIX) {
            places.extend(seq.parse::<u64>().ok());
        } else if let Some(seq) = name.strip_prefix(DONE_PREFIX) {
            released.extend(seq.parse::<u64>().ok());
        }
    }
    places.difference(&released).count()
}

/// Fetches the remote's queue refs, pruning the ones it removed. Best effort: offline, the
/// local copy is what this machine can see.
fn fetch(repo: &Repo) {
    let fetched = repo.git.run(&[
        "fetch",
        "-q",
        "--no-tags",
        "--prune",
        repo.remote(),
        &format!("+{QUEUE_PREFIX}*:{QUEUE_PREFIX}*"),
        &format!("+{DONE_PREFIX}*:{DONE_PREFIX}*"),
    ]);
    if fetched.is_ok() {
        fetched_now(&repo.common_dir);
    }
}

/// The head of `listed`, a line's refs: the first reservation with no release, by its place
/// and its reservation's commit. G862: in line order, each place ranked as `places`, the live
/// places this store read, rank it; a place this store has not read ranks as its number.
fn head_of(
    listed: impl Iterator<Item = (u64, String, bool)>,
    places: &[Place],
) -> Option<(u64, String)> {
    let mut reserved = BTreeMap::new();
    let mut released = BTreeSet::new();
    for (seq, commit, release) in listed {
        if release {
            released.insert(seq);
        } else {
            reserved.insert(seq, commit);
        }
    }
    let rank = |seq: u64, commit: &str| {
        places
            .iter()
            .find(|place| place.entry.seq == seq && place.entry.commit == commit)
            .map_or(seq, |place| place.entry.rank)
    };
    reserved
        .into_iter()
        .filter(|(seq, _)| !released.contains(seq))
        .min_by_key(|(seq, commit)| (rank(*seq, commit), *seq))
}

/// The line's refs in an `ls-remote` listing: (place, commit, whether it is a release).
fn remote_line(listed: &str) -> impl Iterator<Item = (u64, String, bool)> + '_ {
    listed.lines().filter_map(|line| {
        let (commit, name) = line.split_once('\t')?;
        let (release, seq) = match name.strip_prefix(QUEUE_PREFIX) {
            Some(seq) => (false, seq),
            None => (true, name.strip_prefix(DONE_PREFIX)?),
        };
        Some((seq.parse().ok()?, commit.to_owned(), release))
    })
}

/// G788 (a fleet measurement, 2026-11-18: the next change in line was claimed p50 58 to 79 s
/// after a publish freed the head, as each runner learned of it only on its next pass): the
/// line's head as the remote holds it now, when it is not the head this store last read: a
/// publish or another release freed the head, or a newer revision took its place. One
/// `ls-remote` of the line's refs, and nothing fetched. `None` while the two agree, the line
/// on the remote is empty, or the remote cannot be read; and with no call to the remote while
/// the line this store read is empty: a line forms only behind work a runner already runs, so
/// a runner with no line asks the remote nothing more than before.
#[must_use]
pub fn moved_head(repo: &Repo) -> Option<(u64, String)> {
    let places = Queue::live_here(repo).ok()?;
    let here = places
        .first()
        .map(|place| (place.entry.seq, place.entry.commit.clone()))?;
    let listed = repo
        .git
        .run(&[
            "ls-remote",
            repo.remote(),
            &format!("{QUEUE_PREFIX}*"),
            &format!("{DONE_PREFIX}*"),
        ])
        .ok()?;
    let remote = head_of(remote_line(&listed), &places)?;
    (here != remote).then_some(remote)
}

/// G861: the line's head as the remote holds it now, its change as this store's line names it,
/// and whether the remote holds a lease on that change (`crate::lease`): one `ls-remote` of the
/// line's refs and the leases, and nothing fetched. `None` when the remote cannot be read, its
/// line is empty, or this store's line does not name its head.
#[must_use]
pub fn remote_head_leased(repo: &Repo) -> Option<(u64, String, bool)> {
    let listed = repo
        .git
        .run(&[
            "ls-remote",
            repo.remote(),
            &format!("{QUEUE_PREFIX}*"),
            &format!("{DONE_PREFIX}*"),
            &format!("{}*", crate::lease::LEASE_PREFIX),
        ])
        .ok()?;
    let leased: BTreeSet<&str> = listed
        .lines()
        .filter_map(|line| {
            line.split_once('\t')?
                .1
                .strip_prefix(crate::lease::LEASE_PREFIX)
        })
        .collect();
    let places = Queue::live_here(repo).ok()?;
    let (seq, _) = head_of(remote_line(&listed), &places)?;
    let change = places
        .iter()
        .find(|place| place.entry.seq == seq)?
        .entry
        .change
        .clone();
    let held = leased.contains(change.as_str());
    Some((seq, change, held))
}

/// G765: the refspecs of the line, for a fetch that brings it with other refs.
#[must_use]
pub fn refspecs() -> [String; 2] {
    [
        format!("+{QUEUE_PREFIX}*:{QUEUE_PREFIX}*"),
        format!("+{DONE_PREFIX}*:{DONE_PREFIX}*"),
    ]
}

/// G765: the file whose content is when this store last fetched the line, in Unix seconds.
fn fetched_file(common: &std::path::Path) -> std::path::PathBuf {
    common.join("bay").join("queue-fetched")
}

/// G765: notes that this store fetched the line now.
pub fn fetched_now(common: &std::path::Path) {
    let file = fetched_file(common);
    if let Some(dir) = file.parent()
        && std::fs::create_dir_all(dir).is_ok()
    {
        let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(&tmp, crate::live::unix_now().to_string()).is_ok() {
            let _ = crate::durable::rename(&tmp, &file);
        }
    }
}

/// G765: how many seconds ago this store last fetched the line; `None` when it never did.
#[must_use]
pub fn fetched_age_s(common: &std::path::Path) -> Option<u64> {
    let at: u64 = std::fs::read_to_string(fetched_file(common))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(crate::live::unix_now().saturating_sub(at))
}

/// One live place of the line, as `bay queue` shows it.
#[derive(Clone, Debug)]
pub struct Place {
    pub entry: Entry,
}

impl Queue {
    /// Reads the queue from the remote (fetching its refs).
    ///
    /// # Errors
    ///
    /// A git fault other than an unreachable remote (then the local copy is read).
    pub fn read(repo: &Repo) -> Result<Self, String> {
        fetch(repo);
        Self::local(&repo.git)
    }

    /// The live line alone, head first: each reservation with no release, fetched from the
    /// remote and read in one `cat-file --batch`, and no release read (`bay queue`). The whole
    /// queue's read ([`Queue::local`]) takes every entry and release of the line's history
    /// (4,288 objects on a store of 2,144 places) to show a line of a few.
    ///
    /// # Errors
    ///
    /// A git fault other than an unreachable remote (then the local copy is read).
    pub fn live(repo: &Repo) -> Result<Vec<Place>, String> {
        fetch(repo);
        Self::live_here(repo)
    }

    /// G755: [`Queue::live`] from the queue refs this store holds, with no fetch: what a read
    /// of one change says of its place costs no call to the remote.
    ///
    /// # Errors
    ///
    /// A git fault.
    pub fn live_here(repo: &Repo) -> Result<Vec<Place>, String> {
        let listed = list(&repo.git)?;
        let released: BTreeSet<u64> = listed
            .iter()
            .filter(|one| one.release)
            .map(|one| one.seq)
            .collect();
        let live: Vec<&Listed> = listed
            .iter()
            .filter(|one| !one.release && !released.contains(&one.seq))
            .collect();
        let names: Vec<String> = live
            .iter()
            .map(|one| format!("{}:{}", one.commit, one.file()))
            .collect();
        let texts = repo.git.objects(&names).map_err(|error| error.message())?;
        let times = commit_times(&repo.git, live.iter().map(|one| one.commit.as_str()))?;
        let mut places = Vec::new();
        for (one, text) in live.into_iter().zip(texts) {
            let json = match text {
                Some(text) => serde_json::from_slice(&text).ok(),
                None => entry_json(&repo.git, &one.commit, one.file())?,
            };
            places.push(Place {
                entry: one.entry(json, times[&one.commit]),
            });
        }
        // `for-each-ref` lists by name, so place 10 comes before place 9; G862: and the line is
        // in rank order.
        places.sort_by_key(|place| place.entry.key());
        Ok(places)
    }

    /// [`Queue::read`], or the queue refs this store holds when the pass read them within
    /// [`crate::repo::PASS_READS`] (G438, G779).
    ///
    /// # Errors
    ///
    /// A git fault.
    pub fn read_shared(repo: &Repo) -> Result<Self, String> {
        if repo.reuses(crate::repo::Shared::Queue) {
            Self::local(&repo.git)
        } else {
            Self::read(repo)
        }
    }

    /// G1236 (bay-audit, 2026-12-17: 49 of 1,207 reports named runners that disagreed on the
    /// depth; the runner that held the head named the depth it read as it took it, for the whole
    /// operation, and 0 when that read failed): the live places the remote holds now, from one
    /// `ls-remote` of the queue refs, which writes no ref here. A runner's beat names it.
    ///
    /// # Errors
    ///
    /// A git fault, or an unreachable remote.
    pub fn depth_remote(repo: &Repo) -> Result<usize, String> {
        repo.git
            .run(&[
                "ls-remote",
                repo.remote(),
                &format!("{QUEUE_PREFIX}*"),
                &format!("{DONE_PREFIX}*"),
            ])
            .map(|listed| live_count(&listed))
            .map_err(|error| error.message())
    }

    /// Reads the queue refs this repository holds. G200b: one `for-each-ref` lists them and
    /// one `git cat-file --batch` reads every entry and release, however long the queue's
    /// history; a file the batch cannot give is read on its own ([`Git::file_at`]), which
    /// tells a commit that holds none from a blob that cannot be read.
    ///
    /// # Errors
    ///
    /// A git fault.
    pub fn local(git: &Git) -> Result<Self, String> {
        let mut queue = Self::default();
        let listed = list(git)?;
        let names: Vec<String> = listed
            .iter()
            .map(|one| format!("{}:{}", one.commit, one.file()))
            .collect();
        let texts = git.objects(&names).map_err(|error| error.message())?;
        let times = commit_times(git, listed.iter().map(|one| one.commit.as_str()))?;
        for (one, text) in listed.iter().zip(texts) {
            let committed = times[&one.commit];
            let json = match text {
                Some(text) => serde_json::from_slice(&text).ok(),
                None => entry_json(git, &one.commit, one.file())?,
            };
            if one.release {
                queue.released.insert(one.seq);
                let reason = json
                    .and_then(|release: Value| release["reason"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                queue.release_reasons.insert(one.seq, reason);
                queue
                    .release_commits
                    .insert(one.seq, (one.commit.clone(), committed));
            } else {
                queue.entries.insert(one.seq, one.entry(json, committed));
            }
        }
        Ok(queue)
    }

    /// The head: the first reservation without a release, in line order (G862: by rank).
    #[must_use]
    pub fn head(&self) -> Option<&Entry> {
        self.unreleased().min_by_key(|entry| entry.key())
    }

    /// The live reservations, in no order.
    fn unreleased(&self) -> impl Iterator<Item = &Entry> + '_ {
        self.entries
            .values()
            .filter(|entry| !self.released.contains(&entry.seq))
    }

    /// The live reservations, head first (G862: by rank, then by number).
    #[must_use]
    pub fn line(&self) -> Vec<&Entry> {
        let mut line: Vec<&Entry> = self.unreleased().collect();
        line.sort_by_key(|entry| entry.key());
        line
    }

    /// The order in line of place `seq`: its entry's, or its number's for a place not read.
    fn key_of(&self, seq: u64) -> (u64, u64) {
        self.entries.get(&seq).map_or((seq, seq), Entry::key)
    }

    /// G862: the rank a new place of `op_id` keeps, and the place it keeps it from: the rank of
    /// the operation's last place, when a check that gave no clear answer released it
    /// ([`UNKNOWN`]). A place released as a duplicate is no place the operation held. `None`
    /// when its last place was released for another reason, or it had none: it joins at the back.
    #[must_use]
    pub fn kept_rank(&self, op_id: &str) -> Option<(u64, u64)> {
        let last = self
            .entries
            .values()
            .rev()
            .filter(|entry| entry.op_id == op_id)
            .find(|entry| {
                self.release_reasons
                    .get(&entry.seq)
                    .is_some_and(|reason| reason != "duplicate")
            })?;
        (self.release_reasons.get(&last.seq).map(String::as_str) == Some(UNKNOWN))
            .then_some((last.rank, last.seq))
    }

    /// The live reservation that names `op_id`.
    #[must_use]
    pub fn of(&self, op_id: &str) -> Option<&Entry> {
        self.entries
            .values()
            .find(|entry| entry.op_id == op_id && !self.released.contains(&entry.seq))
    }

    /// A live reservation of `change` for another operation.
    #[must_use]
    pub fn of_change(&self, change: &str) -> Option<&Entry> {
        self.entries
            .values()
            .find(|entry| entry.change == change && !self.released.contains(&entry.seq))
    }

    /// The live reservations ahead of place `seq`, head first (`crate::throughput`).
    #[must_use]
    pub fn ahead_of(&self, seq: u64) -> Vec<&Entry> {
        let key = self.key_of(seq);
        let mut line = self.line();
        line.retain(|entry| entry.key() < key);
        line
    }

    /// The live reservations behind place `seq`, nearest first (`crate::throughput`).
    #[must_use]
    pub fn behind(&self, seq: u64) -> Vec<&Entry> {
        let key = self.key_of(seq);
        let mut line = self.line();
        line.retain(|entry| entry.key() > key);
        line
    }

    /// The released places, newest first, each with the reason its release names.
    pub fn releases_newest_first(&self) -> impl Iterator<Item = (&Entry, &str)> + '_ {
        self.release_reasons
            .iter()
            .rev()
            .filter_map(|(seq, reason)| Some((self.entries.get(seq)?, reason.as_str())))
    }

    /// 1 for the head, 2 for the next, … among live reservations.
    #[must_use]
    pub fn position(&self, seq: u64) -> usize {
        let key = self.key_of(seq);
        self.unreleased().filter(|entry| entry.key() <= key).count()
    }

    /// How many times `op_id` was released by a progress deadline, leaving out the places in
    /// `mid_publish`: a release created while the head was publishing is a publish retry, not
    /// a deadline release that counts toward `QUEUE_DEADLINE_EXCEEDED` (`DESIGN` § 6).
    ///
    /// Only a release whose reason is `deadline` counts. A head that could not start its check
    /// because no worker answered is released as [`UNAVAILABLE`], which never counts, so a
    /// worker outage never turns queued work into `QUEUE_DEADLINE_EXCEEDED` (§ 6). Of the
    /// places released mid-publish, only those whose refused push the head's own executor saw
    /// and saved are left out; a head that crashed before saving it still counts that place.
    #[must_use]
    pub fn deadline_releases(&self, op_id: &str, mid_publish: &[u64]) -> usize {
        self.entries
            .values()
            .filter(|entry| entry.op_id == op_id && !mid_publish.contains(&entry.seq))
            .filter(|entry| {
                self.release_reasons
                    .get(&entry.seq)
                    .is_some_and(|reason| reason == "deadline")
            })
            .count()
    }

    /// BACKLOG 326: the live places granted as an expedite, head first.
    #[must_use]
    pub fn expedites(&self) -> Vec<&Entry> {
        let mut line = self.line();
        line.retain(|entry| entry.expedite);
        line
    }

    /// BACKLOG 326: how many expedites were granted on the UTC day of `now` (Unix seconds): the
    /// places whose entry names an expedite, taken that day, less those given back as
    /// [`EXPEDITE_OVER`] (a grant that lost a race to another one).
    #[must_use]
    pub fn expedited_on_day(&self, now: u64) -> usize {
        let day = now / 86_400;
        self.granted_on_day(day).count()
    }

    /// The places granted as an expedite on UTC day `day` (days since the epoch): a place given
    /// back as [`EXPEDITE_OVER`] or as a duplicate of its operation's place was never granted.
    fn granted_on_day(&self, day: u64) -> impl Iterator<Item = &Entry> + '_ {
        self.entries
            .values()
            .filter(move |entry| entry.expedite && entry.joined / 86_400 == day)
            .filter(|entry| {
                !matches!(
                    self.release_reasons.get(&entry.seq).map(String::as_str),
                    Some(EXPEDITE_OVER | "duplicate")
                )
            })
    }

    /// BACKLOG 326: whether the expedite at place `seq`, just pushed, is over a limit counted
    /// on the places before it (two runners may grant at once): another live expedite is earlier,
    /// or `per_day` were granted earlier on the day of `now`.
    #[must_use]
    pub fn over(&self, seq: u64, per_day: u32, now: u64) -> Option<crate::expedite::Refused> {
        use crate::expedite::{MAX_LIVE, Refused};
        if self
            .expedites()
            .iter()
            .filter(|entry| entry.seq < seq)
            .count()
            >= MAX_LIVE
        {
            return Some(Refused::Live);
        }
        let earlier = self
            .granted_on_day(now / 86_400)
            .filter(|entry| entry.seq < seq)
            .count();
        (earlier >= usize::try_from(per_day).unwrap_or(usize::MAX)).then_some(Refused::Spent)
    }

    /// BACKLOG 326: whether an expedite that is not the head stands ahead of place `seq`. A
    /// change that could land from its own place past the head (G552, G703) then waits its turn,
    /// so the expedite is the next change to land.
    #[must_use]
    pub fn expedite_ahead(&self, seq: u64) -> bool {
        let key = self.key_of(seq);
        let head = self.head().map(|head| head.seq);
        self.unreleased()
            .any(|entry| entry.expedite && entry.key() < key && Some(entry.seq) != head)
    }

    /// Whether a place of `op_id` was released with `reason`.
    #[must_use]
    pub fn released_as(&self, op_id: &str, reason: &str) -> bool {
        self.entries.values().any(|entry| {
            entry.op_id == op_id
                && self
                    .release_reasons
                    .get(&entry.seq)
                    .is_some_and(|released| released == reason)
        })
    }
}

/// The most (reservation, release) pairs one retention push removes, so the host's judgement
/// of it stays bounded (§ 10a); a longer history is pruned over later passes.
pub const PRUNE_MAX: usize = 64;

impl Queue {
    /// The places retention may remove (§ 10a): whole (reservation, release) pairs below the
    /// head, never the highest pair, each one whose operation is `finished` and whose release
    /// is at `cutoff` (Unix seconds) or older, lowest first, at most [`PRUNE_MAX`]. A finished
    /// operation is never run or counted again, so its places hold nothing a later judgement
    /// reads: a deadline release of an operation still waiting keeps counting.
    #[must_use]
    pub fn prunable(&self, finished: impl Fn(&Entry) -> bool, cutoff: u64) -> Vec<u64> {
        let head = self.head().map_or(u64::MAX, |head| head.seq);
        let highest = self
            .entries
            .keys()
            .filter(|seq| self.released.contains(seq))
            .max()
            .copied();
        self.entries
            .values()
            .filter(|entry| entry.seq < head && Some(entry.seq) != highest)
            .filter(|entry| {
                self.release_commits
                    .get(&entry.seq)
                    .is_some_and(|(_, released)| *released <= cutoff)
            })
            .filter(|entry| finished(entry))
            // BACKLOG 326: an expedite's place counts toward its UTC day's budget, so it is kept
            // until that day has ended.
            .filter(|entry| {
                !entry.expedite || entry.joined / 86_400 < crate::live::unix_now() / 86_400
            })
            .map(|entry| entry.seq)
            .take(PRUNE_MAX)
            .collect()
    }
}

/// Removes the pairs `seqs` of `queue` from the remote in one atomic push, each ref under a
/// lease on the commit `queue` read, then from this repository. Returns the places removed;
/// none when `seqs` is empty.
///
/// G909 (a fleet finding, 2026-11-25: two runners of one remote removed the same pairs, and the
/// second one's push was refused on every ref, `stale info`, four times in 6 h): after a refused
/// push the remote's refs of those pairs are read once. A ref gone there was removed by another
/// runner; the push is made again for the refs that still stand at the commits `queue` read.
///
/// # Errors
///
/// The remote refused the push again, a ref there stands at another commit than `queue` read
/// (its hook, or a place taken again), or a git fault.
pub fn prune(repo: &Repo, queue: &Queue, seqs: &[u64]) -> Result<Vec<u64>, String> {
    let mut refs = Vec::new();
    let mut pruned = Vec::new();
    for seq in seqs {
        let (Some(entry), Some((release, _))) =
            (queue.entries.get(seq), queue.release_commits.get(seq))
        else {
            continue;
        };
        refs.push((format!("{QUEUE_PREFIX}{seq}"), entry.commit.clone()));
        refs.push((format!("{DONE_PREFIX}{seq}"), release.clone()));
        pruned.push(*seq);
    }
    if pruned.is_empty() {
        return Ok(pruned);
    }
    let refused =
        |message: &str| format!("the retention of queue places could not be pushed: {message}");
    if let Err(first) = delete_remote(repo, &refs) {
        let names: Vec<&str> = refs.iter().map(|(name, _)| name.as_str()).collect();
        let mut args = vec!["ls-remote", repo.remote()];
        args.extend(names);
        let listed = repo
            .git
            .run(&args)
            .map_err(|error| refused(&error.message()))?;
        let standing: BTreeMap<&str, &str> = listed
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(commit, name)| (name, commit))
            .collect();
        let mut left = Vec::new();
        for (name, commit) in &refs {
            match standing.get(name.as_str()) {
                None => {}
                Some(at) if at == commit => left.push((name.clone(), commit.clone())),
                Some(_) => return Err(refused(&first)),
            }
        }
        if !left.is_empty() {
            delete_remote(repo, &left).map_err(|error| refused(&error))?;
        }
    }
    let mut local = String::new();
    for (name, commit) in &refs {
        let _ = writeln!(local, "delete {name} {commit}");
    }
    let _ = repo
        .git
        .run_with(&["update-ref", "--stdin"], &[], Some(local.as_bytes()));
    Ok(pruned)
}

/// Deletes `refs` (name, the commit this store read) on the remote in one atomic push, each
/// under a lease on that commit. The remote's refusal as git said it.
fn delete_remote(repo: &Repo, refs: &[(String, String)]) -> Result<(), String> {
    let leases: Vec<String> = refs
        .iter()
        .map(|(name, commit)| format!("--force-with-lease={name}:{commit}"))
        .collect();
    let deletes: Vec<String> = refs.iter().map(|(name, _)| format!(":{name}")).collect();
    let mut args = vec!["push", "-q", "--atomic"];
    args.extend(leases.iter().map(String::as_str));
    args.push(repo.remote());
    args.extend(deletes.iter().map(String::as_str));
    repo.git
        .run(&args)
        .map(|_| ())
        .map_err(|error| error.message())
}

pub(crate) fn commit(
    git: &Git,
    signer: Option<&Signer>,
    file: &str,
    body: &Value,
    message: &str,
) -> Result<String, String> {
    let mut text = serde_json::to_string_pretty(body).map_err(|error| error.to_string())?;
    text.push('\n');
    let blob = git
        .run_with(
            &["hash-object", "-w", "--stdin"],
            &[],
            Some(text.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let entry = format!("100644 blob {blob}\t{file}\n");
    let tree = git
        .run_with(&["mktree"], &[], Some(entry.as_bytes()))
        .map_err(|error| error.message())?;
    let mut args: Vec<String> = Vec::new();
    if let Some(signer) = signer {
        args.extend(signer.config_args());
    }
    args.extend(["commit-tree".to_owned(), tree]);
    args.push(
        if signer.is_some() {
            "-S"
        } else {
            "--no-gpg-sign"
        }
        .to_owned(),
    );
    args.extend(["-m".to_owned(), message.to_owned()]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let identity: Vec<(String, String)> = signer.map_or_else(
        || {
            RECORD_IDENTITY
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        },
        Signer::identity,
    );
    let envs: Vec<(&str, &str)> = identity
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    git.run_with(&args, &envs, None)
        .map_err(|error| error.message())
}

/// Joins the queue: creates the next reservation on the remote, trying the next number when
/// another joiner took it. Returns the sequence number: the live place the operation already
/// holds, when a fresh read shows one (G866), and no reservation is pushed. G862: an operation
/// whose last place a check that gave no clear answer released keeps that place's rank
/// ([`Queue::kept_rank`], read from the queue refs this store holds): its entry names the rank
/// and the place it follows.
///
/// # Errors
///
/// The remote refuses every attempt, or a git fault.
pub fn join(
    repo: &Repo,
    signer: Option<&Signer>,
    op_id: &str,
    change: &str,
) -> Result<u64, String> {
    join_as(repo, signer, op_id, change, None)
}

/// [`join`], as an expedite when `grant` is given (BACKLOG 326): the entry names the grant's
/// rank, the place it follows and the ask, so the place ranks right behind that head.
///
/// # Errors
///
/// The remote refuses every attempt, or a git fault.
pub fn join_as(
    repo: &Repo,
    signer: Option<&Signer>,
    op_id: &str,
    change: &str,
    grant: Option<&Grant>,
) -> Result<u64, String> {
    join_riding(repo, signer, op_id, change, grant, None).map(|joined| joined.seq)
}

/// G1012: what rides a join's first push of its place ([`join_riding`]): `--force-with-lease`
/// options and refspecs, pushed in one atomic push with the place.
#[derive(Debug, Default)]
pub struct Riders {
    pub leases: Vec<String>,
    pub refspecs: Vec<String>,
}

/// G1012: what a join's first push carries with the place it tries, given that place's number;
/// `None` carries nothing. Asked once, for the first push alone.
pub type Ride<'a> = &'a mut dyn FnMut(u64) -> Result<Option<Riders>, String>;

/// A place [`join_riding`] holds.
#[derive(Debug)]
pub struct Joined {
    /// The place.
    pub seq: u64,
    /// The queue as the join last read it from the remote, holding the place.
    pub queue: Queue,
    /// Whether what rode went in the push that took the place.
    pub rode: bool,
}

/// Pushes `reservation` to place `name`, create-only (G198: a lease that expects no ref), with
/// `riders` in the same atomic push (G1012). Says whether the remote took it.
fn push_place(repo: &Repo, name: &str, reservation: &str, riders: Option<&Riders>) -> bool {
    let lease = format!("--force-with-lease={name}:");
    let place = format!("{reservation}:{name}");
    let mut args = vec!["push", "-q"];
    if riders.is_some() {
        args.push("--atomic");
    }
    args.push(&lease);
    if let Some(riders) = riders {
        args.extend(riders.leases.iter().map(String::as_str));
    }
    args.extend([repo.remote(), place.as_str()]);
    if let Some(riders) = riders {
        args.extend(riders.refspecs.iter().map(String::as_str));
    }
    repo.git.run(&args).is_ok()
}

/// [`join_as`], with `ride` in the first push of a place (G1012, BACKLOG 434; a fleet
/// measurement, 2026-12-02: a push to the fleet's host took about 7 s whatever it carried, and a
/// join took two, its place and then its change's `queued` record). A first push the remote
/// refuses leaves the later tries to push the place alone, as before; the caller pushes what
/// would have ridden. The queue the join read after its push comes back with the place, so the
/// caller need not read the remote again.
///
/// # Errors
///
/// The remote refuses every attempt, `ride` fails, or a git fault.
pub fn join_riding(
    repo: &Repo,
    signer: Option<&Signer>,
    op_id: &str,
    change: &str,
    grant: Option<&Grant>,
    mut ride: Option<Ride<'_>>,
) -> Result<Joined, String> {
    let mut entry = json!({"op_id": op_id, "change": change});
    if let Some(grant) = grant {
        entry["rank"] = json!(grant.rank);
        entry["after"] = json!(grant.after);
        entry["expedite"] = grant.expedite.clone();
    } else if let Some((rank, after)) = Queue::local(&repo.git)?.kept_rank(op_id) {
        entry["rank"] = json!(rank);
        entry["after"] = json!(after);
    }
    let reservation = commit(
        &repo.git,
        signer,
        "entry.json",
        &entry,
        &format!("reserve {op_id}"),
    )?;
    for _ in 0..20 {
        let queue = Queue::read(repo)?;
        // G866 (a fleet measurement, 2026-11-23: in one hour 27 of 60 places were released as
        // duplicates, reserved up to 37 s after the operation's first place): a visit decides to
        // join on its pass's read of the queue, up to [`crate::repo::PASS_READS`] old, so a place
        // another runner reserved since is the operation's, and none is pushed.
        if let Some(held) = queue.of(op_id) {
            let seq = held.seq;
            return Ok(Joined {
                seq,
                queue,
                rode: false,
            });
        }
        // BACKLOG 326: a grant stands right behind one head; once that head left the line it
        // names no place, and the host would refuse it on every push.
        if let Some(grant) = grant
            && queue.head().map(Entry::key) != Some((grant.rank, grant.after))
        {
            return Err(format!(
                "{op_id}'s expedite stood behind place {}, which is no longer the head",
                grant.after
            ));
        }
        let above = queue
            .entries
            .keys()
            .chain(queue.released.iter())
            .max()
            .map_or(1, |last| last + 1);
        let name = format!("{QUEUE_PREFIX}{above}");
        let riders = match ride.take() {
            Some(ride) => ride(above)?,
            None => None,
        };
        if push_place(repo, &name, &reservation, riders.as_ref()) {
            let _ = repo.git.run(&["update-ref", &name, &reservation]);
            // Two executors that queue one operation at once both reserve a place. The later
            // one always sees the earlier, since its number is above it, and releases its own,
            // so the operation holds one place (§ 6).
            let queue = Queue::read(repo)?;
            if let Some(earlier) = queue
                .entries
                .values()
                .find(|entry| {
                    entry.op_id == op_id
                        && entry.seq < above
                        && !queue.released.contains(&entry.seq)
                })
                .map(|entry| entry.seq)
            {
                release(repo, signer, above, op_id, "duplicate")?;
                return Ok(Joined {
                    seq: earlier,
                    queue: Queue::read(repo)?,
                    rode: riders.is_some(),
                });
            }
            return Ok(Joined {
                seq: above,
                queue,
                rode: riders.is_some(),
            });
        }
    }
    Err(format!(
        "{op_id} could not reserve a place in the merge queue"
    ))
}

/// Whether operation `op_id` was requested after operation `than` of the same change: a
/// change numbers its operations `<change id>.<n>` in the order they were requested (G567).
#[must_use]
pub fn newer(op_id: &str, than: &str) -> bool {
    let number = |op_id: &str| {
        op_id
            .rsplit_once('.')
            .and_then(|(_, n)| n.parse::<u64>().ok())
    };
    number(op_id) > number(than)
}

/// Replaces a non-head entry in place with a newer operation of the same change (§ 6), and says
/// whether it did. A place released since the caller read the queue is never replaced (G424, a
/// fleet finding, 2026-10-27: a revision written onto a place released as published was retaken
/// every pass for ten hours); the newer operation joins at its own turn instead. The lease
/// guards only the entry's ref, so its release is read on the remote just before the push.
///
/// # Errors
///
/// The remote refuses it, or a git fault.
pub fn replace(
    repo: &Repo,
    signer: Option<&Signer>,
    entry: &Entry,
    op_id: &str,
) -> Result<bool, String> {
    let released = format!("{DONE_PREFIX}{}", entry.seq);
    let listed = repo
        .git
        .run(&["ls-remote", repo.remote(), &released])
        .map_err(|error| error.message())?;
    if !listed.trim().is_empty() {
        return Ok(false);
    }
    // BACKLOG 326, G862: the newer operation keeps the place's rank, the place it follows and
    // its expedite, so a revision never loses the turn its place held.
    let mut replacing = json!({"op_id": op_id, "change": entry.change, "replaces": entry.op_id});
    if let Some(old) = entry_json(&repo.git, &entry.commit, "entry.json")? {
        for key in KEPT_ON_REPLACE {
            if let Some(value) = old.get(key) {
                replacing[key] = value.clone();
            }
        }
    }
    let reservation = commit(
        &repo.git,
        signer,
        "entry.json",
        &replacing,
        &format!("replace {} with {op_id}", entry.op_id),
    )?;
    let name = format!("{QUEUE_PREFIX}{}", entry.seq);
    repo.git
        .run(&[
            "push",
            "-q",
            &format!("--force-with-lease={name}:{}", entry.commit),
            repo.remote(),
            &format!("{reservation}:{name}"),
        ])
        .map(|_| true)
        .map_err(|error| error.message())
}

/// The keys of an entry a newer operation's replacement carries as they were (BACKLOG 326,
/// G862): the host refuses a replacement that changes one.
pub const KEPT_ON_REPLACE: [&str; 3] = ["rank", "after", "expedite"];

/// The release commit for `seq`, to create in an atomic push (with a publication) or alone.
///
/// # Errors
///
/// A git fault.
pub fn release_commit(
    git: &Git,
    signer: Option<&Signer>,
    seq: u64,
    op_id: &str,
    reason: &str,
) -> Result<String, String> {
    commit(
        git,
        signer,
        "release.json",
        &json!({"seq": seq, "op_id": op_id, "reason": reason}),
        &format!("release {seq}: {reason}"),
    )
}

/// Releases `seq` on its own: any outcome of the head other than publishing.
///
/// G901 (a fleet finding, 2026-11-25: a runner released a place for the operation it had run, 43
/// minutes after a newer revision of the change took that place, and the release refused the
/// atomic push of a batch of eleven that held the place): a place is released only for the
/// operation it names. A place this store reads as another operation's, or reads no entry for,
/// is left alone. The push leases the place's entry with its release, so a place another
/// operation took since this store read it is left alone too.
///
/// # Errors
///
/// The place is still this operation's and its release could not be pushed (someone released
/// it first is fine and not an error), or a git fault.
pub fn release(
    repo: &Repo,
    signer: Option<&Signer>,
    seq: u64,
    op_id: &str,
    reason: &str,
) -> Result<(), String> {
    let entry_name = format!("{QUEUE_PREFIX}{seq}");
    let Some(entry) = repo
        .git
        .ref_target(&entry_name)
        .map_err(|error| error.message())?
    else {
        return Ok(());
    };
    if !names_op(&repo.git, &entry, op_id)? {
        return Ok(());
    }
    let release = release_commit(&repo.git, signer, seq, op_id, reason)?;
    let name = format!("{DONE_PREFIX}{seq}");
    if repo
        .git
        .run(&[
            "push",
            "-q",
            "--atomic",
            // G198: a release is create-only, so a lease expects no ref.
            &format!("--force-with-lease={name}:"),
            // G901: the entry is pushed as this store read it, so the push changes nothing on it
            // and is refused when the remote's entry is another.
            &format!("--force-with-lease={entry_name}:{entry}"),
            repo.remote(),
            &format!("{release}:{name}"),
            &format!("{entry}:{entry_name}"),
        ])
        .is_ok()
    {
        // G862: this store knows its own release at once, as `join` knows its own place, so a
        // place taken again here keeps the rank the release gives.
        let _ = repo.git.run(&["update-ref", &name, &release]);
        return Ok(());
    }
    // Released by someone else first, or taken by another operation since: the queue moves on
    // either way.
    let queue = Queue::read(repo)?;
    if queue.released.contains(&seq)
        || queue
            .entries
            .get(&seq)
            .is_none_or(|entry| entry.op_id != op_id)
    {
        return Ok(());
    }
    Err(format!(
        "the release of queue entry {seq} could not be pushed"
    ))
}

/// G901: whether the entry commit `entry` names `op_id` as the operation that holds its place.
fn names_op(git: &Git, entry: &str, op_id: &str) -> Result<bool, String> {
    Ok(entry_json(git, entry, "entry.json")?
        .is_some_and(|json| json["op_id"].as_str() == Some(op_id)))
}

#[cfg(test)]
mod tests {
    use super::{Entry, Queue, committer_time, live_count};

    #[test]
    fn the_remote_depth_counts_the_places_no_release_names() {
        // GIVEN a listing of places 7, 9 and 10, a release of 7 and of 8, and a name that holds
        // no place number
        let listed = "a\trefs/bay/queue/7\nb\trefs/bay/queue/9\nc\trefs/bay/queue/10\n\
                      d\trefs/bay/queue-done/7\ne\trefs/bay/queue-done/8\nf\trefs/bay/queue/x\n";
        // WHEN its depth is counted THEN it is places 9 and 10
        assert_eq!(live_count(listed), 2);
        // AND an empty listing is an empty line
        assert_eq!(live_count(""), 0);
    }

    #[test]
    fn a_commit_time_is_the_time_its_committer_line_names() {
        // GIVEN a commit whose author, committer and message name three times
        let commit = b"tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor A Name <a@a> 100 +0000\ncommitter C Name <c@c> 200 -0130\n\ncommitter x <x@x> 300 +0000\n";
        // WHEN its time is read THEN it is the committer line's
        assert_eq!(committer_time(commit), 200);
        // AND a commit text with no committer line reads as 0, as `%(committerdate:unix)` gives
        assert_eq!(
            committer_time(b"tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n\nno committer\n"),
            0
        );
    }

    /// Places `1..=places`, the first `released` of them released at time 10.
    fn queue(places: u64, released: u64) -> Queue {
        let mut queue = Queue::default();
        for seq in 1..=places {
            queue.entries.insert(
                seq,
                Entry {
                    seq,
                    commit: format!("r{seq}"),
                    op_id: format!("c{seq}.1"),
                    change: format!("c{seq}"),
                    rank: seq,
                    expedite: false,
                    joined: 0,
                },
            );
            if seq <= released {
                queue.released.insert(seq);
                queue.release_commits.insert(seq, (format!("d{seq}"), 10));
            }
        }
        queue
    }

    /// § 10a: retention takes whole pairs below the head, never the highest pair, only of a
    /// finished operation, and only once its release is old enough.
    #[test]
    fn retention_keeps_the_highest_pair_the_head_and_what_is_not_finished() {
        let held = queue(6, 4);
        assert_eq!(held.head().map(|head| head.seq), Some(5));
        assert_eq!(held.prunable(|_| true, 10), vec![1, 2, 3]);
        assert_eq!(held.prunable(|entry| entry.seq != 2, 10), vec![1, 3]);
        assert_eq!(held.prunable(|_| true, 9).len(), 0);
        // With no head, every pair but the highest.
        assert_eq!(queue(3, 3).prunable(|_| true, 10), vec![1, 2]);
    }

    /// G862: an operation whose place a check that gave no clear answer released keeps that
    /// place's rank when it takes a place again, and only then; a duplicate is no place it held.
    #[test]
    fn a_place_taken_again_after_no_clear_answer_keeps_its_rank() {
        let mut held = queue(3, 1);
        held.release_reasons.insert(1, super::UNKNOWN.to_owned());
        assert_eq!(held.kept_rank("c1.1"), Some((1, 1)));
        assert_eq!(held.kept_rank("c2.1"), None);
        for (seq, rank) in [(4, 1), (5, 5)] {
            held.entries.insert(
                seq,
                Entry {
                    seq,
                    commit: format!("r{seq}"),
                    op_id: "c1.1".to_owned(),
                    change: "c1".to_owned(),
                    rank,
                    expedite: false,
                    joined: 0,
                },
            );
        }
        held.released.insert(5);
        held.release_reasons.insert(5, "duplicate".to_owned());
        assert_eq!(held.head().map(|head| head.seq), Some(4));
        let line: Vec<u64> = held.line().iter().map(|entry| entry.seq).collect();
        assert_eq!(line, vec![4, 2, 3]);
        assert_eq!((held.position(4), held.position(2)), (1, 2));
        let ahead: Vec<u64> = held.ahead_of(2).iter().map(|entry| entry.seq).collect();
        assert_eq!(ahead, vec![4]);
        let behind: Vec<u64> = held.behind(4).iter().map(|entry| entry.seq).collect();
        assert_eq!(behind, vec![2, 3]);
        held.release_reasons.insert(1, "deadline".to_owned());
        assert_eq!(held.kept_rank("c1.1"), None);
    }
}
