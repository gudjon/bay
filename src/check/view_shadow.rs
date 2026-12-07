//! S7 step 2 (BACKLOG 449; the virtual checkouts design of 2026-12-04, its order item 2): the
//! view shadow. A box names checks in `bay.viewShadow` ([`KEY`]), a comma list of check ids, in
//! the Git config of the clone that runs them. After each run of such a check, bay runs it once
//! more on a view of the candidate ([`super::virtual_tree`]) in place of the tree it wrote. The
//! check writes in the view as in a made tree: its writes go to a layer in the shadow's scratch
//! (G1087), which goes with the scratch. Then bay writes one line to stderr (a runner's journal)
//! that compares the two runs:
//!
//! `bay: check <id> on <commit> view shadow: same|DIFFERS (verdict <real>/<view>; units <n>/<m>,
//! <d> differ); ran <s>s / view <s>s; made <s>s, ready <ms> ms; read <r> listed <l> absent <a>
//! present <p>`, then `; fault <why>` when the view failed and `; why <why>` when the view's
//! run was not a pass. A shadow that cannot run says `not run: <why>`.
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

/// The most bytes of the view run's `why` its line keeps.
const WHY_MAX: usize = 200;

/// The shadow that runs now, if one does.
static RUNNING: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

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
    git.config_get(KEY)
        .ok()
        .flatten()
        .as_deref()
        .map(ids)
        .unwrap_or_default()
}

/// Whether the run of `entry` on `candidate` that just ended is shadowed: the box names it, and
/// the view can stand in for its tree. `offered`: the run was offered units to reuse.
pub(super) fn applies(
    entry: &CheckEntry,
    limits: &Limits,
    candidate: &Candidate,
    offered: bool,
) -> bool {
    cfg!(target_os = "linux")
        && limits.sandbox.kind == "bwrap"
        && limits.sandbox.view_shadow.contains(&entry.id)
        && entry.materialized(candidate.changed_paths).is_none()
        && !entry.reads_history()
        && entry.footprint != crate::policy::FootprintMode::Observed
        && !offered
        && candidate.retry == 0
        && candidate.rerun.is_empty()
}

/// Starts the shadow of the run of `entry`, the `index`th check, on `candidate`, judged
/// `judged` in `seconds`, on a thread of its own; unless one still runs, which a line says, or
/// the run gave no verdict to compare (`unavailable`), which is not shadowed. Its
/// scratch is beside `work_dir`, never in it: the real run's caller removes `work_dir` once its
/// checks end, and a name with no operation in it is one only age removes
/// (`crate::executor::sweep_check_scratch`).
pub(super) fn start(
    git: &Git,
    (policy, limits): (&Policy, &Limits),
    candidate: &Candidate,
    (index, entry): (usize, &CheckEntry),
    (work_dir, about): (&Path, &serde_json::Map<String, Value>),
    (judged, seconds): (&Judged, f64),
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
        tools: limits.sandbox.tools.clone(),
        dir: root.join(format!("view-{}-{index}", super::short(candidate.commit))),
        real: Summary::of(judged, seconds),
        head: shown,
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

/// Where a shadow's command runs: in the view, which bay itself serves around the sandbox.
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
        }
    }
}

/// One run's verdict, its units by id and verdict, its seconds, and why it is not a pass.
struct Summary {
    verdict: Verdict,
    units: BTreeSet<(String, &'static str)>,
    seconds: f64,
    why: Option<String>,
}

impl Summary {
    fn of(judged: &Judged, seconds: f64) -> Self {
        Self {
            verdict: judged.verdict,
            units: judged
                .units
                .iter()
                .map(|unit| (unit.id.clone(), word(unit.verdict)))
                .collect(),
            seconds,
            why: judged.why.clone(),
        }
    }
}

/// The view's run: its summary, the seconds bay spent making its adapter and listing, and the
/// read set the view wrote, when it wrote one.
struct Viewed {
    run: Summary,
    made_s: f64,
    read_set: Option<Value>,
}

impl Viewed {
    /// The line's text after its head, comparing the view's run with `real`.
    fn against(&self, real: &Summary) -> String {
        let same = self.run.verdict == real.verdict && self.run.units == real.units;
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
            Some(set) => {
                let count = |key: &str| set[key].as_array().map_or(0, Vec::len);
                let ready = set["ready_ms"]
                    .as_u64()
                    .map_or_else(|| "?".to_owned(), |ms| ms.to_string());
                let _ = write!(
                    line,
                    "ready {ready} ms; read {} listed {} absent {} present {}",
                    count("read"),
                    count("listed"),
                    count("absent"),
                    count("present"),
                );
                if let Some(fault) = set["fault"].as_str() {
                    let _ = write!(line, "; fault {}", one_line(fault));
                }
            }
            None => line.push_str("no read set"),
        }
        if self.run.verdict != Verdict::Pass
            && let Some(why) = &self.run.why
        {
            let _ = write!(line, "; why {}", one_line(why));
        }
        line
    }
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
const fn word(verdict: Verdict) -> &'static str {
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
    tools: Option<PathBuf>,
    /// The shadow's scratch: its adapter, listing, read set and the view's mount point.
    dir: PathBuf,
    real: Summary,
    head: String,
}

