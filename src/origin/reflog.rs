//! G1313 (seen 2026-12-25: an origin took no ref write for ten minutes): a serving origin drops old
//! reflog entries itself, a few refs at a time, and no push does it.
//!
//! Git runs its auto maintenance inside the push that starts it, and the `reflog-expire` task
//! there writes every ref, one by one, each to the disk. In a store of 4,200 refs that took 186 s,
//! past the 180 s bay gives a push: the push was killed in mid-write and left the ref lock and the
//! maintenance lock behind. The task was due again after each 100 old entries of the trunk.
//!
//! So a serve turns that task off for pushes ([`off_pushes`]) and expires the reflogs itself
//! ([`pass`]), by Git's own `gc.reflogExpire` rules: a day has [`SLOTS`] slots, and each reflog
//! has one of them by its name. One call takes at most [`PART`] reflogs, a few seconds of work, far
//! under the bound of a call.
//!
//! G1314 (seen 2026-12-26: entries stayed after their turn): the slot of a reflog reads its name
//! alone. A turn by its place in the list moved each time the number of refs did.

use crate::git::Git;

/// How many old entries of `HEAD` make Git's auto maintenance expire reflogs; 0 is never.
const AUTO: &str = "maintenance.reflog-expire.auto";
/// The slots of a day; a serve expires the reflogs of one slot in each.
const SLOTS: u64 = 96;
/// The length of a slot, in seconds.
const SLOT_S: u64 = 24 * 60 * 60 / SLOTS;
/// The most reflogs of one call.
const PART: usize = 50;

/// Turns the reflog task off for the pushes of the origin at `git`, unless its config says a
/// value already. Whether it set it.
pub(super) fn off_pushes(git: &Git) -> Result<bool, String> {
    let set = git
        .config_get_local(AUTO)
        .map_err(|error| error.message())?;
    if set.is_some() {
        return Ok(false);
    }
    git.run(&["config", AUTO, "0"])
        .map_err(|error| error.message())?;
    Ok(true)
}

/// Expires the reflogs of the slot that runs now, unless `last` is that slot; all of them at
/// `once`.
pub(super) fn pass(git: &Git, once: bool, last: &mut Option<u64>) {
    let now = super::unix_now() / SLOT_S;
    if !once && *last == Some(now) {
        return;
    }
    *last = Some(now);
    if let Err(why) = expire(git, (!once).then_some(now % SLOTS)) {
        crate::stderr_line!("bay origin: old reflog entries stay: {why}");
    }
}

fn expire(git: &Git, turn: Option<u64>) -> Result<(), String> {
    let listed = git
        .run(&["reflog", "list"])
        .map_err(|error| error.message())?;
    let names: Vec<&str> = listed
        .lines()
        .filter(|name| turn.is_none_or(|turn| slot(name) == turn))
        .collect();
    for part in names.chunks(PART) {
        let mut args = vec!["reflog", "expire"];
        args.extend(part);
        git.run(&args).map_err(|error| error.message())?;
    }
    Ok(())
}

/// The slot of the day of the reflog `name`: FNV-1a over its bytes, the same in every build, so a
/// serve that starts again or moves to a new bay keeps each turn.
fn slot(name: &str) -> u64 {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    hash % SLOTS
}

#[cfg(test)]
mod tests {
    use super::{SLOTS, slot};

    #[test]
    fn the_slot_of_a_reflog_reads_its_name_alone_and_the_slots_share_the_names() {
        // A value of another build: a new one would move every turn at an upgrade.
        assert_eq!(slot("refs/heads/main"), 61);
        let mut held = vec![0_usize; usize::try_from(SLOTS).unwrap()];
        for n in 0..4_800 {
            held[usize::try_from(slot(&format!("refs/bay/changes/{n}"))).unwrap()] += 1;
        }
        assert!(held.iter().all(|&n| (15..=100).contains(&n)), "{held:?}");
    }
}
