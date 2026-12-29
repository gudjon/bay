//! The repository bay runs in: its common git directory, its main work tree, its config,
//! and where views live.
//!
//! The config is the `.bay/config.toml` committed at the fetched
//! trunk tracking ref, `refs/remotes/<remote>/<trunk>`: the same for the main work tree, a
//! linked worktree and every view, and never a work tree's file or a change's own commits, so
//! neither an agent's draft nor a change selects the settings it runs and lands under (as
//! policy is judged at the base). The trunk is found without reading any file a change can
//! write: the bootstrap is this repository's own git config `bay.main` and `bay.remote`
//! (written by `bay install`), else the remote's default branch, `refs/remotes/<remote>/HEAD`
//! (remote `origin` unless `bay.remote` names another). A missing bootstrap, or no config at
//! the trunk tip, is `CONFIG_MISSING`, never a silent default.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::config::{CONFIG_PATH, Config};
use crate::git::{Git, GitError};
use crate::result::{BayResult, Reason};

/// The repository-local git config key naming the trunk (`bay install --main`).
pub const TRUNK_KEY: &str = "bay.main";
/// The repository-local git config key naming the trunk's remote (`bay install --remote`).
pub const REMOTE_KEY: &str = "bay.remote";

/// 0.7.0: a box's own way to the repository's origin (`git config bay.origin`), over `[origin]
/// url`: a path on the origin's own host.
pub const ORIGIN_KEY: &str = "bay.origin";
/// The remote when `bay.remote` is unset.
pub const DEFAULT_REMOTE: &str = "origin";

/// G810 (a measurement, 2026-11-20: `bay hook tool.before` took a median 148 ms on one box and
/// 230 to 300 ms on a loaded Mac, nearly all of it the 5 to 7 Git processes that opened the
/// repository): what [`Repo::open`] read, in `<common>/bay/opened.json`, for
/// [`Repo::open_quick`]: the bootstrap, the config committed at the trunk tip, and each file
/// those rest on with what it was then. A changed file opens the repository
/// again, and so does config given in the environment that may matter (G1370).
#[derive(serde::Serialize, serde::Deserialize)]
struct Opened {
    /// The environment that chose the config files read ([`config_environment`]).
    environment: Vec<(String, Option<String>)>,
    common_dir: PathBuf,
    work_root: PathBuf,
    remote: String,
    trunk: String,
    source: String,
    config: String,
    stamps: Vec<(PathBuf, Option<crate::git::FileStamp>)>,
}

/// The environment that chooses which config files Git reads: an [`Opened`] read under another
/// rests on other files.
fn config_environment() -> Vec<(String, Option<String>)> {
    [
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
        "HOME",
        "XDG_CONFIG_HOME",
    ]
    .iter()
    .map(|name| {
        (
            (*name).to_owned(),
            std::env::var_os(name).map(|value| value.to_string_lossy().into_owned()),
        )
    })
    .collect()
}

/// Where [`Opened`] is kept, under `<common>/bay`.
const OPENED_FILE: &str = "opened.json";

/// The most `GIT_CONFIG_KEY_<n>` entries [`given_config_may_matter`] reads.
const MAX_GIVEN: usize = 64;

/// Whether config given in the environment itself may change what an [`Opened`] holds. G1370 (a
/// measurement, 2026-12-28: 47 of the 49 agents of one machine were started with
/// `GIT_CONFIG_COUNT` for two thread counts, and any such setting turned [`Opened`] off; a hook
/// took 0.4 to 0.65 s with it and 0.08 s without). The remote and the trunk come from the
/// repository's own config file and the refs, so only where the repository and its work tree are
/// (`core.`, `extensions.`), bay's own keys and an include may. `git -c`, a `GIT_CONFIG` file and
/// a count that cannot be read are taken to matter.
fn given_config_may_matter() -> bool {
    if ["GIT_CONFIG_PARAMETERS", "GIT_CONFIG"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
    {
        return true;
    }
    let Some(count) = std::env::var_os("GIT_CONFIG_COUNT") else {
        return false;
    };
    let Some(count) = count.to_str().and_then(|count| count.parse::<usize>().ok()) else {
        return true;
    };
    count > MAX_GIVEN
        || (0..count).any(|at| {
            std::env::var(format!("GIT_CONFIG_KEY_{at}")).map_or(true, |key| {
                let key = key.to_ascii_lowercase();
                ["core.", "extensions.", "bay.", "include"]
                    .iter()
                    .any(|section| key.starts_with(section))
            })
        })
}

/// How the trunk was found before any file is read: the operator's choice in this repository's
/// own git config, or the remote's default branch.
#[derive(Clone, Debug)]
pub struct Bootstrap {
    pub remote: String,
    pub trunk: String,
    /// Where the trunk name came from, as a reader would look it up.
    pub source: String,
}

/// Why [`Bootstrap::read`] found no trunk.
pub enum BootstrapError {
    /// Neither place names one: what bay looked at, in order.
    Missing(Vec<String>),
    /// Git could not be read.
    Unreadable(String),
}

impl Bootstrap {
    /// Reads the bootstrap from the repository-local git config of the common directory `git`
    /// runs in (never a worktree's own config), then `refs/remotes/<remote>/HEAD`.
    ///
    /// # Errors
    ///
    /// See [`BootstrapError`].
    pub fn read(git: &Git) -> Result<Self, BootstrapError> {
        let remote = local_config(git, REMOTE_KEY)?.unwrap_or_else(|| DEFAULT_REMOTE.to_owned());
        if let Some(trunk) = local_config(git, TRUNK_KEY)? {
            return Ok(Self {
                remote,
                trunk,
                source: format!("git config {TRUNK_KEY}"),
            });
        }
        let head = format!("refs/remotes/{remote}/HEAD");
        let prefix = format!("refs/remotes/{remote}/");
        match git.run(&["symbolic-ref", "-q", &head]) {
            Ok(target) => match target.strip_prefix(&prefix) {
                Some(trunk) if !trunk.is_empty() && trunk != "HEAD" => Ok(Self {
                    trunk: trunk.to_owned(),
                    remote,
                    source: head,
                }),
                _ => Err(BootstrapError::Unreadable(format!(
                    "{head} points at {target}, not a branch of {remote}"
                ))),
            },
            Err(GitError::Failed { .. }) => Err(BootstrapError::Missing(vec![
                format!("git config {TRUNK_KEY}"),
                head,
            ])),
            Err(error) => Err(BootstrapError::Unreadable(error.message())),
        }
    }

    /// [`Bootstrap::read`] for the repository that contains `dir`; `None` when no repository
    /// holds it.
    #[must_use]
    pub fn of(dir: &Path) -> Option<Result<Self, BootstrapError>> {
        let common = Git::new(dir).common_dir().ok()?;
        Some(Self::read(&Git::new(common)))
    }

    /// The local tracking ref of the remote trunk.
    #[must_use]
    pub fn tracking_ref(&self) -> String {
        format!("refs/remotes/{}/{}", self.remote, self.trunk)
    }
}

/// Asks the remote for its default branch now (`git remote set-head <remote> --auto`); whether
/// `refs/remotes/<remote>/HEAD` moved off the bootstrap's main. Offline, or unmoved, it did not.
fn refresh_default(git: &Git, bootstrap: &Bootstrap) -> bool {
    let head = format!("refs/remotes/{}/HEAD", bootstrap.remote);
    let before = git.run(&["symbolic-ref", "-q", &head]).ok();
    if git
        .run(&["remote", "set-head", &bootstrap.remote, "--auto"])
        .is_err()
    {
        return false;
    }
    let after = git.run(&["symbolic-ref", "-q", &head]).ok();
    after.is_some() && after != before
}

/// A key of the repository-local git config (`$GIT_COMMON_DIR/config`); `None` when unset.
fn local_config(git: &Git, key: &str) -> Result<Option<String>, BootstrapError> {
    match git.config_get_local(key) {
        Ok(value) => Ok(value.filter(|value| !value.is_empty())),
        // Exit 1 with nothing on stderr: the key is unset. Anything else is not "unset".
        Err(GitError::Failed { stderr, .. }) if stderr.trim().is_empty() => Ok(None),
        Err(error) => Err(BootstrapError::Unreadable(error.message())),
    }
}

/// When [`Repo`] fetches the trunk before it reads the config there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Fetch {
    /// Never: a reader that must not touch the network (the agent hook, `bay doctor`,
    /// `bay install`, `bay status --all`).
    Never,
    /// Only when the tracking ref does not exist yet (before the first fetch).
    IfMissing,
    /// Always first: a command that fetches trunk reads the config at the tip it fetched.
    First,
}

/// What [`Repo::remote_record`] read: the remote's head of a change's chain, and its record.
#[derive(Debug, Clone)]
pub struct RemoteRecord {
    /// The remote's head of the chain.
    pub head: String,
    /// The record at `head`: the remote's view of the change.
    pub record: crate::change::ChangeRecord,
}

