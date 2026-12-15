//! G1192 (asked 2026-12-15: the hosted remote holds only the trunk and the releases): an origin
//! in `trunk` mode keeps bay's records off its hosted remote. It works as one in `mirror` mode
//! does ([`super`]), except that its tail sends the hosted remote none of bay's refs and notes:
//! it deletes each one the hosted remote holds, by compare-and-swap on the value it read there,
//! [`super::TAIL_BATCH`] to a push. The hosted remote keeps the trunk, which the tail sends, and
//! the tags and every other branch, which the origin's hook sends as it takes them.
//!
//! No write is lost on the way. A sweep in `trunk` mode judges each bay ref the hosted remote
//! holds against the origin's value ([`super::adopted`]): the origin takes a create or a
//! fast-forward, keeps any other value it does not hold at [`names::ORIGIN_STRAY`], and only
//! then does the tail delete it there.
//!
//! A machine that reads bay's records from the hosted remote reads none in `trunk` mode. So a
//! tailing origin keeps a record of the writers it sees there, [`WRITERS`]: each machine whose
//! relay request it read ([`super::relayed`]), and each bay ref another writer wrote there that
//! the origin took or kept apart, by the runner or namespace its name gives. An origin whose
//! config says `trunk` mirrors until the record has looked for [`QUIET_KEY`] (seven days by
//! default) and names no writer in that time; then it writes [`names::ORIGIN_TRUNK`] on the
//! hosted remote, then [`TRUNK`] in its own directory, and its next pass works in `trunk` mode.
//! `bay doctor` on the origin names each writer of that time. A machine that only reads the
//! hosted remote, and never writes there, is not seen: [`names::ORIGIN_TRUNK`] there says where
//! the records are.
//!
//! An origin in `trunk` mode whose config names another mode mirrors again from its next pass:
//! it removes the hosted mark, then [`TRUNK`], and its tail sends bay's refs again. That is safe
//! at any time: the tail state says what the hosted remote holds, and the tail only sends more.
//! An origin that takes over from its peer (`bay host takeover`) works in `trunk` mode at once
//! when its config says `trunk` and the hosted remote holds [`names::ORIGIN_TRUNK`]: the old
//! holder waited out the quiet time.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use super::{Mode, Update, Upstream, mark_commit, push, stray_kind, unix_now};
use crate::git::Git;
use crate::names;
use crate::result::GIT_NETWORK_TIMEOUT;

/// The file in an origin's git directory that keeps it in `trunk` mode while [`super::MIRROR`]
/// keeps it mirroring.
pub(super) const TRUNK: &str = "bay/trunk";
/// The record of the writers a tailing origin saw on its hosted remote: a first line
/// `since <unix>`, when it began to look, then a line `<unix>\t<writer>` for each writer, when
/// it was last seen.
const WRITERS: &str = "bay/hosted-writers";
/// Git config on the origin: how long, in seconds, the record must look and name no writer
/// before the origin works in `trunk` mode. `0` makes it work in `trunk` mode at its next pass.
pub const QUIET_KEY: &str = "bay.trunkQuietS";
/// [`QUIET_KEY`] when unset: seven days, so a machine that writes once a week is seen.
const QUIET_S: u64 = 7 * 24 * 3600;

/// The writers a tailing origin saw on its hosted remote, and since when it looks.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Writers {
    since: u64,
    seen: BTreeMap<String, u64>,
}

impl Writers {
    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let since = lines.next()?.strip_prefix("since ")?.trim().parse().ok()?;
        let seen = lines
            .filter_map(|line| {
                let (at, writer) = line.split_once('\t')?;
                Some((writer.to_owned(), at.trim().parse().ok()?))
            })
            .collect();
        Some(Self { since, seen })
    }

    fn text(&self) -> String {
        let mut text = format!("since {}\n", self.since);
        for (writer, at) in &self.seen {
            let _ = writeln!(text, "{at}\t{writer}");
        }
        text
    }

    /// Each writer seen less than `quiet` seconds before `now`, with when.
    fn named(&self, now: u64, quiet: u64) -> Vec<(&str, u64)> {
        self.seen
            .iter()
            .filter(|(_, at)| now.saturating_sub(**at) < quiet)
            .map(|(writer, at)| (writer.as_str(), *at))
            .collect()
    }

    /// How many seconds after `now` the record will have looked for `quiet` seconds and seen no
    /// writer in them: 0 when it has now.
    fn waits(&self, now: u64, quiet: u64) -> u64 {
        self.seen
            .values()
            .chain(std::iter::once(&self.since))
            .map(|at| at.saturating_add(quiet).saturating_sub(now))
            .max()
            .unwrap_or_default()
    }
}

/// The record of the origin at `dir`; `None` before it begins, or when it cannot be read.
fn read(dir: &Path) -> Option<Writers> {
    Writers::parse(&std::fs::read_to_string(dir.join(WRITERS)).ok()?)
}

