//! An executor's presence, `refs/bay/executor/<executor>` (G67; fleet-rollout-analysis F6).
//!
//! An executor that is down cannot otherwise be seen: agents on other boxes see no process, and
//! an idle executor writes nothing else to the remote. So each `bay runner run` pass publishes
//! one small record of itself: one parentless commit whose tree is `presence.json` alone (schema
//! `bay.executor/1`), replacing the ref's last one as a live summary does (`crate::live`). It
//! names the executor, its machine (`bay.machine`, never a pid), the producer it writes evidence
//! as (`bay.producerName`, when it names one: G807), its bay and Git versions, the
//! check environments the box serves (`bay.checkEnvironment`), the time the pass began, the
//! cadence its live window is counted in (`cadence_s`), the operation whose lease
//! it holds as it writes, if any (`holding`, G1029), and the live queue depth it saw. Under a key
//! registry it is signed by the executor key, and the host hook takes it only from the executor it
//! is named for.
//!
//! A looping executor writes it at most once per heartbeat (`[runner] heartbeat_s`), and one with
//! nothing to do each heartbeat and a half (G1413, [`calm_after`]). A write
//! costs a fixed number of git spawns (one config read, four plumbing calls, one push) whatever
//! the queue or the history holds, and a pass within a heartbeat of the last write spawns none.
//! The write is best effort: a failure never stops the executor, and its outcome is kept in
//! `<git-common-dir>/bay/presence-push.json`, which `bay doctor --role runner` shows. A pass
//! writes it on a thread of its own and goes on at once: one write at a time.
//!
//! A reader judges a presence by its age: the larger of its age on the reader's clock since the
//! fetch that first brought it, and its own time against the reader's clock. So a presence first
//! fetched long after it was written never reads as fresh; a skewed clock can only make it read
//! older, and a stale presence is a warning, never a refusal. It is stale past three of its own
//! cadences or the takeover window, whichever is longer, plus the progress deadline while it
//! names an operation it holds, since an executor inside an operation writes nothing.
//!
//! G1193: a week after its own last pass a presence is dropped ([`DROPPED_AFTER_S`]). The
//! host's hook takes a delete of it from any writer and refuses one of a younger presence, and
//! each runner, at most once an hour, deletes on the remote the other runners' presences it holds
//! that are that old, by compare-and-swap on the value it read ([`drop_gone`]). A runner that
//! comes back writes its presence again at its next pass.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::config::Config;
use crate::git::{Git, GitError};
use crate::registry::{KeyClass, Registry};
use crate::repo::Repo;
use crate::signing::Keys;

pub const PRESENCE_PREFIX: &str = crate::names::EXECUTOR;
pub const PRESENCE_SCHEMA: &str = "bay.executor/1";
pub const PRESENCE_FILE: &str = "presence.json";
/// The largest `presence.json` the host accepts and a reader reads.
pub const PRESENCE_MAX_BYTES: u64 = 4 * 1024;
/// How many of its own cadences a presence may miss before it is stale.
const STALE_CADENCES: u64 = 3;
/// G995 (seen 2026-11-30: a runner drained and disabled the day before
/// kept its presence on the remote, and with it 28 of its store's 256 compaction shards, which the
/// live runners took last): how long after its own last pass a presence reads as retired, a day,
/// far over any pass, hold or takeover window. A runner gone for good leaves its presence until it
/// is dropped a week on ([`DROPPED_AFTER_S`]); once it is retired, `bay status --all` lists it
/// apart (`retired_runners`) and compaction gives it no shard.
pub const RETIRED_AFTER_S: u64 = 24 * 3600;
/// G1193: how long after its own last pass a presence is dropped ([`dropped`]): a week, far past
/// [`RETIRED_AFTER_S`], so only a runner gone for good loses it.
pub const DROPPED_AFTER_S: u64 = 7 * 24 * 3600;
/// G1193: the least time between two looks of a runner for presences to drop, on its clock.
const DROP_EVERY_S: u64 = 3600;
/// The file the last look's time and outcome are kept in, under `<git-common-dir>/bay/`.
const DROP_FILE: &str = "presence-drop.json";
/// The file the last write's outcome is kept in, under `<git-common-dir>/bay/`.
const OUTCOME_FILE: &str = "presence-push.json";

/// Test builds honour `BAY_TEST_PRESENCE_CLOCK_SKEW_S`; a release build never does.
use crate::version::TEST_HOOKS;

#[must_use]
pub fn presence_ref(executor: &str) -> String {
    format!("{PRESENCE_PREFIX}{executor}")
}

/// The reader's clock for presence ages: this machine's, or in a test build moved forward by
/// `BAY_TEST_PRESENCE_CLOCK_SKEW_S` seconds, so G67 reads a presence as a later reader would.
#[must_use]
pub fn reader_now() -> u64 {
    let skew = std::env::var("BAY_TEST_PRESENCE_CLOCK_SKEW_S")
        .ok()
        .filter(|_| TEST_HOOKS)
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(0);
    crate::live::unix_now().saturating_add(skew)
}

/// G981: the post pieces a runner runs, one `{environment, kind, checks, since}` each, as its
/// post work keeps them (`crate::executor::post::Post::posting`) and its presence says them, so
/// the post election (`crate::bisect`) passes a check to a runner free in its environment.
pub type Posting = Arc<std::sync::Mutex<Vec<Value>>>;

/// What a running executor keeps between passes for its presence: what does not change while
/// it runs, when it last wrote, and how that write went.
pub struct Beat {
    git: Option<String>,
    interval_s: u64,
    last: Option<Instant>,
    /// G981: the runner's post pieces, which each write says.
    posting: Option<Posting>,
    /// G1241: the post pieces the last write said.
    said: Vec<Value>,
    /// G1241: the environments where another runner plans post work too, as the pass that
    /// started the runner's pieces read them ([`Self::watched`]).
    watched: BTreeSet<String>,
    /// G1413: whether the last write said that there was nothing to do ([`calm`]).
    calm: bool,
    /// The last write's outcome, for `--once`'s detail.
    pub outcome: Option<Value>,
    /// The write [`Self::publish_beside`] started, until its outcome is taken.
    beside: Option<JoinHandle<Value>>,
}

impl Beat {
    /// `git` is the Git version the executor runs, read once at start; `interval` its wait
    /// between passes.
    #[must_use]
    pub const fn new(git: Option<String>, interval: Duration) -> Self {
        Self {
            git,
            interval_s: interval.as_secs(),
            last: None,
            posting: None,
            said: Vec::new(),
            watched: BTreeSet::new(),
            calm: false,
            outcome: None,
            beside: None,
        }
    }

    /// G981: each write of the presence says the post pieces `posting` holds, so the post
    /// election (`crate::bisect`) passes a check to a runner free in its environment.
    ///
    /// G1241 (a fleet measurement, 2026-12-18: in 7 days, 374 post checks ran on one tip on two
    /// runners, 228 of them at once, 156 of those starting within 15 s of each other): a peer read
    /// a piece only at this runner's next beat, up to a heartbeat and a pass after it started or
    /// ended. A runner whose long piece had just ended still read busy, so its peer took the
    /// check, and the freed runner, which had not read that yet, took it too. A piece that starts
    /// or ends now makes a write due: the pass that starts it writes beside it, and one that ends
    /// ends the wait between passes ([`Self::owes_an_end`]). G860 still holds: no write on a
    /// piece's own path, and one write at a time, beside the pass; and a piece that
    /// starts where no other runner plans post work ([`Self::watched`]) makes no write due, so a
    /// runner alone in its environments pushes its presence no more often for it.
    #[must_use]
    pub fn posting(mut self, posting: Posting) -> Self {
        self.posting = Some(posting);
        self
    }

    /// G981: the post pieces now, as the presence says them.
    fn pieces(&self) -> Vec<Value> {
        self.posting
            .as_ref()
            .and_then(|posting| posting.lock().ok().map(|pieces| pieces.clone()))
            .unwrap_or_default()
    }

