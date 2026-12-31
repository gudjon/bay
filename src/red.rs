//! G244: a red trunk is owned until it is fixed, undone or quarantined (the pilot-gaps analysis
//! of 2026-10-20).
//!
//! A post-publication check (`stage = "post"`, G91) judges a landing after it is on trunk. When
//! the newest answer of such a check on trunk is a `product_failure`, trunk is **red** on that
//! check's paths (its `when_paths`, read with their `!` exclusions, or every path), and the
//! landing that broke it owns it. It is derived from the records on each read, never stored:
//!
//! - Over the newest `[red] window` first-parent commits (`.bay/config.toml` at trunk, default
//!   [`DEFAULT_WINDOW`]), the newest commit with an answered record of the check decides. A
//!   pass there, or above it, is green. N-20: the window is the landing line of those commits
//!   ([`crate::trunkline`]): a bay landing an outside merge pushed off the first-parent line is
//!   judged at that merge, so its suspect range and culprit still name it.
//! - NEW-6: a check no commit in the window answers is never green. When the window is full,
//!   its answer, if any, is older than the window: it is `pending_beyond_window`. When the window
//!   holds all of trunk and a landing in it requires the check, it is `pending`. Either is listed
//!   as [`Pending`], apart from the red checks: unknown, not a failure, so it refuses no landing.
//!   G598: when no landing of a full window requires the check, the line past it, down to the
//!   reach, decides: nothing is owed when its newest answer there passed, or when no landing
//!   since the one that added the check required it.
//! - A red check names its `suspect` range ([`Suspect`]): the newest pass older than the failure,
//!   the first failure after it, and the landings in between, on the check's paths or not (a
//!   cause can sit in a file the check does not list).
//! - B5: when the window holds no pass, the range reads on past it, down to `[red] reach`
//!   first-parent commits of main (default [`DEFAULT_REACH`], never less than the window), for
//!   the newest pass. With none there, `last_passed` is `null` and `searched` says how many main
//!   commits it read: never a guessed range end.
//! - Culprit finding: when the newest pass sits right below the first failure, one landing is
//!   left in the range, and the evidence names it. That landing is the `culprit`, with the
//!   answers `tested` from the pass up to the newest failure, and it owns the red in place of
//!   the newest failure. A post producer, or an executor with `[runner] bisect_post`
//!   (`crate::bisect`), narrows the range by recording runs on its midpoints.
//! - G622 (seen 2026-10-31: a check's fix was named the culprit of the red it fixed):
//!   a first failure that changed the check itself was judged with its first parent's check
//!   (G91), so it is never the culprit ([`Suspect::judged_old`]); its row says the next landing
//!   on the check's paths judges the new check.
//! - G947 (seen 2026-11-27: a merge added a unit to a post check, its own run passed
//!   under the old check, and the next merge, a change to one document, was named the culprit of
//!   the new unit's failure and undone): a pass judged with another definition of the check than
//!   the first failure says nothing of the check that failed. The walk to a pass ends at the
//!   newest merge between them that changed the check, as at the one that added it (G584): that
//!   merge owns the red ([`Suspect::changed`]), and the run of no change on it
//!   judges it with the new check.
//! - G1147 (seen 2026-12-12: a merge changed every check's adapter, the
//!   new check failed on it, and the red called itself the check's own, while the merge that
//!   broke the code sat below it): when the new check failed on the merge that changed it and
//!   merges lie between it and the pass of the old check, a run of the old check on its tree
//!   decides ([`Suspect::old_unrun`]). A failure there is a failure of the check that passed
//!   below, so the range is the merges that check judged, and a culprit among them owns the red.
//! - G627 (seen 2026-11-02: a canary merge and a card merge were each named the
//!   culprit of a flaky test's failure): with a footprint, the check reads only its read set.
//!   When the same check judged the pass and the first failure right above it, and the read set
//!   holds the same bytes in both trees, the check ran on the same input twice and answered two
//!   ways: that merge is no cause, so it is not the culprit ([`Suspect::same_read`]), and the
//!   row says the check is flaky or its environment failed.
//! - G1014 (seen 2026-12-02: one runner's post run passed a check and
//!   the next landing's run, on the other runner of its environment, failed it; the merge
//!   between them was a likely culprit, though the check had failed on that runner alone): when
//!   no producer that passed the check at the pass also failed it at the first failure right
//!   above it, two producers answered two trees, and their machines may differ where the merge
//!   does not. That merge is not the culprit ([`Suspect::apart`]); a runner of a producer that
//!   failed runs the check once at the pass (`crate::bisect`). A pass there names the culprit as
//!   before; a failure there is its machine's.
//! - Without a culprit, the owner (the newest failure) and the first failure are
//!   only where the check was seen failing, never a proven cause; each red row's `say` says
//!   which ([`Red::say`]).
//! - G568, E36 (seen 2026-10-29): a landing newer than the newest failure whose
//!   `Fixes:` or `Reverts:` names a merge the red names (the owner, a landing of the suspect
//!   range, or one the check was seen failing on since; [`Red::answered_by`]), or whose
//!   `Supersedes:` names one of the red's own names (G977, [`RepairNames`]), answers the red:
//!   the check is then [`PENDING_FIX`] until a run at or after that landing answers it, never
//!   green before. G1240: through a `Supersedes:` or a landing of the suspect range, the landing
//!   is the red's fix only when it changed a file on the red's paths or the check. A fix older
//!   than the newest failure landed before a run that still failed, so it answers nothing. A
//!   quarantine of the check at trunk clears it. E35: while it is `pending_fix`, the check holds
//!   the changes on its paths as a red does ([`holding`]): a fix may answer one failure of several.
//!   G572: a repair of another red passes it ([`blocking`]).
//! - G1197 (seen 2026-12-16): a landing newer than the newest failure that answers
//!   `flaky`, where no run failed a unit the failing landings failed, answers the check as a
//!   pass does ([`Answers::flaky_pass`]). A flake on a unit the red failed
//!   answers nothing: the check waits for a run that passes.
//!   Without a culprit the owner moves to each newer failure, so the red row names one stable
//!   name for `--fixes` ([`Red::fixes`]: the first failure).
//! - G584 (seen 2026-10-30: a check that never passed read back to the reach, 545 s
//!   a judgement, and named the newest failure): the walk to a pass stops at the landing whose
//!   base policy lists other post checks and not this one, the landing that added the check
//!   ([`Suspect::added`]). With no pass after it, that landing owns the red, and `--fixes` names
//!   it: the check never passed, so the cause is the check, its setup, or a merge since.
//! - (A load-run finding: a post check failed on its first runs, after the merge that
//!   broke it, so its range had no good end, and no culprit or undo came): with no pass, the
//!   range's base, the landing that added the check or the oldest landing read, answers as a
//!   run of no change on it, judged by its own policy ([`Answers::on_itself`]; `crate::bisect`
//!   runs it). A pass there is the range's good end. A failure at the landing that added the
//!   check, or at main's first landing, makes the red the check's own ([`Suspect::base_failed`]):
//!   no merge since is its cause, and none is named.
//! - G944 (a load measurement, 2026-11-27: batches landed on a red main, and once
//!   the reach no longer held the pass below the culprit a bisect had named, the red lost its
//!   culprit, its owner went to the newest failure, and later bisects said the red was the
//!   check's own): a failure at the oldest landing read, when main goes on below it, says only
//!   that the cause is older. The walk reads on past the reach, twice as deep each time, up to
//!   [`crate::config::MAX_RED_WINDOW`], until a pass, the landing that added the check, or main's
//!   first landing. The judgement after it reads its line as deep at once, with the landings since
//!   ([`Judged::read_on`]), so the pin follows the red as main grows.
//!
//! While red or `pending_fix`, a candidate that touches those paths runs the check before its
//! merge, judged against main (G677); a change that names a merge the red names in `--fixes`, an
//! undo of it, or a superseding change does not, and it runs ahead of the line.
//!
//! G195: `bay status --since` judges from what its cursor carries ([`Judged`]): how each check
//! was decided, at which trunk, under which evidence tips and registry. It reads the answers of
//! the landings after that trunk and of those whose note moved (one `diff-tree` per moved
//! producer ref), so its Git work grows with what changed, not with the window. Two reads are
//! bounded by the window instead: while a check is red, its suspect range reads back to its
//! last pass (B5: down to the reach); and while no landing answers a check in a window that
//! holds all of trunk, the landings are read until one requires it. S4: a runner's next
//! judgement keeps the answers of every landing it read, past the window too, whose notes did
//! not move, so a read back to a far pass is paid once per runner, not once per head.
//!
//! G677 (decided 2026-11-07, "merge unless worse"): a red check holds no change and no place
//! in line; a change on its paths runs it before its merge, judged against main
//! (`crate::publish`, `crate::policy::Policy::judging_red`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::git::Git;
use crate::registry::Registry;

/// How many first-parent trunk commits a red judgement reads back unless `[red] window` says.
pub const DEFAULT_WINDOW: usize = 50;

/// How many first-parent main commits a red check whose window holds no pass reads back for its
/// last pass unless `[red] reach` says (B5): five default windows, about half a day of a main
/// that takes 500 merges a day. Each commit past the window costs one
/// read of its evidence notes, paid only while a red check has no pass in its window, and once
/// per runner process (S4).
pub const DEFAULT_REACH: usize = 250;

/// The [`Pending`] state of a check whose answer, if any, is older than the window.
pub const PENDING_BEYOND_WINDOW: &str = "pending_beyond_window";

/// The [`Pending`] state of a check no landing answered yet, the window holding all of trunk.
pub const PENDING: &str = "pending";

/// G568: the [`Pending`] state of a red check a landing newer than its newest failure answers
/// ([`Red::answered_by`]), until a run at or after that landing answers it.
pub const PENDING_FIX: &str = "pending_fix";

/// The longest check id a sentence names ([`shown_check`]).
const MAX_SHOWN_CHECK: usize = 64;

/// R13: the check id a sentence for a person may name: at most [`MAX_SHOWN_CHECK`] characters
/// of `[A-Za-z0-9._:/-]`, else `None`, and the sentence says "a post check" instead.
#[must_use]
pub fn shown_check(check: &str) -> Option<&str> {
    (!check.is_empty()
        && check.len() <= MAX_SHOWN_CHECK
        && check
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte)))
    .then_some(check)
}

/// How many first-parent commits of `trunk` a red judgement and the unattributed scan read
/// back: `[red] window` in the config committed at `trunk`.
///
/// # Errors
///
/// The committed config cannot be read or does not parse: the window is then unknown.
pub fn window(git: &Git, trunk: &str) -> Result<usize, String> {
    Ok(crate::config::Config::at(git, trunk)?.red_window())
}

/// `[red] window` and `[red] reach` (B5) in the config committed at `trunk`, read once.
fn bounds(git: &Git, trunk: &str) -> Result<(usize, usize), String> {
    let config = crate::config::Config::at(git, trunk)?;
    Ok((config.red_window(), config.red_reach()))
}

/// Trunk red on one post-publication check. A `bay status --since` cursor carries the red checks it saw
/// in this shape (G244b).
// Each bool is a fact judged on its own read; one enum would not hold two at once.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Red {
    pub check: String,
    pub environment: String,
    /// The check's `when_paths`; `None` means every path.
    pub paths: Option<Vec<String>>,
    /// The landing whose post check failed.
    pub landing: String,
    /// That landing's `Change-Id`, when it has one.
    pub change: Option<String>,
    /// Where the failure came in, for a bisect. Judged on each read, never carried in a
    /// cursor: `None` there.
    #[serde(skip)]
    pub suspect: Option<Suspect>,
    /// E35: the landing that answers this red, whose run, or a newer one, decides: the check is
    /// [`PENDING_FIX`], and it holds the changes on its paths as a red does ([`holding`]).
    /// Judged on each read, never carried in a cursor.
    #[serde(skip)]
    pub fix: Option<Mark>,
    /// G576: whether the newest failure changed the check itself, its policy entry or an
    /// adapter file. A post run judges a landing with its first parent's check (G91), so its post
    /// run judged it with the old one. A run of the new check on it, under its own
    /// policy, judges the new one ([`crate::bisect`]); a pass there answers the check, and the
    /// red clears. Judged on each read, never carried in a cursor.
    #[serde(skip)]
    pub changed_check: bool,
    /// With `changed_check`, a run of the new check on the newest failure, under its
    /// own policy, failed as well. Judged on each read, never carried in a cursor.
    #[serde(skip)]
    pub new_check_failed: bool,
    /// The [`Red::fix`] changed the check itself, so its own post run judges it with
    /// the old check (G91). Judged on each read, never carried in a cursor.
    #[serde(skip)]
    pub fix_changed_check: bool,
    /// G1145: the check says `holds = false`: the red is told and shown, holds no change
    /// ([`holding`]), and no runner undoes its culprit (`crate::red_undo`). Judged on each
    /// read, never carried in a cursor.
    #[serde(skip)]
    pub told_only: bool,
}

