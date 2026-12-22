//! S7 step 2 (BACKLOG 449; the virtual checkouts design of 2026-12-04, its order item 2): the
//! view shadow. A box names checks in `bay.viewShadow` ([`KEY`]), a comma list of check ids, in
//! the Git config of the clone that runs them (each value, when the key holds several: G1137). After each run of such a check, bay runs it once
//! more on a view of the candidate ([`super::virtual_tree`]) in place of the tree it wrote. The
//! check writes in the view as in a made tree: its writes go to a layer in the shadow's scratch
//! (G1087), which goes with the scratch. Then bay writes one line to stderr (a runner's journal)
//! that compares the two runs:
//!
//! `bay: check <id> on <commit> view shadow: same|DIFFERS (verdict <real>/<view>; units <n>/<m>,
//! <d> differ); ran <s>s / view <s>s; made <s>s, ready <ms> ms; read <r> listed <l> absent <a>
//! present <p> asked <q> fetched <f>; cpu ran <s>s / view <s>s`, then `; fault <why>` when the
//! view failed and `; why <why>` when the view's run was not a pass. `cpu` gives the CPU seconds,
//! user and system, of each run's processes, as a check record's `cpu_s` counts them (`?` where
//! they cannot be read). A shadow that cannot run says `not run: <why>`.
//!
//! The shadow decides nothing: it keeps no record, moves no verdict and never holds the run. It
//! runs on a thread of its own after the real run, one at a time in a process (a run that ends
//! while one still runs is not shadowed, and says so), and the process waits for it before it
//! ends ([`wait`]). Only a check the view can stand in for is shadowed ([`applies`]): its tree
//! is the whole candidate, its sandbox is `bwrap`, and it reads no history, is offered no units,
//! observes no footprint, is no rerun, and its candidate keeps no file outside Git.
//!
//! The gate of step 2 reads these lines: 50 runs of one check on one box with the same verdict
//! and the same units, the view ready in under 1 s.
//!
//! S7 step 3 (G1094): a box names in `bay.viewRun` ([`RUN_KEY`]) the checks it runs on a view in
//! place of a made tree, once their shadow has met that gate on the box. Such a check, where the
//! view can stand in for its tree ([`runs`]), runs on a view as its shadow does, and bay writes no
//! tree for it; its line says what the view saw: `bay: check <id> on <commit> ran on a view:
//! ready <ms> ms; read <r> listed <l> absent <a> present <p> asked <q> fetched <f>`. `asked`
//! counts the requests the kernel sent the view, `fetched` the objects it read from the store
//! (G1170). A fault of the view, or a view that wrote no read set, makes the run
//! `infra_failure`, whatever the check answered ([`judge`]): an answer read through a failed
//! view is not the candidate's. Such a check is not shadowed too.
//!
//! G1118: the view reads the store with lazy fetching off. In a partial clone, bay first fetches
//! the candidate's blobs the store lacks, in one batched fetch, as for a made tree; the runner's
//! log then says `bay: check <id> on <commit> fetched <n> blobs its view lacked`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Candidate, ChangeFacts, Hooks, Judged, Limits, Place};
use crate::evidence::{EvidenceRecord, Verdict};
use crate::git::Git;
use crate::materialize::Unmade;
use crate::policy::{CheckEntry, Policy, Provenance};

/// The checks a box shadows on a view: a comma list of check ids, in Git config.
pub const KEY: &str = "bay.viewShadow";

/// S7 step 3 (G1094): the checks a box runs on a view in place of a made tree: a comma list of
/// check ids, in Git config, as [`KEY`].
pub const RUN_KEY: &str = "bay.viewRun";

/// The most bytes of the view run's `why` its line keeps.
const WHY_MAX: usize = 200;

/// The shadow that runs now, if one does.
static RUNNING: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// The checks [`can_stand_in`] named in this process, by key.
static TOLD: Mutex<BTreeSet<(&str, String)>> = Mutex::new(BTreeSet::new());

