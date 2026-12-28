//! Throughput: more landings per check slot, never a weaker verdict (decision
//! 2026-10-20 on a 130-agent trunk; NEW-2, NEW-10 and batching with bisection).
//!
//! One queue checks only its head, one check after another, so check slots, not merges, set a
//! trunk's ceiling (about 120 landings a day for a 12-minute check). Three levers
//! raise it. Each is off by default behind a key of `[runner]` in `.bay/config.toml`, and each
//! is a rule of evidence reuse, never a new verdict: a lever turns `[policy] evidence_reuse` on
//! unless the policy gives it another value (0.3.0, `Config::evidence_reuse`), and every one
//! needs a producer registry that signs everything, or, where evidence counts unsigned (no
//! registry, or `signing = "approvals"`), `[policy] reuse_unsigned = true` in the policy at the
//! base (G318); without them nothing here runs. What they keep:
//!
//! - **G1, what lands is exactly the checked tree on the trunk it was checked against.** The
//!   publishing push is still judged per commit by the executor and by the host hook: a commit
//!   lands on evidence for its own tree under the policy at its base, producer-signed unless
//!   the policy reuses unsigned evidence, whose results still name their trust. Two
//!   widenings are each the policy's to declare: a carried record (below) holds for a tree only
//!   where the check's policy entry says its verdict depends on nothing outside its read set,
//!   and a batch member before the last stands on its batch tip's evidence, the atomic group
//!   the merge order already allows, under a config that sets `batch`.
//! - **Unknown is never pass.** A prediction that misses, a footprint that differs, a stamp
//!   bay cannot compute, a record of a shape it cannot read: each only means the evidence does
//!   not match, and the check runs.
//! - **One publication at a time is the single commit point.** The queue, the head's lease,
//!   the progress deadline and the one atomic push are unchanged. Nothing here publishes out of
//!   queue order.
//! - **Evidence names exactly what it covers.** A pre-check's record names the predicted tree
//!   and base it ran on; a carried record names the tree it is about and the record it was
//!   carried from; a batch member's landing names the batch tip whose tree was checked.
//!
//! # Pre-checks (NEW-2 `ahead`, NEW-10 `footprint_lanes`)
//!
//! An executor that reaches a queued operation it may not run (while a queue is
//! live only the head runs) checks it now, ahead of its turn, instead of only holding its
//! place. Nothing is published, no attempt is recorded and no ownership is taken; the run's
//! records go to this executor's producer ref, and the operation's chain lists the check under
//! `prechecks` (base, base tree, tree, verdict). It runs on one of two bases:
//!
//! - **Predicted** (`[runner] ahead = N`, entries 2 to N + 1). The base is what the entries
//!   ahead predict ([`predict`]): from the trunk tip, each live entry ahead folds onto the base
//!   in queue order ([`fold`]). A checked entry's persisted candidate is used as it is; any
//!   other becomes an unsigned predicted commit of its merged tree on the base, never
//!   published. That commit stands for the entry's real candidate exactly: `merge_onto` is
//!   deterministic, and its result depends only on the two sides' trees and their merge bases.
//!   A predicted commit and the real candidate have one tree, their single parents stand for
//!   each other in the same way down to the trunk tip, and no revision descends from either; so
//!   a revision's merge bases with either are its merge bases with the trunk tip, and every
//!   later entry merges onto them to the same tree. A predicted base can therefore be built
//!   before the head's own candidate exists, and checked while the head is checked. An entry ahead
//!   that conflicts or whose work is already on the base is predicted not to land and is skipped;
//!   one that changes the policy or an adapter path stops the prediction, since what follows it is
//!   judged by another policy. When the entry becomes head and trunk is what was predicted, its
//!   real merge is the same tree on the same base tree, and exact-inputs reuse (G7) lands it with
//!   no adapter run. When the prediction misses (an entry ahead failed, conflicted or was
//!   replaced), the record is about another tree or base and is ignored: up to N entries of work
//!   are wasted, never trusted.
//! - **The tip** (`[runner] footprint_lanes = true`, an entry beyond `ahead`). An entry
//!   whose footprint is disjoint from every live entry's ahead of it is checked on the current
//!   tip. Its exact tree will not be the one it lands with, so only footprint-keyed evidence
//!   (below) carries it over.
//!
//! Capacity is the number of executors (each its own producer and check slot): an executor
//! that does not hold the head does useful work instead of idling with `QUEUED`. Two
//! executors that pre-check one entry on one base run it at most twice, and the second finds
//! the first's records through reuse before it runs anything.
//!
//! # Footprint-keyed evidence (NEW-10)
//!
//! An entry's **footprint** is the union of the `when_paths` of the checks its candidate's
//! diff requires; a required check with no `when_paths` makes it the whole tree ([`Footprint`]).
//! Two footprints are disjoint only when bay can show it from their globs' literal prefixes;
//! otherwise they overlap. G500: a footprint keeps only a list's includes, never its `!`
//! exclusions, since two lists with exclusions cannot be compared exactly this way; it is then
//! wider than the paths the list matches, and may overlap where they do not, never the
//! reverse. A footprint only schedules work: no verdict rests on it.
//!
//! A check's **read set** is what its verdict may depend on: its `paths` (the only part of the
//! tree its materialization holds) when it has them, else its `when_paths`, read in order with
//! their exclusions ([`crate::policy::globs_match`]). A check declared
//! with `footprint = true` in the policy says its verdict depends on nothing but the read set's
//! content, in the candidate's tree and in its base's. Its records then carry a stamp: digests
//! of exactly the read set's entries in both trees. When a later candidate of the same
//! operation (a rebuild after trunk moved, or the head's candidate after a pre-check) has the
//! same stamp under the same policy revision, provenance, manifest digest and fixtures, the
//! record holds for it too: this executor's producer writes a record on the new tree that
//! carries the verdict and names the record it carries ([`carry`]), and the check does not run.
//! An unrelated landing no longer stales a candidate.
//!
//! The opt-in is required: a check whose verdict depends on files outside its `when_paths` (a
//! test suite that imports a library elsewhere) would be carried onto a tree it never judged,
//! which is G1 broken. `footprint = true` is judged at the base like every policy field and
//! enters the definition digest, so a candidate can neither grant it to itself nor reuse
//! records made before it was declared. It is the "narrow only where a check provider accounts
//! for its dependencies", stated by the policy owner per check. A check keyed by
//! commit is never carried.
//!
//! # Queue order
//!
//! Publication stays one fast-forward at a time, in queue order but for two kinds of change that
//! run as a head from their own place: a repair of a red main, and a change that the checks of
//! every entry ahead do not read (G552, G703). A place that conflicts with an entry ahead always
//! waits for it. What a pass may cost the head bounds it: a head under a long check, or one main
//! moved under before, is passed only by a change that costs it no check (G791, G1292), and
//! three refused pushes end every pass, so the livelock and deadline arguments of the queue hold.
//!
//! # Batching with bisection (`[runner] batch = { min, max, max_failure_rate }`)
//!
//! The head's executor takes the head and the live entries behind it, in queue order, while
//! each folds onto the one before it ([`plan_batch`]); with footprint lanes, only while each
//! one's footprint overlaps the head's and it wakes no check slower than the head's own (one lane,
//! G904: `timeout_s` ranks a check's cost, so a head whose checks take two minutes never waits on
//! a member's half-hour check). At least `max(min, 2)` and at most `max`
//! members, none of a lane, with named inputs, a policy change, or a culprit's note. It checks
//! the predicted tip once on the trunk tip: the tree of every member merged in order, with the
//! paths the whole batch changes against trunk. A batch is skipped when the recent failure
//! rate of its lane (the last [`RATE_WINDOW`] check outcomes of released queue places whose
//! footprint overlaps the head's) is above `max_failure_rate` (default 0.3).
//!
//! On a pass every member lands in one atomic push: each member keeps its own executor-signed
//! commit with its own trailers, parented on the member before it, plus `Bay-Batch: <id> <i>/<k>`;
//! trunk moves once, from its tip to the last member; each member's landed marker, intent
//! marker and queue release move with it. Trunk never points at a member before the last, and
//! the batch lands or fails together, which is the atomic group ("a tested
//! combined tree does not prove each member"). The host hook admits a `Bay-Batch` commit only
//! as part of a whole batch in one push, under a config at its base that sets `batch`, judging
//! the tip's evidence by the policy at the batch's base over the batch's whole diff; every other
//! rule of a publication holds for each member. Each member's landing says it was checked as
//! that batch's tip (`detail.batch`), so its evidence is named as what it is.
//!
//! On a failure it bisects over prefixes on the same trunk tip ([`Bisect`]): every prefix is a
//! tree on that tip, so a prefix checked once is never run again (exact reuse). It halves the
//! batch until a prefix `p` passes (G802): that prefix lands at once, and the members past it go
//! back to the line, where the next head's batch reads the records the search left on their
//! trees. When the prefix that failed last is `p + 1`, that member is the culprit: its chain
//! notes the batch, and it runs alone when it is head, judged by its own candidate. When `p` is
//! two or more, the prefix lands as a batch; when it is one or zero, nothing lands as a batch:
//! the head runs its ordinary path, and its prefix's records are its own candidate's tree on its
//! own base, so it lands or fails on them with no new run.
//!
//! Every operation still reaches a stated outcome through its own chain: members that landed
//! derive it from trunk, the culprit and the members behind it keep their places.

use serde_json::{Value, json};

use crate::change::{Chain, IntentClaim, OpState};
use crate::evidence::{EvidenceRecord, Producer, Subject};
use crate::git::Git;
use crate::merge::{Merge, merge_onto};
use crate::policy::{CheckEntry, Policy};

/// The most entries behind the head `[runner] ahead` may pre-check: each costs a check run
/// that a missed prediction wastes.
pub const MAX_AHEAD: usize = 16;

/// The most pre-checks one operation's chain keeps, newest last.
pub const PRECHECKS_KEPT: usize = 8;

/// The message of a predicted commit: no trailer, so it is never taken for a publication.
const PREDICTED: &str = "bay: a predicted candidate, checked ahead of its turn and never published";

/// One queue entry as a prediction reads it from the change chain this repository holds.
#[derive(Clone, Debug)]
pub struct Queued {
    pub seq: u64,
    pub change: String,
    pub op_id: String,
    pub revision: String,
    /// The operation can still land: it is neither terminal nor blocked.
    pub live: bool,
    /// It may join a batch: its change is of no sandbox lane (NEW-4, it never lands), names no
    /// inputs (no record shows their versions matched), and no bisection found it a batch's
    /// first failing member (then it runs alone).
    pub batchable: bool,
    /// The trunk commit and candidate of a checked attempt the operation would publish.
    pub checked: Option<(String, String)>,
    /// The base trees its pre-checks found a product failure on: on such a base it will not
    /// land, so a prediction and a batch pass over it (seen 2026-10-26: a member
    /// whose pre-check had failed went into a batch, turned it red and cost a bisection, and
    /// every pre-check behind it ran on a base that counted it as landed).
    pub fails_on: Vec<String>,
    /// G861: what its newest screen found ([`screened`]).
    pub screen: Option<bool>,
    /// G867: the runner that runs the operation now (`Running` or `Checked`, and not waiting for
    /// a worker), as its chain here names it.
    pub holder: Option<String>,
    /// Its place is an expedite's (`crate::expedite`): it runs alone, so a batch
    /// ends before it.
    pub expedite: bool,
    /// G960: the machines whose run of its check gave no answer there (G811, G950).
    pub unable: Vec<String>,
    /// The generation of its intent that its change names.
    pub claim: Option<IntentClaim>,
}

/// One batch holds one change of each generation of an intent: two changes that name the same one
/// write the same marker, so Git refuses the whole push. A place of `line` whose generation `head`
/// or an earlier place names is passed over. Once the other merged, it ends at its own turn.
pub fn pass_over_rivals(head: &Queued, line: &mut [Queued]) {
    let mut named: Vec<IntentClaim> = head.claim.iter().cloned().collect();
    for queued in line.iter_mut().filter(|queued| queued.live) {
        let Some(claim) = &queued.claim else {
            continue;
        };
        if named.contains(claim) {
            queued.batchable = false;
        } else {
            named.push(claim.clone());
        }
    }
}

/// G960 (found 2026-11-28 while fixing G954): a place whose check `machine` could
/// not run (G811, G950) joins no batch a runner on `machine` checks. There, its unit's
/// `infra_failure` turned the whole batch `unknown`. It is passed over and runs at its own turn,
/// where a runner on another machine takes it (G954).
pub fn pass_over_unable(machine: &str, line: &mut [Queued]) {
    for queued in line {
        if queued.unable.iter().any(|unable| unable == machine) {
            queued.batchable = false;
        }
    }
}

