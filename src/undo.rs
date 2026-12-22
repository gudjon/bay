//! `bay undo <change>`: a compensating change, checked against current trunk like any other;
//! never a rewrite (`DESIGN` § 4, `INTERFACES` § 1, ruling R10).
//!
//! The undo is a new change opened through `start` on the intent `undo of <Change-Id>`, so it
//! uses intent generations like any start: a second undo of one change claims the next
//! generation, and only once the previous undo landed. Its tree is
//! `git merge-tree --write-tree --merge-base=C <trunk> C^`, written into its view, and it lands
//! through the normal publication with a `Reverts: <Change-Id>` trailer. It never claims a
//! generation of the undone change's intent. When the revert tree is trunk's own tree (the effect
//! is already gone), no change is opened. A remote that cannot be read is a failure, never
//! `CHANGE_NOT_MERGED`. An undo never moves a ref back (G199): trunk moves only by the
//! never-forced publishing push, and the undone change's chain is read beside this store's copy,
//! which only ever moves forward.

use std::path::Path;
use std::time::Duration;

use serde_json::json;

use crate::change::{Chain, ChangeRecord, ChangeState};
use crate::git::Git;
use crate::ids::is_change_id;
use crate::merge::{Merge, revert_onto};
use crate::publish;
use crate::repo::Repo;
use crate::result::{BayResult, Decision, Reason};
use crate::start::{self, StartRequest};

/// The revision of every undo intent: the undone change is its whole reference.
const UNDO_REVISION: &str = "1";

/// `wait` runs the undo's publication here; `observe` (`--wait=SECONDS`) watches it that long
/// at most, then returns while the run goes on, as `bay merge --wait=SECONDS` does. `words` is
/// the draft the undo lands: its view, or that with the person's words (`--message`, G1276).
#[must_use]
pub fn undo(
    dir: &Path,
    change: &str,
    wait: bool,
    observe: Option<Duration>,
    expedite: Option<&str>,
    words: publish::Draft<'_>,
) -> BayResult {
    run(dir, change, wait, observe, expedite, words).unwrap_or_else(BayResult::failed)
}

fn run(
    dir: &Path,
    change: &str,
    wait: bool,
    observe: Option<Duration>,
    expedite: Option<&str>,
    words: publish::Draft<'_>,
) -> Result<BayResult, String> {
    if !is_change_id(change) {
        return Err(format!("{change} is not a change id"));
    }
    let repo = match Repo::open_fetched(dir) {
        Ok(repo) => repo,
        Err(error) => return Ok(error.into_result()),
    };
    // G56 (ruling T9): the talks on the undone change, fetched before the undo and named in
    // its result. A talk never blocks an undo.
    let open_talks = crate::talk::open_on(&repo, change);
    // G80: every result says which trunk it reflects, and when that trunk was fetched.
    let mut result = undo_in(dir, &repo, change, wait, observe, expedite, words)?;
    result.freshness = result.freshness.or_else(|| repo.freshness());
    crate::talk::name_open_talks(&mut result, open_talks);
    Ok(result)
}

fn undo_in(
    dir: &Path,
    repo: &Repo,
    change: &str,
    wait: bool,
    observe: Option<Duration>,
    expedite: Option<&str>,
    words: publish::Draft<'_>,
) -> Result<BayResult, String> {
    let trunk = repo.fetch_trunk().map_err(|error| error.message())?;
    let Some(commit) = landed_commit(repo, change, &trunk)? else {
        return Ok(BayResult::blocked(Reason::ChangeNotLanded)
            .with_change(change)
            .with_detail(json!({"trunk": trunk})));
    };
    let paths: Vec<String> = repo
        .git
        .run(&[
            "diff-tree",
            "-r",
            "--no-commit-id",
            "--name-only",
            &format!("{commit}^"),
            &commit,
        ])
        .map_err(|error| error.message())?
        .lines()
        .map(str::to_owned)
        .collect();

    // The effect is already gone from trunk: open no change, never land an empty one.
    if let Merge::Clean(tree) =
        revert_onto(&repo.git, &trunk, &commit).map_err(|error| error.message())?
        && tree == tree_of(&repo.git, &trunk)?
    {
        return Ok(BayResult::ok(json!({
            "undo": "nothing to undo",
            "reverts": change,
            "trunk": trunk,
        })));
    }

    let intent = format!("undo of {change}");
    let request = StartRequest {
        new: start::claimed(repo, &intent, UNDO_REVISION)?,
        intent: Some(intent),
        intent_revision: UNDO_REVISION.to_owned(),
        part: None,
        paths,
        inputs: Vec::new(),
        resume: None,
        reverts: Some(change.to_owned()),
        fixes: None,
        lane: None,
        from: None,
        after: Vec::new(),
        saved: None,
        adopt: false,
        give_up: false,
    };
    let started = start::start(dir, &request);
    if started.decision != Decision::Ok {
        return Ok(started);
    }
    let id = started.change.clone().ok_or("start returned no change")?;
    let detail = started.detail.clone().unwrap_or_default();
    let (Some(view), Some(base)) = (detail["view"].as_str(), detail["base"].as_str()) else {
        return Err(format!("start of {id} returned no view and base"));
    };
    let view = Path::new(view);

    let (tree, conflicts) =
        match revert_onto(&repo.git, base, &commit).map_err(|error| error.message())? {
            Merge::Clean(tree) => (tree, None),
            Merge::Conflict(paths, tree) => (tree, Some(paths)),
        };
    // G212: the sparse view's read-tree fetches only the declared files it writes.
    Git::new(view)
        .fetching()
        .writing_tree()
        .run(&["read-tree", "-u", "--reset", &tree])
        .map_err(|error| error.message())?;
    if let Some(conflicts) = conflicts {
        // The view holds the revert with conflict markers, open for repair; `bay merge` in it
        // lands the repaired undo (INTERFACES § 2 MERGE_CONFLICT).
        let refused = BayResult::blocked(Reason::MergeConflict)
            .with_change(id.clone())
            .with_detail(json!({
                "conflicts": conflicts,
                "view": view.display().to_string(),
                "reverts": change,
                "trunk": base,
            }));
        return Ok(publish::with_receipt(repo, &id, "undo", refused));
    }
    Ok(publish::land_with(
        view,
        Some(&id),
        wait,
        observe,
        None,
        expedite,
        words,
    ))
}