pub struct Repo {
    /// Git on the common directory: every view of this repository shares it.
    pub git: Git,
    pub common_dir: PathBuf,
    /// The main work tree.
    pub work_root: PathBuf,
    /// The directory bay was started in (`-C`).
    pub opened_in: PathBuf,
    /// How the trunk was found.
    pub bootstrap: Bootstrap,
    /// The config committed at the trunk tip bay read, with `trunk` and `remote` set to the
    /// bootstrap's.
    pub config: Config,
    /// What an opening fetch ([`Fetch::First`]) found, handed to the first
    /// [`Repo::fetch_trunk`] so one command fetches once.
    prefetched: Mutex<Option<Result<String, GitError>>>,
    /// When this command last fetched trunk, for the result's `freshness` (G80).
    fetched_at: Mutex<Option<String>>,
    /// Whether [`Repo::fetch_evidence_once`] has run.
    evidence_fetched: std::sync::atomic::AtomicBool,
    /// G733: the refspecs one fetch of [`Repo::prefetch`] brought, each taken by the first
    /// fetch of it after, which then asks the remote nothing.
    prefetched_specs: Mutex<std::collections::HashSet<String>>,
    /// G438: what a runner's pass last read from the remote, shared by its visits.
    reads: Mutex<Reads>,
    /// G1318: on the clone of a talk home, the repository the command runs in.
    caller: Option<Box<Self>>,
}

/// G438 (seen 2026-10-28): a runner's pass visits every waiting change, and each
/// visit fetched main, the registry and the queue, and the queue head's chain three times, 10 to
/// 20 s of network a visit only to find that nothing moved. While a pass shares its reads
/// ([`Repo::share_reads`]), a visit reuses what the pass read within [`PASS_READS`] (G779); a visit
/// whose operation may run reads again first, and an operation that moved anything clears them.
///
/// S1 (bay 0.6.0): the reads are the pass's thread's own. A runner places new changes on its
/// heartbeat thread while the pass runs a check (`crate::presence::Beat::meanwhile`); that
/// thread never reuses what the pass read, never fills the reads, and never takes the pass's
/// mark that a read stood in for a fetch, so the pass never claims on a read it did not know
/// was shared. What the placements write goes to this store's refs, which every read sees.
#[derive(Default)]
struct Reads {
    on: bool,
    /// The thread that turned sharing on: the only one that reuses or fills the reads.
    owner: Option<std::thread::ThreadId>,
    trunk: Option<std::time::Instant>,
    registry: Option<std::time::Instant>,
    queue: Option<std::time::Instant>,
    chains: std::collections::HashMap<String, (std::time::Instant, String)>,
    /// G694: when the visit under way began ([`Repo::begin_visit`]). A read made since is the
    /// visit's own: using it again is no shared read.
    visit: Option<std::time::Instant>,
    reused: bool,
}

impl Reads {
    /// Whether the reads are shared, and with the calling thread (S1).
    fn mine(&self) -> bool {
        self.on && self.owner == Some(std::thread::current().id())
    }
}

/// How long a shared read stands for a fetch before work is spent on it (G438): a pre-check run
/// ahead of its turn reads main again past it ([`Repo::shared_read_stale`]).
pub const READ_REUSE: std::time::Duration = std::time::Duration::from_secs(20);

/// G779 (seen 2026-11-18: a runner's visits to changes that only wait in line took
/// 15 to 83 s each, four to eight fetches and up to five pushes, because at load one visit
/// outlasted [`READ_REUSE`] and the next fetched main, the queue, the registry and the head's
/// chain again): how long a shared read stands for a visit that only answers that its change
/// waits. As long as a pass starts operations: a visit that may claim reads again before it
/// claims (G438), and a landing forgets the reads, so only a waiting answer, read again next
/// pass, rests on it.
pub const PASS_READS: std::time::Duration = std::time::Duration::from_secs(300);

/// [`READ_REUSE`], or in a test build `BAY_TEST_READ_FRESH_MS`: a test whose visits must
/// outlast it without waiting sets it to 0.
fn read_fresh() -> std::time::Duration {
    if crate::version::TEST_HOOKS
        && let Some(ms) = std::env::var("BAY_TEST_READ_FRESH_MS")
            .ok()
            .and_then(|ms| ms.parse().ok())
    {
        return std::time::Duration::from_millis(ms);
    }
    READ_REUSE
}

/// The remote state a pass shares between its visits (G438).
#[derive(Clone, Copy)]
pub enum Shared {
    Trunk,
    Registry,
    Queue,
}

/// Why [`Repo::open_with`] could not open a repository.
pub enum OpenError {
    /// No repository holds the directory.
    NoRepository(String),
    /// A repository bay cannot open (a bare one, a config that does not parse or that names
    /// another trunk than the bootstrap, git that cannot be read).
    Known(PathBuf, String),
    /// No bootstrap, or no config at the trunk tip: the refusal's detail.
    ConfigMissing(PathBuf, Value),
}

impl OpenError {
    /// This error as a command's result: the `CONFIG_MISSING` refusal, or a failure.
    #[must_use]
    pub fn into_result(self) -> BayResult {
        match self {
            Self::ConfigMissing(_, detail) => {
                BayResult::blocked(Reason::ConfigMissing).with_detail(detail)
            }
            Self::NoRepository(message) | Self::Known(_, message) => BayResult::failed(message),
        }
    }

    /// This error as a message; a `CONFIG_MISSING` one starts with its code.
    #[must_use]
    pub fn message(&self) -> String {
        let coded = |reason: Reason, detail: &Value| {
            format!(
                "{}: {}",
                reason.code(),
                detail["message"].as_str().unwrap_or_default()
            )
        };
        match self {
            Self::NoRepository(message) | Self::Known(_, message) => message.clone(),
            Self::ConfigMissing(_, detail) => coded(Reason::ConfigMissing, detail),
        }
    }
}

fn missing_bootstrap(missing: &[String]) -> Value {
    json!({
        "message": format!(
            "bay cannot tell which branch is this repository's main: neither {} names it; run bay install --main <name>, or git remote set-head <remote> --auto",
            missing.join(" nor ")
        ),
        "missing": missing,
        "fetched": false,
    })
}

/// G848: the fault of a store whose tracking ref `read` names `named`, a commit the store does
/// not hold (its objects lost), with the opening fetch's error.
fn lost_tip(read: &str, named: &str, fetch_error: Option<String>) -> String {
    let message = format!(
        "the store is damaged: {read} names {named}, a commit it does not hold; git fsck names what else it lacks"
    );
    match fetch_error {
        Some(error) => format!("{message}; the fetch of main failed: {error}"),
        None => message,
    }
}

/// G1384 (seen 2026-12-29: after a power loss a runner's clone said `CONFIG_MISSING` for four
/// hours): the tables that the reftable store `common` lists and holds as empty files. Git reads
/// a store whose newest table is empty as one with no refs, and reports no fault.
pub(crate) fn empty_ref_tables(common: &Path) -> Vec<String> {
    let tables = common.join("reftable");
    std::fs::read_to_string(tables.join("tables.list"))
        .unwrap_or_default()
        .lines()
        .filter(|name| {
            std::fs::metadata(tables.join(name))
                .is_ok_and(|table| table.is_file() && table.len() == 0)
        })
        .map(str::to_owned)
        .collect()
}

/// G1384: the fault of a store that lost `empty` of its ref tables, and with them `read`.
fn lost_tables(read: &str, empty: &[String]) -> String {
    format!(
        "the store is damaged: it holds no {read}, and these ref tables are empty files, as a power loss leaves them: {}; clone it again, or with no process in it take their lines out of reftable/tables.list and fetch",
        empty.join(", ")
    )
}

/// `fetched`: whether the tracking ref exists (a fetch of trunk, or a push, wrote it).
fn missing_config(
    bootstrap: &Bootstrap,
    read: &str,
    fetched: bool,
    fetch_error: Option<String>,
) -> Value {
    let mut message = format!(
        "no {CONFIG_PATH} committed at {read} (main {} from {}); commit one to main: bay reads the config only there, never from a work tree",
        bootstrap.trunk, bootstrap.source
    );
    if let Some(error) = &fetch_error {
        message = format!("{message}; the fetch of main failed: {error}");
    }
    let mut detail = json!({
        "message": message,
        "bootstrap": bootstrap.source,
        "trunk": bootstrap.trunk,
        "ref": read,
        "fetched": fetched,
    });
    if let Some(error) = fetch_error {
        detail["fetch_error"] = json!(error);
    }
    detail
}

impl Repo {
    /// `[runner] parallel_checks` as this box's runner runs it: lowered by the box's cap, never
    /// raised (G898, [`crate::load::parallel_checks_cap`]).
    #[must_use]
    pub fn parallel_checks(&self) -> usize {
        crate::load::parallel_checks_cap(&self.git, &self.config)
            .as_ref()
            .map_or(self.config.parallel_checks(), crate::load::Cap::in_force)
    }

    /// `[runner] ahead` as this box's runner runs it: lowered by the box's cap, never raised
    /// (G898, [`crate::load::ahead_cap`]).
    #[must_use]
    pub fn ahead(&self) -> usize {
        crate::load::ahead_cap(&self.git, &self.config)
            .as_ref()
            .map_or(self.config.ahead(), crate::load::Cap::in_force)
    }