/// The check ids of `value`, a comma list ([`KEY`]): each trimmed, the empty ones left out.
#[must_use]
pub fn ids(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The checks the box shadows ([`KEY`]), as `git` reads them: none when the key is unset or
/// cannot be read. A shadow is a measurement, and a fault of its own never stops a check.
pub(super) fn of_box(git: &Git) -> Vec<String> {
    listed(git, KEY)
}

/// The checks the box runs on a view ([`RUN_KEY`]), as `git` reads them: none when the key is
/// unset or cannot be read, so each of them runs on a made tree, as before.
pub(super) fn runs_of_box(git: &Git) -> Vec<String> {
    listed(git, RUN_KEY)
}

/// The check ids `key` names in `git`'s config ([`ids`]): none when it is unset or unreadable.
/// G1137 (a fleet finding, 2026-12-11: a box whose key held 14 values, one added per
/// `git config --add`, shadowed only the last one's check, silently, for six days): each value
/// of the key is read, and an id named twice counts once.
fn listed(git: &Git, key: &str) -> Vec<String> {
    let mut listed: Vec<String> = Vec::new();
    for id in git
        .config_get_all(key)
        .unwrap_or_default()
        .iter()
        .map(String::as_str)
        .flat_map(ids)
    {
        if !listed.contains(&id) {
            listed.push(id);
        }
    }
    listed
}

/// Whether the run of `entry` on `candidate` that just ended is shadowed: the box names it, does
/// not run it on a view already ([`runs`]), and the view can stand in for its tree. `offered`:
/// the run was offered units to reuse.
pub(super) fn applies(
    entry: &CheckEntry,
    limits: &Limits,
    candidate: &Candidate,
    offered: bool,
) -> bool {
    limits.sandbox.view_shadow.contains(&entry.id)
        && !limits.sandbox.view_run.contains(&entry.id)
        && can_stand_in(KEY, entry, limits)
        && stands_in(candidate, offered)
}

/// G1094: whether `entry` runs on a view of `candidate` in place of a made tree: the box names
/// it ([`RUN_KEY`]), the view can stand in for its tree, and the candidate keeps no file
/// outside Git, which a view does not serve. `offered`: the run is offered units to reuse.
pub(super) fn runs(
    git: &Git,
    entry: &CheckEntry,
    limits: &Limits,
    candidate: &Candidate,
    offered: bool,
) -> bool {
    limits.sandbox.view_run.contains(&entry.id)
        && can_stand_in(RUN_KEY, entry, limits)
        && stands_in(candidate, offered)
        && !keeps_outside_git(git, candidate.commit)
}

/// Whether a view can stand in for the tree of this run of a check one can stand in for
/// ([`can_stand_in`]): the run is offered no units (`offered`) and is no retry or rerun.
fn stands_in(candidate: &Candidate, offered: bool) -> bool {
    !offered && candidate.retry == 0 && candidate.rerun.is_empty()
}

/// Whether a view can stand in for the tree of some run of `entry` on this box, which `key`
/// names it in. A check it never can stand in for ([`never_stands_in`]) is named once in a
/// process, with why, so the key does not silently do nothing (BL 2353).
fn can_stand_in(key: &'static str, entry: &CheckEntry, limits: &Limits) -> bool {
    let Some(why) = never_stands_in(entry, limits.sandbox.kind) else {
        return true;
    };
    let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    if told.insert((key, entry.id.clone())) {
        crate::stderr_line!(
            "bay: check {}: {key} names it, and no view can stand in for its tree: {why}",
            entry.id
        );
    }
    false
}

/// Why no view can stand in for the tree of any run of `entry` on a box whose sandbox is
/// `kind`: the check reads history, its tree is not the whole candidate (it names `paths` or
/// materializes the changed ones), it observes its footprint, the box is not Linux or its
/// sandbox is not `bwrap`. `None` when a view can stand in for some run of it.
fn never_stands_in(entry: &CheckEntry, kind: &str) -> Option<&'static str> {
    if entry.reads_history() {
        Some("it reads history")
    } else if entry.materialized(&[]).is_some() {
        Some(
            "its tree is not the whole candidate (it names paths or materializes the changed ones)",
        )
    } else if entry.footprint == crate::policy::FootprintMode::Observed {
        Some("it observes its footprint")
    } else if !cfg!(target_os = "linux") {
        Some("this box is not Linux")
    } else if kind == "bwrap" {
        None
    } else {
        Some("the box's sandbox is not bwrap")
    }
}

/// Whether `commit` keeps files outside Git (its [`crate::assets::MANIFEST`]), which a view does
/// not serve. An answer `git` cannot give counts as kept.
fn keeps_outside_git(git: &Git, commit: &str) -> bool {
    let manifest = format!("{commit}:{}", crate::assets::MANIFEST);
    !git.run_status(&["cat-file", "-e", &manifest])
        .is_ok_and(|(code, _, _)| code != 0)
}