/// NEW-6: the landings one of which broke a red post check, so an operator can bisect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspect {
    /// The newest landing older than the failure whose answer is a pass; `None` when none down
    /// to the reach answers so (B5), and the range then runs to the oldest landing read.
    /// A landing that answers `flaky` is this red's pass when no run there failed a
    /// unit the red's failing landings failed ([`Suspect::passed_units`]). Or the
    /// range's base, when a run of no change on it passed there ([`Suspect::base_failed`]).
    pub passed: Option<Mark>,
    /// When `passed` answers `flaky`, the units the red's failing landings failed,
    /// none of which failed there; `None` when `passed` answers `pass`.
    pub passed_units: Option<Vec<String>>,
    /// The oldest landing after `passed` whose answer is a `product_failure`.
    pub failed: Mark,
    /// The landings after `passed` up to and including `failed`, oldest first.
    pub landings: Vec<Mark>,
    /// E36: the landings after `failed` up to and including `newest_failed`, oldest first,
    /// where the check was seen failing or did not run; empty when `failed` is the newest.
    pub failing: Vec<Mark>,
    /// The newest landing whose answer is a `product_failure`: the one that decides the red.
    /// Its failing record names the units a post run asks to run again (`crate::bisect`, G540).
    pub newest_failed: Mark,
    /// The one landing the evidence leaves, when the pass sits right below the first failure.
    pub culprit: Option<Culprit>,
    /// B5: with no pass found, how many first-parent commits of main were read back for one;
    /// `None` when `passed` or `added` names where the walk stopped.
    pub searched: Option<usize>,
    /// G584: with no pass found, the landing that added the check: its base policy lists other
    /// post checks and not this one. G947: or the landing that changed it, under a pass of the
    /// old check ([`Suspect::changed`]). It owns the red, and the range ends at it. `None` once a
    /// run of no change on it passed, which makes it `passed`.
    pub added: Option<Mark>,
    /// G947: `added` changed the check rather than added it: the pass below it was judged with
    /// another definition of the check than the failures above it.
    pub changed: bool,
    /// G622: the landing right above the pass, when it changed the check itself. Its post run
    /// judged it with its first parent's check (G91), so no run proves it the cause: it is not
    /// the culprit, and the next landing on the check's paths judges the new check.
    pub judged_old: Option<Mark>,
    /// G627: the first failure, right above the pass, when the same check judged both runs and
    /// its read set holds the same bytes in both trees ([`same_read`]). The check answered two
    /// ways on one input, so the landing is not the culprit.
    pub same_read: Option<Mark>,
    /// With no pass found, the range's base when the check failed there as well:
    /// the landing that added it (`added`), or main's first landing (G944: a failure at the
    /// oldest landing read, with main going on below it, reads on past it). A run there is a change
    /// of nothing on it, under its own policy (`crate::bisect`), so no merge since caused the
    /// failure: the red is the check's own, and no culprit is named.
    pub base_failed: Option<Mark>,
    /// G1147 (seen 2026-12-12: a merge changed every check's adapter, a
    /// Go check failed above it, a run of the new check on it failed as well, and the red called
    /// itself the check's own, while the merge that broke the Go code sat below it): with
    /// `changed` and `base_failed`, the merge that changed the check, when merges lie between it
    /// and the pass of the old check and no run of the old check on its tree decides (its post
    /// run did not run the check, say). A run of the old check there (`crate::bisect`, a bisect
    /// step: its first parent's policy, its own tree) does: a failure there is a failure of the
    /// check that passed below, so the range moves below the change to the merges that check
    /// judged, and the bisect names the cause among them; a pass there leaves the red with the
    /// change.
    pub old_unrun: Option<Mark>,
    /// G1014: the producers of the pass and of the first failure right above it, when they share
    /// none: two machines answered two trees, so the first failure is not proven the culprit.
    pub apart: Option<Apart>,
    /// G1202: the newest landing the walk read past that answered the check with a pass, with the
    /// units the red's failing landings failed that no run there passed: a check that picks its
    /// units by the changed paths ran others there, so it is no pass of them.
    pub unran: Option<Unran>,
    /// G1256: the newest landing the walk read past where the check failed on other units, with
    /// the units that failed there: another red's cause, and no run there passed each unit this
    /// red fails, so it is neither a failure nor a pass of them.
    pub other_failed: Option<Unran>,
}

/// G1202: a pass a red's walk read past ([`Suspect::unran`]), or G1256 a failure of other units
/// ([`Suspect::other_failed`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unran {
    pub mark: Mark,
    /// The units the red fails that no run there passed, or the other units that failed there.
    pub units: Vec<String>,
}

impl Unran {
    fn to_json(&self) -> Value {
        json!({
            "landing": self.mark.landing,
            "change": self.mark.change,
            "units": self.units,
        })
    }
}

/// G1256: what an older failure of a check says of the units a red fails
/// ([`Answers::older_failure`]).
enum OlderFailure {
    /// It failed one of them, or a failure names no unit: it is the red's.
    Same,
    /// It failed none of them, and its runs passed each: it is their pass.
    Passed,
    /// It failed these other units, and no run there passed each of them.
    Other(Vec<String>),
}

/// G1014: who answered a red's pass and its first failure right above it, when no producer did
/// both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apart {
    /// The producers whose records passed the check at the pass.
    pub passed_by: Vec<String>,
    /// The producers whose records failed it at the first failure.
    pub failed_by: Vec<String>,
}

/// The landing that broke a red post check, as its evidence pins it: the newest pass is its
/// first parent on trunk, and it failed. It owns the red.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Culprit {
    pub mark: Mark,
    /// The answered landings from the pass up to the newest failure, oldest first.
    pub tested: Vec<Tested>,
}

/// One answered landing of a [`Culprit`]'s range, with its combined state (`pass`,
/// `product_failure`, `flaky` or `unknown`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tested {
    pub mark: Mark,
    pub verdict: String,
}

impl Culprit {
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "landing": self.mark.landing,
            "change": self.mark.change,
            "tested": self.tested.iter().map(|tested| json!({
                "landing": tested.mark.landing,
                "change": tested.mark.change,
                "verdict": tested.verdict,
            })).collect::<Vec<_>>(),
        })
    }
}

/// A landing named in a [`Suspect`] range: its commit and its `Change-Id`, when it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub landing: String,
    pub change: Option<String>,
}

impl Mark {
    fn of(landing: &Landing) -> Self {
        Self {
            landing: landing.commit.clone(),
            change: landing.change.clone(),
        }
    }

    fn to_json(&self) -> Value {
        json!({"landing": self.landing, "change": self.change})
    }

    /// How a sentence names it: its change, else its commit, short.
    pub(crate) fn named(&self) -> String {
        match &self.change {
            Some(change) => format!("change {change}"),
            None => format!("merge {}", &self.landing[..self.landing.len().min(12)]),
        }
    }
}

impl Suspect {
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "last_passed": self.passed.as_ref().map(Mark::to_json),
            "passed_units": self.passed_units,
            "first_failed": self.failed.to_json(),
            "landings": self.landings.iter().map(Mark::to_json).collect::<Vec<_>>(),
            "failing": self.failing.iter().map(Mark::to_json).collect::<Vec<_>>(),
            "searched": self.searched,
            "check_added": self.added.as_ref().filter(|_| !self.changed).map(Mark::to_json),
            "check_changed": self.added.as_ref().filter(|_| self.changed).map(Mark::to_json),
            "judged_old": self.judged_old.as_ref().map(Mark::to_json),
            "same_read": self.same_read.as_ref().map(Mark::to_json),
            "base_failed": self.base_failed.as_ref().map(Mark::to_json),
            "old_check_unrun": self.old_unrun.as_ref().map(Mark::to_json),
            "apart": self.apart.as_ref().map(|apart| json!({
                "passed_by": apart.passed_by,
                "failed_by": apart.failed_by,
            })),
            "unran": self.unran.as_ref().map(Unran::to_json),
            "other_failed": self.other_failed.as_ref().map(Unran::to_json),
        })
    }
}

/// NEW-6: a post check trunk is neither red nor green on: no landing in the window answers it.
/// `state` is [`PENDING_BEYOND_WINDOW`], [`PENDING`] or [`PENDING_FIX`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub check: String,
    pub environment: String,
    /// The check's `when_paths`; `None` means every path.
    pub paths: Option<Vec<String>>,
    pub state: &'static str,
    /// The window judged, and its oldest landing.
    pub window: usize,
    pub oldest: Option<String>,
    /// [`PENDING_FIX`]: the landing that answers the red, whose run, or a newer one, decides.
    pub fix: Option<Mark>,
}

impl Pending {
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({"check": self.check, "environment": self.environment, "paths": self.paths,
            "state": self.state, "window": self.window, "oldest": self.oldest,
            "fix": self.fix.as_ref().map(Mark::to_json)})
    }
}

/// What a red judgement of trunk found: the red checks, and those no landing in the window
/// answers. A pending check is never read as green.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Judgement {
    pub red: Vec<Red>,
    pub pending: Vec<Pending>,
    /// E35: the red checks a fix answers whose run has not passed yet ([`PENDING_FIX`], each
    /// also in `pending`, with its fix in [`Red::fix`]). They hold the changes on their paths.
    pub fixing: Vec<Red>,
}

impl Judgement {
    /// The red checks and the pending ones, as `detail.red` and `detail.red_pending`.
    #[must_use]
    pub fn to_json(&self) -> (Value, Value) {
        (
            self.red.iter().map(Red::to_json).collect(),
            self.pending.iter().map(Pending::to_json).collect(),
        )
    }
}

impl Red {
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({"check": self.check, "environment": self.environment, "paths": self.paths,
            "landing": self.landing, "change": self.change,
            "suspect": self.suspect.as_ref().map(Suspect::to_json),
            "culprit": self.culprit().map(Culprit::to_json),
            "fixes": self.fixes(),
            "fix": self.fix.as_ref().map(Mark::to_json),
            "changed_check": self.changed_check,
            "holds": !self.told_only,
            "say": self.say()})
    }

    /// (Seen 2026-10-28: a red row named a change the check never
    /// judged, and readers took it as the cause): what the row's owner is, in one plain
    /// sentence. A culprit is a proven cause: the check passed right below it and failed on it.
    /// Without one, the owner and the first failure are only where the check was seen failing,
    /// and the cause is any merge of the range, on the check's paths or not. `None` for a red a
    /// cursor carries, which holds no range.
    /// G1145: a red that holds no change says so last.
    #[must_use]
    pub fn say(&self) -> Option<String> {
        let said = self.said()?;
        Some(if self.told_only {
            format!(
                "{said} Its check says holds = false: it holds no change, and no runner undoes it."
            )
        } else {
            said
        })
    }

    /// [`Red::say`], before G1145's sentence.
    fn said(&self) -> Option<String> {
        let suspect = self.suspect.as_ref()?;
        let check = &self.check;
        if let Some(fix) = &self.fix {
            let old = if self.fix_changed_check {
                " It changed the check itself, so its own post run uses the old check; if that \
                 run fails, one run of the new check on it, by a runner with bisect_post, or the \
                 post run of the next merge on the check's paths decides."
            } else {
                ""
            };
            return Some(format!(
                "{check}: {} fixes it, and its run has not passed yet; until one passes, changes \
                 on the check's paths run it before they merge.{old}",
                fix.named()
            ));
        }
        let said = self.seen(suspect);
        // G622: the sentence of a landing judged with the old check already names the step.
        if !self.changed_check || suspect.judged_old.as_ref() == Some(&suspect.newest_failed) {
            return Some(said);
        }
        let newest = suspect.newest_failed.named();
        Some(if self.new_check_failed {
            format!(
                "{said} Its newest failure, {newest}, changed the check itself, and a run of the \
                 new check on it failed as well: fix the check or the code it judges, and land \
                 the fix with --fixes {check}."
            )
        } else {
            format!(
                "{said} Its newest failure, {newest}, changed the check itself, so its post run \
                 used the old check: a post run judges a merge with the check of the merge before \
                 it. One run of the new check on it, by a runner with bisect_post, or the post \
                 run of one change landed with --fixes {check} judges the new check."
            )
        })
    }

    /// [`Red::seen`] of a red whose first failure changed the check, with a pass of the old one
    /// right below it (G622): `old`, its post run, judged it with the old check.
    fn judged_old(&self, suspect: &Suspect, old: &Mark) -> String {
        let check = &self.check;
        let next = if *old != suspect.newest_failed {
            format!(
                "the new check failed at {}, so the cause is {} or a merge after it",
                suspect.newest_failed.named(),
                old.named()
            )
        } else if self.new_check_failed {
            format!(
                "a run of the new check on it failed as well: fix the check or the code it \
                 judges, and land the fix with --fixes {check}"
            )
        } else {
            format!(
                "one run of the new check on it, by a runner with bisect_post, or the post run \
                 of the next merge on the check's paths judges the new check: land one change \
                 with --fixes {check}"
            )
        };
        format!(
            "{check}: {} changed the check itself, and its post run judged it with the check of \
             the merge before it, so it is named no cause; {next}.",
            old.named()
        )
    }

    /// [`Red::say`] of a red no fix answers: where the check was seen failing, and what the
    /// evidence says of the cause.
    fn seen(&self, suspect: &Suspect) -> String {
        let check = &self.check;
        if let Some(culprit) = &suspect.culprit {
            return match &suspect.passed_units {
                Some(units)
                    if culprit
                        .tested
                        .first()
                        .is_some_and(|tested| tested.verdict == "product_failure") =>
                {
                    format!(
                        "{check}: {} broke it; on the merge before it the check failed on other \
                         units and passed {}, which fail on it.",
                        culprit.mark.named(),
                        units.join(", ")
                    )
                }
                Some(units) => format!(
                    "{check}: {} broke it; on the merge before it the check was flaky, but no run \
                     there failed {}, which fail on it.",
                    culprit.mark.named(),
                    units.join(", ")
                ),
                None => format!(
                    "{check}: {} broke it; the check passed on the merge before it and failed on \
                     it.",
                    culprit.mark.named()
                ),
            };
        }
        if let Some(old) = &suspect.judged_old {
            return self.judged_old(suspect, old);
        }
        if let (Some(same), Some(passed)) = (&suspect.same_read, &suspect.passed) {
            return format!(
                "{check}: it passed at {} and failed at {}, and the same check read the same \
                 files in both, so that merge is no cause: the check is flaky or its environment \
                 failed; fix the flaky test, and its next run on main clears the red.",
                passed.named(),
                same.named()
            );
        }
        if let (Some(apart), Some(passed)) = (&suspect.apart, &suspect.passed) {
            return format!(
                "{check}: it passed at {} on {} and failed at {} on {}, and no producer ran both, \
                 so that merge is not proven the cause: a runner of {} with bisect_post runs the \
                 check once at {}; a pass there names the cause, and a failure there is its \
                 machine's, which then leaves the check to the others for a day.",
                passed.named(),
                apart.passed_by.join(", "),
                suspect.failed.named(),
                apart.failed_by.join(", "),
                apart.failed_by.join(" or "),
                passed.named()
            );
        }
        let seen = if suspect.failed == suspect.newest_failed {
            format!("seen failing at {}", suspect.failed.named())
        } else {
            format!(
                "seen failing at {} first and at {} last",
                suspect.failed.named(),
                suspect.newest_failed.named()
            )
        };
        let cause = Self::cause(suspect);
        let unran = suspect.unran.as_ref().map_or_else(String::new, |unran| {
            format!(
                "; the check passed at {}, but no run there passed {}, so bay read past that pass",
                unran.mark.named(),
                few(&unran.units)
            )
        });
        let other = suspect
            .other_failed
            .as_ref()
            .map_or_else(String::new, |other| {
                format!(
                    "; the check failed at {} on {} alone, another cause, so bay read past it",
                    other.mark.named(),
                    few(&other.units)
                )
            });
        format!(
            "{check}: {seen}, which is where it failed, not a proven cause; {cause}{unran}{other}."
        )
    }

    /// What the evidence of [`Self::seen`]'s red says of its cause, when it pins no culprit.
    fn cause(suspect: &Suspect) -> String {
        match (&suspect.passed, &suspect.added, &suspect.base_failed) {
            (Some(passed), _, _) => format!(
                "the cause is one of the {} merges after its last pass{} at {}, on its paths or \
                 not",
                suspect.landings.len(),
                suspect
                    .passed_units
                    .as_ref()
                    .map(|units| format!(" of {}", units.join(", ")))
                    .unwrap_or_default(),
                passed.named()
            ),
            (None, Some(added), Some(_)) if suspect.changed && suspect.old_unrun.is_some() => {
                format!(
                    "{} changed the check, and the pass below it ran the old check; a run of the \
                     new check there failed as well, and the old check has not run there: a \
                     runner with bisect_post runs it there, and a failure there moves the cause \
                     to the merges below it, while a pass makes the red the check's own",
                    added.named()
                )
            }
            (None, Some(added), Some(_)) if suspect.changed => format!(
                "{} changed the check, and the pass below it ran the old check; a run of the new \
                 check there failed as well, so the red is the check's own, not a merge's: fix \
                 the check or its setup, and its next run on main clears the red",
                added.named()
            ),
            (None, Some(added), Some(_)) => format!(
                "a run where {} added it to the policy failed as well, so the red is the check's \
                 own, not a merge's: fix the check or its setup, and its next run on main clears \
                 the red",
                added.named()
            ),
            (None, None, Some(base)) => format!(
                "a run at {}, main's first merge, failed as well, so the red is the check's own, \
                 not a merge's: fix the check or its setup, and its next run on main clears the red",
                base.named()
            ),
            (None, Some(added), None) if suspect.changed => format!(
                "{} changed the check, and the pass below it ran the old check, so that merge \
                 owns the red: the new check has not passed since, and the cause is the new \
                 check, its setup, or a merge since, on its paths or not",
                added.named()
            ),
            (None, Some(added), None) => format!(
                "it has not passed since {} added it to the policy, so that merge owns the red: \
                 the cause is the check itself, its setup, or a merge since, on its paths or not",
                added.named()
            ),
            (None, None, None) => format!(
                "no merge of the newest {} on main passed it, so bay cannot narrow the cause",
                suspect.searched.unwrap_or_default()
            ),
        }
    }

    /// The landing the evidence pins as the one that broke the check, when it pins one.
    #[must_use]
    pub fn culprit(&self) -> Option<&Culprit> {
        self.suspect
            .as_ref()
            .and_then(|suspect| suspect.culprit.as_ref())
    }

    /// Whether the red's last pass is its failing units' alone ([`Suspect::passed_units`]): the
    /// check itself did not pass there, so what is told of the red never says it did (G1256).
    #[must_use]
    pub(crate) fn passed_by_units(&self) -> bool {
        self.suspect
            .as_ref()
            .is_some_and(|suspect| suspect.passed_units.is_some())
    }

    /// Whether a change that names `names` answers this red: its `Fixes:` and `Reverts:` name the
    /// owning change, a landing of its suspect range, or one the check was seen failing on since
    /// ([`Suspect::failing`]), or its `Supersedes:` names one of the red's own names (G977,
    /// [`RepairNames`]). Fleet findings: with no culprit pinned
    /// the owner is the newest failure, the landing the check last ran on, so it moves with each
    /// run; three fixes naming the first failure (2026-10-28), then one naming the owner of an
    /// hour before (E36, 2026-10-29), waited behind the red they were written to clear. They
    /// may also name the check itself (`start --fixes <check>`): the one name that never moves,
    /// when a pass between failures starts a new red (an intermittent check, 2026-10-29). It
    /// lets a change through; the landing a red names its fix is `fix_of`'s (E68).
    #[must_use]
    pub fn answered_by(&self, names: &RepairNames) -> bool {
        let claims = |name: &String| names.claimed.contains(name);
        let range = self.suspect.iter().flat_map(|suspect| {
            suspect
                .landings
                .iter()
                .chain(&suspect.failing)
                .filter_map(|mark| mark.change.as_ref())
        });
        claims(&self.check)
            || self.change.iter().chain(range).any(claims)
            || self.followed_by(names)
    }

    /// E68: whether `names` name this red alone: its check, its owning change or its fix name
    /// ([`Red::fixes`]). A landing of the suspect range is not one of them, nor one it was seen
    /// failing on since: the range of another red can hold it too, and its first failure or
    /// owner can be one (seen 2026-10-30: the fix of one red, naming that red's
    /// first failure, was named the fix of a second red that had only failed on it as well).
    /// Only its `Fixes:` and `Reverts:` count here; a `Supersedes:` is [`Red::followed_by`].
    fn named_by(&self, names: &RepairNames) -> bool {
        self.own_name(|name| names.claimed.contains(name))
    }

    /// G977: whether the `Supersedes:` of `names` names one of this red's own names. That name
    /// claims no repair. G1240 (seen 2026-12-17: the next generation of an intent,
    /// a web app change, was named the fix of a test check that had failed on the intent's last
    /// landing, a change to another service): the landing is the red's fix only when it changed
    /// a file on the red's paths or changed the check (`fix_of`).
    fn followed_by(&self, names: &RepairNames) -> bool {
        self.own_name(|name| names.follows.contains(name))
    }

    /// Whether `named` holds for one of this red's own names: its check, its owning change or
    /// its fix name ([`Red::fixes`]).
    fn own_name(&self, named: impl Fn(&String) -> bool) -> bool {
        named(&self.check) || self.change.iter().chain(self.fixes()).any(named)
    }

    /// E36: the one name a fix gives in `--fixes`, stable while the red stands: the landing
    /// that added a check that never passed (G584) or changed it (G947), else the first failure
    /// (the culprit, when the evidence pins one), else the owning change. The owner moves to each
    /// newer failure while neither pins it.
    #[must_use]
    pub fn fixes(&self) -> Option<&String> {
        self.suspect
            .as_ref()
            .and_then(|suspect| {
                let added = suspect.added.as_ref().and_then(|mark| mark.change.as_ref());
                added.or(suspect.failed.change.as_ref())
            })
            .or(self.change.as_ref())
    }

    /// Whether this is the same red as `other`: the same check, owned by the same landing. Its
    /// paths may differ, after a policy edit.
    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        self.check == other.check
            && self.environment == other.environment
            && self.landing == other.landing
    }

    /// Whether a change touching `changed` lands on this red: one of them is on the check's
    /// paths, read as its `when_paths` are (G500: a path they exclude is off the red).
    #[must_use]
    pub fn covers(&self, changed: &[String]) -> bool {
        match &self.paths {
            None => !changed.is_empty(),
            Some(globs) => changed
                .iter()
                .any(|path| crate::policy::globs_match(globs, path)),
        }
    }
}

