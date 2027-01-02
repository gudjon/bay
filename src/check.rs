//! The check adapter contract.
//!
//! A check runs on a clean materialization of exactly the candidate, never an agent's view.
//! The adapter paths come from the accepted base, materialized read-only outside the
//! candidate's tree, and the command runs from there with the candidate as its working
//! directory. The request goes on stdin; a `bay.check.result/1` comes back on stdout. An
//! exit code alone is never evidence: anything short of a valid, matching result is `unknown`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;

use crate::clock::now_rfc3339;
use crate::evidence::{
    BASELINE, CheckId, EVIDENCE_SCHEMA, EvidenceRecord, Producer, Subject, Unit, Verdict,
};
use crate::git::{Git, GitError};
use crate::materialize::{Unmade, materialize};
use crate::policy::{CheckEntry, Policy};

/// What is being checked.
#[derive(Clone, Copy)]
pub struct Candidate<'a> {
    pub commit: &'a str,
    pub tree: &'a str,
    /// Where the adapter paths are materialized from: the accepted base, or the candidate itself
    /// for its own new policy.
    pub base: &'a str,
    pub base_tree: &'a str,
    /// The accepted base the candidate was merged onto, whose tree is `base_tree`: the
    /// request's `base`.
    pub onto: &'a str,
    /// The change the candidate lands, when it lands one: the request's `change` and
    /// `messages`. A batch's candidate, a trunk bisection's and the conformance kit's carry none.
    pub change: Option<&'a ChangeFacts>,
    /// The paths the candidate's tree changes against the trunk commit it was merged onto,
    /// sorted: the request's `changed_paths`.
    pub changed_paths: &'a [String],
    /// `<op id>.<attempt>`.
    pub id: &'a str,
    /// How the judging policy reached trunk.
    pub policy_provenance: crate::policy::Provenance,
    /// The version of each named input the candidate is checked under, `<kind>:<name>@<version>`:
    /// the request's `inputs`.
    pub inputs: &'a [String],
    /// Which run this is: `"head"` for the queue head's own run, `"ahead"` for a pre-check of an
    /// entry behind it (`crate::throughput`), so an adapter can give the head a worker first (a
    /// batch is the head's run); `"post"` for a post check's run on main's tip, `"bisect"` for a
    /// step of a red's bisection and `"warm"` for a warm run (`crate::bisect`, G821). `None`
    /// for a test of the adapter: the request then has no `turn`.
    pub turn: Option<&'static str>,
    /// G540: a red post check's run on main's tip names the units that failed in the red's
    /// newest failing record, sorted: the request's `rerun`. A retry's `rerun` is the units its
    /// previous run failed; a first run of a check main's red holds names the units the red
    /// failed (G815); a check's run on the base names those and each unit the candidate's run
    /// failed (G1026); a bisect step names the units the red failed (G1138). Empty for every
    /// other run, and the request then has no `rerun`.
    pub rerun: &'a [String],
    /// 0.6.6: 0 for a check's first run; for a rerun after a `product_failure` that named its
    /// failed units, the rerun's number (1 for the first): the request's `retry`. The adapter
    /// may then run `rerun` alone ([`retry_of`]).
    pub retry: u32,
    /// G1026: the units of `rerun` a result may leave out, sorted: one it reports neither as a
    /// unit nor in `plan.gone` is a unit the tree does not have, not one the run did not answer.
    /// A check's run on the base names the units the candidate's run failed and main's red did
    /// not: the candidate may add a unit the base lacks (N-3). Empty for every other run.
    pub may_lack: &'a [String],
    /// G1239: the run is asked `rerun` alone: a check's run on the base of a candidate that failed
    /// units. The request then names those units in `only` as well, and the record is of
    /// [`crate::evidence::KIND_BASE`]. `false` for every other run.
    pub only: bool,
}

/// The change behind a candidate, as its check request names it.
#[derive(Clone, Debug)]
pub struct ChangeFacts {
    pub id: String,
    /// The intent's external reference and its revision.
    pub intent_reference: String,
    pub intent_revision: String,
    /// The actor's name.
    pub actor: String,
    /// The change's revision, its last draft: the change's own commits are the ones it
    /// reaches and the base does not.
    pub revision: String,
}

/// The most commits of a change the request's `messages` carries.
pub const MESSAGES_MAX: usize = 50;
/// The most bytes of commit messages the request's `messages` carries, all told. A message is
/// carried whole or not at all.
pub const MESSAGES_MAX_BYTES: usize = 64 * 1024;

/// The ref of the temporary history repository that names the request's base.
pub const HISTORY_BASE_REF: &str = crate::names::CHECK_BASE;
/// The ref of the temporary history repository that names the candidate.
pub const HISTORY_CANDIDATE_REF: &str = crate::names::CHECK_CANDIDATE;
/// The ref of the temporary history repository that names the change's revision.
pub const HISTORY_REVISION_REF: &str = crate::names::CHECK_REVISION;

/// The request's `messages`: the change's own commits, the ones `change.revision` reaches and
/// `onto` does not, oldest first, each `{"commit", "message"}`; and its `messages_truncated`,
/// whether they were cut to [`MESSAGES_MAX`] commits or [`MESSAGES_MAX_BYTES`]. When cut, the
/// newest are kept.
///
/// # Errors
///
/// Git cannot list the commits.
fn messages(
    git: &Git,
    onto: &str,
    change: &ChangeFacts,
) -> Result<(Vec<serde_json::Value>, bool), String> {
    let limit = format!("--max-count={}", MESSAGES_MAX + 1);
    let exclude = format!("^{onto}");
    let out = git
        .run_bytes(
            &[
                "log",
                "-z",
                "--format=%H%n%B",
                &limit,
                &change.revision,
                &exclude,
                "--",
            ],
            &[],
            None,
        )
        .map_err(|error| error.message())?;
    let text = String::from_utf8_lossy(&out);
    let listed: Vec<(&str, &str)> = text
        .split('\0')
        .filter(|record| !record.is_empty())
        .map(|record| record.split_once('\n').unwrap_or((record, "")))
        .collect();
    let mut truncated = listed.len() > MESSAGES_MAX;
    let (mut kept, mut bytes) = (Vec::new(), 0);
    // Newest first, as Git lists them: what is cut is the oldest.
    for (commit, message) in listed.into_iter().take(MESSAGES_MAX) {
        if bytes + message.len() > MESSAGES_MAX_BYTES {
            truncated = true;
            break;
        }
        bytes += message.len();
        kept.push(json!({"commit": commit, "message": message}));
    }
    kept.reverse();
    Ok((kept, truncated))
}

/// What a request says beyond the candidate, the same for each check of one run: `base`, and,
/// for a candidate that lands a change, `change` and `messages`.
///
/// # Errors
///
/// Git cannot list the change's commits.
fn about(
    git: &Git,
    candidate: &Candidate,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let mut about = serde_json::Map::new();
    if let Some(turn) = candidate.turn {
        about.insert("turn".to_owned(), json!(turn));
    }
    about.insert(
        "base".to_owned(),
        json!({"commit": candidate.onto, "tree": candidate.base_tree}),
    );
    if let Some(change) = candidate.change {
        about.insert(
            "change".to_owned(),
            json!({
                "id": change.id,
                "intent": {"reference": change.intent_reference, "revision": change.intent_revision},
                "actor": change.actor,
                "revision": change.revision,
            }),
        );
        let (kept, truncated) = messages(git, candidate.onto, change)?;
        about.insert("messages".to_owned(), json!(kept));
        about.insert("messages_truncated".to_owned(), json!(truncated));
    }
    Ok(about)
}

/// The read-only history of one check run with `inputs = ["history"]`: a
/// fresh bare repository in the run's scratch, whose `objects/info/alternates` names the
/// repository's object directory, with refs at the base, the candidate and the change's
/// revision. The adapter reads every object through it; what it writes there stays in the
/// scratch and is removed with it. The object directory and its own alternates are bound
/// read-only in the sandbox (`sandbox-exec`, `bwrap`), so no write reaches the store; with no
/// sandbox (`bay.runnerSandbox = none`) read-only is not enforced, and the record says
/// `sandbox: "none"`.
pub(crate) struct History {
    /// The temporary bare repository: `GIT_DIR` for the adapter.
    pub dir: PathBuf,
    /// The repository's object directory.
    pub object_dir: PathBuf,
    /// The object directories the store itself borrows from, in the order its alternates name
    /// them (and theirs after them).
    pub alternates: Vec<PathBuf>,
    /// The repository holds [`HISTORY_REVISION_REF`]: the candidate lands a change.
    pub revision: bool,
}

impl History {
    /// Every directory the check may read and must never write.
    fn read_only(&self) -> Vec<PathBuf> {
        std::iter::once(self.object_dir.clone())
            .chain(self.alternates.iter().cloned())
            .collect()
    }

    /// The request's `git`.
    fn request(&self) -> serde_json::Value {
        let mut git = json!({
            "dir": self.dir.display().to_string(),
            "object_dir": self.object_dir.display().to_string(),
            "refs": {
                "base": HISTORY_BASE_REF,
                "candidate": HISTORY_CANDIDATE_REF,
            },
        });
        if self.revision {
            git["refs"]["revision"] = json!(HISTORY_REVISION_REF);
        }
        if !self.alternates.is_empty() {
            git["alternates"] = json!(
                self.alternates
                    .iter()
                    .map(|dir| dir.display().to_string())
                    .collect::<Vec<_>>()
            );
        }
        git
    }
}

/// The object directories `objects` borrows from: its `info/alternates`, each line a path
/// (relative ones from `objects`), and theirs after them, as Git follows them, five deep.
fn alternates_of(objects: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut next = vec![objects.to_path_buf()];
    for _ in 0..5 {
        let mut deeper = Vec::new();
        for dir in &next {
            let Ok(text) = std::fs::read_to_string(dir.join("info").join("alternates")) else {
                continue;
            };
            for line in text.lines().map(str::trim) {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let path = real(&dir.join(line));
                if path != real(objects) && !found.contains(&path) {
                    found.push(path.clone());
                    deeper.push(path);
                }
            }
        }
        if deeper.is_empty() {
            break;
        }
        next = deeper;
    }
    found
}

/// Makes the [`History`] of a check run in `scratch`: `history.git`, a bare repository by hand
/// (no Git process), in the object format of the candidate's ids, borrowing every object from
/// `git`'s store.
///
/// # Errors
///
/// The store's location cannot be read, or the directory cannot be written.
fn make_history(git: &Git, scratch: &Path, candidate: &Candidate) -> Result<History, String> {
    let common = git.common_dir().map_err(|error| error.message())?;
    let object_dir = real(&Path::new(&common).join("objects"));
    let alternates = alternates_of(&object_dir);
    let dir = scratch.join("history.git");
    let write = |path: PathBuf, text: String| -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))
    };
    // A SHA-256 id is 64 hex digits; Git's repository format 1 names the object format.
    let config = if candidate.commit.len() == 64 {
        "[core]\n\trepositoryformatversion = 1\n\tbare = true\n[extensions]\n\tobjectformat = sha256\n"
    } else {
        "[core]\n\trepositoryformatversion = 0\n\tbare = true\n"
    };
    write(dir.join("config"), config.to_owned())?;
    write(
        dir.join("objects").join("info").join("alternates"),
        format!("{}\n", object_dir.display()),
    )?;
    std::fs::create_dir_all(dir.join("refs").join("heads"))
        .map_err(|error| format!("{}: {error}", dir.display()))?;
    write(dir.join("HEAD"), format!("{}\n", candidate.commit))?;
    let mut refs = vec![
        (HISTORY_BASE_REF, candidate.onto),
        (HISTORY_CANDIDATE_REF, candidate.commit),
    ];
    if let Some(change) = candidate.change {
        refs.push((HISTORY_REVISION_REF, change.revision.as_str()));
    }
    for (name, commit) in refs {
        write(dir.join(name), format!("{commit}\n"))?;
    }
    Ok(History {
        dir,
        object_dir,
        alternates,
        revision: candidate.change.is_some(),
    })
}

/// The paths `commit`'s tree adds, modifies or deletes against `base`'s, sorted. Renames are
/// a deletion and an addition; names are read NUL-separated, so Git never quotes them.
///
/// # Errors
///
/// Git cannot compare the two commits.
pub fn changed_paths(git: &Git, base: &str, commit: &str) -> Result<Vec<String>, String> {
    let out = git
        .run(&[
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            base,
            commit,
        ])
        .map_err(|error| error.message())?;
    let mut paths: Vec<String> = out
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect();
    paths.sort_unstable();
    Ok(paths)
}

