//! G1187 (BACKLOG 447, "cache tiers, each with more than 99 % hits"; plan row S5): how often each
//! cache tier bay keeps answered a lookup itself. A process counts three tiers as it uses them,
//! and its line in `bay/spent` carries the counts as `cache`, `{"<tier>": [hits, misses]}`
//! (only the tiers it used):
//!
//! - `refs`: a fetch the store already held every ref of, so one listing answered it and Git's
//!   fetch did not run (G1097), against such a fetch that ran because a read failed. G1250: a
//!   fetch that ran because a ref moved on the origin brought new data, which no cache holds. It
//!   is counted apart, as `new` (`cache_new`: `{"refs": new}`), never as a miss, so the share
//!   neither falls when a runner finds new work nor rises when it asks more often;
//! - `objects`: in a partial clone, a read by name that the store answered, against one that
//!   had to fetch an absent object by id from its promisor remote (G104b). A store that lets Git
//!   fetch lazily is not counted: Git does not say when it fetched;
//! - `units`: the units of a check with `reuse = "units"` that a run copied from an earlier
//!   record (S5), against the units it ran.
//!
//! Two tiers are counted where they are decided, and this module only reads them: the LAN origin
//! by the line's `network_by_tier` (a call the origin served, against one sent to it that never
//! reached it; a call sent past it on purpose is `direct`), and a check record carried rather
//! than run by the records themselves (`bay status`, `detail.flow.carried`). `bay doctor`'s
//! `caches` row ([`row`]) sums the store's lines of the last day by tier. Nothing decides by
//! these counts.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use serde::Deserialize;
use serde_json::{Value, json};

/// A fetch answered by the refs the store holds ([`crate::fetch_unchanged`]).
pub const REFS: &str = "refs";

/// A read by name in a partial clone ([`crate::git`]'s `named_absent`).
pub const OBJECTS: &str = "objects";

/// A unit of a check with `reuse = "units"` ([`crate::check`]'s `reuse`).
pub const UNITS: &str = "units";

/// The share of its lookups each tier is to answer (BACKLOG 447).
const TARGET: f64 = 0.99;

/// The fewest lookups in the window on which a tier's share is judged.
const MEASURED: u64 = 100;

/// How far back the row reads: one day.
const WINDOW_S: u64 = 86_400;

/// The most bytes of lines the row reads (a busy origin writes about 17 MB a day).
const MOST_BYTES: u64 = 64 * 1024 * 1024;

/// This process's hits and misses by tier, over every thread.
static COUNTS: Mutex<BTreeMap<&'static str, (u64, u64)>> = Mutex::new(BTreeMap::new());

/// G1250: this process's lookups by tier that found new data, over every thread.
static NEW: Mutex<BTreeMap<&'static str, u64>> = Mutex::new(BTreeMap::new());

/// Counts `hits` and `misses` of `tier`.
pub fn count(tier: &'static str, hits: u64, misses: u64) {
    if hits == 0 && misses == 0 {
        return;
    }
    let mut all = COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = all.entry(tier).or_default();
    entry.0 = entry.0.saturating_add(hits);
    entry.1 = entry.1.saturating_add(misses);
}

/// Counts one lookup of `tier`: a hit when `hit`.
pub fn lookup(tier: &'static str, hit: bool) {
    count(tier, u64::from(hit), u64::from(!hit));
}

/// G1250: counts one lookup of `tier` that found new data, neither a hit nor a miss.
pub fn new_data(tier: &'static str) {
    let mut all = NEW.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = all.entry(tier).or_default();
    *entry = entry.saturating_add(1);
}

/// This process's counts so far, as its line carries them: `{"<tier>": [hits, misses]}`.
#[must_use]
pub fn process_counts() -> Value {
    let all = COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
    Value::Object(
        all.iter()
            .map(|(tier, (hits, misses))| ((*tier).to_owned(), json!([hits, misses])))
            .collect(),
    )
}

/// G1250: this process's lookups that found new data, as its line carries them:
/// `{"<tier>": new}`.
#[must_use]
pub fn process_new() -> Value {
    let all = NEW.lock().unwrap_or_else(PoisonError::into_inner);
    Value::Object(
        all.iter()
            .map(|(tier, new)| ((*tier).to_owned(), json!(new)))
            .collect(),
    )
}