/// One first-parent commit of trunk, with its tree and the changes its lineage trailers name.
struct Landing {
    commit: String,
    tree: String,
    change: Option<String>,
    names: RepairNames,
}

/// What a change names as repaired (G244). G977 (seen 2026-11-28: from 15:17 to 16:19
/// six changes ran as repairs of a red main from their own places, past heads under checks of
/// 49 and 34 minutes, and those heads were checked again four times and three times; each was the
/// next generation of an intent whose last change had landed while main was red). `claimed`: the
/// changes its `Fixes:` and `Reverts:` name, which its agent chose (`start --fixes`, an undo),
/// so they may name any merge a red names ([`Red::answered_by`]). `follows`: the changes its
/// `Supersedes:` names, which `bay start` gives the next generation of an intent itself (G293,
/// G272): that name claims no repair, so it answers a red only as one of the red's own names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepairNames {
    /// `Fixes:` and `Reverts:`.
    pub claimed: Vec<String>,
    /// `Supersedes:`.
    pub follows: Vec<String>,
}

impl RepairNames {
    /// Whether the change names no change it fixes, reverts or supersedes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.claimed.is_empty() && self.follows.is_empty()
    }
}

/// G195: what a red judgement of `trunk` decided, carried in a `bay status --since` cursor so that the
/// next judgement reads only what moved since: the landings after `trunk`, and those whose
/// evidence note changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Judged {
    /// The trunk commit judged.
    pub trunk: String,
    /// The tip of each producer's evidence notes ref then, by producer.
    pub evidence: BTreeMap<String, String>,
    /// The registry commit the records were counted under, with its mode under `signing =
    /// "approvals"` ([`Registry::judged_key`], N-21); `None` when bay ran unsigned.
    pub registry: Option<String>,
    /// How each post check judged was decided.
    pub decided: Vec<Decided>,
    /// The `[red] window` it was judged over (a review: a judgement from the last one
    /// read only the landings after its trunk, so a window grown since never read the older ones
    /// and missed a red there for the life of the process). A cursor written before it reads as
    /// 0 and is judged in full once.
    #[serde(default)]
    pub window: usize,
    /// G944: how many first-parent commits of main its line read when a red check's walk to its
    /// last pass went past `[red] reach`; 0 when none did. The judgement after it reads its line
    /// that deep at once, with the landings since. A cursor written before it reads as 0.
    #[serde(default)]
    pub read_on: usize,
}

/// The newest landing in the window whose answer to one post check is a pass or a
/// `product_failure`, which decides the check; `landing` is `None` when no landing did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decided {
    pub check: String,
    pub environment: String,
    pub landing: Option<String>,
    /// Whether the deciding answer is a `product_failure`.
    pub failed: bool,
}

/// What may answer differently since a [`Judged`]: the newest `new` landings of the window,
/// and the landings on `trees`, whose notes moved.
struct Moved {
    new: usize,
    trees: HashSet<String>,
}

/// The last judgement [`judged`] made in this process, for the next judgement to start from.
struct Last {
    /// Main's tip, the registry and the evidence tips it judged.
    key: String,
    /// What it found.
    judgement: Judgement,
    /// What decided it.
    judged: Option<Judged>,
    /// S4: the post answers it read, by landing commit ([`Answered`]).
    answers: Answered,
    /// G628: the first time an answer it read waits for a rerun until ([`rerun_due`]): from
    /// then on, the same tips are judged again.
    due: Option<u64>,
}

impl Last {
    fn new(key: String, judgement: Judgement, judged: Option<Judged>, answers: Answered) -> Self {
        let due = answers.values().filter_map(|rows| rerun_due(rows)).min();
        Self {
            key,
            judgement,
            judged,
            answers,
            due,
        }
    }

    /// Whether this judgement still stands for the tips `key` at Unix time `now`: the same tips,
    /// and no answer it read waits for a rerun due by `now` (G628). A runner judges again and
    /// again in one process; without the time, a rerun that never answers would leave its red
    /// closed until main or a note moved.
    fn stands(&self, key: &str, now: u64) -> bool {
        self.key == key && self.due.is_none_or(|due| now < due)
    }
}

/// S4: the post answers a judgement read, by landing commit. A landing's answers change only
/// when the notes of its tree move (they are a function of its commit, its tree's records and
/// the registry), so the next judgement reads again only the landings whose notes moved, and
/// those newer than the last one judged.
type Answered = std::collections::HashMap<String, Vec<Value>>;

/// G628: the first time a row of `rows` waits for a rerun until ([`crate::publish::RERUN_DUE`]).
fn rerun_due(rows: &[Value]) -> Option<u64> {
    rows.iter()
        .filter_map(|row| row[crate::publish::RERUN_DUE].as_str())
        .filter_map(crate::clock::unix_of)
        .min()
}

/// The red checks of `trunk` (G244). A pending check is not among them: it refuses nothing.
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn red(git: &Git, trunk: &str, registry: Option<&Registry>) -> Result<Vec<Red>, String> {
    Ok(judged(git, trunk, registry)?.red)
}

/// E35 (seen 2026-10-29): the checks of `trunk` that hold the changes on their
/// paths: the red ones, and those a fix answers whose run has not passed yet ([`PENDING_FIX`]).
/// Before, a fix's landing let every change on the check's paths land unchecked until the next
/// run, though the fix answered one failure of seven. A change that names the red still runs.
/// G1145: a check that says `holds = false` holds none ([`Red::told_only`]).
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn holding(git: &Git, trunk: &str, registry: Option<&Registry>) -> Result<Vec<Red>, String> {
    let mut reds = standing(git, trunk, registry)?;
    reds.retain(|red| !red.told_only);
    Ok(reds)
}

/// [`holding`], for a read that only shows them (`bay status`): it starts from the judgement the
/// last status of this repository saved, and saves its own ([`shown`]).
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn holding_shown(
    git: &Git,
    trunk: &str,
    registry: Option<&Registry>,
) -> Result<Vec<Red>, String> {
    let judgement = shown(git, trunk, registry)?;
    let mut reds: Vec<Red> = judgement.red.into_iter().chain(judgement.fixing).collect();
    reds.retain(|red| !red.told_only);
    Ok(reds)
}

/// The red checks of `trunk` and those a fix answers whose run has not passed yet, whether they
/// hold changes or not ([`holding`]): what a runner runs first on each new tip, and asks the
/// failing units of, so a fix of any of them clears it (G1145).
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn standing(git: &Git, trunk: &str, registry: Option<&Registry>) -> Result<Vec<Red>, String> {
    let judgement = judged(git, trunk, registry)?;
    Ok(judgement.red.into_iter().chain(judgement.fixing).collect())
}

/// G244: whether a change that names `names` (its `Fixes:`, `Reverts:` and `Supersedes:`)
/// repairs a red post check of `trunk` ([`Red::answered_by`]), so it runs and lands from its own
/// place, ahead of the line. The runner (`crate::publish`) and the host's hook (`crate::hook`)
/// judge by this one rule: a host that judged by fewer names refused the repair the runner ran.
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn repairs(
    git: &Git,
    trunk: &str,
    registry: Option<&Registry>,
    names: &RepairNames,
) -> Result<bool, String> {
    if names.is_empty() {
        return Ok(false);
    }
    Ok(holding(git, trunk, registry)?
        .iter()
        .any(|red| red.answered_by(names)))
}

/// The ones of `reds`, the holding checks of trunk ([`holding`]), that hold a change changing
/// `changed` whose `Fixes:`, `Reverts:` and `Supersedes:` name `names`: each covers a path it
/// changes, and it does not answer it ([`Red::answered_by`]). G572 (seen 2026-10-29: a fix for one
/// check waited behind a scripts check, whose own fix was on main and waited only for its run, and
/// that run waited for a worker): a repair, a change that answers one of `reds`, also passes a
/// check that is [`PENDING_FIX`]. That check's fix is on main already; only its run decides, and
/// the repair runs ahead of the line, so it never waits for it. A change that repairs nothing still
/// waits (E35).
#[must_use]
pub fn blocking<'a>(reds: &'a [Red], changed: &[String], names: &RepairNames) -> Vec<&'a Red> {
    let repair = reds.iter().any(|red| red.answered_by(names));
    reds.iter()
        .filter(|red| red.covers(changed) && !red.answered_by(names))
        .filter(|red| !(repair && red.fix.is_some()))
        .collect()
}