/// G1094: writes what the view of a check that ran on `view` saw, on one line, and makes the
/// run's `judged` `infra_failure` when the view failed (its read set names a fault) or wrote no
/// read set, whatever the check answered: an answer read through a failed view is not the
/// candidate's. An `unavailable` answer stays one, and a run with no read set that is already
/// `infra_failure` (a sandbox that could not be built, say) keeps its own why. Returns the read
/// set when the view wrote one with no fault, for the reuse measure (G1252).
pub(super) fn judge(
    view: &View,
    entry: &CheckEntry,
    commit: &str,
    judged: &mut Judged,
) -> Option<Value> {
    let set: Option<Value> = std::fs::read_to_string(&view.read_set)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let mut line = format!(
        "bay: check {} on {} ran on a view: ",
        entry.id,
        super::short(commit)
    );
    let failed = if let Some(set) = &set {
        line.push_str(&seen(set));
        set["fault"].as_str().map(|fault| {
            let fault = one_line(fault);
            let _ = write!(line, "; fault {fault}");
            format!("the view of the candidate failed: {fault}")
        })
    } else {
        line.push_str("no read set");
        (judged.verdict != Verdict::InfraFailure)
            .then(|| "the view of the candidate wrote no read set".to_owned())
    };
    crate::stderr_line!("{line}");
    if let Some(why) = failed {
        if judged.unavailable.is_none() {
            *judged = Judged::without_units(
                Verdict::InfraFailure,
                Some(format!("{why}; the check's answer is not used")),
            );
        }
        return None;
    }
    set
}

/// Starts the shadow of the run of `entry`, the `index`th check, on `candidate`, judged
/// `judged` in `seconds` and `cpu_s` CPU seconds, on a thread of its own; unless one still runs,
/// which a line says, or the run gave no verdict to compare (`unavailable`), which is not
/// shadowed. Its
/// scratch is beside `work_dir`, never in it: the real run's caller removes `work_dir` once its
/// checks end, and a name with no operation in it is one only age removes
/// (`crate::executor::sweep_check_scratch`). G1223: the shadow runs in `traceparent`, the span
/// of the run it shadows.
pub(super) fn start(
    git: &Git,
    (policy, limits): (&Policy, &Limits),
    candidate: &Candidate,
    (index, entry): (usize, &CheckEntry),
    (work_dir, about): (&Path, &serde_json::Map<String, Value>),
    (judged, seconds, cpu_s): (&Judged, f64, Option<f64>),
    traceparent: &str,
) {
    if judged.unavailable.is_some() {
        return;
    }
    let shown = head(entry, candidate.commit);
    let Some(root) = work_dir.parent() else {
        crate::stderr_line!("{shown} not run: the check scratch has no parent");
        return;
    };
    let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    if running.as_ref().is_some_and(|handle| !handle.is_finished()) {
        crate::stderr_line!("{shown} not run: the last one still runs");
        return;
    }
    if let Some(ended) = running.take() {
        let _ = ended.join();
    }
    let shadow = Shadow {
        git_dir: git.dir().to_path_buf(),
        entry: entry.clone(),
        policy: policy.clone(),
        candidate: Owned::of(candidate),
        about: about.clone(),
        hidden: limits.hidden.clone(),
        read: limits.sandbox.read.clone(),
        cpus: limits.sandbox.cpus.clone(),
        nice: limits.sandbox.nice,
        tools: limits.sandbox.tools.clone(),
        dir: root.join(format!("view-{}-{index}", super::short(candidate.commit))),
        real: Summary::of(judged, seconds, cpu_s),
        head: shown,
        traceparent: traceparent.to_owned(),
    };
    match std::thread::Builder::new()
        .name("view-shadow".to_owned())
        .spawn(move || shadow.run())
    {
        Ok(handle) => *running = Some(handle),
        Err(error) => crate::stderr_line!(
            "{} not run: its thread cannot start: {error}",
            head(entry, candidate.commit)
        ),
    }
}

/// Waits for the shadow that runs now, if one does: a process ends only after its shadow has
/// written its line and removed its scratch.
pub fn wait() {
    let running = RUNNING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(running) = running {
        let _ = running.join();
    }
}

fn head(entry: &CheckEntry, commit: &str) -> String {
    format!(
        "bay: check {} on {} view shadow:",
        entry.id,
        super::short(commit)
    )
}

/// Where a shadow's command, or that of a check the box runs on a view (G1094), runs: in the
/// view, which bay itself serves around the sandbox.
pub(super) struct View {
    program: PathBuf,
    repo: PathBuf,
    commit: String,
    mount: PathBuf,
    /// Where the check's writes in the view go (G1087): in the shadow's scratch.
    layer: PathBuf,
    read_set: PathBuf,
    /// The user and group the check runs as in the sandbox: the scratch's, as on a real run.
    owner: (u32, u32),
    /// The time of every file of the view: its commit's ([`super::virtual_tree`]).
    pub(super) time: u64,
}