    /// Whether the last write is less than one heartbeat old.
    fn fresh(&self, heartbeat: Duration) -> bool {
        self.last.is_some_and(|last| last.elapsed() < heartbeat)
    }

    /// G1241: `environments` are where another runner plans post work too ([`served_by_others`]),
    /// read by the pass that starts the runner's pieces.
    pub fn watched(&mut self, environments: BTreeSet<String>) {
        self.watched = environments;
    }

    /// Whether a write is due: the last is a heartbeat old, or G1241, a post piece it said has
    /// ended, or one has started where another runner plans post work too.
    fn due(&self, heartbeat: Duration) -> bool {
        if !self.fresh(heartbeat) {
            return true;
        }
        let now = self.pieces();
        ended(&self.said, &now)
            || now.iter().any(|piece| {
                !self.said.contains(piece)
                    && piece["environment"]
                        .as_str()
                        .is_some_and(|environment| self.watched.contains(environment))
            })
    }

    /// G1413 (a measurement of one server, 2026-12-30: 50 Git processes started a second, about 5
    /// of them for the pushes of idle runners' presences): as [`Self::due`], but a write that says
    /// again that there is nothing to do waits [`calm_after`]. An operation, a waiting change and a
    /// post piece are due as before, and so is a write after one that did not reach the remote. A
    /// changed setting of this box, such as its environments, is said at the next write.
    fn due_with(
        &self,
        (heartbeat, takeover): (Duration, Duration),
        holding: Option<&str>,
        queue_depth: usize,
    ) -> bool {
        let reached = self
            .outcome
            .as_ref()
            .is_some_and(|outcome| outcome["pushed"] == true);
        let again = self.calm && reached && calm(holding, queue_depth, &self.pieces());
        self.due(if again {
            calm_after(heartbeat, Duration::from_secs(self.interval_s), takeover)
        } else {
            heartbeat
        })
    }

    /// G1241: whether a post piece the last write said has ended since, and no write runs beside
    /// the runner now: the wait between passes ends for it, so the next pass's beat says so. A
    /// piece that starts is said by the pass that starts it.
    #[must_use]
    pub fn owes_an_end(&self) -> bool {
        if self
            .beside
            .as_ref()
            .is_some_and(|write| !write.is_finished())
        {
            return false;
        }
        ended(&self.said, &self.pieces())
    }

    /// Beats every heartbeat on a thread of its own while `work` runs, so a runner in one long
    /// check never reads as gone (the 0.5.1 acceptance finding): the thread beats first, as
    /// `work` begins, when a heartbeat passed since the last beat, and once a heartbeat after
    /// that until `work` ends. `beside` runs on that thread too ([`Self::meanwhile`]).
    ///
    /// G789 (a fleet measurement, 2026-11-18: a push is 3 to 8 s at load): the first beat goes
    /// beside `work`, never ahead of it, so a runner that takes the next head after a landing
    /// starts its visit at once. G1029: a beat names `holding` only while this process holds
    /// its lease ([`named`]). G1236: a beat names the depth of the line as the remote holds it
    /// then ([`Self::depth`]); `queue_depth` only until a read of it answers.
    pub fn during<T>(
        &mut self,
        repo: &Repo,
        holding: &str,
        queue_depth: usize,
        beside: &mut (dyn FnMut() + Send),
        work: impl FnOnce() -> T,
    ) -> T {
        self.beating(repo, (holding, queue_depth), true, beside, work)
    }

    /// Beats once a heartbeat on a thread of its own while `work` runs, never before it, so work
    /// that ends within a heartbeat writes nothing: a pass's post work, which mostly finds
    /// nothing to run, never renames the operation the presence names (G423). The same thread
    /// calls `beside` after each beat, until `work` ends: S1, the runner places the changes
    /// submitted meanwhile (`crate::executor`), never waiting for its work to end.
    pub fn meanwhile<T>(
        &mut self,
        repo: &Repo,
        holding: &str,
        queue_depth: usize,
        beside: &mut (dyn FnMut() + Send),
        work: impl FnOnce() -> T,
    ) -> T {
        self.beating(repo, (holding, queue_depth), false, beside, work)
    }

    /// [`Self::during`] (`first`: the thread beats as `work` begins, when one is due) and
    /// [`Self::meanwhile`] (it beats only once a heartbeat has passed since `work` began).
    fn beating<T>(
        &mut self,
        repo: &Repo,
        (holding, queue_depth): (&str, usize),
        first: bool,
        beside: &mut (dyn FnMut() + Send),
        work: impl FnOnce() -> T,
    ) -> T {
        let mut ticker = Self {
            git: self.git.clone(),
            interval_s: self.interval_s,
            last: if first {
                self.last
            } else {
                Some(Instant::now())
            },
            posting: self.posting.clone(),
            said: self.said.clone(),
            watched: self.watched.clone(),
            calm: self.calm,
            outcome: None,
            beside: None,
        };
        // A write the pass started beside it ends on this thread, never on the path
        // of `work`; the thread beats after it. 277b: one that outlasts `work` is left beside the
        // runner, so the pass ends with its work and the next beat or [`Self::settle`] takes it.
        // G984: the thread ends when `work` panics too, so a panic never leaves this executor's
        // presence beating, fresh and holding, beside a pass that does nothing.
        let mut started = self.beside.take();
        let set_out = ticker.last;
        let out = crate::working::with_beside(
            |done| {
                if !ended_before(&mut started, &mut ticker.outcome, done) {
                    return;
                }
                let (began, mut depth) = (Instant::now(), queue_depth);
                if first {
                    ticker.publish(repo, named(holding, first), depth);
                }
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(250));
                    depth = ticker.depth(repo, depth, began);
                    ticker.publish(repo, named(holding, first), depth);
                    if !done.load(std::sync::atomic::Ordering::SeqCst) {
                        beside();
                    }
                }
            },
            work,
        );
        self.beside = started;
        // G779: a beat the thread made is this executor's last write, so the next operation's
        // beat waits its heartbeat from it rather than pushing again at once.
        if ticker.outcome.is_some() {
            // The thread may only have taken an earlier write's outcome.
            if ticker.last != set_out {
                self.last = ticker.last;
            }
            self.said = ticker.said;
            self.calm = ticker.calm;
            self.outcome = ticker.outcome;
        }
        out
    }

    /// G1236: the depth a beat that is due names, the live places the remote holds now
    /// ([`crate::queue::Queue::depth_remote`]); `last` when the read fails or [`reads_depth`]
    /// says no.
    fn depth(&self, repo: &Repo, last: usize, began: Instant) -> usize {
        let heartbeat = repo.config.heartbeat();
        if !reads_depth(self.fresh(heartbeat), began.elapsed(), heartbeat) {
            return last;
        }
        crate::queue::Queue::depth_remote(repo).unwrap_or(last)
    }

    /// Writes this executor's presence and pushes it, unless the last write is less than one
    /// heartbeat old and said the post pieces as they are now (G1241). Best effort: the outcome
    /// goes to [`Self::outcome`] and the outcome file.
    pub fn publish(&mut self, repo: &Repo, holding: Option<&str>, queue_depth: usize) {
        let limits = (repo.config.heartbeat(), repo.config.takeover());
        if !self.due_with(limits, holding, queue_depth) {
            return;
        }
        self.last = Some(Instant::now());
        let keys = Keys::load(&repo.git);
        let record = self.record(repo, &keys, holding, queue_depth);
        self.said = said(&record);
        self.calm = calm(holding, queue_depth, &self.said);
        self.outcome = Some(written(repo, &keys, &record));
    }

    /// (A fleet measurement, 2026-11-24: an idle pass pushed its presence on its
    /// own path, 4.8 to 6.1 s of a pass of about 15 s): as [`Self::publish`], but the write and
    /// its push run on a thread of their own, so the pass goes on at once. While one runs, none
    /// starts. The next beat takes its outcome ([`Self::during`], [`Self::meanwhile`]), or
    /// [`Self::settle`] does.
    pub fn publish_beside(
        &mut self,
        shared: &Arc<Repo>,
        holding: Option<&str>,
        queue_depth: usize,
    ) {
        if self.beside.as_ref().is_some_and(JoinHandle::is_finished) {
            self.settle();
        }
        let limits = (shared.config.heartbeat(), shared.config.takeover());
        if self.beside.is_some() || !self.due_with(limits, holding, queue_depth) {
            return;
        }
        self.last = Some(Instant::now());
        let keys = Keys::load(&shared.git);
        let record = self.record(shared, &keys, holding, queue_depth);
        self.said = said(&record);
        self.calm = calm(holding, queue_depth, &self.said);
        let repo = Arc::clone(shared);
        self.beside = Some(std::thread::spawn(move || written(&repo, &keys, &record)));
    }

    /// Waits for the write [`Self::publish_beside`] started and takes its outcome: before
    /// `--once` reports it, and before the process ends or runs another binary.
    pub fn settle(&mut self) {
        if let Some(outcome) = self.beside.take().and_then(|write| write.join().ok()) {
            self.outcome = Some(outcome);
        }
    }

    /// G1030: `stale_after_s` is the bar [`age`] applies to this record under this runner's
    /// config. bay's own readers judge by their own config; a reader outside bay reads the field.
    fn record(&self, repo: &Repo, keys: &Keys, holding: Option<&str>, queue_depth: usize) -> Value {
        let served = crate::check::Served::read(&repo.git);
        let mut record = json!({
            "schema": PRESENCE_SCHEMA,
            "executor": keys.executor_name,
            "machine": crate::live::machine(&repo.git).ok(),
            "producer": named_producer(keys),
            "bay": crate::version::BAY,
            "git": self.git,
            "environments": {
                "source": served.source(),
                "declared": served.declared(),
                "single_machine": crate::check::single_machine(&repo.git),
            },
            "at": crate::clock::now_rfc3339(),
            "cadence_s": self.interval_s.max(repo.config.heartbeat().as_secs()),
            "holding": holding,
            "queue_depth": queue_depth,
            "posting": self.pieces(),
        });
        // G1139: the checks of the policy at trunk this runner does not run, so an election
        // leaves them to another runner.
        let trunk = format!(
            "refs/remotes/{}/{}",
            repo.config.remote(),
            repo.config.trunk()
        );
        let lacking = crate::policy::load_at(&repo.git, &trunk)
            .ok()
            .flatten()
            .map(|policy| served.lacking(&policy))
            .unwrap_or_default();
        if !lacking.is_empty() {
            record["environments"]["lacking"] = json!(lacking);
        }
        record["stale_after_s"] = json!(stale_after_s(
            &record,
            repo.config.takeover().as_secs(),
            repo.config.progress_deadline().as_secs()
        ));
        record
    }
}