/// The red and the pending checks of `trunk`, as [`state`] judges them, judged once per main tip,
/// registry and evidence in this process, each judgement starting from the last ([`judge`]).
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn judged(git: &Git, trunk: &str, registry: Option<&Registry>) -> Result<Judgement, String> {
    judged_from(git, trunk, registry, false)
}

/// [`judged`], for a read that only shows the judgement (`bay status`): the first judgement of
/// a process starts from the last one a status of this repository saved, and each saves its
/// own (G606, seen 2026-10-31: each status judged the whole window again, 9 s of a
/// 42 s status). A runner never reads it: what gates a merge, it judges from its own reads.
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn shown(git: &Git, trunk: &str, registry: Option<&Registry>) -> Result<Judgement, String> {
    judged_from(git, trunk, registry, true)
}

/// [`judged`]; when `shared`, starting from and saving the judgement of [`SAVED_FILE`].
fn judged_from(
    git: &Git,
    trunk: &str,
    registry: Option<&Registry>,
    shared: bool,
) -> Result<Judgement, String> {
    // G430 (seen 2026-10-28): judged once per main tip, registry and evidence in this
    // process. Every head's turn judged the whole window from scratch, five to twelve minutes a
    // head on a loaded box with a window of 250, though nothing it reads had changed since the
    // head before. A new record moves an evidence tip, so it is judged again.
    // (Seen 2026-10-28: the head's `red` step was its largest, p50 78 s,
    // p90 157 s, because on a busy line main or a note moves before almost every head): the next
    // judgement starts from the last one ([`judge`], G195), so it reads only what moved. The post
    // work shares it, so a pass judges main once, for its heads and its post checks.
    // S4 (a fleet measurement, 2026-10-28, bay 0.5.40-0.5.42: a merging head's `red` step took
    // 69-185 s, median 76 s, on 8 of 14 merges, half of its time to main): from the last one, a
    // judgement still read every landing back to a red check's last pass, and every landing again
    // when the deciding one stopped deciding, each a read of every evidence ref. It reads only
    // the landings whose answers can differ now ([`Answered`]).
    static LAST: std::sync::Mutex<Option<Last>> = std::sync::Mutex::new(None);
    // The registry as the judgement counts it: its commit and, under `signing = "approvals"`,
    // its mode (N-21), so a mode switch at the same commit is never served the old judgement.
    let key = format!(
        "{trunk} {} {:?}",
        registry.map(Registry::judged_key).unwrap_or_default(),
        evidence_tips(git)?
    );
    let (before, answers) = match LAST.lock() {
        Ok(mut last) => match last.as_mut() {
            Some(last) if last.stands(&key, crate::evidence::reader_now()) => {
                return Ok(last.judgement.clone());
            }
            Some(last) => (last.judged.clone(), std::mem::take(&mut last.answers)),
            None if shared => saved(git).map_or((None, Answered::new()), |saved| {
                (Some(saved.judged), saved.answers)
            }),
            None => (None, Answered::new()),
        },
        Err(_) => (None, Answered::new()),
    };
    let (judgement, judged, answers) = judge_from(git, trunk, registry, before.as_ref(), &answers)?;
    if shared && let Some(judged) = &judged {
        save(git, judged, &answers);
    }
    if let Ok(mut last) = LAST.lock() {
        *last = Some(Last::new(key, judgement.clone(), judged, answers));
    }
    Ok(judgement)
}

/// G606: the file, in the repository's common directory, that holds the last judgement a status
/// made, for the next status to start from ([`shown`]).
const SAVED_FILE: &str = "red-judged.json";

/// G1258: after how many seconds a partial [`SAVED_FILE`] is one its writer left: a live one is
/// renamed within seconds.
const PARTIAL_S: u64 = 3600;

/// G606: a judgement as a status saved it: what decided it and the answers it read, by the bay
/// that read them. Another bay's answers may differ, so it reads none of them.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    bay: String,
    judged: Judged,
    answers: Answered,
}

/// The judgement of [`SAVED_FILE`], when this bay saved it and it reads.
fn saved(git: &Git) -> Option<Saved> {
    let common = git.common_dir().ok()?;
    let text = std::fs::read_to_string(Path::new(&common).join("bay").join(SAVED_FILE)).ok()?;
    serde_json::from_str::<Saved>(&text)
        .ok()
        .filter(|saved| saved.bay == crate::version::BAY)
}

/// Saves `judged` and its `answers` to [`SAVED_FILE`], whole or not at all. A status that
/// cannot save it judges as before.
fn save(git: &Git, judged: &Judged, answers: &Answered) {
    let Ok(common) = git.common_dir() else {
        return;
    };
    let saved = Saved {
        bay: crate::version::BAY.to_owned(),
        judged: judged.clone(),
        answers: answers.clone(),
    };
    let Ok(text) = serde_json::to_string(&saved) else {
        return;
    };
    let dir = Path::new(&common).join("bay");
    let partial = dir.join(format!("{SAVED_FILE}.{}.tmp", std::process::id()));
    let written = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&partial, text))
        .and_then(|()| crate::durable::rename(&partial, dir.join(SAVED_FILE)));
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    remove_partials(&dir);
}

/// G1258 (seen 2026-12-21: 16 partial judgements of up to 0.8 MB stood in one store
/// for weeks): removes each file a [`save`] stopped in the middle left in `dir`, one
/// [`PARTIAL_S`] old. Best effort.
fn remove_partials(dir: &Path) {
    let prefix = format!("{SAVED_FILE}.");
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let left = name
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix)?.strip_suffix(".tmp"))
            .is_some();
        let old = || {
            entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age.as_secs() >= PARTIAL_S)
        };
        if left && old() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// G592 (seen 2026-10-30: two heads' `red` steps took 2209 s and 2213 s side by
/// side, where the step's p50 is 3 s, and no record said whether the judgement took the time,
/// or what it read): what one judgement cost, for a runner's journal ([`last_cost`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    /// Its whole seconds.
    pub seconds: u64,
    /// How many landings' answers it read (S4), past the window too.
    pub read: usize,
    /// Whether it started from no earlier judgement.
    pub full: bool,
    /// Whether it read past the window (B5).
    pub past: bool,
    /// How many other judgements this process ran when it began or ended, the more of the two.
    pub beside: usize,
    /// The whole seconds its thread ran on a CPU, and waited for one, as Linux counts them
    /// (`/proc/thread-self/schedstat`); `None` where that cannot be read. A git process it
    /// started counts in neither.
    pub sched: Option<(u64, u64)>,
}

impl Cost {
    /// The journal's words for it.
    #[must_use]
    pub fn said(&self) -> String {
        let from = if self.full {
            "in full"
        } else {
            "from the last judgement"
        };
        let past = if self.past {
            ", past the window too"
        } else {
            ""
        };
        let sched = self.sched.map_or_else(String::new, |(ran, waited)| {
            format!("; its thread ran {ran}s and waited {waited}s for a CPU")
        });
        format!(
            "red judgement took {}s: it read {} landings {from}{past}; {} other judgements ran beside it{sched}",
            self.seconds, self.read, self.beside
        )
    }
}

thread_local! {
    /// The cost of the last judgement this thread made, until [`last_cost`] takes it.
    static COST: std::cell::Cell<Option<Cost>> = const { std::cell::Cell::new(None) };
}

/// How many judgements this process runs now (G592).
static JUDGING: AtomicUsize = AtomicUsize::new(0);

/// One judgement counted in [`JUDGING`] while it lives.
struct Judging;

impl Judging {
    /// The count raised, and how many other judgements ran when it was.
    fn begin() -> (Self, usize) {
        (Self, JUDGING.fetch_add(1, Ordering::SeqCst))
    }
}

impl Drop for Judging {
    fn drop(&mut self) {
        JUDGING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What the last judgement this thread made cost, once: it says `None` again until the thread
/// judges again. A judgement [`judged`] serves from its cache costs nothing and sets none.
#[must_use]
pub fn last_cost() -> Option<Cost> {
    COST.with(std::cell::Cell::take)
}

/// This thread's nanoseconds on a CPU and waiting for one so far, where Linux counts them.
fn schedstat() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    let mut fields = text.split_whitespace().map(str::parse::<u64>);
    Some((fields.next()?.ok()?, fields.next()?.ok()?))
}

/// A test build writes a line to the file `BAY_TEST_RED_TRACE` names for each judgement
/// [`judge`] makes (G430): `<trunk> read <n> in full`, or `<trunk> read <n> from <trunk>` when it
/// started from an earlier one; `<n>` is how many landings' answers it read (S4). A
/// release build never reads the variable.
use crate::version::TEST_HOOKS;

/// The [`TEST_HOOKS`] trace line of one judgement of `trunk` that read the answers of `read`
/// landings, from `before` when it started from that one.
fn trace(trunk: &str, before: Option<&Judged>, read: usize) {
    if TEST_HOOKS && let Some(path) = std::env::var_os("BAY_TEST_RED_TRACE") {
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = match before {
                Some(before) => writeln!(file, "{trunk} read {read} from {}", before.trunk),
                None => writeln!(file, "{trunk} read {read} in full"),
            };
        }
    }
}

/// The red and the pending checks of `trunk` (G244, NEW-6).
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn state(git: &Git, trunk: &str, registry: Option<&Registry>) -> Result<Judgement, String> {
    let Some(policy) = post_policy(git, trunk)? else {
        return Ok(Judgement::default());
    };
    let (window, reach) = bounds(git, trunk)?;
    let line = line(git, trunk, window)?;
    let unread = vec![None; line.landings.len()];
    let past = Past::new(trunk, reach, 0, None);
    let answers = Answers::new(git, registry, line, unread, past);
    Ok(decide(&policy, window, None, answers)?.0)
}

/// The red and pending checks of `trunk`, as [`state`] judges them, and what decided them
/// (`None` when the policy has no post check). Given `before`, a judgement of an earlier trunk, it
/// reads the answers only of the landings after `before.trunk` and of those whose notes moved since
/// (G195), so its cost grows with what changed, not with the window. It judges in full when
/// `before` cannot say: trunk left it behind the window or rewrote it, the registry moved, a
/// producer's ref went away, or the landing that decided a check no longer answers it.
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn judge(
    git: &Git,
    trunk: &str,
    registry: Option<&Registry>,
    before: Option<&Judged>,
) -> Result<(Judgement, Option<Judged>), String> {
    let (judgement, judged, _) = judge_from(git, trunk, registry, before, &Answered::new())?;
    Ok((judgement, judged))
}

/// [`judge`], given `answers`, the post answers the judgement `before` read: those of a
/// landing whose notes did not move since stand, unread (S4). With what this judgement read.
fn judge_from(
    git: &Git,
    trunk: &str,
    registry: Option<&Registry>,
    before: Option<&Judged>,
    answers: &Answered,
) -> Result<(Judgement, Option<Judged>, Answered), String> {
    let Some(policy) = post_policy(git, trunk)? else {
        return Ok((Judgement::default(), None, Answered::new()));
    };
    let began = std::time::Instant::now();
    let sched = schedstat();
    let (_judging, others) = Judging::begin();
    let (window, reach) = bounds(git, trunk)?;
    // The tips before the answers: a record written in between reads as moved next time.
    let evidence = evidence_tips(git)?;
    let line = line(git, trunk, window)?;
    let now = crate::evidence::reader_now();
    let known = before.and_then(|before| {
        moved(git, before, &evidence, registry, &line.landings, window).map(|mut moved| {
            // G628: an answer that waited for a rerun due by now is read again, as if its notes
            // moved: past that time the failure is its answer.
            moved.trees.extend(
                line.landings
                    .iter()
                    .filter(|landing| {
                        answers
                            .get(&landing.commit)
                            .and_then(|rows| rerun_due(rows))
                            .is_some_and(|due| due <= now)
                    })
                    .map(|landing| landing.tree.clone()),
            );
            (before, moved)
        })
    });
    // S4: only under a judgement `moved` can compare with (the same registry, window and
    // producers), and only for a landing it judged whose notes did not move.
    let carried: Vec<Option<Vec<Value>>> = line
        .landings
        .iter()
        .enumerate()
        .map(|(at, landing)| {
            known
                .as_ref()
                .filter(|(_, moved)| at >= moved.new && !moved.trees.contains(&landing.tree))
                .and_then(|_| answers.get(&landing.commit).cloned())
        })
        .collect();
    // B5: the landings past the window are older than any new one, so only their notes decide.
    // G944: a judgement that read past the reach for a red is read as deep, with the landings
    // since.
    let deep = known.as_ref().map_or(0, |(before, moved)| {
        if before.read_on == 0 {
            0
        } else {
            before.read_on + moved.new
        }
    });
    let past = Past::new(
        trunk,
        reach,
        deep,
        known.as_ref().map(|(_, moved)| (answers, &moved.trees)),
    );
    let (judgement, decided, read) = decide(
        &policy,
        window,
        known.as_ref(),
        Answers::new(git, registry, line, carried, past),
    )?;
    trace(trunk, known.as_ref().map(|(before, _)| *before), read.read);
    let read_on = if read.past.beyond { read.line.depth } else { 0 };
    let sched = sched
        .zip(schedstat())
        .map(|((ran, waited), (ran_now, waited_now))| {
            let seconds = |from: u64, to: u64| to.saturating_sub(from) / 1_000_000_000;
            (seconds(ran, ran_now), seconds(waited, waited_now))
        });
    let cost = Cost {
        seconds: began.elapsed().as_secs(),
        read: read.read,
        full: known.is_none(),
        past: read.past.read,
        beside: others.max(JUDGING.load(Ordering::SeqCst).saturating_sub(1)),
        sched,
    };
    COST.with(|last| last.set(Some(cost)));
    let answers = read
        .line
        .landings
        .into_iter()
        .zip(read.rows)
        .filter_map(|(landing, rows)| Some((landing.commit, rows?)))
        .collect();
    Ok((
        judgement,
        Some(Judged {
            trunk: trunk.to_owned(),
            evidence,
            registry: registry.map(Registry::judged_key),
            decided,
            window,
            read_on,
        }),
        answers,
    ))
}

/// The policy at `trunk`, when it has a post check.
/// G926: the newest landing at which every post check is green ([`green_tip`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GreenTip {
    pub commit: String,
    pub change: Option<String>,
    /// How many landings of the window sit above it.
    pub above: usize,
}

impl GreenTip {
    fn at(landing: &Landing, above: usize) -> Self {
        Self {
            commit: landing.commit.clone(),
            change: landing.change.clone(),
            above,
        }
    }
}

