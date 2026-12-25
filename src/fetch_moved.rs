//! G1307: a fetch through the store's origin that would change some of its refs fetches those
//! alone (a measurement, 2026-12-24: a runner's fetch of `refs/bay/changes/*` with one new
//! change took 15 s on a busy machine and 2.2 s of CPU. Git first asks whether the store holds
//! every id the fetch names. When it does not find each of them in a promisor pack, as with a
//! record this store made itself, it lists all objects of those packs, 5,603,513 of them. The
//! same question without that list took 0.02 s). [`crate::fetch_unchanged`] says which fetches
//! are judged and which change nothing; this module says what one that changes something has to
//! move ([`moves`]), and [`crate::git::Git`] moves it. A fetch it does not judge runs whole.

use std::collections::BTreeMap;

use crate::fetch_unchanged::{Configured, Plan};
use crate::names::{BAY, NOTES};

/// The most refs a fetch names one by one. A store that lacks more is far behind, and Git's
/// whole fetch is the shorter call.
pub const MOST: usize = 200;

/// Where a remote's tracking refs are.
const TRACKING: &str = "refs/remotes/";

/// One remote ref that moved, and the local refs that follow it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    /// The id the remote holds.
    pub id: String,
    /// The refspecs that take it alone.
    pub specs: Vec<String>,
    /// Each local ref to write, with the id it holds now.
    pub writes: Vec<(String, Option<String>)>,
    /// Whether bay may write those refs itself once the store holds the id: each is one of
    /// bay's records or a tracking ref, and is new or taken by a `+` refspec, so Git would ask
    /// for no fast-forward.
    pub placeable: bool,
}

/// What a fetch has to move.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Moves {
    /// The refs that moved or are new.
    pub moved: Vec<Move>,
    /// The local refs whose source is gone, for a fetch that prunes, with the id each holds.
    pub gone: Vec<(String, String)>,
}

/// What the fetch of `plan` has to move, given the refs its remote lists and the store's own, as
/// [`crate::fetch_unchanged::unchanged`] reads them. `None` when Git's whole fetch has to say
/// it: an exact source is absent, two ids go to one ref, a ref that is not bay's record would be
/// deleted, or more than [`MOST`] refs move.
#[must_use]
pub fn moves(
    plan: &Plan<'_>,
    configured: &Configured,
    prunes: bool,
    remote: &BTreeMap<String, String>,
    local: &BTreeMap<String, String>,
) -> Option<Moves> {
    if plan
        .specs
        .iter()
        .any(|spec| !spec.source().contains('*') && !remote.contains_key(spec.source()))
    {
        return None;
    }
    let mut found = Moves::default();
    let mut written: BTreeMap<String, &str> = BTreeMap::new();
    for (name, id) in remote {
        let taken: Vec<(String, bool)> = plan
            .specs
            .iter()
            .filter_map(|spec| Some((spec.map(name)?, spec.forced())))
            .collect();
        if taken.is_empty() {
            continue;
        }
        let specs = taken
            .iter()
            .map(|(to, forced)| format!("{}{name}:{to}", if *forced { "+" } else { "" }))
            .collect();
        let also = configured
            .fetch
            .iter()
            .filter_map(|spec| Some((spec.map(name)?, spec.forced())));
        let mut writes = Vec::new();
        let mut placeable = true;
        for (to, forced) in taken.into_iter().chain(also) {
            match written.insert(to.clone(), id) {
                Some(before) if before != id.as_str() => return None,
                Some(_) => continue,
                None => {}
            }
            let held = local.get(&to).cloned();
            if held.as_ref() == Some(id) {
                continue;
            }
            placeable &= (forced || held.is_none())
                && [BAY, NOTES, TRACKING].iter().any(|own| to.starts_with(own));
            writes.push((to, held));
        }
        if !writes.is_empty() {
            found.moved.push(Move {
                id: id.clone(),
                specs,
                writes,
                placeable,
            });
        }
    }
    if prunes {
        for (name, id) in local {
            let mut sources = plan
                .specs
                .iter()
                .filter_map(|spec| spec.unmap(name))
                .peekable();
            if sources.peek().is_none() || sources.any(|source| remote.contains_key(&source)) {
                continue;
            }
            if !(name.starts_with(BAY) || name.starts_with(NOTES)) {
                return None;
            }
            found.gone.push((name.clone(), id.clone()));
        }
    }
    (found.moved.len() <= MOST).then_some(found)
}