/// G1413: whether a write says that there is nothing to do: no operation held, an empty line and no
/// post piece.
const fn calm(holding: Option<&str>, queue_depth: usize, pieces: &[Value]) -> bool {
    holding.is_none() && queue_depth == 0 && pieces.is_empty()
}

/// G1413: how long after a write that said there is nothing to do the next one that says so is due:
/// a heartbeat and a half, which a runner that looks once a heartbeat meets at every second look.
/// Its presence stays live for the same time as before ([`live_window_s`]), so a runner that stops
/// is missed no later. Where that window, or the age it reads stale at ([`stale_after_s`]), would not
/// outlast one lost write, a heartbeat, as before. A reader behind an origin that sends presences on
/// late (`crate::origin`) can still miss it for some seconds after a lost write.
fn calm_after(heartbeat: Duration, interval: Duration, takeover: Duration) -> Duration {
    let calm = heartbeat + heartbeat / 2;
    // The runner looks once an interval, so a write can come that much later than it is due.
    let cadence = heartbeat.as_secs().max(interval.as_secs());
    let stale = STALE_CADENCES
        .saturating_mul(cadence)
        .max(takeover.as_secs());
    let window = Duration::from_secs(live_window_of(cadence).min(stale));
    if (calm + interval) * 2 <= window {
        calm
    } else {
        heartbeat
    }
}

/// G1029: what a beat names as its `holding`. In a visit ([`Beat::during`]), the visit's
/// operation only while this process holds its lease ([`crate::lease::holds`]): a visit of an
/// operation another runner holds, or one this runner waits for, names none. In post work
/// ([`Beat::meanwhile`]), its name, always.
fn named(holding: &str, visit: bool) -> Option<&str> {
    (!visit || crate::lease::holds(holding)).then_some(holding)
}

/// Waits for the write `started` while `done` is unset, and takes its outcome
/// into `outcome`. False when `done` came first: the write still runs and stays in `started`.
fn ended_before(
    started: &mut Option<JoinHandle<Value>>,
    outcome: &mut Option<Value>,
    done: &std::sync::atomic::AtomicBool,
) -> bool {
    while let Some(write) = started.as_ref() {
        if write.is_finished() {
            if let Some(kept) = started.take().and_then(|write| write.join().ok()) {
                *outcome = Some(kept);
            }
            return true;
        }
        if done.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Writes `record` as this executor's presence and pushes it; keeps and gives the outcome. G1193:
/// then drops the other runners' presences a week past their last pass ([`drop_gone`]).
fn written(repo: &Repo, keys: &Keys, record: &Value) -> Value {
    let outcome = write(repo, keys, record).and_then(|(name, commit)| push(repo, &name, &commit));
    let kept = outcome.unwrap_or_else(|why| json!({"pushed": false, "why": why}));
    keep(repo, &kept);
    drop_gone(repo, &keys.executor_name);
    kept
}

/// G1193 (seen 2026-12-15: the presence of a runner last seen on 2026-11-27 was still
/// on the remote, and a delete by hand on an origin came back from its hosted remote): at most
/// once every [`DROP_EVERY_S`], deletes on the remote each presence of another runner that this
/// store holds and that is [`dropped`], by compare-and-swap on the value this store read, so a
/// runner that came back meanwhile keeps the one it wrote. The delete is a push like any other, so
/// an origin sends it on to its hosted remote. A copy the remote no longer holds goes from this
/// store too. Best effort: the outcome is kept in [`DROP_FILE`] and stops nothing.
fn drop_gone(repo: &Repo, own: &str) {
    let now = reader_now();
    let dir = repo.common_dir.join("bay");
    let path = dir.join(DROP_FILE);
    let last = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|kept| kept["at_s"].as_u64());
    if last.is_some_and(|at| now.saturating_sub(at) < DROP_EVERY_S) {
        return;
    }
    let mut kept = dropping(repo, own, now).unwrap_or_else(|why| json!({"why": why}));
    kept["at_s"] = json!(now);
    let tmp = path.with_extension("tmp");
    if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&tmp, kept.to_string()).is_ok() {
        let _ = crate::durable::rename(&tmp, &path);
    }
}

