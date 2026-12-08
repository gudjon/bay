//! G1099 (BACKLOG 423): the intake of a mirroring origin. In `mirror` mode the origin is the
//! authority for its trunk, and the tail sends it to the hosted remote as a fast-forward. A
//! writer that reads no origin can still put a commit on the hosted trunk. G1003 left such a
//! commit a STRAY until a person took it in, and the hosted remote took no landing until then.
//! Now the origin takes such a write into its own trunk when it loses nothing:
//!
//! - a write that moved the hosted trunk forward from the value the tail last saw there, and
//!   holds the origin's trunk: the origin's trunk moves to it;
//! - such a write that does not hold the origin's trunk, as when it raced a landing: the origin's
//!   trunk moves to a merge of the two that has no conflict, made by the origin's own identity
//!   with the origin's trunk as its first parent, and the hosted remote then takes it as a
//!   fast-forward;
//! - any other write (one that rewrote the hosted trunk, or one that conflicts): it stays a
//!   STRAY for a person, as before.
//!
//! Each move of the origin's trunk is a compare-and-swap on the value the tail read. No check
//! runs on what the origin takes in, as none runs on a trunk an origin takes from its hosted
//! remote in `through` or `tail` mode: the other writer's push passed no bay check either way.

use std::collections::BTreeSet;

use super::{ORIGIN_WHO, absent, commit_of, fetch_by_id};
use crate::git::Git;

/// What the origin made of a value another writer put on the hosted trunk.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Intake {
    /// The origin's trunk moved forward to the hosted value.
    Taken,
    /// The origin's trunk moved to this merge of its value and the hosted value.
    Merged(String),
    /// A write on the origin moved its trunk first: the next pass reads it again.
    Moved,
    /// The hosted value stays a stray, for this reason.
    Left(&'static str),
}

/// Takes `there`, the value another writer put on the hosted trunk `trunk`, into the origin's
/// trunk, which holds `mine` (module docs). `seen` is the value the tail last saw the hosted
/// remote hold.
///
/// # Errors
///
/// The hosted remote did not send `there`, or git could not merge or move the trunk.
pub(super) fn intake(
    git: &Git,
    url: &str,
    trunk: &str,
    mine: &str,
    seen: Option<&str>,
    there: &str,
) -> Result<Intake, String> {
    fetch_by_id(git, url, &BTreeSet::from([there]))?;
    // A write that does not hold what the tail saw there rewrote the hosted trunk.
    let forward =
        seen.is_some_and(|seen| !absent(seen) && git.is_ancestor(seen, there).unwrap_or(false));
    if !forward {
        return Ok(Intake::Left(
            "the hosted trunk no longer holds what the origin sent there",
        ));
    }
    let merge = if git.is_ancestor(mine, there)? {
        None
    } else {
        let Some(tree) = merged_tree(git, mine, there)? else {
            return Ok(Intake::Left("it conflicts with the origin's trunk"));
        };
        Some(merge_commit(git, &tree, trunk, mine, there)?)
    };
    let new = merge.as_deref().unwrap_or(there);
    let (code, _, err) = git
        .run_status(&["update-ref", trunk, new, mine])
        .map_err(|error| error.message())?;
    if code != 0 {
        let now = git.ref_target(trunk).map_err(|error| error.message())?;
        if now.as_deref() == Some(mine) {
            return Err(format!("the origin did not move {trunk}: {err}"));
        }
        return Ok(Intake::Moved);
    }
    Ok(merge.map_or(Intake::Taken, Intake::Merged))
}

/// The tree of a merge of `mine` and `there`, or `None` when they conflict.
///
/// # Errors
///
/// Git could not merge them.
fn merged_tree(git: &Git, mine: &str, there: &str) -> Result<Option<String>, String> {
    let (code, out, err) = git
        .run_status(&["merge-tree", "--write-tree", "--no-messages", mine, there])
        .map_err(|error| error.message())?;
    match code {
        0 => out
            .lines()
            .next()
            .map(|tree| Some(tree.trim().to_owned()))
            .ok_or_else(|| "git merge-tree wrote no tree".to_owned()),
        1 => Ok(None),
        _ => Err(format!("git merge-tree: {err}")),
    }
}

/// A merge of `mine` and `there` with `tree`, by the origin's own identity, `mine` first.
///
/// # Errors
///
/// Git could not write the commit.
fn merge_commit(
    git: &Git,
    tree: &str,
    trunk: &str,
    mine: &str,
    there: &str,
) -> Result<String, String> {
    let short = trunk.strip_prefix("refs/heads/").unwrap_or(trunk);
    let message = format!(
        "bay origin: take the hosted {short}\n\nAnother writer put {there} on the hosted remote's {short}, which did not hold the origin's {mine}. The origin merged it, so the hosted remote takes {short} as a fast-forward again.\n"
    );
    commit_of(git, tree, &[mine, there], &message, ORIGIN_WHO)
}