    /// Opens the repository that contains `dir` (the main work tree, a linked worktree, or one
    /// of its views) without a fetch ([`Fetch::Never`]): the agent hook calls it on every tool
    /// call, and a command that needs the config has fetched trunk before its first read
    /// ([`Repo::config_missing`]).
    ///
    /// # Errors
    ///
    /// `dir` is not inside a work repository, its config does not parse, or there is no
    /// bootstrap or no config at the trunk tip (a message that starts `CONFIG_MISSING`).
    pub fn open(dir: &Path) -> Result<Self, String> {
        Self::open_with(dir, Fetch::Never).map_err(|error| error.message())
    }

    /// G810: [`Repo::open`] for `bay hook`, which judges each tool call and must answer within
    /// a few tens of milliseconds: from what the last open read ([`Opened`]), with no Git
    /// process, while every file it rests on is as it was; else [`Repo::open`], whose reads are
    /// then kept for the next.
    ///
    /// # Errors
    ///
    /// As [`Repo::open`].
    pub fn open_quick(dir: &Path) -> Result<Self, String> {
        if let Some(repo) = Self::from_opened(dir) {
            return Ok(repo);
        }
        let repo = Self::open(dir)?;
        repo.keep_opened();
        Ok(repo)
    }

    /// G810: [`Repo::open_known`] for `bay hook`, as [`Repo::open_quick`] is [`Repo::open`]'s.
    ///
    /// # Errors
    ///
    /// As [`Repo::open_known`].
    pub fn open_known_quick(dir: &Path) -> Result<Self, (Option<PathBuf>, String)> {
        if let Some(repo) = Self::from_opened(dir) {
            return Ok(repo);
        }
        let repo = Self::open_known(dir)?;
        repo.keep_opened();
        Ok(repo)
    }

    /// The repository [`Opened`] records for `dir`, when every file it rests on is as it was.
    fn from_opened(dir: &Path) -> Option<Self> {
        if given_config_may_matter() {
            return None;
        }
        let common = Git::new(dir).common_dir_on_disk()?;
        crate::ref_move::share(&common).ok()?;
        let text = std::fs::read_to_string(common.join("bay").join(OPENED_FILE)).ok()?;
        let opened: Opened = serde_json::from_str(&text).ok()?;
        if std::fs::canonicalize(&opened.common_dir).ok()? != common
            || opened.environment != config_environment()
            || opened
                .stamps
                .iter()
                .any(|(path, stamp)| crate::git::file_stamp(path) != *stamp)
        {
            return None;
        }
        let mut config = Config::parse(&opened.config).ok()?;
        config.trunk = Some(opened.trunk.clone());
        config.remote = Some(opened.remote.clone());
        let bootstrap = Bootstrap {
            remote: opened.remote,
            trunk: opened.trunk,
            source: opened.source,
        };
        // 0.7.0: a store opened from its last open finds its route at its first call to a remote
        // ([`resolve_route`]), so a tool call judged here reads no config (G810).
        Some(Self {
            git: Git::new(&opened.common_dir),
            opened_in: dir.to_path_buf(),
            common_dir: opened.common_dir,
            work_root: opened.work_root,
            bootstrap,
            config,
            fetched_at: Mutex::new(None),
            prefetched: Mutex::new(None),
            evidence_fetched: std::sync::atomic::AtomicBool::new(false),
            prefetched_specs: Mutex::new(std::collections::HashSet::new()),
            reads: Mutex::new(Reads::default()),
            caller: None,
        })
    }

    /// Keeps what this open read for [`Repo::open_quick`]: the config at the trunk tip, the
    /// bootstrap, and what each file they rest on is now (the config files its read listed, and
    /// the trunk's tracking ref: its loose file and `packed-refs`, or a reftable's table list).
    /// Best effort: a record that cannot be written is opened again next time.
    fn keep_opened(&self) {
        if given_config_may_matter() {
            return;
        }
        let Ok(Some(tip)) = self
            .git
            .ref_target(&format!("{}^{{commit}}", self.bootstrap.tracking_ref()))
        else {
            return;
        };
        let Ok(Some(config)) = committed_config(&self.git, &tip) else {
            return;
        };
        let Some(mut stamps) = self.git.config_stamps() else {
            return;
        };
        let refs: Vec<PathBuf> = if self.common_dir.join("reftable").is_dir() {
            vec![self.common_dir.join("reftable").join("tables.list")]
        } else {
            vec![
                self.common_dir.join(self.bootstrap.tracking_ref()),
                self.common_dir.join("packed-refs"),
                self.common_dir
                    .join(format!("refs/remotes/{}/HEAD", self.bootstrap.remote)),
            ]
        };
        stamps.extend(
            refs.into_iter()
                .map(|path| (path.clone(), crate::git::file_stamp(&path))),
        );
        let opened = Opened {
            environment: config_environment(),
            common_dir: self.common_dir.clone(),
            work_root: self.work_root.clone(),
            remote: self.bootstrap.remote.clone(),
            trunk: self.bootstrap.trunk.clone(),
            source: self.bootstrap.source.clone(),
            config,
            stamps,
        };
        let dir = self.common_dir.join("bay");
        let path = dir.join(OPENED_FILE);
        let tmp = dir.join(format!("{OPENED_FILE}.{}", std::process::id()));
        if let Ok(text) = serde_json::to_string(&opened)
            && std::fs::create_dir_all(&dir).is_ok()
            && std::fs::write(&tmp, text).is_ok()
        {
            let _ = crate::durable::rename(&tmp, &path);
        }
    }

    /// [`Repo::open`] for a command that fetches trunk: it fetches first, then reads the
    /// config at the tip it fetched. Offline, it reads the tracking ref as it is.
    ///
    /// # Errors
    ///
    /// As [`Repo::open_with`].
    pub fn open_fetched(dir: &Path) -> Result<Self, OpenError> {
        Self::open_with(dir, Fetch::First)
    }

    /// G775: [`Repo::open_fetched`] whose one opening fetch also brings `reads`, refspecs that
    /// never fail on a remote without their refs (patterns). Each is then taken once by
    /// [`Repo::take_prefetched`], as a [`Repo::prefetch`] of it would be: a command that knows
    /// its reads before it opens asks the remote once for all of them.
    ///
    /// # Errors
    ///
    /// As [`Repo::open_fetched`].
    pub fn open_fetched_with(dir: &Path, reads: &[String]) -> Result<Self, OpenError> {
        Self::open_reading(dir, Fetch::First, reads)
    }

    /// [`Repo::open`], whose error carries the common git directory when `dir` is in a
    /// repository bay cannot open, and `None` when no repository holds `dir`.
    ///
    /// # Errors
    ///
    /// As [`Repo::open`].
    pub fn open_known(dir: &Path) -> Result<Self, (Option<PathBuf>, String)> {
        Self::open_with(dir, Fetch::Never).map_err(|error| {
            let message = error.message();
            match error {
                OpenError::NoRepository(_) => (None, message),
                OpenError::Known(common, _) | OpenError::ConfigMissing(common, _) => {
                    (Some(common), message)
                }
            }
        })
    }

    /// The `CONFIG_MISSING` refusal for a command that needs the trunk or policy, when `dir`
    /// is in a work repository with no bootstrap or no config at the trunk tip. Before
    /// the first fetch it fetches trunk with the bootstrap's remote and trunk. `None` otherwise:
    /// the command opens the repository itself and reports any other fault.
    #[must_use]
    pub fn config_missing(dir: &Path) -> Option<BayResult> {
        match Self::open_with(dir, Fetch::IfMissing) {
            Err(error @ OpenError::ConfigMissing(..)) => Some(error.into_result()),
            _ => None,
        }
    }

    /// Opens the repository that contains `dir`, fetching trunk as `fetch` says.
    ///
    /// # Errors
    ///
    /// See [`OpenError`].
    pub fn open_with(dir: &Path, fetch: Fetch) -> Result<Self, OpenError> {
        Self::open_reading(dir, fetch, &[])
    }