impl Queued {
    /// Whether its pre-check found a product failure on `base_tree`.
    #[must_use]
    pub fn fails_on(&self, base_tree: &str) -> bool {
        self.fails_on.iter().any(|tree| tree == base_tree)
    }
}

impl Queued {
    /// `entry`'s operation as its change chain here holds it; `None` when the chain or the
    /// operation cannot be read.
    #[must_use]
    pub fn read(git: &Git, entry: &crate::queue::Entry) -> Option<Self> {
        let (_, record) = Chain::new(git).read(&entry.change).ok()?;
        let op = record
            .operations
            .iter()
            .find(|op| op.op_id == entry.op_id)?;
        let checked = op
            .attempts
            .last()
            .filter(|_| op.state == OpState::Checked)
            .map(|attempt| (attempt.base.clone(), attempt.commit.clone()));
        Some(Self {
            seq: entry.seq,
            change: entry.change.clone(),
            op_id: op.op_id.clone(),
            revision: op.revision.clone(),
            live: record.waits(op),
            batchable: record.lane.is_none()
                && crate::inputs::names(&record.declared_inputs).is_empty()
                && op.batch_culprit.is_none(),
            checked,
            fails_on: op
                .prechecks
                .iter()
                .filter(|precheck| precheck.verdict == PRODUCT_FAILURE)
                .map(|precheck| precheck.base_tree.clone())
                .collect(),
            screen: screened(&op.prechecks),
            holder: op.owner.clone().filter(|_| {
                matches!(op.state, OpState::Running | OpState::Checked) && op.unavailable.is_none()
            }),
            expedite: entry.expedite,
            unable: op.unable.clone(),
            claim: record.claim.clone(),
        })
    }
}

/// The queue `entries` as this clone reads them, in line order: the ones whose operation reads
/// here, and the ones whose change chain or operation does not (G581).
///
/// An entry that does not read is passed over, as a member that conflicts is, never the end of
/// the line. Until 0.6.7 the first one ended the line read: measured on two runners over the 24
/// hours to 2026-10-30, 9 of 89 batch decisions ended at one (after 20, 20, 11 and 10 members),
/// and the journal did not name it.
#[must_use]
pub fn read_line<'a>(
    git: &Git,
    entries: impl IntoIterator<Item = &'a crate::queue::Entry>,
) -> (Vec<Queued>, Vec<&'a crate::queue::Entry>) {
    let mut read = Vec::new();
    let mut unread = Vec::new();
    for entry in entries {
        match Queued::read(git, entry) {
            Some(queued) => read.push(queued),
            None => unread.push(entry),
        }
    }
    (read, unread)
}

/// A pre-check verdict that names a failure of the change itself, never of a check's machinery.
pub const PRODUCT_FAILURE: &str = "product_failure";

/// G861: the verdict of a screen a runner runs now. Another runner reads it and leaves the
/// operation to that one.
pub const SCREENING: &str = "screening";

/// G861: what the newest screen of `prechecks` found: `Some(true)` the operation passed alone on
/// a trunk tip, `Some(false)` it failed there on its own (a product failure), `None` when it
/// has no screen, or one that runs now or judged nothing.
#[must_use]
pub fn screened(prechecks: &[crate::change::Precheck]) -> Option<bool> {
    let newest = prechecks.iter().rev().find(|precheck| precheck.screen)?;
    match newest.verdict.as_str() {
        "pass" => Some(true),
        PRODUCT_FAILURE => Some(false),
        _ => None,
    }
}

/// What one queue entry does to a predicted base.
pub enum Fold {
    /// It merges onto the base: the predicted candidate (an unsigned commit of the merged
    /// tree on the base, never published), its tree, and the paths it changes against the base.
    Applied {
        commit: String,
        tree: String,
        changed: Vec<String>,
    },
    /// It will not land on this base: it conflicts (`conflict`), or its work is already there
    /// (`no_effect`).
    Skipped(&'static str),
    /// It changes the policy or an adapter path, so what follows it is judged by another
    /// policy: nothing is predicted past it.
    Stop,
}

/// Folds `revision` onto the predicted base `base` under `policy`, the policy at the trunk tip
/// the prediction starts from.
///
/// # Errors
///
/// A git fault.
pub fn fold(git: &Git, policy: &Policy, base: &str, revision: &str) -> Result<Fold, String> {
    let tree = match merge_onto(git, base, revision).map_err(|error| error.message())? {
        Merge::Clean(tree) => tree,
        Merge::Conflict(..) => return Ok(Fold::Skipped("conflict")),
    };
    if tree == tree_of(git, base)? {
        return Ok(Fold::Skipped("no_effect"));
    }
    let changed = crate::check::changed_paths(git, base, &tree)?;
    if policy.touches_policy(&changed) {
        return Ok(Fold::Stop);
    }
    let commit = predicted_commit(git, &tree, base)?;
    Ok(Fold::Applied {
        commit,
        tree,
        changed,
    })
}

/// The base the live entries `ahead` (head first) predict for the entry behind them, from
/// `trunk` under its `policy`; `None` when an entry ahead changes the policy.
///
/// # Errors
///
/// A git fault.
pub fn predict(
    git: &Git,
    policy: &Policy,
    trunk: &str,
    ahead: &[Queued],
) -> Result<Option<String>, String> {
    let mut base = trunk.to_owned();
    for queued in ahead.iter().filter(|queued| queued.live) {
        // A checked entry's persisted candidate on this very base is what it publishes.
        if let Some((on, commit)) = &queued.checked
            && *on == base
        {
            if policy.touches_policy(&crate::check::changed_paths(git, &base, commit)?) {
                return Ok(None);
            }
            base.clone_from(commit);
            continue;
        }
        if queued.fails_on(&tree_of(git, &base)?) {
            continue;
        }
        match fold(git, policy, &base, &queued.revision)? {
            Fold::Applied { commit, .. } => base = commit,
            Fold::Skipped(_) => {}
            Fold::Stop => return Ok(None),
        }
    }
    Ok(Some(base))
}

/// An unsigned commit of `tree` on `parent` that stands for a candidate not yet built: it
/// carries no trailer, so it is never a publication, and bay never pushes it.
///
/// # Errors
///
/// A git fault.
pub fn predicted_commit(git: &Git, tree: &str, parent: &str) -> Result<String, String> {
    git.run_with(
        &[
            "commit-tree",
            tree,
            "-p",
            parent,
            "--no-gpg-sign",
            "-m",
            PREDICTED,
        ],
        crate::change::RECORD_IDENTITY,
        None,
    )
    .map_err(|error| error.message())
}

/// The tree of `commit`.
///
/// # Errors
///
/// A git fault.
pub fn tree_of(git: &Git, commit: &str) -> Result<String, String> {
    git.run(&["rev-parse", &format!("{commit}^{{tree}}")])
        .map_err(|error| error.message())
}

/// The key under which a record of a check with `footprint = true` holds its stamp: the read
/// set, and the digests of its entries in the candidate's tree and in its base's. A carried
/// record adds `from`, the record it carries.
pub const FOOTPRINT: &str = "footprint";

/// A candidate's footprint (NEW-10): the union of the `when_paths` includes of the checks its
/// diff requires, or the whole tree when one of them has no `when_paths`. It only schedules
/// work: no verdict rests on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Footprint {
    Whole,
    Globs(Vec<String>),
}

impl Footprint {
    /// The footprint of a candidate whose diff against its base changes `changed`, under
    /// `policy`.
    #[must_use]
    pub fn of(policy: &Policy, changed: &[String]) -> Self {
        let (required, _) = policy.required(changed);
        let mut globs = Vec::new();
        for entry in &required {
            let id = crate::evidence::CheckId::new(&entry.id, &entry.environment);
            match policy
                .check(&id)
                .and_then(|check| check.when_paths.as_ref())
            {
                // G500: the includes only. An exclusion narrows the list, and two lists with
                // exclusions are not compared exactly: without them the footprint is wider, so
                // it may overlap where the lists do not, never the reverse.
                Some(paths) => {
                    globs.extend(paths.iter().filter(|glob| !glob.starts_with('!')).cloned());
                }
                None => return Self::Whole,
            }
        }
        globs.sort_unstable();
        globs.dedup();
        Self::Globs(globs)
    }

    /// Whether the two may share a path. They are disjoint only when bay can show it: a
    /// footprint that requires no check shares nothing, and two globs are apart when neither's
    /// literal prefix (the part before its first wildcard) starts the other's.
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        let empty = |footprint: &Self| matches!(footprint, Self::Globs(globs) if globs.is_empty());
        if empty(self) || empty(other) {
            return false;
        }
        match (self, other) {
            (Self::Globs(ours), Self::Globs(theirs)) => ours
                .iter()
                .any(|glob| theirs.iter().any(|other| globs_overlap(glob, other))),
            _ => true,
        }
    }
}

/// Whether `a` and `b` may match one path: every path a glob matches starts with its literal
/// prefix, so two globs whose prefixes do not start one another match none in common.
fn globs_overlap(a: &str, b: &str) -> bool {
    let (a, b) = (literal_prefix(a), literal_prefix(b));
    a.starts_with(b) || b.starts_with(a)
}

/// The part of `glob` before its first wildcard.
fn literal_prefix(glob: &str) -> &str {
    glob.find(['*', '?', '[']).map_or(glob, |at| &glob[..at])
}

/// G500: whether a check whose read set is the ordered list `list` (its `paths`, else its
/// `when_paths`) may read `path`, folded in order as [`crate::policy::globs_match`] folds it:
/// an include by its literal prefix, which meets every path it matches and more, and a `!`
/// exclusion exactly, which clears only the paths it matches. So it is true wherever
/// `globs_match` is, and `["**", "!docs/**"]` reads no path under `docs/`.
#[must_use]
pub fn list_reads(list: &[String], path: &str) -> bool {
    list.iter()
        .fold(false, |matched, glob| match glob.strip_prefix('!') {
            Some(excluded) => matched && !crate::policy::glob_matches(excluded, path),
            None => matched || globs_overlap(glob, path),
        })
}

/// G907 (a fleet measurement, 2026-11-25: on a repository whose whole-tree check lists `**`, no
/// change ever passed a head in its check, since a glob's literal prefix meets every path): what
/// a change does to a tree as an observed footprint reads it: the paths it changes, and the
/// directories whose entry names it changes. A path it adds names its directory, and each
/// directory above that the tree it lands on lacks; a path it deletes names its directory, and
/// each directory above that the change leaves empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Own {
    pub paths: Vec<String>,
    pub listings: std::collections::BTreeSet<String>,
}

impl Own {
    /// What `revision` changes from `base`, landed on `onto`.
    ///
    /// # Errors
    ///
    /// A git fault.
    pub fn of(git: &Git, (base, revision): (&str, &str), onto: &str) -> Result<Self, String> {
        let out = git
            .run(&[
                "diff-tree",
                "-r",
                "-z",
                "--name-status",
                "--no-renames",
                base,
                revision,
            ])
            .map_err(|error| error.message())?;
        let mut fields = out.split('\0').filter(|field| !field.is_empty());
        let (mut paths, mut added, mut deleted) = (Vec::new(), Vec::new(), Vec::new());
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            match status {
                "A" => added.push(path),
                "D" => deleted.push(path),
                _ => {}
            }
            paths.push(path.to_owned());
        }
        paths.sort_unstable();
        let mut listings = listings_changed(git, onto, &added)?;
        listings.extend(listings_changed(git, revision, &deleted)?);
        Ok(Self { paths, listings })
    }

    /// Adds what `other` changes to this.
    pub fn absorb(&mut self, other: Self) {
        self.paths.extend(other.paths);
        self.listings.extend(other.listings);
    }
}

