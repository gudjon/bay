//! G988: a fetch that ran out of time is given longer the next time it runs (a fleet finding,
//! 2026-11-29: a store a day behind fetched the other writers' evidence notes on each runner
//! pass; each fetch needed longer than [`GIT_NETWORK_TIMEOUT`], was killed at it, and the next
//! one started over, so the store never caught up and each pass downloaded the same objects
//! again). A fetch that runs out of time gets twice its bound the next time the same fetch runs,
//! up to [`MOST`]; one that ends in under half its bound gives half back, down to the default.
//! The bound is kept per store and per fetch (its arguments), in `<common>/bay/fetch-bound/`, so
//! a quick fetch of other refs does not shrink it.

use crate::result::GIT_NETWORK_TIMEOUT;
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The largest bound a fetch is given.
pub const MOST: Duration = Duration::from_mins(30);

/// How long a kept bound of a fetch that does not run again stays: a later write removes it.
const KEPT: Duration = Duration::from_hours(7 * 24);

/// The file that keeps the bound of the fetch `args` from the store at `common`.
fn file(common: &Path, args: &[&str]) -> PathBuf {
    let key = crate::agent_settings::hex(&Sha256::digest(args.join("\0").as_bytes()));
    common.join("bay").join("fetch-bound").join(&key[..16])
}

/// The bound of the fetch `args` from the store at `common`: the kept one, else
/// [`GIT_NETWORK_TIMEOUT`].
#[must_use]
pub fn of(common: &Path, args: &[&str]) -> Duration {
    std::fs::read_to_string(file(common, args))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .map_or(GIT_NETWORK_TIMEOUT, |secs| {
            Duration::from_secs(secs).clamp(GIT_NETWORK_TIMEOUT, MOST)
        })
}

/// How a fetch ended, for the bound it gets next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// It ended (with success) after this long.
    In(Duration),
    /// It ran out of its own bound.
    OutOfTime,
}

/// The bound after a fetch given `bound` that `ended` so.
#[must_use]
pub fn next(bound: Duration, ended: Ended) -> Duration {
    match ended {
        Ended::OutOfTime => (bound * 2).min(MOST),
        Ended::In(took) if took * 2 < bound => (bound / 2).max(GIT_NETWORK_TIMEOUT),
        Ended::In(_) => bound,
    }
}

/// Keeps the bound after the fetch `args` from the store at `common`, given `bound`, `ended` so:
/// see [`next`].
pub fn learn(common: &Path, args: &[&str], bound: Duration, ended: Ended) {
    let next = next(bound, ended);
    if next != bound {
        keep(common, args, next);
    }
}

/// Keeps `bound` for the fetch `args` from the store at `common`. The default is kept as no
/// file; a kept bound older than [`KEPT`] is removed.
pub fn keep(common: &Path, args: &[&str], bound: Duration) {
    let file = file(common, args);
    if bound <= GIT_NETWORK_TIMEOUT {
        let _ = std::fs::remove_file(&file);
        return;
    }
    let Some(dir) = file.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > KEPT);
            if old {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, bound.as_secs().to_string()).is_ok() {
        let _ = crate::durable::rename(&tmp, &file);
    }
}

#[cfg(test)]
mod tests {
    use super::{Ended, GIT_NETWORK_TIMEOUT, MOST, keep, next, of};
    use std::time::Duration;

    /// A fetch that ran out of time gets twice its bound, up to the most; one that ended in
    /// under half its bound gives half back, down to the default; any other keeps it.
    #[test]
    fn a_timed_out_fetch_doubles_its_bound_and_a_quick_one_halves_it() {
        let secs = Duration::from_secs;
        let out = Ended::OutOfTime;
        assert_eq!(next(GIT_NETWORK_TIMEOUT, out), GIT_NETWORK_TIMEOUT * 2);
        assert_eq!(next(secs(1200), out), MOST);
        assert_eq!(next(MOST, out), MOST);
        assert_eq!(next(secs(720), Ended::In(secs(100))), secs(360));
        assert_eq!(next(secs(360), Ended::In(secs(10))), GIT_NETWORK_TIMEOUT);
        assert_eq!(
            next(GIT_NETWORK_TIMEOUT, Ended::In(secs(1))),
            GIT_NETWORK_TIMEOUT
        );
        assert_eq!(next(secs(720), Ended::In(secs(400))), secs(720));
    }

    /// A kept bound is read back for the same fetch of the same store only; the default is
    /// kept as no file, and a kept value out of range is read within it.
    #[test]
    fn a_kept_bound_is_the_same_fetchs_own() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path();
        let evidence = ["fetch", "-q", "origin", "+refs/notes/x/*:refs/notes/x/*"];
        let trunk = ["fetch", "-q", "origin", "main"];
        assert_eq!(of(common, &evidence), GIT_NETWORK_TIMEOUT);
        keep(common, &evidence, Duration::from_mins(12));
        assert_eq!(of(common, &evidence), Duration::from_mins(12));
        assert_eq!(of(common, &trunk), GIT_NETWORK_TIMEOUT);
        keep(common, &evidence, GIT_NETWORK_TIMEOUT);
        assert_eq!(of(common, &evidence), GIT_NETWORK_TIMEOUT);
        let folder = common.join("bay").join("fetch-bound");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        keep(common, &trunk, Duration::from_secs(360));
        let kept = std::fs::read_dir(&folder)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::write(&kept, "99999").unwrap();
        assert_eq!(of(common, &trunk), MOST);
    }
}