/// One local ref to write: the id it holds now, and the one it is to hold; `None` is no ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The ref.
    pub name: String,
    /// The id it held when the fetch read it.
    pub held: Option<String>,
    /// The id it is to hold.
    pub to: Option<String>,
}

/// The refs that `moved` writes and `gone` deletes.
#[must_use]
pub fn steps(moved: &[&Move], gone: &[(String, String)]) -> Vec<Step> {
    let written = moved.iter().flat_map(|one| {
        one.writes.iter().map(|(name, held)| Step {
            name: name.clone(),
            held: held.clone(),
            to: Some(one.id.clone()),
        })
    });
    let deleted = gone.iter().map(|(name, held)| Step {
        name: name.clone(),
        held: Some(held.clone()),
        to: None,
    });
    written.chain(deleted).collect()
}

/// G1308: the steps of `steps` still to do, given the refs the store holds `now`: another process
/// that fetched into it at the same time did the others.
#[must_use]
pub fn left(steps: &[Step], now: &BTreeMap<String, String>) -> Vec<Step> {
    steps
        .iter()
        .filter(|step| now.get(&step.name) != step.to.as_ref())
        .cloned()
        .collect()
}

/// The input of `git update-ref --stdin` that does `steps`, all or none, each on the id it held.
#[must_use]
pub fn transaction(steps: &[Step]) -> String {
    steps
        .iter()
        .map(|Step { name, held, to }| match (held, to) {
            (Some(held), Some(to)) => format!("update {name} {to} {held}\n"),
            (None, Some(to)) => format!("create {name} {to}\n"),
            (Some(held), None) => format!("delete {name} {held}\n"),
            (None, None) => String::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{MOST, Move, Moves, left, moves, steps, transaction};
    use crate::fetch_unchanged::{Configured, Spec, plan};
    use std::collections::BTreeMap;

    fn named(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, id)| ((*name).to_owned(), (*id).to_owned()))
            .collect()
    }

    #[test]
    fn only_the_refs_that_moved_are_named_and_the_gone_ones_are_deleted() {
        let queue = plan(&["fetch", "-n", "-p", "o", "+refs/bay/q/*:refs/bay/q/*"]).unwrap();
        let remote = named(&[("refs/bay/q/a", "1"), ("refs/bay/q/b", "3")]);
        let local = named(&[
            ("refs/bay/q/a", "1"),
            ("refs/bay/q/b", "2"),
            ("refs/bay/q/c", "4"),
        ]);
        let found = moves(&queue, &Configured::default(), true, &remote, &local).unwrap();
        assert_eq!(
            found.moved,
            [Move {
                id: "3".to_owned(),
                specs: vec!["+refs/bay/q/b:refs/bay/q/b".to_owned()],
                writes: vec![("refs/bay/q/b".to_owned(), Some("2".to_owned()))],
                placeable: true,
            }]
        );
        assert_eq!(found.gone, [("refs/bay/q/c".to_owned(), "4".to_owned())]);
        let kept = moves(&queue, &Configured::default(), false, &remote, &local).unwrap();
        let gone = Vec::new();
        assert_eq!(kept, Moves { gone, ..found });
    }

    /// G1308: a ref that another process moved to its id, or deleted, meanwhile is done; one it
    /// moved elsewhere is not, and keeps the id this fetch read.
    #[test]
    fn a_ref_another_process_wrote_meanwhile_is_no_step_left() {
        let one = Move {
            id: "2".to_owned(),
            specs: Vec::new(),
            writes: vec![
                ("refs/bay/q/a".to_owned(), Some("1".to_owned())),
                ("refs/bay/q/b".to_owned(), None),
                ("refs/bay/q/c".to_owned(), Some("1".to_owned())),
            ],
            placeable: true,
        };
        let gone = [
            ("refs/bay/q/d".to_owned(), "4".to_owned()),
            ("refs/bay/q/e".to_owned(), "5".to_owned()),
        ];
        let all = steps(&[&one], &gone);
        let now = named(&[
            ("refs/bay/q/a", "2"),
            ("refs/bay/q/c", "3"),
            ("refs/bay/q/e", "5"),
        ]);
        assert_eq!(
            transaction(&left(&all, &now)),
            "create refs/bay/q/b 2\nupdate refs/bay/q/c 2 1\ndelete refs/bay/q/e 5\n"
        );
    }

    #[test]
    fn git_judges_a_ref_with_no_plus_and_a_branch() {
        let none = Configured::default();
        let own = plan(&["fetch", "-n", "o", "refs/bay/c/*:refs/bay/c/*"]).unwrap();
        let remote = named(&[("refs/bay/c/a", "2"), ("refs/bay/c/b", "2")]);
        let local = named(&[("refs/bay/c/a", "1")]);
        let found = moves(&own, &none, false, &remote, &local).unwrap().moved;
        assert!(
            !found[0].placeable,
            "a move with no + is a fast-forward or refused"
        );
        assert!(found[1].placeable, "a new ref asks for none");
        let branch = plan(&["fetch", "-n", "o", "+refs/heads/x:refs/heads/x"]).unwrap();
        let remote = named(&[("refs/heads/x", "2")]);
        let found = moves(&branch, &none, false, &remote, &named(&[])).unwrap();
        assert!(!found.moved[0].placeable);
        let pruned = plan(&["fetch", "-n", "-p", "o", "+refs/heads/*:refs/remotes/o/*"]).unwrap();
        let local = named(&[("refs/remotes/o/x", "2"), ("refs/remotes/o/HEAD", "2")]);
        assert_eq!(moves(&pruned, &none, true, &remote, &local), None);
    }

    #[test]
    fn a_ref_the_remotes_config_also_writes_moves_with_it() {
        let dev = plan(&["fetch", "-n", "o", "+refs/heads/dev:refs/bay/trunk"]).unwrap();
        let tracking = Configured {
            fetch: vec![Spec::parse("+refs/heads/*:refs/remotes/o/*").unwrap()],
            ..Configured::default()
        };
        let remote = named(&[("refs/heads/dev", "2")]);
        let local = named(&[("refs/bay/trunk", "2"), ("refs/remotes/o/dev", "1")]);
        let found = moves(&dev, &tracking, false, &remote, &local).unwrap();
        assert_eq!(found.moved[0].specs, ["+refs/heads/dev:refs/bay/trunk"]);
        assert_eq!(
            found.moved[0].writes,
            [("refs/remotes/o/dev".to_owned(), Some("1".to_owned()))]
        );
    }

    #[test]
    fn git_fetches_whole_when_a_source_is_absent_two_ids_meet_or_too_much_moved() {
        let none = Configured::default();
        let exact = plan(&["fetch", "-n", "o", "+refs/a:refs/a"]).unwrap();
        assert_eq!(moves(&exact, &none, false, &named(&[]), &named(&[])), None);
        let two = plan(&["fetch", "-n", "o", "+refs/a:refs/x", "+refs/b:refs/x"]).unwrap();
        let both = named(&[("refs/a", "1"), ("refs/b", "2")]);
        assert_eq!(moves(&two, &none, false, &both, &named(&[])), None);
        let all = plan(&["fetch", "-n", "o", "+refs/bay/*:refs/bay/*"]).unwrap();
        let many: BTreeMap<String, String> = (0..=MOST)
            .map(|at| (format!("refs/bay/{at}"), "1".to_owned()))
            .collect();
        assert_eq!(moves(&all, &none, false, &many, &named(&[])), None);
    }
}