impl View {
    /// The view of `commit` that `git`'s store serves at `mount`, which is made when it is not
    /// there, with its layer and read set in `dir`, the run's scratch, whose owner the check runs
    /// as. In a test build `BAY_TEST_VIEW_REV` names the revision served instead, so a test can
    /// make the view fail.
    pub(super) fn at(git: &Git, commit: &str, dir: &Path, mount: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(mount)
            .map_err(|error| format!("{} cannot be made: {error}", mount.display()))?;
        let owner = owner(dir).ok_or("the scratch's owner cannot be read")?;
        let served = std::env::var("BAY_TEST_VIEW_REV")
            .ok()
            .filter(|_| crate::version::TEST_HOOKS)
            .unwrap_or_else(|| commit.to_owned());
        Ok(Self {
            program: crate::update::own_binary().ok_or("bay cannot name its own program")?,
            repo: git.dir().to_path_buf(),
            commit: served,
            mount: mount.to_path_buf(),
            layer: dir.join("layer"),
            read_set: dir.join("read-set.json"),
            owner,
            time: commit_time(git, commit),
        })
    }

    /// `sandboxed`, a `bwrap` command, run in the view: `bay virtual-tree` mounts it in a user
    /// namespace of its own, where the caller is root, and `bwrap` makes a user namespace in
    /// that one whose user is the caller's again (G1053's second case), so the check runs as the
    /// user it runs as on its real run.
    pub(super) fn wrap(&self, sandboxed: &Command) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.arg("-C")
            .arg(&self.repo)
            .arg("virtual-tree")
            .arg(&self.commit)
            .arg(&self.mount)
            .arg("--read-set")
            .arg(&self.read_set)
            .arg("--layer")
            .arg(&self.layer)
            .arg("--")
            .arg(sandboxed.get_program())
            .args(["--unshare-user", "--uid"])
            .arg(self.owner.0.to_string())
            .arg("--gid")
            .arg(self.owner.1.to_string())
            .args(sandboxed.get_args());
        cmd
    }
}

/// A candidate's fields, owned, for the shadow's thread. A shadowed run is no rerun
/// ([`applies`]), so `rerun`, `retry` and `may_lack` are empty.
struct Owned {
    commit: String,
    tree: String,
    base: String,
    base_tree: String,
    onto: String,
    change: Option<ChangeFacts>,
    changed_paths: Vec<String>,
    id: String,
    policy_provenance: Provenance,
    inputs: Vec<String>,
    turn: Option<&'static str>,
}

impl Owned {
    fn of(candidate: &Candidate) -> Self {
        Self {
            commit: candidate.commit.to_owned(),
            tree: candidate.tree.to_owned(),
            base: candidate.base.to_owned(),
            base_tree: candidate.base_tree.to_owned(),
            onto: candidate.onto.to_owned(),
            change: candidate.change.cloned(),
            changed_paths: candidate.changed_paths.to_vec(),
            id: candidate.id.to_owned(),
            policy_provenance: candidate.policy_provenance,
            inputs: candidate.inputs.to_vec(),
            turn: candidate.turn,
        }
    }

    fn candidate(&self) -> Candidate<'_> {
        Candidate {
            commit: &self.commit,
            tree: &self.tree,
            base: &self.base,
            base_tree: &self.base_tree,
            onto: &self.onto,
            change: self.change.as_ref(),
            changed_paths: &self.changed_paths,
            id: &self.id,
            policy_provenance: self.policy_provenance,
            inputs: &self.inputs,
            turn: self.turn,
            rerun: &[],
            retry: 0,
            may_lack: &[],
            only: false,
        }
    }
}

/// One run's verdict, its units by id and verdict, its seconds, its CPU seconds when they can be
/// read, and why it is not a pass.
struct Summary {
    verdict: Verdict,
    units: BTreeSet<(String, &'static str)>,
    seconds: f64,
    cpu_s: Option<f64>,
    why: Option<String>,
}

impl Summary {
    fn of(judged: &Judged, seconds: f64, cpu_s: Option<f64>) -> Self {
        Self {
            verdict: judged.verdict,
            units: units(judged),
            seconds,
            cpu_s,
            why: judged.why.clone(),
        }
    }
}

/// A run's units, by id and verdict.
pub(super) fn units(judged: &Judged) -> BTreeSet<(String, &'static str)> {
    judged
        .units
        .iter()
        .map(|unit| (unit.id.clone(), word(unit.verdict)))
        .collect()
}

/// The view's run: its summary, the seconds bay spent making its adapter and listing, and the
/// read set the view wrote, when it wrote one.
struct Viewed {
    run: Summary,
    made_s: f64,
    read_set: Option<Value>,
}

impl Viewed {
    /// Whether the view's run had `real`'s verdict and units.
    fn same(&self, real: &Summary) -> bool {
        self.run.verdict == real.verdict && self.run.units == real.units
    }

