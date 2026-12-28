//! The names a send may go to, and the nearest of them to one that no record names (G1320).
//!
//! Under approvals any name may be a talk's `who`, so a talk to a mistyped name reached nobody
//! and its sender was told `sent`. A send to a name no record names is refused, and the refusal
//! gives the nearest names; `--first-time` sends to a name that has no record yet.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use super::TALK_PREFIX;
use crate::change::Chain;
use crate::repo::Repo;
use crate::version::TEST_HOOKS;

/// How many near names a refusal gives.
const NEAR: usize = 3;

/// In a test build, `BAY_TEST_TALK_ANY_NAME` sends to any name, as `--first-time` does.
pub(super) fn any() -> bool {
    TEST_HOOKS && std::env::var_os("BAY_TEST_TALK_ANY_NAME").is_some()
}

/// Every name a record names: who a talk on the remote is to, whose change this clone holds, and
/// whose session the fleet map shows. `None` when the remote cannot be read: then no name can
/// be called unknown. One command reads them once.
pub(super) fn names(repo: &Repo) -> Option<&'static BTreeSet<String>> {
    static NAMES: OnceLock<Option<BTreeSet<String>>> = OnceLock::new();
    NAMES.get_or_init(|| read(repo)).as_ref()
}

fn read(repo: &Repo) -> Option<BTreeSet<String>> {
    let listed = repo
        .git
        .run(&["ls-remote", repo.remote(), &format!("{TALK_PREFIX}*")])
        .ok()?;
    let mut names: BTreeSet<String> = listed
        .lines()
        .filter_map(|line| line.split_once(TALK_PREFIX)?.1.split_once('/'))
        .map(|(who, _)| who.to_owned())
        .collect();
    names.extend(
        Chain::new(&repo.caller().git)
            .read_all()
            .ok()?
            .into_iter()
            .map(|held| held.record.actor.name),
    );
    crate::fleet::fetch(repo.caller());
    let map = crate::fleet::fleet(&repo.caller().opened_in);
    names.extend(
        map.detail
            .as_ref()
            .and_then(|detail| detail["sessions"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|session| session["actor"]["name"].as_str())
            .map(str::to_owned),
    );
    // A name no talk can be sent to is never offered as the near one.
    Some(
        names
            .iter()
            .map(|name| crate::names::talk_name(name))
            .filter(|name| crate::names::operator_name(name).is_ok())
            .collect(),
    )
}

/// G1335: what an agent hears whose actor name no talk can be sent to, where talk is on: such a
/// session polled for talks and got none, and nothing said so. `None` for a name a talk reaches.
/// Reads this machine alone; a home whose clone is not here yet counts as on.
#[must_use]
pub fn no_talks(repo: &Repo, actor: &str) -> Option<String> {
    crate::names::operator_name(&crate::names::talk_name(actor)).err()?;
    let on = |place: &Repo| crate::registry::talk_policy(&place.git).is_ok_and(|table| table.on());
    let on = super::home::awaited(repo)
        || super::home::held(repo).map_or_else(|| on(repo), |home| on(&home));
    on.then(|| {
        let shown: String = actor.chars().take(40).collect();
        format!(
            "no talk can reach the actor name {shown:?}: set BAY_ACTOR to a name of 1 to 32 \
             characters, only a-z, 0-9, - and _"
        )
    })
}

/// The names nearest to `name`, the nearest first: one that holds the other, or one at most a
/// third of its letters away.
pub(super) fn near(name: &str, names: &BTreeSet<String>) -> Vec<String> {
    let mut near: Vec<(usize, &String)> = names
        .iter()
        .filter_map(|known| {
            let away = distance(name, known);
            let holds = known.contains(name) || name.contains(known.as_str());
            (holds || away * 3 <= name.len().max(known.len())).then_some((away, known))
        })
        .collect();
    near.sort();
    near.into_iter()
        .take(NEAR)
        .map(|(_, known)| known.clone())
        .collect()
}

/// How many letters to add, drop or replace to make `a` into `b`.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = i;
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let swapped = corner + usize::from(x != *y);
            corner = row[j + 1];
            row[j + 1] = swapped.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::near;

    #[test]
    fn a_near_name_is_a_typo_or_a_part_away_and_the_nearest_is_first() {
        let names = ["core", "bay-core", "bay-cord", "docs", "web-ui"]
            .map(str::to_owned)
            .into();
        assert_eq!(near("bay-cor", &names), ["bay-cord", "bay-core"]);
        assert_eq!(near("x9-bay-core", &names), ["bay-core", "core"]);
        assert_eq!(near("dosc", &names), Vec::<String>::new());
        assert_eq!(near("doc", &names), ["docs"]);
        assert_eq!(near("planner", &names), Vec::<String>::new());
    }
}