/// Starts this process's counts again (G1062: a looping runner's next line counts its own).
pub fn restart() {
    COUNTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    NEW.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

/// What the row reads of a line: its tier counts, its lookups that found new data (G1250), and
/// its network calls by tier (`[tier, ms, calls]`).
#[derive(Debug, Default, Deserialize)]
struct Line {
    #[serde(default)]
    cache: BTreeMap<String, (u64, u64)>,
    #[serde(default)]
    cache_new: BTreeMap<String, u64>,
    #[serde(default)]
    network_by_tier: Vec<(String, u64, u64)>,
}

/// One tier's sums over the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sums {
    hits: u64,
    misses: u64,
    /// For the origin: calls sent past it on purpose, or from a store that names none.
    direct: u64,
    /// G1250: lookups that found new data, in neither hits nor misses.
    new: u64,
}

/// The sums by tier of `lines`: each line's `cache`, and its `network_by_tier` as the origin
/// tier (`origin` a hit, `origin-down` a miss, `direct` neither).
fn sums(lines: &[Line]) -> BTreeMap<String, Sums> {
    let mut all: BTreeMap<String, Sums> = BTreeMap::new();
    for line in lines {
        for (tier, (hits, misses)) in &line.cache {
            let sums = all.entry(tier.clone()).or_default();
            sums.hits = sums.hits.saturating_add(*hits);
            sums.misses = sums.misses.saturating_add(*misses);
        }
        for (tier, new) in &line.cache_new {
            let sums = all.entry(tier.clone()).or_default();
            sums.new = sums.new.saturating_add(*new);
        }
        for (tier, _, calls) in &line.network_by_tier {
            let sums = all.entry(crate::git::TIER_ORIGIN.to_owned()).or_default();
            match tier.as_str() {
                crate::git::TIER_ORIGIN => sums.hits = sums.hits.saturating_add(*calls),
                crate::git::TIER_ORIGIN_DOWN => sums.misses = sums.misses.saturating_add(*calls),
                crate::git::TIER_DIRECT => sums.direct = sums.direct.saturating_add(*calls),
                _ => {}
            }
        }
    }
    all
}

/// The share of lookups `sums` answered, to four places; `None` with no lookup.
fn share(sums: Sums) -> Option<f64> {
    let lookups = u128::from(sums.hits.saturating_add(sums.misses));
    (lookups > 0).then(|| {
        // In hundredths of a percent, rounded: at most 10,000, so exact as a float.
        let basis = (u128::from(sums.hits) * 10_000 + lookups / 2) / lookups;
        f64::from(u32::try_from(basis).unwrap_or(10_000)) / 10_000.0
    })
}

/// The row of the line texts `texts`, read `whole` or cut at [`MOST_BYTES`]. A line that does
/// not read is counted in `unread`.
fn row_of(texts: &[String], whole: bool) -> Value {
    let lines: Vec<Line> = texts
        .iter()
        .filter_map(|text| serde_json::from_str(text).ok())
        .collect();
    let mut tiers = serde_json::Map::new();
    let mut below = Vec::new();
    for (tier, sums) in sums(&lines) {
        let share = share(sums);
        let measured = sums.hits.saturating_add(sums.misses) >= MEASURED;
        if measured && share.is_some_and(|share| share < TARGET) {
            below.push(tier.clone());
        }
        let mut entry = json!({"hits": sums.hits, "misses": sums.misses, "share": share});
        if tier == crate::git::TIER_ORIGIN {
            entry["direct"] = json!(sums.direct);
        }
        if sums.new > 0 {
            entry["new"] = json!(sums.new);
        }
        tiers.insert(tier, entry);
    }
    let mut row = json!({
        "name": "caches",
        "state": if below.is_empty() { "green" } else { "advisory" },
        "window_s": WINDOW_S,
        "lines": texts.len(),
        "unread": texts.len() - lines.len(),
        "whole": whole,
        "tiers": tiers,
    });
    if !below.is_empty() {
        row["below"] = json!(below);
        row["note"] = json!(format!(
            "under {:.0} % of lookups answered from the cache in the last day, over at least {MEASURED} lookups",
            TARGET * 100.0
        ));
    } else if texts.is_empty() {
        row["note"] = json!("no bay command wrote a line in this store in the last day");
    }
    row
}

/// `bay doctor`'s `caches` row: by tier, the hits and misses the store's `bay/spent` lines of
/// the last day count, the share answered from the cache (null with no lookup), and apart the
/// lookups that found new data (`new`, G1250), which the share does not count. `advisory`
/// names in `below` each tier that answered under 99 % of at least 100 lookups; it never makes
/// doctor red. Check records carried rather than run are in `bay status` (`detail.flow`).
#[must_use]
pub fn row(dir: &Path) -> Value {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.as_secs())
        .saturating_sub(WINDOW_S);
    let (lines, whole) = crate::spent::lines_since(dir, since, MOST_BYTES);
    row_of(&lines, whole)
}