    /// The line's text after its head, comparing the view's run with `real`.
    fn against(&self, real: &Summary) -> String {
        let same = self.same(real);
        let differ = self.run.units.symmetric_difference(&real.units).count();
        let mut line = format!(
            "{} (verdict {}/{}; units {}/{}, {differ} differ); ran {:.1}s / view {:.1}s; made {:.1}s, ",
            if same { "same" } else { "DIFFERS" },
            word(real.verdict),
            word(self.run.verdict),
            real.units.len(),
            self.run.units.len(),
            real.seconds,
            self.run.seconds,
            self.made_s,
        );
        match &self.read_set {
            Some(set) => line.push_str(&seen(set)),
            None => line.push_str("no read set"),
        }
        let _ = write!(
            line,
            "; cpu ran {} / view {}",
            cpu_text(real.cpu_s),
            cpu_text(self.run.cpu_s)
        );
        if let Some(fault) = self.read_set.as_ref().and_then(|set| set["fault"].as_str()) {
            let _ = write!(line, "; fault {}", one_line(fault));
        }
        if self.run.verdict != Verdict::Pass
            && let Some(why) = &self.run.why
        {
            let _ = write!(line, "; why {}", one_line(why));
        }
        line
    }
}

/// CPU seconds as the line gives them: `<s>s`, or `?` where they cannot be read.
fn cpu_text(cpu_s: Option<f64>) -> String {
    cpu_s.map_or_else(|| "?".to_owned(), |seconds| format!("{seconds:.1}s"))
}

/// What a read set says its view saw: `ready <ms> ms; read <r> listed <l> absent <a> present <p>
/// asked <q> fetched <f> at once <n>`, `<n>` the most requests its store answered at once (G1188).
fn seen(set: &Value) -> String {
    let count = |key: &str| set[key].as_array().map_or(0, Vec::len);
    let number = |key: &str| {
        set[key]
            .as_u64()
            .map_or_else(|| "?".to_owned(), |value| value.to_string())
    };
    format!(
        "ready {} ms; read {} listed {} absent {} present {} asked {} fetched {} at once {}",
        number("ready_ms"),
        count("read"),
        count("listed"),
        count("absent"),
        count("present"),
        number("asked"),
        number("fetched"),
        number("at_once"),
    )
}

/// `text` on one line, at most [`WHY_MAX`] bytes of it.
fn one_line(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut end = flat.len().min(WHY_MAX);
    while !flat.is_char_boundary(end) {
        end -= 1;
    }
    flat[..end].to_owned()
}

/// A verdict as a record names it.
pub(super) const fn word(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Pass => "pass",
        Verdict::ProductFailure => "product_failure",
        Verdict::InfraFailure => "infra_failure",
        Verdict::Unknown => "unknown",
    }
}

/// What one shadow needs, owned, on its thread.
struct Shadow {
    git_dir: PathBuf,
    entry: CheckEntry,
    policy: Policy,
    candidate: Owned,
    about: serde_json::Map<String, Value>,
    hidden: Vec<PathBuf>,
    read: Vec<PathBuf>,
    cpus: Option<String>,
    nice: Option<u8>,
    tools: Option<PathBuf>,
    /// The shadow's scratch: its adapter, listing, read set and the view's mount point.
    dir: PathBuf,
    real: Summary,
    head: String,
    /// G1223: the span of the run it shadows.
    traceparent: String,
}

impl Shadow {
    /// Runs the check on the view, writes the line, and removes the scratch. G1252: a run on
    /// the view with the real run's verdict and units, whose view did not fail, is measured
    /// against the check's earlier runs ([`super::reuse_measure`]).
    fn run(self) {
        let (line, measured) = match self.view_run() {
            Ok(viewed) => {
                let line = viewed.against(&self.real);
                let same = viewed.same(&self.real);
                let measured = viewed.read_set.filter(|set| same && set["fault"].is_null());
                (line, measured)
            }
            Err(why) => (format!("not run: {why}"), None),
        };
        crate::stderr_line!("{} {line}", self.head);
        if let Some(set) = measured {
            super::reuse_measure::after(
                &Git::new(&self.git_dir),
                (&self.policy, &self.entry),
                &self.candidate.candidate(),
                &set,
                (self.real.verdict, &self.real.units),
            );
        }
        let _ = super::remove_tree(&self.dir);
    }

