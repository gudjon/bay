//! G1079 (BACKLOG 505 item 6): the sweep of a tailing origin. A client older than the relay
//! ([`super::relayed`]) reads no `[origin]`: it writes bay's refs to the hosted remote alone. In
//! `tail` and `mirror` mode the tail sends the origin's refs and reads the hosted remote only
//! when it refuses one, so it never saw a ref that only the hosted remote moved: a change such a
//! client started reached no runner. Every [`super::SWEEP_KEY`] seconds the tail lists the hosted
//! remote, and each tailed ref whose hosted value is not the one the tail last saw there, while
//! the origin still holds that one, is another writer's write:
//!
//! - a create, or a fast-forward of a name that is no claim ([`CLAIMS`]): the origin takes it,
//!   by compare-and-swap on its own value, and the tail state takes it in the same step, so
//!   neither side loses a write;
//! - any other write (a move that is no fast-forward, a move of a claim, a delete): the tail
//!   state takes it, and the tail sends the origin's value over it in the same pass
//!   ([`take_hosted`]). It is a STRAY, whose hosted value the origin keeps at
//!   [`names::ORIGIN_STRAY`]`<oid>` first, unless the origin's value holds it (G1089,
//!   [`super::is_stray`]).
//!
//! A ref the origin moved too is the tail's to send, and a refusal there is judged the same way
//! ([`super::Tail::send_refs`]).
//!
//! G1116: a create of a name its shard records ([`crate::compact`]) is none, as the origin's hook
//! judges a push (§ 10a: a compacted name is never created again). At the target its shard
//! records the hosted remote only lists it again: the tail state takes that value, so the tail
//! deletes it there; at another target it is a stray. And a sweep leaves a ref whose hosted value
//! is the one the tail's own write replaced there less than [`super::LISTING_LAG`] before: the
//! listing is older than that write, which the hosted remote took.
//!
//! G1099: in `mirror` mode the sweep also reads the hosted trunk:
//! a value there that only another writer put goes to the trunk's intake ([`super::intake`]). As a sweep in `through` mode does, the origin takes the
//! hosted value as the hosted remote holds it: its hook judged no write that never reached it.
//!
//! G1192: in `trunk` mode the hosted remote keeps none of bay's records, so the sweep judges a
//! write there against the origin's value, not against the one the tail last saw there
//! ([`found_kept`]): the origin takes a create or a fast-forward of its own value, keeps any other
//! value apart, and the tail state takes each, so the tail deletes it there. A write the origin
//! holds already, the tail state takes as it is; a delete there it only notes. In every mode the
//! sweep notes each other writer it found in [`super::trunk`]'s record, by the runner or
//! namespace the name gives, as `trunk` mode waits until none is seen.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use super::{Kept, Replaced, Tailed, fetch_by_id, listing, rejected, tailed, take_hosted, trunk};
use crate::compact;
use crate::git::Git;
use crate::names;
use crate::result::GIT_CALL_TIMEOUT;

/// Names written once and never moved, as the origin's hook judges them: a place in line, a
/// claim, a marker. Of two writers that each wrote one, one holds it, so another writer's move
/// of one is never taken, not even as a fast-forward.
const CLAIMS: [&str; 6] = [
    names::QUEUE,
    names::QUEUE_DONE,
    names::INTENT,
    names::LANDED_INTENT,
    names::LANDED,
    names::ARCHIVE_HEADS,
];

/// What the sweep makes of a tailed ref only the hosted remote moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    /// A create: the origin takes it.
    Created,
    /// A move from the value the origin holds: the origin takes it when it is a fast-forward.
    Moved,
    /// A move of a claim, or a delete: a stray.
    Stray,
    /// G1116: a name its shard records at the target the hosted remote lists: the tail deletes it
    /// there.
    Compacted,
    /// G1192: in `trunk` mode, a value there the origin holds too: the tail deletes it there.
    Held,
    /// G1192: in `trunk` mode, a delete there: the tail state takes it.
    Gone,
}

/// Whether `name` is a claim ([`CLAIMS`]).
fn claim(name: &str) -> bool {
    CLAIMS.iter().any(|claim| name.starts_with(claim))
}