/// [`changed_paths`] of each `(commit, base)`, in their order, both full object ids, read by
/// one `git diff-tree --stdin`, never one process a pair (seen 2026-10-29: a red
/// window of 99 landings was 99 of them).
///
/// # Errors
///
/// A git fault, a name that is not a full object id, or an answer this cannot read.
pub fn changed_paths_many(git: &Git, pairs: &[(&str, &str)]) -> Result<Vec<Vec<String>>, String> {
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let mut input = String::new();
    for (commit, base) in pairs {
        if !crate::compact::is_object_id(commit) || !crate::compact::is_object_id(base) {
            return Err(format!("{commit} {base}: not two full object ids"));
        }
        input.push_str(commit);
        input.push(' ');
        input.push_str(base);
        input.push('\n');
    }
    let out = git
        .run_bytes(
            &[
                "diff-tree",
                "--stdin",
                "--always",
                "-r",
                "-z",
                "--name-only",
                "--no-renames",
            ],
            &[],
            Some(input.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let out = String::from_utf8(out)
        .map_err(|_| "git diff-tree gave a path that is not utf-8".to_owned())?;
    // Each pair's answer is its commit id, then the paths, each ended by a NUL; `--always`
    // names a pair with no change too.
    let mut words = out.split('\0').filter(|word| !word.is_empty()).peekable();
    let mut all = Vec::with_capacity(pairs.len());
    for (at, (commit, _)) in pairs.iter().enumerate() {
        if words.next() != Some(*commit) {
            return Err(format!("git diff-tree --stdin gave no answer for {commit}"));
        }
        let next = pairs.get(at + 1).map(|(next, _)| *next);
        let mut paths = Vec::new();
        while let Some(word) = words.next_if(|word| Some(*word) != next) {
            paths.push(word.to_owned());
        }
        paths.sort_unstable();
        all.push(paths);
    }
    Ok(all)
}

/// What bounds one run of the checks. No default: the sandbox is always chosen.
pub struct Limits {
    /// The pre-publication execution budget.
    pub budget: Option<Duration>,
    /// Checks that already finished on this tree under this manifest; not run again.
    pub finished: Vec<CheckId>,
    /// G815: the units each red check failed on main, asked again of this run of it and of
    /// its base run (the request's `rerun`), so its pass answers the red only once they ran.
    pub asked: Vec<(CheckId, Vec<String>)>,
    /// How often to call the heartbeat while a check runs.
    pub heartbeat: Option<Duration>,
    /// Directories the check may neither read nor write: the repository and every view in it.
    /// Its own scratch (the candidate and the adapter) is the only part of them it sees.
    pub hidden: Vec<PathBuf>,
    /// The sandbox the checks run in, and why none runs when there is none.
    pub sandbox: Sandbox,
    /// N-3: what a check with `baseline = "base"` is judged against. `None` judges every check
    /// whole-green, as a run with no base to compare with does (the conformance kit, bisection).
    pub baseline: Option<Baseline>,
    /// S5: the counted records a check with `reuse = "units"` is offered groups
    /// of units from ([`reuse::offer`]): those on the candidate's base tree, and for a post run
    /// on main's tip those on the tip it last ran on. Empty for a run nothing is offered to.
    pub reusable: Vec<EvidenceRecord>,
    /// N-17: how many of the candidate's checks run at once (`[runner] parallel_checks`):
    /// 1 runs them one after another, as every run but a candidate's does.
    pub parallel: usize,
    /// G796: what stops the run's checks once main moved past the candidate's base; `None`
    /// for a run nothing stops.
    pub halt: Option<std::sync::Arc<Halt>>,
}

/// G796 (a fleet measurement, 2026-11-19: in one day 124 heads ran 5.5 h of checks on
/// candidates main had already moved past, and learned it only when their merging push was
/// refused): what stops a candidate's checks once main moved past its base. Its runner says so
/// ([`Halt::stop_all_but`]) and names the checks a candidate on the new main would carry
/// (`crate::throughput`): those finish and are kept. Every other running check is stopped,
/// its adapter's whole group killed, and keeps no record; no check starts after the move.
#[derive(Debug, Default)]
pub struct Halt {
    moved: std::sync::atomic::AtomicBool,
    carried: std::sync::Mutex<Vec<CheckId>>,
}

impl Halt {
    /// Main moved: every check of the run but those of `carried` stops.
    pub fn stop_all_but(&self, carried: Vec<CheckId>) {
        if let Ok(mut kept) = self.carried.lock() {
            *kept = carried;
        }
        self.moved.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether main moved: no check starts any more.
    #[must_use]
    pub fn moved(&self) -> bool {
        self.moved.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether the check `entry` stops: main moved, and its record would not be carried.
    fn stops(&self, entry: &CheckEntry) -> bool {
        self.moved()
            && self.carried.lock().map_or(true, |kept| {
                !kept.contains(&CheckId::new(&entry.id, &entry.environment))
            })
    }
}

/// Whether `limits` stop the check `entry` (G796).
fn stopped(limits: &Limits, entry: &CheckEntry) -> bool {
    limits.halt.as_deref().is_some_and(|halt| halt.stops(entry))
}

/// Whether `limits` start no further check (G796).
fn halted(limits: &Limits) -> bool {
    limits.halt.as_deref().is_some_and(Halt::moved)
}

/// N-3: the base a check with `baseline = "base"` is judged against: the trunk commit the
/// candidate was merged onto (its tree is the candidate's `base_tree`), and the records on that
/// tree that count and answer the policy's checks (signed under the registry when there is one,
/// from a listed producer), read before the run.
#[derive(Clone)]
pub struct Baseline {
    pub commit: String,
    pub records: Vec<EvidenceRecord>,
}

/// The root of this repository's check scratch: `<bay state dir>/check/<id>`, `<id>` naming the
/// repository's common directory, so each repository has its own.
///
/// Never under the repository: a tool may leave out every path that holds `/.git`, and then a
/// tree there is not what it is elsewhere. TypeScript keeps no symlink whose path holds `/.git`,
/// so in a pnpm workspace there it cannot name a type through the package that links it, and
/// declarations fail with `TS2742` (a fleet's TypeScript check: 105 units, 2026-10-28).
///
/// # Errors
///
/// Neither `XDG_STATE_HOME` nor `HOME` is set.
pub fn scratch_root(common_dir: &Path) -> Result<PathBuf, String> {
    let state = crate::update::state_dir()
        .ok_or("the check scratch needs XDG_STATE_HOME or HOME, and neither is set")?;
    Ok(scratch_root_in(&state, common_dir))
}

/// [`scratch_root`] under the bay state directory `state`.
#[must_use]
pub fn scratch_root_in(state: &Path, common_dir: &Path) -> PathBuf {
    state.join("check").join(repository_key(common_dir))
}

/// The name of the repository at `common_dir` under the bay state directory.
#[must_use]
pub fn repository_key(common_dir: &Path) -> String {
    let digest = crate::agent_settings::hex(&<sha2::Sha256 as sha2::Digest>::digest(
        real(common_dir).as_os_str().as_encoded_bytes(),
    ));
    digest[..16].to_owned()
}

/// What an adapter, a check's or an input provider's, may neither read nor write: the
/// repository with every view in it, the other checks' scratch, and every key this machine
/// holds, so code under test can never read a producer key or write a signed record.
#[must_use]
pub fn hidden_for(repo: &crate::repo::Repo, keys: &crate::signing::Keys) -> Vec<PathBuf> {
    let mut hidden = vec![repo.work_root.clone(), repo.common_dir.clone()];
    if let Ok(root) = scratch_root(&repo.common_dir) {
        hidden.push(root);
    }
    hidden.push(repo.views_dir());
    // A linked worktree bay was started in is the repository's too (a view is already hidden).
    if let Ok(top) = Git::new(&repo.opened_in).run(&["rev-parse", "--show-toplevel"]) {
        let top = PathBuf::from(top);
        if !hidden.iter().any(|path| top.starts_with(path)) {
            hidden.push(top);
        }
    }
    let keys = [
        keys.agent.clone(),
        keys.executor.as_ref().map(|signer| signer.key.clone()),
        keys.producer.as_ref().map(|signer| signer.key.clone()),
    ];
    hidden.extend(keys.into_iter().flatten());
    hidden
}

/// The sandbox a check ran in: `sandbox-exec` on macOS, `bwrap` on Linux, or none when this
/// machine has neither (the evidence record says so).
pub(crate) fn sandbox_kind() -> &'static str {
    if cfg!(target_os = "macos")
        && Path::new("/usr/bin/sandbox-exec").exists()
        // It starts nothing inside another of its own, which Codex's sandbox is (G1435).
        && !crate::agent_sandbox::here()
    {
        "sandbox-exec"
    } else if cfg!(target_os = "linux")
        // The probe is the sandbox a check gets, so a `bwrap` that cannot unshare the network
        // or mount a private `/proc` is no sandbox here.
        && Command::new("bwrap")
            .args(sandbox::bwrap_system_args(false))
            .arg("true")
            .output()
            .is_ok_and(|out| out.status.success())
    {
        "bwrap"
    } else {
        "none"
    }
}

/// The remedy for a Linux box whose `bwrap` is installed but cannot build a sandbox because
/// `AppArmor` restricts unprivileged user namespaces (Ubuntu 24.04 and later): `bwrap` is where
/// it is installed, and `restricted` is the contents of
/// `kernel.apparmor_restrict_unprivileged_userns`.
#[must_use]
pub fn apparmor_remedy(bwrap: Option<&Path>, restricted: Option<&str>) -> Option<String> {
    let bwrap = bwrap?;
    restricted
        .is_some_and(|value| value.trim() == "1")
        .then(|| {
            let bwrap = bwrap.display();
            format!(
                "bwrap is installed, but AppArmor restricts unprivileged user namespaces \
             (kernel.apparmor_restrict_unprivileged_userns = 1): add an AppArmor profile for \
             {bwrap} that allows userns (abi <abi/4.0>, profile bwrap {bwrap} \
             flags=(unconfined) {{ userns, }}) in /etc/apparmor.d/bwrap and load it with \
             apparmor_parser -r; or choose to run checks without a sandbox: \
             git config --global {UNSANDBOXED_KEY} none"
            )
        })
}

/// Where this machine says whether `AppArmor` restricts unprivileged user namespaces; in a
/// test build `BAY_TEST_USERNS_RESTRICT` names a file to read instead.
const USERNS_RESTRICT: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";
use crate::version::TEST_HOOKS;

/// This machine's [`apparmor_remedy`], read from `PATH` and `/proc`.
#[must_use]
pub fn apparmor_remedy_here() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let bwrap = Some(on_path("bwrap")).filter(|path| path.is_absolute())?;
    let file = std::env::var_os("BAY_TEST_USERNS_RESTRICT")
        .filter(|_| TEST_HOOKS)
        .map_or_else(|| PathBuf::from(USERNS_RESTRICT), PathBuf::from);
    let restricted = std::fs::read_to_string(file).ok();
    apparmor_remedy(Some(&bwrap), restricted.as_deref())
}

/// The box's choice to run checks with no sandbox: global Git config, never a
/// repository's, as the update pin is the box's. Its one value is `none`.
pub const UNSANDBOXED_KEY: &str = "bay.runnerSandbox";

/// Why a check does not run on a machine with no sandbox.
pub const NO_SANDBOX: &str = "this machine has no check sandbox, so the check did not run; \
     to run checks without one, the box chooses it with git config --global \
     bay.runnerSandbox none (each record then says sandbox \"none\")";

/// [`NO_SANDBOX`], or, where an agent's own sandbox is why, that one (G1435): never the setting
/// that turns sandboxes off.
fn no_sandbox() -> &'static str {
    if crate::agent_sandbox::here() {
        crate::agent_sandbox::NO_CHECK
    } else {
        NO_SANDBOX
    }
}

/// The sandbox checks run in on this machine, and, where there is none and the box has not
/// chosen `bay.runnerSandbox = none`, why no check runs: a check never runs
/// unconfined unless the box chose that.
#[derive(Clone, Debug)]
pub struct Sandbox {
    /// `sandbox-exec`, `bwrap` or `none`: what each record names.
    pub kind: &'static str,
    /// Set when no check may run: each one is then `infra_failure` with this reason.
    pub refusal: Option<String>,
    /// G285: the box's read-only paths for checks (`bay.checkReadPath`), absolute. Box facts:
    /// they never enter the definition digest, and each record of a sandboxed run lists them
    /// ([`SANDBOX_READ`]). The developer tools ([`Sandbox::tools`]) until [`Sandbox::of_box`]
    /// adds the box's.
    pub read: Vec<PathBuf>,
    /// G955: the box's CPU list for checks ([`CPUS_KEY`]): each check runs on those CPUs alone
    /// ([`pinned`]), and its record names the list ([`CHECK_CPUS`]). A box fact, as `read` is.
    /// `None` until [`Sandbox::of_box`] reads one.
    pub cpus: Option<String>,
    /// G1271: the box's niceness for checks ([`NICE_KEY`]): each check starts with it
    /// ([`lowered`]), and its record names it ([`CHECK_NICE`]). A box fact, as `cpus` is. `None`
    /// until [`Sandbox::of_box`] reads one: the lowest priority.
    pub nice: Option<u8>,
    /// On macOS, the active developer directory's `usr`, whose programs the `/usr/bin` shims
    /// (`git`, `make`, `cc`, …) start ([`developer_tools`]): readable in the sandbox, and its
    /// `bin` ahead of `/usr/bin` on a check's `PATH` ([`check_path`]).
    pub tools: Option<PathBuf>,
    /// S7 step 2 (G1065): the checks this box also runs on a view of the candidate after each
    /// real run, to measure the view ([`view_shadow::KEY`]). A box fact, as `read` is; the
    /// shadow decides nothing. Empty until [`Sandbox::of_box`] reads it.
    pub view_shadow: Vec<String>,
    /// S7 step 3 (G1094): the checks this box runs on a view of the candidate in place of a made
    /// tree ([`view_shadow::RUN_KEY`]), where the view can stand in for it. A box fact, as `read`
    /// is. Empty until [`Sandbox::of_box`] reads it.
    pub view_run: Vec<String>,
}

impl Sandbox {
    /// This machine's sandbox. Its global Git config is read only when there is none.
    #[must_use]
    pub fn here() -> Self {
        let kind = sandbox_kind();
        if kind == "none" {
            Self::judge(kind, box_chose_unsandboxed())
        } else {
            Self::judge(kind, Ok(false))
        }
    }

    /// The ruling itself, on every platform: with a sandbox the check runs in it; with none it
    /// runs only when the box chose that (`chosen` is `Ok(true)`). An unreadable or unknown
    /// choice is no choice.
    #[must_use]
    pub fn judge(kind: &'static str, chosen: Result<bool, String>) -> Self {
        let refusal = if kind == "none" {
            match chosen {
                Ok(true) => None,
                Ok(false) => Some(no_sandbox().to_owned()),
                Err(why) => Some(format!("{why}; {}", no_sandbox())),
            }
        } else {
            None
        };
        // A shim never runs in the sandbox: it reads the developer directory, Xcode's own
        // files and its license, and starts `xcodebuild` (a Mac finding, 2026-11-19: every
        // `git` in a check answered that no developer tools were found).
        let tools = (kind == "sandbox-exec").then(developer_tools).flatten();
        Self {
            kind,
            refusal,
            read: tools.iter().cloned().collect(),
            cpus: None,
            nice: None,
            tools,
            view_shadow: Vec::new(),
            view_run: Vec::new(),
        }
    }

    /// The sandbox with the box's settings for checks, as `git` reads them: its read paths
    /// (`bay.checkReadPath`, G285), its CPU list (`bay.checkCpus`, G955), the checks it
    /// shadows on a view (`bay.viewShadow`, G1065) and those it runs on one (`bay.viewRun`,
    /// G1094). A read path that is not absolute once a
    /// leading `~/` is expanded refuses every check, naming it; so does a CPU list this machine
    /// cannot pin a check to ([`pinnable`]), and a niceness that is not one ([`check_nice`], G1271).
    /// A shadow list it cannot read shadows no check.
    #[must_use]
    pub fn of_box(mut self, git: &Git) -> Self {
        match read_paths(git) {
            Ok(paths) => self.read.extend(paths),
            Err(why) => {
                self.refusal.get_or_insert(why);
            }
        }
        match check_cpus(git).and_then(|cpus| cpus.map(pinnable).transpose()) {
            Ok(cpus) => self.cpus = cpus,
            Err(why) => {
                self.refusal.get_or_insert(why);
            }
        }
        match check_nice(git) {
            Ok(nice) => self.nice = nice,
            Err(why) => {
                self.refusal.get_or_insert(why);
            }
        }
        self.view_shadow = view_shadow::of_box(git);
        self.view_run = view_shadow::runs_of_box(git);
        self
    }
}

/// On macOS, the active developer directory's `usr` (`xcode-select -p`), when it holds a `bin`:
/// the programs the `/usr/bin` shims start. Read once a process; `None` elsewhere, or with no
/// developer tools.
fn developer_tools() -> Option<PathBuf> {
    static TOOLS: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    TOOLS
        .get_or_init(|| {
            if !cfg!(target_os = "macos") {
                return None;
            }
            let mut select = Command::new("/usr/bin/xcode-select");
            select.arg("-p");
            let ran = crate::run::captured(select, None, Duration::from_secs(10))
                .ok()
                .filter(|ran| ran.status.success())?;
            let usr = PathBuf::from(String::from_utf8_lossy(&ran.stdout).trim()).join("usr");
            usr.join("bin").is_dir().then_some(usr)
        })
        .clone()
}

/// A check's `PATH`: the policy's `path`, with the developer tools' `bin` ([`Sandbox::tools`])
/// just ahead of `/usr/bin`, where the shims that start them are: inside the sandbox each name
/// finds the program its shim would start outside it.
fn check_path(path: &[String], tools: Option<&Path>) -> String {
    let mut dirs = path.to_vec();
    if let Some(bin) = tools.map(|tools| tools.join("bin"))
        && let Some(at) = dirs.iter().position(|dir| dir == "/usr/bin")
    {
        dirs.insert(at, bin.display().to_string());
    }
    crate::platform::search_path(&dirs)
}

/// G978: why a check whose `path` names `dir`, which this box has and the sandbox does not show,
/// does not run, and the line that lets checks read it.
fn unseen_path_reason(dir: &str) -> String {
    // The programs of a Rust or Go toolchain read all of it, so the line names the toolchain.
    let shown = Path::new(dir)
        .parent()
        .filter(|own| own.join("lib/rustlib").is_dir() || own.join("pkg/tool").is_dir())
        .map_or_else(|| dir.to_owned(), |own| own.display().to_string());
    format!(
        "the check's path names {dir}, which this box has and the check sandbox does not show, so \
         a program there would not run and one further on PATH would; let checks read it with \
         `git config --global --add {READ_PATH_KEY} {shown}` (and each directory its programs read)"
    )
}

/// Why nothing of a check runs on this box, or `None`. R14: no sandbox and no choice by the
/// box. G285: a box read path would show the repository or a key. G978: a `path` directory this
/// box has is outside the sandbox, so every lookup would skip it and a program of the same name
/// further on `PATH` would run in its place.
fn refused_before_run(limits: &Limits, entry: &CheckEntry) -> Option<String> {
    limits
        .sandbox
        .refusal
        .clone()
        .or_else(|| read_path_refusal(limits.sandbox.kind, &limits.sandbox.read, &limits.hidden))
        .or_else(|| {
            sandbox::unseen_on_path(
                limits.sandbox.kind,
                &entry.path,
                (&limits.sandbox.read, &limits.hidden),
                entry.network,
            )
            .map(unseen_path_reason)
        })
}

/// G285: the box's read-only paths for checks: Git config, multi-valued, global or for one
/// clone, read in the clone that runs the check, as [`ENVIRONMENT_KEY`] is. A repository never
/// declares one. Each value is an absolute path, or starts with `~/` for the box's `HOME`.
pub const READ_PATH_KEY: &str = "bay.checkReadPath";

/// G285: the record field, next to `sandbox`, that lists the read paths of a sandboxed run: the
/// box's, and on macOS the developer tools ([`Sandbox::tools`]). Kept in
/// [`EvidenceRecord::unknown`], so a record without it reads as before.
pub const SANDBOX_READ: &str = "sandbox_read";

/// G285: `value` of [`READ_PATH_KEY`] as a path: a leading `~/` (or `~` alone) is `home`.
///
/// # Errors
///
/// The value is not absolute after that, or starts with `~` and there is no `HOME`.
pub fn read_path(value: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let tilde = value == "~" || value.starts_with("~/");
    let path = match (tilde, home) {
        (true, Some(home)) => match value.trim_start_matches('~').trim_start_matches('/') {
            "" => home.to_path_buf(),
            rest => home.join(rest),
        },
        (true, None) => {
            return Err(format!(
                "{READ_PATH_KEY} = \"{value}\" starts with ~ and HOME is not set"
            ));
        }
        (false, _) => PathBuf::from(value),
    };
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!(
            "{READ_PATH_KEY} = \"{value}\" is not an absolute path; each value is absolute or \
             starts with ~/"
        ))
    }
}

/// G285: every value of [`READ_PATH_KEY`] as `git config --get-all` reads it in `git`'s clone,
/// each made a path by [`read_path`] and kept once ([`paths_of`]). Unset is none.
///
/// # Errors
///
/// A value that is not absolute, or a `git config` that fails.
pub fn read_paths(git: &Git) -> Result<Vec<PathBuf>, String> {
    let home = crate::platform::home().map(PathBuf::from);
    match git.run_status(&["config", "--get-all", READ_PATH_KEY]) {
        // `git config --get-all` exits 1 for a key that is not set.
        Ok((1, _, _)) => Ok(Vec::new()),
        Ok((0, values, _)) => paths_of(&values, home.as_deref()),
        Ok((_, _, stderr)) => Err(format!("{READ_PATH_KEY} could not be read: {stderr}")),
        Err(error) => Err(format!(
            "{READ_PATH_KEY} could not be read: {}",
            error.message()
        )),
    }
}

/// G1107: the read paths `values` names, one value a line as `git config --get-all` prints them,
/// each made a path by [`read_path`] and kept once, in the order first named. A box that sets a
/// path globally and in the clone, or as `~/x` and as its absolute path, binds it once, and each
/// record lists it once in [`SANDBOX_READ`].
///
/// # Errors
///
/// A value that is not absolute.
fn paths_of(values: &str, home: Option<&Path>) -> Result<Vec<PathBuf>, String> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for value in values
        .lines()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let path = read_path(value, home)?;
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    Ok(paths)
}

/// G955: the box's CPUs for checks: a CPU list as `taskset -c` reads it (`8-11,20-23`), Git
/// config, global or for one clone, read as [`READ_PATH_KEY`] is. Each check runs under
/// `taskset -c <list>` ([`pinned`]), so the check and every process it starts run on those CPUs
/// alone, and a test runner that sizes its threads from the CPUs it may use (`cargo`, `nextest`)
/// sizes them to the list. The runner keeps its own CPUs. Linux only.
pub const CPUS_KEY: &str = "bay.checkCpus";

/// G955: the record field, next to `sandbox`, that names the CPU list ([`CPUS_KEY`]) the check
/// ran on. Kept in [`EvidenceRecord::unknown`]; absent when the box sets none.
pub const CHECK_CPUS: &str = "check_cpus";

/// G1271 (seen 2026-12-22: on a box whose other work also runs at niceness 19, a check
/// got no more CPU than a background job, and one that took 6 minutes met its 15 minute limit):
/// the box's niceness for checks, `0` to `19`, Git config, global or for one clone, read as
/// [`CPUS_KEY`] is. Unset is [`LOWEST`]. The runner keeps its own.
pub const NICE_KEY: &str = "bay.checkNice";

/// G1271: the record field, next to `sandbox`, that names the box's niceness for checks
/// ([`NICE_KEY`]). Kept in [`EvidenceRecord::unknown`]; absent when the box sets none.
pub const CHECK_NICE: &str = "check_nice";

/// The niceness of a check on a box that sets none (G1111): the lowest priority there is.
const LOWEST: u8 = 19;

/// The highest CPU number a CPU list may name: a bound on what one value can make bay count.
const CPU_MAX: u32 = 4095;

/// G955: the CPUs of `list`, a CPU list as `taskset -c` reads it: CPU numbers and ranges `a-b`
/// with `a <= b`, separated by commas (`0-5,12-17`). Sorted, each once.
///
/// # Errors
///
/// An empty list, or an item that is not a CPU number or such a range.
pub fn cpu_list(list: &str) -> Result<Vec<u32>, String> {
    let bad = || {
        format!(
            "{CPUS_KEY} = \"{list}\" is not a CPU list; write CPU numbers and ranges, as 0-5,12-17"
        )
    };
    let number = |text: &str| {
        (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| text.parse::<u32>().ok())
            .flatten()
            .filter(|cpu| *cpu <= CPU_MAX)
    };
    let mut cpus = Vec::new();
    for item in list.split(',') {
        let (from, to) = item.split_once('-').unwrap_or((item, item));
        match (number(from), number(to)) {
            (Some(from), Some(to)) if from <= to => cpus.extend(from..=to),
            _ => return Err(bad()),
        }
    }
    cpus.sort_unstable();
    cpus.dedup();
    Ok(cpus)
}

/// G955: the box's CPU list for checks ([`CPUS_KEY`]) as `git config --get` reads it in `git`'s
/// clone, a CPU list by [`cpu_list`]. Unset is `None`.
///
/// # Errors
///
/// A value that is not a CPU list, or a `git config` that fails.
pub fn check_cpus(git: &Git) -> Result<Option<String>, String> {
    match git.run_status(&["config", "--get", CPUS_KEY]) {
        // `git config --get` exits 1 for a key that is not set.
        Ok((1, _, _)) => Ok(None),
        Ok((0, value, _)) => {
            let value = value.trim();
            cpu_list(value)?;
            Ok(Some(value.to_owned()))
        }
        Ok((_, _, stderr)) => Err(format!("{CPUS_KEY} could not be read: {stderr}")),
        Err(error) => Err(format!("{CPUS_KEY} could not be read: {}", error.message())),
    }
}

/// G1271: the box's niceness for checks ([`NICE_KEY`]) as `git config --get` reads it in `git`'s
/// clone: a whole number from 0 to [`LOWEST`]. Unset is `None`.
///
/// # Errors
///
/// Any other value, a negative one among them (a check never goes ahead of the box's own
/// services), or a `git config` that fails.
pub fn check_nice(git: &Git) -> Result<Option<u8>, String> {
    match git.run_status(&["config", "--get", NICE_KEY]) {
        // `git config --get` exits 1 for a key that is not set.
        Ok((1, _, _)) => Ok(None),
        Ok((0, value, _)) => niceness(value.trim()).map(Some),
        Ok((_, _, stderr)) => Err(format!("{NICE_KEY} could not be read: {stderr}")),
        Err(error) => Err(format!("{NICE_KEY} could not be read: {}", error.message())),
    }
}

/// The niceness `value` names, for [`check_nice`].
fn niceness(value: &str) -> Result<u8, String> {
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse::<u8>().ok())
        .flatten()
        .filter(|nice| *nice <= LOWEST)
        .ok_or_else(|| {
            format!("{NICE_KEY} = \"{value}\" is not a niceness; write a whole number from 0 to {LOWEST}")
        })
}

/// G955: `cpus`, when this machine can run a check on them: Linux, with `taskset` on bay's own
/// `PATH`.
///
/// # Errors
///
/// This machine is not Linux, or has no `taskset`.
pub(crate) fn pinnable(cpus: String) -> Result<String, String> {
    if !cfg!(target_os = "linux") {
        return Err(format!(
            "{CPUS_KEY} = \"{cpus}\" is set, and bay pins a check's CPUs on Linux only; unset it \
             on this machine"
        ));
    }
    if !on_path("taskset").is_absolute() {
        return Err(format!(
            "{CPUS_KEY} = \"{cpus}\" is set, and this machine has no taskset (util-linux) on \
             bay's PATH"
        ));
    }
    Ok(cpus)
}

/// G955: the CPUs this process may run on, as `Cpus_allowed_list` in `/proc/self/status`
/// names them. `None` where there is no such file.
pub(crate) fn own_cpus() -> Option<Vec<u32>> {
    allowed_in(&std::fs::read_to_string("/proc/self/status").ok()?)
}

/// G1025: the CPUs process `pid` may run on, as [`own_cpus`] reads them for this one.
pub(crate) fn cpus_of(pid: u32) -> Option<Vec<u32>> {
    allowed_in(&std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?)
}

/// The CPUs a process `status` (`/proc/<pid>/status`) names in `Cpus_allowed_list`.
fn allowed_in(status: &str) -> Option<Vec<u32>> {
    let list = status
        .lines()
        .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))?;
    cpu_list(list.trim()).ok()
}

/// G955: `cmd` started under `taskset -c cpus`, which sets its own CPU affinity and then becomes
/// `cmd`, so the sandbox and the check inherit it; `cmd` as it is when `cpus` is `None`.
/// Called on a command from [`sandboxed`], before it has an environment or a working
/// directory, which this does not carry over.
fn pinned(cmd: Command, cpus: Option<&str>) -> Command {
    let Some(cpus) = cpus else {
        return cmd;
    };
    let mut pinned = Command::new(on_path("taskset"));
    pinned
        .arg("-c")
        .arg(cpus)
        .arg(cmd.get_program())
        .args(cmd.get_args());
    pinned
}

/// G1111 (seen 2026-12-10: on a box whose job lanes share the runner host, three
/// runners' checks at nice 0 put load1 at 52 to 83 and the lane jobs waited): `cmd` started under
/// `nice -n 19`, and `ionice -c3` (the idle I/O class) where the system has it, so the check and
/// every process it starts take only the time the box's other work leaves. A priority is no wait:
/// on an idle box the check runs as fast. Called on a command before it has an environment or a
/// working directory, as [`pinned`] is; `cmd` as it is on a system with no `nice` on bay's `PATH`.
/// G1271: `nice`, the box's own niceness for checks ([`NICE_KEY`]), in place of 19. Below 19 the
/// check also keeps bay's I/O class: a box that gives its checks CPU does not leave them the disk
/// time no other work wants.
fn lowered(cmd: Command, nice: Option<u8>) -> Command {
    let level = nice.unwrap_or(LOWEST);
    if !cfg!(unix) || level == 0 {
        return cmd;
    }
    let Some(nice) = found("nice") else {
        return cmd;
    };
    let mut lowered = Command::new(nice);
    lowered.arg("-n").arg(level.to_string());
    if let Some(ionice) = found("ionice").filter(|_| level == LOWEST) {
        lowered.arg(ionice).arg("-c3");
    }
    lowered.arg(cmd.get_program()).args(cmd.get_args());
    lowered
}