    fn view_run(&self) -> Result<Viewed, String> {
        let git = Git::new(&self.git_dir);
        let candidate = self.candidate.candidate();
        if keeps_outside_git(&git, candidate.commit) {
            return Err(format!(
                "the candidate keeps files outside Git ({})",
                crate::assets::MANIFEST
            ));
        }
        let _ = super::remove_tree(&self.dir);
        let (tree, adapter) = (self.dir.join("candidate"), self.dir.join("adapter"));
        let making = Instant::now();
        let (deadline, _) = super::materialize_deadline(self.entry.materialize_timeout_s.0, None);
        // G1118: the view reads the store with lazy fetching off, as on a view run.
        crate::materialize::prefetch_tree(&git, candidate.commit, deadline).map_err(|unmade| {
            match unmade {
                Unmade::Refused(why) | Unmade::Failed(why) => {
                    format!("the blobs its view lacks cannot be fetched: {why}")
                }
                _ => "the blobs its view lacks cannot be fetched".to_owned(),
            }
        })?;
        let view = View::at(&git, candidate.commit, &self.dir, &tree)?;
        super::materialize(
            &git,
            candidate.base,
            Some(&self.entry.adapter),
            &adapter,
            deadline,
            &mut || {},
        )
        .map_err(|unmade| match unmade {
            Unmade::Refused(why) | Unmade::Failed(why) => {
                format!("its adapter cannot be made: {why}")
            }
            _ => "its adapter cannot be made".to_owned(),
        })?;
        super::make_read_only(&adapter);
        let listing = super::write_listing(&git, &self.entry, &candidate, &self.dir);
        let made_s = making.elapsed().as_secs_f64();
        let stop = || false;
        let place = Place {
            tree: &tree,
            adapter: &adapter,
            scratch: &self.dir,
            hidden: &self.hidden,
            sandbox: "bwrap",
            read: &self.read,
            cpus: self.cpus.as_deref(),
            nice: self.nice,
            about: &self.about,
            history: None,
            paths_tree: None,
            listing: listing.as_deref().map(|listing| (listing, true)),
            stop: &stop,
            tools: self.tools.as_deref(),
            offer: None,
            view: Some(&view),
            traceparent: &self.traceparent,
        };
        // The shadow keeps no record and renews no lease.
        let mut keep = |_: &mut EvidenceRecord| -> Result<(), String> { Ok(()) };
        let mut beat = || {};
        let mut hooks = Hooks {
            keep: &mut keep,
            beat: &mut beat,
            seen: None,
            base_again: None,
        };
        let cpu_from = crate::run::child_cpu();
        let ran = Instant::now();
        let judged = super::run_one(
            &mut hooks,
            None,
            &self.entry,
            &self.policy,
            &candidate,
            &place,
            Duration::from_secs(self.entry.timeout_s),
        );
        let seconds = ran.elapsed().as_secs_f64();
        let cpu_s = super::cpu_since(cpu_from);
        let read_set = std::fs::read_to_string(&view.read_set)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok());
        Ok(Viewed {
            run: Summary::of(&judged, seconds, cpu_s),
            made_s,
            read_set,
        })
    }
}

/// The commit time of `commit`, the time of every file of its view; 0 when it cannot be read,
/// as the view has then.
fn commit_time(git: &Git, commit: &str) -> u64 {
    git.run(&["show", "-s", "--format=%ct", "--end-of-options", commit])
        .ok()
        .and_then(|time| time.trim().parse().ok())
        .unwrap_or(0)
}

#[cfg(unix)]
fn owner(dir: &Path) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::metadata(dir).ok()?;
    Some((meta.uid(), meta.gid()))
}