    /// [`Repo::open_with`], whose opening fetch, when it makes one, also brings `reads`.
    #[allow(clippy::too_many_lines)]
    fn open_reading(dir: &Path, fetch: Fetch, reads: &[String]) -> Result<Self, OpenError> {
        let here = Git::new(dir);
        let common = here
            .common_dir()
            .map_err(|error| OpenError::NoRepository(error.message()))?;
        let common_dir = PathBuf::from(common);
        let known = |message: String| OpenError::Known(common_dir.clone(), message);
        let work_root = if common_dir.file_name().is_some_and(|name| name == ".git") {
            common_dir
                .parent()
                .map(Path::to_path_buf)
                .ok_or_else(|| known("the git directory has no parent".to_owned()))?
        } else {
            return Err(known(format!(
                "{} is a bare repository; run bay in a work repository",
                common_dir.display()
            )));
        };
        // G1194: a store a runner is moving to reftable is opened once the move has ended, and
        // this process holds it from moving again while it lives.
        crate::ref_move::share(&common_dir).map_err(known)?;
        let git = Git::new(&common_dir);
        let bootstrap = match Bootstrap::read(&git) {
            Ok(bootstrap) => bootstrap,
            Err(BootstrapError::Missing(missing)) => {
                let empty = empty_ref_tables(&common_dir);
                if !empty.is_empty() {
                    return Err(known(lost_tables("ref that names main", &empty)));
                }
                return Err(OpenError::ConfigMissing(
                    common_dir.clone(),
                    missing_bootstrap(&missing),
                ));
            }
            Err(BootstrapError::Unreadable(message)) => return Err(known(message)),
        };
        let tracking = bootstrap.tracking_ref();
        let tip_of = |git: &Git| {
            git.ref_target(&format!("{tracking}^{{commit}}"))
                .map_err(|error| error.message())
        };
        let mut prefetched = None;
        let mut fetch_error = None;
        let mut brought = Vec::new();
        let mut have = tip_of(&git).map_err(known)?;
        if fetch == Fetch::First || (fetch == Fetch::IfMissing && have.is_none()) {
            // 0.7.0: the opening fetch goes where the config at the tip this store holds sends
            // it; the config read after the fetch decides from then on. A config that does not
            // load here leaves the fetch with the hosted remote, and the read after it decides.
            let held = have.as_deref().and_then(|tip| Config::at(&git, tip).ok());
            let route = origin_route(&git, &bootstrap, held.as_ref()).map_err(known)?;
            crate::git::set_route(&common_dir, route);
            let fetched;
            (fetched, brought) = opening_fetch(&git, &bootstrap, &work_root, reads);
            if let Err(error) = &fetched {
                fetch_error = Some(error.message());
            }
            prefetched = Some(fetched);
            // G200: only a fetch moves the tracking ref here, so only after one is it read again.
            have = tip_of(&git).map_err(known)?;
        }
        let Some(tip) = have else {
            // G848: a ref that names a commit this store does not hold is a damaged store, never
            // a project with no config. git reads the ref without its object.
            if let Ok(named) = git.run(&["rev-parse", "--verify", "-q", &tracking])
                && git.run(&["cat-file", "-e", &named]).is_err()
            {
                return Err(known(lost_tip(&tracking, &named, fetch_error)));
            }
            let empty = empty_ref_tables(&common_dir);
            if !empty.is_empty() {
                return Err(known(lost_tables(&tracking, &empty)));
            }
            return Err(OpenError::ConfigMissing(
                common_dir.clone(),
                missing_config(&bootstrap, &tracking, false, fetch_error),
            ));
        };
        let text = committed_config(&git, &tip)
            .map_err(|message| known(format!("{tracking}:{CONFIG_PATH}: {message}")))?;
        let Some(text) = text else {
            return Err(OpenError::ConfigMissing(
                common_dir.clone(),
                missing_config(&bootstrap, &tracking, true, None),
            ));
        };
        let mut config = match Config::parse(&text) {
            Ok(config) => config,
            // B2 for the config: a main whose config does not load is judged by the last one
            // that does (`Config::at`).
            Err(message) => Config::at(&git, &tip)
                .map_err(|_| known(format!("{tracking}:{CONFIG_PATH}: {message}")))?,
        };
        // The config cannot move the trunk it was read from: a committed `trunk` or `remote`
        // other than the bootstrap's is refused, never followed.
        for (key, named, used) in [
            ("main", config.trunk.as_deref(), &bootstrap.trunk),
            ("remote", config.remote.as_deref(), &bootstrap.remote),
        ] {
            if let Some(named) = named
                && named != used
            {
                // A clone keeps the remote's default branch as it was when cloned. When main came
                // from it, the remote is asked once for its default now (the host's owner sets
                // it, never a change), so a clone needs no step of its own after the default moves.
                if key == "main"
                    && bootstrap.source == format!("refs/remotes/{}/HEAD", bootstrap.remote)
                    && refresh_default(&git, &bootstrap)
                {
                    return Self::open_reading(dir, fetch, reads);
                }
                return Err(known(format!(
                    "{tracking}:{CONFIG_PATH} names {key} \"{named}\", but this repository's {key} is \"{used}\" (main from {}); make \"{named}\" the remote's default branch, or run bay install --{key} {named}",
                    bootstrap.source
                )));
            }
        }
        config.trunk = Some(bootstrap.trunk.clone());
        config.remote = Some(bootstrap.remote.clone());
        let route = origin_route(&git, &bootstrap, Some(&config)).map_err(known)?;
        crate::git::set_route(&common_dir, route);
        Ok(Self {
            git,
            opened_in: dir.to_path_buf(),
            common_dir,
            work_root,
            bootstrap,
            config,
            fetched_at: Mutex::new(
                prefetched
                    .as_ref()
                    .is_some_and(Result::is_ok)
                    .then(crate::clock::now_rfc3339),
            ),
            prefetched: Mutex::new(prefetched),
            evidence_fetched: std::sync::atomic::AtomicBool::new(false),
            prefetched_specs: Mutex::new(brought.into_iter().collect()),
            reads: Mutex::new(Reads::default()),
            caller: None,
        })
    }

    /// G1318: this clone of a talk home, used by a command that runs in `caller`.
    #[must_use]
    pub fn called_from(mut self, caller: Self) -> Self {
        self.caller = Some(Box::new(caller));
        self
    }

    /// G1318: the repository the command runs in, whose actor, keys, machine and changes a talk
    /// is about: this one, unless this is the clone of a talk home.
    #[must_use]
    pub fn caller(&self) -> &Self {
        self.caller.as_deref().unwrap_or(self)
    }

    /// G1318: whether this is the clone of a talk home, used from another repository.
    #[must_use]
    pub fn is_home(&self) -> bool {
        self.caller.is_some()
    }

    /// G1318: the repository the command runs in, this one given up when it is a talk home's.
    #[must_use]
    pub fn into_caller(self) -> Self {
        match self.caller {
            Some(caller) => *caller,
            None => self,
        }
    }

    /// G438: from now on (`on`) a visit may reuse what this process read from the remote within
    /// [`PASS_READS`] (G779); what was read before is forgotten either way.
    pub fn share_reads(&self, on: bool) {
        if let Ok(mut reads) = self.reads.lock() {
            *reads = Reads {
                on,
                owner: on.then(|| std::thread::current().id()),
                ..Reads::default()
            };
        }
    }

    /// G438: forgets what was read, so the next read fetches. Only the thread that shares the
    /// reads forgets them (S1).
    pub fn forget_reads(&self) {
        if let Ok(mut reads) = self.reads.lock()
            && reads.mine()
        {
            *reads = Reads {
                on: true,
                owner: reads.owner,
                ..Reads::default()
            };
        }
    }

    /// G438: whether a read since the last call stood in for a fetch. Another thread's call
    /// never takes the mark (S1).
    pub fn took_shared_read(&self) -> bool {
        self.reads
            .lock()
            .is_ok_and(|mut reads| reads.mine() && std::mem::take(&mut reads.reused))
    }

    /// G779: whether this pass's shared read of `what` is older than [`READ_REUSE`], so work
    /// spent on it (a pre-check ahead of its turn) reads it again first. `false` when the reads
    /// are not shared with this thread or `what` was never read.
    #[must_use]
    pub fn shared_read_stale(&self, what: Shared) -> bool {
        let Ok(reads) = self.reads.lock() else {
            return false;
        };
        if !reads.mine() {
            return false;
        }
        let stamp = match what {
            Shared::Trunk => reads.trunk,
            Shared::Registry => reads.registry,
            Shared::Queue => reads.queue,
        };
        stamp.is_some_and(|at| at.elapsed() >= read_fresh())
    }

    /// G779: before work is spent on main as this pass read it: whether main still stands
    /// there. A shared read of main older than [`READ_REUSE`] is read again (and stands for
    /// the pass from now); a fresher one, or reads not shared, is taken as it is.
    ///
    /// # Errors
    ///
    /// The fetch fails, or the tracking ref cannot be read.
    pub fn trunk_still(&self, trunk: &str) -> Result<bool, GitError> {
        if !self.shared_read_stale(Shared::Trunk) {
            return Ok(true);
        }
        let tip = self.fetch_trunk()?;
        if let Ok(mut reads) = self.reads.lock()
            && reads.mine()
        {
            reads.trunk = Some(std::time::Instant::now());
        }
        Ok(tip == trunk)
    }

    /// G779: `head`, the chain head of `change` this process read from the remote just now, is
    /// the pass's shared read of it, so the pass's first visit does not fetch it again.
    pub fn note_chain(&self, change: &str, head: &str) {
        if let Ok(mut reads) = self.reads.lock()
            && reads.mine()
        {
            reads.chains.insert(
                change.to_owned(),
                (std::time::Instant::now(), head.to_owned()),
            );
        }
    }

    /// G694: a visit begins at `at` (now, or G789 the take of the head it visits): what it
    /// read from then on is its own, and only a read made before it marks the visit as using a
    /// shared one.
    pub fn begin_visit(&self, at: std::time::Instant) {
        if let Ok(mut reads) = self.reads.lock()
            && reads.mine()
        {
            reads.visit = Some(at);
            reads.reused = false;
        }
    }