/// G1002: why a sandbox of `kind` refuses every check for the read paths `read`, with
/// `hidden` the paths a check never reads ([`hidden_for`]), or `None`. The runner refuses each
/// check with it ([`refused_before_run`]), and `bay doctor` reads it for the box's read paths, so
/// the row is red on the box where every check would be refused. With no sandbox nothing is
/// bound, so nothing is refused.
#[must_use]
pub fn read_path_refusal(kind: &str, read: &[PathBuf], hidden: &[PathBuf]) -> Option<String> {
    if kind == "none" {
        return None;
    }
    read_path_overlap(read, hidden)
}

/// G285: why a box read path is not bound: it lies inside a path a check never reads (the
/// repository, a view, a key, the checks' scratch), or holds one, so binding it would show what
/// is hidden.
fn read_path_overlap(read: &[PathBuf], hidden: &[PathBuf]) -> Option<String> {
    // A hidden path may not exist yet (the first check's scratch): its nearest existing parent
    // decides its real path, or a link in that parent (macOS's `/var`) hides the overlap.
    let real_through = |path: &Path| {
        path.ancestors()
            .find_map(|dir| {
                let rest = path.strip_prefix(dir).ok()?;
                Some(dir.canonicalize().ok()?.join(rest))
            })
            .unwrap_or_else(|| path.to_path_buf())
    };
    read.iter().find_map(|path| {
        let path_real = real_through(path);
        hidden
            .iter()
            .find(|hidden| {
                let hidden = real_through(hidden);
                path_real.starts_with(&hidden) || hidden.starts_with(&path_real)
            })
            .map(|hidden| {
                format!(
                    "{READ_PATH_KEY} = \"{}\" overlaps {}, which a check never reads (the \
                     repository, a view, a key or the checks' scratch)",
                    path.display(),
                    hidden.display()
                )
            })
    })
}

/// Whether this box chose to run checks with no sandbox: `bay.runnerSandbox` in global Git
/// config is `none`. Unset is `false`; any other value, or a Git that does not answer, is an
/// error, so the caller refuses.
///
/// # Errors
///
/// A value other than `none`, or a `git config` that fails.
pub fn box_chose_unsandboxed() -> Result<bool, String> {
    let mut cmd = Command::new("git");
    cmd.args(["config", "--global", "--get", UNSANDBOXED_KEY]);
    let output = crate::git::run_bounded(cmd, "git config --global")
        .map_err(|error| format!("{UNSANDBOXED_KEY} could not be read: {}", error.message()))?;
    match output.status.code() {
        // `git config --get` exits 1 for a key that is not set.
        Some(1) => Ok(false),
        Some(0) => match String::from_utf8_lossy(&output.stdout).trim() {
            "none" => Ok(true),
            other => Err(format!(
                "{UNSANDBOXED_KEY} = \"{other}\" is not a choice bay knows; its one value is \
                 \"none\""
            )),
        },
        _ => Err(format!(
            "{UNSANDBOXED_KEY} could not be read: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

/// The box's declaration of the policy environments its executor serves: Git config, one value per
/// environment, global or for one clone, read in the clone that runs the operation. A repository
/// never declares one.
pub const ENVIRONMENT_KEY: &str = "bay.checkEnvironment";

/// The environments this box serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Served {
    /// The box declares nothing: it serves every environment, as every box did before the
    /// declaration existed, so an upgrade stops no executor from running the checks it ran. It
    /// runs each check there but one that names in `env` a variable this process does not set
    /// (G1139, [`Self::runs`]).
    Every,
    /// The box declares these environments and serves exactly them. Empty values are left
    /// out, so a box under maintenance withdraws every environment with one empty value; a
    /// declaration Git cannot read serves nothing.
    Declared(Vec<String>),
}

impl Served {
    /// `bay.checkEnvironment` as `git config --get-all` reads it in `git`'s clone.
    #[must_use]
    pub fn read(git: &Git) -> Self {
        match git.run_status(&["config", "--get-all", ENVIRONMENT_KEY]) {
            // `git config --get-all` exits 1 for a key that is not set.
            Ok((1, _, _)) => Self::Every,
            Ok((0, values, _)) => Self::Declared(
                values
                    .lines()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .collect(),
            ),
            _ => Self::Declared(Vec::new()),
        }
    }

    /// Whether the box serves `environment`, by its exact name.
    #[must_use]
    pub fn serves(&self, environment: &str) -> bool {
        match self {
            Self::Every => true,
            Self::Declared(declared) => declared.iter().any(|value| value == environment),
        }
    }

    /// `declared`, or `default` when the box declares nothing.
    #[must_use]
    pub const fn source(&self) -> &'static str {
        match self {
            Self::Every => "default",
            Self::Declared(_) => "declared",
        }
    }

    /// The declared values; none for a box that declares nothing.
    #[must_use]
    pub fn declared(&self) -> &[String] {
        match self {
            Self::Every => &[],
            Self::Declared(declared) => declared,
        }
    }

    /// G1139 (seen 2026-12-11: a seat's clone declared nothing, so it served every
    /// environment; before a merge it ran a red post check whose `env` names a worker's
    /// variables, set none of them, and the run ended `infra_failure` with no unit run): whether
    /// this box runs `entry`. A box that declares nothing runs a check only when this process sets
    /// every variable the check names in `env`; the other checks of its environment it runs all
    /// the same, and this one waits for a worker. A box that declares the environment runs it all
    /// the same, and such a check ends `infra_failure` there: the box said it sets
    /// the environment up.
    #[must_use]
    pub fn runs(&self, entry: &CheckEntry) -> bool {
        match self {
            Self::Every => entry
                .env
                .iter()
                .all(|name| std::env::var_os(name).is_some()),
            Self::Declared(_) => self.serves(&entry.environment),
        }
    }

    /// G1139: the checks of `policy` that a box that declares nothing does not run
    /// ([`Self::runs`]), as rows of `check` and `environment` in the policy's order; none for
    /// a box that declares.
    #[must_use]
    pub fn lacking(&self, policy: &Policy) -> Vec<serde_json::Value> {
        match self {
            Self::Every => policy
                .checks
                .iter()
                .filter(|entry| !self.runs(entry))
                .map(|entry| json!({"check": entry.id, "environment": entry.environment}))
                .collect(),
            Self::Declared(_) => Vec::new(),
        }
    }
}

/// G974: the box's declaration that no other machine can serve an environment, because only this
/// machine reaches what the environment's checks need: Git config, one value per environment, read
/// like [`ENVIRONMENT_KEY`]. `bay status` does not warn of an environment as served by one machine
/// when every runner that serves it declares it so.
pub const SINGLE_MACHINE_KEY: &str = "bay.singleMachineEnvironment";

/// The environments this box declares by [`SINGLE_MACHINE_KEY`], empty values left out; none when
/// the key is unset or Git cannot read it, so an unknown is never a declaration.
#[must_use]
pub fn single_machine(git: &Git) -> Vec<String> {
    match git.run_status(&["config", "--get-all", SINGLE_MACHINE_KEY]) {
        Ok((0, values, _)) => values
            .lines()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// The environments of `policy`'s checks required of a candidate that changes `changed`, outside
/// `finished`, that this box does not run ([`Served::runs`]): sorted, each once. A pair with
/// evidence already (a resume, or reuse) needs no worker.
#[must_use]
pub fn unserved(
    policy: &Policy,
    changed: &[String],
    finished: &[CheckId],
    served: &Served,
) -> Vec<String> {
    let mut missing: Vec<String> = policy
        .checks
        .iter()
        // G245: an approval runs on no worker; a person's record answers it.
        .filter(|entry| policy.runs(entry, changed))
        .filter(|entry| !finished.contains(&CheckId::new(&entry.id, &entry.environment)))
        .filter(|entry| !served.runs(entry))
        .map(|entry| entry.environment.clone())
        .collect();
    missing.sort();
    missing.dedup();
    missing
}

/// `program` as found on this process's `PATH`, or the bare name when it is not there.
fn on_path(program: &str) -> PathBuf {
    found(program).unwrap_or_else(|| PathBuf::from(program))
}

/// `program` as found on this process's `PATH`; `None` when it is not there.
fn found(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(program))
            .find(|candidate| candidate.is_file())
    })
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The command that runs `executable` inside the sandbox, an allow-list (G62): it sees its
/// `scratch` (the candidate and the adapter) read-write, the directories of `read_only` (the
/// object store a history check reads, G267) and the system files of
/// [`sandbox::SYSTEM_DIRS`] and [`sandbox::SYSTEM_ETC`] read-only, and nothing else; any of
/// `hidden` inside the system files is hidden on top. The network is denied unless `network`
/// (a check's `network = true`, judged at the base). With no sandbox, a `#!` script starts as
/// [`crate::platform::script`] says (on Windows through Git for Windows' `sh.exe`), and
/// nothing is read-only.
///
/// # Errors
///
/// With no sandbox on Windows: a `#!` script bay cannot start ([`crate::platform::script`]).
pub(crate) fn sandboxed(
    kind: &str,
    executable: &Path,
    args: &[&str],
    hidden: &[PathBuf],
    (scratch, read_only): (&Path, &[PathBuf]),
    network: bool,
) -> Result<Command, String> {
    Ok(match kind {
        "sandbox-exec" => {
            let mut cmd = Command::new("/usr/bin/sandbox-exec");
            cmd.arg("-p")
                .arg(sandbox::macos_profile(
                    hidden,
                    (scratch, read_only),
                    network,
                ))
                .arg(executable)
                .args(args);
            cmd
        }
        "bwrap" => {
            // Found on the executor's own `PATH`: the check's cleared environment may not have it.
            let mut cmd = Command::new(on_path("bwrap"));
            cmd.args(sandbox::bwrap_args(hidden, (scratch, read_only), network));
            cmd.arg("--").arg(executable).args(args);
            cmd
        }
        _ => {
            let mut cmd = crate::platform::script(executable)?;
            cmd.args(args);
            cmd
        }
    })
}

#[derive(Debug, Deserialize)]
struct CheckResult {
    schema: String,
    exercised: Exercised,
    plan: Plan,
    #[serde(default)]
    checks: Vec<ResultUnit>,
    /// S5: the key of each group of units the adapter ran or reused ([`reuse`]).
    #[serde(default)]
    unit_keys: Option<std::collections::BTreeMap<String, String>>,
    /// S5: the offered groups the adapter did not run, because their key is the offered one.
    #[serde(default)]
    reused: Vec<String>,
    /// G1294: the CPU seconds the check used on other machines ([`crate::evidence::REMOTE_CPU`]).
    #[serde(default)]
    remote_cpu_s: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct Exercised {
    commit: String,
    tree: String,
}

#[derive(Debug, Deserialize)]
struct Plan {
    #[serde(default)]
    selected: u64,
    completed: u64,
    /// `declared_empty` when the adapter's map selects nothing for this candidate.
    #[serde(default)]
    selection: Option<String>,
    /// G540: the units of the request's `rerun` the adapter no longer has.
    #[serde(default)]
    gone: Vec<String>,
}

/// The one recorded value of `plan.selection`.
pub const DECLARED_EMPTY: &str = "declared_empty";

/// G628: past the reruns' own bounds, how long a post check's last rerun record may take to
/// reach another box: the runner pushes evidence once a pass ends.
const RERUN_MARGIN_S: u64 = 300;

/// G540: the record field naming the units of the request's `rerun` the adapter no longer has,
/// as its `plan.gone` named them. Absent when it named none.
pub const GONE: &str = "gone";

/// What one check's run returns: its verdict, why it is not `pass`, its units, and its
/// `selection` when the selection was declared empty; or, set in `unavailable`, the adapter's
/// answer that no worker could run it, which observed nothing and is no verdict.
struct Judged {
    verdict: Verdict,
    why: Option<String>,
    units: Vec<Unit>,
    selection: Option<String>,
    unavailable: Option<String>,
    /// N-3: on a `product_failure`, how the rest of the result is judged were every failing
    /// unit pre-existing: what a check with `baseline = "base"` records when the base failed
    /// each of them too.
    excused: Option<Excused>,
    /// A check with `footprint = "observed"`, its observed footprint
    /// ([`crate::throughput::observed_stamp`]), when bay could observe the run.
    observed: Option<serde_json::Value>,
    /// G540: the units of the request's `rerun` the result names in `plan.gone`.
    gone: Vec<String>,
    /// S5: the record's fields of a check with `reuse = "units"`: the result's keys and what it
    /// reused ([`reuse::judged`]). G1294: of any check, the CPU it used on other machines.
    reuse: Vec<(String, serde_json::Value)>,
}

/// N-3: the judgement of a failed result past its failing units: its other units, its plan
/// and its selection, judged as [`judge`] judges a result with no failing unit.
struct Excused {
    verdict: Verdict,
    why: Option<String>,
    selection: Option<String>,
}

impl Judged {
    const fn without_units(verdict: Verdict, why: Option<String>) -> Self {
        Self {
            verdict,
            why,
            units: Vec::new(),
            selection: None,
            unavailable: None,
            excused: None,
            observed: None,
            gone: Vec::new(),
            reuse: Vec::new(),
        }
    }
}

/// What a run of the checks returns: the record of each check it ran, and, when the adapter
/// answered that no worker could run a check, that check's environment and the adapter's
/// reason. The run stops there and writes no record for that check.
pub struct Ran {
    pub records: Vec<EvidenceRecord>,
    pub unavailable: Option<(String, String)>,
    /// G796: main moved past the candidate's base while its checks ran ([`Halt`]), and a check
    /// it required has no record kept: it stopped, or never started.
    pub stopped: bool,
}

/// The adapter's answer that it could not reach a worker for the check:
/// `{"schema": "bay.check.result/1", "unavailable": "<reason>"}` with no `checks`. Any other
/// result without `checks` is no such answer, and is judged as a result.
fn unavailable_answer(output: &[u8]) -> Option<String> {
    let answer: serde_json::Value = serde_json::from_slice(output).ok()?;
    if answer["schema"] != "bay.check.result/1" || answer.get("checks").is_some() {
        return None;
    }
    answer["unavailable"]
        .as_str()
        .filter(|reason| !reason.is_empty())
        .map(str::to_owned)
}

#[derive(Debug, Deserialize)]
struct ResultUnit {
    id: String,
    verdict: Verdict,
    #[serde(default)]
    seconds: Option<f64>,
    #[serde(default)]
    reason: Option<String>,
}

/// The most checks of one candidate `[runner] parallel_checks` may run at once.
pub const MAX_PARALLEL_CHECKS: usize = 16;

/// How often the main thread of a parallel run looks for a finished check and renews the lease.
const PARALLEL_POLL: Duration = Duration::from_millis(50);

/// Runs every required check of `policy` on `candidate` that is not in `finished`, hands each
/// record to `keep` as soon as its check ends (so a finished unit survives a worker that dies
/// in a later one), and returns the records of this run. A check the adapter answers
/// `unavailable` for gets no record, and the run stops there: no worker answers for it.
///
/// A check whose last run failed (`product_failure`, after its reruns and its judgement against
/// the base) ends the run (decided 2026-10-25, cheap checks first): no check after it in
/// the policy's order starts, so a failing lint never pays for the tests behind it. In a
/// parallel run, a later check already running finishes, but its record is never kept, so a
/// parallel refusal names what a serial one names (N-17). The decision is already a refusal;
/// a check with no record is named `not_run` in it.
///
/// N-17: with `limits.parallel` above 1, up to that many checks run at once, each on its own
/// thread in its own `check-{index}` directory ([`run_parallel`]). What is observed stays what
/// a serial run observes: records reach `keep` on this thread, one at a time, in the policy's
/// check order, each as soon as every check before it is kept; the budget runs from the first
/// check's start for all of them; a check's reruns stay on its own thread; and an `unavailable`
/// answer stops the run at the same check, with no record kept for any check after it. A check
/// judged against the base (N-3 `baseline = "base"`) shares this run's base records, so it
/// never runs on a thread: it runs here, serially, after the checks before it are kept.
///
/// # Errors
///
/// The candidate or the adapter cannot be materialized (a fault of bay's own, not a verdict),
/// or `keep` fails.
pub fn run_all(
    git: &Git,
    work_dir: &Path,
    policy: &Policy,
    candidate: &Candidate,
    producer: &str,
    limits: &Limits,
    hooks: &mut Hooks,
) -> Result<Ran, String> {
    let finished = limits.finished.as_slice();
    // The execution budget runs on the monotonic clock from the start of the checks.
    let started = Instant::now();
    let mut records = Vec::new();
    // N-3: the base runs this run made, so a rerun of a check compares with the same record.
    let mut on_base: Vec<EvidenceRecord> = Vec::new();
    // A quarantined check is not required, a post-publication one runs after
    // publication (G91), one whose paths the candidate does not change is not required of it
    // (G146), and an approval is answered by a person's record, never run (G245): none of them
    // runs here.
    let required: Vec<(usize, &CheckEntry)> = policy
        .checks
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            !finished.contains(&CheckId::new(&entry.id, &entry.environment))
                && policy.runs(entry, candidate.changed_paths)
        })
        .collect();
    if required.is_empty() {
        return Ok(Ran {
            records,
            unavailable: None,
            stopped: false,
        });
    }
    // G796: the run stopped when main's move left one of these with no record kept.
    let all: Vec<CheckId> = required
        .iter()
        .map(|(_, entry)| CheckId::new(&entry.id, &entry.environment))
        .collect();
    let stopped = |records: &[EvidenceRecord]| {
        halted(limits)
            && all
                .iter()
                .any(|id| !records.iter().any(|record| record.check == *id))
    };
    // The request's `base`, `change` and `messages`, read once for every check of the run, and
    // only read by them.
    let told = about(git, candidate)?;
    let shared = Shared {
        git,
        policy,
        candidate,
        producer,
        limits,
        work_dir,
        started,
        about: &told,
        shows: hooks.seen.is_some(),
    };
    // Fail fast: every `first` check runs before the rest, one by one, and a failure or an
    // `unavailable` answer there ends the run before any other check starts.
    let (firsts, required): (Vec<_>, Vec<_>) =
        required.into_iter().partition(|(_, entry)| entry.first);
    for &(index, entry) in &firsts {
        let unavailable = run_serial(shared, (index, entry), hooks, (&mut records, &mut on_base))?;
        if let Some(reason) = unavailable {
            return Ok(Ran {
                stopped: stopped(&records),
                records,
                unavailable: Some((entry.environment.clone(), reason)),
            });
        }
        if ended_by_failure(&records) {
            return Ok(Ran {
                stopped: stopped(&records),
                records,
                unavailable: None,
            });
        }
    }
    // What the parallel phase ran, by position in `required`, and how many of them are kept.
    let mut slots: Vec<Option<Result<Slot, String>>> = required.iter().map(|_| None).collect();
    let mut kept = 0;
    let width = limits.parallel.clamp(1, MAX_PARALLEL_CHECKS);
    if width > 1
        && let Some(unavailable) = run_parallel(
            shared,
            width,
            &required,
            hooks,
            (slots.as_mut_slice(), &mut kept, &mut records),
        )?
    {
        return Ok(Ran {
            stopped: stopped(&records),
            records,
            unavailable: Some(unavailable),
        });
    }
    // The checks left, in order: what the parallel phase ran and is not yet kept, and each check
    // it did not run (every check of a serial run, a check judged against the base), run here.
    for (position, &(index, entry)) in required.iter().enumerate().skip(kept) {
        if ended_by_failure(&records) {
            break;
        }
        let unavailable = match slots.get_mut(position).and_then(Option::take) {
            Some(slot) => keep_slot(shared, (index, entry), slot?, hooks, &mut records)?,
            None => run_serial(shared, (index, entry), hooks, (&mut records, &mut on_base))?,
        };
        if let Some(reason) = unavailable {
            return Ok(Ran {
                stopped: stopped(&records),
                records,
                unavailable: Some((entry.environment.clone(), reason)),
            });
        }
    }
    Ok(Ran {
        stopped: stopped(&records),
        records,
        unavailable: None,
    })
}

/// What every check of one run reads and none writes, shared read-only by the checks a
/// parallel run runs at once.
#[derive(Clone, Copy)]
struct Shared<'a> {
    git: &'a Git,
    policy: &'a Policy,
    candidate: &'a Candidate<'a>,
    producer: &'a str,
    limits: &'a Limits,
    work_dir: &'a Path,
    /// When the first check started: the execution budget runs from here for every check.
    started: Instant,
    /// The request's `base`, `change` and `messages` ([`about`]), computed once.
    about: &'a serde_json::Map<String, serde_json::Value>,
    /// The run's `hooks.seen` is set: a check on a thread keeps its exchanges to show.
    shows: bool,
}