/// G926 (a pre-deploy gate: a promotion takes the newest tip whose post checks all passed, so
/// it never picks a red tip): the newest landing of `trunk`'s window at which every post check
/// of the policy at `trunk` is green ([`Answers::green_at`]), or `None` when no landing of the
/// window is. A red, a pending or a flaky answer, or a landing that requires a check it has not
/// answered, is never green, unless a newer landing's run answers that check with a pass, as
/// `bay status` reads it (G1132, [`Answers::newer_answer`]). A quarantined check is not judged.
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn green_tip(
    git: &Git,
    trunk: &str,
    registry: Option<&Registry>,
) -> Result<Option<GreenTip>, String> {
    let (landings, green) = greenest(git, trunk, registry)?;
    Ok(green.map(|at| GreenTip::at(&landings[at], at)))
}

/// S4 (a ref budget cuts a change soon after it lands): the changes of `trunk`'s window that
/// landed above its green tip ([`green_tip`]), whose post checks are not all green yet, so a red
/// judgement may still name one of them: every change of the window when none of its landings is
/// green, and none under a policy with no post check.
///
/// # Errors
///
/// A git fault, or a committed config bay cannot read.
pub fn owed(
    git: &Git,
    trunk: &str,
    registry: Option<&Registry>,
) -> Result<BTreeSet<String>, String> {
    let (landings, green) = greenest(git, trunk, registry)?;
    let above = green.unwrap_or(landings.len());
    Ok(landings
        .into_iter()
        .take(above)
        .filter_map(|landing| landing.change)
        .collect())
}

/// What [`green_tip`] reads: the landings of `trunk`'s window, newest first, and the place of the
/// newest green one among them. Under a policy with no post check, the newest is green.
fn greenest(
    git: &Git,
    trunk: &str,
    registry: Option<&Registry>,
) -> Result<(Vec<Landing>, Option<usize>), String> {
    let (window, reach) = bounds(git, trunk)?;
    let mut line = line(git, trunk, window)?;
    let Some(policy) = post_policy(git, trunk)? else {
        line.landings.truncate(line.window);
        let green = (!line.landings.is_empty()).then_some(0);
        return Ok((line.landings, green));
    };
    // Each post check that is not quarantined, with its interval (G1133).
    let posts: Vec<(&crate::policy::ManifestEntry, Option<u64>)> = policy
        .post
        .iter()
        .filter_map(|post| {
            let id = crate::evidence::CheckId::new(&post.id, &post.environment);
            policy
                .check(&id)
                .filter(|entry| !policy.is_quarantined(entry))
                .map(|entry| (post, entry.every_s))
        })
        .collect();
    let unread = vec![None; line.landings.len()];
    let past = Past::new(trunk, reach, 0, None);
    let mut answers = Answers::new(git, registry, line, unread, past);
    let mut green = None;
    'landings: for at in 0..answers.line.window {
        for (post, every) in &posts {
            if !answers.green_at(at, post, *every)? {
                continue 'landings;
            }
        }
        green = Some(at);
        break;
    }
    let mut landings = answers.line.landings;
    landings.truncate(answers.line.window);
    Ok((landings, green))
}

/// G1195 (a target whose `requires` names a post check found no commit promotable: a runner
/// runs a post check on main's newest tip only, over every path changed since its last run
/// (G439), and a check with an interval once per interval (G1133), so most landings hold no
/// answer of their own): the post checks of `trunk` judged at a landing of its line as
/// [`green_tip`] judges them ([`Answers::green_at`]), for a promotion target
/// ([`crate::target`]). Each landing's answers are read once, however many ask.
pub struct GreenLine<'a> {
    answers: Answers<'a>,
    /// The policy at `trunk`, when it has a post check.
    policy: Option<crate::policy::Policy>,
    /// Each landing's place on the line, by commit.
    places: BTreeMap<String, usize>,
}

impl<'a> GreenLine<'a> {
    /// The landings of `trunk`'s newest `depth` first-parent commits, at most `[red] reach`
    /// (B5) of them, or `[red] window` when that is more.
    ///
    /// # Errors
    ///
    /// A git fault, or a committed config bay cannot read.
    pub fn new(
        git: &'a Git,
        trunk: &'a str,
        registry: Option<&'a Registry>,
        depth: usize,
    ) -> Result<Self, String> {
        let (window, reach) = bounds(git, trunk)?;
        let line = line(git, trunk, window.max(depth.min(reach)))?;
        let places = line
            .landings
            .iter()
            .enumerate()
            .map(|(at, landing)| (landing.commit.clone(), at))
            .collect();
        let policy = post_policy(git, trunk)?;
        let unread = vec![None; line.landings.len()];
        let past = Past::new(trunk, reach, 0, None);
        Ok(Self {
            answers: Answers::new(git, registry, line, unread, past),
            policy,
            places,
        })
    }

    /// Whether the post check `id` in `environment` is green at the landing `commit`: `None`
    /// when `commit` is no landing of the line read, or the policy at the trunk holds no such
    /// post check, or quarantines it.
    ///
    /// # Errors
    ///
    /// A git fault, or a note bay cannot read.
    pub fn green(
        &mut self,
        commit: &str,
        id: &str,
        environment: &str,
    ) -> Result<Option<bool>, String> {
        let Some(&at) = self.places.get(commit) else {
            return Ok(None);
        };
        let Some(policy) = &self.policy else {
            return Ok(None);
        };
        let Some(post) = policy
            .post
            .iter()
            .find(|post| post.id == id && post.environment == environment)
        else {
            return Ok(None);
        };
        let check = crate::evidence::CheckId::new(id, environment);
        let Some(entry) = policy
            .check(&check)
            .filter(|entry| !policy.is_quarantined(entry))
        else {
            return Ok(None);
        };
        self.answers.green_at(at, post, entry.every_s).map(Some)
    }

    /// The post checks the green tip reads: those of the policy at the trunk that it does not
    /// quarantine, as `(id, environment)`, in its order.
    #[must_use]
    pub fn posts(&self) -> Vec<(String, String)> {
        let Some(policy) = &self.policy else {
            return Vec::new();
        };
        policy
            .post
            .iter()
            .filter(|post| {
                let check = crate::evidence::CheckId::new(&post.id, &post.environment);
                policy
                    .check(&check)
                    .is_some_and(|entry| !policy.is_quarantined(entry))
            })
            .map(|post| (post.id.clone(), post.environment.clone()))
            .collect()
    }
}

/// G1133: when `commit`, a landing of main, landed: its commit time, in Unix seconds; `None`
/// when bay cannot read it. The runner's interval and the green-tip read both count from it.
pub(crate) fn landed_at(git: &Git, commit: &str) -> Option<u64> {
    git.run(&["log", "-1", "--format=%ct", commit])
        .ok()
        .and_then(|time| time.trim().parse().ok())
}

fn post_policy(git: &Git, trunk: &str) -> Result<Option<crate::policy::Policy>, String> {
    match crate::policy::load_at(git, trunk) {
        Ok(Some(policy)) if !policy.post.is_empty() => Ok(Some(policy)),
        Ok(_) | Err(crate::policy::LoadError::Invalid(_)) => Ok(None),
        Err(crate::policy::LoadError::Git(why)) => Err(why),
    }
}

/// The red and pending checks over `answers`' landings, the landing line of the newest `window`
/// first-parent commits of trunk, and how each check was decided. With `known`, a check `known`
/// decided is judged from what moved; any other check is judged over the window. With the
/// answers, read and kept, after the judgement.
fn decide<'a>(
    policy: &crate::policy::Policy,
    window: usize,
    known: Option<&(&Judged, Moved)>,
    mut answers: Answers<'a>,
) -> Result<(Judgement, Vec<Decided>, Answers<'a>), String> {
    let mut out = Judgement::default();
    let mut decided = Vec::new();
    for post in &policy.post {
        let id = crate::evidence::CheckId::new(&post.id, &post.environment);
        let Some(entry) = policy.check(&id) else {
            continue;
        };
        if policy.is_quarantined(entry) {
            continue;
        }
        let carried = known.and_then(|(before, moved)| {
            before
                .decided
                .iter()
                .find(|then| then.check == post.id && then.environment == post.environment)
                .map(|then| (then, moved))
        });
        let answer = match carried {
            Some((then, moved)) => answers.since(post, then, moved)?,
            None => answers.newest(post)?,
        };
        // A failure of the newest answer, a merge that changed the check, was a run
        // of the old check; a run of the new check on it answers in its place.
        let new_check = match answer {
            Some((at, true)) => answers.new_check(at, post)?,
            _ => NewCheck::Same,
        };
        let answer = match (answer, new_check) {
            (Some((at, true)), NewCheck::Ran(false)) => Some((at, false)),
            (answer, _) => answer,
        };
        // G1197: a newer landing flaky on units no failing landing failed passed theirs, and
        // answers the check as a pass does.
        let answer = match answer {
            Some((at, true)) => answers
                .flaky_pass(post, at)?
                .map_or(answer, |pass| Some((pass, false))),
            _ => answer,
        };
        decided.push(Decided {
            check: post.id.clone(),
            environment: post.environment.clone(),
            landing: answer.map(|(at, _)| answers.line.landings[at].commit.clone()),
            failed: answer.is_some_and(|(_, failed)| failed),
        });
        let Some((at, failed)) = answer else {
            // NEW-6: no answer in the window is never green.
            if let Some(state) = answers.unanswered(post)? {
                out.pending.push(Pending {
                    check: post.id.clone(),
                    environment: post.environment.clone(),
                    paths: entry.when_paths.clone(),
                    state,
                    window,
                    oldest: answers.line.landings[..answers.line.window]
                        .last()
                        .map(|landing| landing.commit.clone()),
                    fix: None,
                });
            }
            continue;
        };
        if !failed {
            continue;
        }
        // The culprit, when the evidence pins one, owns the red in place of the newest failure.
        let (suspect, owner) = answers.suspect(post, at)?;
        let landings = &answers.line.landings;
        let red = Red {
            check: post.id.clone(),
            environment: post.environment.clone(),
            paths: entry.when_paths.clone(),
            landing: landings[owner].commit.clone(),
            change: landings[owner].change.clone(),
            suspect: Some(suspect),
            fix: None,
            changed_check: new_check != NewCheck::Same,
            new_check_failed: new_check == NewCheck::Ran(true),
            fix_changed_check: false,
            told_only: !entry.holds_changes(),
        };
        // G568: only a landing newer than the newest failure answers it, and the check is
        // pending until a run at or after that landing answers, never green before.
        let fix = fix_of(answers.git, &red, &landings[..at], post);
        if let Some(fix) = fix {
            let fix_changed_check = changed_check(answers.git, &fix.commit, post);
            let fix = Mark::of(fix);
            out.pending.push(Pending {
                check: red.check.clone(),
                environment: red.environment.clone(),
                paths: red.paths.clone(),
                state: PENDING_FIX,
                window,
                oldest: landings[..answers.line.window]
                    .last()
                    .map(|landing| landing.commit.clone()),
                fix: Some(fix.clone()),
            });
            // E35: until that run passes, it holds the changes on its paths.
            out.fixing.push(Red {
                fix: Some(fix),
                fix_changed_check,
                ..red
            });
            continue;
        }
        out.red.push(red);
    }
    Ok((out, decided, answers))
}

/// How a run of the new check answers a landing of a red's line ([`Answers::new_check`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NewCheck {
    /// The landing did not change the check.
    Same,
    /// It changed the check, and no run of the new one on it decides.
    Unrun,
    /// It changed the check, and a run of the new one on it failed (`true`) or passed.
    Ran(bool),
}

/// G576 (seen 2026-10-29: a change fixed a records lint, its own post run failed
/// on the old lint, and three seats read the red as the fix not working): whether `landing`
/// changed check `post`, its definition digest (the policy entry and each adapter file's
/// object) differing from its first parent's. `false` when either policy cannot be read: it
/// adds a sentence to the red, and keeps a first failure from being named its culprit (G622),
/// and never decides a red.
fn changed_check(git: &Git, landing: &str, post: &crate::policy::ManifestEntry) -> bool {
    let Some(parent) = first_parent(git, landing) else {
        return false;
    };
    match (check_at(git, landing, post), check_at(git, &parent, post)) {
        (Some((now, _)), Some((then, _))) => now != then,
        _ => false,
    }
}

/// Whether landed `(commit, tree)` changed post check `check` in `environment`
/// ([`changed_check`]) and a run of the new check on it passed, so a failure of its post run,
/// which its first parent's check judged (G91), is no failure of the check main has now. The one
/// rule for a red ([`Answers::new_check`]) and for the rows of the change itself
/// ([`crate::publish::post_checks_on_trunk`]).
///
/// # Errors
///
/// A git fault, or an unreadable note.
pub(crate) fn new_check_passed(
    git: &Git,
    (commit, tree): (&str, &str),
    registry: Option<&crate::registry::Registry>,
    row: &Value,
) -> Result<bool, String> {
    let Some(policy) = crate::policy::load_at(git, commit).ok().flatten() else {
        return Ok(false);
    };
    let post = policy
        .post
        .iter()
        .find(|post| row["check"] == post.id && row["environment"] == post.environment);
    if !post.is_some_and(|post| changed_check(git, commit, post)) {
        return Ok(false);
    }
    Ok(crate::publish::own_answers(git, commit, tree, registry)?
        .iter()
        .find(|own| own["check"] == row["check"] && own["environment"] == row["environment"])
        .is_some_and(|own| decided(own["state"].as_str()) == Some(false)))
}

/// `commit`'s first parent, when it has one.
fn first_parent(git: &Git, commit: &str) -> Option<String> {
    git.run(&["rev-parse", "--verify", "--quiet", &format!("{commit}^1")])
        .ok()
        .map(|parent| parent.trim().to_owned())
}

/// Post check `post` in the policy at `commit`, when it lists it: its definition digest, and
/// its read set when it declares a footprint.
fn check_at(
    git: &Git,
    commit: &str,
    post: &crate::policy::ManifestEntry,
) -> Option<(String, Option<Vec<String>>)> {
    let policy = crate::policy::load_at(git, commit).ok().flatten()?;
    let digest = policy
        .post
        .iter()
        .find(|entry| entry.id == post.id && entry.environment == post.environment)?
        .definition_digest
        .clone();
    let read = policy
        .check(&crate::evidence::CheckId::new(&post.id, &post.environment))
        .and_then(|entry| entry.read_set().map(<[String]>::to_vec));
    Some((digest, read))
}