    /// G694 (seen 2026-11-10: a runner's pass fetched the queue four times): a visit
    /// that used a shared read reads again only what was read before it began. What it fetched
    /// itself is as fresh as a second fetch would be, so main, the registry, the queue and the
    /// head's chain are no longer all fetched again for one of them.
    pub fn read_again(&self) {
        if let Ok(mut guard) = self.reads.lock()
            && guard.mine()
        {
            let reads = &mut *guard;
            let Some(visit) = reads.visit else {
                *reads = Reads {
                    on: true,
                    owner: reads.owner,
                    ..Reads::default()
                };
                return;
            };
            let before = |at: &Option<std::time::Instant>| at.is_some_and(|at| at < visit);
            for stamp in [&mut reads.trunk, &mut reads.registry, &mut reads.queue] {
                if before(stamp) {
                    *stamp = None;
                }
            }
            reads.chains.retain(|_, (at, _)| *at >= visit);
            reads.reused = false;
        }
    }

    /// G694: what the pass read of `what` at `at`, before it shared its reads, stands as a
    /// shared read from then on: the queue its deadlines read is not fetched again for its
    /// first visit.
    pub fn read_at(&self, what: Shared, at: std::time::Instant) {
        if let Ok(mut reads) = self.reads.lock()
            && reads.mine()
        {
            let stamp = match what {
                Shared::Trunk => &mut reads.trunk,
                Shared::Registry => &mut reads.registry,
                Shared::Queue => &mut reads.queue,
            };
            *stamp = Some(at);
        }
    }

    /// G438: whether the shared read of `what` may stand for a fetch now (and the visit is
    /// marked as using one); when not, the caller fetches and this stamps it as read now. On
    /// any thread but the one that shares the reads, never (S1).
    pub fn reuses(&self, what: Shared) -> bool {
        let Ok(mut reads) = self.reads.lock() else {
            return false;
        };
        if !reads.mine() {
            return false;
        }
        let stamp = match what {
            Shared::Trunk => &mut reads.trunk,
            Shared::Registry => &mut reads.registry,
            Shared::Queue => &mut reads.queue,
        };
        if let Some(at) = *stamp
            && at.elapsed() < PASS_READS
        {
            // G694: a read the visit made itself is its own, not a shared one.
            if reads.visit.is_none_or(|visit| at < visit) {
                reads.reused = true;
            }
            return true;
        }
        *stamp = Some(std::time::Instant::now());
        false
    }

    /// [`Repo::fetch_trunk`], or the tracking ref the pass read within [`PASS_READS`] (G438, G779).
    ///
    /// # Errors
    ///
    /// The fetch fails, or the tracking ref cannot be read.
    pub fn read_trunk(&self) -> Result<String, GitError> {
        if self.reuses(Shared::Trunk)
            && let Some(tip) = self.git.ref_target(&self.bootstrap.tracking_ref())?
        {
            return Ok(tip);
        }
        self.fetch_trunk()
    }

    /// [`Repo::fetch_registry`], unless the pass read it within [`PASS_READS`] (G438, G779).
    pub fn read_registry(&self) {
        if !self.reuses(Shared::Registry) {
            self.fetch_registry();
        }
    }

    /// [`Repo::remote_chain`], or the head the pass read within [`PASS_READS`] (G438, G779).
    ///
    /// # Errors
    ///
    /// The remote cannot be read.
    pub fn read_chain(&self, change: &str) -> Result<String, GitError> {
        if let Ok(mut reads) = self.reads.lock()
            && reads.mine()
            && let Some((at, head)) = reads.chains.get(change).cloned()
            && at.elapsed() < PASS_READS
        {
            if reads.visit.is_none_or(|visit| at < visit) {
                reads.reused = true;
            }
            return Ok(head);
        }
        let head = self.remote_chain(change)?;
        if let Ok(mut reads) = self.reads.lock()
            && reads.mine()
        {
            reads
                .chains
                .insert(change.to_owned(), (std::time::Instant::now(), head.clone()));
        }
        Ok(head)
    }

    #[must_use]
    pub fn views_dir(&self) -> PathBuf {
        views_root(&self.common_dir)
    }

    /// Where a view went before G663, and where one still open there stays.
    #[must_use]
    pub fn inner_views_dir(&self) -> PathBuf {
        inner_views_root(&self.common_dir)
    }

    /// Every directory that may hold a view of this repository.
    #[must_use]
    pub fn views_dirs(&self) -> Vec<PathBuf> {
        views_dirs_of(&self.common_dir)
    }

    /// The directory of change `id`'s view and journal: the inner one while it holds either,
    /// else [`Self::views_dir`].
    #[must_use]
    pub fn view_home(&self, id: &str) -> PathBuf {
        let inner = self.inner_views_dir();
        if inner.join(id).exists() || inner.join(format!("{id}.journal")).exists() {
            inner
        } else {
            self.views_dir()
        }
    }

    #[must_use]
    pub fn view_path(&self, id: &str) -> PathBuf {
        self.view_home(id).join(id)
    }

    #[must_use]
    pub fn remote(&self) -> &str {
        &self.bootstrap.remote
    }

    #[must_use]
    pub fn trunk(&self) -> &str {
        &self.bootstrap.trunk
    }

    /// The local tracking ref of the remote trunk.
    #[must_use]
    pub fn trunk_tracking_ref(&self) -> String {
        self.bootstrap.tracking_ref()
    }

    /// Fetches the remote trunk and returns its tip. A fetch that succeeds is recorded for the
    /// coordination cache (`crate::coord`), which the command writes when it finishes. The
    /// first call after [`Repo::open_fetched`] returns what that opening fetch found.
    ///
    /// # Errors
    ///
    /// The fetch fails or the remote has no trunk.
    pub fn fetch_trunk(&self) -> Result<String, GitError> {
        let opened = self.prefetched.lock().ok().and_then(|mut slot| slot.take());
        if let Some(opened) = opened {
            return opened;
        }
        let fetched = fetch_into(&self.git, &self.bootstrap, &self.work_root, &[]);
        if fetched.is_ok()
            && let Ok(mut at) = self.fetched_at.lock()
        {
            *at = Some(crate::clock::now_rfc3339());
        }
        fetched
    }

    /// [`Repo::fetch_trunk`], never the opening fetch's result: the remote's trunk now (G551).
    ///
    /// # Errors
    ///
    /// The fetch fails or the remote has no trunk.
    pub fn refetch_trunk(&self) -> Result<String, GitError> {
        if let Ok(mut slot) = self.prefetched.lock() {
            slot.take();
        }
        self.fetch_trunk()
    }

    /// The trunk a result reflects: the tracking ref's tip, and when this command fetched it,
    /// or that it read the local cache without a fetch (G80). `None` before
    /// the first fetch, when there is no tracking ref.
    #[must_use]
    pub fn freshness(&self) -> Option<crate::result::Freshness> {
        let trunk = self
            .git
            .ref_target(&self.bootstrap.tracking_ref())
            .ok()
            .flatten()?;
        let fetched_at = self
            .fetched_at
            .lock()
            .ok()
            .and_then(|at| at.clone())
            .unwrap_or_else(|| crate::status::CACHED.to_owned());
        Some(crate::result::Freshness { trunk, fetched_at })
    }

    /// G733 (a measurement, 2026-11-15: agents' `bay start` took 9.7 s at the median, five round
    /// trips to the remote one after another: trunk, the intent's claims, the shard index, the
    /// registry and the push): fetches `refspecs` in one round trip. Each is then taken once by
    /// [`Repo::take_prefetched`], so the first fetch of it after asks the remote nothing and a
    /// second (a re-read after a lost race) asks again. A fetch that fails leaves none taken:
    /// each is fetched alone as before (a remote without one of the refs refuses the whole).
    pub fn prefetch(&self, refspecs: &[String]) {
        // G775: what the opening fetch already brought is not asked for again.
        let refspecs: Vec<&String> = match self.prefetched_specs.lock() {
            Ok(specs) => refspecs
                .iter()
                .filter(|spec| !specs.contains(*spec))
                .collect(),
            Err(_) => refspecs.iter().collect(),
        };
        if refspecs.is_empty() {
            return;
        }
        let mut args = vec!["fetch", "-q", "--no-tags", self.remote()];
        args.extend(refspecs.iter().map(|spec| spec.as_str()));
        if self.git.run(&args).is_ok()
            && let Ok(mut specs) = self.prefetched_specs.lock()
        {
            specs.extend(refspecs.into_iter().cloned());
        }
    }

    /// Whether [`Repo::prefetch`] or the opening fetch brought `refspec` and no fetch has taken
    /// it yet, leaving it untaken.
    #[must_use]
    pub fn has_prefetched(&self, refspec: &str) -> bool {
        self.prefetched_specs
            .lock()
            .is_ok_and(|specs| specs.contains(refspec))
    }

    /// Whether [`Repo::prefetch`] brought `refspec` and no fetch has taken it yet; taking it.
    #[must_use]
    pub fn take_prefetched(&self, refspec: &str) -> bool {
        self.prefetched_specs
            .lock()
            .is_ok_and(|mut specs| specs.remove(refspec))
    }