/// What one check run on a thread returns ([`run_in_slot`]): the record of each of its runs, in
/// order, unsigned and not yet kept; the adapter's `unavailable` answer that ended it, if one
/// did; and its exchanges with the adapter, to show on the main thread.
struct Slot {
    runs: Vec<EvidenceRecord>,
    unavailable: Option<String>,
    exchanges: Vec<Exchange>,
    /// G796: main moved and the check stopped, or never started: none of its runs is kept.
    stopped: bool,
}

/// N-17: the check `entry`, the `index`th of `policy`, with its reruns, as one thread runs it:
/// the body of a parallel run. It calls no hook of the run: the main thread renews the lease
/// while it runs, and keeps its records and shows its exchanges once every check before it is
/// kept. A check judged against the base never runs here ([`run_parallel`]).
///
/// # Errors
///
/// As [`run_once`].
fn run_in_slot(shared: Shared, (index, entry): (usize, &CheckEntry)) -> Result<Slot, String> {
    let mut exchanges = Vec::new();
    let mut keep = |_: &mut EvidenceRecord| -> Result<(), String> { Ok(()) };
    let mut beat = || {};
    let mut look = |exchange: &Exchange| exchanges.push(exchange.clone());
    let look: &mut dyn FnMut(&Exchange) = &mut look;
    let mut hooks = Hooks {
        keep: &mut keep,
        beat: &mut beat,
        seen: if shared.shows { Some(look) } else { None },
        base_again: None,
    };
    let (mut runs, mut unavailable) = (Vec::new(), None);
    let mut failed: Vec<String> = Vec::new();
    // G796: a check main's move stops never starts, nor is any of its runs kept.
    let mut stops = halted(shared.limits);
    // Flake-aware retry, as [`run_serial`]: every rerun stays in this check's own slot.
    for run in 0..=entry.retry_on_failure {
        if stops {
            break;
        }
        let asked = retry_of(
            shared.candidate,
            asked_of(shared.limits, entry),
            &failed,
            run,
        );
        let id = run_id(shared.producer, shared.candidate.id, index, run);
        let (mut judged, ran) = run_once(
            shared.git,
            shared.policy,
            &asked,
            shared.limits,
            &mut hooks,
            (index, entry, &id),
            (shared.work_dir, shared.started, shared.about),
        )?;
        if stopped(shared.limits, entry) {
            stops = true;
            break;
        }
        if let Some(reason) = judged.unavailable.take() {
            unavailable = Some(reason);
            break;
        }
        let mut record = evidence(
            shared.candidate,
            shared.producer,
            shared.policy,
            (entry, id),
            judged,
            ran,
            &shared.limits.sandbox,
        );
        stamp_rerun(&mut record, entry, run, &failed);
        let verdict = record.verdict;
        failed = failed_ids(&record);
        runs.push(record);
        if verdict != Verdict::ProductFailure {
            break;
        }
    }
    Ok(Slot {
        runs,
        unavailable,
        exchanges,
        stopped: stops,
    })
}

/// N-17: runs the checks of `required` that are not judged against the base, up to `width` at
/// once, each on a scoped thread ([`run_in_slot`]), started in order. This thread alone calls
/// `hooks`: it renews the lease every heartbeat while checks run, and keeps each finished
/// check's records in order as soon as every check before it is kept, advancing `kept`; what
/// it cannot keep yet stays in `slots` for [`run_all`]. A check that ends `unavailable` or in
/// a fault of bay's own starts no further check; those already started finish. Returns the
/// environment and reason of an `unavailable` answer once every check before it is kept.
///
/// N-3's base comparison is not run here: a check with `baseline = "base"` (when the run has a
/// base) reads and adds to the run's records on the base and keeps the base's own record, so
/// it runs serially in [`run_all`] after the checks before it are kept.
///
/// # Errors
///
/// A check's fault of bay's own, once every check before it is kept, or `keep` fails.
#[allow(clippy::type_complexity)]
fn run_parallel(
    shared: Shared,
    width: usize,
    required: &[(usize, &CheckEntry)],
    hooks: &mut Hooks,
    (slots, kept, records): (
        &mut [Option<Result<Slot, String>>],
        &mut usize,
        &mut Vec<EvidenceRecord>,
    ),
) -> Result<Option<(String, String)>, String> {
    let compares =
        |entry: &CheckEntry| shared.limits.baseline.is_some() && entry.baseline.is_some();
    std::thread::scope(|scope| -> Result<Option<(String, String)>, String> {
        let (send, receive) = std::sync::mpsc::channel();
        let mut queue = required
            .iter()
            .enumerate()
            .filter(|&(_, &(_, entry))| !compares(entry));
        let (mut active, mut stop) = (0_usize, false);
        let mut last_beat = Instant::now();
        loop {
            while !stop && active < width && !halted(shared.limits) {
                let Some((position, &(index, entry))) = queue.next() else {
                    break;
                };
                let send = send.clone();
                scope.spawn(move || {
                    let slot = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        run_in_slot(shared, (index, entry))
                    }))
                    .unwrap_or_else(|_| Err(format!("the run of the check {} failed", entry.id)));
                    let _ = send.send((position, slot));
                });
                active += 1;
            }
            if active == 0 {
                break;
            }
            if let Ok((position, slot)) = receive.recv_timeout(PARALLEL_POLL) {
                active -= 1;
                stop |= !slot
                    .as_ref()
                    .is_ok_and(|slot: &Slot| slot.unavailable.is_none())
                    || slot
                        .as_ref()
                        .is_ok_and(|slot: &Slot| ended_by_failure(&slot.runs));
                if let Some(place) = slots.get_mut(position) {
                    *place = Some(slot);
                }
            }
            if shared
                .limits
                .heartbeat
                .is_some_and(|every| last_beat.elapsed() >= every)
            {
                (hooks.beat)();
                last_beat = Instant::now();
            }
            // Keep, in order, every finished check whose predecessors are all kept.
            while let Some(slot) = slots.get_mut(*kept).and_then(Option::take) {
                let Some(&(index, entry)) = required.get(*kept) else {
                    break;
                };
                *kept += 1;
                if let Some(reason) = keep_slot(shared, (index, entry), slot?, hooks, records)? {
                    return Ok(Some((entry.environment.clone(), reason)));
                }
                // A failed check ends the run here as it would a serial one (N-17): a later check
                // that ran beside it is never kept, so it is `not_run` in both.
                if ended_by_failure(records) {
                    return Ok(None);
                }
            }
        }
        Ok(None)
    })
}

/// Whether a check of `records` ended in a failure: its last record (its last run) is a
/// `product_failure`. A failure a later rerun passed is flaky, not a failure here.
fn ended_by_failure(records: &[EvidenceRecord]) -> bool {
    !failed(records).is_empty()
}

/// The checks of `records` whose last record (their last run) is a `product_failure`: what
/// ended a run ([`ended_by_failure`]).
#[must_use]
pub fn failed(records: &[EvidenceRecord]) -> Vec<&CheckId> {
    records
        .iter()
        .enumerate()
        .filter(|(at, record)| {
            record.verdict == Verdict::ProductFailure
                && !records[at + 1..]
                    .iter()
                    .any(|later| later.check == record.check)
        })
        .map(|(_, record)| &record.check)
        .collect()
}

/// Shows and keeps what the check `entry`, the `index`th, ran on a thread, in order, and
/// returns the `unavailable` answer that ended it, if one did.
///
/// # Errors
///
/// `keep` fails.
fn keep_slot(
    shared: Shared,
    (index, entry): (usize, &CheckEntry),
    slot: Slot,
    hooks: &mut Hooks,
    records: &mut Vec<EvidenceRecord>,
) -> Result<Option<String>, String> {
    if let Some(seen) = hooks.seen.as_deref_mut() {
        for exchange in &slot.exchanges {
            seen(exchange);
        }
    }
    if slot.stopped {
        return Ok(None);
    }
    for record in slot.runs {
        keep_record(shared, (index, entry), record, hooks, records)?;
    }
    Ok(slot.unavailable)
}

/// Stamps `record`, of the check `entry`, the `index`th, with its footprint, hands it to
/// `hooks.keep` and adds it to `records`.
///
/// # Errors
///
/// `keep` fails.
fn keep_record(
    shared: Shared,
    (index, entry): (usize, &CheckEntry),
    mut record: EvidenceRecord,
    hooks: &mut Hooks,
    records: &mut Vec<EvidenceRecord>,
) -> Result<(), String> {
    // NEW-10: a check with `footprint = true` stamps its read set, so a later candidate whose
    // read set is the same can carry this record (`crate::throughput`).
    if let Some(stamp) = crate::throughput::stamp(
        shared.git,
        entry,
        shared.candidate.tree,
        shared.candidate.base_tree,
    ) {
        record
            .unknown
            .insert(crate::throughput::FOOTPRINT.to_owned(), stamp);
    }
    (hooks.keep)(&mut record)?;
    records.push(record);
    if std::env::var("BAY_TEST_KILL_AT").is_ok_and(|at| at == format!("after-check-{}", index + 1))
    {
        std::process::exit(137);
    }
    Ok(())
}

/// The check `entry`, the `index`th of `policy`, with its reruns, run and kept on this thread:
/// every check of a serial run, and a check judged against the base in a parallel one. Returns
/// the adapter's `unavailable` answer that ended it, if one did.
///
/// # Errors
///
/// As [`run_once`] and [`base_answer`], or `keep` fails.
fn run_serial(
    shared: Shared,
    (index, entry): (usize, &CheckEntry),
    hooks: &mut Hooks,
    (records, on_base): (&mut Vec<EvidenceRecord>, &mut Vec<EvidenceRecord>),
) -> Result<Option<String>, String> {
    let Shared {
        git,
        policy,
        candidate,
        producer,
        limits,
        work_dir,
        started,
        about: told,
        ..
    } = shared;
    // Flake-aware retry: a `product_failure` runs again on the identical tree, freshly
    // materialized, up to `retry_on_failure` times, and stops at the first other answer.
    // Every run is its own record, so a failure and a later pass combine to `flaky`. A rerun
    // asks again for the units the run before failed ([`retry_of`]).
    let mut failed: Vec<String> = Vec::new();
    // G796: no check starts once main moved.
    if halted(limits) {
        return Ok(None);
    }
    for run in 0..=entry.retry_on_failure {
        let asked = retry_of(candidate, asked_of(limits, entry), &failed, run);
        let id = run_id(producer, candidate.id, index, run);
        let (mut judged, ran) = run_once(
            git,
            policy,
            &asked,
            limits,
            hooks,
            (index, entry, &id),
            (work_dir, started, told),
        )?;
        // G796: a check main's move stopped keeps no record.
        if stopped(limits, entry) {
            return Ok(None);
        }
        if let Some(reason) = judged.unavailable.take() {
            return Ok(Some(reason));
        }
        // N-3: a check with `baseline = "base"` that failed is judged against the base: only
        // a unit the base did not fail is a failure. A run that did not fail needs no base.
        let mut compared = None;
        if let Some(base) = limits
            .baseline
            .as_ref()
            .filter(|_| entry.baseline.is_some() && judged.verdict == Verdict::ProductFailure)
        {
            let (answer, passed_elsewhere) = base_answer(
                git,
                policy,
                candidate,
                producer,
                limits,
                hooks,
                (index, entry, &failed_ids_of(&judged.units)),
                (work_dir, started),
                (base, &mut *on_base),
            )?;
            // G1146: nor does a check whose run on the base was stopped: the run stopped
            // ([`Ran::stopped`]), and the visit builds again on the new main.
            if stopped(limits, entry) {
                return Ok(None);
            }
            let mut stated = against_base(&mut judged, answer, &base.commit);
            // G957: the base record another producer made, set aside for a run here.
            if let Some(id) = passed_elsewhere {
                stated["passed_elsewhere"] = json!(id);
            }
            compared = Some(stated);
        }
        let mut record = evidence(
            candidate,
            producer,
            policy,
            (entry, id),
            judged,
            ran,
            &limits.sandbox,
        );
        stamp_rerun(&mut record, entry, run, &failed);
        // N-3: the record names the base record it was judged against, and each unit that
        // failed on both, so its verdict is auditable.
        if let Some(compared) = compared {
            record.unknown.insert(BASELINE.to_owned(), compared);
        }
        let verdict = record.verdict;
        failed = failed_ids(&record);
        keep_record(shared, (index, entry), record, hooks, records)?;
        if verdict != Verdict::ProductFailure {
            break;
        }
    }
    Ok(None)
}

/// 0.6.6 (seen 2026-10-30: a Python check and two TypeScript checks each turned
/// main red on one flaky unit overnight, and each red held its paths for one full run, 9 to 12
/// minutes): the candidate a check's `run`th run asks. A rerun after a failure that named its
/// `failed` units asks again for those units alone, with `retry` its number, so a flake costs
/// the units that failed, not the whole check. A first run, or a rerun after a failure that
/// named no unit, asks what the candidate asks, and again the units main's red failed, when
/// the run asks any of this check (`asked`, G815).
fn retry_of<'a>(
    candidate: &Candidate<'a>,
    asked: &'a [String],
    failed: &'a [String],
    run: u32,
) -> Candidate<'a> {
    if run == 0 || failed.is_empty() {
        if asked.is_empty() {
            return *candidate;
        }
        return Candidate {
            rerun: asked,
            ..*candidate
        };
    }
    Candidate {
        rerun: failed,
        retry: run,
        ..*candidate
    }
}

/// G815: the units `limits` ask again of check `entry`: those main's red of it failed, or none.
fn asked_of<'a>(limits: &'a Limits, entry: &CheckEntry) -> &'a [String] {
    let id = CheckId::new(&entry.id, &entry.environment);
    limits
        .asked
        .iter()
        .find(|(check, _)| *check == id)
        .map_or(&[], |(_, units)| units.as_slice())
}

/// G1026: the units a check's run on the base answers: those `asked` and each one the
/// candidate's run failed (`failing`), once each, sorted; and those of the failed units that
/// were not asked, which the base may lack ([`Candidate::may_lack`]).
fn base_units(asked: &[String], failing: &[String]) -> (Vec<String>, Vec<String>) {
    let mut rerun: Vec<String> = asked.iter().chain(failing).cloned().collect();
    rerun.sort();
    rerun.dedup();
    let may_lack = failing
        .iter()
        .filter(|id| !asked.contains(id))
        .cloned()
        .collect();
    (rerun, may_lack)
}

/// G815: whether `record` answers each of `units`: as a unit it ran, or one its plan names gone.
fn answers_units(record: &EvidenceRecord, units: &[String]) -> bool {
    let gone = record
        .unknown
        .get(GONE)
        .and_then(serde_json::Value::as_array);
    units.iter().all(|id| {
        record.ran(id)
            || gone.is_some_and(|gone| gone.iter().any(|named| named.as_str() == Some(id)))
    })
}

/// The ids of the units `record` failed, sorted and once each: what its check's next rerun asks.
fn failed_ids(record: &EvidenceRecord) -> Vec<String> {
    failed_ids_of(&record.units)
}

/// The ids of the `units` that failed, sorted and once each.
fn failed_ids_of(units: &[Unit]) -> Vec<String> {
    let mut ids: Vec<String> = units
        .iter()
        .filter(|unit| unit.verdict == Verdict::ProductFailure)
        .map(|unit| unit.id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// G561 (seen 2026-10-29: a runner wrote nothing for the 27
/// minutes one post check ran, so its silence read the same as a stall): how often a check that
/// still runs says so.
const STILL_EVERY: Duration = Duration::from_secs(300);

/// [`STILL_EVERY`]; a test build honours `BAY_TEST_STILL_EVERY_S`, a release build never does.
fn still_every() -> Duration {
    if crate::version::TEST_HOOKS
        && let Some(secs) = std::env::var("BAY_TEST_STILL_EVERY_S")
            .ok()
            .and_then(|secs| secs.parse().ok())
    {
        return Duration::from_secs(secs);
    }
    STILL_EVERY
}

/// The first ten digits of `commit`, as the runner's journal names a commit.
fn short(commit: &str) -> &str {
    commit.get(..10).unwrap_or(commit)
}

/// Runs `work` and, while it runs, writes `bay: <what> still running (<n>s)` to stderr once
/// every [`still_every`], so a runner's journal names each check that runs longer than that,
/// and a gap longer than that is a real stall (G561). Work that ends sooner writes nothing.
fn saying_still<T>(what: &str, work: impl FnOnce() -> T) -> T {
    use std::sync::atomic::Ordering;
    let (every, began) = (still_every(), Instant::now());
    // G984: the thread ends when `work` panics too, never saying a check still runs forever.
    crate::working::with_beside(
        |done| {
            let mut next = every;
            while !done.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(250).min(every));
                if began.elapsed() >= next && !done.load(Ordering::SeqCst) {
                    crate::stderr_line!(
                        "bay: {what} still running ({}s)",
                        began.elapsed().as_secs()
                    );
                    next += every;
                }
            }
        },
        work,
    )
}