/// G627: whether the post runs of `post` at `passed` and at `failed` read one input. Each run
/// is judged with its landing's first parent's check (G91): both checks are one definition, it
/// declares a footprint, and its read set holds the same bytes in both landings' trees
/// ([`crate::throughput::read_digest`]). Any fault reading it answers `false`: the evidence
/// then pins the culprit as before.
fn same_read(git: &Git, passed: &str, failed: &str, post: &crate::policy::ManifestEntry) -> bool {
    let judged = |landing: &str| check_at(git, &first_parent(git, landing)?, post);
    let (Some((then, _)), Some((now, Some(read)))) = (judged(passed), judged(failed)) else {
        return false;
    };
    let digest = |landing: &str| crate::throughput::read_digest(git, landing, &read).ok();
    then == now && matches!((digest(passed), digest(failed)), (Some(a), Some(b)) if a == b)
}

/// E68 (seen 2026-10-30: the fix of one red was named the fix of two more, since
/// their suspect ranges held the merge its `Fixes:` named): the fix of `red` among `later`, the
/// landings newer than its newest failure, the oldest first. A landing that names the red alone
/// ([`Red::named_by`]) is its fix, and one whose `Supersedes:` names one of its own names
/// ([`Red::followed_by`], G1240) when it changed a file on the red's paths or changed the check;
/// else one that names a landing of its suspect range or one it was seen failing on since, on
/// the same test. Admission is [`Red::answered_by`] still: a change it lets through lands, named
/// the fix or not.
fn fix_of<'l>(
    git: &Git,
    red: &Red,
    later: &'l [Landing],
    post: &crate::policy::ManifestEntry,
) -> Option<&'l Landing> {
    let touched = |landing: &Landing| {
        on_paths(git, red, &landing.commit) || changed_check(git, &landing.commit, post)
    };
    later
        .iter()
        .rev()
        .find(|landing| {
            red.named_by(&landing.names) || (red.followed_by(&landing.names) && touched(landing))
        })
        .or_else(|| {
            later
                .iter()
                .rev()
                .find(|landing| red.answered_by(&landing.names) && touched(landing))
        })
}

/// E68: whether `landing` changed a file on `red`'s paths against its first parent; a check
/// with no `when_paths` is on every path. `false` when Git cannot compare the two.
fn on_paths(git: &Git, red: &Red, landing: &str) -> bool {
    let Ok(paths) = crate::check::changed_paths(git, &format!("{landing}^1"), landing) else {
        return false;
    };
    paths.iter().any(|path| {
        red.paths
            .as_ref()
            .is_none_or(|globs| crate::policy::globs_match(globs, path))
    })
}

/// G1202: `units` as a sentence names them: the first three, and how many more.
fn few(units: &[String]) -> String {
    const NAMED: usize = 3;
    if units.len() <= NAMED {
        return units.join(", ");
    }
    format!(
        "{} and {} more",
        units[..NAMED].join(", "),
        units.len() - NAMED
    )
}

/// The units the failures of a post answer `row` failed; `None` when it names none.
fn units_of(row: &Value) -> Option<Vec<String>> {
    let units: Vec<String> = row[crate::publish::FAILED_UNITS]
        .as_array()?
        .iter()
        .filter_map(|unit| unit.as_str().map(str::to_owned))
        .collect();
    (!units.is_empty()).then_some(units)
}

/// What a post answer row's `state` decides: `Some(true)` for a `product_failure`, `Some(false)`
/// for a pass, `None` for anything else.
fn decided(state: Option<&str>) -> Option<bool> {
    match state {
        Some("pass") => Some(false),
        Some("product_failure") => Some(true),
        _ => None,
    }
}

/// N-20, B5: the landings a red judgement reads, newest first: the landing line of the window,
/// then, once a red check's window holds no pass, the line past it down to the reach.
struct Line {
    landings: Vec<Landing>,
    /// How many of `landings` are the window's.
    window: usize,
    /// How many first-parent commits of main `landings` covers.
    depth: usize,
    /// Whether the window read as many first-parent commits as it holds: trunk may go on
    /// below it.
    full: bool,
}

/// B5: how a red judgement reads past its window for a red check's last pass.
struct Past<'a> {
    trunk: &'a str,
    /// `[red] reach`: how many first-parent commits of main it reads back at most, unless a
    /// red's base fails there (G944, [`Answers::further`]).
    reach: usize,
    /// G944: how deep the judgement before read past the reach, with the landings since
    /// ([`Judged::read_on`]); 0 when it did not.
    carried: usize,
    /// Whether the landings past the window were read.
    read: bool,
    /// G944: whether main ended within the landings read.
    ended: bool,
    /// G944: whether a red check's walk read a landing past the reach.
    beyond: bool,
    /// S4: the answers the judgement before read, and the trees whose notes moved since; `None`
    /// when there is no judgement to keep them from.
    kept: Option<(&'a Answered, &'a HashSet<String>)>,
}

impl<'a> Past<'a> {
    fn new(
        trunk: &'a str,
        reach: usize,
        carried: usize,
        kept: Option<(&'a Answered, &'a HashSet<String>)>,
    ) -> Self {
        Self {
            trunk,
            reach,
            carried,
            read: false,
            ended: false,
            beyond: false,
            kept,
        }
    }
}

/// How many landings' answers [`Answers`] reads in one batch at most: the landing asked for
/// and the unread ones older than it, which a walk to a pass asks for next.
const READ_AHEAD: usize = 64;

/// G1348: the field of an answer row that keeps, by unit, whether a run of the check on its
/// landing passed it ([`Answers::unpassed`]). It is kept and dropped with its row: a function of the same
/// records.
const PASSED_ASKED: &str = "passed_asked";

/// The post answers of the line's landings, each read once, in batches from the one asked.
struct Answers<'a> {
    git: &'a Git,
    registry: Option<&'a Registry>,
    line: Line,
    /// Each landing's answers where they are known (S4).
    rows: Vec<Option<Vec<Value>>>,
    /// How many landings' answers were read (S4).
    read: usize,
    /// G1348: how many landings the next read of what passed a red's units takes at most: one at
    /// first, as most reds find their pass at once, then twice as many each time.
    ahead: usize,
    past: Past<'a>,
}

impl<'a> Answers<'a> {
    fn new(
        git: &'a Git,
        registry: Option<&'a Registry>,
        line: Line,
        rows: Vec<Option<Vec<Value>>>,
        past: Past<'a>,
    ) -> Self {
        Self {
            git,
            registry,
            line,
            rows,
            read: 0,
            ahead: 1,
            past,
        }
    }

    /// B5: reads the landings past the window, down to the reach, once: whether there were any.
    /// G944: as deep as the judgement before read past the reach, when that is deeper.
    fn past(&mut self) -> Result<bool, String> {
        let depth = self.past.reach.max(self.past.carried);
        if self.past.read || !self.line.full || depth <= self.line.depth {
            return Ok(false);
        }
        self.past.read = true;
        self.read_to(depth)
    }

    /// G944: reads on past the landings read, twice as deep, up to
    /// [`crate::config::MAX_RED_WINDOW`]: whether there were more; never when main ended within
    /// them.
    fn further(&mut self) -> Result<bool, String> {
        let depth = self
            .line
            .depth
            .saturating_mul(2)
            .min(crate::config::MAX_RED_WINDOW);
        if self.past.ended || !self.line.full || depth <= self.line.depth {
            return Ok(false);
        }
        self.past.read = true;
        self.read_to(depth)
    }

    /// Whether main ends within the landings read: the oldest is main's first.
    fn whole(&self) -> bool {
        self.past.ended || !self.line.full
    }

    /// Reads the landing line down to `depth` first-parent commits of main: whether there were
    /// landings past those read. A landing the judgement before read whose notes did not move
    /// keeps its answers (S4).
    fn read_to(&mut self, depth: usize) -> Result<bool, String> {
        let deeper = line(self.git, self.past.trunk, depth)?;
        let known = self.line.landings.len();
        // The window's line is the start of the deeper one: one commit, one walk.
        let commits = |landings: &[Landing]| -> Vec<String> {
            landings
                .iter()
                .map(|landing| landing.commit.clone())
                .collect()
        };
        if deeper.landings.get(..known).map(commits) != Some(commits(&self.line.landings)) {
            return Err(format!(
                "the landing line of {} read two ways",
                self.past.trunk
            ));
        }
        self.line.depth = deeper.depth;
        self.past.ended = deeper.depth < depth;
        for landing in deeper.landings.into_iter().skip(known) {
            let kept = self
                .past
                .kept
                .filter(|(_, moved)| !moved.contains(&landing.tree))
                .and_then(|(answers, _)| answers.get(&landing.commit).cloned());
            self.rows.push(kept);
            self.line.landings.push(landing);
        }
        Ok(self.line.landings.len() > known)
    }

    /// How landing `at` answers `post`: `Some(true)` for a `product_failure`, `Some(false)`
    /// for a pass, `None` when it does not decide (not answered yet, or not required of it).
    fn decides(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
    ) -> Result<Option<bool>, String> {
        Ok(decided(
            self.row(at, post)?.and_then(|row| row["state"].as_str()),
        ))
    }

    /// (Seen 2026-11-29: a fix changed its check, its own post run failed
    /// under the old one, and the red stayed until a second change named it): how a run of the
    /// new check answers `post` on landing `at`, when the landing changed the check itself
    /// ([`changed_check`]). Its post run judged it with its first parent's check (G91); a run of
    /// no change on it under its own policy ([`Self::on_itself`], run by `crate::bisect`) judges
    /// the new one.
    fn new_check(
        &self,
        at: usize,
        post: &crate::policy::ManifestEntry,
    ) -> Result<NewCheck, String> {
        if !changed_check(self.git, &self.line.landings[at].commit, post) {
            return Ok(NewCheck::Same);
        }
        Ok(self
            .on_itself(at, post)?
            .0
            .map_or(NewCheck::Unrun, NewCheck::Ran))
    }

    /// How landing `at` answers `post` as a run of no change on it, judged by the
    /// policy at the landing itself: the base of a red's range with no pass (the landing that
    /// added the check has no base policy that lists it), or a landing that changed the check
    /// ([`Self::new_check`]). `None` when no such run decides.
    fn on_itself(
        &self,
        at: usize,
        post: &crate::policy::ManifestEntry,
    ) -> Result<(Option<bool>, Option<Vec<String>>), String> {
        let landing = &self.line.landings[at];
        let rows =
            crate::publish::own_answers(self.git, &landing.commit, &landing.tree, self.registry)?;
        let row = rows
            .iter()
            .find(|row| row["check"] == post.id && row["environment"] == post.environment);
        Ok((
            decided(row.and_then(|row| row["state"].as_str())),
            row.and_then(units_of),
        ))
    }

    /// Landing `at`'s answer row of `post`, read once.
    fn row(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
    ) -> Result<Option<&Value>, String> {
        if self.rows[at].is_none() {
            // The unread landings from `at` on, older ones after it, read in one batch (a fleet
            // finding, 2026-10-29: one read a landing was six git processes, 594 for a red
            // window of 99, most of one `bay status --all`).
            let run = self.rows[at..]
                .iter()
                .take(READ_AHEAD)
                .take_while(|row| row.is_none())
                .count();
            let landings: Vec<(&str, &str)> = self.line.landings[at..at + run]
                .iter()
                .map(|landing| (landing.commit.as_str(), landing.tree.as_str()))
                .collect();
            let answers =
                crate::publish::post_answers_many(self.git, &landings, self.registry, true)?;
            self.read += run;
            for (offset, rows) in answers.into_iter().enumerate() {
                self.rows[at + offset] = Some(rows);
            }
        }
        Ok(self.rows[at].as_ref().and_then(|rows| {
            rows.iter()
                .find(|row| row["check"] == post.id && row["environment"] == post.environment)
        }))
    }