    /// G775: the registry as a pattern, which a remote without one answers with nothing rather
    /// than refusing the fetch it rides in. No other ref of bay's begins with the registry's name.
    /// Brought by the opening fetch, it stands for [`Repo::registry_refspec`].
    #[must_use]
    pub fn registry_pattern() -> String {
        let name = crate::registry::REGISTRY_REF;
        format!("+{name}*:{name}*")
    }

    /// The refspec [`Repo::fetch_registry`] fetches.
    #[must_use]
    pub fn registry_refspec() -> String {
        let name = crate::registry::REGISTRY_REF;
        format!("+{name}:{name}")
    }

    /// Fetches `refs/bay/registry` when the remote has one. A remote without a registry leaves
    /// the local one as it is.
    pub fn fetch_registry(&self) {
        let refspec = Self::registry_refspec();
        if self.take_prefetched(&refspec) {
            return;
        }
        let _ = self
            .git
            .run(&["fetch", "-q", "--no-tags", self.remote(), &refspec]);
    }

    /// Fetches every other writer's evidence notes ref from the remote, so an operation
    /// resumed on this machine sees the records its earlier attempts wrote elsewhere.
    /// The refs of `keys`' own names (its producer and its reviewer) are never fetched: only
    /// this machine writes them, a record written here whose push failed would be lost, and a
    /// remote copy this machine did not write is a collision its push reports. Best effort:
    /// offline, the local records are what this machine can see.
    pub fn fetch_evidence(&self, keys: &crate::signing::Keys) {
        self.fetch_evidence_with(keys, &[]);
    }

    /// [`Repo::fetch_evidence`], with the refs of `more` (forced refspecs) in the same fetch: G822,
    /// a runner's post pass reads the presences with the notes, at no second round trip.
    pub fn fetch_evidence_with(&self, keys: &crate::signing::Keys, more: &[String]) {
        let evidence = Self::evidence_refspecs(keys);
        let mut args = vec!["fetch", "-q", "--no-tags", self.remote()];
        args.extend(evidence.iter().map(String::as_str));
        args.extend(more.iter().map(String::as_str));
        let _ = self.git.run(&args);
    }

    /// The refspecs of every other writer's evidence notes ([`Repo::fetch_evidence`]): one forced
    /// pattern of them all, and an exclusion of each of `keys`' own names. Seen in use
    /// (2026-10-27): listing the remote's notes refs first cost a second round trip on every
    /// fetch, and a status read fetched them twice. One fetch of the pattern, this machine's own
    /// refs excluded, reads the same refs. A status sweep asks by the same refspecs (G850).
    #[must_use]
    pub fn evidence_refspecs(keys: &crate::signing::Keys) -> Vec<String> {
        let prefix = crate::evidence::EVIDENCE_PREFIX;
        std::iter::once(format!("+{prefix}*:{prefix}*"))
            .chain(
                keys.own_names()
                    .into_iter()
                    .map(|name| format!("^{}", crate::evidence::notes_ref(name))),
            )
            .collect()
    }

    /// [`Repo::fetch_evidence`], at most once in this process for this repository: a command that
    /// judges evidence in several places reads the remote's notes once. Never for a runner,
    /// whose passes each need the remote's newest.
    pub fn fetch_evidence_once(&self, keys: &crate::signing::Keys) {
        if !self
            .evidence_fetched
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.fetch_evidence(keys);
        }
    }

    /// G615: a sweep brought the evidence notes, so [`Repo::fetch_evidence_once`] fetches none.
    pub(crate) fn swept_evidence(&self) {
        self.evidence_fetched
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Fetches `refs` (full ref names) from the remote into the same names. A ref the
    /// remote lacks is an error.
    ///
    /// # Errors
    ///
    /// The fetch fails.
    pub fn fetch_refs(&self, refs: &[String]) -> Result<(), GitError> {
        let mut args = vec!["fetch", "-q", "--no-tags", self.remote()];
        let refspecs: Vec<String> = refs.iter().map(|name| format!("+{name}:{name}")).collect();
        args.extend(refspecs.iter().map(String::as_str));
        self.git.run(&args).map(|_| ())
    }

    /// The remote's head of `change`'s chain, read by the one rule every reader of a remote
    /// chain follows (G199, G289, G294): this store's chain ref is never moved back, and no
    /// commit it holds is lost.
    ///
    /// - A fast-forward fetch into the chain ref is tried first: it creates a chain this store
    ///   lacks, and moves one the remote's head descends from.
    /// - When git refuses it, the remote's head is fetched into `refs/bay/fetch/<id>`, read and
    ///   the ref removed again; `FETCH_HEAD` is never read, since a fetch that fails can leave it
    ///   holding another change's chain. The local chain is then created at the remote's head,
    ///   or moved to it only when it descends from the local head, each by compare-and-swap.
    /// - A local chain ahead of the remote's (the remote's head is its ancestor) is kept where
    ///   it is. Its commits are work not yet pushed, such as an offline request, and a push
    ///   takes them on as a fast-forward: its writer's, or `receipts::sync`'s.
    /// - A local chain apart from the remote's (neither descends from the other) can never be
    ///   pushed without force, and no bay process forces one: a process left it that died
    ///   between its write and its push, or offline work the remote moved on from. It is set
    ///   aside under `refs/bay/kept/<id>/<sha>` first, then the chain ref moves to the
    ///   remote's head by compare-and-swap: nothing is lost, and no compare-and-swap on the
    ///   ref keeps losing to it (G294). A live process never leaves its own lost write there
    ///   to be set aside: it takes it back itself (`publish::Ctx`).
    /// - A retention cut, the remote's one rewrite of a chain, made only once the change
    ///   closed and its window passed, replaces the local chain, again by compare-and-swap on
    ///   the head read.
    ///
    /// No caller forces a chain ref over its local copy, and the executor never does either:
    /// it goes on from the remote's head. The sync at the start of each executor pass pushes
    /// local work ahead of the remote first.
    ///
    /// # Errors
    ///
    /// The remote cannot be read, or lacks the chain.
    pub fn remote_chain(&self, change: &str) -> Result<String, GitError> {
        let git = &self.git;
        let name = crate::change::change_ref(change);
        let lease = crate::lease::refspec_of(change);
        let args = self.chain_fetch(change);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        if git.run(&args).is_ok()
            && let Some(head) = git.ref_target(&name)?
        {
            return Ok(head);
        }
        let fetched = format!("{}{change}", crate::scratch::own(crate::names::FETCH));
        git.run(&[
            "fetch",
            "-q",
            "--prune",
            "--no-tags",
            self.remote(),
            &format!("+{name}:{fetched}"),
            &lease,
        ])?;
        let remote = git.run(&["rev-parse", "--verify", &fetched])?;
        let _ = git.run(&["update-ref", "-d", &fetched, &remote]);
        self.settle_chain(change, &remote)?;
        Ok(remote)
    }

    /// The fetch [`Repo::remote_chain`] reads `change`'s chain with first; G787: the holder's
    /// lease comes in the same round trip, pruned (`crate::lease`). G734: a merge starts this
    /// very call early (`publish::read_ahead`), and a read started early is taken only by a call
    /// with the same arguments, so both build them here.
    #[must_use]
    pub fn chain_fetch(&self, change: &str) -> Vec<String> {
        let name = crate::change::change_ref(change);
        [
            "fetch",
            "-q",
            "--prune",
            "--no-tags",
            self.remote(),
            &format!("{name}:{name}"),
            &crate::lease::refspec_of(change),
        ]
        .map(str::to_owned)
        .to_vec()
    }

    /// [`Repo::remote_chain`] for each of `changes`, in one fetch per 200 of them rather than
    /// one or two each: what `bay status` refreshes when it lists changes (the 0.5.3 status
    /// patch). A batch the remote refuses whole (a change it lacks) is read one by one. Returns
    /// each change that could not be read even alone, with Git's words (G434).
    pub fn remote_chains(&self, changes: &[String]) -> Vec<(String, String)> {
        let git = &self.git;
        let mut unread = Vec::new();
        for batch in changes.chunks(200) {
            let mut specs: Vec<String> = batch
                .iter()
                .map(|change| {
                    format!(
                        "+{}:{}{change}",
                        crate::change::change_ref(change),
                        crate::scratch::own(crate::names::FETCH)
                    )
                })
                .collect();
            // G787: the leases come in the same round trip, pruned (`crate::lease`).
            specs.push(crate::lease::refspec());
            let mut args = vec!["fetch", "-q", "--prune", "--no-tags", self.remote()];
            args.extend(specs.iter().map(String::as_str));
            if git.run(&args).is_err() {
                for change in batch {
                    if let Err(error) = self.remote_chain(change) {
                        unread.push((change.clone(), error.message()));
                    }
                }
                continue;
            }
            self.settle_fetched(batch);
        }
        unread
    }

    /// Settles each of `changes` on the head [`Repo::remote_chains`] fetched for it, and
    /// deletes the fetched refs. G611: the fetched heads and this store's chain refs are read
    /// in one `cat-file` each and the fetched refs deleted in one transaction; a chain already
    /// at its remote head is not touched (seen 2026-10-31: three git processes a
    /// change, about 2 s a status of 48 changes). A read that fails settles one by one.
    pub(crate) fn settle_fetched(&self, changes: &[String]) {
        let git = &self.git;
        let fetched: Vec<String> = changes
            .iter()
            .map(|change| format!("{}{change}", crate::scratch::own(crate::names::FETCH)))
            .collect();
        let chains: Vec<String> = changes
            .iter()
            .map(|change| crate::change::change_ref(change))
            .collect();
        let (Ok(remotes), Ok(locals)) = (git.object_ids(&fetched), git.object_ids(&chains)) else {
            for (change, fetched) in changes.iter().zip(&fetched) {
                if let Ok(remote) = git.run(&["rev-parse", "--verify", fetched]) {
                    let _ = git.run(&["update-ref", "-d", fetched, &remote]);
                    let _ = self.settle_chain(change, &remote);
                }
            }
            return;
        };
        let mut deletes = String::new();
        for (((change, fetched), remote), local) in
            changes.iter().zip(&fetched).zip(remotes).zip(locals)
        {
            let Some(remote) = remote else {
                continue;
            };
            let _ = writeln!(deletes, "delete {fetched} {remote}");
            if local.as_deref() != Some(remote.as_str()) {
                let _ = self.settle_chain(change, &remote);
            }
        }
        if !deletes.is_empty() {
            let _ = git.run_with(&["update-ref", "--stdin"], &[], Some(deletes.as_bytes()));
        }
    }

    /// Moves this store's chain ref of `change` to the remote's head `remote` as
    /// [`Repo::remote_chain`] does: forward only, a retention cut taken, local work kept.
    pub(crate) fn settle_chain(&self, change: &str, remote: &str) -> Result<(), GitError> {
        let git = &self.git;
        let name = crate::change::change_ref(change);
        let remote = remote.to_owned();
        match git.ref_target(&name)? {
            None => {
                let _ = git.run(&["update-ref", &name, &remote, ""]);
            }
            Some(local) if local == remote => {}
            Some(local)
                if git.is_ancestor(&local, &remote).unwrap_or(false)
                    || crate::change::Chain::new(git)
                        .record_at(&remote)
                        .is_ok_and(|record| record.retention_cut && record.id == change) =>
            {
                let _ = git.run(&["update-ref", &name, &remote, &local]);
            }
            // Ahead of the remote's, or not readable: kept where it is.
            Some(local) if git.is_ancestor(&remote, &local).unwrap_or(true) => {}
            // Apart: set aside first, so moving the chain ref never drops it.
            Some(local) => {
                let kept = format!("{}{change}/{local}", crate::names::KEPT);
                if git.run(&["update-ref", &kept, &local]).is_ok() {
                    let _ = git.run(&["update-ref", &name, &remote, &local]);
                }
            }
        }
        Ok(())
    }

    /// [`Repo::remote_chain`] and the record at the remote's head: the remote's view of the
    /// change, whatever this store's chain ref keeps.
    ///
    /// # Errors
    ///
    /// The remote cannot be read, lacks the chain, or its record does not parse.
    pub fn remote_record(&self, change: &str) -> Result<RemoteRecord, String> {
        let head = self.remote_chain(change).map_err(|error| error.message())?;
        let record = crate::change::Chain::new(&self.git)
            .record_at(&head)
            .map_err(|error| error.message())?;
        Ok(RemoteRecord { head, record })
    }

    /// Every change chain of the remote, read by [`Repo::remote_chain`]'s rule in one batch:
    /// one fast-forward fetch of them all. Only when git refuses some ref are the chains whose
    /// local head differs from the remote's read again, together in one more fetch
    /// ([`Repo::remote_chains`]), so a pass costs a fetch or two however many chains there are
    /// or differ (G200b, G426). Returns each chain that could not be read, with Git's words
    /// (G434), so a change no pass can read is named, never silent.
    ///
    /// G801: the same fetch brings every runner's presence, forced, as each is one parentless
    /// commit: a head this runner left to another live runner stays left while that runner's
    /// presence, as each pass reads it, stays live, with no fetch of its own. Git updates the
    /// presences even when it refuses a chain. G805: and every lease, forced, so an operation
    /// another runner holds stays held while its lease moves, with no visit of its own. The fetch
    /// prunes nothing, as it must keep the chains: a lease its holder released stays here, and
    /// stands still, as a holder's that stopped beating does, until a pruned fetch.
    ///
    /// # Errors
    ///
    /// The remote cannot be read.
    pub fn fetch_chains(&self) -> Result<Vec<(String, String)>, GitError> {
        let prefix = crate::change::CHANGES_PREFIX;
        let presence = crate::presence::PRESENCE_PREFIX;
        let Err(refused) = self.git.run(&[
            "fetch",
            "-q",
            "--no-tags",
            self.remote(),
            &format!("{prefix}*:{prefix}*"),
            &format!("+{presence}*:{presence}*"),
            &crate::lease::refspec(),
        ]) else {
            return Ok(Vec::new());
        };
        let Ok(listed) = self
            .git
            .run(&["ls-remote", self.remote(), &format!("{prefix}*")])
        else {
            return Err(refused);
        };
        let local = self
            .git
            .run(&["for-each-ref", "--format=%(objectname) %(refname)", prefix])?;
        let differing: Vec<String> = listed
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|&(head, name)| {
                !local
                    .lines()
                    .any(|line| line.split_once(' ') == Some((head, name)))
            })
            .filter_map(|(_, name)| name.strip_prefix(prefix).map(str::to_owned))
            .collect();
        // G426 (seen 2026-10-28): the chains the glob fetch refused are read in one
        // fetch, never one or two each. A chain apart from the remote stays refused pass after
        // pass, and each single fetch cost about fifty seconds on a loaded box.
        Ok(self.remote_chains(&differing))
    }

    /// The view directory's change id, when `dir` is one of this repository's views.
    #[must_use]
    pub fn view_change(&self, dir: &Path) -> Option<String> {
        let toplevel = Git::new(dir).run(&["rev-parse", "--show-toplevel"]).ok()?;
        let toplevel = PathBuf::from(toplevel).canonicalize().ok()?;
        let parent = toplevel.parent()?;
        self.views_dirs()
            .iter()
            .any(|views| views.canonicalize().is_ok_and(|views| views == parent))
            .then(|| toplevel.file_name()?.to_str().map(str::to_owned))?
    }
}