/// One run of the check `entry`, the `index`th of `policy`, on `candidate`: its tree and adapter
/// freshly materialized under `work_dir` and removed after, within what is left of the budget
/// since `started`, with `about` in its request; a check the box runs on a view (G1094) gets
/// the view in place of a made tree. Returns the judgement and when the check itself started,
/// after its materialization.
///
/// # Errors
///
/// The candidate or the adapter cannot be materialized, or the history of a check with
/// `inputs = ["history"]` cannot be made (a fault of bay's own, not a verdict).
#[allow(clippy::too_many_lines)]
fn run_once(
    git: &Git,
    policy: &Policy,
    candidate: &Candidate,
    limits: &Limits,
    hooks: &mut Hooks,
    (index, entry, id): (usize, &CheckEntry, &str),
    (work_dir, started, about): (&Path, Instant, &serde_json::Map<String, serde_json::Value>),
) -> Result<(Judged, AdapterRun), String> {
    let budget = limits.budget;
    // G796: a check main's move stopped is not materialized; its caller keeps no record of it.
    let stop = || stopped(limits, entry);
    if stop() {
        let why = "main moved past the candidate's base".to_owned();
        return Ok((
            Judged::without_units(Verdict::Unknown, Some(why)),
            AdapterRun::none(),
        ));
    }
    let dir = work_dir.join(format!("check-{index}"));
    let _ = remove_tree(&dir);
    let tree_dir = dir.join("candidate");
    let adapter_dir = dir.join("adapter");
    let refusal = refused_before_run(limits, entry);
    let offer = reuse::offer(entry, policy, candidate, &limits.reusable);
    // S7 step 3 (G1094): a check the box runs on a view gets no made tree. bay serves the view
    // around its sandbox, and the view's read set judges the run ([`view_shadow::judge`]).
    let on_view =
        refusal.is_none() && view_shadow::runs(git, entry, limits, candidate, offer.is_some());
    let making = Instant::now();
    let mut not_run = match refusal {
        Some(why) => Some(Judged::without_units(Verdict::InfraFailure, Some(why))),
        None => prepare(
            git,
            entry,
            candidate,
            ((!on_view).then_some(tree_dir.as_path()), &adapter_dir),
            budget.map(|budget| budget.saturating_sub(started.elapsed())),
            (&mut *hooks.beat, limits.heartbeat),
        )?,
    };
    let view = if on_view && not_run.is_none() {
        match view_shadow::View::at(git, candidate.commit, &dir, &tree_dir) {
            Ok(view) => Some(view),
            Err(why) => {
                not_run = Some(Judged::without_units(
                    Verdict::InfraFailure,
                    Some(format!(
                        "the view of the candidate cannot be made: {why}; the check did not run"
                    )),
                ));
                None
            }
        }
    } else {
        None
    };
    let listing = not_run
        .is_none()
        .then(|| tree_made(git, entry, candidate, &dir, (making, view.is_some())))
        .flatten();
    // G267: a check that reads history gets it through a repository of its own run, which
    // borrows the store's objects and is removed with the scratch.
    let history = if not_run.is_none() && entry.reads_history() {
        Some(make_history(git, &dir, candidate)?)
    } else {
        None
    };
    let kept = paths_tree(git, entry, candidate, &dir);
    let linked = entry.footprint != crate::policy::FootprintMode::Observed;
    let context = traceparent(candidate, id);
    let place = Place {
        tree: &tree_dir,
        adapter: &adapter_dir,
        scratch: &dir,
        hidden: &limits.hidden,
        sandbox: limits.sandbox.kind,
        read: &limits.sandbox.read,
        cpus: limits.sandbox.cpus.as_deref(),
        nice: limits.sandbox.nice,
        about,
        history: history.as_ref(),
        paths_tree: kept.as_deref(),
        listing: listing.as_deref().map(|listing| (listing, linked)),
        stop: &stop,
        tools: limits.sandbox.tools.as_deref(),
        offer: offer.as_ref(),
        view: view.as_ref(),
        traceparent: &context,
    };
    // A check whose footprint is observed has its tree armed before it runs.
    let armed = (not_run.is_none() && entry.footprint == crate::policy::FootprintMode::Observed)
        .then(|| observe::arm(&tree_dir, &dir))
        .flatten();
    let remaining = budget.map(|budget| budget.saturating_sub(started.elapsed()));
    let ran = Instant::now();
    let cpu_from = not_run.is_none().then(crate::run::child_cpu).flatten();
    let ran_here = not_run.is_none();
    let mut judged = match not_run {
        Some(judged) => judged,
        None => saying_still(
            &format!("check {} on {}", entry.id, short(candidate.commit)),
            || {
                within_budget(
                    hooks,
                    limits.heartbeat,
                    entry,
                    policy,
                    candidate,
                    &place,
                    remaining,
                )
            },
        ),
    };
    let seconds = ran.elapsed().as_secs_f64();
    let cpu_s = cpu_since(cpu_from);
    stamp_observed(git, candidate, &tree_dir, armed, &mut judged);
    // G1252: a run on a view whose view did not fail is measured against the check's earlier
    // runs; the measure writes one line and decides nothing.
    if let Some(view) = &view
        && let Some(set) = view_shadow::judge(view, entry, candidate.commit, &mut judged)
        && judged.unavailable.is_none()
    {
        reuse_measure::after(
            git,
            (policy, entry),
            candidate,
            &set,
            (judged.verdict, &view_shadow::units(&judged)),
        );
    }
    // S7 step 2 (G1065): a run the box shadows runs again on a view of the candidate, on a
    // thread beside the next check; the shadow writes one line and decides nothing.
    if ran_here && !stop() && view_shadow::applies(entry, limits, candidate, offer.is_some()) {
        view_shadow::start(
            git,
            (policy, limits),
            candidate,
            (index, entry),
            (work_dir, about),
            (&judged, seconds, cpu_s),
            &context,
        );
    }
    make_writable(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    Ok((judged, AdapterRun { at: ran, cpu_s }))
}

/// S5: the CPU seconds, user and system, of the adapters this thread ran since
/// [`crate::run::child_cpu`] read `from`, to the millisecond; `None` where they cannot be read.
fn cpu_since(from: Option<f64>) -> Option<f64> {
    from.zip(crate::run::child_cpu())
        .map(|(from, to)| ((to - from) * 1000.0).round() / 1000.0)
}

/// Stamps on `judged` what a check whose tree was `armed` read and listed,
/// unless the run gave no verdict to reuse.
fn stamp_observed(
    git: &Git,
    candidate: &Candidate,
    tree_dir: &Path,
    armed: Option<observe::Armed>,
    judged: &mut Judged,
) {
    if let Some(armed) = armed
        && judged.unavailable.is_none()
        && let Some((read, listed)) = observe::collect(tree_dir, armed)
    {
        judged.observed = crate::throughput::observed_stamp(
            git,
            (candidate.tree, candidate.base_tree),
            &read,
            &listed,
        )
        .ok();
    }
}

/// When a check's adapter started, and the CPU seconds its processes used (S5), measured on the
/// thread that ran it ([`crate::run::child_cpu`]); none for a check that did not run.
#[derive(Clone, Copy)]
struct AdapterRun {
    at: Instant,
    cpu_s: Option<f64>,
}

impl AdapterRun {
    fn none() -> Self {
        Self {
            at: Instant::now(),
            cpu_s: None,
        }
    }
}

/// The evidence record of run `run` of the check `entry`, the `index`th of `policy`, judged
/// `judged` on `candidate` by `producer` in a run that started at `ran` under `sandbox`. A
/// sandboxed run lists its read paths in [`SANDBOX_READ`] (G285); with no sandbox nothing is
/// read-only, so it lists none. A run on the box's CPU list names it in [`CHECK_CPUS`] (G955).
fn evidence(
    candidate: &Candidate,
    producer: &str,
    policy: &Policy,
    (entry, id): (&CheckEntry, String),
    judged: Judged,
    ran: AdapterRun,
    sandbox: &Sandbox,
) -> EvidenceRecord {
    let mut unknown = serde_json::Map::new();
    if sandbox.kind != "none" && !sandbox.read.is_empty() {
        unknown.insert(
            SANDBOX_READ.to_owned(),
            json!(
                sandbox
                    .read
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
            ),
        );
    }
    if let Some(cpus) = &sandbox.cpus {
        unknown.insert(CHECK_CPUS.to_owned(), json!(cpus));
    }
    if let Some(nice) = sandbox.nice {
        unknown.insert(CHECK_NICE.to_owned(), json!(nice));
    }
    // What the run read and listed, the record's observed footprint.
    if let Some(stamp) = judged.observed {
        unknown.insert(crate::throughput::FOOTPRINT.to_owned(), stamp);
    }
    if !judged.gone.is_empty() {
        unknown.insert(GONE.to_owned(), json!(judged.gone));
    }
    unknown.extend(judged.reuse);
    let mut record = EvidenceRecord {
        schema: EVIDENCE_SCHEMA.to_owned(),
        id,
        kind: "check".to_owned(),
        subject: Subject {
            tree: candidate.tree.to_owned(),
            commit: candidate.commit.to_owned(),
            base_tree: candidate.base_tree.to_owned(),
            unknown: serde_json::Map::new(),
        },
        inputs: EvidenceRecord::inputs_for(&entry.fixtures),
        check: CheckId::new(&entry.id, &entry.environment),
        policy_revision: policy.revision,
        manifest_digest: policy.manifest_digest.clone(),
        policy_provenance: Some(candidate.policy_provenance.as_str().to_owned()),
        producer: Producer {
            name: producer.to_owned(),
            version: crate::version::BAY.to_owned(),
            unknown: serde_json::Map::new(),
        },
        verdict: judged.verdict,
        at: now_rfc3339(),
        why: judged.why,
        units: judged.units,
        selection: judged.selection,
        sandbox: Some(sandbox.kind.to_owned()),
        seconds: Some((ran.at.elapsed().as_secs_f64() * 1000.0).round() / 1000.0),
        cpu_s: ran.cpu_s,
        signature: None,
        unknown,
    };
    record.keep_passing_small();
    record
}

/// G628 (seen 2026-11-02: a post check's first failure was kept, judged red and its
/// red told to a merge three minutes before its rerun passed): the `run`th run of the post check
/// `entry` that failed, with a rerun to follow (`retry_on_failure`), says so in `record`, and
/// when the last rerun's record is due. Until then a red judgement reads it as no answer yet
/// ([`crate::evidence::answer`]). A run on the base is never rerun, so it is never stamped.
///
/// A rerun that was asked for the units the run before `failed`, and no others, names that run's
/// record ([`crate::evidence::RETRY_OF`]).
fn stamp_rerun(record: &mut EvidenceRecord, entry: &CheckEntry, run: u32, failed: &[String]) {
    if run > 0
        && !failed.is_empty()
        && let Some((first, _)) = record.id.rsplit_once("-rerun-")
    {
        let before = match run - 1 {
            0 => first.to_owned(),
            before => format!("{first}-rerun-{before}"),
        };
        record
            .unknown
            .insert(crate::evidence::RETRY_OF.to_owned(), json!(before));
    }
    if entry.stage != crate::policy::Stage::Post
        || record.verdict != Verdict::ProductFailure
        || run >= entry.retry_on_failure
    {
        return;
    }
    let left = entry.retry_on_failure - run;
    let each = entry
        .timeout_s
        .saturating_add(entry.materialize_timeout_s.0);
    let until = crate::live::unix_now()
        .saturating_add(u64::from(left).saturating_mul(each))
        .saturating_add(RERUN_MARGIN_S);
    record.unknown.insert(
        crate::evidence::RERUN.to_owned(),
        json!({"left": left, "until": crate::clock::rfc3339_of(until)}),
    );
}

/// The evidence id of run `run` of the check at `index` of the policy on `candidate`: the first
/// run keeps the id it always had, and each rerun after a `product_failure` gets its own, so no
/// two runs share an id (G29) and every run stays on the tree.
fn run_id(producer: &str, candidate: &str, index: usize, run: u32) -> String {
    if run == 0 {
        format!("{producer}/{candidate}-{}", index + 1)
    } else {
        format!("{producer}/{candidate}-{}-rerun-{run}", index + 1)
    }
}

/// G1223: the candidate id in `id`, an evidence id [`run_id`] gave a run `producer` made;
/// `None` for an id of any other shape.
pub(crate) fn candidate_of<'a>(id: &'a str, producer: &str) -> Option<&'a str> {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let rest = id.strip_prefix(producer)?.strip_prefix('/')?;
    let rest = match rest.rsplit_once("-rerun-") {
        Some((head, run)) if digits(run) => head,
        _ => rest,
    };
    let (candidate, index) = rest.rsplit_once('-')?;
    digits(index).then_some(candidate)
}

/// N-3: whether `record` answers check `entry` on the base under the exact inputs the
/// candidate's run had: a `check` record of it about the base's tree (and commit, for a
/// check not keyed by its tree alone), made under the same manifest, so the same definition and
/// adapter, under the same provenance (or a post producer's run on the base, [`post_run`], G1010)
/// and fixtures, with an answer. An `unknown` or `infra_failure` record is no answer, so the base
/// is run again rather than leaving every later candidate on it unknown.
fn answers_on_base(
    record: &EvidenceRecord,
    policy: &Policy,
    candidate: &Candidate,
    entry: &CheckEntry,
    base: &str,
) -> bool {
    // N-18: a changed-only check's base record is the base's own, on its own first parent.
    // G1239: or a run on this base asked failed units alone; [`answers_units`] says which.
    [crate::evidence::KIND_CHECK, crate::evidence::KIND_BASE].contains(&record.kind.as_str())
        && record.check == CheckId::new(&entry.id, &entry.environment)
        && record.subject.tree == candidate.base_tree
        && (entry.tree_keyed() || record.subject.commit == base)
        && record.manifest_digest == policy.manifest_digest
        && (record.policy_provenance.as_deref() == Some(candidate.policy_provenance.as_str())
            || post_run(record))
        && record.fixtures().as_deref() == Some(entry.fixtures.as_slice())
        && matches!(record.verdict, Verdict::Pass | Verdict::ProductFailure)
}

/// G1010 (a rate run, 2026-12-02: a head ran a post check on its base 4.5 s after
/// another runner's post run of it there was recorded): whether `record` is a post producer's
/// run of its check on the commit it names, a post run on main's tip or a bisect step
/// ([`crate::bisect`]). It keeps no pre-publication provenance, and provenance is no input of
/// a run: the run is the base's own, judged against the base's first parent as a run of the
/// base here is ([`base_answer`]).
fn post_run(record: &EvidenceRecord) -> bool {
    record.policy_provenance.is_none()
        && ["post", "bisect"]
            .iter()
            .any(|field| record.unknown.contains_key(*field))
}

/// The first parent of `commit` and that parent's tree: a root commit has none, and is
/// checked against the empty tree, so it changes every path.
///
/// # Errors
///
/// A git fault.
fn first_parent(git: &Git, commit: &str) -> Result<(Option<String>, String), String> {
    let parent_commit = match git.run(&["rev-parse", "--verify", "-q", &format!("{commit}^1")]) {
        Ok(parent) => Some(parent.trim().to_owned()),
        // `rev-parse --verify` fails on a root commit, which has no first parent.
        Err(GitError::Failed { .. }) => None,
        Err(error) => return Err(error.message()),
    };
    let parent = match &parent_commit {
        Some(commit) => tree_of(git, commit)?,
        None => git
            .run_with(&["mktree"], &[], Some(b""))
            .map_err(|error| error.message())?
            .trim()
            .to_owned(),
    };
    Ok((parent_commit, parent))
}

/// N-3: the record of check `entry` on the base that the candidate's failed run is judged
/// against: the base's own record when one answers it under exact inputs
/// ([`answers_on_base`]), else one run of the check on the base, materialized like a
/// candidate, with the adapter the candidate's run had, and handed to `hooks.keep` as the
/// base's evidence, so a later candidate on the same base reuses it: one run per base, never
/// one per candidate. The inner error says why the base has no answer at all (no worker ran
/// it).
///
/// G957 (seen 2026-11-28: a unit that reads the host's fonts failed
/// on a machine that has none, on the candidate and on its base, while the base's record came
/// from a machine that has them; the failure counted as new and the change was refused
/// `CHECK_FAILED`): a record another producer made is reused only when it fails each unit the
/// candidate's run failed (`failing`). A record that passes one of them may pass it only on
/// its own machine, so the base is run here, and the second value names that record.
///
/// # Errors
///
/// A git fault, the base cannot be materialized, or `keep` fails.
#[allow(clippy::too_many_arguments)]
fn base_answer(
    git: &Git,
    policy: &Policy,
    candidate: &Candidate,
    producer: &str,
    limits: &Limits,
    hooks: &mut Hooks,
    (index, entry, failing): (usize, &CheckEntry, &[String]),
    (work_dir, started): (&Path, Instant),
    (base, on_base): (&Baseline, &mut Vec<EvidenceRecord>),
) -> Result<(Result<EvidenceRecord, String>, Option<String>), String> {
    // G815: the base answers the units main's red failed too, so a candidate that still fails
    // them is judged no worse than main. G1026 (seen 2026-12-03: a
    // batch failed one unit that was red on main since an earlier landing; the base's run
    // selected the tests of the base's own diff, which held none of that unit's, so the unit
    // counted as new and a bisect refused an innocent member): it answers each unit the
    // candidate's run failed as well, whatever the base's own diff selects. The base may lack
    // such a unit, so its run may leave one out ([`Candidate::may_lack`]).
    let (rerun, may_lack) = base_units(asked_of(limits, entry), failing);
    let mut passed_elsewhere = None;
    let inputs = (policy, candidate, entry, base.commit.as_str());
    let wanted = (producer, rerun.as_slice(), failing);
    if let Some(record) = base_record(
        on_base.iter().chain(&base.records),
        inputs,
        wanted,
        &mut passed_elsewhere,
    ) {
        return Ok((Ok(record.clone()), None));
    }
    // G1010: the base's records were read before the candidate's checks ran,
    // and another runner (main's post producer, most often) may have recorded the check on the
    // base since. Read them again before the base runs here.
    if let Some(again) = hooks.base_again.as_deref_mut() {
        let read: Vec<EvidenceRecord> = again()?
            .into_iter()
            .filter(|record| {
                !on_base
                    .iter()
                    .chain(&base.records)
                    .any(|known| known.id == record.id)
            })
            .collect();
        let found = base_record(&read, inputs, wanted, &mut passed_elsewhere).cloned();
        on_base.extend(read);
        if let Some(record) = found {
            return Ok((Ok(record), None));
        }
    }
    // The base is checked as it was landed: against its own first parent, so an adapter that
    // selects by `changed_paths` selects what it did then. A root commit changes every path.
    let (parent_commit, parent) = first_parent(git, &base.commit)?;
    let changed = changed_paths(git, &parent, &base.commit)?;
    let id = format!("{}-baseline", candidate.id);
    let on = Candidate {
        commit: &base.commit,
        tree: candidate.base_tree,
        base: candidate.base,
        base_tree: &parent,
        onto: parent_commit.as_deref().unwrap_or(&parent),
        change: None,
        changed_paths: &changed,
        id: &id,
        policy_provenance: candidate.policy_provenance,
        inputs: candidate.inputs,
        turn: None,
        rerun: &rerun,
        retry: 0,
        may_lack: &may_lack,
        // G1239 (seen 2026-12-17: a base run took 1320 s and 1593 s, and its failed
        // units alone 133 s and 35 s, while the line waited): only these units decide.
        only: !failing.is_empty(),
    };
    let run = run_id(producer, on.id, index, 0);
    let (mut judged, ran) = run_once(
        git,
        policy,
        &on,
        limits,
        hooks,
        (index, entry, &run),
        (work_dir, started, &about(git, &on)?),
    )?;
    // G1146 (seen 2026-12-07: main moved while a check's run on the
    // base ran, the run was stopped, and its `unknown` record made the candidate `CHECK_UNKNOWN`;
    // its author sent it again): a base run its caller stopped is no answer, and keeps no record.
    if stopped(limits, entry) {
        return Ok((
            Err(format!(
                "the check's run on the base {} was stopped",
                base.commit
            )),
            passed_elsewhere,
        ));
    }
    if let Some(reason) = judged.unavailable.take() {
        return Ok((
            Err(format!(
                "no worker ran the check on the base {}: {reason}",
                base.commit
            )),
            passed_elsewhere,
        ));
    }
    // The base's run is whole: its own failures are what the candidate is compared with.
    judged.excused = None;
    let mut record = evidence(
        &on,
        producer,
        policy,
        (entry, run),
        judged,
        ran,
        &limits.sandbox,
    );
    if on.only {
        crate::evidence::KIND_BASE.clone_into(&mut record.kind);
    }
    record.unknown.insert(
        "baseline_for".to_owned(),
        serde_json::Value::String(candidate.commit.to_owned()),
    );
    (hooks.keep)(&mut record)?;
    on_base.push(record.clone());
    Ok((Ok(record), passed_elsewhere))
}

/// N-3: the first of `records` that answers check `entry` on the base `base` for a
/// candidate's run that failed `failing` ([`base_answer`]): it answers under exact inputs
/// ([`answers_on_base`]) and answers each unit of `rerun`, those a run of the base here is
/// asked, and `producer` made it, or it fails each of `failing` (G957). A record of another
/// producer that passes one of them is named in `passed_elsewhere`.
fn base_record<'r>(
    records: impl IntoIterator<Item = &'r EvidenceRecord>,
    (policy, candidate, entry, base): (&Policy, &Candidate, &CheckEntry, &str),
    (producer, rerun, failing): (&str, &[String], &[String]),
    passed_elsewhere: &mut Option<String>,
) -> Option<&'r EvidenceRecord> {
    for record in records {
        // G1010, G1026: a post run, and the base's own landing, ran what their own changed
        // paths selected, which may hold none of the units the candidate failed: a record
        // answers only the units it ran or names gone.
        if !answers_on_base(record, policy, candidate, entry, base) || !answers_units(record, rerun)
        {
            continue;
        }
        if record.producer.name == producer || fails_each(record, failing) {
            return Some(record);
        }
        passed_elsewhere.get_or_insert_with(|| record.id.clone());
    }
    None
}

/// G957: whether `record` fails each of `units`: then it explains every failure of a run that
/// failed them, whichever machine it was made on.
fn fails_each(record: &EvidenceRecord, units: &[String]) -> bool {
    units.iter().all(|id| {
        record
            .units
            .iter()
            .any(|unit| unit.id == *id && unit.verdict == Verdict::ProductFailure)
    })
}

/// The tree of `commit`.
fn tree_of(git: &Git, commit: &str) -> Result<String, String> {
    git.run(&["rev-parse", &format!("{commit}^{{tree}}")])
        .map(|tree| tree.trim().to_owned())
        .map_err(|error| error.message())
}

/// N-3: judges `judged`, a candidate's run that failed, against `answer`, the check's record on
/// the base `base` (or why the base has none), and returns what the record states of it:
/// `{"commit", "record", "failures"}`, the base record's id and the units that failed on both.
///
/// A failing unit is pre-existing only when the same unit (by id) failed on the base; one the
/// base passed, has no result for, or lacks is a failure of the candidate. When every failing
/// unit is pre-existing, the run is judged by the rest of its result ([`Excused`]); otherwise
/// it stays `product_failure`. A base with no answer, `unknown` or `infra_failure`, makes the
/// run `unknown`: a failure that cannot be told new or old is never a pass.
fn against_base(
    judged: &mut Judged,
    answer: Result<EvidenceRecord, String>,
    base: &str,
) -> serde_json::Value {
    let record = match answer {
        Ok(record) => record,
        Err(why) => {
            judged.verdict = Verdict::Unknown;
            judged.why = Some(why);
            judged.excused = None;
            return json!({"commit": base});
        }
    };
    let mut stated = json!({"commit": base, "record": record.id});
    if matches!(record.verdict, Verdict::Unknown | Verdict::InfraFailure) {
        let word = serde_json::to_value(record.verdict)
            .ok()
            .and_then(|word| word.as_str().map(str::to_owned))
            .unwrap_or_default();
        judged.verdict = Verdict::Unknown;
        judged.why = Some(format!(
            "the check's run on the base {base} is {word}{}; a failure on the candidate cannot be told new or pre-existing, and unknown is never pass",
            record
                .why
                .as_ref()
                .map_or_else(String::new, |why| format!(" ({why})"))
        ));
        judged.excused = None;
        return stated;
    }
    let failed_on_base = |id: &str| {
        record
            .units
            .iter()
            .any(|unit| unit.id == id && unit.verdict == Verdict::ProductFailure)
    };
    let failing: Vec<&str> = judged
        .units
        .iter()
        .filter(|unit| unit.verdict == Verdict::ProductFailure)
        .map(|unit| unit.id.as_str())
        .collect();
    let preexisting: Vec<&str> = failing
        .iter()
        .copied()
        .filter(|id| failed_on_base(id))
        .collect();
    stated["failures"] = json!(preexisting);
    if preexisting.len() == failing.len()
        && let Some(excused) = judged.excused.take()
    {
        judged.verdict = excused.verdict;
        judged.why = excused.why;
        judged.selection = excused.selection;
    }
    stated
}

/// What a run calls back into: `keep` takes each record as soon as its check ends; `beat`
/// renews the executor's lease while a check runs; `seen`, when set, is shown each exchange
/// with the adapter as it ended (the conformance kit, `bay plugin test check`); `base_again`,
/// when set, reads the base's records again (G1010).
pub struct Hooks<'a> {
    pub keep: &'a mut dyn FnMut(&mut EvidenceRecord) -> Result<(), String>,
    pub beat: &'a mut dyn FnMut(),
    pub seen: Option<&'a mut dyn FnMut(&Exchange)>,
    /// G1010: the base's records as they are now. A check judged against the base reads them
    /// again when those read before its run hold no answer: another runner may have recorded
    /// one while the check ran. `None`: no second read.
    pub base_again: Option<&'a mut dyn FnMut() -> Result<Vec<EvidenceRecord>, String>>,
}