/// Writes `text` to the file `name` in `dir` whole, or leaves it as it was.
fn write_file(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    let path = dir.join(name);
    let writing = path.with_extension("new");
    std::fs::write(&writing, text)
        .and_then(|()| crate::durable::rename(&writing, &path))
        .map_err(|error| format!("bay origin: cannot write {name}: {error}"))
}

/// The writer that wrote the bay ref `name` on the hosted remote: its runner or namespace.
pub(super) fn wrote(name: &str) -> String {
    format!("wrote {}", stray_kind(name))
}

/// The writer that is `machine`, which wrote a relay request on the hosted remote.
pub(super) fn relayed(machine: &str) -> String {
    format!("relay {machine}")
}

/// Notes `writers`, each seen on the hosted remote now, in the record of the origin at `dir`, and
/// begins the record when there is none.
///
/// # Errors
///
/// The record could not be written.
pub(super) fn note<I: IntoIterator<Item = String>>(dir: &Path, writers: I) -> Result<(), String> {
    let now = unix_now();
    let (mut record, mut changed) = match read(dir) {
        Some(record) => (record, false),
        None => (
            Writers {
                since: now,
                seen: BTreeMap::new(),
            },
            true,
        ),
    };
    for writer in writers {
        record.seen.insert(writer, now);
        changed = true;
    }
    if changed {
        write_file(dir, WRITERS, &record.text())
    } else {
        Ok(())
    }
}

/// [`QUIET_KEY`] of the origin at `git`.
fn quiet_s(git: &Git) -> u64 {
    git.config_get(QUIET_KEY)
        .ok()
        .flatten()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(QUIET_S)
}

/// Whether the mirroring origin at `dir` may work in `trunk` mode now: its record has looked for
/// [`QUIET_KEY`] and names no writer in that time. It begins the record when there is none.
///
/// # Errors
///
/// The record could not be written.
pub(super) fn due(git: &Git, dir: &Path) -> Result<bool, String> {
    note(dir, std::iter::empty())?;
    Ok(read(dir).is_some_and(|record| record.waits(unix_now(), quiet_s(git)) == 0))
}

/// Makes the mirroring origin at `dir` work in `trunk` mode: it writes [`names::ORIGIN_TRUNK`] on
/// the hosted remote at `url` first, so the hosted remote says where the records are before the
/// tail deletes the first of them, then [`TRUNK`].
///
/// # Errors
///
/// The hosted remote did not take the mark, or the file could not be written: the origin mirrors
/// until a later pass.
pub(super) fn enter(git: &Git, dir: &Path, url: &str) -> Result<(), String> {
    let update = Update {
        name: names::ORIGIN_TRUNK.to_owned(),
        old: String::new(),
        new: mark_commit(
            git,
            &[],
            "bay origin keeps bay's records here; it sends only the trunk",
        )?,
    };
    let pushed = push(git, url, &[update], false, GIT_NETWORK_TIMEOUT)?;
    // A create of a name the hosted remote holds is refused as stale: the mark stands.
    if !pushed
        .rejected
        .iter()
        .all(|(_, why)| why.contains("stale info"))
    {
        return Err(format!(
            "the hosted remote did not take {}: {}",
            names::ORIGIN_TRUNK,
            pushed.refusals()
        ));
    }
    write_file(dir, TRUNK, &format!("{}\n", unix_now()))
}

/// Removes [`names::ORIGIN_TRUNK`] from the hosted remote at `url`. A hosted remote that does
/// not hold it is no error.
///
/// # Errors
///
/// The hosted remote did not answer or did not remove it.
pub(super) fn unmark(git: &Git, url: &str) -> Result<(), String> {
    let delete = format!(":{}", names::ORIGIN_TRUNK);
    let (code, out, err) = git
        .run_status_for(&["push", "--porcelain", url, &delete], GIT_NETWORK_TIMEOUT)
        .map_err(|error| error.message())?;
    // A remote with no such ref says so: Git's client before it sends, or the remote as it takes
    // the delete.
    if code == 0
        || err.contains("remote ref does not exist")
        || err.contains("deleting a non-existent ref")
    {
        return Ok(());
    }
    Err(format!(
        "the hosted remote did not remove {}: {}",
        names::ORIGIN_TRUNK,
        if err.is_empty() { out } else { err }
    ))
}

/// Removes [`TRUNK`] from `dir`, if it is there.
///
/// # Errors
///
/// The file is there and could not be removed.
pub(super) fn drop_mark(dir: &Path) -> Result<(), String> {
    match std::fs::remove_file(dir.join(TRUNK)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("bay origin: cannot remove {TRUNK}: {error}")),
    }
}

/// Makes the origin at `dir`, in `trunk` mode, mirror again: it removes the hosted mark from
/// the hosted remote at `url`, then [`TRUNK`], so the tail sends bay's refs from the next pass.
///
/// # Errors
///
/// The hosted remote did not remove the mark, or the file could not be removed: the origin stays
/// in `trunk` mode until a later pass.
pub(super) fn leave(git: &Git, dir: &Path, url: &str) -> Result<(), String> {
    unmark(git, url)?;
    drop_mark(dir)
}