/// Where a repository's new views go: `<bay state dir>/views/<id>`, `<id>` naming its common
/// directory. With no state directory, under the common directory.
///
/// G663: never under the repository. A view inside the checkout stops no walk up the parents, so
/// a tool looking for its workspace file or its packages finds the checkout's, and writes there.
/// A path holding `/.git` is also one agent products refuse to edit, and some tools leave out
/// (G241, `check::scratch_root`).
#[must_use]
pub fn views_root(common_dir: &Path) -> PathBuf {
    // A unit test's temporary repository keeps its views itself, off this machine's state.
    if cfg!(test) {
        return inner_views_root(common_dir);
    }
    crate::update::state_dir().map_or_else(
        || inner_views_root(common_dir),
        |state| views_root_in(&state, common_dir),
    )
}

/// [`views_root`] under the bay state directory `state`.
#[must_use]
pub fn views_root_in(state: &Path, common_dir: &Path) -> PathBuf {
    state
        .join("views")
        .join(crate::check::repository_key(common_dir))
}

fn inner_views_root(common_dir: &Path) -> PathBuf {
    common_dir.join("bay").join("views")
}

/// Every directory that may hold a view of the repository at `common_dir`.
#[must_use]
pub fn views_dirs_of(common_dir: &Path) -> Vec<PathBuf> {
    let (root, inner) = (views_root(common_dir), inner_views_root(common_dir));
    if root == inner {
        vec![root]
    } else {
        vec![root, inner]
    }
}

/// Fetches the trunk `bootstrap` names into its tracking ref and returns its tip.
/// An opening fetch of trunk, and of `reads` with it when this store is no partial clone (G775):
/// a blob-less store fetches bay's records alone, with their blobs (G432), and a fetch that also
/// brought trunk would bring trunk's blobs too, so there they wait for their own fetch. Returns
/// the trunk's tip and the refspecs brought, the registry's own among them when its pattern was.
/// 0.7.0: the route of the store whose common directory `git` runs in: its origin is the box's
/// `git config bay.origin` when set, else `config`'s `[origin] url`; `None` when neither names
/// one. The hosted URLs are the bootstrap remote's `url` and `pushurl` values, read once per
/// process for an origin.
///
/// # Errors
///
/// The store names an origin but its remote has no URL to send there, or git cannot say.
pub fn origin_route(
    git: &Git,
    bootstrap: &Bootstrap,
    config: Option<&Config>,
) -> Result<Option<crate::git::Route>, String> {
    let named = git
        .config_get_local(ORIGIN_KEY)
        .map_err(|error| error.message())?
        .filter(|value| !value.is_empty());
    let Some(origin) = named.or_else(|| {
        config
            .and_then(|config| config.origin.as_ref())
            .map(|origin| origin.url.clone())
    }) else {
        return Ok(None);
    };
    if let Some(Some(known)) = crate::git::known_route(git.dir())
        && known.origin == origin
        && known.trunk == bootstrap.trunk
    {
        return Ok(Some(known));
    }
    let pattern = format!(
        r"^remote\.{}\.(url|pushurl)$",
        regex_escape(&bootstrap.remote)
    );
    let (code, listed, stderr) = git
        .run_status(&["config", "--get-regexp", &pattern])
        .map_err(|error| error.message())?;
    if code != 0 && !(code == 1 && stderr.is_empty()) {
        return Err(format!("git config --get-regexp {pattern}: {stderr}"));
    }
    let mut hosted: Vec<String> = Vec::new();
    for line in listed.lines() {
        if let Some((_, url)) = line.split_once(' ')
            && !url.is_empty()
            && url != origin
            && !hosted.iter().any(|known| known == url)
        {
            hosted.push(url.to_owned());
        }
    }
    if hosted.is_empty() {
        return Err(format!(
            "the origin {origin} serves remote \"{}\", which has no url",
            bootstrap.remote
        ));
    }
    Ok(Some(crate::git::Route {
        origin,
        hosted,
        trunk: bootstrap.trunk.clone(),
    }))
}