/// The directories whose entry names change when each of `paths` comes or goes: its directory,
/// and each one above it that `tree` lacks, up to the root (`""`). One `cat-file` reads them all.
fn listings_changed(
    git: &Git,
    tree: &str,
    paths: &[&str],
) -> Result<std::collections::BTreeSet<String>, String> {
    let parent = |path: &str| path.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned();
    let mut asked = std::collections::BTreeSet::new();
    for path in paths {
        let mut dir = parent(path);
        while !dir.is_empty() && asked.insert(dir.clone()) {
            dir = parent(&dir);
        }
    }
    // A name git cannot take on one line of input is read as absent: its parent is named too.
    asked.retain(|dir| !dir.contains('\n'));
    let mut present = std::collections::HashSet::new();
    if !asked.is_empty() {
        let input = asked.iter().fold(String::new(), |mut input, dir| {
            input.push_str(tree);
            input.push(':');
            input.push_str(dir);
            input.push('\n');
            input
        });
        let out = git
            .run_with(&["cat-file", "--batch-check"], &[], Some(input.as_bytes()))
            .map_err(|error| error.message())?;
        for (dir, line) in asked.iter().zip(out.lines()) {
            if line.split(' ').nth(1) == Some("tree") {
                present.insert(dir.as_str());
            }
        }
    }
    let mut changed = std::collections::BTreeSet::new();
    for path in paths {
        let mut dir = parent(path);
        loop {
            changed.insert(dir.clone());
            if dir.is_empty() || present.contains(dir.as_str()) {
                break;
            }
            dir = parent(&dir);
        }
    }
    Ok(changed)
}

/// G907: the files a check read and the directories it listed, in the observed footprints of
/// its records near main ([`observed_near`]).
#[derive(Debug, Default)]
pub struct Observed {
    pub read: std::collections::HashSet<String>,
    pub listed: std::collections::HashSet<String>,
}

/// G907: what the pre-merge checks of the changes ahead read, as bay predicts it: paths, read by
/// their literal prefixes as [`Footprint::overlaps`] reads them; the ordered `paths` or
/// `when_paths` lists of checks, each read as [`list_reads`] reads it; and observed footprints,
/// read exactly as a carried record is ([`same_observed`]).
#[derive(Debug, Default)]
pub struct Reads {
    pub globs: Vec<String>,
    pub lists: Vec<Vec<String>>,
    pub observed: Vec<std::sync::Arc<Observed>>,
}

impl Reads {
    /// Whether a check of these reads what `own` changes.
    #[must_use]
    pub fn meets(&self, own: &Own) -> bool {
        own.paths.iter().any(|path| {
            self.globs.iter().any(|glob| globs_overlap(glob, path))
                || self.lists.iter().any(|list| list_reads(list, path))
                || self.observed.iter().any(|seen| seen.read.contains(path))
        }) || own
            .listings
            .iter()
            .any(|dir| self.observed.iter().any(|seen| seen.listed.contains(dir)))
    }
}

/// How many first-parent commits of main [`observed_near`] reads the records of.
const NEAR_COMMITS: usize = 8;
/// How many of the newest records there [`observed_near`] unites.
const NEAR_RECORDS: usize = 3;
/// How long one process reuses what [`observed_near`] read for one main and check.
const NEAR_FOR: std::time::Duration = std::time::Duration::from_secs(60);

type NearCache = std::collections::HashMap<
    (String, String, String),
    (std::time::Instant, Option<std::sync::Arc<Observed>>),
>;
static NEAR: std::sync::LazyLock<std::sync::Mutex<NearCache>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// G907: what check `id` read and listed on main near `trunk`: the union of the observed
/// footprints of its newest [`NEAR_RECORDS`] records on the trees of the first [`NEAR_COMMITS`]
/// first-parent commits from `trunk`, where a landing's records and a runner's warm records
/// sit. `None` when there is none, or the records cannot be read: the check's declared globs
/// stand in then. A prediction of cost only, like every pass ([`Own`]).
#[must_use]
pub fn observed_near(
    git: &Git,
    trunk: &str,
    id: &crate::evidence::CheckId,
) -> Option<std::sync::Arc<Observed>> {
    let key = (trunk.to_owned(), id.id.clone(), id.environment.clone());
    let mut cache = NEAR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, seen)) = cache.get(&key)
        && at.elapsed() < NEAR_FOR
    {
        return seen.clone();
    }
    let seen = read_near(git, trunk, id).map(std::sync::Arc::new);
    if cache.len() >= 64 {
        cache.clear();
    }
    cache.insert(key, (std::time::Instant::now(), seen.clone()));
    seen
}

fn read_near(git: &Git, trunk: &str, id: &crate::evidence::CheckId) -> Option<Observed> {
    let count = NEAR_COMMITS.to_string();
    let trees = git
        .run(&["log", "--first-parent", "-n", &count, "--format=%T", trunk])
        .ok()?;
    let trees: Vec<&str> = trees.lines().collect();
    let mut records: Vec<EvidenceRecord> = crate::evidence::records_for_many(git, &trees)
        .ok()?
        .into_iter()
        .flatten()
        .filter(|record| record.kind == crate::evidence::KIND_CHECK && record.check == *id)
        .filter(|record| observed_paths(record).is_some())
        .collect();
    records.sort_by(|a, b| b.at.cmp(&a.at));
    let mut seen = Observed::default();
    for record in records.iter().take(NEAR_RECORDS) {
        let (read, listed) = observed_paths(record)?;
        seen.read.extend(read);
        seen.listed.extend(listed);
    }
    (!records.is_empty()).then_some(seen)
}