/// What the sweep makes of `name`, which the origin holds at `origin`, the tail last saw the
/// hosted remote hold at `seen`, and the hosted remote holds at `hosted`: `None` when the
/// hosted remote did not move it, or the origin moved it too.
fn found(
    name: &str,
    origin: Option<&String>,
    seen: Option<&String>,
    hosted: Option<&String>,
) -> Option<Found> {
    if hosted == seen || origin != seen {
        return None;
    }
    Some(match (seen, hosted) {
        (None, _) => Found::Created,
        (Some(_), Some(_)) if !claim(name) => Found::Moved,
        _ => Found::Stray,
    })
}

/// G1192: [`found`] of an origin in `trunk` mode, whose hosted remote keeps none of bay's records:
/// a hosted value that is not the one the tail last saw there (`seen`) is judged against the
/// origin's value (`origin`).
fn found_kept(
    name: &str,
    origin: Option<&String>,
    seen: Option<&String>,
    hosted: Option<&String>,
) -> Option<Found> {
    if hosted == seen {
        return None;
    }
    Some(match (origin, hosted) {
        (_, None) => Found::Gone,
        (origin, hosted) if origin == hosted => Found::Held,
        (None, Some(_)) => Found::Created,
        (Some(_), Some(_)) if !claim(name) => Found::Moved,
        _ => Found::Stray,
    })
}

/// G1116: what the sweep makes of `found`, of a name the hosted remote holds at `hosted` and
/// its shard records at `recorded`: a create of a name its shard records is no create.
fn relisted(found: Found, recorded: Option<&String>, hosted: Option<&String>) -> Found {
    match (found, recorded) {
        (Found::Created, Some(recorded)) if Some(recorded) == hosted => Found::Compacted,
        (Found::Created, Some(_)) => Found::Stray,
        (found, _) => found,
    }
}

/// G1116: whether `hosted`, the hosted value of `name`, is the one the tail's own write
/// replaced there, of those `replaced` keeps: the listing is older than that write.
fn lags(replaced: &Replaced, name: &str, hosted: Option<&String>) -> bool {
    replaced
        .get(name)
        .is_some_and(|(was, _)| was.as_ref() == hosted)
}

/// Sweeps the hosted remote at `url` (module docs). The origin takes each create and
/// fast-forward only the hosted remote holds, and `origin` and `state` take it too; each other
/// write is kept apart, and `state` takes its hosted value, so the tail sends the origin's value
/// over it. G1116: a ref whose hosted value `replaced` keeps it leaves, and a compacted name
/// listed again at the target its shard records `state` takes, so the tail deletes it there.
/// G1099: with `kept.trunk`, the trunk of an origin in `mirror` or `trunk` mode, it returns the
/// hosted trunk's value. G1192: without `kept.records` it judges each write by [`found_kept`].
///
/// # Errors
///
/// The hosted remote did not answer or send what it holds, or the origin did not take it. What
/// the origin took before is in `origin` and `state` all the same.
pub(super) fn sweep(
    git: &Git,
    url: &str,
    kept: Kept,
    replaced: &Replaced,
    origin: &mut BTreeMap<String, String>,
    state: &mut BTreeMap<String, String>,
    tailed_now: &mut Tailed,
) -> Result<Option<String>, String> {
    let listed = listing(git, url, false)?;
    let hosted_trunk = kept.trunk.and_then(|trunk| listed.get(trunk).cloned());
    let hosted: BTreeMap<String, String> = listed
        .into_iter()
        .filter(|(name, _)| tailed(name))
        .collect();
    let names: BTreeSet<String> = hosted
        .keys()
        .chain(state.keys())
        .filter(|name| tailed(name))
        .cloned()
        .collect();
    let mut seen_now = Vec::new();
    let judge = if kept.records { found } else { found_kept };
    for name in names {
        let Some(found) = judge(
            &name,
            origin.get(&name),
            state.get(&name),
            hosted.get(&name),
        ) else {
            continue;
        };
        if lags(replaced, &name, hosted.get(&name)) {
            tailed_now.lagged += 1;
        } else {
            seen_now.push((name, found));
        }
    }
    let created: Vec<&str> = seen_now
        .iter()
        .filter(|(name, found)| *found == Found::Created && compact::compactable(name))
        .map(|(name, _)| name.as_str())
        .collect();
    let recorded: HashMap<String, String> = if created.is_empty() {
        HashMap::new()
    } else {
        compact::recorded_all(git, created.into_iter())?
    };
    let mut taking = Vec::new();
    let mut strays = Vec::new();
    // G1192: each write another writer made there, for `trunk` mode's record.
    let writers: BTreeSet<String> = seen_now
        .iter()
        .map(|(name, _)| trunk::wrote(name))
        .collect();
    for (name, found) in seen_now {
        let found = relisted(found, recorded.get(&name), hosted.get(&name));
        match found {
            Found::Stray => strays.push(name),
            Found::Created | Found::Moved => taking.push(name),
            Found::Compacted | Found::Held => {
                tailed_now.compacted += usize::from(found == Found::Compacted);
                state.insert(name.clone(), hosted[&name].clone());
            }
            Found::Gone => {
                state.remove(&name);
            }
        }
    }
    if let Err(why) = trunk::note(git.dir(), writers) {
        crate::stderr_line!("bay origin: {why}");
    }
    if !taking.is_empty() {
        let ids: BTreeSet<&str> = taking
            .iter()
            .filter_map(|name| hosted.get(name))
            .map(String::as_str)
            .collect();
        fetch_by_id(git, url, &ids)?;
        strays.extend(take(git, &hosted, taking, origin, state, tailed_now)?);
    }
    take_hosted(git, url, &strays, &hosted, origin, state, tailed_now)?;
    Ok(hosted_trunk)
}