/// One exchange with a check adapter, as it ended: the request bay sent, and what came back.
#[derive(Clone, Debug)]
pub struct Exchange {
    pub request: serde_json::Value,
    /// The adapter's exit status; `None` when it did not start or ran past its timeout.
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub elapsed: Duration,
    /// The adapter ran past its timeout and was killed.
    pub timed_out: bool,
    /// Why there is no status.
    pub error: Option<String>,
}

impl Exchange {
    fn new(
        request: &serde_json::Value,
        ran: &Result<(ExitStatus, Vec<u8>, String), String>,
        elapsed: Duration,
        timeout: Duration,
    ) -> Self {
        let (status, stdout, stderr, error) = match ran {
            Ok((status, stdout, stderr)) => (Some(*status), stdout.clone(), stderr.clone(), None),
            Err(why) => (None, Vec::new(), String::new(), Some(why.clone())),
        };
        Self {
            request: request.clone(),
            timed_out: status.is_none() && elapsed >= timeout,
            status,
            stdout,
            stderr,
            elapsed,
            error,
        }
    }
}

/// Runs one check within its own timeout and what is left of the execution budget.
fn within_budget(
    hooks: &mut Hooks,
    heartbeat: Option<Duration>,
    entry: &CheckEntry,
    policy: &Policy,
    candidate: &Candidate,
    place: &Place,
    remaining: Option<Duration>,
) -> Judged {
    let own = Duration::from_secs(entry.timeout_s);
    match remaining {
        Some(remaining) if remaining.is_zero() => Judged::without_units(
            Verdict::Unknown,
            Some("the execution budget was exhausted before this check started".to_owned()),
        ),
        Some(remaining) if remaining < own => {
            let mut judged = run_one(hooks, heartbeat, entry, policy, candidate, place, remaining);
            judged.why = judged.why.map(|why| {
                if why.contains("timed out") {
                    format!("the execution budget was exhausted: {why}")
                } else {
                    why
                }
            });
            judged
        }
        _ => run_one(hooks, heartbeat, entry, policy, candidate, place, own),
    }
}

/// Where one check runs.
struct Place<'a> {
    tree: &'a Path,
    adapter: &'a Path,
    scratch: &'a Path,
    hidden: &'a [PathBuf],
    sandbox: &'a str,
    /// G285: the box's read paths (`bay.checkReadPath`), bound read-only where they exist.
    read: &'a [PathBuf],
    /// G955: the box's CPU list (`bay.checkCpus`), the only CPUs the check runs on.
    cpus: Option<&'a str>,
    /// G1271: the box's niceness for checks (`bay.checkNice`); the lowest priority when unset.
    nice: Option<u8>,
    /// The request's `base`, `change` and `messages` ([`about`]).
    about: &'a serde_json::Map<String, serde_json::Value>,
    /// The read-only history of a check with `inputs = ["history"]`.
    history: Option<&'a History>,
    /// The tree of the candidate kept to what the check's tree holds, for a check whose tree
    /// is not the whole candidate's ([`paths_tree`]).
    paths_tree: Option<&'a str>,
    /// G1037: the listing of what the check's tree holds of the candidate ([`write_listing`]),
    /// and whether the tree's files are linked from the store, so that a kept one is trusted.
    listing: Option<(&'a Path, bool)>,
    /// G796: whether main's move stopped the check: its adapter is killed.
    stop: &'a dyn Fn() -> bool,
    /// The developer tools on macOS ([`Sandbox::tools`]).
    tools: Option<&'a Path>,
    /// S5: the groups of units a check with `reuse = "units"` may reuse ([`reuse::offer`]).
    offer: Option<&'a reuse::Offer>,
    /// S7 step 2 (G1065): the view the check's command runs in, which bay serves around the
    /// sandbox ([`view_shadow::View`]); none on a real run.
    view: Option<&'a view_shadow::View>,
    /// G1223: the run's W3C trace context, its `TRACEPARENT` ([`traceparent`]).
    traceparent: &'a str,
}

/// The `bay.check.request/1` bay sends for `entry` on `candidate`. Fields
/// are only ever added to a request of one schema, and an adapter ignores a field it does not
/// know, so `base`, `change`, `messages`, `messages_truncated`, `git` and `materialized` keep
/// it at `/1`:
/// - `candidate.paths_tree`: only for a check whose tree is part of the candidate's (its
///   `paths`, or `materialize = "changed"`): the Git tree of exactly that part, which the files
///   it got hash to.
/// - `candidate.listing` (G1037): `{"path", "kept_mtime_s"?}`, the file in the run's scratch
///   that lists the candidate's entries the check's tree holds, as `git ls-tree -r -l -z` gives
///   them (`crate::materialize::listing`), and, when the tree's files are linked from the store,
///   the modification time of a kept file (`crate::materialize::kept_mtime_s`); in a view
///   (G1065), the time of every file, its commit's. A file of the
///   tree at that time, with no write bit, of its listed size and executable exactly when its
///   entry is, holds its listed blob's bytes, so an adapter takes its id from the listing; it
///   hashes any other file. Absent when bay could not write the listing: an adapter then hashes
///   every file, as before. The files a manifest keeps outside Git are not in it. In a view, also
///   `"view": true` (G1092): bay serves the tree from the store, and when the command starts the
///   tree holds the listed entries and nothing else, each its listed blob at that time; the
///   command's writes go to a layer over it (G1087). So an adapter takes the tree's files and
///   their attributes from the listing, and need not walk the tree.
/// - `materialized`: `"changed"`, only for a check with `materialize = "changed"` (N-18): its
///   tree holds only the request's `changed_paths` that the candidate still has, and the
///   entry's `paths`.
/// - `base`: `{"commit", "tree"}`, the accepted base the candidate was merged onto.
/// - `change`: `{"id", "intent": {"reference", "revision"}, "actor", "revision"}`, and
///   `messages`: the change's own commits between the base and its revision, oldest first,
///   each `{"commit", "message"}`, at most [`MESSAGES_MAX`] and [`MESSAGES_MAX_BYTES`], with
///   `messages_truncated` saying whether they were cut. Absent when the candidate lands no one
///   change (a batch's, a trunk bisection's).
/// - `git`: only for a check with `inputs = ["history"]` ([`History`]): `{"dir", "object_dir",
///   "alternates"?, "refs": {"base", "candidate", "revision"?}}`, so that
///   `GIT_DIR=<dir> git log <base>` reads the repository's history, and no write reaches it.
/// - `rerun`: on the post run of a red check on main's tip (G540): the ids of the units that
///   failed in the red's newest failing record; on a check's run on the base of a candidate
///   that failed (N-3, G1026): those and the units the candidate failed, of which a unit the
///   result leaves out is one the base does not have. An adapter runs those units as well as the
///   ones `changed_paths` reach, and names each one it no longer has in its result's
///   `plan.gone`, never dropping one silently. A result that reports a requested unit neither
///   among its `checks` nor in `plan.gone` is `unknown`, whatever its other units say: a run that
///   did not answer the failed units never clears the red.
/// - `only` (G1239): only on a check's run on the base of a candidate that failed: the units of
///   `rerun`, which alone decide. An adapter may run them and nothing else, whatever
///   `changed_paths` holds, and names in `plan.gone` each one the base does not have; one that
///   does not know `only` runs its usual selection as well, which is slower and as right. The
///   policy's `expected_minimum` then reads as at most one unit, and as none when `plan.gone`
///   names one. The record answers later candidates on that base, and is never the check's
///   verdict on that tree.
/// - `reusable` (S5): only for a check with `reuse = "units"`, when the newest record of the
///   check on the base keys groups of units whose every unit passed: `{"record", "keys":
///   {<prefix>: <key>}}`. An adapter does not run a group whose key is still the offered one,
///   and names it in its result's `reused`; bay copies the group's units from that record
///   ([`reuse::judged`]). Never on a retry, and never a group that holds a unit of `rerun`.
/// - `retry`: only on a rerun after a `product_failure` that named its failed units (0.6.6,
///   `retry_on_failure`): the rerun's number, 1 for the first, with `rerun` the units the run
///   before failed. The tree is the one that failed, so an adapter may run `rerun` alone; one
///   that does not know `retry` runs its usual selection as well, which is slower and as right.
///   The result reports each `rerun` unit as a unit: on the same tree `plan.gone` answers none of
///   them, and the policy's `expected_minimum` reads as the length of `rerun`.
///
/// A check whose verdict reads `base`, `change` or `messages` declares `inputs = ["commit"]` or
/// `["history"]`, so its evidence is keyed by subject commit and never stands for another
/// commit with the same tree.
fn request(
    entry: &CheckEntry,
    policy: &Policy,
    candidate: &Candidate,
    place: &Place,
) -> serde_json::Value {
    let mut requires = json!({"environment": entry.environment});
    if !entry.fixtures.is_empty() {
        // The fixtures the policy pins, by digest.
        requires["fixtures"] = json!(entry.fixtures);
    }
    let mut request = json!({
        "schema": "bay.check.request/1",
        "candidate": {"commit": candidate.commit, "tree": candidate.tree},
        "changed_paths": candidate.changed_paths,
        "plan": {"id": entry.id, "version": policy.revision.to_string()},
        "requires": requires,
        "timeout_s": entry.timeout_s,
        "inputs": candidate.inputs,
    });
    if !candidate.rerun.is_empty() {
        request["rerun"] = json!(candidate.rerun);
    }
    if candidate.only {
        request["only"] = json!(candidate.rerun);
    }
    if candidate.retry > 0 {
        request["retry"] = json!(candidate.retry);
    }
    // S5: the groups of units the run may reuse, with the key of each.
    if let Some(offer) = place.offer {
        request["reusable"] = offer.request();
    }
    // N-18: the tree holds only `changed_paths` (and the entry's `paths`), so an adapter knows
    // that a file absent from it may still be in the candidate.
    if entry.changed_only() {
        request["materialized"] = json!("changed");
    }
    if let Some(tree) = place.paths_tree {
        request["candidate"]["paths_tree"] = json!(tree);
    }
    if let Some((listing, linked)) = place.listing {
        let mut named = json!({"path": listing.display().to_string()});
        let kept = match place.view {
            Some(view) => Some(view.time),
            None => crate::materialize::kept_mtime_s().filter(|_| linked),
        };
        if let Some(kept) = kept {
            named["kept_mtime_s"] = json!(kept);
        }
        // G1092: a view serves the listed entries and nothing else, so an adapter need not
        // walk it to learn its files.
        if place.view.is_some() {
            named["view"] = json!(true);
        }
        request["candidate"]["listing"] = named;
    }
    if let Some(fields) = request.as_object_mut() {
        fields.extend(place.about.clone());
        if let Some(history) = place.history {
            fields.insert("git".to_owned(), history.request());
        }
    }
    request
}

/// G906: the time bay spent writing the check's files (`making` is when it began), apart from the
/// check's own seconds in its record, so a journal shows what a faster tree could save on each
/// box. G1037: the listing is part of the tree an adapter reads, so it is written first and its
/// time is in that line. G1094: a check that runs on a view (`on_view`) has no tree made, and
/// the line says `view`; its seconds are its adapter's and its listing's. The listing's path
/// ([`write_listing`]).
fn tree_made(
    git: &Git,
    entry: &CheckEntry,
    candidate: &Candidate,
    dir: &Path,
    (making, on_view): (Instant, bool),
) -> Option<PathBuf> {
    let listing = write_listing(git, entry, candidate, dir);
    crate::stderr_line!(
        "bay: check {} on {} tree made in {:.1}s ({})",
        entry.id,
        short(candidate.commit),
        making.elapsed().as_secs_f64(),
        if on_view {
            "view"
        } else {
            tree_kind(entry, candidate)
        },
    );
    listing
}

/// G1037 (a measurement, 2026-12-03: a check whose tree is the whole repository spent 23-33 s of
/// each run hashing its 53,000 files to prove them the candidate's, about 10,000 s a day on one
/// box's runners, where bay made the tree in 1-3 s): the entries the check's tree holds, with
/// each blob's id and size, written to `listing` in the run's scratch, so an adapter hashes
/// only the files bay has not. `None` when the listing cannot be written: the request then names
/// none.
fn write_listing(
    git: &Git,
    entry: &CheckEntry,
    candidate: &Candidate,
    dir: &Path,
) -> Option<PathBuf> {
    let kept = entry.materialized(candidate.changed_paths);
    let (deadline, _) = materialize_deadline(entry.materialize_timeout_s.0, None);
    let listed =
        crate::materialize::listing(git, candidate.commit, kept.as_deref(), deadline).ok()?;
    let path = dir.join("listing");
    std::fs::write(&path, listed).ok()?;
    Some(path)
}

/// Seen (2026-10-26): an adapter that checks its tree against the candidate's
/// `tree` can never match when the check's `paths` keep only part of it. So a check whose tree
/// is part of the candidate's is told the Git tree of exactly that part: the candidate's
/// entries its tree holds, as `git write-tree` names them. `None` for a check whose tree is the
/// whole candidate's, or when the tree cannot be made.
fn paths_tree(git: &Git, entry: &CheckEntry, candidate: &Candidate, dir: &Path) -> Option<String> {
    let kept = entry.materialized(candidate.changed_paths)?;
    let index = dir.join("paths-tree.index");
    let index = index.to_str()?;
    let env = [("GIT_INDEX_FILE", index)];
    let mut args = vec!["ls-tree", "-r", "-z", "--full-tree", candidate.commit, "--"];
    args.extend(kept.iter().map(String::as_str));
    let listed = git.run_bytes(&args, &[], None).ok()?;
    git.run_with(&["read-tree", "--empty"], &env, None).ok()?;
    git.run_bytes(&["update-index", "-z", "--index-info"], &env, Some(&listed))
        .ok()?;
    // Only the tree's name is asked for, so a blob the store lacks is no fault (G1405).
    let tree = git
        .run_with(&["write-tree", "--missing-ok"], &env, None)
        .ok();
    let _ = std::fs::remove_file(index);
    tree
}

fn run_one(
    hooks: &mut Hooks,
    heartbeat: Option<Duration>,
    entry: &CheckEntry,
    policy: &Policy,
    candidate: &Candidate,
    place: &Place,
    timeout: Duration,
) -> Judged {
    let (tree_dir, adapter_dir) = (place.tree, place.adapter);
    let mut words = entry.command.split_whitespace();
    let executable = adapter_dir.join(words.next().unwrap_or_default());
    let request = request(entry, policy, candidate, place);
    let args: Vec<&str> = words.collect();
    // A named variable the executor does not set is an infrastructure failure;
    // the check never runs without what its policy declares.
    let mut declared = Vec::new();
    for name in &entry.env {
        let Some(value) = std::env::var_os(name) else {
            return Judged::without_units(
                Verdict::InfraFailure,
                Some(format!(
                    "the policy declares {name} in env, and this runner does not set it"
                )),
            );
        };
        declared.push((name, value));
    }
    let scratch_tmp = place.scratch.join("tmp");
    let scratch_home = place.scratch.join("home");
    let _ = std::fs::create_dir_all(&scratch_tmp);
    let _ = std::fs::create_dir_all(&scratch_home);
    // G285: the box's read paths join the history's, read-only; one that does not exist on
    // this box is not bound (`bwrap` refuses to bind a missing path; `bay doctor` names it).
    let mut read_only = place.history.map(History::read_only).unwrap_or_default();
    read_only.extend(place.read.iter().filter(|path| path.exists()).cloned());
    let cmd = match sandboxed(
        place.sandbox,
        &executable,
        &args,
        place.hidden,
        (place.scratch, read_only.as_slice()),
        entry.network,
    ) {
        Ok(cmd) => cmd,
        Err(why) => return Judged::without_units(Verdict::InfraFailure, Some(why)),
    };
    // G1065, G1094: a shadow's command, or that of a check the box runs on a view, runs in its
    // view, which bay serves around the sandbox.
    let cmd = match place.view {
        Some(view) => view.wrap(&cmd),
        None => cmd,
    };
    // G955: the box's CPUs, for the check and every process it starts; G1111: at the lowest
    // priority, or at the box's own (G1271).
    let mut cmd = lowered(pinned(cmd, place.cpus), place.nice);
    // The check starts from a fixed baseline and nothing else, so evidence
    // names everything it could read: `PATH` from the policy, `HOME` and `TMPDIR` inside the
    // sandbox's scratch (`TMPDIR` at a short path under `bwrap`, G948), `LANG=C.UTF-8`, bay's
    // own `BAY_ADAPTER_DIR`, and the declared names.
    // The working directory is the candidate tree, the root an adapter judges its paths from:
    // neither its absolute path nor a path inside it holds `/.git` (G241, `scratch_root`).
    cmd.current_dir(tree_dir)
        .env_clear()
        .env("BAY_ADAPTER_DIR", adapter_dir)
        .env("HOME", &scratch_home)
        .env("TMPDIR", sandbox::tmp_dir(place.sandbox, place.scratch))
        .env("LANG", "C.UTF-8")
        // The policy states `path` or takes its stated default, so `PATH` is always set: a
        // shell never falls back to a search path no policy names.
        .env("PATH", check_path(&entry.path, place.tools))
        // G1223: the run's W3C trace context, so a test tool's spans join the change's trace.
        .env("TRACEPARENT", place.traceparent)
        // `policy::load_at` refuses an `env` name of the baseline, so none overrides it.
        .envs(declared);
    crate::platform::system_env(&mut cmd);
    let (status, output, stderr) =
        match exchange(hooks, cmd, &request, (timeout, heartbeat), place.stop) {
            Ok(output) => output,
            Err(why) => return Judged::without_units(Verdict::Unknown, Some(why)),
        };
    told_stderr(
        answer(&output, &stderr, entry, candidate, place),
        status,
        &stderr,
    )
}

/// G1223: the `TRACEPARENT` of the run on `candidate` whose evidence record is `id`
/// ([`run_id`], [`crate::trace`]): in the trace of the change it lands, or of the candidate's
/// own run when it lands no single one, and the span of that record, so each run is a span of
/// its own (a rerun after a failure that named no unit asks with `retry` 0, as its first run).
fn traceparent(candidate: &Candidate, id: &str) -> String {
    let trace = crate::trace::trace_id(candidate.change.map_or(candidate.id, |change| &change.id));
    crate::trace::parent(&trace, &crate::trace::span_id(id))
}

/// G979 (seen 2026-11-29: one box's checks of one environment collected
/// 0 units 137 times in seven days, and neither a record nor the runner's journal said why): a
/// check that ends `unknown` or `infra_failure` with no unit keeps, in `why`, how its adapter
/// exited and the end of its stderr, masked ([`masked`]), so the record names the cause and no
/// one has to run the check again on the box to read it.
fn told_stderr(mut judged: Judged, status: ExitStatus, stderr: &str) -> Judged {
    let failed = matches!(judged.verdict, Verdict::Unknown | Verdict::InfraFailure);
    if !failed || !judged.units.is_empty() || judged.unavailable.is_some() {
        return judged;
    }
    let tail = stderr_tail(stderr);
    let told = if tail.is_empty() {
        format!("the adapter ended ({status}) with nothing on stderr")
    } else {
        format!("the adapter ended ({status}); its stderr ended: {tail}")
    };
    judged.why = Some(match judged.why.take() {
        Some(why) => format!("{why}; {told}"),
        None => told,
    });
    judged
}

/// G979: how much of the end of an adapter's stderr a record keeps, in characters.
const STDERR_KEPT: usize = 2000;

/// G979: the last [`STDERR_KEPT`] characters of `stderr`, masked, on one line (` | ` between
/// its lines).
fn stderr_tail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    let one = masked(&lines.join("\n")).replace('\n', " | ");
    let count = one.chars().count();
    if count <= STDERR_KEPT {
        return one;
    }
    let kept: String = one.chars().skip(count - STDERR_KEPT).collect();
    format!("…{kept}")
}