/// The files read and directories listed in `record`'s observed footprint; `None` when it has none.
fn observed_paths(record: &EvidenceRecord) -> Option<(Vec<String>, Vec<String>)> {
    let held = record
        .unknown
        .get(FOOTPRINT)
        .filter(|held| held["observed"] == true)?;
    let paths = |field: &str| -> Vec<String> {
        held[field]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row.get(0).and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    Some((paths("read"), paths("listed")))
}

/// G904: the `timeout_s` of the slowest check a diff that changes `changed` requires under
/// `policy`; 0 when it requires none. A lane ranks its members' cost by it: the policy's bound on a
/// check is the one cost bay knows before the check runs.
#[must_use]
pub fn slowest(policy: &Policy, changed: &[String]) -> u64 {
    let (required, _) = policy.required(changed);
    required
        .iter()
        .filter_map(|entry| {
            let id = crate::evidence::CheckId::new(&entry.id, &entry.environment);
            policy.check(&id).map(|check| check.timeout_s)
        })
        .max()
        .unwrap_or(0)
}

/// G905: how many of `members`, a batch planned on a trunk whose tree is `trunk_tree`, a check
/// ahead of its turn already passed there: the longest prefix whose tip tree one of the head's
/// `prechecks` passed on that base tree (a batch the head led, or the head alone screened).
/// `None` when none did.
#[must_use]
pub fn checked_prefix(
    prechecks: &[crate::change::Precheck],
    trunk_tree: &str,
    members: &[Member],
) -> Option<usize> {
    (1..=members.len()).rev().find(|&size| {
        prechecks.iter().any(|precheck| {
            precheck.verdict == "pass"
                && precheck.base_tree == trunk_tree
                && precheck.tree == members[size - 1].tree
        })
    })
}

/// Whether `revision`'s footprint on `trunk` is disjoint from that of every live entry
/// `ahead` of it on `trunk`, each merged onto it alone, under the trunk's `policy`. A revision
/// that does not merge onto trunk has no footprint there and is disjoint from none.
///
/// # Errors
///
/// A git fault.
pub fn disjoint(
    git: &Git,
    policy: &Policy,
    trunk: &str,
    revision: &str,
    ahead: &[Queued],
) -> Result<bool, String> {
    let Some(ours) = footprint_on(git, policy, trunk, revision)? else {
        return Ok(false);
    };
    for queued in ahead.iter().filter(|queued| queued.live) {
        if let Some(theirs) = footprint_on(git, policy, trunk, &queued.revision)?
            && ours.overlaps(&theirs)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The footprint of `revision` merged onto `trunk`; `None` when it conflicts there.
fn footprint_on(
    git: &Git,
    policy: &Policy,
    trunk: &str,
    revision: &str,
) -> Result<Option<Footprint>, String> {
    match merge_onto(git, trunk, revision).map_err(|error| error.message())? {
        Merge::Clean(tree) => Ok(Some(Footprint::of(
            policy,
            &crate::check::changed_paths(git, trunk, &tree)?,
        ))),
        Merge::Conflict(..) => Ok(None),
    }
}

/// The stamp of check `entry`'s read set for a candidate `tree` on `base_tree`, or `None`
/// when the check declares no footprint or a digest cannot be made: then its record carries
/// no stamp, and nothing is ever carried from it.
#[must_use]
pub fn stamp(git: &Git, entry: &CheckEntry, tree: &str, base_tree: &str) -> Option<Value> {
    let read = entry.read_set()?;
    let ours = read_digest(git, tree, read).ok()?;
    let base = read_digest(git, base_tree, read).ok()?;
    Some(json!({"paths": read, "tree": ours, "base_tree": base}))
}

/// The digest of the entries of `tree` that `read` covers (`when_paths` globs read in order
/// with their exclusions, or `paths` files and directories): each one's mode, type, object id
/// and path, in Git's order, so two trees with one digest hold the same bytes under the same
/// names there.
///
/// # Errors
///
/// A git fault.
pub fn read_digest(git: &Git, tree: &str, read: &[String]) -> Result<String, String> {
    let listed = git
        .run(&["ls-tree", "-r", "-z", "--full-tree", tree])
        .map_err(|error| error.message())?;
    let entries: Vec<&str> = listed
        .split('\0')
        .filter(|line| {
            line.split_once('\t')
                .is_some_and(|(_, path)| crate::policy::globs_match(read, path))
        })
        .collect();
    crate::canonical::digest(&json!(entries))
}

/// The observed footprint of a check that read the files `read` and listed the
/// directories `listed` (paths relative to the tree, `""` for its root, [`crate::check::observe`]):
/// each read file and listed directory by its path, and the digest of both, each file with its
/// mode and blob id and each directory with the hash of its sorted entries' modes and names, of the entries beside and above each read
/// file (G1207), and of every symbolic link (G1364), in `tree` and in `base_tree`. A record stamped with it holds
/// for a later candidate whose tree, and base, have the same bytes and entries there
/// ([`same_observed`]).
///
/// # Errors
///
/// A git fault.
pub fn observed_stamp(
    git: &Git,
    (tree, base_tree): (&str, &str),
    read: &[String],
    listed: &[String],
) -> Result<Value, String> {
    let ours = observed_digest(git, tree, read, listed)?;
    let base = observed_digest(git, base_tree, read, listed)?;
    // G1377 (a measurement, 2026-12-28: a check that reads 9,700 files stored 1.2 MB a run, 340 KB
    // of it on disk, three quarters of that ids): a path alone, for the digest holds what the ids
    // say and the record's tree still names them. A row stays an array, whose first entry an
    // earlier bay reads.
    let paths = |rows: Vec<(String, String)>| -> Vec<[String; 1]> {
        rows.into_iter().map(|(path, _)| [path]).collect()
    };
    Ok(json!({
        "observed": true,
        "read": paths(ours.read),
        "listed": paths(ours.listed),
        "tree": ours.digest,
        "base_tree": base.digest,
    }))
}

/// The mode Git gives a symbolic link.
const SYMLINK: &str = "120000";

/// What a tree holds at an observed footprint's paths.
struct Seen {
    read: Vec<(String, String)>,
    listed: Vec<(String, String)>,
    digest: String,
}

fn observed_digest(
    git: &Git,
    tree: &str,
    read: &[String],
    listed: &[String],
) -> Result<Seen, String> {
    // G1207: a lookup that finds nothing moves no access time, so a file added where the check
    // looked (a search path, a module that would shadow another) shows only as a new name beside
    // a read file or above one. The names of each read file's directory, and of every directory
    // above it to the root, enter the digest.
    let mut above = std::collections::BTreeSet::new();
    for path in read {
        let mut dir = path.as_str();
        while let Some((up, _)) = dir.rsplit_once('/') {
            above.insert(up.to_owned());
            dir = up;
        }
        above.insert(String::new());
    }
    let all = git
        .run(&["ls-tree", "-r", "-t", "-z", "--full-tree", tree])
        .map_err(|error| error.message())?;
    // path -> mode and object id, for every blob and tree; and dir -> its entries' modes and
    // names. G1364: a mode is part of what a check meets (a script that lost its executable bit
    // does not run). A read through a symbolic link moves the access time of its target alone, so
    // no read shows which link led there: every link of the tree enters the digest.
    let mut links: Vec<(String, String)> = Vec::new();
    let mut objects = std::collections::BTreeMap::new();
    let mut entries: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for line in all.split('\0').filter(|line| !line.is_empty()) {
        let Some((meta, path)) = line.split_once('\t') else {
            continue;
        };
        let mut meta = meta.split_whitespace();
        let mode = meta.next().unwrap_or_default();
        let id = meta.nth(1).unwrap_or_default();
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        entries
            .entry(dir.to_owned())
            .or_default()
            .push(format!("{mode} {name}"));
        if mode == SYMLINK {
            links.push((path.to_owned(), id.to_owned()));
        }
        objects.insert(path.to_owned(), format!("{mode} {id}"));
    }
    let read: Vec<(String, String)> = read
        .iter()
        .map(|path| (path.clone(), objects.get(path).cloned().unwrap_or_default()))
        .collect();
    let names = |dir: &String| {
        let mut names = entries.get(dir).cloned().unwrap_or_default();
        names.sort();
        let hash = crate::canonical::digest(&json!(names)).unwrap_or_default();
        (dir.clone(), hash)
    };
    let listed: Vec<(String, String)> = listed.iter().map(names).collect();
    let above: Vec<(String, String)> = above.iter().map(names).collect();
    let digest = crate::canonical::digest(
        &json!({"read": read, "listed": listed, "above": above, "links": links}),
    )?;
    Ok(Seen {
        read,
        listed,
        digest,
    })
}

/// Whether `record`, stamped with an observed footprint, holds for `tree` and `base_tree`: its
/// read files and listed directories are the same there as in the tree it ran on.
///
/// # Errors
///
/// A git fault.
pub fn same_observed(
    git: &Git,
    record: &EvidenceRecord,
    (tree, base_tree): (&str, &str),
) -> Result<bool, String> {
    let Some(held) = record.unknown.get(FOOTPRINT) else {
        return Ok(false);
    };
    let Some((read, listed)) = observed_paths(record) else {
        return Ok(false);
    };
    let ours = observed_digest(git, tree, &read, &listed)?;
    let base = observed_digest(git, base_tree, &read, &listed)?;
    Ok(held["tree"] == json!(ours.digest) && held["base_tree"] == json!(base.digest))
}

/// `record`'s observed footprint as it is in `tree` and `base_tree`: the same paths, read
/// there.
///
/// # Errors
///
/// A git fault, or a record with no observed footprint.
pub fn restamp(git: &Git, record: &EvidenceRecord, trees: (&str, &str)) -> Result<Value, String> {
    let (read, listed) = observed_paths(record).ok_or("the record has no observed footprint")?;
    observed_stamp(git, trees, &read, &listed)
}

/// Whether `record` holds exactly `stamp`: the same read set, and the same digests of it in
/// its tree and its base's.
#[must_use]
pub fn same_stamp(record: &EvidenceRecord, stamp: &Value) -> bool {
    record.unknown.get(FOOTPRINT).is_some_and(|held| {
        held["paths"] == stamp["paths"]
            && held["tree"] == stamp["tree"]
            && held["base_tree"] == stamp["base_tree"]
    })
}

/// What a carried record is about: the candidate's tree and commit and its base's tree.
pub struct Onto<'a> {
    pub tree: &'a str,
    pub commit: &'a str,
    pub base_tree: &'a str,
}

/// The record `producer` writes under `id` on `onto`, in place of a run of `record`'s check:
/// `record`'s verdict, units and definition, a subject of its own, this producer, this time, no
/// run time, and `stamp` with `from`, the record it carries. Unsigned: the caller signs it.
#[must_use]
pub fn carry(
    record: &EvidenceRecord,
    producer: &str,
    id: String,
    onto: &Onto,
    stamp: &Value,
) -> EvidenceRecord {
    let mut carried = record.clone();
    carried.id = id;
    carried.subject = Subject {
        tree: onto.tree.to_owned(),
        commit: onto.commit.to_owned(),
        base_tree: onto.base_tree.to_owned(),
        unknown: serde_json::Map::new(),
    };
    carried.producer = Producer {
        name: producer.to_owned(),
        version: crate::version::BAY.to_owned(),
        unknown: serde_json::Map::new(),
    };
    carried.at = crate::clock::now_rfc3339();
    carried.seconds = Some(0.0);
    carried.cpu_s = Some(0.0);
    carried.unknown.remove(crate::evidence::REMOTE_CPU);
    carried.signature = None;
    let mut held = stamp.clone();
    held["from"] = json!({
        "id": record.id,
        "tree": record.subject.tree,
        "base_tree": record.subject.base_tree,
    });
    carried.unknown.insert(FOOTPRINT.to_owned(), held);
    carried
}

/// S5: whether `record` was carried onto its candidate ([`carry`]) rather than run there: its
/// footprint names the record it came `from`.
#[must_use]
pub fn carried(record: &EvidenceRecord) -> bool {
    record
        .unknown
        .get(FOOTPRINT)
        .is_some_and(|stamp| stamp.get("from").is_some())
}

/// G292: a candidate of one change as its chain names it: its commit and tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Earlier {
    pub commit: String,
    pub tree: String,
}

/// G292: every candidate the operations of `record` built, oldest first: what an approval of
/// the change may have answered.
#[must_use]
pub fn candidates_of(record: &crate::change::ChangeRecord) -> Vec<Earlier> {
    record
        .operations
        .iter()
        .flat_map(|op| op.attempts.iter())
        .map(|attempt| Earlier {
            commit: attempt.commit.clone(),
            tree: attempt.tree.clone(),
        })
        .collect()
}

/// G292: the candidates of the change whose `Change-Id` trailer `commit` carries, as the change
/// chain this repository holds names them; none for a commit of no one change, or of a change
/// whose chain this repository does not hold.
#[must_use]
pub fn change_candidates(git: &Git, commit: &str) -> Vec<Earlier> {
    let Ok(change) = git.run(&[
        "log",
        "-1",
        "--format=%(trailers:key=Change-Id,valueonly,separator=%x2c)",
        commit,
    ]) else {
        return Vec::new();
    };
    let change = change.trim();
    if change.is_empty() || change.contains(',') {
        return Vec::new();
    }
    Chain::new(git)
        .read(change)
        .map(|(_, record)| candidates_of(&record))
        .unwrap_or_default()
}

/// G292: what the approval checks of one candidate take from the approvals of its change's
/// earlier candidates ([`carried_approvals`]).
#[derive(Debug, Default)]
pub struct CarriedApprovals {
    /// The approver-signed passes of earlier candidates that answer here: each the record as
    /// its approver signed it, about the candidate it named. Nothing new is written for them.
    pub records: Vec<EvidenceRecord>,
    /// Each earlier pass set aside because the files it covers changed since:
    /// `{"check", "environment", "record", "commit", "paths"}`, `paths` the gated paths whose
    /// content differs in the candidate's tree or in its base's.
    pub set_aside: Vec<Value>,
    /// G638: the approver-signed waivers of earlier candidates that answer here
    /// ([`carried_waivers`]), each about the candidate it named. Never in `records`: a waiver
    /// answers only [`crate::policy::Policy::waiver`], and never as a pass.
    pub waivers: Vec<EvidenceRecord>,
}

impl CarriedApprovals {
    /// What a result names of each carried record: `{"check", "environment", "carried_from",
    /// "commit", "approver"}`, `carried_from` the record that answers.
    #[must_use]
    pub fn named(&self) -> Vec<Value> {
        self.records
            .iter()
            .map(|record| {
                json!({
                    "check": record.check.id,
                    "environment": record.check.environment,
                    "carried_from": record.id,
                    "commit": record.subject.commit,
                    "approver": record.producer.name,
                })
            })
            .collect()
    }

    /// The set-aside rows of approval check `check` on `environment`.
    #[must_use]
    pub fn set_aside_of(&self, check: &str, environment: &str) -> Vec<Value> {
        self.set_aside
            .iter()
            .filter(|row| row["check"] == check && row["environment"] == environment)
            .cloned()
            .collect()
    }
}

/// G292: an approval holds while the files it covers are unchanged. For each approval check of
/// `policy` that carries ([`CheckEntry::carries`]) and that the candidate's own counted records
/// (`own`) leave unanswered, the counted passes of that check, under the same manifest, on an
/// earlier candidate of the same change (`earlier`, as its chain names them), whose stamp is
/// this candidate's: the check's `when_paths` content, byte for byte, in the candidate's `tree`
/// and in its `base_tree` ([`stamp`], [`same_stamp`]). That is the footprint rule of NEW-10,
/// applied to a person's yes without any `[runner]` setting. For a `logic_only` check (S9) a
/// stamp that differs over the same read set still carries when each covered file changed only
/// in comments no tool reads since the record, in the tree and in the base's ([`same_logic_since`]).
///
/// A rejection never carries forward, and it outweighs every pass: a rejection of an earlier
/// candidate with the same stamp (or with none, which bay cannot compare) carries nothing for
/// the check, and a rejection of this candidate is its own answer. An earlier pass with a
/// stamp that differs is set aside, with the gated paths that changed; one with no stamp
/// carries nothing. Every reader takes this from here, landing, `bay status`, a target's
/// promotion rule and the host hook, so an approval counts the same everywhere (G288).
///
/// # Errors
///
/// A git fault, an unreadable note, or a class file that cannot be written.
pub fn carried_approvals(
    git: &Git,
    policy: &Policy,
    registry: Option<&crate::registry::Registry>,
    (tree, base_tree): (&str, &str),
    own: &[EvidenceRecord],
    earlier: &[Earlier],
) -> Result<CarriedApprovals, String> {
    use crate::evidence::{CheckId, Combined, KIND_APPROVAL, Key, Verdict};
    let mut out = CarriedApprovals::default();
    let listed = policy.answering(own.to_vec());
    let open: Vec<&CheckEntry> = policy
        .checks
        .iter()
        .filter(|entry| entry.carries())
        .filter(|entry| {
            let id = CheckId::new(&entry.id, &entry.environment);
            crate::evidence::combine(&listed, &id, &policy.manifest_digest, Key::Tree)
                == Combined::Unknown
        })
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let earlier: Vec<&Earlier> = earlier
        .iter()
        .filter(|candidate| candidate.tree != tree && seen.insert(candidate.commit.as_str()))
        .collect();
    if open.is_empty() || earlier.is_empty() {
        return Ok(out);
    }
    // Each earlier candidate's counted approvals about it, under this manifest, read once.
    let mut approvals: Vec<EvidenceRecord> = Vec::new();
    for candidate in earlier {
        let records = policy.answering(crate::evidence::counted(
            git,
            crate::evidence::records_for(git, &candidate.tree)?,
            registry,
        )?);
        approvals.extend(records.into_iter().filter(|record| {
            record.kind == KIND_APPROVAL
                && record.subject.commit == candidate.commit
                && record.manifest_digest == policy.manifest_digest
        }));
    }
    for entry in open {
        let id = CheckId::new(&entry.id, &entry.environment);
        let Some(stamp) = stamp(git, entry, tree, base_tree) else {
            continue;
        };
        let mut passes = Vec::new();
        let mut rejected = false;
        for record in approvals.iter().filter(|record| record.check == id) {
            let held = record.unknown.get(FOOTPRINT);
            let same = same_stamp(record, &stamp)
                || (entry.is_logic_only()
                    && held.is_some_and(|held| held["paths"] == stamp["paths"])
                    && same_logic_since(git, entry, record, tree, base_tree));
            match record.verdict {
                Verdict::ProductFailure if same || held.is_none() => rejected = true,
                Verdict::Pass if same => passes.push(record.clone()),
                Verdict::Pass if held.is_some() => out.set_aside.push(json!({
                    "check": entry.id,
                    "environment": entry.environment,
                    "record": record.id,
                    "commit": record.subject.commit,
                    "paths": gated_changes(git, entry, record, tree, base_tree),
                })),
                _ => {}
            }
        }
        if !rejected {
            out.records.extend(passes);
        }
    }
    Ok(out)
}

/// G638 (seen 2026-11-03: a policy repair waited for its approver's waiver of a
/// check that gave no clear answer, while main moved on; each new main rebuilt it into a
/// candidate the waiver did not name, so no waiver could ever land it): a waiver carries onto
/// a candidate the change rebuilt on a newer main when it would show the approver nothing new.
/// For each waivable check of `policy` that `own`, the counted records on the candidate's
/// `tree`, neither pass nor waive for `commit` (judged against a base whose tree is
/// `base_tree`): the counted waiver of that check about an
/// earlier candidate of the same change (`earlier`, on another tree) whose patch against its
/// parent is this one's (`git patch-id --stable`), under the same manifest, when the check's
/// records about this candidate show the same outcome as its records about the waived one
/// ([`outcome`]). So the check runs here first: one with no record here carries nothing, nor
/// one that fails in a way the approver did not see. On one tree N-9 still holds: there the
/// waived candidate itself lands, and a waiver of another candidate answers nothing.
///
/// # Errors
///
/// A git fault, an unreadable note, or a class file that cannot be written.
pub fn carried_waivers(
    git: &Git,
    policy: &Policy,
    registry: Option<&crate::registry::Registry>,
    (commit, tree, base_tree): (&str, &str, &str),
    own: &[EvidenceRecord],
    earlier: &[Earlier],
) -> Result<Vec<EvidenceRecord>, String> {
    use crate::evidence::{CheckId, Combined};
    let listed = policy.answering(own.to_vec());
    let digest = &policy.manifest_digest;
    let open: Vec<CheckId> = policy
        .checks
        .iter()
        .filter(|entry| entry.waivable && !entry.is_approval())
        .map(|entry| CheckId::new(&entry.id, &entry.environment))
        .filter(|id| {
            let key = policy.key(id, (commit, Some(base_tree)));
            crate::evidence::combine(&listed, id, digest, key) != Combined::Pass
                && policy.waiver(&listed, &[], id, commit).is_none()
        })
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let earlier: Vec<&Earlier> = earlier
        .iter()
        .filter(|candidate| candidate.tree != tree && seen.insert(candidate.commit.as_str()))
        .collect();
    if open.is_empty() || earlier.is_empty() {
        return Ok(Vec::new());
    }
    let Some(patch) = patch_id(git, commit)? else {
        return Ok(Vec::new());
    };
    let mut carried: Vec<EvidenceRecord> = Vec::new();
    for candidate in earlier {
        if patch_id(git, &candidate.commit)?.as_ref() != Some(&patch) {
            continue;
        }
        let records = policy.answering(crate::evidence::counted(
            git,
            crate::evidence::records_for(git, &candidate.tree)?,
            registry,
        )?);
        for id in &open {
            if carried.iter().any(|waiver| waiver.check == *id) {
                continue;
            }
            let Some(waiver) = policy.waiver(&records, &[], id, &candidate.commit) else {
                continue;
            };
            let here = outcome(&listed, id, commit, digest);
            if here.is_some() && here == outcome(&records, id, &candidate.commit, digest) {
                carried.push(waiver.clone());
            }
        }
    }
    Ok(carried)
}

/// G638: what check `id` showed about `commit` under manifest `digest`: for each of its run
/// records about that commit, the verdict, the `why` and every unit that did not pass with its
/// verdict and reason, as one sorted set. `None` when no such record exists.
fn outcome(
    records: &[EvidenceRecord],
    id: &crate::evidence::CheckId,
    commit: &str,
    digest: &str,
) -> Option<Vec<String>> {
    let mut shown: Vec<String> = records
        .iter()
        .filter(|record| {
            record.kind == crate::evidence::KIND_CHECK
                && record.check == *id
                && record.manifest_digest == digest
                && record.subject.commit == commit
        })
        .map(|record| {
            let mut units: Vec<String> = record
                .units
                .iter()
                .filter(|unit| unit.verdict != crate::evidence::Verdict::Pass)
                .map(|unit| json!([unit.id, unit.verdict, unit.reason]).to_string())
                .collect();
            units.sort();
            json!({"verdict": record.verdict, "why": record.why, "units": units}).to_string()
        })
        .collect();
    shown.sort();
    shown.dedup();
    (!shown.is_empty()).then_some(shown)
}

/// G638: the stable patch id of `commit` against its first parent; `None` for an empty diff.
fn patch_id(git: &Git, commit: &str) -> Result<Option<String>, String> {
    let diff = git
        .run_bytes(
            &["diff-tree", "-p", "--no-color", "--full-index", commit],
            &[],
            None,
        )
        .map_err(|error| error.message())?;
    let id = git
        .run_with(&["patch-id", "--stable"], &[], Some(diff.as_slice()))
        .map_err(|error| error.message())?;
    Ok(id.split_whitespace().next().map(str::to_owned))
}

/// G292: the paths approval check `entry` covers whose content differs between what `record`
/// approved and the candidate `tree` on `base_tree`, in either tree; the check's globs when a
/// tree cannot be read here.
fn gated_changes(
    git: &Git,
    entry: &CheckEntry,
    record: &EvidenceRecord,
    tree: &str,
    base_tree: &str,
) -> Vec<String> {
    let globs = entry.when_paths.clone().unwrap_or_default();
    let mut paths = std::collections::BTreeSet::new();
    for (from, to) in [
        (record.subject.tree.as_str(), tree),
        (record.subject.base_tree.as_str(), base_tree),
    ] {
        if from == to {
            continue;
        }
        match git.run(&[
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            from,
            to,
        ]) {
            Ok(listed) => paths.extend(
                listed
                    .split('\0')
                    .filter(|path| !path.is_empty() && crate::policy::globs_match(&globs, path))
                    .map(str::to_owned),
            ),
            Err(_) => paths.extend(globs.iter().cloned()),
        }
    }
    paths.into_iter().collect()
}

/// S9: for a `logic_only` approval check, whether the files `entry` covers changed only in
/// comments no tool reads since `record`: from its candidate's tree to `tree`, and from its
/// base's tree to `base_tree` ([`crate::comments::comment_only`]). A git fault reads as a logic
/// change, so it carries nothing.
fn same_logic_since(
    git: &Git,
    entry: &CheckEntry,
    record: &EvidenceRecord,
    tree: &str,
    base_tree: &str,
) -> bool {
    let globs = entry.when_paths.clone().unwrap_or_default();
    let covers = |path: &str| crate::policy::globs_match(&globs, path);
    [
        (record.subject.tree.as_str(), tree),
        (record.subject.base_tree.as_str(), base_tree),
    ]
    .into_iter()
    .filter(|(from, to)| from != to)
    .all(|pair| {
        matches!(
            crate::comments::comment_only(git, pair, &covers),
            Ok((_, false))
        )
    })
}

/// `[runner] batch` (`crate::config`): a batch has at least `min` members (and always two)
/// and at most `max`, and none forms while its lane's recent failure rate is above
/// `max_failure_rate`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min: usize,
    pub max: usize,
    pub max_failure_rate: f64,
}