/// [`drop_gone`]'s look at `now`: the presences it deleted on the remote (`dropped`), the copies
/// it deleted here because the remote holds them no more (`gone_there`), and, when the remote
/// refused the delete, what it refused and why.
fn dropping(repo: &Repo, own: &str, now: u64) -> Result<Value, String> {
    let git = &repo.git;
    let mine = presence_ref(own);
    let listed = git
        .run(&[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            PRESENCE_PREFIX,
        ])
        .map_err(|error| error.message())?;
    let held: Vec<(&str, &str)> = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|&(_, name)| name != mine)
        .collect();
    let commits: Vec<String> = held.iter().map(|&(commit, _)| commit.to_owned()).collect();
    let reads = crate::live::files_at(git, &commits, PRESENCE_FILE, PRESENCE_MAX_BYTES)?;
    let gone: Vec<(&str, &str)> = held
        .into_iter()
        .zip(reads)
        .filter(|(_, read)| matches!(read, Ok(Some(record)) if dropped(record, now)))
        .map(|(held, _)| held)
        .collect();
    if gone.is_empty() {
        return Ok(json!({"dropped": [], "gone_there": []}));
    }
    let remote = git
        .run(&["ls-remote", repo.remote(), &format!("{PRESENCE_PREFIX}*")])
        .map_err(|error| error.message())?;
    let there = |name: &str| {
        remote
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|&(_, listed)| listed == name)
            .map(|(commit, _)| commit.to_owned())
    };
    let mut deleting = Vec::new();
    let mut gone_there = Vec::new();
    for (commit, name) in gone {
        match there(name) {
            Some(value) if value == commit => deleting.push((commit, name)),
            // Another value: the runner came back, and the next fetch brings what it wrote.
            Some(_) => {}
            None => {
                if git.run(&["update-ref", "-d", name, commit]).is_ok() {
                    gone_there.push(name);
                }
            }
        }
    }
    if deleting.is_empty() {
        return Ok(json!({"dropped": [], "gone_there": gone_there}));
    }
    let mut args = vec!["push".to_owned(), "-q".to_owned()];
    args.extend(
        deleting
            .iter()
            .map(|(commit, name)| format!("--force-with-lease={name}:{commit}")),
    );
    args.push(repo.remote().to_owned());
    args.extend(deleting.iter().map(|(_, name)| format!(":{name}")));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let names: Vec<&str> = deleting.iter().map(|&(_, name)| name).collect();
    Ok(match git.run(&args) {
        Ok(_) => {
            for &(commit, name) in &deleting {
                let _ = git.run(&["update-ref", "-d", name, commit]);
            }
            json!({"dropped": names, "gone_there": gone_there})
        }
        Err(error) => json!({
            "dropped": [],
            "gone_there": gone_there,
            "refused": names,
            "why": error.message(),
        }),
    })
}

