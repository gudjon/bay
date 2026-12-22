//! S5 (BACKLOG 447): a check with `reuse = "units"` does not run again the groups of units that
//! passed on the base. Its adapter gives each group of units a key (`unit_keys`): a group is
//! every unit whose id starts with its prefix. bay keeps the keys in the signed record, offers the
//! next run each group whose every unit passed there, with its key (the request's `reusable`),
//! and copies from that record the units of each group the run reports in `reused`. A claim of
//! reuse that bay did not offer with that key makes the run `unknown`: no key, no reuse.

use std::collections::BTreeMap;

use serde_json::json;

use super::Candidate;
use crate::evidence::{CheckId, EvidenceRecord, KIND_CHECK, REUSED, UNIT_KEYS, Unit, Verdict};
use crate::policy::{CheckEntry, Policy, Reuse};

/// The most groups one result may key.
pub const MAX_GROUPS: usize = 4096;

/// What a run of a check with `reuse = "units"` may reuse: the record it is offered from, and
/// each group whose every unit passed there, by prefix.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub record: String,
    pub groups: BTreeMap<String, Group>,
}

/// One offered group: the key its adapter gave it, and the ids of its units in the record.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub key: String,
    pub units: Vec<String>,
}

impl Offer {
    /// The request's `reusable`: the record's id and the key of each offered group.
    #[must_use]
    pub fn request(&self) -> serde_json::Value {
        let keys: serde_json::Map<String, serde_json::Value> = self
            .groups
            .iter()
            .map(|(prefix, group)| (prefix.clone(), json!(group.key)))
            .collect();
        json!({"record": self.record, "keys": keys})
    }
}

/// The offer to a run of `entry` on `candidate`, from the newest of `records` that is a
/// `check` record of it with an answer, made under this manifest with the same fixtures, and
/// keys its groups: each group whose every unit passed there, less each group that holds a unit
/// of the run's `rerun` (G540, G815: a failed unit always runs). `None` for a check without
/// `reuse`, for a retry and a base run asked its failed units alone (0.6.6, G1239: each runs only
/// what failed), and when no group is offered.
#[must_use]
pub fn offer(
    entry: &CheckEntry,
    policy: &Policy,
    candidate: &Candidate,
    records: &[EvidenceRecord],
) -> Option<Offer> {
    if entry.reuse != Some(Reuse::Units) || candidate.retry > 0 || candidate.only {
        return None;
    }
    let id = CheckId::new(&entry.id, &entry.environment);
    let (record, keys) = records
        .iter()
        .filter(|record| {
            record.kind == KIND_CHECK
                && record.check == id
                && record.manifest_digest == policy.manifest_digest
                && record.fixtures().as_deref() == Some(entry.fixtures.as_slice())
                && matches!(record.verdict, Verdict::Pass | Verdict::ProductFailure)
        })
        .filter_map(|record| {
            let keys = record.unit_keys()?;
            invalid(&keys).is_none().then_some((record, keys))
        })
        .max_by(|(one, _), (other, _)| one.at.cmp(&other.at))?;
    let groups = offered(keys, &record.unit_verdicts(), candidate.rerun);
    (!groups.is_empty()).then(|| Offer {
        record: record.id.clone(),
        groups,
    })
}

/// The groups of `keys` a run may reuse from a record whose units are `all`: each group that
/// holds a unit there and whose every unit passed, less each group that holds a unit of `rerun`.
fn offered(
    keys: BTreeMap<String, String>,
    all: &[(String, Verdict)],
    rerun: &[String],
) -> BTreeMap<String, Group> {
    let mut groups = BTreeMap::new();
    for (prefix, key) in keys {
        if rerun.iter().any(|unit| unit.starts_with(prefix.as_str())) {
            continue;
        }
        let held: Vec<&(String, Verdict)> = all
            .iter()
            .filter(|(unit, _)| unit.starts_with(prefix.as_str()))
            .collect();
        if held.is_empty() || held.iter().any(|(_, verdict)| *verdict != Verdict::Pass) {
            continue;
        }
        let units = held.into_iter().map(|(unit, _)| unit.clone()).collect();
        groups.insert(prefix, Group { key, units });
    }
    groups
}