/// A batch's most members when `[runner] batch` names no `max`.
pub const DEFAULT_BATCH_MAX: usize = 8;

/// The most members `[runner] batch` may allow: each one more is a longer bisection.
pub const MAX_BATCH: usize = 64;

/// The lane failure rate above which no batch forms, when `[runner] batch` names none.
pub const DEFAULT_MAX_FAILURE_RATE: f64 = 0.3;

/// How many recent check outcomes of a lane its failure rate reads.
pub const RATE_WINDOW: usize = 20;

/// The trailer each member's commit of a batch carries: `<id> <position>/<size>`.
pub const BATCH_TRAILER: &str = "Bay-Batch";

/// One member of a planned batch: its queue place and operation, and its predicted candidate
/// (an unsigned commit of its merged tree on the member before it, the first on trunk).
#[derive(Clone, Debug)]
pub struct Member {
    pub seq: u64,
    pub change: String,
    pub op_id: String,
    pub revision: String,
    pub commit: String,
    pub tree: String,
}

/// The batch the head and the live entries `behind` it (nearest first) form on `trunk` under
/// its `policy`: members in queue order while each folds onto the one before it, at most `max`,
/// none of a lane, with named inputs or a culprit's note, none whose diff wakes a pre-merge
/// check keyed by its commit (G560), and none past a policy change, a conflict or a merge with
/// no effect. With `by_lane`, only while each one's footprint overlaps
/// the head's. The head is always the first member when it folds onto trunk. With the members
/// comes why the batch ended, and the change it ended at when one entry ended it (G588).
///
/// # Errors
///
/// A git fault.
pub fn plan_batch(
    git: &Git,
    policy: &Policy,
    trunk: &str,
    head: &Queued,
    behind: &[Queued],
    max: usize,
    by_lane: bool,
) -> Result<(Vec<Member>, &'static str, Option<String>), String> {
    let mut members: Vec<Member> = Vec::new();
    let mut lane: Option<(Footprint, u64)> = None;
    // R7 (2026-10-27): why the batch ended, recorded with it, so a measured window can say
    // which rule kept batches small.
    let mut stopped = "end_of_line";
    // G588 (seen 2026-10-30: "stopped: policy" named no entry, and the seats could
    // not tell which change ended the batches): the change an entry's rule ended the batch at.
    let mut stopped_at: Option<String> = None;
    for queued in std::iter::once(head).chain(behind) {
        if members.len() >= max {
            stopped = "max";
            break;
        }
        if !members.is_empty() && !queued.live {
            continue;
        }
        // An expedite runs alone, next: the batch ends before it, never past it.
        if !members.is_empty() && queued.expedite {
            stopped = "expedite";
            stopped_at = Some(queued.change.clone());
            break;
        }
        // A member that may not join a batch (a lane, named inputs, a culprit's note) is passed
        // over and left for its own turn, never the end of the batch (measured on 0.5.20,
        // 2026-10-27: two batches of four ended at such a member, at 8 and 9).
        if !members.is_empty() && !queued.batchable {
            continue;
        }
        // G861: an entry that failed on its own (its screen, alone on a trunk tip) is passed
        // over, never batched: in a batch it turns the batch red and costs a bisection. As the
        // head it forms no batch, and runs alone.
        if queued.screen == Some(false) {
            if members.is_empty() {
                stopped = "screen";
                stopped_at = Some(queued.change.clone());
                break;
            }
            continue;
        }
        let base = members
            .last()
            .map_or_else(|| trunk.to_owned(), |member| member.commit.clone());
        // A member known to fail on this base is passed over, never batched: it runs alone as
        // the head in its turn.
        if !members.is_empty() && queued.fails_on(&tree_of(git, &base)?) {
            continue;
        }
        let (commit, tree, changed) = match fold(git, policy, &base, &queued.revision)? {
            Fold::Applied {
                commit,
                tree,
                changed,
            } => (commit, tree, changed),
            // A member that conflicts, or whose work is already there, is passed over and left
            // for its own turn, never the end of the batch (measured on 0.5.18, 2026-10-27:
            // both batches of the first hour ended at a conflict, at 19 and at 7 members).
            Fold::Skipped(_) if !members.is_empty() => continue,
            Fold::Skipped(why) => {
                stopped = why;
                stopped_at = Some(queued.change.clone());
                break;
            }
            Fold::Stop => {
                stopped = "policy";
                stopped_at = Some(queued.change.clone());
                break;
            }
        };
        // G560 (seen 2026-10-29: one pre-merge check keyed by its commit kept every
        // batch off, whatever its when_paths): a member whose diff wakes such a check is passed
        // over and left for its own turn, where it runs alone; a head that wakes one forms no
        // batch.
        if policy.commit_keyed_woken(&changed).is_some() {
            if members.is_empty() {
                stopped = "commit_keyed";
                stopped_at = Some(queued.change.clone());
                break;
            }
            continue;
        }
        // S9 part B: a member that changes a path an `[[access]]` rule covers is passed over and
        // left for its own turn, where its own candidate build judges its actor; a head that
        // changes one forms no batch.
        if policy.access_covers(&changed) {
            if members.is_empty() {
                stopped = "access";
                stopped_at = Some(queued.change.clone());
                break;
            }
            continue;
        }
        if by_lane {
            let footprint = Footprint::of(policy, &changed);
            let cost = slowest(policy, &changed);
            match &lane {
                None => lane = Some((footprint, cost)),
                Some((first, head)) if first.overlaps(&footprint) && cost <= *head => {}
                Some((first, _)) => {
                    // G904: a member whose slowest check is slower than the head's ends the
                    // lane, so a head that needs only its two-minute checks never waits on a
                    // member's half-hour check.
                    stopped = if first.overlaps(&footprint) {
                        "slower"
                    } else {
                        "footprint"
                    };
                    stopped_at = Some(queued.change.clone());
                    break;
                }
            }
        }
        members.push(Member {
            seq: queued.seq,
            change: queued.change.clone(),
            op_id: queued.op_id.clone(),
            revision: queued.revision.clone(),
            commit,
            tree,
        });
    }
    Ok((members, stopped, stopped_at))
}

/// The search for a batch's passing prefix on one trunk tip: the whole batch first, then, once it
/// failed, halving the failing prefix until one passes. Every prefix is a tree on that one tip,
/// so none is run twice.
///
/// G802 (a fleet measurement, 2026-11-20: in 8.6 days one line's two runners bisected 28 red
/// batches to their largest passing prefix, one check after another, the line's head held 10.3 h
/// in all; five found a passing prefix of four to seven members and landed none of it, lost to the
/// head's deadline or to a member that left before the push): the first passing prefix ends the
/// search and lands at once. The members past it go back to the line, and the next head's batch
/// reads what the search recorded on their trees.
#[derive(Clone, Copy, Debug)]
pub struct Bisect {
    size: usize,
    passed: usize,
    failed: Option<usize>,
    /// The prefixes judged so far.
    done: usize,
}