use crate::throughput::tree_of;

/// The trunk commit that published `change`: the remote's `refs/bay/landed/<change>`, or the
/// shard index record that stands in for it (§ 10a), names it, trunk reaches it (by ancestry,
/// never by first-parent position: N-20), and the trunk scan from the change's `base_first`
/// finds it (§ 6). G869: a change the remote holds no marker for is on trunk at its one
/// publication when its record says it landed ([`unmarked`]). `None` when the change is not on
/// trunk.
pub(crate) fn landed_commit(
    repo: &Repo,
    change: &str,
    trunk: &str,
) -> Result<Option<String>, String> {
    if let Some(landed) = marker(repo, change)? {
        return marked_commit(repo, change, trunk, &landed);
    }
    // A chain the remote does not answer for, once it answered for the marker, is a change it
    // never held: not landed.
    let Ok(head) = repo.remote_chain(change) else {
        return Ok(None);
    };
    let record = Chain::new(&repo.git)
        .record_at(&head)
        .map_err(|error| error.message())?;
    unmarked(repo, &record, change, trunk)
}

/// The commit the remote's landed marker of `change` names, or the shard index record that
/// stands in for it (§ 10a); `None` when the remote holds neither.
///
/// # Errors
///
/// The remote could not be read: only a marker the remote answered without is "not landed", a
/// remote that cannot be read is a fault, never `CHANGE_NOT_MERGED`, whose retry is never.
pub(crate) fn marker(repo: &Repo, change: &str) -> Result<Option<String>, String> {
    let marker = format!("{}{change}", crate::names::LANDED);
    crate::compact::remote_marker(repo, &marker).map_err(|error| {
        format!("the remote could not be read, so whether {change} merged is unknown: {error}")
    })
}

/// G869 (a fleet finding, 2026-11-23: the five later changes of one landing batch kept their
/// landed records and their queue releases, but the remote held no landed marker for any of
/// them, so a change that lands after one of them waited for ever): the trunk commit that
/// published `change`, which the remote holds no marker for: its one publication the trunk scan
/// from its `base_first` finds, when its `record` says it landed. `None` when the record says
/// otherwise, or the scan finds no publication of it or more than one.
///
/// # Errors
///
/// A git fault in the scan.
pub(crate) fn unmarked(
    repo: &Repo,
    record: &ChangeRecord,
    change: &str,
    trunk: &str,
) -> Result<Option<String>, String> {
    if record.state != ChangeState::Landed {
        return Ok(None);
    }
    let scan = publish::scan(&repo.git, &record.base_first, trunk, change)?;
    Ok(match scan.publications.as_slice() {
        [only] => Some(only.commit.clone()),
        _ => None,
    })
}

/// [`landed_commit`] of `change`, whose landed marker names `landed`.
///
/// # Errors
///
/// The remote's chain could not be read, or a git fault in the scan.
pub(crate) fn marked_commit(
    repo: &Repo,
    change: &str,
    trunk: &str,
    landed: &str,
) -> Result<Option<String>, String> {
    let unreadable = |error: crate::git::GitError| {
        format!(
            "the remote could not be read, so whether {change} merged is unknown: {}",
            error.message()
        )
    };
    let landed = landed.to_owned();
    // N-20: the marker's commit is on trunk when trunk reaches it, wherever it sits: a merge
    // pushed outside bay may have put it off the first-parent line, and it is undone all the
    // same, on the tip. A marker naming a commit this clone's trunk does not hold is not on it.
    if !matches!(repo.git.is_ancestor(&landed, trunk), Ok(true)) {
        return Ok(None);
    }
    // G199: the remote's chain, read beside this store's copy, which only ever moves forward;
    // G921: once it moved into its shard index, the record kept there.
    let record = match repo.remote_chain(change) {
        Ok(remote) => Chain::new(&repo.git)
            .record_at(&remote)
            .map_err(|error| error.message())?,
        Err(error) => {
            crate::compact::remote_kept(repo, change)?.ok_or_else(|| unreadable(error))?
        }
    };
    let scan = publish::scan(&repo.git, &record.base_first, trunk, change)?;
    Ok(scan
        .publications
        .into_iter()
        .any(|found| found.commit == landed)
        .then_some(landed))
}