/// Why `keys` cannot key groups of units: more than [`MAX_GROUPS`], a key that is not 64
/// lower-case hex, or a prefix that holds another (sorted, a prefix of another sorts just before
/// one that starts with it). `None` when they can.
#[must_use]
pub fn invalid(keys: &BTreeMap<String, String>) -> Option<String> {
    if keys.len() > MAX_GROUPS {
        return Some(format!(
            "unit_keys names {} groups; at most {MAX_GROUPS}",
            keys.len()
        ));
    }
    if let Some((prefix, _)) = keys.iter().find(|(_, key)| !hex64(key)) {
        return Some(format!(
            "unit_keys gives group {prefix:?} a key that is not 64 lower-case hex"
        ));
    }
    let prefixes: Vec<&String> = keys.keys().collect();
    prefixes
        .windows(2)
        .find(|pair| pair[1].starts_with(pair[0].as_str()))
        .map(|pair| {
            format!(
                "unit_keys group {:?} holds group {:?}; no group may hold another",
                pair[0], pair[1]
            )
        })
}

fn hex64(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What a result's reuse adds to its run: the units of each reused group, copied from the
/// offered record with the verdict `pass` and no time (the run spent none on them), and the
/// record's fields [`UNIT_KEYS`] and [`REUSED`].
#[derive(Debug, Default)]
pub struct Reused {
    pub units: Vec<Unit>,
    pub fields: serde_json::Map<String, serde_json::Value>,
}

/// The result's `unit_keys` and `reused` judged against `offer`, beside the units the run
/// reported (`ran`). `Err(why)` makes the run `unknown`: a check without `reuse` whose result
/// reuses a group; keys that cannot key groups ([`invalid`]); a reused group that bay did not
/// offer with the key the result gives it, or that the result names twice; a unit the run
/// reported in a group it reused. A check without `reuse` keeps no keys.
///
/// # Errors
///
/// Why the result's reuse makes the run `unknown`, as above.
pub fn judged(
    entry: &CheckEntry,
    offer: Option<&Offer>,
    (keys, reused): (Option<&BTreeMap<String, String>>, &[String]),
    ran: &[Unit],
) -> Result<Reused, String> {
    if entry.reuse.is_none() {
        if let Some(prefix) = reused.first() {
            return Err(format!(
                "the result reuses group {prefix:?}, and the check has no reuse"
            ));
        }
        return Ok(Reused::default());
    }
    let mut fields = serde_json::Map::new();
    if let Some(keys) = keys {
        if let Some(why) = invalid(keys) {
            return Err(why);
        }
        fields.insert(UNIT_KEYS.to_owned(), json!(keys));
    }
    let mut units = Vec::new();
    for (at, prefix) in reused.iter().enumerate() {
        if reused[..at].contains(prefix) {
            return Err(format!("the result reuses group {prefix:?} twice"));
        }
        let given = keys.and_then(|keys| keys.get(prefix));
        let Some(group) = offer
            .and_then(|offer| offer.groups.get(prefix))
            .filter(|group| Some(&group.key) == given)
        else {
            return Err(format!(
                "the result reuses group {prefix:?}, which bay did not offer with that key"
            ));
        };
        if let Some(unit) = ran.iter().find(|unit| unit.id.starts_with(prefix.as_str())) {
            return Err(format!(
                "the result reuses group {prefix:?} and reports its unit {} as run",
                unit.id
            ));
        }
        units.extend(group.units.iter().map(|id| Unit {
            id: id.clone(),
            verdict: Verdict::Pass,
            seconds: None,
            reason: None,
            unknown: serde_json::Map::new(),
        }));
    }
    if let Some(offer) = offer.filter(|_| !reused.is_empty()) {
        fields.insert(
            REUSED.to_owned(),
            json!({"record": offer.record, "groups": reused.len(), "units": units.len()}),
        );
    }
    Ok(Reused { units, fields })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Group, Offer, invalid, judged, offered};
    use crate::evidence::{REUSED, UNIT_KEYS, Unit, Verdict};
    use crate::policy::CheckEntry;

    fn key(c: char) -> String {
        c.to_string().repeat(64)
    }

    fn entry(reuse: bool) -> CheckEntry {
        let extra = if reuse { "reuse = \"units\"\n" } else { "" };
        toml::from_str(&format!(
            "id = \"tests\"\nenvironment = \"local\"\ncommand = \"c\"\nadapter = [\"c\"]\nexpected_minimum = 1\n{extra}"
        ))
        .unwrap()
    }

    fn unit(id: &str) -> Unit {
        Unit {
            id: id.to_owned(),
            verdict: Verdict::Pass,
            seconds: Some(1.0),
            reason: None,
            unknown: serde_json::Map::new(),
        }
    }

    /// Keys key groups only when each is 64 lower-case hex, no prefix holds another, and there
    /// are at most 4,096.
    #[test]
    fn keys_must_be_hex_and_groups_must_not_nest() {
        let mut keys = BTreeMap::from([("a::".to_owned(), key('a')), ("b::".to_owned(), key('b'))]);
        assert_eq!(invalid(&keys), None);
        keys.insert("a::x::".to_owned(), key('c'));
        assert!(invalid(&keys).unwrap().contains("holds group"));
        keys.remove("a::x::");
        keys.insert("c::".to_owned(), key('A'));
        assert!(invalid(&keys).unwrap().contains("64 lower-case hex"));
        keys.insert("c::".to_owned(), "ab".to_owned());
        assert!(invalid(&keys).unwrap().contains("64 lower-case hex"));
        let many: BTreeMap<String, String> = (0..=super::MAX_GROUPS)
            .map(|n| (format!("g{n:05}/"), key('d')))
            .collect();
        assert!(invalid(&many).unwrap().contains("at most"));
    }

    /// A group is offered only when it holds a unit, every unit of it passed, and no unit of it
    /// is to run again (`rerun`).
    #[test]
    fn a_group_is_offered_only_when_every_unit_passed_and_none_runs_again() {
        let keys = BTreeMap::from([
            ("a::".to_owned(), key('a')),
            ("b::".to_owned(), key('b')),
            ("c::".to_owned(), key('c')),
            ("d::".to_owned(), key('d')),
        ]);
        let all = vec![
            ("a::one".to_owned(), Verdict::Pass),
            ("a::two".to_owned(), Verdict::Pass),
            ("b::one".to_owned(), Verdict::Pass),
            ("b::two".to_owned(), Verdict::ProductFailure),
            ("c::one".to_owned(), Verdict::Pass),
        ];
        let groups = offered(keys.clone(), &all, &[]);
        let prefixes: Vec<&str> = groups.keys().map(String::as_str).collect();
        assert_eq!(prefixes, ["a::", "c::"]);
        assert_eq!(groups["a::"].units, ["a::one", "a::two"]);
        assert_eq!(groups["a::"].key, key('a'));
        // A unit of c:: is to run again: c:: is not offered.
        let groups = offered(keys, &all, &["c::one".to_owned()]);
        let prefixes: Vec<&str> = groups.keys().map(String::as_str).collect();
        assert_eq!(prefixes, ["a::"]);
    }

    /// A reused group is copied from the offer only when it was offered with the key the result
    /// gives it; anything else is unknown, and a check without reuse may reuse nothing.
    #[test]
    fn only_an_offered_group_with_its_key_is_reused() {
        let offer = Offer {
            record: "p/c-1".to_owned(),
            groups: BTreeMap::from([(
                "a::".to_owned(),
                Group {
                    key: key('a'),
                    units: vec!["a::one".to_owned(), "a::two".to_owned()],
                },
            )]),
        };
        let keys = BTreeMap::from([("a::".to_owned(), key('a')), ("b::".to_owned(), key('b'))]);
        let reused = vec!["a::".to_owned()];
        let ran = vec![unit("b::three")];
        let kept = judged(&entry(true), Some(&offer), (Some(&keys), &reused), &ran).unwrap();
        let ids: Vec<&str> = kept.units.iter().map(|unit| unit.id.as_str()).collect();
        assert_eq!(ids, ["a::one", "a::two"]);
        assert!(
            kept.units
                .iter()
                .all(|unit| unit.verdict == Verdict::Pass && unit.seconds.is_none())
        );
        assert_eq!(kept.fields[REUSED]["units"], 2);
        assert_eq!(kept.fields[UNIT_KEYS]["b::"], key('b'));
        // Another key for the group: not what bay offered.
        let other = BTreeMap::from([("a::".to_owned(), key('e'))]);
        let why = judged(&entry(true), Some(&offer), (Some(&other), &reused), &[]).unwrap_err();
        assert!(why.contains("did not offer"), "{why}");
        // No offer at all.
        assert!(judged(&entry(true), None, (Some(&keys), &reused), &[]).is_err());
        // A unit of the reused group reported as run.
        let why = judged(
            &entry(true),
            Some(&offer),
            (Some(&keys), &reused),
            &[unit("a::one")],
        )
        .unwrap_err();
        assert!(why.contains("reports its unit a::one"), "{why}");
        // Named twice.
        let twice = vec!["a::".to_owned(), "a::".to_owned()];
        assert!(judged(&entry(true), Some(&offer), (Some(&keys), &twice), &[]).is_err());
        // No reuse in the policy: a claim is unknown, and keys alone are not kept.
        assert!(judged(&entry(false), Some(&offer), (Some(&keys), &reused), &[]).is_err());
        let plain = judged(&entry(false), None, (Some(&keys), &[]), &ran).unwrap();
        assert!(plain.fields.is_empty() && plain.units.is_empty());
    }
}