impl Bisect {
    #[must_use]
    pub const fn new(size: usize) -> Self {
        Self {
            size,
            passed: 0,
            failed: None,
            done: 0,
        }
    }

    /// The prefix (its member count) to check next; `None` once the search ended.
    #[must_use]
    pub const fn next_prefix(&self) -> Option<usize> {
        match self.failed {
            None if self.passed < self.size => Some(self.size),
            Some(failed) if self.passed == 0 && failed > 1 => Some(failed / 2),
            _ => None,
        }
    }

    /// Records the verdict of `prefix`.
    pub fn record(&mut self, prefix: usize, passed: bool) {
        self.done += 1;
        if passed {
            self.passed = self.passed.max(prefix);
        } else {
            self.failed = Some(self.failed.map_or(prefix, |failed| failed.min(prefix)));
        }
    }

    /// The prefixes judged so far, each one checked or one that failed before.
    #[must_use]
    pub const fn done(&self) -> usize {
        self.done
    }

    /// The most checks the search may still run, the next one included: a
    /// prefix that fails halves the next one, and the first that passes ends the search. With n
    /// the next prefix, that is the bit length of n. 0 once the search ended.
    #[must_use]
    pub const fn most_left(&self) -> usize {
        let Some(mut next) = self.next_prefix() else {
            return 0;
        };
        let mut left = 0;
        while next > 0 {
            left += 1;
            next >>= 1;
        }
        left
    }

    /// The largest prefix that passed; 0 when none did.
    #[must_use]
    pub const fn passed(&self) -> usize {
        self.passed
    }

    /// The first member that fails (1 for the head), once the search narrowed to it: the
    /// smallest failing prefix is one past the largest that passed.
    #[must_use]
    pub const fn culprit(&self) -> Option<usize> {
        match self.failed {
            Some(failed) if failed == self.passed + 1 => Some(failed),
            _ => None,
        }
    }

    /// (Seen 2026-12-02: a head's batch of 11 went red and its search
    /// ran four checks of 15-17 min each, over an hour in all, and no line named the red or a
    /// prefix; a peer read the quiet runner as a dead check): what the search does next, or how
    /// it ended, for the runner's line after each prefix.
    #[must_use]
    pub fn next_words(&self) -> String {
        match (self.next_prefix(), self.culprit()) {
            (Some(next), _) => format!("next: the first {next}"),
            (None, Some(1)) => "the search ends: the head fails".to_owned(),
            (None, Some(culprit)) => format!(
                "the search ends: the first {} pass, member {culprit} fails",
                self.passed
            ),
            (None, None) if self.passed == self.size => "the search ends: all pass".to_owned(),
            (None, None) => format!("the search ends: the first {} pass", self.passed),
        }
    }
}

/// Whether a queue place's release `reason` is a check's verdict on its candidate, as the
/// batching failure rate counts it. `check_unknown` is not: an unknown result is the check's
/// own (a file it was not given, a worker that did not answer), never the change's, so it
/// neither blames the change nor turns batching off for every change (R5 (a), 2026-10-27: a
/// check that could not open its files failed every change, and batching stopped for all).
#[must_use]
pub fn is_check_outcome(reason: &str) -> bool {
    matches!(reason, "published" | "check_failed" | "check_flaky")
}

/// The batch size that pays at failure rate `rate`, at most `max` and at least 2: about one
/// member per expected failure (`1 / rate`). A batch of n is green with probability
/// (1 - rate)^n, and a red one costs a bisection of about log2(n) checks, so batches far larger
/// than `1 / rate` are nearly always red (measured 2026-10-27: at about one failure in four,
/// every batch of 24 went red and its bisection took sixteen minutes).
#[must_use]
pub fn sized_batch(rate: f64, max: usize) -> usize {
    if rate <= 0.0 || !rate.is_finite() {
        return max;
    }
    // A float of a small positive count; the cast cannot lose a value that matters here.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = (1.0 / rate).round() as usize;
    fit.clamp(2, max.max(2))
}

/// The share of `outcomes` (release reasons, each a check outcome) that is not a landing; 0
/// for none.
#[must_use]
pub fn failure_rate<'a>(outcomes: impl IntoIterator<Item = &'a str>) -> f64 {
    let (mut checked, mut failed) = (0_u32, 0_u32);
    for outcome in outcomes {
        checked += 1;
        if outcome != "published" {
            failed += 1;
        }
    }
    if checked == 0 {
        0.0
    } else {
        f64::from(failed) / f64::from(checked)
    }
}

/// The footprint of the candidate a released queue place's operation last built, under
/// `policy`; `None` when its chain, operation or attempt cannot be read.
#[must_use]
pub fn place_footprint(
    git: &Git,
    policy: &Policy,
    entry: &crate::queue::Entry,
) -> Option<Footprint> {
    let (_, record) = Chain::new(git).read(&entry.change).ok()?;
    let op = record
        .operations
        .iter()
        .find(|op| op.op_id == entry.op_id)?;
    let attempt = op.attempts.last()?;
    let changed = crate::check::changed_paths(git, &attempt.base, &attempt.commit).ok()?;
    Some(Footprint::of(policy, &changed))
}

/// A batch's id: 16 hex digits of the digest of its head's operation and its trunk tip.
///
/// # Errors
///
/// The digest cannot be made.
pub fn batch_id(head: &str, trunk: &str) -> Result<String, String> {
    let digest = crate::canonical::digest(&json!({"head": head, "trunk": trunk}))?;
    Ok(digest
        .trim_start_matches("sha256:")
        .chars()
        .take(16)
        .collect())
}

/// The value of a `Bay-Batch` trailer: batch `id`, the member's `position` from 1, and the
/// batch's `size`, at least two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchTag {
    pub id: String,
    pub position: usize,
    pub size: usize,
}

impl BatchTag {
    /// Reads `<id> <position>/<size>`; `None` for any other value.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let (id, place) = value.trim().split_once(' ')?;
        let (position, size) = place.split_once('/')?;
        let (position, size): (usize, usize) = (position.parse().ok()?, size.parse().ok()?);
        let plain = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit());
        (plain && size >= 2 && (1..=size).contains(&position)).then(|| Self {
            id: id.to_owned(),
            position,
            size,
        })
    }

    /// The trailer line, newline included.
    #[must_use]
    pub fn trailer(&self) -> String {
        format!(
            "{BATCH_TRAILER}: {} {}/{}\n",
            self.id, self.position, self.size
        )
    }
}

/// How far down main's first-parent line the base a landed commit was judged at lies, from its
/// `Bay-Batch` trailer value `tag` (`None` for none): a batch tip's is the batch's base, its
/// size down ([`Role::Tip`]); any other commit's is its first parent.
#[must_use]
pub fn judged_depth(tag: Option<&str>) -> usize {
    match tag.and_then(BatchTag::parse) {
        Some(batch) if batch.position == batch.size => batch.size,
        _ => 1,
    }
}

/// How the host hook judges one commit of a trunk push (`crate::hook`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Of no batch: judged on its own tree's evidence by the policy at its parent.
    Alone,
    /// A batch member before the last: trunk never points at it, and the tip's evidence is
    /// the batch's.
    Member,
    /// A batch's last member, whose first member is at index `first` of the push: judged on its
    /// own tree's evidence by the policy at the batch's base, over the batch's whole diff.
    Tip { first: usize },
}

/// The role of each commit of a trunk push, oldest first, from its `Bay-Batch` trailer value
/// (`None` for none). A batch lands whole: its members are consecutive and in order, all in
/// the push.
///
/// # Errors
///
/// A trailer bay cannot read, or a batch the push holds only part of, or out of order.
pub fn roles(tags: &[Option<&str>]) -> Result<Vec<Role>, String> {
    let mut roles = Vec::with_capacity(tags.len());
    let mut at = 0;
    while at < tags.len() {
        let Some(value) = tags[at] else {
            roles.push(Role::Alone);
            at += 1;
            continue;
        };
        let batch = BatchTag::parse(value)
            .ok_or_else(|| format!("{BATCH_TRAILER}: {value:?} is not <id> <position>/<size>"))?;
        let whole = batch.position == 1
            && at + batch.size <= tags.len()
            && (1..=batch.size).all(|position| {
                tags[at + position - 1]
                    .and_then(BatchTag::parse)
                    .is_some_and(|member| {
                        member.id == batch.id
                            && member.position == position
                            && member.size == batch.size
                    })
            });
        if !whole {
            return Err(format!(
                "batch {} merges whole: its {} members, in order, in one push",
                batch.id, batch.size
            ));
        }
        roles.extend(std::iter::repeat_n(Role::Member, batch.size - 1));
        roles.push(Role::Tip { first: at });
        at += batch.size;
    }
    Ok(roles)
}

#[cfg(test)]
mod tests {
    use super::{
        BatchTag, Bisect, Fold, Footprint, Member, Observed, Own, Queued, Reads, Role,
        checked_prefix, failure_rate, fold, judged_depth, list_reads, pass_over_unable, plan_batch,
        predict, roles, slowest, tree_of,
    };
    use crate::git::Git;