#[cfg(test)]
mod tests {
    use super::{
        MEASURED, REFS, UNITS, count, lookup, new_data, process_counts, process_new, row_of,
    };
    use serde_json::{Value, json};

    fn texts(lines: &[Value]) -> Vec<String> {
        lines.iter().map(Value::to_string).collect()
    }

    /// GIVEN lines that carry tier counts and network calls by tier
    /// WHEN the row sums them
    /// THEN each tier has its hits, misses and share, and the origin its direct calls apart.
    #[test]
    fn the_row_sums_each_tier_of_the_lines() {
        let lines = vec![
            json!({"cache": {"refs": [9, 1], "units": [30, 0]},
                   "network_by_tier": [["origin", 120, 4], ["direct", 900, 2]]}),
            json!({"cache": {"refs": [10, 0], "objects": [5, 5]},
                   "network_by_tier": [["origin-down", 3000, 1], ["origin", 50, 5]]}),
            json!({"command": "status"}),
            json!({"cache": {"refs": "many"}}),
        ];
        let row = row_of(&texts(&lines), true);
        assert_eq!(row["name"], "caches");
        assert_eq!(row["lines"], 4);
        assert_eq!(row["unread"], 1);
        assert_eq!(
            row["tiers"]["refs"],
            json!({"hits": 19, "misses": 1, "share": 0.95})
        );
        assert_eq!(
            row["tiers"]["objects"],
            json!({"hits": 5, "misses": 5, "share": 0.5})
        );
        assert_eq!(
            row["tiers"]["units"],
            json!({"hits": 30, "misses": 0, "share": 1.0})
        );
        assert_eq!(
            row["tiers"]["origin"],
            json!({"hits": 9, "misses": 1, "share": 0.9, "direct": 2})
        );
        // Three tiers are under 99 %, but none has 100 lookups, so none is judged.
        assert_eq!(row["state"], "green", "{row}");
    }

    /// GIVEN a tier under 99 % over at least 100 lookups, and one under 99 % over fewer
    /// WHEN the row judges them
    /// THEN it is advisory and names only the measured tier; no line at all is green, with a note.
    #[test]
    fn a_measured_tier_under_its_target_is_advisory() {
        let lines = vec![json!({"cache": {"refs": [MEASURED - 2, 2], "objects": [1, 1]}})];
        let row = row_of(&texts(&lines), true);
        assert_eq!(row["state"], "advisory", "{row}");
        assert_eq!(row["below"], json!(["refs"]));
        let met = vec![json!({"cache": {"refs": [MEASURED * 99, MEASURED]}})];
        assert_eq!(row_of(&texts(&met), true)["state"], "green");
        let none = row_of(&[], true);
        assert_eq!(none["state"], "green");
        assert_eq!(none["tiers"], json!({}));
        assert!(
            none["note"]
                .as_str()
                .is_some_and(|note| note.contains("no bay command"))
        );
    }

    /// GIVEN lookups counted in this process
    /// WHEN its counts are read
    /// THEN each tier carries at least its own hits and misses (other tests count too).
    #[test]
    fn a_process_counts_each_lookup_under_its_tier() {
        let read = |tier: &str, at: usize| process_counts()[tier][at].as_u64().unwrap_or(0);
        let (hits, misses) = (read(REFS, 0), read(REFS, 1));
        lookup(REFS, true);
        lookup(REFS, false);
        count(UNITS, 0, 0);
        assert!(read(REFS, 0) > hits);
        assert!(read(REFS, 1) > misses);
        let new = process_new()[REFS].as_u64().unwrap_or(0);
        new_data(REFS);
        assert!(process_new()[REFS].as_u64().unwrap_or(0) > new);
    }

    /// GIVEN lines whose refs tier found new data far more often than it missed
    /// WHEN the row judges the tier
    /// THEN it shows the new data apart, judges the share on hits and misses only, and is green.
    #[test]
    fn new_data_is_counted_apart_and_never_judged_as_a_miss() {
        let lines = vec![
            json!({"cache": {"refs": [MEASURED * 99, MEASURED]},
                   "cache_new": {"refs": MEASURED * 40}}),
            json!({"cache_new": {"objects": 3}}),
        ];
        let row = row_of(&texts(&lines), true);
        assert_eq!(row["state"], "green", "{row}");
        assert_eq!(
            row["tiers"]["refs"],
            json!({"hits": MEASURED * 99, "misses": MEASURED, "share": 0.99, "new": MEASURED * 40})
        );
        assert_eq!(
            row["tiers"]["objects"],
            json!({"hits": 0, "misses": 0, "share": null, "new": 3})
        );
    }
}