    /// G1014: who answered `post` at the pass at `pass` and at the first failure at `first`,
    /// when both rows name their producers and none passed at the one and failed at the other;
    /// `None` when a producer did both.
    fn apart(
        &mut self,
        pass: usize,
        first: usize,
        post: &crate::policy::ManifestEntry,
    ) -> Result<Option<Apart>, String> {
        let names = |row: Option<&Value>, field: &str| -> Vec<String> {
            row.and_then(|row| row[field].as_array())
                .map(|names| {
                    names
                        .iter()
                        .filter_map(|name| name.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let passed_by = names(self.row(pass, post)?, crate::publish::PASSED_BY);
        let failed_by = names(self.row(first, post)?, crate::publish::FAILED_BY);
        let shared = passed_by.iter().any(|name| failed_by.contains(name));
        Ok(
            (!passed_by.is_empty() && !failed_by.is_empty() && !shared).then_some(Apart {
                passed_by,
                failed_by,
            }),
        )
    }

    /// G947: the newest landing from `first`'s first parent down to `pass` that changed `post`
    /// (else `pass`), when the check that judged `pass` (its first parent's, G91) is not the one
    /// that judged `first`; `None` when one check judged both, or either policy cannot be read.
    fn changed_since(
        &self,
        first: usize,
        pass: usize,
        post: &crate::policy::ManifestEntry,
    ) -> Option<usize> {
        let judged = |at: usize| {
            let parent = first_parent(self.git, &self.line.landings[at].commit)?;
            check_at(self.git, &parent, post).map(|(digest, _)| digest)
        };
        if judged(pass)? == judged(first)? {
            return None;
        }
        Some(
            (first + 1..=pass)
                .find(|&at| changed_check(self.git, &self.line.landings[at].commit, post))
                .unwrap_or(pass),
        )
    }

    /// G584: whether landing `at`'s base policy lists other post checks and not `post`, so the
    /// landing added it. A base with no post checks, or no valid policy, says nothing.
    fn unlisted(&mut self, at: usize, post: &crate::policy::ManifestEntry) -> Result<bool, String> {
        let listed = self.row(at, post)?.is_some();
        Ok(!listed && self.rows[at].as_ref().is_some_and(|rows| !rows.is_empty()))
    }

    /// Whether landing `at`'s diff requires `post` (its `when_paths`, judged at its base).
    fn requires(&mut self, at: usize, post: &crate::policy::ManifestEntry) -> Result<bool, String> {
        Ok(self
            .row(at, post)?
            .is_some_and(|row| row["required"] == true))
    }

    /// NEW-6: the [`Pending`] state of `post`, which no landing of the window decides, or
    /// `None` when nothing is owed: no landing of the window requires it, and the window holds
    /// all of trunk or the landings past it leave nothing owed ([`Self::clear_past`]).
    /// A full window may stand on an older answer it cannot see, so it is never green alone.
    fn unanswered(
        &mut self,
        post: &crate::policy::ManifestEntry,
    ) -> Result<Option<&'static str>, String> {
        let mut owed = false;
        for at in 0..self.line.window {
            if self.requires(at, post)? {
                owed = true;
                break;
            }
        }
        if !self.line.full {
            return Ok(owed.then_some(PENDING));
        }
        if owed || !self.clear_past(post)? {
            return Ok(Some(PENDING_BEYOND_WINDOW));
        }
        Ok(None)
    }

    /// G926: whether `post` is green at landing `at`: read from it down the line, the first
    /// landing that answers it passed, before any landing that requires it unanswered, unless a
    /// newer landing's run answers that one with a pass ([`Self::carried`]). Past the
    /// window it reads down to the reach (B5). The landing that added the check owes nothing
    /// below it (G584). A line that ends with neither is green only when it holds all of trunk,
    /// so nothing was ever owed (NEW-6).
    ///
    /// G1133: a check with an interval (`every`, its `every_s`) runs on main's tip only that long
    /// after the landing it last answered on (`crate::bisect`), so the landings in between hold
    /// no answer of their own. Such a landing is read past, and the answer below decides: it is
    /// green only when it passed and the newest landing read past landed less than `every`
    /// after it, and no newer run of the check failed. A landing bay cannot read the time of is
    /// never read past.
    fn green_at(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
        every: Option<u64>,
    ) -> Result<bool, String> {
        let mut below = at;
        // G1133: when the newest landing read past landed.
        let mut owed: Option<u64> = None;
        loop {
            if below >= self.line.landings.len() && !self.past()? {
                return Ok(owed.is_none() && !self.line.full);
            }
            match self.decides(below, post)? {
                // A run of the new check on a merge that changed it answers there.
                Some(true) if self.new_check(below, post)? == NewCheck::Ran(false) => {
                    return Ok(self.covers(below, owed, every));
                }
                Some(true) => return Ok(false),
                Some(false) => return Ok(self.covers(below, owed, every)),
                None if self.requires(below, post)? => {
                    // Once a landing owes it, `every` is set and the answer below decides.
                    if owed.is_none() {
                        // G1133: a newer run's failure answers this landing too, so no older
                        // pass covers it.
                        if let Some(passed) = self.newer_answer(below, post)? {
                            return Ok(passed);
                        }
                        if every.is_none() {
                            return Ok(false);
                        }
                        let commit = &self.line.landings[below].commit;
                        let Some(landed) = landed_at(self.git, commit) else {
                            return Ok(false);
                        };
                        owed = Some(landed);
                    }
                    below += 1;
                }
                None if self.unlisted(below, post)? => return Ok(owed.is_none()),
                None => below += 1,
            }
        }
    }

    /// G1133: whether the answer at landing `at` covers the newest landing above it that owes
    /// one, which landed at `owed`: none owes it, or it landed less than `every` after landing
    /// `at`. A landing bay cannot read the time of covers nothing.
    fn covers(&self, at: usize, owed: Option<u64>, every: Option<u64>) -> bool {
        let (Some(owed), Some(every)) = (owed, every) else {
            return owed.is_none();
        };
        landed_at(self.git, &self.line.landings[at].commit)
            .is_some_and(|landed| owed < landed.saturating_add(every))
    }

    /// G1132 (seen 2026-12-11: `--green-tip` named no tip for an hour while `bay
    /// status` showed every post check of a landing in the window passed): how a run on a newer
    /// landing answers `post` for landing `at`, which requires it and holds no answer of its
    /// own. A runner runs a post check on main's newest tip, and that run answers every landing
    /// since the check's previous run (G439), as `bay status` reads it
    /// ([`crate::publish::post_checks_on_trunk`]): the first newer landing with an answer
    /// decides, past each landing that did not require the check. `Some(true)` when it passed,
    /// `Some(false)` when it answered otherwise (G1133: that ends the cover of an interval), and
    /// `None` when no newer landing answers it, or landing `at` is not unanswered.
    fn newer_answer(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
    ) -> Result<Option<bool>, String> {
        if !self.row(at, post)?.is_some_and(crate::publish::unanswered) {
            return Ok(None);
        }
        for newer in (0..at).rev() {
            match self.row(newer, post)? {
                // The policy there lists it no more, so no run after it answers it.
                None => return Ok(None),
                Some(row)
                    if crate::publish::unanswered(row)
                        || row["state"] == crate::publish::NOT_REQUIRED => {}
                Some(row) => return Ok(Some(row["state"] == "pass")),
            }
        }
        Ok(None)
    }

    /// G598: whether the landings past a full window, none of which requires `post`, leave
    /// nothing owed. Read newest first, down to the reach (B5): the first landing that answers
    /// it passed it, or the walk comes to the landing that added the check (G584) before any
    /// landing requires it. A landing that requires it unanswered, a failure, or the reach
    /// with neither owe it.
    fn clear_past(&mut self, post: &crate::policy::ManifestEntry) -> Result<bool, String> {
        self.past()?;
        for at in self.line.window..self.line.landings.len() {
            match self.decides(at, post)? {
                Some(failed) => return Ok(!failed),
                None if self.requires(at, post)? => return Ok(false),
                None if self.unlisted(at, post)? => return Ok(true),
                None => {}
            }
        }
        Ok(false)
    }

    /// The units landing `at`'s failures of `post` failed
    /// ([`crate::publish::FAILED_UNITS`]); `None` when it names none, or one of its failures
    /// names no unit.
    fn failed_units(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
    ) -> Result<Option<Vec<String>>, String> {
        Ok(self.row(at, post)?.and_then(units_of))
    }

    /// G1256 (seen 2026-12-21: a red of one unit read back through hours of failures
    /// of other units, took their first as its own, and asked its pass to pass all of them, so its
    /// range held merges that broke nothing of it): what the failure of `post` at landing `at`
    /// says of `failed`, the units the red's newest failure failed. `theirs` are the units it
    /// failed, judged by its first parent's policy, or by its own when `itself`
    /// ([`Self::on_itself`]).
    fn older_failure(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
        failed: Option<&[String]>,
        (theirs, itself): (Option<Vec<String>>, bool),
    ) -> Result<OlderFailure, String> {
        let (Some(failed), Some(theirs)) = (failed, theirs) else {
            return Ok(OlderFailure::Same);
        };
        if theirs.iter().any(|unit| failed.contains(unit)) {
            return Ok(OlderFailure::Same);
        }
        Ok(
            if self.unpassed(at, post, Some(failed), itself)?.is_empty() {
                OlderFailure::Passed
            } else {
                OlderFailure::Other(theirs)
            },
        )
    }

    /// (Seen 2026-11-26: a landing that changed one file the red's check
    /// read, flaky there on a timing test, unpinned a culprit whose five runs all failed clippy,
    /// so no undo came): whether landing `at` answers `post` `flaky` and no run there failed
    /// one of `failed`, the units the red's failing landings failed. Its pass ran those units,
    /// and no run failed them, so it is the red's pass. A failure there that names no unit
    /// says nothing of them.
    fn passes_units(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
        failed: Option<&[String]>,
    ) -> Result<bool, String> {
        let Some(failed) = failed else {
            return Ok(false);
        };
        let Some(row) = self.row(at, post)? else {
            return Ok(false);
        };
        if row["state"] != "flaky" {
            return Ok(false);
        }
        let Some(theirs) = row[crate::publish::FAILED_UNITS].as_array() else {
            return Ok(false);
        };
        if theirs
            .iter()
            .filter_map(Value::as_str)
            .any(|unit| failed.iter().any(|ours| ours == unit))
        {
            return Ok(false);
        }
        // G1202: and a run there passed each of them; a flaky run that never ran one is no pass
        // of it.
        Ok(self.unpassed(at, post, Some(failed), false)?.is_empty())
    }

    /// G1202: whether landing `at` answers `post` `flaky` with a run that failed one of
    /// `failed`, the units the red's failing landings failed, that no run there passed. A run
    /// that picks its units by the changed paths passed there without it, and a bisect step that
    /// asked it failed it (`crate::bisect`): the landing failed it, as the red's failing landings
    /// did. A unit one run failed and another passed there says nothing.
    fn fails_units(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
        failed: Option<&[String]>,
    ) -> Result<bool, String> {
        let Some(failed) = failed else {
            return Ok(false);
        };
        let Some(row) = self.row(at, post)? else {
            return Ok(false);
        };
        if row["state"] != "flaky" {
            return Ok(false);
        }
        let Some(theirs) = row[crate::publish::FAILED_UNITS].as_array() else {
            return Ok(false);
        };
        let ours: Vec<String> = theirs
            .iter()
            .filter_map(Value::as_str)
            .filter(|unit| failed.iter().any(|ours| ours == unit))
            .map(str::to_owned)
            .collect();
        if ours.is_empty() {
            return Ok(false);
        }
        Ok(!self.unpassed(at, post, Some(&ours), false)?.is_empty())
    }

    /// G1202 (seen 2026-12-16: a check that picks its units by the changed paths
    /// passed on a merge without running the unit that failed on the next one, and the red named
    /// that next merge its culprit, while the unit had failed on every tree for eight hours below
    /// it): the units of `failed`, the units the red's failing landings failed, that no run of
    /// `post` on landing `at` passed, judged by its first parent's policy, or by its own when
    /// `itself` ([`Self::on_itself`]). A pass that never ran one of them is no pass of it.
    /// None when a failure names no unit, so none can be compared.
    fn unpassed(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
        failed: Option<&[String]>,
        itself: bool,
    ) -> Result<Vec<String>, String> {
        let Some(failed) = failed else {
            return Ok(Vec::new());
        };
        let passed = if itself {
            let landing = &self.line.landings[at];
            crate::publish::own_passed_units(
                self.git,
                (&landing.commit, &landing.tree),
                self.registry,
                post,
                failed,
            )?
        } else {
            self.passed_asked(at, post, failed)?
        };
        Ok(failed
            .iter()
            .filter(|unit| !passed.contains(unit))
            .cloned()
            .collect())
    }

    /// The units of `failed` a run of `post` passed on landing `at`, judged by its first parent's
    /// policy.
    ///
    /// G1348 (seen 2026-12-27: a red whose units no older run had asked was read back through
    /// thousands of landings, one evidence read of about 0.1 s each, by every status and sweep
    /// that ran, for up to 13 minutes, and none kept what it read): the landings the walk asks
    /// next are read with it in one batch, and each landing's row keeps the answer, so the next
    /// judgement reads none whose notes did not move.
    fn passed_asked(
        &mut self,
        at: usize,
        post: &crate::policy::ManifestEntry,
        failed: &[String],
    ) -> Result<Vec<String>, String> {
        let of = |rows: &Option<Vec<Value>>| -> Option<usize> {
            rows.as_ref()?
                .iter()
                .position(|row| row["check"] == post.id && row["environment"] == post.environment)
        };
        let kept = |row: &Value| -> bool {
            failed
                .iter()
                .all(|unit| row[PASSED_ASKED][unit].is_boolean())
        };
        // A landing whose policy does not list the check has no row, and no run there passed it.
        let Some(row) = self.row(at, post)?.map(kept) else {
            return Ok(Vec::new());
        };
        if !row {
            let asked: Vec<(usize, usize)> = (at..self.rows.len())
                .take_while(|&older| self.rows[older].is_some())
                .filter_map(|older| Some((older, of(&self.rows[older])?)))
                .filter(|&(older, row)| {
                    self.rows[older].as_ref().is_some_and(|rows| {
                        !kept(&rows[row]) && (older == at || rows[row]["state"] != "not_required")
                    })
                })
                .take(self.ahead)
                .collect();
            self.ahead = self.ahead.saturating_mul(2).min(READ_AHEAD);
            let landings: Vec<(&str, &str)> = asked
                .iter()
                .map(|&(older, _)| {
                    let landing = &self.line.landings[older];
                    (landing.commit.as_str(), landing.tree.as_str())
                })
                .collect();
            let passed = crate::publish::post_passed_units_many(
                self.git,
                &landings,
                self.registry,
                post,
                failed,
            )?;
            for ((older, row), passed) in asked.into_iter().zip(passed) {
                if let Some(rows) = self.rows[older].as_mut() {
                    for unit in failed {
                        rows[row][PASSED_ASKED][unit] = Value::Bool(passed.contains(unit));
                    }
                }
            }
        }
        let row = self.row(at, post)?;
        Ok(failed
            .iter()
            .filter(|unit| row.is_some_and(|row| row[PASSED_ASKED][*unit] == true))
            .cloned()
            .collect())
    }

    /// G1197 (seen 2026-12-16: a check stayed `pending_fix` for an hour after the run
    /// on its fix answered `flaky` on a unit the red never failed, and the line waited for a
    /// slower run): the newest landing newer than `at`, the newest failure of `post`, that
    /// answers `flaky` and passed the units the failing landings failed
    /// ([`Self::passes_units`]). Those units are read back from `at` as [`Self::suspect`]
    /// reads them, to a pass or the landing that added the check. `None` when no landing does,
    /// or a failure names no unit.
    fn flaky_pass(
        &mut self,
        post: &crate::policy::ManifestEntry,
        at: usize,
    ) -> Result<Option<usize>, String> {
        let mut failed = self.failed_units(at, post)?;
        for older in at + 1..self.line.window {
            if failed.is_none() || self.unlisted(older, post)? {
                break;
            }
            match self.decides(older, post)? {
                // G1256: as [`Self::suspect`] reads them.
                Some(true) => {
                    let theirs = self.failed_units(older, post)?;
                    let named = theirs.is_some();
                    match self.older_failure(older, post, failed.as_deref(), (theirs, false))? {
                        OlderFailure::Same if !named => failed = None,
                        OlderFailure::Passed => break,
                        OlderFailure::Same | OlderFailure::Other(_) => {}
                    }
                }
                // G1202: as [`Self::suspect`] reads them.
                Some(false)
                    if self
                        .unpassed(older, post, failed.as_deref(), false)?
                        .is_empty() =>
                {
                    break;
                }
                None if self.passes_units(older, post, failed.as_deref())? => break,
                Some(false) | None => {}
            }
        }
        if failed.is_none() {
            return Ok(None);
        }
        for newer in 0..at {
            if self.passes_units(newer, post, failed.as_deref())? {
                return Ok(Some(newer));
            }
        }
        Ok(None)
    }

    /// NEW-6: the suspect range of `post`, red from landing `at`: older landings are read back
    /// to the newest pass, past the window down to the reach when it holds none (B5), and the
    /// oldest failure after it is the first failure. A flaky landing where no run
    /// failed a unit the failing landings failed is the pass ([`Self::passes_units`]). G584: the
    /// walk stops at the landing that added the check, which ends the range. With it, the landing
    /// that owns the red: the culprit when the pass sits right below the first failure, else the
    /// landing that added the check, else `at`.
    #[allow(clippy::too_many_lines)]
    fn suspect(
        &mut self,
        post: &crate::policy::ManifestEntry,
        at: usize,
    ) -> Result<(Suspect, usize), String> {
        let mut first = at;
        // The pass and its state: `pass`, or `flaky`.
        let mut passed: Option<(usize, &'static str)> = None;
        let mut added = None;
        // The units the newest failure failed; none when a failure of the range
        // names no unit. G1256: an older failure of other units adds none to them.
        let mut failed = self.failed_units(at, post)?;
        let mut passed_units = None;
        let mut older = at + 1;
        let mut base_failed = None;
        let mut changed = false;
        // G1147: merges lie between the change of the check and the pass of the old check.
        let mut between = false;
        // G1202: the newest pass read past, and the units no run there passed.
        let mut unran: Option<(usize, Vec<String>)> = None;
        // G1256: the newest failure of other units read past, and those units.
        let mut other_failed: Option<(usize, Vec<String>)> = None;
        loop {
            while older < self.line.landings.len() || self.past()? {
                // Landings are first-parent commits of main, newest first: `older` sits at depth
                // `older + 1`.
                self.past.beyond |= older >= self.past.reach;
                if self.unlisted(older, post)? {
                    added = Some(older);
                    break;
                }
                match self.decides(older, post)? {
                    Some(true) => {
                        let theirs = self.failed_units(older, post)?;
                        let named = theirs.is_some();
                        match self.older_failure(older, post, failed.as_deref(), (theirs, false))? {
                            OlderFailure::Same => {
                                first = older;
                                if !named {
                                    failed = None;
                                }
                            }
                            OlderFailure::Passed => {
                                passed = Some((older, "product_failure"));
                                passed_units.clone_from(&failed);
                                break;
                            }
                            OlderFailure::Other(units) => {
                                other_failed.get_or_insert((older, units));
                            }
                        }
                    }
                    Some(false) => {
                        // G1202: a pass that no run there gave to a unit the failing landings
                        // failed is no pass of it, and the walk reads on.
                        let missing = self.unpassed(older, post, failed.as_deref(), false)?;
                        if missing.is_empty() {
                            passed = Some((older, "pass"));
                            break;
                        }
                        if unran.is_none() {
                            unran = Some((older, missing));
                        }
                    }
                    None if self.passes_units(older, post, failed.as_deref())? => {
                        passed = Some((older, "flaky"));
                        passed_units.clone_from(&failed);
                        break;
                    }
                    None if self.fails_units(older, post, failed.as_deref())? => first = older,
                    None => {}
                }
                older += 1;
            }
            // G947: a pass judged with another check than the first failure is no pass of it;
            // the merge that changed the check ends the range, as one that added it does.
            if let Some((pass, _)) = passed
                && let Some(change) = self.changed_since(first, pass, post)
            {
                passed = None;
                passed_units = None;
                added = Some(change);
                changed = true;
                between = pass > change + 1;
            }
            // With no pass, the range's base answers as a run of no change on it: the
            // landing that added the check, or the oldest landing read.
            if passed.is_none() {
                let base = added.unwrap_or(self.line.landings.len() - 1);
                let (answer, theirs) = self.on_itself(base, post)?;
                // G1256: a failure there of other units alone is no failure of the red's.
                let answer = if answer == Some(true) {
                    match self.older_failure(base, post, failed.as_deref(), (theirs, true))? {
                        OlderFailure::Same => answer,
                        OlderFailure::Passed => Some(false),
                        OlderFailure::Other(_) => None,
                    }
                } else {
                    answer
                };
                match answer {
                    // G1202: a pass there that gave each unit the failing landings failed.
                    Some(false)
                        if base > first
                            && self
                                .unpassed(base, post, failed.as_deref(), true)?
                                .is_empty() =>
                    {
                        passed = Some((base, "pass"));
                        added = None;
                    }
                    // G944: a failure at the oldest landing read, with main going on below it, says
                    // only that the cause is older, so the walk reads on.
                    Some(true) if added.is_none() && self.further()? => continue,
                    Some(true) if added.is_some() || self.whole() => base_failed = Some(base),
                    _ => {}
                }
            }
            break;
        }
        // G1147: the new check failed on the merge that changed it; a run of the old check there,
        // where none decides yet, tells a cause below it from the change.
        let old_unrun = match (changed && between, added, base_failed) {
            (true, Some(change), Some(_)) if self.decides(change, post)?.is_none() => Some(change),
            _ => None,
        };
        let end = passed
            .map(|(older, _)| older)
            .or(added.map(|added| added + 1))
            .unwrap_or(self.line.landings.len());
        // Landings are newest first: the pass right below the first failure is at `first + 1`.
        let pinned = passed.filter(|(older, _)| *older == first + 1);
        // G622: a first failure that changed the check was judged with the old one (G91).
        let judged_old =
            pinned.is_some() && changed_check(self.git, &self.line.landings[first].commit, post);
        // G627: the same check read the same bytes at the pass and at the first failure.
        let same_read = match pinned {
            Some((older, _)) if !judged_old => same_read(
                self.git,
                &self.line.landings[older].commit,
                &self.line.landings[first].commit,
                post,
            ),
            _ => false,
        };
        // G1014: a pass and a first failure that share no producer may be two machines.
        let apart = match pinned {
            Some((older, "pass")) if !judged_old && !same_read => self.apart(older, first, post)?,
            _ => None,
        };
        let culprit = match pinned {
            Some(pass) if !judged_old && !same_read && apart.is_none() => {
                Some(self.culprit(post, first, at, pass)?)
            }
            _ => None,
        };
        let owner = match (&culprit, added) {
            (Some(_), _) => first,
            (None, Some(added)) => added,
            (None, None) => at,
        };
        let landings = &self.line.landings;
        Ok((
            Suspect {
                passed: passed.map(|(older, _)| Mark::of(&landings[older])),
                passed_units,
                failed: Mark::of(&landings[first]),
                landings: landings[first..end].iter().rev().map(Mark::of).collect(),
                failing: landings[at..first].iter().rev().map(Mark::of).collect(),
                newest_failed: Mark::of(&landings[at]),
                culprit,
                searched: (passed.is_none() && added.is_none()).then_some(self.line.depth),
                added: added.map(|added| Mark::of(&landings[added])),
                changed: changed && added.is_some(),
                judged_old: judged_old.then(|| Mark::of(&landings[first])),
                same_read: same_read.then(|| Mark::of(&landings[first])),
                base_failed: base_failed.map(|base| Mark::of(&landings[base])),
                old_unrun: old_unrun.map(|change| Mark::of(&landings[change])),
                apart,
                unran: unran.map(|(at, units)| Unran {
                    mark: Mark::of(&landings[at]),
                    units,
                }),
                other_failed: other_failed.map(|(at, units)| Unran {
                    mark: Mark::of(&landings[at]),
                    units,
                }),
            },
            owner,
        ))
    }

    /// The [`Culprit`] of `post` at landing `first`, with every answered landing from the pass
    /// at `passed`, in its state, up to the newest failure at `at`, oldest first. Each was read
    /// for the range.
    fn culprit(
        &mut self,
        post: &crate::policy::ManifestEntry,
        first: usize,
        at: usize,
        (passed, state): (usize, &str),
    ) -> Result<Culprit, String> {
        let mut tested = vec![Tested {
            mark: Mark::of(&self.line.landings[passed]),
            verdict: state.to_owned(),
        }];
        for index in (at..passed).rev() {
            let state = self
                .row(index, post)?
                .and_then(|row| row["state"].as_str())
                .filter(|state| *state != "pending")
                .map(str::to_owned);
            if let Some(verdict) = state {
                tested.push(Tested {
                    mark: Mark::of(&self.line.landings[index]),
                    verdict,
                });
            }
        }
        Ok(Culprit {
            mark: Mark::of(&self.line.landings[first]),
            tested,
        })
    }

    /// The newest landing of the window that decides `post`, and whether it failed.
    fn newest(
        &mut self,
        post: &crate::policy::ManifestEntry,
    ) -> Result<Option<(usize, bool)>, String> {
        for at in 0..self.line.window {
            if let Some(failed) = self.decides(at, post)? {
                return Ok(Some((at, failed)));
            }
        }
        Ok(None)
    }

    /// [`Self::newest`] from `then`, how `post` was decided before, reading only the landings
    /// `moved` names: every other landing answers as it did, so none newer than `then`'s
    /// decided, and `then`'s still does. When `then`'s landing no longer decides, the older
    /// landings are unknown and the whole window is read.
    fn since(
        &mut self,
        post: &crate::policy::ManifestEntry,
        then: &Decided,
        moved: &Moved,
    ) -> Result<Option<(usize, bool)>, String> {
        let carried = then.landing.as_ref().and_then(|commit| {
            self.line.landings[..self.line.window]
                .iter()
                .position(|landing| &landing.commit == commit)
        });
        // A review (2026-10-28): a landing that decided before and is no longer on the landing
        // line (an outside merge moved it off) says nothing of the older landings, which may
        // still decide: the whole window is read.
        if then.landing.is_some() && carried.is_none() {
            return self.newest(post);
        }
        for at in 0..self.line.window {
            if at < moved.new || moved.trees.contains(&self.line.landings[at].tree) {
                if let Some(failed) = self.decides(at, post)? {
                    return Ok(Some((at, failed)));
                }
                if carried == Some(at) {
                    return self.newest(post);
                }
            } else if carried == Some(at) {
                return Ok(Some((at, then.failed)));
            }
        }
        Ok(None)
    }
}

/// The tip of each producer's evidence notes ref, by producer.
pub(crate) fn evidence_tips(git: &Git) -> Result<BTreeMap<String, String>, String> {
    let refs = git
        .run(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            crate::evidence::EVIDENCE_PREFIX,
        ])
        .map_err(|error| error.message())?;
    Ok(refs
        .lines()
        .filter_map(|line| {
            let (name, tip) = line.split_once(' ')?;
            let producer = name.strip_prefix(crate::evidence::EVIDENCE_PREFIX)?;
            Some((producer.to_owned(), tip.to_owned()))
        })
        .collect())
}

/// What may answer differently since `before`, or `None` when `before` cannot say: its trunk
/// is not in `landings` (trunk moved past the window, or was rewritten), the registry moved,
/// a producer's ref went away, or a moved ref cannot be compared ([`noted_since`]).
fn moved(
    git: &Git,
    before: &Judged,
    evidence: &BTreeMap<String, String>,
    registry: Option<&Registry>,
    landings: &[Landing],
    window: usize,
) -> Option<Moved> {
    if before.window != window || before.registry != registry.map(Registry::judged_key) {
        return None;
    }
    let new = landings
        .iter()
        .position(|landing| landing.commit == before.trunk)?;
    let trees = noted_since(git, &before.evidence, evidence)?;
    Some(Moved { new, trees })
}

/// The trees whose notes moved between two reads of the evidence tips ([`evidence_tips`]), or
/// `None` when a producer's ref went away or a moved ref cannot be compared. One `diff-tree` per
/// moved ref, and one `ls-tree` per new one: a note's path is its tree's id.
pub(crate) fn noted_since(
    git: &Git,
    before: &BTreeMap<String, String>,
    now: &BTreeMap<String, String>,
) -> Option<HashSet<String>> {
    if before.keys().any(|producer| !now.contains_key(producer)) {
        return None;
    }
    let mut trees = HashSet::new();
    for (producer, tip) in now {
        let paths = match before.get(producer) {
            Some(then) if then == tip => continue,
            Some(then) => git.run(&["diff-tree", "-r", "--name-only", then, tip]),
            None => git.run(&["ls-tree", "-r", "--name-only", tip]),
        }
        .ok()?;
        trees.extend(paths.lines().map(|path| path.replace('/', "")));
    }
    Some(trees)
}

/// N-20: the landing line ([`crate::trunkline`]) of the newest `window` first-parent commits
/// of `trunk`, newest first, with each bay landing an outside merge pushed off the first-parent
/// line placed at that merge.
fn line(git: &Git, trunk: &str, window: usize) -> Result<Line, String> {
    let line = crate::trunkline::walk(
        git,
        trunk,
        window,
        None,
        "%T%x1f%(trailers:key=Fixes,valueonly,separator=%x2c)%x1f%(trailers:key=Reverts,valueonly,separator=%x2c)%x1f%(trailers:key=Supersedes,valueonly,separator=%x2c)",
    )?;
    let depth = line.first_parent;
    let landings: Vec<Landing> = line
        .entries
        .into_iter()
        .filter_map(|entry| {
            let (tree, lineage) = entry.extra.split_first()?;
            let split = |fields: &[String]| -> Vec<String> {
                fields
                    .iter()
                    .flat_map(|field| field.split(','))
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect()
            };
            // `Fixes:` and `Reverts:`, then `Supersedes:`.
            let (claimed, follows) = lineage.split_at(lineage.len().min(2));
            let names = RepairNames {
                claimed: split(claimed),
                follows: split(follows),
            };
            Some(Landing {
                tree: tree.clone(),
                change: (!entry.change.is_empty()).then(|| entry.change.clone()),
                commit: entry.commit,
                names,
            })
        })
        .collect();
    Ok(Line {
        window: landings.len(),
        landings,
        depth,
        full: depth >= window,
    })
}

#[cfg(test)]
mod tests {
    use super::{Answered, Judgement, Last};
    use serde_json::json;

    fn last(answers: Answered) -> Last {
        Last::new("tips".to_owned(), Judgement::default(), None, answers)
    }

    #[test]
    fn a_judgement_stands_for_its_tips_until_the_first_rerun_it_waited_for_is_due() {
        // GIVEN answers on two landings, two of whose rows wait for a rerun.
        let answers = Answered::from([
            (
                "c1".to_owned(),
                vec![
                    json!({"state": "pass"}),
                    json!({"state": "pending", "rerun_due": "2027-01-15T08:00:00Z"}),
                ],
            ),
            (
                "c2".to_owned(),
                vec![json!({"state": "pending", "rerun_due": "2027-01-15T08:00:10Z"})],
            ),
        ]);
        let due = crate::clock::unix_of("2027-01-15T08:00:00Z").unwrap();
        let judged = last(answers);

        // THEN it stands for its tips until the first of them is due, and never for other tips.
        assert!(judged.stands("tips", due - 1));
        assert!(!judged.stands("tips", due));
        assert!(!judged.stands("other tips", due - 1));
        // AND with no rerun to wait for, it stands for its tips at any time.
        assert!(last(Answered::new()).stands("tips", u64::MAX));
    }
}