    /// A repository with a base on `main` and three revisions on it, each adding one file.
    fn three_on_a_base() -> (tempfile::TempDir, Git, String, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        let run = |args: &[&str]| git.run(args).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@t.invalid"]);
        std::fs::create_dir_all(dir.path().join(".bay")).unwrap();
        std::fs::write(
            dir.path().join(".bay/policy.toml"),
            "revision = 1\nunchecked = true\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "base"]);
        let base = run(&["rev-parse", "HEAD"]);
        let mut revisions = Vec::new();
        for name in ["b", "c", "d"] {
            run(&["checkout", "-q", "--detach", &base]);
            std::fs::write(dir.path().join(format!("{name}.txt")), "x\n").unwrap();
            run(&["add", "."]);
            run(&["commit", "-q", "-m", name]);
            revisions.push(run(&["rev-parse", "HEAD"]));
        }
        (dir, git, base, revisions)
    }

    fn queued(seq: u64, revision: &str, fails_on: Vec<String>) -> Queued {
        Queued {
            seq,
            change: format!("change{seq}"),
            op_id: format!("change{seq}.1"),
            revision: revision.to_owned(),
            live: true,
            batchable: true,
            checked: None,
            fails_on,
            screen: None,
            holder: None,
            expedite: false,
            unable: Vec::new(),
            claim: None,
        }
    }

    /// G861: a member whose screen failed is passed over, and a head whose screen failed forms
    /// no batch; a screen that passed changes nothing.
    #[test]
    fn a_failed_screen_keeps_its_entry_out_of_a_batch() {
        let (_dir, git, trunk, revisions) = three_on_a_base();
        let policy = crate::policy::load_at(&git, &trunk).unwrap().unwrap();
        let head = queued(1, &revisions[0], Vec::new());
        let mut failed = queued(2, &revisions[1], Vec::new());
        failed.screen = Some(false);
        let mut passed = queued(3, &revisions[2], Vec::new());
        passed.screen = Some(true);
        let behind = [failed.clone(), passed];
        let (members, ..) = plan_batch(&git, &policy, &trunk, &head, &behind, 8, false).unwrap();
        let seqs: Vec<u64> = members.iter().map(|member| member.seq).collect();
        assert_eq!(seqs, [1, 3]);
        let rest = [queued(3, &revisions[2], Vec::new())];
        let (members, stopped, at) =
            plan_batch(&git, &policy, &trunk, &failed, &rest, 8, false).unwrap();
        assert!(members.is_empty());
        assert_eq!(stopped, "screen");
        assert_eq!(at.as_deref(), Some("change2"));
    }

    /// G960: a member whose check this machine could not run is passed over; one that only
    /// another machine could not run joins the batch.
    #[test]
    fn a_member_this_machine_could_not_run_is_passed_over() {
        let (_dir, git, trunk, revisions) = three_on_a_base();
        let policy = crate::policy::load_at(&git, &trunk).unwrap().unwrap();
        let head = queued(1, &revisions[0], Vec::new());
        let mut here = queued(2, &revisions[1], Vec::new());
        here.unable = vec!["other-box".to_owned(), "this-box".to_owned()];
        let mut there = queued(3, &revisions[2], Vec::new());
        there.unable = vec!["other-box".to_owned()];
        let mut behind = [here, there];
        pass_over_unable("this-box", &mut behind);
        let (members, ..) = plan_batch(&git, &policy, &trunk, &head, &behind, 8, false).unwrap();
        let seqs: Vec<u64> = members.iter().map(|member| member.seq).collect();
        assert_eq!(seqs, [1, 3]);
    }

    /// Two changes that name one generation of an intent never share a batch, whether the first
    /// of them is the head or a member; a change of another generation joins.
    #[test]
    fn two_changes_of_one_generation_never_share_a_batch() {
        let (_dir, git, trunk, revisions) = three_on_a_base();
        let policy = crate::policy::load_at(&git, &trunk).unwrap().unwrap();
        let of = |seq: u64, at: usize, hash: &str| {
            let claim = Some(crate::change::IntentClaim {
                hash: hash.to_owned(),
                generation: 1,
            });
            Queued {
                claim,
                ..queued(seq, &revisions[at], Vec::new())
            }
        };
        let batched = |line: [Queued; 3]| -> Vec<u64> {
            let [head, mut behind @ ..] = line;
            super::pass_over_rivals(&head, &mut behind);
            let (members, ..) =
                plan_batch(&git, &policy, &trunk, &head, &behind, 8, false).unwrap();
            members.iter().map(|member| member.seq).collect()
        };
        assert_eq!(
            batched([of(1, 0, "a"), of(2, 1, "a"), of(3, 2, "b")]),
            [1, 3]
        );
        assert_eq!(
            batched([of(1, 0, "a"), of(2, 1, "b"), of(3, 2, "b")]),
            [1, 2]
        );
    }

    /// Measured on 0.5.20 (2026-10-27): batches ended at a member that may not join one. It is
    /// passed over and left for its own turn.
    #[test]
    fn a_member_that_may_not_batch_is_passed_over() {
        let (_dir, git, trunk, revisions) = three_on_a_base();
        let policy = crate::policy::load_at(&git, &trunk).unwrap().unwrap();
        let head = queued(1, &revisions[0], Vec::new());
        let mut alone = queued(2, &revisions[1], Vec::new());
        alone.batchable = false;
        let behind = [alone, queued(3, &revisions[2], Vec::new())];
        let (members, ..) = plan_batch(&git, &policy, &trunk, &head, &behind, 8, false).unwrap();
        let seqs: Vec<u64> = members.iter().map(|member| member.seq).collect();
        assert_eq!(seqs, [1, 3]);
    }

    /// G588: a batch that ends at an entry names the change it ended at; one that ends at the
    /// end of the line names none.
    #[test]
    fn a_batch_names_the_change_it_ended_at() {
        let (dir, git, trunk, revisions) = three_on_a_base();
        let run = |args: &[&str]| git.run(args).unwrap();
        run(&["checkout", "-q", "--detach", &trunk]);
        std::fs::write(
            dir.path().join(".bay/policy.toml"),
            "revision = 2\nunchecked = true\n",
        )
        .unwrap();
        run(&["commit", "-q", "-am", "policy"]);
        let policy_change = run(&["rev-parse", "HEAD"]);
        let policy = crate::policy::load_at(&git, &trunk).unwrap().unwrap();
        let head = queued(1, &revisions[0], Vec::new());
        let behind = [
            queued(2, &revisions[1], Vec::new()),
            queued(3, &policy_change, Vec::new()),
            queued(4, &revisions[2], Vec::new()),
        ];
        let (members, stopped, at) =
            plan_batch(&git, &policy, &trunk, &head, &behind, 8, false).unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!((stopped, at.as_deref()), ("policy", Some("change3")));
        let (_, stopped, at) =
            plan_batch(&git, &policy, &trunk, &head, &behind[..1], 8, false).unwrap();
        assert_eq!((stopped, at), ("end_of_line", None));
    }

    /// Measured on 0.5.18 (2026-10-27): both batches of the first hour ended at a conflicting
    /// member. A member that conflicts is passed over and left for its own turn.
    #[test]
    fn a_member_that_conflicts_is_passed_over() {
        let (dir, git, trunk, revisions) = three_on_a_base();
        let run = |args: &[&str]| git.run(args).unwrap();
        let mut edits = Vec::new();
        for text in ["head\n", "other\n"] {
            run(&["checkout", "-q", "--detach", &trunk]);
            std::fs::write(dir.path().join("a.txt"), text).unwrap();
            run(&["commit", "-q", "-am", text.trim()]);
            edits.push(run(&["rev-parse", "HEAD"]));
        }
        let policy = crate::policy::load_at(&git, &trunk).unwrap().unwrap();
        let head = queued(1, &edits[0], Vec::new());
        let behind = [
            queued(2, &edits[1], Vec::new()),
            queued(3, &revisions[0], Vec::new()),
        ];
        let (members, ..) = plan_batch(&git, &policy, &trunk, &head, &behind, 8, false).unwrap();
        let seqs: Vec<u64> = members.iter().map(|member| member.seq).collect();
        assert_eq!(seqs, [1, 3]);
    }

    /// Seen (2026-10-26): an entry whose pre-check failed on its predicted base went
    /// into the batch, turned it red and cost a bisection, and the pre-checks behind it ran on a
    /// base that counted it as landed. On that base it is passed over: the batch and the
    /// prediction go on without it.
    #[test]
    fn an_entry_known_to_fail_on_its_base_is_passed_over() {
        let (_dir, git, trunk, revisions) = three_on_a_base();
        let policy = crate::policy::load_at(&git, &trunk).unwrap().unwrap();
        let Fold::Applied { commit, .. } = fold(&git, &policy, &trunk, &revisions[0]).unwrap()
        else {
            panic!("the head folds");
        };
        let red_on = tree_of(&git, &commit).unwrap();
        let head = queued(1, &revisions[0], Vec::new());
        let behind = [
            queued(2, &revisions[1], vec![red_on]),
            queued(3, &revisions[2], Vec::new()),
        ];
        let (members, ..) = plan_batch(&git, &policy, &trunk, &head, &behind, 8, false).unwrap();
        let seqs: Vec<u64> = members.iter().map(|member| member.seq).collect();
        assert_eq!(seqs, [1, 3]);
        let base = predict(&git, &policy, &trunk, &[head, behind[0].clone()])
            .unwrap()
            .unwrap();
        let files = git.run(&["ls-tree", "--name-only", &base]).unwrap();
        assert!(files.contains("b.txt"), "{files}");
        assert!(!files.contains("c.txt"), "{files}");
    }

    fn globs(globs: &[&str]) -> Footprint {
        Footprint::Globs(globs.iter().map(|glob| (*glob).to_owned()).collect())
    }

    /// NEW-10: two footprints are disjoint only when their globs' literal prefixes show it; a
    /// footprint that requires no check shares nothing, and the whole tree overlaps the rest.
    #[test]
    fn footprints_are_disjoint_only_when_their_prefixes_show_it() {
        assert!(!globs(&["ui/"]).overlaps(&globs(&["api/"])));
        assert!(!globs(&["ui/**/*.rs", "docs/"]).overlaps(&globs(&["api/", "lib/x.rs"])));
        assert!(globs(&["src/"]).overlaps(&globs(&["src/a/"])));
        assert!(globs(&["src/**/*.rs"]).overlaps(&globs(&["src/a.rs"])));
        assert!(globs(&["**/*.rs"]).overlaps(&globs(&["api/"])));
        assert!(globs(&["ap*"]).overlaps(&globs(&["api/"])));
        assert!(Footprint::Whole.overlaps(&globs(&["api/"])));
        assert!(Footprint::Whole.overlaps(&Footprint::Whole));
        assert!(!Footprint::Whole.overlaps(&globs(&[])));
        assert!(!globs(&[]).overlaps(&Footprint::Whole));
    }

    /// G500: a footprint keeps the includes of a `when_paths` list, never its exclusions, so
    /// an exclusion never makes two footprints disjoint: they may overlap where the lists do
    /// not (`**/AGENTS.md` but `notes/`, against `notes/`), never the reverse.
    #[test]
    fn a_footprint_keeps_only_the_includes_of_a_list_with_exclusions() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        let run = |args: &[&str]| git.run(args).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@t.invalid"]);
        std::fs::create_dir_all(dir.path().join(".bay")).unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(dir.path().join("scripts/bay-check"), "#!/bin/sh\n").unwrap();
        let check = |id: &str, when: &str| {
            format!(
                "\n[[check]]\nid = \"{id}\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\nwhen_paths = {when}\n"
            )
        };
        let text = format!(
            "revision = 1\n{}{}",
            check("agents", r#"["**/AGENTS.md", "!notes/**"]"#),
            check("notes", r#"["notes/**"]"#)
        );
        std::fs::write(dir.path().join(".bay/policy.toml"), text).unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "base"]);
        let base = run(&["rev-parse", "HEAD"]);
        let policy = crate::policy::load_at(&git, &base).unwrap().unwrap();
        let agents = Footprint::of(&policy, &["apps/AGENTS.md".to_owned()]);
        assert_eq!(agents, globs(&["**/AGENTS.md"]));
        let notes = Footprint::of(&policy, &["notes/plan.md".to_owned()]);
        assert_eq!(notes, globs(&["notes/**"]));
        assert!(agents.overlaps(&notes));
    }