/// G979: `text` as a record may keep it: a line that holds a private key, the value after a
/// word that names a credential (`Bearer`, `token=`, `password:`), the user part of a URL and
/// a word in a known token shape (`ghp_…`, `github_pat_…`, `glpat-…`, `xoxb-…`, `sk-…`,
/// `AKIA…`) become `***`.
pub(crate) fn masked(text: &str) -> String {
    text.lines()
        .map(|line| {
            if line.contains("PRIVATE KEY") {
                return "***".to_owned();
            }
            let mut after_name = false;
            let words: Vec<String> = line
                .split(' ')
                .map(|word| {
                    let shown = if after_name && !word.is_empty() {
                        "***".to_owned()
                    } else {
                        masked_word(word)
                    };
                    if !word.is_empty() {
                        after_name = names_credential(word.trim_end_matches(':'));
                    }
                    shown
                })
                .collect();
            words.join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// G979: whether `word`, a whole word, names a credential that the next word is the value of.
fn names_credential(word: &str) -> bool {
    let word = word.to_ascii_lowercase();
    matches!(
        word.as_str(),
        "bearer" | "basic" | "token" | "authorization" | "password" | "passwd"
    )
}

/// G979: one word of [`masked`]: a URL without its user part, `key=value` or `key:value` with a
/// credential key and its value masked, and a word in a known token shape masked.
fn masked_word(word: &str) -> String {
    const SHAPES: [&str; 12] = [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "sk-",
        "AKIA",
    ];
    let bare = word.trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | ')' | ',' | ';'));
    if SHAPES
        .iter()
        .any(|shape| bare.starts_with(shape) && bare.len() > shape.len() + 8)
    {
        return word.replace(bare, "***");
    }
    if word.contains("://") {
        return crate::origin::shown(word);
    }
    for sep in ['=', ':'] {
        if let Some((key, value)) = word.split_once(sep) {
            let key_lower = key.to_ascii_lowercase();
            let credential = [
                "token", "secret", "password", "passwd", "apikey", "api_key", "auth",
            ]
            .iter()
            .any(|name| key_lower.ends_with(name));
            if credential && !value.is_empty() {
                return format!("{key}{sep}***");
            }
        }
    }
    word.to_owned()
}

/// What a check's adapter answered: its result judged, or why there is none to judge.
fn answer(
    output: &[u8],
    stderr: &str,
    entry: &CheckEntry,
    candidate: &Candidate,
    place: &Place,
) -> Judged {
    // G26: a check that reached outside its adapter and candidate is an infrastructure
    // failure, never a pass.
    let reached_out = reaches_out(stderr, place);
    let outside = || {
        Judged::without_units(
            Verdict::InfraFailure,
            Some("the check read or wrote outside its plugin and candidate".to_owned()),
        )
    };
    if !reached_out && let Some(reason) = unavailable_answer(output) {
        return Judged {
            unavailable: Some(reason),
            ..Judged::without_units(Verdict::Unknown, None)
        };
    }
    let result: CheckResult = match serde_json::from_slice(output) {
        Ok(result) => result,
        Err(_) if reached_out => return outside(),
        Err(error) => {
            return Judged::without_units(
                Verdict::Unknown,
                Some(format!("no bay.check.result/1 on stdout: {error}")),
            );
        }
    };
    if reached_out {
        return outside();
    }
    judge(&result, entry, candidate, place.offer)
}

/// Runs the adapter with `request` on stdin within `timeout`, shows the exchange to
/// `hooks.seen`, and returns how it exited, its stdout and its stderr. A spawn failure, a timeout,
/// or a crash (an exit other than 0 with nothing on stdout or stderr) is an error the caller
/// records as `unknown`.
fn exchange(
    hooks: &mut Hooks,
    cmd: Command,
    request: &serde_json::Value,
    (timeout, heartbeat): (Duration, Option<Duration>),
    stop: &dyn Fn() -> bool,
) -> Result<(ExitStatus, Vec<u8>, String), String> {
    let started = Instant::now();
    let ran = run_with_timeout(
        cmd,
        &request.to_string(),
        timeout,
        (&mut *hooks.beat, heartbeat),
        stop,
    );
    if let Some(seen) = hooks.seen.as_deref_mut() {
        seen(&Exchange::new(request, &ran, started.elapsed(), timeout));
    }
    let (status, output, stderr) = ran?;
    if !status.success() && output.is_empty() && stderr.is_empty() {
        return Err(format!(
            "the check crashed ({status}) and returned no result"
        ));
    }
    Ok((status, output, stderr))
}

/// Whether the check's stderr names a hidden path. A path inside the check's own scratch is
/// never one, though the scratch sits under the repository's git directory (G241): a shell's
/// error about the check's own adapter is no reach outside. Nor is the object directory a
/// history check reads (G267): a Git refusing to write there names it.
fn reaches_out(stderr: &str, place: &Place) -> bool {
    let mut own = forms(place.scratch);
    if let Some(history) = place.history {
        for dir in history.read_only() {
            own.extend(forms(&dir));
        }
    }
    place.hidden.iter().any(|hidden| {
        forms(hidden)
            .iter()
            .any(|form| names_path_outside(stderr, form, &own))
    })
}

/// Each form a message may name `path` by: as given, its real path, and, for a path under
/// macOS's `/private/var`, `/private/tmp` or `/private/etc`, the short form through the
/// `/var`, `/tmp` or `/etc` link, which a shell prints when its `TMPDIR` or argument used it.
fn forms(path: &Path) -> Vec<String> {
    let mut forms = Vec::new();
    for given in [path.to_path_buf(), real(path)] {
        let given = given.display().to_string();
        let short = ["/var", "/tmp", "/etc"].iter().find_map(|link| {
            let rest = given.strip_prefix("/private")?.strip_prefix(link)?;
            (rest.is_empty() || rest.starts_with('/')).then(|| format!("{link}{rest}"))
        });
        forms.extend(Some(given).into_iter().chain(short));
    }
    forms.retain(|form| !form.is_empty());
    forms.sort();
    forms.dedup();
    forms
}

/// Whether `text` names `path` or a path inside it: an occurrence of `path` that starts and
/// ends on a path boundary, so `/box/repo` is named by `/box/repo` and `/box/repo/x` but not by
/// its sibling `/box/repo-remote.git` or by `/other/box/repo`.
#[cfg(test)]
fn names_path(text: &str, path: &str) -> bool {
    names_path_outside(text, path, &[])
}

/// [`names_path`], leaving out each mention of `path` that is the start of one of `own`: a
/// path inside the check's own scratch, which may sit under `path`.
fn names_path_outside(text: &str, path: &str, own: &[String]) -> bool {
    // What may stand next to a path in a message: whitespace, quotes and punctuation.
    let delimiter = |c: char| c.is_whitespace() || "'\"`:,;()[]<>=".contains(c);
    if path.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(found) = text[from..].find(path) {
        let start = from + found;
        let end = start + path.len();
        let before = text[..start].chars().next_back();
        let mut after = text[end..].chars();
        let opens = before.is_none_or(delimiter);
        let closes = match after.next() {
            None | Some('/') => true,
            // A full stop ends a sentence, never a name such as `repo.git`.
            Some('.') => after.next().is_none_or(delimiter),
            Some(c) => delimiter(c),
        };
        let inside_own = own
            .iter()
            .any(|own| text[start..].starts_with(own.as_str()));
        if opens && closes && !inside_own {
            return true;
        }
        from = start + text[start..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// The units as the evidence record keeps them: a time only when it is a real one, a reason
/// only on a unit that did not pass, and none of the adapter's other fields.
fn recorded_units(result: &CheckResult) -> Vec<Unit> {
    result
        .checks
        .iter()
        .map(|unit| Unit {
            id: unit.id.clone(),
            verdict: unit.verdict,
            seconds: unit
                .seconds
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0),
            reason: unit
                .reason
                .clone()
                .filter(|_| unit.verdict != Verdict::Pass),
            unknown: serde_json::Map::new(),
        })
        .collect()
}

/// G240: a reason is shown whole or not at all; one too long to show makes the run an infra
/// failure of the adapter, never a cut message.
fn overlong_reason(result: &CheckResult) -> Option<Judged> {
    let unit = result.checks.iter().find(|unit| {
        unit.reason
            .as_ref()
            .is_some_and(|reason| reason.len() > crate::evidence::REASON_MAX_BYTES)
    })?;
    Some(Judged::without_units(
        Verdict::InfraFailure,
        Some(format!(
            "unit {} sent a reason of {} bytes; at most {} are shown",
            unit.id,
            unit.reason.as_ref().map_or(0, String::len),
            crate::evidence::REASON_MAX_BYTES
        )),
    ))
}

fn judge(
    result: &CheckResult,
    entry: &CheckEntry,
    candidate: &Candidate,
    offer: Option<&reuse::Offer>,
) -> Judged {
    if result.schema != "bay.check.result/1" {
        return Judged::without_units(Verdict::Unknown, Some(format!("schema {}", result.schema)));
    }
    if result.exercised.commit != candidate.commit || result.exercised.tree != candidate.tree {
        return Judged::without_units(
            Verdict::Unknown,
            Some("the result is for a different commit or tree; rejected whole".to_owned()),
        );
    }
    if let Some(too_long) = overlong_reason(result) {
        return too_long;
    }
    let mut units = recorded_units(result);
    // S5: each reused group's units, copied from the offered record, count as the run's.
    let reused = match reuse::judged(
        entry,
        offer,
        (result.unit_keys.as_ref(), &result.reused),
        &units,
    ) {
        Ok(reused) => reused,
        Err(why) => return Judged::without_units(Verdict::Unknown, Some(why)),
    };
    // G1187: each unit of a run that could reuse units (`reuse`, not a retry) is a lookup of the
    // units tier: a hit when it was copied from the offered record, a miss when the run ran it.
    if entry.reuse.is_some() && candidate.retry == 0 {
        let copied = u64::try_from(reused.units.len()).unwrap_or(u64::MAX);
        let ran = u64::try_from(units.len()).unwrap_or(u64::MAX);
        crate::cache::count(crate::cache::UNITS, copied, ran);
    }
    units.extend(reused.units);
    let failed = units
        .iter()
        .any(|unit| unit.verdict == Verdict::ProductFailure);
    // G1026: a unit of `may_lack` that the result leaves out is one the tree does not have.
    let required: Vec<String> = candidate
        .rerun
        .iter()
        .filter(|id| !candidate.may_lack.contains(id))
        .cloned()
        .collect();
    let mut judged = judge_units(
        result,
        entry,
        units,
        (&required, candidate.retry > 0, candidate.only),
    );
    judged.reuse = reused.fields.into_iter().collect();
    // G1294: a number for the reader, which decides nothing: one that is no time is left out.
    judged.reuse.extend(
        result
            .remote_cpu_s
            .as_ref()
            .and_then(serde_json::Value::as_f64)
            .filter(|cpu| *cpu >= 0.0)
            .map(|cpu| (crate::evidence::REMOTE_CPU.to_owned(), json!(cpu))),
    );
    // G1026: a unit of `may_lack` the result leaves out is gone from this tree as well, so the
    // record answers it for the next candidate that fails it.
    judged.gone = candidate
        .rerun
        .iter()
        .filter(|id| {
            result.plan.gone.contains(id)
                || (candidate.may_lack.contains(id)
                    && !result.checks.iter().any(|unit| &unit.id == *id))
        })
        .cloned()
        .collect();
    if failed {
        // A failing unit is the run's verdict. N-3: the rest of the result is judged all the
        // same, so a check with `baseline = "base"` whose every failure is pre-existing records
        // what its other units, its plan and its selection say, never a pass by default.
        judged.excused = Some(Excused {
            verdict: judged.verdict,
            why: judged.why.take(),
            selection: judged.selection.take(),
        });
        judged.verdict = Verdict::ProductFailure;
    }
    judged
}

/// The units of `rerun` that `units` does not report, nor `gone` names outside a `retry` (a
/// retry runs on the tree that failed them, so none of them is gone there).
fn missed_reruns<'a>(
    rerun: &'a [String],
    units: &[Unit],
    gone: &[String],
    retry: bool,
) -> Vec<&'a str> {
    rerun
        .iter()
        .filter(|id| !units.iter().any(|unit| unit.id == **id) && (retry || !gone.contains(id)))
        .map(String::as_str)
        .collect()
}

/// The units a run of `entry` must complete, and the name its shortfall gives that floor: every unit
/// of a retry's `rerun` (0.6.6), one unit of a run asked its failed units alone, or none when it
/// names one gone (G1239: the base may hold none of them, but a run that says nothing is no
/// answer), else the policy's `expected_minimum`.
fn floor_of(
    result: &CheckResult,
    entry: &CheckEntry,
    (rerun, retry, only): (&[String], bool, bool),
) -> (u64, &'static str) {
    if retry {
        let asked = u64::try_from(rerun.len()).unwrap_or(u64::MAX);
        (asked, "the retry's rerun count")
    } else if only {
        let least = u64::from(result.plan.gone.is_empty());
        let floor = "the minimum of a run asked its failed units alone";
        (entry.minimum().min(least), floor)
    } else {
        (entry.minimum(), "the policy's expected_minimum")
    }
}

/// [`judge`] past the failing units: the plan, the selection, every unit that did not fail,
/// and whether the result answers each unit of the request's `rerun`. A failing unit is judged
/// by the caller. A `retry` (0.6.6) is asked for `rerun` alone, so `rerun`'s length is its
/// minimum and `plan.gone` answers none of it: the tree is the one that failed them. A run on the
/// base asked its units alone (`only`, G1239) has a minimum of one, or of none when it names a
/// unit gone.
fn judge_units(
    result: &CheckResult,
    entry: &CheckEntry,
    units: Vec<Unit>,
    (rerun, retry, only): (&[String], bool, bool),
) -> Judged {
    let with = |verdict: Verdict, why: Option<String>, units: Vec<Unit>| Judged {
        verdict,
        why,
        units,
        selection: None,
        unavailable: None,
        excused: None,
        observed: None,
        gone: Vec::new(),
        reuse: Vec::new(),
    };
    let (minimum, floor) = floor_of(result, entry, (rerun, retry, only));
    // `declared_empty` is valid only with `selected` = 0 and `expected_minimum` = 0; any
    // other combination is `unknown`.
    let declared = result.plan.selection.as_deref();
    if let Some(selection) = declared
        && (selection != DECLARED_EMPTY || result.plan.selected > 0 || minimum > 0)
    {
        return with(
            Verdict::Unknown,
            Some(format!(
                "selection {selection} with {} selected under {floor} {minimum}; {DECLARED_EMPTY} needs both at zero",
                result.plan.selected,
            )),
            units,
        );
    }
    let collected = u64::try_from(units.len()).unwrap_or(u64::MAX);
    // A selection of tests with no result for any of them is no empty selection: the units
    // the adapter says it ran are missing, so the run is `unknown`, never `declared_empty`.
    if collected == 0 && result.plan.selected > 0 {
        return with(
            Verdict::Unknown,
            Some(format!(
                "selected {} and reported no unit",
                result.plan.selected
            )),
            units,
        );
    }
    if collected < minimum {
        return with(
            Verdict::Unknown,
            Some(format!("collected {collected} of {floor} {minimum}")),
            units,
        );
    }
    if result.plan.completed < result.plan.selected {
        return with(
            Verdict::Unknown,
            Some(format!(
                "completed {} of {} selected",
                result.plan.completed, result.plan.selected
            )),
            units,
        );
    }
    if units
        .iter()
        .any(|unit| unit.verdict == Verdict::InfraFailure)
    {
        return with(Verdict::InfraFailure, None, units);
    }
    if units.iter().any(|unit| unit.verdict == Verdict::Unknown) {
        return with(
            Verdict::Unknown,
            Some("a unit has no result".to_owned()),
            units,
        );
    }
    // G540 (seen 2026-10-29: a scripts check failed on 3 units, and every later post
    // run, asked only about files no test reads, reached none of them): a red check's run that
    // does not answer each unit it was asked to run again is no pass, so it never clears the red.
    let missed = missed_reruns(rerun, &units, &result.plan.gone, retry);
    if !missed.is_empty() {
        return with(
            Verdict::Unknown,
            Some(format!(
                "asked to run {} again, the result reports {} neither as a unit nor in plan.gone",
                missed.join(", "),
                if missed.len() == 1 { "it" } else { "them" }
            )),
            units,
        );
    }
    // A pass on an empty selection under an explicit zero minimum is recorded as
    // `declared_empty`, so it is reported as a coverage gap, never as tested code.
    let empty = declared.is_some() || collected == 0;
    Judged {
        verdict: Verdict::Pass,
        why: None,
        units,
        selection: empty.then(|| DECLARED_EMPTY.to_owned()),
        unavailable: None,
        excused: None,
        observed: None,
        gone: Vec::new(),
        reuse: Vec::new(),
    }
}

/// Runs the adapter with the request on stdin; returns its exit status, stdout and stderr. A
/// spawn failure or a timeout is an error, which the caller records as `unknown`, as it does a
/// crash: an exit other than 0 with nothing on stdout or stderr. The sandbox around it is
/// `cmd`'s own; it runs as any adapter does, in a process group of its own that is killed
/// whole at the bound (`crate::run::bounded`).
fn run_with_timeout(
    cmd: Command,
    input: &str,
    timeout: Duration,
    beat: (&mut dyn FnMut(), Option<Duration>),
    stop: &dyn Fn() -> bool,
) -> Result<(ExitStatus, Vec<u8>, String), String> {
    let ran = crate::run::bounded_until(
        cmd,
        Some(input.as_bytes()),
        timeout,
        crate::run::Streams::Captured,
        beat,
        stop,
    )
    .map_err(|fault| match fault {
        crate::run::Fault::Spawn(error) => format!("the check did not start: {error}"),
        // G1278 (seen 2026-12-22: a suite reached its 900 s timeout four times in a
        // day, and no record said what it was running): the end of its stderr, as G979 keeps it.
        crate::run::Fault::Timeout(_, stderr) => {
            let why = format!("the check timed out after {}s", timeout.as_secs());
            let tail = stderr_tail(&String::from_utf8_lossy(&stderr));
            if tail.is_empty() {
                why
            } else {
                format!("{why}; its stderr ended: {tail}")
            }
        }
        other => other.to_string(),
    })?;
    let stderr = String::from_utf8_lossy(&ran.stderr).into_owned();
    Ok((ran.status, ran.stdout, stderr))
}

/// Materializes what `entry` sees of the candidate (its `paths`, or the whole tree) into
/// `tree_dir`, unless there is none (a check that runs on a view, G1094), and its adapter paths
/// from the base into `adapter_dir`, read-only, and, for a
/// check that reads history, fetches the history of its `when_paths` into a partial clone
/// (G566, [`crate::materialize::prefetch_history`]), all within
/// the entry's `materialize_timeout_s` and what is left of the execution budget (`left`),
/// renewing the lease (`beat`, every `heartbeat`) as it goes. Returns what is on record when
/// the check does not run: `infra_failure` naming the bound when it is exceeded or naming a
/// path of the tree bay does not write, `unknown` when the budget runs out first; never a pass.
///
/// # Errors
///
/// Either tree cannot be materialized for another reason (a fault of bay's own).
#[allow(clippy::too_many_lines)]
fn prepare(
    git: &Git,
    entry: &CheckEntry,
    candidate: &Candidate,
    (tree_dir, adapter_dir): (Option<&Path>, &Path),
    left: Option<Duration>,
    (beat, heartbeat): (&mut dyn FnMut(), Option<Duration>),
) -> Result<Option<Judged>, String> {
    let budget_out = |when: &str| {
        Some(Judged::without_units(
            Verdict::Unknown,
            Some(format!("the execution budget was exhausted {when}")),
        ))
    };
    if left.is_some_and(|left| left.is_zero()) {
        return Ok(budget_out("before this check started"));
    }
    let seconds = entry.materialize_timeout_s.0;
    let (deadline, by_budget) = materialize_deadline(seconds, left);
    let mut last_beat = Instant::now();
    let mut tick = || {
        if heartbeat.is_some_and(|every| last_beat.elapsed() >= every) {
            beat();
            last_beat = Instant::now();
        }
    };
    // N-18: a changed-only check gets the candidate's changed paths and its `paths`, never the
    // rest of the tree; its adapter paths still come from the base, as for any check.
    let kept = entry.materialized(candidate.changed_paths);
    // A check that observes its reads gets files of its own (`crate::materialize::materialize_owned`).
    let candidate_tree = if entry.footprint == crate::policy::FootprintMode::Observed {
        crate::materialize::materialize_owned
    } else {
        materialize
    };
    let made = tree_dir
        .map_or_else(
            // G1118: a check on a view gets no made tree, and its view reads the store with lazy
            // fetching off; in a partial clone the candidate's blobs the store lacks come first.
            || {
                crate::materialize::prefetch_tree(git, candidate.commit, deadline).map(|fetched| {
                    if fetched > 0 {
                        crate::stderr_line!(
                            "bay: check {} on {} fetched {fetched} blobs its view lacked",
                            entry.id,
                            short(candidate.commit)
                        );
                    }
                })
            },
            |tree_dir| {
                candidate_tree(
                    git,
                    candidate.commit,
                    kept.as_deref(),
                    tree_dir,
                    deadline,
                    &mut tick,
                )
            },
        )
        .and_then(|()| {
            materialize(
                git,
                candidate.base,
                Some(&entry.adapter),
                adapter_dir,
                deadline,
                &mut tick,
            )
        })
        // G566: in a partial clone, the history the check reads is fetched before it runs.
        .and_then(|()| {
            if entry.reads_history() {
                crate::materialize::prefetch_history(
                    git,
                    candidate.commit,
                    entry.history_globs(),
                    deadline,
                )
            } else {
                Ok(())
            }
        });
    // The files the manifest keeps outside Git, by their bytes.
    let made = made.map(|()| {
        tree_dir.map_or(Ok(()), |tree_dir| {
            crate::assets::fill_check(
                git,
                candidate.commit,
                candidate.base,
                tree_dir,
                kept.as_deref(),
                deadline,
            )
        })
    });
    let made_of = match (tree_dir.is_some(), entry.reads_history()) {
        (true, true) => "the candidate, the plugin and the history the check reads",
        (true, false) => "the candidate and the plugin",
        (false, true) => "the candidate's absent blobs, the plugin and the history the check reads",
        (false, false) => "the candidate's absent blobs and the plugin",
    };
    match made {
        Ok(Err(why)) => Ok(Some(Judged::without_units(
            Verdict::InfraFailure,
            Some(why),
        ))),
        Ok(Ok(())) => {
            make_read_only(adapter_dir);
            Ok(None)
        }
        Err(Unmade::TimedOut) if by_budget => Ok(budget_out(&format!(
            "while materializing {made_of}; the check did not run"
        ))),
        Err(Unmade::TimedOut) => Ok(Some(Judged::without_units(
            Verdict::InfraFailure,
            Some(format!(
                "materializing {made_of} exceeded the check's materialize_timeout_s ({seconds}s); the check did not run"
            )),
        ))),
        Err(Unmade::Refused(why)) => Ok(Some(Judged::without_units(
            Verdict::InfraFailure,
            Some(format!("{why}; the check did not run")),
        ))),
        Err(Unmade::Failed(why)) => Err(why),
        // G265: a box below its disk floor runs no check; never a pass.
        Err(Unmade::DiskLow(low)) => Ok(Some(Judged::without_units(
            Verdict::InfraFailure,
            Some(format!("{}; the check did not run", low.message())),
        ))),
    }
}

/// G906: what [`prepare`] writes of a check's candidate: the whole tree or the part the check
/// keeps, as links to the store or as files of its own (an observed footprint).
fn tree_kind(entry: &CheckEntry, candidate: &Candidate) -> &'static str {
    let whole = entry.materialized(candidate.changed_paths).is_none();
    let owned = entry.footprint == crate::policy::FootprintMode::Observed;
    match (whole, owned) {
        (true, true) => "whole tree, own files",
        (true, false) => "whole tree",
        (false, true) => "part, own files",
        (false, false) => "part",
    }
}

