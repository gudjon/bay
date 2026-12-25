//! G1313 (seen 2026-12-25: an origin took no ref write for ten minutes): a serving origin drops old
//! reflog entries itself, a few refs at a time, and no push does it.
//!
//! Git runs its auto maintenance inside the push that starts it, and the `reflog-expire` task
//! there writes every ref, one by one, each to the disk. In a store of 4,200 refs that took 186 s,
//! past the 180 s bay gives a push: the push was killed in mid-write and left the ref lock and the
//! maintenance lock behind. The task was due again after each 100 old entries of the trunk.
//!
//! So a serve turns that task off for pushes ([`off_pushes`]) and each [`EVERY`] expires
//! [`PART`] reflogs, all of them in turn ([`pass`]), by Git's own `gc.reflogExpire` rules. A part
//! is done in a few seconds, far under the bound of a call.

use std::time::{Duration, Instant};

use crate::git::Git;

/// How many old entries of `HEAD` make Git's auto maintenance expire reflogs; 0 is never.
const AUTO: &str = "maintenance.reflog-expire.auto";
/// How often a serve expires a part of the reflogs.
const EVERY: Duration = Duration::from_mins(15);
/// The reflogs of one part.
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

/// Expires the part of the reflogs whose turn it is, when `last` is [`EVERY`] ago or `once`.
pub(super) fn pass(git: &Git, once: bool, last: &mut Option<Instant>) {
    if !once && last.is_some_and(|at| at.elapsed() < EVERY) {
        return;
    }
    *last = Some(Instant::now());
    if let Err(why) = expire(git, super::unix_now()) {
        crate::stderr_line!("bay origin: old reflog entries stay: {why}");
    }
}

fn expire(git: &Git, now: u64) -> Result<(), String> {
    let listed = git
        .run(&["reflog", "list"])
        .map_err(|error| error.message())?;
    let names: Vec<&str> = listed.lines().collect();
    let part = turn(&names, now);
    if part.is_empty() {
        return Ok(());
    }
    let mut args = vec!["reflog", "expire"];
    args.extend(part);
    git.run(&args).map_err(|error| error.message())?;
    Ok(())
}

/// The part of `names` whose turn it is at `now`, in Unix seconds: the parts go round with the
/// clock, so a serve that starts again goes on where it was.
fn turn<'a>(names: &'a [&'a str], now: u64) -> &'a [&'a str] {
    let parts = names.chunks(PART).len().max(1);
    let at = usize::try_from(now / EVERY.as_secs()).unwrap_or(0) % parts;
    names.chunks(PART).nth(at).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{EVERY, PART, turn};

    #[test]
    fn every_reflog_has_its_turn_once_in_a_round() {
        let names: Vec<String> = (0..PART * 2 + 7).map(|n| format!("refs/x/{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let start = 1_800_000_000 / (3 * EVERY.as_secs()) * (3 * EVERY.as_secs());
        let round: Vec<&str> = (0..3)
            .flat_map(|n| turn(&names, start + n * EVERY.as_secs()).to_vec())
            .collect();
        assert_eq!(round, names);
        assert_eq!(turn(&[], start), [""; 0]);
    }
}