#[cfg(not(unix))]
fn owner(_: &Path) -> Option<(u32, u32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::super::Judged;
    use super::{
        KEY, Summary, View, Viewed, ids, judge, never_stands_in, of_box, one_line, runs_of_box,
    };
    use crate::evidence::Verdict;
    use crate::git::Git;
    use crate::policy::CheckEntry;
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::process::Command;

    fn summary(verdict: Verdict, units: &[(&str, &'static str)], why: Option<&str>) -> Summary {
        Summary {
            verdict,
            units: units
                .iter()
                .map(|(id, verdict)| ((*id).to_owned(), *verdict))
                .collect::<BTreeSet<_>>(),
            seconds: 2.0,
            cpu_s: Some(1.5),
            why: why.map(str::to_owned),
        }
    }

    #[test]
    fn a_comma_list_names_each_check_once_trimmed() {
        // GIVEN a value with spaces and an empty item
        // WHEN it is read
        // THEN each id is named, trimmed, and the empty item is not
        assert_eq!(ids(" records , tests,,lint "), ["records", "tests", "lint"]);
        assert_eq!(ids(""), Vec::<String>::new());
    }

    #[test]
    fn each_value_of_the_key_names_its_checks() {
        // GIVEN a clone whose key holds three values, one added per `git config --add` (G1137)
        let dir = tempfile::TempDir::new().unwrap();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "--add", KEY, "secret-scan, records-cards"]);
        git(&["config", "--add", KEY, "records-tree"]);
        git(&["config", "--add", KEY, "secret-scan"]);
        // WHEN bay reads the checks the box shadows
        let handle = Git::new(dir.path());
        // THEN each value's checks are named, and one named twice counts once
        assert_eq!(
            of_box(&handle),
            ["secret-scan", "records-cards", "records-tree"]
        );
        assert_eq!(runs_of_box(&handle), Vec::<String>::new());
    }

    #[test]
    fn a_view_run_like_the_real_one_is_same_and_names_its_read_set() {
        // GIVEN a real run and a view run with one verdict and one set of units
        let real = summary(Verdict::Pass, &[("t1", "pass"), ("t2", "pass")], None);
        let viewed = Viewed {
            run: summary(Verdict::Pass, &[("t2", "pass"), ("t1", "pass")], None),
            made_s: 0.3,
            read_set: Some(serde_json::json!({
                "ready_ms": 41, "read": ["a"], "listed": ["", "b"], "absent": [], "present": ["a", "b"],
                "asked": 30, "fetched": 3, "at_once": 2, "fault": null,
            })),
        };
        // WHEN they are compared
        let line = viewed.against(&real);
        // THEN the line says same, and counts what the view saw
        assert_eq!(
            line,
            "same (verdict pass/pass; units 2/2, 0 differ); ran 2.0s / view 2.0s; made 0.3s, ready 41 ms; read 1 listed 2 absent 0 present 2 asked 30 fetched 3 at once 2; cpu ran 1.5s / view 1.5s"
        );
    }

    #[test]
    fn a_view_run_with_another_unit_or_a_fault_differs_and_says_why() {
        // GIVEN a real pass, and a view run that failed one more unit on a fault of the view
        let real = summary(Verdict::Pass, &[("t1", "pass")], None);
        let viewed = Viewed {
            run: summary(
                Verdict::Unknown,
                &[("t1", "pass"), ("t2", "product_failure")],
                Some("the adapter\nexited 125"),
            ),
            made_s: 1.0,
            read_set: Some(serde_json::json!({"fault": "mount refused the view"})),
        };
        // WHEN they are compared
        let line = viewed.against(&real);
        // THEN the line says DIFFERS, with both verdicts, the count that differs, the fault and why
        assert!(
            line.starts_with("DIFFERS (verdict pass/unknown; units 1/2, 1 differ)"),
            "{line}"
        );
        assert!(
            line.contains("ready ? ms; read 0 listed 0 absent 0 present 0"),
            "{line}"
        );
        assert!(line.contains("; fault mount refused the view"), "{line}");
        assert!(line.ends_with("; why the adapter exited 125"), "{line}");
    }

    #[test]
    fn a_view_run_with_no_read_set_says_so() {
        // GIVEN a view run that left no read set
        let real = summary(Verdict::Pass, &[], None);
        let mut run = summary(Verdict::Pass, &[], None);
        run.cpu_s = None;
        let viewed = Viewed {
            run,
            made_s: 0.0,
            read_set: None,
        };
        // WHEN they are compared
        // THEN the line says there is none, and that the view's CPU seconds cannot be read
        let line = viewed.against(&real);
        assert!(
            line.ends_with("made 0.0s, no read set; cpu ran 1.5s / view ?"),
            "{line}"
        );
    }

    #[test]
    fn a_long_why_is_cut_on_a_character_boundary() {
        // GIVEN a why past the bound, of two-byte characters
        let why = "é".repeat(150);
        // WHEN it is put on one line
        let line = one_line(&why);
        // THEN it is cut at the bound or just before it, never inside a character
        assert!(line.len() <= super::WHY_MAX && line.len() >= super::WHY_MAX - 1);
        assert!(line.chars().all(|c| c == 'é'));
    }

    #[test]
    fn the_sandbox_runs_inside_the_view_as_the_scratchs_user() {
        // GIVEN a bwrap command and a view
        let mut sandboxed = Command::new("/usr/bin/bwrap");
        sandboxed.args(["--unshare-pid", "--", "/adapter/check"]);
        let view = View {
            program: PathBuf::from("/bin/bay"),
            repo: PathBuf::from("/repo"),
            commit: "c0ffee".to_owned(),
            mount: PathBuf::from("/scratch/candidate"),
            layer: PathBuf::from("/scratch/layer"),
            read_set: PathBuf::from("/scratch/read-set.json"),
            owner: (1000, 1001),
            time: 7,
        };
        // WHEN it is wrapped
        let cmd = view.wrap(&sandboxed);
        // THEN bay serves the view, then bwrap runs as the scratch's user with its own arguments
        assert_eq!(cmd.get_program(), "/bin/bay");
        let args: Vec<_> = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-C",
                "/repo",
                "virtual-tree",
                "c0ffee",
                "/scratch/candidate",
                "--read-set",
                "/scratch/read-set.json",
                "--layer",
                "/scratch/layer",
                "--",
                "/usr/bin/bwrap",
                "--unshare-user",
                "--uid",
                "1000",
                "--gid",
                "1001",
                "--unshare-pid",
                "--",
                "/adapter/check",
            ]
        );
    }

    /// A view whose read set is `set` (none when `None`), in `dir`.
    fn view_with(dir: &std::path::Path, set: Option<&serde_json::Value>) -> View {
        let read_set = dir.join("read-set.json");
        if let Some(set) = set {
            std::fs::write(&read_set, set.to_string()).unwrap();
        }
        View {
            program: PathBuf::from("/bin/bay"),
            repo: PathBuf::from("/repo"),
            commit: "c0ffee".to_owned(),
            mount: dir.join("candidate"),
            layer: dir.join("layer"),
            read_set,
            owner: (1000, 1000),
            time: 7,
        }
    }

    fn entry() -> CheckEntry {
        toml::from_str(
            "id = \"tests\"\nenvironment = \"local\"\ncommand = \"c\"\nadapter = [\"c\"]\nexpected_minimum = 1\n",
        )
        .unwrap()
    }

    #[test]
    fn a_check_no_view_can_stand_in_for_says_why() {
        // GIVEN a check that reads history, one that names paths, and a plain one
        let mut history = entry();
        history.inputs = vec!["history".to_owned()];
        let mut paths = entry();
        paths.paths = Some(vec!["src".to_owned()]);
        // WHEN bay asks whether a view can ever stand in for their trees
        // THEN the first two say why not on any box, and the plain one can on a Linux box whose
        // sandbox is bwrap
        assert_eq!(never_stands_in(&history, "bwrap"), Some("it reads history"));
        assert!(
            never_stands_in(&paths, "bwrap")
                .is_some_and(|why| why.starts_with("its tree is not the whole candidate")),
        );
        assert_eq!(
            never_stands_in(&entry(), "bwrap"),
            (!cfg!(target_os = "linux")).then_some("this box is not Linux")
        );
        assert!(never_stands_in(&entry(), "none").is_some());
    }

    #[test]
    fn a_run_on_a_view_that_did_not_fail_keeps_its_answer() {
        // GIVEN a pass on a view whose read set names no fault
        let dir = tempfile::tempdir().unwrap();
        let view = view_with(
            dir.path(),
            Some(&serde_json::json!({"ready_ms": 40, "read": ["a"], "fault": null})),
        );
        let mut judged = Judged::without_units(Verdict::Pass, None);
        // WHEN it is judged
        judge(&view, &entry(), "c0ffee", &mut judged);
        // THEN it stays a pass
        assert_eq!(judged.verdict, Verdict::Pass);
        assert_eq!(judged.why, None);
    }

    #[test]
    fn a_fault_of_the_view_makes_even_a_pass_an_infra_failure_naming_it() {
        // GIVEN a pass on a view whose read set names a fault
        let dir = tempfile::tempdir().unwrap();
        let view = view_with(
            dir.path(),
            Some(&serde_json::json!({"fault": "the store\nanswered EIO"})),
        );
        let mut judged = Judged::without_units(Verdict::Pass, None);
        // WHEN it is judged
        judge(&view, &entry(), "c0ffee", &mut judged);
        // THEN it is an infra failure whose why names the fault, on one line
        assert_eq!(judged.verdict, Verdict::InfraFailure);
        assert_eq!(
            judged.why.as_deref(),
            Some(
                "the view of the candidate failed: the store answered EIO; the check's answer is not used"
            )
        );
    }

    #[test]
    fn a_view_that_wrote_no_read_set_is_an_infra_failure_unless_one_was_named() {
        // GIVEN a view that wrote no read set, under a pass and under an infra failure of its own
        let dir = tempfile::tempdir().unwrap();
        let view = view_with(dir.path(), None);
        let mut passed = Judged::without_units(Verdict::Pass, None);
        let mut refused =
            Judged::without_units(Verdict::InfraFailure, Some("bwrap cannot start".to_owned()));
        // WHEN each is judged
        judge(&view, &entry(), "c0ffee", &mut passed);
        judge(&view, &entry(), "c0ffee", &mut refused);
        // THEN the pass is an infra failure that says so, and the other keeps its why
        assert_eq!(passed.verdict, Verdict::InfraFailure);
        assert!(
            passed
                .why
                .as_deref()
                .is_some_and(|why| why.starts_with("the view of the candidate wrote no read set")),
            "{:?}",
            passed.why
        );
        assert_eq!(refused.why.as_deref(), Some("bwrap cannot start"));
    }

    #[test]
    fn an_unavailable_answer_stays_one_whatever_the_view() {
        // GIVEN an unavailable answer on a view that failed
        let dir = tempfile::tempdir().unwrap();
        let view = view_with(dir.path(), Some(&serde_json::json!({"fault": "gone"})));
        let mut judged = Judged::without_units(Verdict::Unknown, None);
        judged.unavailable = Some("no worker".to_owned());
        // WHEN it is judged
        judge(&view, &entry(), "c0ffee", &mut judged);
        // THEN it is still the adapter's answer that no worker could run it
        assert_eq!(judged.verdict, Verdict::Unknown);
        assert_eq!(judged.unavailable.as_deref(), Some("no worker"));
    }
}