impl Shadow {
    /// Runs the check on the view, writes the line, and removes the scratch.
    fn run(self) {
        let line = match self.view_run() {
            Ok(viewed) => viewed.against(&self.real),
            Err(why) => format!("not run: {why}"),
        };
        crate::stderr_line!("{} {line}", self.head);
        let _ = super::remove_tree(&self.dir);
    }

    fn view_run(&self) -> Result<Viewed, String> {
        let git = Git::new(&self.git_dir);
        let candidate = self.candidate.candidate();
        let manifest = format!("{}:{}", candidate.commit, crate::assets::MANIFEST);
        if git
            .run_status(&["cat-file", "-e", &manifest])
            .is_ok_and(|(code, _, _)| code == 0)
        {
            return Err(format!(
                "the candidate keeps files outside Git ({})",
                crate::assets::MANIFEST
            ));
        }
        let _ = super::remove_tree(&self.dir);
        let (tree, adapter) = (self.dir.join("candidate"), self.dir.join("adapter"));
        std::fs::create_dir_all(&tree)
            .map_err(|error| format!("{} cannot be made: {error}", tree.display()))?;
        let owner = owner(&self.dir).ok_or("the scratch's owner cannot be read")?;
        let making = Instant::now();
        let (deadline, _) = super::materialize_deadline(self.entry.materialize_timeout_s.0, None);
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
        let view = View {
            program: std::env::current_exe()
                .map_err(|error| format!("bay cannot name its own program: {error}"))?,
            repo: self.git_dir.clone(),
            commit: candidate.commit.to_owned(),
            mount: tree.clone(),
            layer: self.dir.join("layer"),
            read_set: self.dir.join("read-set.json"),
            owner,
            time: commit_time(&git, candidate.commit),
        };
        let stop = || false;
        let place = Place {
            tree: &tree,
            adapter: &adapter,
            scratch: &self.dir,
            hidden: &self.hidden,
            sandbox: "bwrap",
            read: &self.read,
            cpus: self.cpus.as_deref(),
            about: &self.about,
            history: None,
            paths_tree: None,
            listing: listing.as_deref().map(|listing| (listing, true)),
            stop: &stop,
            tools: self.tools.as_deref(),
            offer: None,
            view: Some(&view),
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
        let read_set = std::fs::read_to_string(&view.read_set)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok());
        Ok(Viewed {
            run: Summary::of(&judged, seconds),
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
    use super::{Summary, View, Viewed, ids, one_line};
    use crate::evidence::Verdict;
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
    fn a_view_run_like_the_real_one_is_same_and_names_its_read_set() {
        // GIVEN a real run and a view run with one verdict and one set of units
        let real = summary(Verdict::Pass, &[("t1", "pass"), ("t2", "pass")], None);
        let viewed = Viewed {
            run: summary(Verdict::Pass, &[("t2", "pass"), ("t1", "pass")], None),
            made_s: 0.3,
            read_set: Some(serde_json::json!({
                "ready_ms": 41, "read": ["a"], "listed": ["", "b"], "absent": [], "present": ["a", "b"],
                "fault": null,
            })),
        };
        // WHEN they are compared
        let line = viewed.against(&real);
        // THEN the line says same, and counts what the view saw
        assert_eq!(
            line,
            "same (verdict pass/pass; units 2/2, 0 differ); ran 2.0s / view 2.0s; made 0.3s, ready 41 ms; read 1 listed 2 absent 0 present 2"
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
        let viewed = Viewed {
            run: summary(Verdict::Pass, &[], None),
            made_s: 0.0,
            read_set: None,
        };
        // WHEN they are compared
        // THEN the line says there is none
        assert!(viewed.against(&real).ends_with("made 0.0s, no read set"));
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
}