/// Writes `record` as this executor's presence commit and points the local presence ref at it:
/// its name and the commit.
fn write(repo: &Repo, keys: &Keys, record: &Value) -> Result<(String, String), String> {
    let executor = keys.executor_name.as_str();
    crate::names::operator_name(executor).map_err(|why| format!("bay.runnerName: {why}"))?;
    let git = &repo.git;
    let mut text = serde_json::to_string_pretty(record).map_err(|error| error.to_string())?;
    text.push('\n');
    let blob = git
        .run_with(
            &["hash-object", "-w", "--stdin"],
            &[],
            Some(text.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let entry = format!("100644 blob {blob}\t{PRESENCE_FILE}\n");
    let tree = git
        .run_with(&["mktree"], &[], Some(entry.as_bytes()))
        .map_err(|error| error.message())?;
    let signer = keys.executor.as_ref();
    let mut args: Vec<String> = signer
        .map(crate::signing::Signer::config_args)
        .unwrap_or_default();
    args.extend(["commit-tree".to_owned(), tree]);
    args.push(
        if signer.is_some() {
            "-S"
        } else {
            "--no-gpg-sign"
        }
        .to_owned(),
    );
    args.extend(["-m".to_owned(), format!("presence {executor}")]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // Unsigned, the committer names the executor.
    let email = format!("{executor}@bay.invalid");
    let envs = [
        ("GIT_AUTHOR_NAME", executor),
        ("GIT_AUTHOR_EMAIL", email.as_str()),
        ("GIT_COMMITTER_NAME", executor),
        ("GIT_COMMITTER_EMAIL", email.as_str()),
    ];
    let commit = git
        .run_with(&args, &envs, None)
        .map_err(|error| error.message())?;
    let name = presence_ref(executor);
    git.run(&["update-ref", &name, &commit])
        .map_err(|error| error.message())?;
    Ok((name, commit))
}

fn push(repo: &Repo, name: &str, commit: &str) -> Result<Value, String> {
    // The commit just written, never the local ref's name, as the live push does.
    repo.git
        .run(&["push", "-q", repo.remote(), &format!("+{commit}:{name}")])
        .map_err(|error| format!("{name} could not be pushed: {}", error.message()))?;
    Ok(json!({"ref": name, "commit": commit, "pushed": true}))
}

fn keep(repo: &Repo, outcome: &Value) {
    let mut record = outcome.clone();
    record["at"] = json!(crate::clock::now_rfc3339());
    let dir = repo.common_dir.join("bay");
    let path = dir.join(OUTCOME_FILE);
    let tmp = path.with_extension("tmp");
    if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&tmp, record.to_string()).is_ok() {
        let _ = crate::durable::rename(&tmp, &path);
    }
}

/// The outcome of this repository's last presence write, as the executor kept it.
#[must_use]
pub fn last_push(common_dir: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(common_dir.join("bay").join(OUTCOME_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// G950: as [`serving_until`], for the presences on no machine of `off`: a runner on one of them
/// shares what that machine cannot run. G954: `off` holds each machine that could not run it, as
/// a runner there is no one to leave it to. A presence that names no machine counts.
#[must_use]
pub fn serving_off(git: &Git, off: &[String], environments: &[String]) -> Option<u64> {
    let listed = git
        .run(&["for-each-ref", "--format=%(objectname)", PRESENCE_PREFIX])
        .ok()?;
    let now = reader_now();
    listed
        .lines()
        .filter_map(|commit| record_at(git, commit).ok().flatten())
        .filter(|record| {
            !record["machine"]
                .as_str()
                .is_some_and(|machine| off.iter().any(|off| off == machine))
        })
        .filter(|record| {
            environments
                .iter()
                .all(|environment| serves(record, environment))
        })
        .filter_map(|record| live_until(&record))
        .filter(|until| *until >= now)
        .max()
}

/// The latest time, in Unix seconds on the reader's clock ([`reader_now`]), until which a
/// presence this store holds, other than `me` (a presence ref), stays live and serves every one
/// of `environments` (one that declares none serves every one); `None` when none is live now.
/// Live is strict: beaten within three of its cadences and half a minute, so a runner that
/// stopped never holds a head for the hour its presence takes to read stale (seen 2026-10-26).
#[must_use]
pub fn serving_until(git: &Git, me: &str, environments: &[String]) -> Option<u64> {
    let listed = git
        .run(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            PRESENCE_PREFIX,
        ])
        .ok()?;
    let now = reader_now();
    listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(name, _)| *name != me)
        .filter_map(|(_, commit)| record_at(git, commit).ok().flatten())
        .filter(|record| {
            environments
                .iter()
                .all(|environment| serves(record, environment))
        })
        .filter_map(|record| live_until(&record))
        .filter(|until| *until >= now)
        .max()
}

/// Whether presence `record` serves `environment` ([`environments_serve`]).
#[must_use]
pub fn serves(record: &Value, environment: &str) -> bool {
    environments_serve(&record["environments"], environment)
}

/// G1139: whether presence `record` runs the check `check` of `environment`: it serves the
/// environment ([`serves`]) and does not name the check `lacking`.
#[must_use]
pub fn runs(record: &Value, check: &str, environment: &str) -> bool {
    serves(record, environment)
        && !record["environments"]["lacking"]
            .as_array()
            .is_some_and(|lacking| {
                lacking
                    .iter()
                    .any(|row| row["check"] == check && row["environment"] == environment)
            })
}

/// Whether a presence's `environments` serve `environment`: they declare it, or declare none
/// and so serve every one.
#[must_use]
pub fn environments_serve(environments: &Value, environment: &str) -> bool {
    environments["source"] == "default"
        || environments["declared"]
            .as_array()
            .is_some_and(|declared| declared.iter().any(|it| it == environment))
}

/// G822: every presence this store holds that reads live now by [`serving_until`]'s strict rule,
/// read once, for a reader that judges several checks against them.
#[must_use]
pub fn live(git: &Git) -> Vec<Value> {
    let Ok(listed) = git.run(&["for-each-ref", "--format=%(objectname)", PRESENCE_PREFIX]) else {
        return Vec::new();
    };
    let now = reader_now();
    listed
        .lines()
        .filter_map(|commit| record_at(git, commit).ok().flatten())
        .filter(|record| live_until(record).is_some_and(|until| until >= now))
        .collect()
}

/// G940 (a fleet measurement, 2026-11-27: an origin in `through` mode takes the other boxes'
/// presences from its hosted remote once a sweep, every 60 s, so a peer's presence reached a
/// runner's store 36 to 100 s old, and its strict live minute had passed for most of each
/// sweep): every presence this store holds that is still a member of the elections that share
/// work out (G822's post check owner, G826's red teller, G857's bisector, the red undo), read at
/// its own time. A member is live by the strict rule, or beaten within `window`, the runner's
/// lease, after which a holder's claim is taken too. A runner that stops keeps its share for
/// that long; each election has its own way past an owner that does not answer.
#[must_use]
pub fn members(git: &Git, window: Duration) -> Vec<Value> {
    let Ok(listed) = git.run(&["for-each-ref", "--format=%(objectname)", PRESENCE_PREFIX]) else {
        return Vec::new();
    };
    let now = reader_now();
    listed
        .lines()
        .filter_map(|commit| record_at(git, commit).ok().flatten())
        .filter(|record| member_until(record, window).is_some_and(|until| until >= now))
        .collect()
}

/// Until when, in Unix seconds, `record` stays a member under [`members`]' rule.
fn member_until(record: &Value, window: Duration) -> Option<u64> {
    let at = record["at"].as_str().and_then(crate::clock::unix_of)?;
    live_until(record).map(|live| live.max(at.saturating_add(window.as_secs())))
}

/// Until when, in Unix seconds, `record` stays live under [`serving_until`]'s strict rule.
fn live_until(record: &Value) -> Option<u64> {
    let at = record["at"].as_str().and_then(crate::clock::unix_of)?;
    Some(at.saturating_add(live_window_s(record)))
}

/// G1241: the post pieces presence `record` says.
fn said(record: &Value) -> Vec<Value> {
    record["posting"].as_array().cloned().unwrap_or_default()
}

/// G1241: whether a post piece of `said` is not among `now`.
fn ended(said: &[Value], now: &[Value]) -> bool {
    said.iter().any(|piece| !now.contains(piece))
}

/// G1241: of `environments`, those another member ([`members`], by `window`) serves: a runner
/// there plans post work too, so a piece that starts there is said at once ([`Beat::watched`]).
#[must_use]
pub fn served_by_others(
    git: &Git,
    window: Duration,
    me: &str,
    environments: &BTreeSet<String>,
) -> BTreeSet<String> {
    let others: Vec<Value> = members(git, window)
        .into_iter()
        .filter(|record| record["executor"].as_str() != Some(me))
        .collect();
    environments
        .iter()
        .filter(|environment| others.iter().any(|record| serves(record, environment)))
        .cloned()
        .collect()
}

/// How long after its `at` `record` stays live under [`serving_until`]'s strict rule: three of
/// its cadences and half a minute. G1122: the post election reads a post piece younger than
/// this as one that may have ended already (`crate::bisect`).
#[must_use]
pub fn live_window_s(record: &Value) -> u64 {
    live_window_of(record["cadence_s"].as_u64().unwrap_or(10))
}

const fn live_window_of(cadence_s: u64) -> u64 {
    cadence_s.saturating_mul(STALE_CADENCES).saturating_add(30)
}

/// The producer `keys` write evidence as, when this clone names one (`bay.producerName`). A
/// clone that names none takes one of its own when it first writes evidence (G297), so it shares
/// none.
#[must_use]
pub fn named_producer(keys: &Keys) -> Option<&str> {
    Some(keys.producer_name.as_str()).filter(|name| *name != crate::signing::UNNAMED)
}

/// G807: each runner, other than `executor`, whose presence this store holds, live under
/// [`serving_until`]'s strict rule, and names `producer`: its name and machine, sorted by name.
#[must_use]
pub fn sharing(git: &Git, executor: &str, producer: &str) -> Vec<(String, Option<String>)> {
    let me = presence_ref(executor);
    let Ok(listed) = git.run(&[
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        PRESENCE_PREFIX,
    ]) else {
        return Vec::new();
    };
    let commits: Vec<String> = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(name, _)| *name != me)
        .map(|(_, commit)| commit.to_owned())
        .collect();
    if commits.is_empty() {
        return Vec::new();
    }
    // Two `cat-file` calls whatever the count, as [`rows`] reads them.
    let Ok(reads) = crate::live::files_at(git, &commits, PRESENCE_FILE, PRESENCE_MAX_BYTES) else {
        return Vec::new();
    };
    let now = reader_now();
    let mut found: Vec<(String, Option<String>)> = reads
        .into_iter()
        .filter_map(|read| read.ok().flatten())
        .filter(|record| record["producer"] == producer)
        .filter(|record| live_until(record).is_some_and(|until| until >= now))
        .filter_map(|record| {
            let runner = record["executor"].as_str()?.to_owned();
            (runner != executor).then(|| (runner, record["machine"].as_str().map(str::to_owned)))
        })
        .collect();
    found.sort();
    found
}

/// Brings every runner's presence from the remote, forced, as the runner's pass does
/// ([`Repo::fetch_chains`]): whether the fetch went.
pub fn fetch(repo: &Repo) -> bool {
    repo.git
        .run(&["fetch", "-q", "--no-tags", repo.remote(), &refspec()])
        .is_ok()
}

/// The refspec that brings every runner's presence, forced.
#[must_use]
pub fn refspec() -> String {
    format!("+{PRESENCE_PREFIX}*:{PRESENCE_PREFIX}*")
}

/// The `presence.json` a presence commit carries; `None` where its tree holds none or one that
/// is not UTF-8 JSON.
///
/// # Errors
///
/// The tree names `presence.json` and its blob cannot be read, or a git fault.
pub fn record_at(git: &Git, commit: &str) -> Result<Option<Value>, String> {
    match git.file_at(commit, PRESENCE_FILE) {
        Ok(text) => Ok(text.and_then(|text| serde_json::from_str(&text).ok())),
        Err(GitError::NotUtf8 { .. }) => Ok(None),
        Err(error) => Err(error.message()),
    }
}

/// How a reader judges one presence at `now`: its age, the age past which it is stale, and
/// whether it is. `since` is when this reader first fetched the commit, on its own clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Age {
    pub age_s: u64,
    pub stale_after_s: u64,
    pub stale: bool,
}

/// The [`Age`] of `record`, first fetched at `since`, read at `now` under a takeover window of
/// `window` and a progress deadline of `deadline` seconds. A record without its own time cannot
/// be judged fresh.
#[must_use]
pub fn age(record: &Value, since: u64, now: u64, window: u64, deadline: u64) -> Age {
    let fetched = now.saturating_sub(since);
    let own = crate::live::unix_at(record).map(|at| now.saturating_sub(at));
    let age_s = own.map_or(fetched, |own| own.max(fetched));
    let stale_after_s = stale_after_s(record, window, deadline);
    Age {
        age_s,
        stale_after_s,
        stale: own.is_none() || age_s >= stale_after_s,
    }
}

/// The age past which [`age`] judges `record` stale under a takeover window of `window` and a
/// progress deadline of `deadline` seconds: three cadences or the window, the longer, and the
/// deadline more while the record names an operation. G1030: a runner writes it into its own
/// record by its own config, so a reader outside bay needs no copy of this rule.
#[must_use]
pub fn stale_after_s(record: &Value, window: u64, deadline: u64) -> u64 {
    let cadence = record["cadence_s"].as_u64().unwrap_or(0);
    let stale_after_s = STALE_CADENCES.saturating_mul(cadence).max(window);
    if record["holding"].is_string() {
        stale_after_s.saturating_add(deadline)
    } else {
        stale_after_s
    }
}

/// G995: whether `record`, read at `now`, is retired: its own last pass is [`RETIRED_AFTER_S`]
/// or more before `now`. A record without its own time is not: it stays a runner, and stale.
#[must_use]
pub fn retired(record: &Value, now: u64) -> bool {
    crate::live::unix_at(record).is_some_and(|at| now.saturating_sub(at) >= RETIRED_AFTER_S)
}

/// G1193: whether `record`, read at `now`, is dropped: its own last pass is [`DROPPED_AFTER_S`]
/// or more before `now`. The host's hook takes a delete of such a presence and no other, and a
/// runner's pass makes one ([`drop_gone`]). A record without its own time is not.
#[must_use]
pub fn dropped(record: &Value, now: u64) -> bool {
    crate::live::unix_at(record).is_some_and(|at| now.saturating_sub(at) >= DROPPED_AFTER_S)
}

/// One presence a reader holds: the executor it is named for, its commit, and when this reader
/// first fetched that commit (Unix seconds, its own clock).
pub struct Held {
    pub executor: String,
    pub commit: String,
    pub since: u64,
}

/// The rows a reader shows for the presences it holds, read at `now`: each one's record fields,
/// its age, `stale`, `retired` (G995) and `readable`. Two `cat-file` calls whatever the
/// count, and under a key registry one signature check each. A presence that cannot be read,
/// holds no `bay.executor/1` record of its executor, or (under a registry) is not signed by that
/// executor's key is listed `readable: false` with why, and is stale: it proves no executor.
///
/// # Errors
///
/// A git fault, or a registry that does not load.
pub fn rows(git: &Git, config: &Config, held: &[Held], now: u64) -> Result<Vec<Value>, String> {
    if held.is_empty() {
        return Ok(Vec::new());
    }
    let commits: Vec<String> = held.iter().map(|held| held.commit.clone()).collect();
    let reads = crate::live::files_at(git, &commits, PRESENCE_FILE, PRESENCE_MAX_BYTES)?;
    let executors = match Registry::current(git)?.filter(Registry::signs_all) {
        Some(registry) => Some(registry.class_file(git, KeyClass::Runner)?),
        None => None,
    };
    let window = config.takeover().as_secs();
    let deadline = config.progress_deadline().as_secs();
    let mut rows = Vec::with_capacity(held.len());
    for (held, read) in held.iter().zip(reads) {
        let checked = read
            .and_then(|record| {
                record.ok_or_else(|| "its record is missing, too large or not JSON".to_owned())
            })
            .and_then(|record| {
                if record["schema"] == PRESENCE_SCHEMA && record["executor"] == held.executor {
                    Ok(record)
                } else {
                    Err(format!(
                        "it holds no {PRESENCE_SCHEMA} record of this runner"
                    ))
                }
            })
            .and_then(|record| {
                verified(git, &held.commit, &held.executor, executors.as_deref()).map(|()| record)
            });
        rows.push(match checked {
            Ok(record) => {
                let judged = age(&record, held.since, now, window, deadline);
                json!({
                    "executor": held.executor,
                    "machine": record["machine"],
                    "bay": record["bay"],
                    "git": record["git"],
                    "environments": record["environments"],
                    "last_pass": record["at"],
                    "holding": record["holding"],
                    "queue_depth": record["queue_depth"],
                    "commit": held.commit,
                    "readable": true,
                    "age_s": judged.age_s,
                    "stale_after_s": judged.stale_after_s,
                    "stale": judged.stale,
                    "retired": retired(&record, now),
                })
            }
            Err(why) => json!({
                "executor": held.executor,
                "commit": held.commit,
                "readable": false,
                "why": why,
                "age_s": now.saturating_sub(held.since),
                "stale": true,
            }),
        });
    }
    Ok(rows)
}

/// Under a registry, whether presence commit `commit` is signed by the key of `executor`.
fn verified(
    git: &Git,
    commit: &str,
    executor: &str,
    executors: Option<&Path>,
) -> Result<(), String> {
    let Some(executors) = executors else {
        return Ok(());
    };
    match crate::signing::verify_commit(git, commit, executors)
        .map_err(|error| format!("its signature cannot be checked: {}", error.message()))?
    {
        Some(principal) if principal == executor => Ok(()),
        Some(principal) => Err(format!("it is signed by runner {principal}")),
        None => Err("its signature does not verify against the runner keys".to_owned()),
    }
}

/// Whether some row of `rows` is a readable presence that is not stale.
#[must_use]
pub fn any_fresh(rows: &[Value]) -> bool {
    rows.iter()
        .any(|row| row["readable"] == true && row["stale"] == false)
}

/// The operations of `record` that wait for an executor ([`crate::change::ChangeRecord::waits`]).
#[must_use]
pub fn waiting(record: &crate::change::ChangeRecord) -> usize {
    record
        .operations
        .iter()
        .filter(|op| record.waits(op))
        .count()
}

/// G287: the operations of every change this repository holds that wait for an executor
/// ([`waiting`]), read by one `for-each-ref` and one `cat-file --batch`; none when the chains
/// cannot be read.
#[must_use]
pub fn queued(repo: &Repo) -> usize {
    crate::change::Chain::new(&repo.git)
        .read_all()
        .map_or(0, |chains| {
            chains.iter().map(|held| waiting(&held.record)).sum()
        })
}

/// G872 (a measurement, 2026-11-23: in a store of 11,200 changes, [`queued`] took about 1 s of
/// each prompt's hook, and 4 s on a loaded box): whether operations wait and no executor presence
/// is fresh, the rule of [`no_live_executor`], judged in the cheap order. The presences of the
/// last recorded fetch come first; the change records are read only when none is fresh. G1126: a
/// copy too old to judge whether a runner is live ([`crate::flow::copy_too_old`]) is no unserved
/// queue: an unknown runner is never reported missing.
#[must_use]
pub fn unserved_queue(repo: &Repo) -> bool {
    if let Ok(Some(rows)) = crate::fleet::executors(repo)
        && (any_fresh(&rows) || crate::flow::copy_too_old(&rows))
    {
        return false;
    }
    queued(repo) > 0
}

/// G67: operations are queued and no executor presence on record is fresh. The warning says how
/// many operations wait, the presences the last fleet fetch recorded, and the age of the
/// freshest readable one (`seen_s`, `null` when none was seen). Never a refusal: the operations
/// stay queued and land when an executor comes. `None` with nothing queued or a fresh presence,
/// or (G1126) a copy of the presences too old to judge one ([`crate::flow::copy_too_old`]).
/// `bay status` names it in `detail.warnings`; the agent hook tells a session of it (G287).
#[must_use]
pub fn no_live_executor(repo: &Repo, queued: usize) -> Option<Value> {
    if queued == 0 {
        return None;
    }
    let (executors, seen_s) = match crate::fleet::executors(repo) {
        Ok(Some(rows)) => {
            if any_fresh(&rows) || crate::flow::copy_too_old(&rows) {
                return None;
            }
            let seen = rows
                .iter()
                .filter(|row| row["readable"] == true)
                .filter_map(|row| row["age_s"].as_u64())
                .min();
            (Value::from(rows), seen)
        }
        Ok(None) => (json!([]), None),
        Err(why) => (json!({"unread": why}), None),
    };
    let executor = seen_s.map_or_else(
        || "none seen".to_owned(),
        |seen| format!("none seen for {seen}s"),
    );
    Some(json!({
        "code": "no_live_executor",
        "queued": queued,
        "executor": executor,
        "seen_s": seen_s,
        "executors": executors,
        "note": "operations are queued and no runner has been seen lately: they stay queued and merge once a runner runs (bay runner run)",
    }))
}

/// G1411, G1429 (seen 2027-01-01: a first `bay merge` with no runner said "adds it to main next"):
/// the warning that no runner of this project was seen lately, for one request just sent. Main's
/// presences are fetched only when this store's copy shows none alive. `None` too when nobody can
/// tell.
#[must_use]
pub fn runner_gone(repo: &Repo) -> Option<Value> {
    if seen_here(repo) {
        return None;
    }
    if !crate::fleet::fetch(repo) {
        return None;
    }
    // A record that cannot be read may be a live runner's.
    let rows = crate::fleet::executors(repo).ok()??;
    if rows.iter().any(|row| row["readable"] != true) {
        return None;
    }
    let gone = no_live_executor(repo, 1)?;
    // G1417: an origin in `main` mode shows no runner there, alive or not.
    let listed = repo.git.run(&origin_trunk_args(repo)).ok()?;
    listed.trim().is_empty().then_some(gone)
}

/// Whether this store's copy of the presences shows a runner alive.
fn seen_here(repo: &Repo) -> bool {
    crate::fleet::executors(repo).is_ok_and(|rows| rows.is_some_and(|rows| any_fresh(&rows)))
}

fn origin_trunk_args(repo: &Repo) -> [&str; 3] {
    ["ls-remote", repo.remote(), crate::names::ORIGIN_TRUNK]
}

/// The reads of the remote [`runner_gone`] would make now, to start side by side with a merge's
/// others (G734): none while this store's copy shows a runner alive.
#[must_use]
pub fn runner_reads(repo: &Repo) -> Vec<Vec<String>> {
    if seen_here(repo) {
        return Vec::new();
    }
    vec![
        crate::fleet::fetch_args(repo),
        origin_trunk_args(repo).map(str::to_owned).to_vec(),
    ]
}

/// Seen (2026-10-25): an `unserved_environment` warning when operations are queued
/// and live runners answer, but no live runner serves an environment a check of the policy at
/// `trunk` runs in. Those checks answer `unavailable` until a box declares it
/// (`bay.checkEnvironment`). A live runner that declares nothing serves every environment.
#[must_use]
pub fn unserved_environments(repo: &Repo, queued: usize, trunk: &str) -> Option<Value> {
    if queued == 0 {
        return None;
    }
    let rows = crate::fleet::executors(repo).ok()??;
    let live: Vec<&Value> = rows
        .iter()
        .filter(|row| row["readable"] == true && row["stale"] == false)
        .collect();
    if live.is_empty()
        || live
            .iter()
            .any(|row| row["environments"]["source"] == "default")
    {
        return None;
    }
    let served: Vec<&str> = live
        .iter()
        .filter_map(|row| row["environments"]["declared"].as_array())
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let policy = crate::policy::load_at(&repo.git, trunk).ok()??;
    let mut missing: Vec<(&str, &str)> = policy
        .checks
        .iter()
        // G245: an approval runs on no runner; a person's record answers it.
        .filter(|entry| !entry.is_approval())
        .filter(|entry| !served.contains(&entry.environment.as_str()))
        .map(|entry| (entry.environment.as_str(), entry.id.as_str()))
        .collect();
    if missing.is_empty() {
        return None;
    }
    missing.sort_unstable();
    let mut environments: Vec<&str> = missing
        .iter()
        .map(|(environment, _)| *environment)
        .collect();
    environments.dedup();
    let checks: Vec<Value> = missing
        .iter()
        .map(|(environment, check)| json!({"check": check, "environment": environment}))
        .collect();
    Some(json!({
        "code": "unserved_environment",
        "environments": environments,
        "checks": checks,
        "served": served,
        "note": "no live runner serves these environments, so their checks answer unavailable: add each with git config --add bay.checkEnvironment <environment> in the runner's clone, then restart the runner",
    }))
}

/// The warnings `bay status` gives about the runners while `queued` operations wait: no live
/// runner, an environment no live runner serves, and one only one machine serves.
pub fn runner_warnings(repo: &Repo, queued: usize, trunk: &str) -> Vec<Value> {
    no_live_executor(repo, queued)
        .into_iter()
        .chain(unserved_environments(repo, queued, trunk))
        .chain(single_machine_environments(repo, queued, trunk))
        .collect()
}

/// G586 (seen 2026-10-30: three environments were served by one box's runner, and
/// each stop of that box stopped their checks, with nothing said). A `single_machine_environment`
/// warning when operations are queued, live runners answer from two or more machines, and the
/// runners that serve an environment a check of the policy at `trunk` runs in are all on one
/// machine. A live runner that declares nothing serves every environment; an environment no live
/// runner serves is [`unserved_environments`]'s. G974: an environment every runner that serves it
/// declares by `bay.singleMachineEnvironment` is left out: one machine serves it by topology.
#[must_use]
pub fn single_machine_environments(repo: &Repo, queued: usize, trunk: &str) -> Option<Value> {
    if queued == 0 {
        return None;
    }
    let rows = crate::fleet::executors(repo).ok()??;
    let live: Vec<(&str, &str, &Value)> = rows
        .iter()
        .filter(|row| row["readable"] == true && row["stale"] == false)
        .filter_map(|row| {
            Some((
                row["executor"].as_str()?,
                row["machine"].as_str()?,
                &row["environments"],
            ))
        })
        .collect();
    let mut machines: Vec<&str> = live.iter().map(|(_, machine, _)| *machine).collect();
    machines.sort_unstable();
    machines.dedup();
    if machines.len() < 2 {
        return None;
    }
    let serves = environments_serve;
    let single_here = |environments: &Value, environment: &str| {
        environments["single_machine"]
            .as_array()
            .is_some_and(|named| named.iter().any(|it| it == environment))
    };
    let policy = crate::policy::load_at(&repo.git, trunk).ok()??;
    let mut checks: Vec<(&str, &str)> = policy
        .checks
        .iter()
        // G245: an approval runs on no runner; a person's record answers it.
        .filter(|entry| !entry.is_approval())
        .map(|entry| (entry.environment.as_str(), entry.id.as_str()))
        .collect();
    checks.sort_unstable();
    let mut single = Vec::new();
    for (at, (environment, _)) in checks.iter().enumerate() {
        if at > 0 && checks[at - 1].0 == *environment {
            continue;
        }
        let serving: Vec<(&str, &str, &Value)> = live
            .iter()
            .filter(|(_, _, environments)| serves(environments, environment))
            .copied()
            .collect();
        let Some((_, machine, _)) = serving.first() else {
            continue;
        };
        if serving.iter().any(|(_, other, _)| other != machine) {
            continue;
        }
        if serving
            .iter()
            .all(|(_, _, environments)| single_here(environments, environment))
        {
            continue;
        }
        let ids: Vec<&str> = checks
            .iter()
            .filter(|(other, _)| other == environment)
            .map(|(_, check)| *check)
            .collect();
        let runners: Vec<&str> = serving.iter().map(|(executor, _, _)| *executor).collect();
        single.push(json!({
            "environment": environment,
            "machine": machine,
            "runners": runners,
            "checks": ids,
        }));
    }
    if single.is_empty() {
        return None;
    }
    Some(json!({
        "code": "single_machine_environment",
        "environments": single,
        "machines": machines,
        "note": "only one machine serves these environments, so their checks wait while it is busy or stopped: add each with git config --add bay.checkEnvironment <environment> in a runner's clone on another machine, then restart that runner; when no other machine can reach what the checks need, git config --add bay.singleMachineEnvironment <environment> in each runner's clone that serves it",
    }))
}

/// G1236: whether a beat reads the depth of the line again: only when a beat is due (the last
/// one is not `fresh`) and the work began a `heartbeat` ago or more. Before that, the depth the
/// runner read as it took the work still stands (G860: a pass shorter than a heartbeat lists the
/// remote once, also when the beat before the take was nearly a heartbeat old).
fn reads_depth(fresh: bool, since_began: Duration, heartbeat: Duration) -> bool {
    !fresh && since_began >= heartbeat
}

#[cfg(test)]
mod tests {
    use super::{Beat, Posting, age, calm_after, ended_before, member_until, reads_depth};
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// G1241: within a heartbeat of the last write, a post piece that started where another
    /// runner plans post work too, or one the write said that ended since, makes a write due, and
    /// only one that ended ends the wait between passes, unless a write still runs beside the
    /// runner. G860: one that started where no other runner plans makes none.
    #[test]
    fn a_post_piece_that_starts_or_ends_makes_a_write_due_within_a_heartbeat() {
        // GIVEN a beat whose last write, just now, said no piece, on a runner that another runner
        // shares environment "local" with
        let heartbeat = Duration::from_secs(60);
        let posting = Posting::default();
        let mut beat = Beat::new(None, Duration::from_secs(10)).posting(posting.clone());
        beat.last = Some(Instant::now());
        beat.watched(std::iter::once("local".to_owned()).collect());
        assert!(!beat.due(heartbeat), "nothing moved, so nothing is due");
        // WHEN a piece starts in an environment no other runner serves
        let alone = json!({"environment": "gpu", "kind": "post", "checks": ["render"]});
        posting.lock().unwrap().push(alone.clone());
        // THEN no write is due: no peer plans its check
        assert!(
            !beat.due(heartbeat),
            "a piece no peer could plan is not due"
        );
        // WHEN a piece starts in "local"
        let piece = json!({"environment": "local", "kind": "post", "checks": ["suite"]});
        posting.lock().unwrap().push(piece.clone());
        // THEN a write is due, and the wait between passes goes on: the pass that started it says it
        assert!(beat.due(heartbeat), "a started piece is due");
        assert!(!beat.owes_an_end(), "a start ends no wait");
        // AND once a write said them, nothing is due
        beat.said = vec![alone, piece];
        assert!(!beat.due(heartbeat), "a said piece is not due again");
        // WHEN the piece ends while a write runs beside the runner
        posting.lock().unwrap().clear();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        beat.beside = Some(std::thread::spawn(move || {
            let _ = wait.recv();
            json!({})
        }));
        // THEN a write is due, but the wait goes on until that write ends
        assert!(beat.due(heartbeat), "an ended piece is due");
        assert!(!beat.owes_an_end(), "a write runs beside the runner");
        drop(go);
        let _ = beat.beside.take().unwrap().join();
        // AND with no write beside the runner, the ended piece ends the wait
        assert!(beat.owes_an_end(), "an ended piece ends the wait");
    }

    /// G1413: a write that says again that there is nothing to do is due half a heartbeat later;
    /// news, or a last write that said work or never reached the remote, after a heartbeat.
    #[test]
    fn only_a_repeated_nothing_to_do_waits_longer_than_a_heartbeat() {
        let heartbeat = (Duration::from_secs(20), Duration::from_secs(120));
        let posting = Posting::default();
        let mut beat = Beat::new(None, Duration::from_secs(5)).posting(posting.clone());
        beat.last = Instant::now().checked_sub(Duration::from_secs(22));
        beat.calm = true;
        beat.outcome = Some(json!({"pushed": true}));
        assert!(!beat.due_with(heartbeat, None, 0), "nothing new to say");
        assert!(beat.due_with(heartbeat, Some("abcd2345.1"), 0), "it holds");
        assert!(beat.due_with(heartbeat, None, 1), "a change waits");
        posting.lock().unwrap().push(json!({"environment": "gpu"}));
        assert!(beat.due_with(heartbeat, None, 0), "a piece runs");
        posting.lock().unwrap().clear();
        beat.outcome = Some(json!({"pushed": false}));
        assert!(beat.due_with(heartbeat, None, 0), "the last was lost");
        beat.outcome = Some(json!({"pushed": true}));
        beat.calm = false;
        assert!(beat.due_with(heartbeat, None, 0), "the last said work");
        beat.calm = true;
        beat.last = Instant::now().checked_sub(Duration::from_secs(31));
        assert!(beat.due_with(heartbeat, None, 0), "it is due in the end");
    }

    /// G1413: a runner whose write was lost once still reads live until its next one.
    #[test]
    fn one_lost_write_of_an_idle_runner_never_reads_as_gone() {
        let s = Duration::from_secs;
        assert_eq!(calm_after(s(10), s(10), s(120)), s(15));
        for (heartbeat, interval, takeover) in [(20, 20, 120), (60, 60, 120), (10, 10, 30)] {
            let after = calm_after(s(heartbeat), s(interval), s(takeover));
            assert_eq!(after, s(heartbeat));
        }
    }

    /// G1236: a beat due early in the work, because the beat before the take was nearly a
    /// heartbeat old, names the depth read at take; once the work is a heartbeat old a due beat
    /// reads it again, and a beat that is not due never does.
    #[test]
    fn a_beat_reads_the_depth_again_only_once_the_work_is_a_heartbeat_old() {
        let heartbeat = Duration::from_secs(30);
        assert!(!reads_depth(false, Duration::from_secs(10), heartbeat));
        assert!(reads_depth(false, heartbeat, heartbeat));
        assert!(!reads_depth(true, Duration::from_secs(60), heartbeat));
    }

    /// G1193: a presence is dropped a week after its own last pass, and never one without its time.
    #[test]
    fn a_presence_a_week_past_its_own_pass_is_dropped() {
        // 2023-11-14T22:13:20Z
        let at = 1_700_000_000;
        let record = json!({"at": "2023-11-14T22:13:20Z"});
        let week = super::DROPPED_AFTER_S;
        assert!(!super::dropped(&record, at + week - 1));
        assert!(super::dropped(&record, at + week));
        assert!(!super::dropped(&json!({}), at + 2 * week));
        assert!(super::retired(&record, at + week - 1));
    }

    /// Work that ends during a slow write does not wait for it; the write stays
    /// to be taken later, and one that ended is taken at once.
    #[test]
    fn a_write_that_outlasts_the_work_is_left_running_and_taken_later() {
        let mut started = Some(std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(2));
            json!({"pushed": true})
        }));
        let mut outcome = None;
        let done = AtomicBool::new(false);
        let began = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                done.store(true, Ordering::SeqCst);
            });
            assert!(!ended_before(&mut started, &mut outcome, &done));
        });
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "{:?}",
            began.elapsed()
        );
        assert!(outcome.is_none());
        let write = started.take().expect("the write was dropped");
        assert_eq!(write.join().unwrap()["pushed"], true);

        let mut started = Some(std::thread::spawn(|| json!({"pushed": true})));
        while !started
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ended_before(
            &mut started,
            &mut outcome,
            &AtomicBool::new(true)
        ));
        assert!(started.is_none());
        assert_eq!(outcome.unwrap()["pushed"], true);
    }

    #[test]
    fn a_presence_is_as_old_as_the_older_of_its_fetch_and_its_own_time() {
        let at = crate::clock::unix_of("2026-10-21T10:00:00Z").unwrap();
        let record = json!({"at": "2026-10-21T10:00:00Z", "cadence_s": 10, "holding": null});
        // Fetched a moment ago, written long ago: it is old (a first fetch is not a heartbeat).
        let judged = age(&record, at + 3590, at + 3600, 120, 1860);
        assert_eq!(judged.age_s, 3600);
        assert!(judged.stale);
        // Fresh by both clocks.
        let judged = age(&record, at, at + 5, 120, 1860);
        assert_eq!(
            (judged.age_s, judged.stale_after_s, judged.stale),
            (5, 120, false)
        );
        // Three cadences past the window.
        let slow = json!({"at": "2026-10-21T10:00:00Z", "cadence_s": 60, "holding": null});
        assert_eq!(age(&slow, at, at + 150, 120, 1860).stale_after_s, 180);
        // An executor inside an operation writes nothing until it ends.
        let busy = json!({"at": "2026-10-21T10:00:00Z", "cadence_s": 10, "holding": "abcd2345.1"});
        // G940: a member counts for the window, and never for less than its live minute.
        let at = crate::clock::unix_of("2026-10-21T10:00:00Z").unwrap();
        assert_eq!(
            member_until(&record, Duration::from_secs(450)),
            Some(at + 450)
        );
        assert_eq!(
            member_until(&record, Duration::from_secs(10)),
            Some(at + 60)
        );
        assert_eq!(
            member_until(&json!({"cadence_s": 10}), Duration::from_secs(450)),
            None
        );
        assert!(!age(&busy, at, at + 600, 120, 1860).stale);
        // No time of its own: never fresh.
        assert!(age(&json!({"cadence_s": 10}), at, at, 120, 1860).stale);
    }
}