/// 0.7.0: the route of a store this process has not opened ([`crate::git::resolve_routes_with`]),
/// by the config at its trunk's tracking tip. A store bay does not serve has none, and neither has
/// an origin: what it takes goes on to its hosted remote ([`crate::origin`]).
///
/// # Errors
///
/// See [`origin_route`]; the store's bootstrap or config cannot be read.
pub fn resolve_route(common: &Path) -> Result<Option<crate::git::Route>, String> {
    let git = Git::new(common);
    if crate::origin::upstream(&git, common)?.is_some() {
        return Ok(None);
    }
    let bootstrap = match Bootstrap::read(&git) {
        Ok(bootstrap) => bootstrap,
        Err(BootstrapError::Missing(_)) => return Ok(None),
        Err(BootstrapError::Unreadable(why)) => return Err(why),
    };
    let tip = git
        .ref_target(&format!("{}^{{commit}}", bootstrap.tracking_ref()))
        .map_err(|error| error.message())?;
    let config = tip
        .as_deref()
        .map(|tip| Config::at(&git, tip))
        .transpose()?;
    origin_route(&git, &bootstrap, config.as_ref())
}

/// `name` with each character a POSIX extended regular expression gives a meaning escaped.
fn regex_escape(name: &str) -> String {
    let mut escaped = String::with_capacity(name.len());
    for c in name.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

fn opening_fetch(
    git: &Git,
    bootstrap: &Bootstrap,
    work_root: &Path,
    reads: &[String],
) -> (Result<String, GitError>, Vec<String>) {
    let reads = if reads.is_empty() || promisor(git, &bootstrap.remote) {
        &[]
    } else {
        reads
    };
    let fetched = fetch_into(git, bootstrap, work_root, reads);
    if fetched.is_err() {
        return (fetched, Vec::new());
    }
    let mut brought = reads.to_vec();
    if brought.contains(&Repo::registry_pattern()) {
        brought.push(Repo::registry_refspec());
    }
    (fetched, brought)
}

/// Whether `remote` is a promisor remote: this store is a partial clone of it.
fn promisor(git: &Git, remote: &str) -> bool {
    git.config_get(&format!("remote.{remote}.promisor"))
        .ok()
        .flatten()
        .is_some_and(|value| value == "true")
}

/// Fetches the remote's trunk into its tracking ref, and `reads` with it in the same round trip
/// (G775), and returns the trunk's tip.
fn fetch_into(
    git: &Git,
    bootstrap: &Bootstrap,
    work_root: &Path,
    reads: &[String],
) -> Result<String, GitError> {
    let tracking = bootstrap.tracking_ref();
    let refspec = format!("+refs/heads/{}:{tracking}", bootstrap.trunk);
    let mut args = vec![
        "fetch",
        "-q",
        "--no-tags",
        bootstrap.remote.as_str(),
        &refspec,
    ];
    args.extend(reads.iter().map(String::as_str));
    git.run(&args)?;
    crate::coord::fetched(work_root);
    git.run(&["rev-parse", "--verify", &tracking])
}

/// The config text committed at `commit`; `None` when that commit's tree has no
/// `.bay/config.toml`. A tree git cannot read is an error, never "no config".
fn committed_config(git: &Git, commit: &str) -> Result<Option<String>, String> {
    // Read once per process (plan B2), shared with `Config::at` at the same commit.
    crate::memo::at(
        crate::config::COMMITTED,
        git,
        commit,
        Result::is_ok,
        || -> Result<Option<String>, String> {
            let listed = git
                .run(&["ls-tree", "-z", "--full-tree", commit, "--", CONFIG_PATH])
                .map_err(|error| error.message())?;
            let entry = listed.trim_end_matches('\0');
            if entry.is_empty() {
                return Ok(None);
            }
            let Some(("blob", blob)) = entry
                .split('\t')
                .next()
                .and_then(|head| head.split_once(' ').map(|(_, rest)| rest))
                .and_then(|rest| rest.split_once(' '))
            else {
                return Err(format!("{commit}:{CONFIG_PATH} is not a file"));
            };
            git.run(&["cat-file", "blob", blob])
                .map(Some)
                .map_err(|error| error.message())
        },
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Fetch, Repo};

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn write_config(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir.join(".bay")).unwrap();
        std::fs::write(dir.join(".bay/config.toml"), text).unwrap();
    }

    const TRUNK: &str =
        "[policy]\nevidence_reuse = \"exact-inputs\"\n\n[runner]\ncommand = \"trunk-executor\"\n";
    const DRAFT: &str = "main = \"decoy\"\n\n[policy]\nevidence_reuse = \"off\"\n\n[runner]\ncommand = \"draft-executor\"\n";

    #[test]
    fn every_setting_is_the_trunks_never_a_drafts() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        write_config(&root, TRUNK);
        git(&root, &["add", ".bay"]);
        git(&root, &["commit", "-q", "-m", "trunk"]);
        git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let head = [
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ];
        git(&root, &head);
        // A draft on the main work tree's disk, and one committed in a change's own branch.
        write_config(&root, DRAFT);
        let change = dir.path().join("change");
        let path = change.to_str().unwrap();
        git(&root, &["worktree", "add", "-q", "-b", "change", path]);
        write_config(&change, DRAFT);
        git(&change, &["commit", "-q", "-am", "draft"]);
        write_config(&change, "main = \"decoy-on-disk\"\n");

        for dir in [&root, &change] {
            let repo = Repo::open_with(dir, Fetch::Never)
                .unwrap_or_else(|error| panic!("{}: {}", dir.display(), error.message()));
            assert_eq!(repo.trunk(), "main");
            assert_eq!(repo.config.trunk(), "main");
            assert_eq!(repo.trunk_tracking_ref(), "refs/remotes/origin/main");
            assert!(repo.config.evidence_reuse(), "{}", dir.display());
            let command = repo
                .config
                .executor
                .as_ref()
                .and_then(|executor| executor.command.as_deref());
            assert_eq!(command, Some("trunk-executor"), "{}", dir.display());
        }

        // The repository's own git config names the trunk before the remote's default branch.
        git(
            &root,
            &["update-ref", "refs/remotes/origin/release", "HEAD~0"],
        );
        git(&root, &["config", "bay.main", "release"]);
        let repo = Repo::open_with(&change, Fetch::Never)
            .unwrap_or_else(|error| panic!("{}", error.message()));
        assert_eq!(repo.trunk_tracking_ref(), "refs/remotes/origin/release");
        assert_eq!(repo.bootstrap.source, "git config bay.main");
    }

    /// S1: a runner places new changes on its heartbeat thread while the pass's thread runs a
    /// check. That thread never reuses the pass's reads, never fills them, and never takes the
    /// pass's mark that a read stood in for a fetch: else the pass would claim on a read it
    /// did not know was shared.
    #[test]
    fn shared_reads_serve_only_the_thread_that_shares_them() {
        use super::Shared;
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        write_config(&root, TRUNK);
        git(&root, &["add", ".bay"]);
        git(&root, &["commit", "-q", "-m", "trunk"]);
        git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let head = [
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ];
        git(&root, &head);
        let repo = Repo::open_with(&root, Fetch::Never)
            .unwrap_or_else(|error| panic!("{}", error.message()));
        repo.share_reads(true);
        assert!(!repo.reuses(Shared::Queue), "the first read fetches");
        assert!(repo.reuses(Shared::Queue), "the next one reuses it");
        std::thread::scope(|scope| {
            scope.spawn(|| {
                assert!(
                    !repo.reuses(Shared::Queue),
                    "another thread reused the pass's read"
                );
                assert!(
                    !repo.reuses(Shared::Trunk),
                    "another thread filled the reads"
                );
                assert!(
                    !repo.took_shared_read(),
                    "another thread took the pass's mark"
                );
                repo.forget_reads();
            });
        });
        assert!(repo.took_shared_read(), "the pass lost its mark");
        assert!(
            repo.reuses(Shared::Queue),
            "another thread forgot the pass's reads"
        );
        assert!(
            !repo.reuses(Shared::Trunk),
            "another thread's read stood for the pass's"
        );
    }
}