/// G1166: makes the origin at `dir`, which took over from its peer and mirrors, work in `trunk`
/// mode at once when the hosted remote at `url` holds [`names::ORIGIN_TRUNK`]: its old holder
/// waited out the quiet time. Whether it does: a hosted remote that does not answer, or a file
/// that cannot be written, is told, and the origin mirrors until its quiet time is out.
pub(super) fn resume(git: &Git, dir: &Path, url: &str) -> bool {
    held(git, dir, url).unwrap_or_else(|why| {
        crate::stderr_line!("bay origin: {why}");
        false
    })
}

/// [`resume`]: whether the hosted remote at `url` holds [`names::ORIGIN_TRUNK`], and
/// [`TRUNK`] is written in `dir` when it does.
fn held(git: &Git, dir: &Path, url: &str) -> Result<bool, String> {
    let (code, out, err) = git
        .run_status_for(
            &["ls-remote", "--refs", url, names::ORIGIN_TRUNK],
            GIT_NETWORK_TIMEOUT,
        )
        .map_err(|error| error.message())?;
    if code != 0 {
        return Err(format!("the hosted remote did not answer: {}", err.trim()));
    }
    if out.trim().is_empty() {
        return Ok(false);
    }
    write_file(dir, TRUNK, &format!("{}\n", unix_now()))?;
    Ok(true)
}

/// What `bay doctor` says of the `trunk` mode of an origin.
pub struct Doctor {
    /// The `trunk_only` field of the origin row: `on`, `quiet_s`, `writers` (each writer seen
    /// in the quiet time, with `seen_s_ago`), and `waits_s` while the origin mirrors.
    pub row: Value,
    /// Whether the record names a writer in the quiet time.
    pub named: bool,
}

/// What `bay doctor` says of the `trunk` mode of the origin at `git`, `dir` its git directory,
/// whose upstream is `upstream`: `None` unless its config says `trunk` or it works in it.
#[must_use]
pub fn doctor(git: &Git, dir: &Path, upstream: &Upstream) -> Option<Doctor> {
    if upstream.configured != Mode::Trunk && upstream.mode != Mode::Trunk {
        return None;
    }
    let (now, quiet) = (unix_now(), quiet_s(git));
    let record = read(dir);
    let named = record
        .as_ref()
        .map_or_else(Vec::new, |record| record.named(now, quiet));
    let writers: Vec<Value> = named
        .iter()
        .map(|(writer, at)| json!({"writer": writer, "seen_s_ago": now.saturating_sub(*at)}))
        .collect();
    let on = upstream.mode == Mode::Trunk;
    let mut row = json!({"on": on, "quiet_s": quiet, "writers": writers});
    if !on {
        row["waits_s"] = json!(
            record
                .as_ref()
                .map_or(quiet, |record| record.waits(now, quiet))
        );
    }
    Some(Doctor {
        row,
        named: !named.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::Writers;

    const DAY: u64 = 86_400;

    #[test]
    fn the_record_of_writers_reads_as_it_was_written() {
        let record = Writers {
            since: 7,
            seen: [
                ("relay desk-1".to_owned(), 9),
                ("wrote executor/r1".to_owned(), 8),
            ]
            .into_iter()
            .collect(),
        };
        assert_eq!(Writers::parse(&record.text()), Some(record));
        assert_eq!(Writers::parse("no record\n"), None);
    }

    #[test]
    fn trunk_mode_waits_out_the_quiet_time_and_each_writer_seen_in_it() {
        let quiet = 7 * DAY;
        // A record that has looked for less than the quiet time waits for the rest of it.
        let fresh = Writers {
            since: 10 * DAY,
            seen: BTreeMap::new(),
        };
        assert_eq!(fresh.waits(11 * DAY, quiet), 6 * DAY);
        assert_eq!(fresh.waits(17 * DAY, quiet), 0);
        // A writer seen in the quiet time is named, and the mode waits until it is out of it.
        let record = Writers {
            since: 0,
            seen: [("relay desk-1".to_owned(), 5 * DAY)].into_iter().collect(),
        };
        assert_eq!(
            record.named(8 * DAY, quiet),
            vec![("relay desk-1", 5 * DAY)]
        );
        assert_eq!(record.waits(8 * DAY, quiet), 4 * DAY);
        assert_eq!(record.named(12 * DAY, quiet), Vec::<(&str, u64)>::new());
        assert_eq!(record.waits(12 * DAY, quiet), 0);
        // A quiet time of 0 names no writer and waits for nothing.
        assert_eq!(record.named(5 * DAY, 0), Vec::<(&str, u64)>::new());
        assert_eq!(record.waits(5 * DAY, 0), 0);
    }
}