/// When materializing gives up: `materialize_timeout_s` (`seconds`) from now, or what is left
/// of the execution budget (`left`) when that is shorter, which the second value says.
fn materialize_deadline(seconds: u64, left: Option<Duration>) -> (Instant, bool) {
    let bound = materialize_bound(seconds);
    let by_budget = left.is_some_and(|left| left < bound);
    let now = Instant::now();
    let within = match left {
        Some(left) if by_budget => left,
        _ => bound,
    };
    // A bound beyond what the clock can hold is never reached: the latest deadline it holds
    // instead, never an overflow.
    let deadline = now
        .checked_add(within)
        .or_else(|| now.checked_add(Duration::from_secs(u64::from(u32::MAX))))
        .unwrap_or(now);
    (deadline, by_budget)
}

/// `materialize_timeout_s` as a duration. Under test a second of it is a millisecond, so a
/// test can exceed the smallest valid bound without a tree that takes a second to write.
fn materialize_bound(seconds: u64) -> Duration {
    #[cfg(test)]
    if tests::MILLISECOND_BOUNDS.with(std::cell::Cell::get) {
        return Duration::from_millis(seconds);
    }
    Duration::from_secs(seconds)
}

#[cfg(unix)]
fn walk(dir: &Path, mode: u32, files_too: bool) {
    use std::os::unix::fs::PermissionsExt as _;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, mode, files_too);
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode | 0o111));
        } else if files_too && let Ok(meta) = path.metadata() {
            let exec = meta.permissions().mode() & 0o111;
            let _ = std::fs::set_permissions(
                &path,
                std::fs::Permissions::from_mode((mode & 0o666) | exec),
            );
        }
    }
}

#[cfg(unix)]
fn make_read_only(dir: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    walk(dir, 0o555, true);
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555));
}

/// Removes `dir` and everything in it. An adapter's copy is read-only, and `remove_dir_all`
/// cannot unlink a file in a read-only directory, so every directory is made writable first
/// (such scratch outlived each removal, 1.6 GB on one runner, 2026-10-28).
///
/// # Errors
///
/// A part of `dir` that could not be removed; one that is already gone is no error.
pub(crate) fn remove_tree(dir: &Path) -> std::io::Result<()> {
    make_writable(dir);
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

#[cfg(unix)]
fn make_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
    walk(dir, 0o755, false);
    let _ = std::fs::set_permissions(dir.join("adapter"), std::fs::Permissions::from_mode(0o755));
    walk(&dir.join("adapter"), 0o755, false);
}

/// Where there are no Unix modes, the adapter's files are read-only by the file attribute;
/// a directory has no such attribute that stops writes into it.
#[cfg(not(unix))]
fn set_read_only(dir: &Path, read_only: bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            set_read_only(&path, read_only);
        } else if let Ok(meta) = path.metadata() {
            let mut permissions = meta.permissions();
            permissions.set_readonly(read_only);
            let _ = std::fs::set_permissions(&path, permissions);
        }
    }
}

#[cfg(not(unix))]
fn make_read_only(dir: &Path) {
    set_read_only(dir, true);
}

#[cfg(not(unix))]
fn make_writable(dir: &Path) {
    set_read_only(dir, false);
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::check_path;
    use super::{Sandbox, masked, no_sandbox};

    /// GIVEN the evidence ids of a first run and of a rerun
    /// WHEN the candidate is read back from each (G1223)
    /// THEN it is the candidate each was made for, and an id of another shape names none.
    #[test]
    fn a_run_id_names_its_candidate() {
        for run in [0, 2] {
            let id = super::run_id("runner-a", "batch-0123-3", 1, run);
            assert_eq!(
                super::candidate_of(&id, "runner-a"),
                Some("batch-0123-3"),
                "{id}"
            );
        }
        assert_eq!(super::candidate_of("runner-a/abc.1.1", "runner-a"), None);
        assert_eq!(super::candidate_of("runner-b/abc.1.1-1", "runner-a"), None);
    }

    /// On macOS the developer tools' `bin` goes just ahead of `/usr/bin`, where the shims that
    /// start them are; a path without `/usr/bin`, or no tools, is the policy's own.
    #[cfg(unix)]
    #[test]
    fn the_developer_tools_come_just_ahead_of_the_shims() {
        let path = ["/usr/local/bin", "/usr/bin", "/bin"].map(str::to_owned);
        let tools = std::path::Path::new("/Developer/usr");
        assert_eq!(
            check_path(&path, Some(tools)),
            "/usr/local/bin:/Developer/usr/bin:/usr/bin:/bin"
        );
        assert_eq!(check_path(&path, None), "/usr/local/bin:/usr/bin:/bin");
        let without = ["/opt/bin", "/bin"].map(str::to_owned);
        assert_eq!(check_path(&without, Some(tools)), "/opt/bin:/bin");
    }

    /// G1107: a box that names one read path twice (globally and in the clone, or as `~/` and
    /// as its absolute path, with or without a last `/`) keeps it once, in the order first named.
    #[cfg(unix)]
    #[test]
    fn a_read_path_named_twice_is_kept_once() {
        use std::path::{Path, PathBuf};
        // GIVEN /opt/store named three ways and ~/.store named two ways
        let home = Some(Path::new("/home/me"));
        let values = "/opt/store\n~/.store\n/opt/store\n\n/home/me/.store\n/opt/store/\n";
        // WHEN bay reads the values
        let paths = super::paths_of(values, home).unwrap();
        // THEN each path is kept once, first-named first
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/opt/store"),
                PathBuf::from("/home/me/.store")
            ]
        );
        // AND a value that is not absolute still refuses them all
        assert!(super::paths_of("/opt/store\nstore\n", home).is_err());
    }

    thread_local! {
        /// Set by a test that needs a bound smaller than one second: then a second of
        /// `materialize_timeout_s` is a millisecond (see `materialize_bound`).
        pub(super) static MILLISECOND_BOUNDS: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
    }

    /// G285: a box read path is absolute, or `~/` under HOME; anything else is refused by name,
    /// and one that would show a hidden path (the repository, a key) is refused too.
    #[cfg(unix)]
    #[test]
    fn a_box_read_path_is_absolute_and_never_overlaps_a_hidden_path() {
        use std::path::{Path, PathBuf};
        let home = Some(Path::new("/home/me"));
        assert_eq!(
            super::read_path("~/.store", home).unwrap(),
            PathBuf::from("/home/me/.store")
        );
        assert_eq!(
            super::read_path("~", home).unwrap(),
            PathBuf::from("/home/me")
        );
        assert_eq!(
            super::read_path("/opt/store", None).unwrap(),
            PathBuf::from("/opt/store")
        );
        let refused = super::read_path("store", home).unwrap_err();
        assert!(
            refused.contains("\"store\" is not an absolute path"),
            "{refused}"
        );
        assert!(super::read_path("~other/store", home).is_err());
        assert!(super::read_path("~/.store", None).is_err());
        let hidden = [
            PathBuf::from("/nonexistent/repo"),
            PathBuf::from("/nonexistent/home/.ssh/key"),
        ];
        let inside = [PathBuf::from("/nonexistent/repo/node_modules")];
        assert!(super::read_path_overlap(&inside, &hidden).is_some());
        let holds = [PathBuf::from("/nonexistent/home")];
        assert!(super::read_path_overlap(&holds, &hidden).is_some());
        let apart = [PathBuf::from("/nonexistent/store")];
        assert!(super::read_path_overlap(&apart, &hidden).is_none());
    }

    /// The `AppArmor` remedy is named only for an installed bwrap under the restriction, and
    /// names that bwrap.
    #[test]
    fn the_apparmor_remedy_is_named_only_where_it_applies() {
        let bwrap = std::path::Path::new("/opt/tools/bwrap");
        let remedy = super::apparmor_remedy(Some(bwrap), Some("1\n")).unwrap();
        assert!(remedy.contains("userns"), "{remedy}");
        assert!(
            remedy.contains("profile bwrap /opt/tools/bwrap"),
            "{remedy}"
        );
        assert!(remedy.contains(super::UNSANDBOXED_KEY), "{remedy}");
        assert!(super::apparmor_remedy(Some(bwrap), Some("0\n")).is_none());
        assert!(
            super::apparmor_remedy(None, Some("1\n")).is_none(),
            "install bwrap first"
        );
        assert!(super::apparmor_remedy(Some(bwrap), None).is_none());
    }

    /// The remedy names the whole toolchain when `bin` has its libraries or tools beside it (G1347).
    /// The guard to mutate: the toolchain test in `unseen_path_reason`.
    #[test]
    fn an_unseen_toolchain_is_shown_whole() {
        let at = tempfile::tempdir().unwrap();
        for (inside, whole) in [("lib/rustlib", true), ("pkg/tool", true), ("share", false)] {
            let own = at.path().join(inside.replace('/', "-"));
            std::fs::create_dir_all(own.join(inside)).unwrap();
            let bin = own.join("bin");
            let shown = if whole { &own } else { &bin };
            let said = super::unseen_path_reason(&bin.display().to_string());
            let line = format!("--add {} {}`", super::READ_PATH_KEY, shown.display());
            assert!(said.contains(&line), "{said}");
        }
    }

    /// G26: a mention of a hidden path that is the check's own scratch (which sits under
    /// the repository's git directory) is no reach outside; any other mention still is.
    #[test]
    fn the_checks_own_scratch_is_no_reach_outside() {
        let hidden = "/box/repo";
        let own = vec!["/box/repo/.git/bay/check/c1/check-0".to_owned()];
        let names = |text: &str| super::names_path_outside(text, hidden, &own);
        assert!(!names(
            "sh: /box/repo/.git/bay/check/c1/check-0/adapter/scripts/bay-check: not found"
        ));
        assert!(names("sh: .: cannot open /box/repo/scripts/helper.sh"));
        assert!(names(
            "/box/repo/.git/bay/check/c1/check-0/adapter: ok; then /box/repo/secret: denied"
        ));
        assert!(
            names("/box/repo/.git/config: denied"),
            "the rest of .git stays hidden"
        );
    }

    /// G26 on macOS: a hidden path under `/private/var` is also named by its `/var` form,
    /// which is how a shell prints it; a path that only shares the prefix gets no short form.
    #[test]
    fn a_private_path_is_also_named_by_its_short_form() {
        let forms = |path: &str| super::forms(std::path::Path::new(path));
        let hidden = forms("/private/var/folders/x/T/box/repo");
        assert!(
            hidden.contains(&"/var/folders/x/T/box/repo".to_owned()),
            "{hidden:?}"
        );
        assert!(hidden.contains(&"/private/var/folders/x/T/box/repo".to_owned()));
        assert!(forms("/private/tmp").contains(&"/tmp".to_owned()));
        assert!(!forms("/private/variable/x").contains(&"/variable/x".to_owned()));
        assert_eq!(forms("/box/repo"), vec!["/box/repo".to_owned()]);
    }

    /// G26: a hidden path is named by whole components only. A sibling that shares its
    /// prefix (`repo` and `repo-remote.git`) is not the hidden path.
    #[test]
    fn a_hidden_path_is_named_by_whole_components_only() {
        let hidden = "/box/repo";
        for named in [
            "cat: /box/repo: Permission denied",
            "cat: '/box/repo/secret.txt': No such file or directory",
            "fatal: not a git repository: /box/repo.",
            "/box/repo",
            "open(\"/box/repo/.git\")",
        ] {
            assert!(super::names_path(named, hidden), "{named}");
        }
        for other in [
            "To /box/repo-remote.git",
            "fatal: '/box/repo-remote.git' does not appear to be a git repository",
            "/box/repo.git",
            "/box/repository",
            "/other/box/repo",
            "/box/repo2/x /box/repos",
        ] {
            assert!(!super::names_path(other, hidden), "{other}");
        }
        // The first occurrence is a sibling and a later one is the path itself.
        assert!(super::names_path(
            "/box/repo-remote.git and /box/repo/x",
            hidden
        ));
    }

    #[test]
    fn no_sandbox_refuses_unless_the_box_chose_none() {
        // R14 on every platform: no sandbox and no choice is refused.
        let refused = Sandbox::judge("none", Ok(false));
        assert_eq!(refused.kind, "none");
        assert_eq!(refused.refusal.as_deref(), Some(no_sandbox()));
        // An unreadable or unknown choice is no choice, and the refusal says why.
        let unknown = Sandbox::judge("none", Err("bay.runnerSandbox = \"off\"".to_owned()));
        let why = unknown.refusal.unwrap();
        assert!(
            why.contains("\"off\"") && why.contains(no_sandbox()),
            "{why}"
        );
        // The box's `bay.runnerSandbox = none` runs the check, recorded as `none`.
        assert!(Sandbox::judge("none", Ok(true)).refusal.is_none());
        // With a sandbox the choice does not matter.
        assert!(Sandbox::judge("bwrap", Ok(false)).refusal.is_none());
        assert!(
            Sandbox::judge("sandbox-exec", Err(String::new()))
                .refusal
                .is_none()
        );
    }

    /// A real run: an adapter that passes, run where there is no sandbox and the
    /// box did not choose `bay.runnerSandbox = none`, is `infra_failure`, never a pass;
    /// with that choice the same adapter passes and its record says `none`. The adapter is a
    /// shell script, so this runs where a shell runs adapters (plan W5 brings `sh.exe`).
    #[cfg(unix)]
    #[test]
    fn a_passing_adapter_with_no_sandbox_is_infra_failure() {
        let chose_none = unix::run_under(Sandbox::judge("none", Ok(true)));
        assert_eq!(
            chose_none.verdict,
            crate::evidence::Verdict::Pass,
            "{:?}",
            chose_none.why
        );
        assert_eq!(chose_none.sandbox.as_deref(), Some("none"));

        let refused = unix::run_under(Sandbox::judge("none", Ok(false)));
        assert_eq!(refused.verdict, crate::evidence::Verdict::InfraFailure);
        assert_eq!(refused.why.as_deref(), Some(no_sandbox()));
        assert_eq!(refused.sandbox.as_deref(), Some("none"));
        assert_eq!(refused.units.len(), 0);
    }

    #[cfg(unix)]
    mod unix {
        use super::super::{Candidate, Hooks, Limits, Sandbox, run_all};
        use crate::evidence::EvidenceRecord;
        use crate::git::Git;
        use std::os::unix::fs::PermissionsExt as _;

        const POLICY: &str = "revision = 1\n\n[[check]]\nid = \"tests\"\nenvironment = \"local\"\n\
            command = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\n\
            expected_minimum = 1\ntimeout_s = 60\n";

        const ADAPTER: &str = r#"#!/bin/sh
req=$(cat)
commit=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\1/p')
tree=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\2/p')
printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"selected":1,"completed":1},"checks":[{"id":"t1","verdict":"pass"}]}' "$commit" "$tree"
"#;

        /// A repository whose one required check passes every candidate it is given.
        fn passing_repo() -> (tempfile::TempDir, Git, String, String) {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            std::fs::create_dir_all(root.join(".bay")).unwrap();
            std::fs::create_dir_all(root.join("scripts")).unwrap();
            std::fs::write(root.join(".bay/policy.toml"), POLICY).unwrap();
            let adapter = root.join("scripts/bay-check");
            std::fs::write(&adapter, ADAPTER).unwrap();
            std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755)).unwrap();
            let git = Git::new(root);
            git.run(&["init", "-q"]).unwrap();
            git.run(&["add", "-A"]).unwrap();
            git.run(&[
                "-c",
                "user.name=bay",
                "-c",
                "user.email=bay@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "seed",
            ])
            .unwrap();
            let commit = git.run(&["rev-parse", "HEAD"]).unwrap().trim().to_owned();
            let tree = git.run(&["rev-parse", "HEAD^{tree}"]).unwrap();
            (dir, git, commit, tree.trim().to_owned())
        }

        /// The one record of running the passing check under `sandbox`.
        pub(super) fn run_under(sandbox: Sandbox) -> EvidenceRecord {
            let (dir, git, commit, tree) = passing_repo();
            let policy = crate::policy::load_at(&git, &commit).unwrap().unwrap();
            let candidate = Candidate {
                commit: &commit,
                tree: &tree,
                base: &commit,
                base_tree: &tree,
                onto: &commit,
                change: None,
                changed_paths: &[],
                id: "op.1",
                policy_provenance: crate::policy::Provenance::Bay,
                inputs: &[],
                turn: None,
                rerun: &[],
                retry: 0,
                may_lack: &[],
                only: false,
            };
            let limits = Limits {
                budget: None,
                finished: Vec::new(),
                asked: Vec::new(),
                heartbeat: None,
                hidden: Vec::new(),
                sandbox,
                baseline: None,
                reusable: Vec::new(),
                parallel: 1,
                halt: None,
            };
            let mut keep = |_: &mut EvidenceRecord| Ok(());
            let mut records = run_all(
                &git,
                &dir.path().join("scratch"),
                &policy,
                &candidate,
                "local",
                &limits,
                &mut Hooks {
                    keep: &mut keep,
                    beat: &mut || {},
                    seen: None,
                    base_again: None,
                },
            )
            .unwrap()
            .records;
            assert_eq!(records.len(), 1);
            records.remove(0)
        }
    }

    /// G979: a check that ends `unknown` with no unit keeps how its adapter exited and the end
    /// of its stderr in `why`; a pass, a result with units and an unavailable answer keep theirs.
    #[cfg(unix)]
    #[test]
    fn an_unknown_with_no_unit_keeps_the_end_of_the_adapters_stderr() {
        use super::{ExitStatus, Judged, STDERR_KEPT, Verdict, told_stderr};
        use std::os::unix::process::ExitStatusExt as _;
        let status = ExitStatus::from_raw(256);
        let stderr = "starting\nsh: 1: pnpm: not found\n";
        let none = Judged::without_units(
            Verdict::Unknown,
            Some("collected 0 of the policy's expected_minimum 3".to_owned()),
        );
        let why = told_stderr(none, status, stderr).why.unwrap();
        assert!(
            why.starts_with("collected 0 of the policy's expected_minimum 3; "),
            "{why}"
        );
        assert!(why.contains("exit status: 1"), "{why}");
        assert!(
            why.ends_with("its stderr ended: starting | sh: 1: pnpm: not found"),
            "{why}"
        );
        let silent = told_stderr(
            Judged::without_units(Verdict::InfraFailure, None),
            status,
            "",
        );
        assert_eq!(
            silent.why.as_deref(),
            Some("the adapter ended (exit status: 1) with nothing on stderr")
        );
        let pass = told_stderr(Judged::without_units(Verdict::Pass, None), status, stderr);
        assert_eq!(pass.why, None);
        let gone = Judged {
            unavailable: Some("no worker".to_owned()),
            ..Judged::without_units(Verdict::Unknown, None)
        };
        assert_eq!(told_stderr(gone, status, stderr).why, None);
        let long = "x".repeat(STDERR_KEPT + 50);
        let kept = told_stderr(Judged::without_units(Verdict::Unknown, None), status, &long);
        let why = kept.why.unwrap();
        assert!(
            why.ends_with(&format!("…{}", "x".repeat(STDERR_KEPT))),
            "{why}"
        );
    }

    /// G979: a record keeps no credential an adapter wrote to stderr.
    #[test]
    fn kept_stderr_masks_credential_shaped_text() {
        let shown = masked(
            "fetch https://bot:s3cret@git.example.invalid/o/r.git failed\n\
             Authorization: Bearer abc.def.ghi\n\
             GH_TOKEN=ghp_0123456789abcdefghij password: hunter2 key: fine\n\
             -----BEGIN OPENSSH PRIVATE KEY-----\n\
             using sk-ant-0123456789abcdef in \"github_pat_0123456789abcdefghij\"",
        );
        for secret in [
            "s3cret",
            "bot:",
            "abc.def.ghi",
            "ghp_0123",
            "hunter2",
            "OPENSSH",
            "sk-ant",
            "github_pat",
        ] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        assert!(
            shown.contains("https://git.example.invalid/o/r.git failed"),
            "{shown}"
        );
        assert!(shown.contains("GH_TOKEN=***"), "{shown}");
        assert!(shown.contains("key: fine"), "{shown}");
    }
}

/// Materialization through a whole run: `paths`, `materialize_timeout_s`, a large tree.
#[cfg(all(test, unix))]
mod materializing;

pub mod observe;
mod reuse;
mod reuse_measure;
pub mod sandbox;
pub mod view_shadow;
pub mod virtual_tree;