    /// G904: with lanes on, a member whose slowest check (by `timeout_s`) is slower than the
    /// head's ends the batch, so a head with two-minute checks never waits on a half-hour one;
    /// a member with faster checks still joins a slow head.
    #[test]
    fn a_lane_never_makes_its_head_wait_for_a_slower_check() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        let run = |args: &[&str]| git.run(args).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@t.invalid"]);
        std::fs::create_dir_all(dir.path().join(".bay")).unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(dir.path().join("scripts/bay-check"), "#!/bin/sh\n").unwrap();
        let check = |id: &str, when: &str, timeout: u64| {
            format!(
                "\n[[check]]\nid = \"{id}\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = {timeout}\nwhen_paths = {when}\n"
            )
        };
        let text = format!(
            "revision = 1\n{}{}",
            check("tree", r#"["**", "!src/**"]"#, 120),
            check("code", r#"["src/**"]"#, 1800)
        );
        std::fs::write(dir.path().join(".bay/policy.toml"), text).unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "base"]);
        let trunk = run(&["rev-parse", "HEAD"]);
        let mut revisions = Vec::new();
        for path in ["docs/a.md", "src/a.rs", "docs/b.md"] {
            run(&["checkout", "-q", "--detach", &trunk]);
            let file = dir.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x\n").unwrap();
            run(&["add", "."]);
            run(&["commit", "-q", "-m", path]);
            revisions.push(run(&["rev-parse", "HEAD"]));
        }
        let policy = crate::policy::load_at(&git, &trunk).unwrap().unwrap();
        assert_eq!(slowest(&policy, &["docs/a.md".to_owned()]), 120);
        assert_eq!(slowest(&policy, &["src/a.rs".to_owned()]), 1800);
        let docs = queued(1, &revisions[0], Vec::new());
        let behind = [
            queued(2, &revisions[1], Vec::new()),
            queued(3, &revisions[2], Vec::new()),
        ];
        let (members, stopped, at) =
            plan_batch(&git, &policy, &trunk, &docs, &behind, 8, true).unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!((stopped, at.as_deref()), ("slower", Some("change2")));
        let (members, ..) = plan_batch(&git, &policy, &trunk, &docs, &behind, 8, false).unwrap();
        assert_eq!(members.len(), 3, "without lanes the cost is no bound");
        let code = queued(1, &revisions[1], Vec::new());
        let behind = [
            queued(2, &revisions[0], Vec::new()),
            queued(3, &revisions[2], Vec::new()),
        ];
        let (members, stopped, _) =
            plan_batch(&git, &policy, &trunk, &code, &behind, 8, true).unwrap();
        let seqs: Vec<u64> = members.iter().map(|member| member.seq).collect();
        assert_eq!((seqs, stopped), (vec![1, 2, 3], "end_of_line"));
    }

    /// G905: the longest prefix whose tip tree a passing pre-check holds on this trunk's tree;
    /// a pre-check on another base, one that failed or one of another tree counts for none.
    #[test]
    fn the_checked_prefix_is_the_longest_one_a_passing_precheck_holds() {
        let member = |seq: u64| Member {
            seq,
            change: format!("change{seq}"),
            op_id: format!("change{seq}.1"),
            revision: format!("r{seq}"),
            commit: format!("c{seq}"),
            tree: format!("t{seq}"),
        };
        let members: Vec<Member> = (1..=5).map(member).collect();
        let precheck = |base_tree: &str, tree: &str, verdict: &str| crate::change::Precheck {
            base: "b".to_owned(),
            base_tree: base_tree.to_owned(),
            tree: tree.to_owned(),
            verdict: verdict.to_owned(),
            at_ms: 1,
            screen: false,
        };
        assert_eq!(checked_prefix(&[], "trunk", &members), None);
        let prechecks = [
            precheck("trunk", "t1", "pass"),
            precheck("trunk", "t3", "pass"),
            precheck("trunk", "t4", "fail"),
            precheck("older", "t5", "pass"),
            precheck("trunk", "elsewhere", "pass"),
        ];
        assert_eq!(checked_prefix(&prechecks, "trunk", &members), Some(3));
        assert_eq!(checked_prefix(&prechecks[2..], "trunk", &members), None);
        assert_eq!(checked_prefix(&prechecks, "older", &members), Some(5));
    }

    /// A batch of `size` whose first failing member is `culprit` (none: all pass), searched:
    /// the prefixes checked, the passing prefix found, and the culprit when the search named it.
    fn search(size: usize, culprit: Option<usize>) -> (Vec<usize>, usize, Option<usize>) {
        let mut bisect = Bisect::new(size);
        let mut checked = Vec::new();
        while let Some(prefix) = bisect.next_prefix() {
            checked.push(prefix);
            bisect.record(prefix, culprit.is_none_or(|culprit| prefix < culprit));
        }
        (checked, bisect.passed(), bisect.culprit())
    }

    /// The whole batch is checked first; a failure halves the failing prefix until one passes,
    /// which ends the search (G802), each prefix checked at most once. The culprit is named only
    /// when the search narrowed to it.
    #[test]
    fn a_bisection_ends_at_its_first_passing_prefix_in_logarithmic_checks() {
        assert_eq!(search(8, None), (vec![8], 8, None));
        assert_eq!(search(4, Some(2)), (vec![4, 2, 1], 1, Some(2)));
        assert_eq!(search(4, Some(1)), (vec![4, 2, 1], 0, Some(1)));
        assert_eq!(search(8, Some(8)), (vec![8, 4], 4, None));
        assert_eq!(search(6, Some(6)), (vec![6, 3], 3, None));
        assert_eq!(search(2, Some(2)), (vec![2, 1], 1, Some(2)));
        for size in 2..=16 {
            for culprit in 1..=size {
                let (checked, passed, found) = search(size, Some(culprit));
                assert!(passed < culprit, "{size} {culprit}: {checked:?}");
                assert_eq!(passed == 0, culprit == 1, "{size} {culprit}: {checked:?}");
                assert!(found.is_none_or(|found| found == culprit), "{checked:?}");
                let mut unique = checked.clone();
                unique.sort_unstable();
                unique.dedup();
                assert_eq!(unique.len(), checked.len(), "no prefix twice: {checked:?}");
                assert!(
                    checked.len() <= 2 + usize::try_from(size.ilog2()).unwrap(),
                    "{checked:?}"
                );
            }
        }
    }

    /// Before each prefix the search counts the prefixes it judged and the most
    /// checks it may still run, this one included. The most is never short of what runs, and a
    /// head that fails takes all of it.
    #[test]
    fn a_bisection_counts_its_steps_and_the_most_checks_left() {
        for size in 2..=16 {
            for culprit in 1..=size {
                let mut bisect = Bisect::new(size);
                let mut steps = Vec::new();
                while let Some(prefix) = bisect.next_prefix() {
                    steps.push((bisect.done(), bisect.most_left()));
                    bisect.record(prefix, prefix < culprit);
                }
                for (step, &(done, left)) in steps.iter().enumerate() {
                    let to_go = steps.len() - step;
                    assert_eq!(done, step, "{size} {culprit}: {steps:?}");
                    assert!(left >= to_go, "{size} {culprit}: {steps:?}");
                    if culprit == 1 {
                        assert_eq!(left, to_go, "{size}: {steps:?}");
                    }
                }
                assert_eq!(bisect.most_left(), 0, "{size} {culprit}");
                assert_eq!(bisect.done(), steps.len(), "{size} {culprit}");
            }
        }
        let mut bisect = Bisect::new(6);
        bisect.record(6, false);
        assert_eq!(
            (bisect.next_prefix(), bisect.done(), bisect.most_left()),
            (Some(3), 1, 2)
        );
    }

    /// After each prefix the runner's line says what the search does next, and at
    /// its end what passed and which member fails, when the search narrowed to one.
    #[test]
    fn a_bisection_says_its_next_step_and_how_it_ended() {
        let said = |size: usize, verdicts: &[(usize, bool)]| {
            let mut bisect = Bisect::new(size);
            let mut words = vec![bisect.next_words()];
            for &(prefix, passed) in verdicts {
                bisect.record(prefix, passed);
                words.push(bisect.next_words());
            }
            words
        };
        assert_eq!(
            said(11, &[(11, false), (5, false), (2, true)]),
            [
                "next: the first 11",
                "next: the first 5",
                "next: the first 2",
                "the search ends: the first 2 pass"
            ]
        );
        assert_eq!(said(3, &[(3, true)])[1], "the search ends: all pass");
        assert_eq!(
            said(3, &[(3, false), (1, false)])[2],
            "the search ends: the head fails"
        );
        assert_eq!(
            said(4, &[(4, false), (2, false), (1, true)])[3],
            "the search ends: the first 1 pass, member 2 fails"
        );
    }

    /// The failure rate counts landings and failures alike, and none is no failure.
    #[test]
    fn an_unknown_check_result_is_not_counted_as_a_failure() {
        for counted in ["published", "check_failed", "check_flaky"] {
            assert!(super::is_check_outcome(counted), "{counted}");
        }
        assert!(!super::is_check_outcome("check_unknown"));
    }

    #[test]
    fn a_batch_is_sized_to_the_failure_rate() {
        assert_eq!(super::sized_batch(0.0, 24), 24, "no failures: the most");
        assert_eq!(super::sized_batch(0.25, 24), 4, "one in four: four");
        assert_eq!(super::sized_batch(0.05, 24), 20);
        assert_eq!(super::sized_batch(0.01, 24), 24, "never more than the most");
        assert_eq!(super::sized_batch(0.9, 24), 2, "never fewer than two");
    }

    #[test]
    fn the_failure_rate_is_the_share_of_outcomes_that_did_not_land() {
        assert!(failure_rate([]).abs() < f64::EPSILON);
        assert!((failure_rate(["published", "check_failed"]) - 0.5).abs() < f64::EPSILON);
        assert!(failure_rate(["published"; 3]).abs() < f64::EPSILON);
    }

    /// A `Bay-Batch` trailer names its batch, position and size, and a batch lands whole: all
    /// its members, consecutive and in order, in one push.
    #[test]
    fn a_batch_lands_whole_and_in_order() {
        let tag = BatchTag {
            id: "0123abcd".to_owned(),
            position: 2,
            size: 3,
        };
        assert_eq!(tag.trailer(), "Bay-Batch: 0123abcd 2/3\n");
        assert_eq!(BatchTag::parse("0123abcd 2/3"), Some(tag));
        for bad in [
            "0123abcd 0/3",
            "0123abcd 4/3",
            "0123abcd 1/1",
            "xyz 1/2",
            "0123abcd",
            "",
        ] {
            assert_eq!(BatchTag::parse(bad), None, "{bad}");
        }
        // A batch tip is judged at its batch's base, any other commit at its parent.
        assert_eq!(judged_depth(Some("0123abcd 3/3")), 3);
        assert_eq!(judged_depth(Some("0123abcd 2/3")), 1);
        assert_eq!(judged_depth(None), 1);
        let pushed = [
            None,
            Some("aa 1/2"),
            Some("aa 2/2"),
            None,
            Some("bb 1/2"),
            Some("bb 2/2"),
        ];
        assert_eq!(
            roles(&pushed).unwrap(),
            vec![
                Role::Alone,
                Role::Member,
                Role::Tip { first: 1 },
                Role::Alone,
                Role::Member,
                Role::Tip { first: 4 },
            ]
        );
        for partial in [
            vec![Some("aa 1/2")],
            vec![Some("aa 2/2")],
            vec![Some("aa 2/2"), Some("aa 1/2")],
            vec![Some("aa 1/2"), None, Some("aa 2/2")],
            vec![Some("aa 1/2"), Some("bb 2/2")],
            vec![Some("aa 1/2 x")],
        ] {
            assert!(roles(&partial).is_err(), "{partial:?}");
        }
    }

    /// G907: a change names the directories whose entry names it changes: the directory of a
    /// path it adds and each one above it the tree it lands on lacks, the directory of a path it
    /// deletes and each one above it the change leaves empty; an edit names none.
    #[test]
    fn a_change_names_the_directories_whose_entries_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        let run = |args: &[&str]| git.run(args).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@t.invalid"]);
        let write = |path: &str| {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, path).unwrap();
        };
        for path in [
            "notes/work/a.md",
            "notes/activity/x.md",
            "src/lib.rs",
            "top.md",
        ] {
            write(path);
        }
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "base"]);
        let base = run(&["rev-parse", "HEAD"]);
        write("notes/new/dir/f.md");
        write("notes/work/b.md");
        write("second.md");
        std::fs::write(dir.path().join("src/lib.rs"), "edited\n").unwrap();
        run(&["rm", "-q", "notes/activity/x.md"]);
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "change"]);
        let revision = run(&["rev-parse", "HEAD"]);
        let own = Own::of(&git, (&base, &revision), &base).unwrap();
        assert_eq!(
            own.paths,
            [
                "notes/activity/x.md",
                "notes/new/dir/f.md",
                "notes/work/b.md",
                "second.md",
                "src/lib.rs"
            ]
        );
        let listings: Vec<&str> = own.listings.iter().map(String::as_str).collect();
        assert_eq!(
            listings,
            [
                "",
                "notes",
                "notes/activity",
                "notes/new",
                "notes/new/dir",
                "notes/work"
            ]
        );
    }

    /// G907: an observed footprint is met only by a file it read or a directory it listed whose
    /// entries change; a glob, by its literal prefix, as before.
    #[test]
    fn an_observed_check_is_met_only_by_what_it_read_or_listed() {
        let own = |paths: &[&str], listings: &[&str]| Own {
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
            listings: listings.iter().map(|dir| (*dir).to_owned()).collect(),
        };
        let seen = Observed {
            read: ["src/lib.rs".to_owned()].into(),
            listed: ["notes".to_owned()].into(),
        };
        let reads = Reads {
            globs: vec!["src/b.rs".to_owned()],
            lists: Vec::new(),
            observed: vec![std::sync::Arc::new(seen)],
        };
        assert!(!reads.meets(&own(&["notes/work/a.md"], &[])));
        assert!(!reads.meets(&own(&["notes/work/b.md"], &["notes/work"])));
        assert!(reads.meets(&own(&["notes/new/b.md"], &["notes/new", "notes"])));
        assert!(reads.meets(&own(&["src/lib.rs"], &[])));
        assert!(reads.meets(&own(&["src/b.rs"], &[])));
        let whole = Reads {
            lists: vec![vec!["**".to_owned()]],
            ..Reads::default()
        };
        assert!(whole.meets(&own(&["notes/work/a.md"], &[])));
        let tree = Reads {
            lists: vec![vec!["**".to_owned(), "!notes/**".to_owned()]],
            ..Reads::default()
        };
        assert!(!tree.meets(&own(&["notes/work/a.md"], &["notes/work"])));
        assert!(tree.meets(&own(&["src/b.rs", "notes/work/a.md"], &[])));
        assert!(!Reads::default().meets(&own(&["notes/work/a.md"], &["notes"])));
    }

    /// G500: an ordered list reads a path as `globs_match` matches it, its includes widened to
    /// their literal prefixes: a `!` exclusion clears what it matches, and a later include takes
    /// a path back.
    #[test]
    fn a_list_reads_no_path_its_exclusion_drops() {
        let list = |globs: &[&str]| {
            globs
                .iter()
                .map(|glob| (*glob).to_owned())
                .collect::<Vec<_>>()
        };
        let tree = list(&["**", "!docs/**"]);
        assert!(list_reads(&tree, "crates/a.rs"));
        assert!(list_reads(&tree, ".bay/check.sh"));
        assert!(!list_reads(&tree, "docs/x.md"));
        let back = list(&["**", "!docs/**", "docs/README.md"]);
        assert!(list_reads(&back, "docs/README.md"));
        assert!(!list_reads(&back, "docs/x.md"));
        // An include reads more than it matches; an exclusion clears no more than it matches.
        assert!(list_reads(&list(&["src/*.rs"]), "src/a/b.md"));
        assert!(list_reads(&list(&["**", "!src/*.rs"]), "src/a/b.rs"));
        assert!(!list_reads(&list(&["!**"]), "src/a.rs"));
        assert!(!list_reads(&[], "src/a.rs"));
    }
}