/// Takes into the origin each of `taking` that is a create or a fast-forward to its value in
/// `hosted`, by compare-and-swap on the value the origin holds, which `state` holds too unless
/// the origin is in `trunk` mode; returns the rest, which are strays. A ref a write on the origin
/// moved first is left to the next pass.
fn take(
    git: &Git,
    hosted: &BTreeMap<String, String>,
    taking: Vec<String>,
    origin: &mut BTreeMap<String, String>,
    state: &mut BTreeMap<String, String>,
    tailed_now: &mut Tailed,
) -> Result<Vec<String>, String> {
    let mut input = String::new();
    let mut sent = Vec::new();
    let mut strays = Vec::new();
    for name in taking {
        let new = &hosted[&name];
        match origin.get(&name) {
            None => {
                let _ = writeln!(input, "create {name} {new}");
            }
            // An answer other than yes, a value that is no commit among them, is no fast-forward.
            Some(old) if git.is_ancestor(old, new).unwrap_or(false) => {
                let _ = writeln!(input, "update {name} {new} {old}");
            }
            Some(_) => {
                strays.push(name);
                continue;
            }
        }
        sent.push(name);
    }
    if sent.is_empty() {
        return Ok(strays);
    }
    let out = git
        .run_bytes_for(
            &["update-ref", "--stdin", "--batch-updates"],
            &[],
            Some(input.as_bytes()),
            GIT_CALL_TIMEOUT,
        )
        .map_err(|error| error.message())?;
    let left = rejected(&out);
    for name in sent.into_iter().filter(|name| !left.contains(name)) {
        let new = hosted[&name].clone();
        origin.insert(name.clone(), new.clone());
        state.insert(name, new);
        tailed_now.adopted += 1;
    }
    Ok(strays)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{Found, Replaced, found, found_kept, lags, relisted};

    #[test]
    fn a_write_only_the_hosted_remote_holds_is_taken_when_it_loses_nothing() {
        let (a, b) = (Some("a".to_owned()), Some("b".to_owned()));
        let chain = "refs/bay/changes/x";
        // Created there: taken.
        assert_eq!(found(chain, None, None, b.as_ref()), Some(Found::Created));
        // Moved there from what the origin holds: taken when a fast-forward.
        assert_eq!(
            found(chain, a.as_ref(), a.as_ref(), b.as_ref()),
            Some(Found::Moved)
        );
        // A claim moved there, or any ref deleted there: a stray.
        let place = "refs/bay/queue/7";
        assert_eq!(
            found(place, a.as_ref(), a.as_ref(), b.as_ref()),
            Some(Found::Stray)
        );
        assert_eq!(
            found(chain, a.as_ref(), a.as_ref(), None),
            Some(Found::Stray)
        );
        // A create of a claim the origin does not hold is taken.
        assert_eq!(found(place, None, None, b.as_ref()), Some(Found::Created));
    }

    #[test]
    fn in_trunk_mode_a_write_there_is_judged_against_the_origins_value() {
        let (a, b) = (Some("a".to_owned()), Some("b".to_owned()));
        let (chain, place) = ("refs/bay/changes/x", "refs/bay/queue/7");
        // What the tail last saw there is no news.
        assert_eq!(found_kept(chain, a.as_ref(), None, None), None);
        assert_eq!(found_kept(chain, a.as_ref(), b.as_ref(), b.as_ref()), None);
        // A value the origin holds too: the tail state takes it, and the tail deletes it there.
        assert_eq!(
            found_kept(chain, a.as_ref(), None, a.as_ref()),
            Some(Found::Held)
        );
        // A create, or a move from a value the tail never saw there: taken when the origin loses
        // nothing.
        assert_eq!(
            found_kept(chain, None, None, b.as_ref()),
            Some(Found::Created)
        );
        assert_eq!(
            found_kept(chain, a.as_ref(), None, b.as_ref()),
            Some(Found::Moved)
        );
        // A claim at another value is a stray; a delete there only leaves the tail state.
        assert_eq!(
            found_kept(place, a.as_ref(), None, b.as_ref()),
            Some(Found::Stray)
        );
        assert_eq!(
            found_kept(chain, a.as_ref(), a.as_ref(), None),
            Some(Found::Gone)
        );
    }

    #[test]
    fn a_ref_the_hosted_remote_did_not_move_or_the_origin_moved_too_is_the_tails() {
        let (a, b, c) = (
            Some("a".to_owned()),
            Some("b".to_owned()),
            Some("c".to_owned()),
        );
        let chain = "refs/bay/changes/x";
        assert_eq!(found(chain, b.as_ref(), a.as_ref(), a.as_ref()), None);
        assert_eq!(found(chain, b.as_ref(), a.as_ref(), c.as_ref()), None);
        assert_eq!(found(chain, b.as_ref(), None, c.as_ref()), None);
        assert_eq!(found(chain, None, a.as_ref(), None), None);
        assert_eq!(found(chain, a.as_ref(), a.as_ref(), a.as_ref()), None);
    }

    #[test]
    fn a_create_of_a_name_its_shard_records_is_deleted_there_or_a_stray() {
        let (a, b) = (Some("a".to_owned()), Some("b".to_owned()));
        // Listed again at the target its shard records: the tail deletes it there.
        assert_eq!(
            relisted(Found::Created, a.as_ref(), a.as_ref()),
            Found::Compacted
        );
        // At another target: a stray.
        assert_eq!(
            relisted(Found::Created, a.as_ref(), b.as_ref()),
            Found::Stray
        );
        // A name no shard records is a create, and a move stays a move.
        assert_eq!(relisted(Found::Created, None, b.as_ref()), Found::Created);
        assert_eq!(relisted(Found::Moved, a.as_ref(), b.as_ref()), Found::Moved);
    }

    #[test]
    fn a_listing_that_shows_what_the_tails_own_write_replaced_lags() {
        let (a, b) = (Some("a".to_owned()), Some("b".to_owned()));
        let now = Instant::now();
        let replaced: Replaced = [
            ("refs/bay/x".to_owned(), (a.clone(), now)),
            ("refs/bay/made".to_owned(), (None, now)),
        ]
        .into_iter()
        .collect();
        // The value the tail replaced, a delete or a move, and a create not yet listed: it lags.
        assert!(lags(&replaced, "refs/bay/x", a.as_ref()));
        assert!(lags(&replaced, "refs/bay/made", None));
        // Another value, or a ref the tail did not write: the sweep judges it.
        assert!(!lags(&replaced, "refs/bay/x", b.as_ref()));
        assert!(!lags(&replaced, "refs/bay/x", None));
        assert!(!lags(&replaced, "refs/bay/y", a.as_ref()));
    }
}
