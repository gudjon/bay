//! Evidence records and their notes.
//!
//! Each producer writes only `refs/notes/bay/evidence/<producer>`. A note sits on the result
//! **tree** and holds a JSON list of records. A reader takes the union over every producer
//! ref and combines records per check id and environment; never latest-wins.

use serde::{Deserialize, Serialize};

use crate::change::RECORD_IDENTITY;
use crate::git::{Git, GitError};
use crate::registry::{KeyClass, Registry};

pub const EVIDENCE_PREFIX: &str = crate::names::EVIDENCE;
pub const EVIDENCE_SCHEMA: &str = "bay.evidence/1";
/// The kind of a check record: the only kind a check's verdict is combined from. A runtime
/// record (`running`, `effective`; [`crate::runtime`]) or a review never stands for a check.
pub const KIND_CHECK: &str = "check";
/// G1239: the kind of a check's run on a base that was asked the candidate's failed units alone
/// (the request's `only`). It answers a later candidate's failure on that base
/// ([`crate::policy::Policy::answers_base`]) and nothing else: a run of a few units never
/// combines into the check's verdict on that tree, so a tree that lands again is checked whole.
pub const KIND_BASE: &str = "base";
/// The kind of an outside review record. It verifies only against the reviewer class file, and
/// it never combines into a verdict.
pub const KIND_REVIEW: &str = "review";
/// The kind of a person's yes or no on one exact candidate tree (G245): the only kind an
/// approval check combines from. It verifies only against the approver class file, so no
/// producer, reviewer or agent key ever signs one that counts.
pub const KIND_APPROVAL: &str = "approval";
/// N-9: the kind of a person's signed waiver of one waivable check on one exact candidate
/// commit, with a reason. It is never a pass: it never combines into a verdict
/// ([`combines`]), and a landing it lets through names it under `coverage_gaps` with the
/// check's real verdict ([`crate::policy::Policy::waiver`]). Like an approval it verifies only
/// against the approver class file, and without a registry it never counts.
pub const KIND_WAIVER: &str = "waiver";

/// The key class a record of `kind` must be signed by (Q12, G245, N-9): the reviewer class for
/// a `review` record, the approver class for an `approval` or a `waiver`, the producer class for
/// every other kind. A reviewer or approver key therefore never signs a record that counts
/// toward a run check, and a producer key's `review`, `approval` or `waiver` is unverifiable.
#[must_use]
pub fn signer_class(kind: &str) -> KeyClass {
    match kind {
        KIND_REVIEW => KeyClass::Reviewer,
        KIND_APPROVAL | KIND_WAIVER => KeyClass::Approver,
        _ => KeyClass::Producer,
    }
}

/// Whether a record of `kind` is a person's word that only a registered approver key can
/// prove (G245, N-9): an `approval` or a `waiver`. It must verify to count under every signing
/// mode, and without a registry it never counts.
#[must_use]
pub fn approver_kind(kind: &str) -> bool {
    kind == KIND_APPROVAL || kind == KIND_WAIVER
}

/// Whether a record of `kind` may combine into a check's verdict: a `check` record for a check
/// bay runs, an `approval` for an approval check. Which of the two answers which check is the
/// policy's to say ([`crate::policy::Policy::listed`]).
#[must_use]
pub fn combines(kind: &str) -> bool {
    kind == KIND_CHECK || kind == KIND_APPROVAL
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    ProductFailure,
    InfraFailure,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subject {
    pub tree: String,
    pub commit: String,
    pub base_tree: String,
    /// Fields this version does not know, kept as read: they are signed, so a record a later
    /// version wrote still verifies here.
    #[serde(flatten)]
    pub unknown: serde_json::Map<String, serde_json::Value>,
}

/// A (check id, environment) pair. Two are the same check when id and environment match;
/// fields a later version added do not make it another check.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckId {
    pub id: String,
    pub environment: String,
    /// Fields this version does not know, kept as read: they are signed, so a record a later
    /// version wrote still verifies here.
    #[serde(flatten)]
    pub unknown: serde_json::Map<String, serde_json::Value>,
}

impl CheckId {
    #[must_use]
    pub fn new(id: &str, environment: &str) -> Self {
        Self {
            id: id.to_owned(),
            environment: environment.to_owned(),
            unknown: serde_json::Map::new(),
        }
    }
}

impl PartialEq for CheckId {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.environment == other.environment
    }
}

impl Eq for CheckId {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Producer {
    pub name: String,
    pub version: String,
    /// Fields this version does not know, kept as read: they are signed, so a record a later
    /// version wrote still verifies here.
    #[serde(flatten)]
    pub unknown: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unit {
    pub id: String,
    pub verdict: Verdict,
    /// The unit's own time as the adapter reported it. Absent when the
    /// adapter sent none, and on records written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    /// Why the unit did not pass, as the adapter chose to show it (G240, at most
    /// [`REASON_MAX_BYTES`]). Absent on a pass and on records written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Fields this version does not know, kept as read: they are signed, so a record a later
    /// version wrote still verifies here.
    #[serde(flatten)]
    pub unknown: serde_json::Map<String, serde_json::Value>,
}

/// N-3: the record field of a check with `baseline = "base"` that names what its run was
/// judged against: `{"commit": <base>, "record": <the base record's id>, "failures": [<unit
/// id>, ...]}`, each unit that failed on the candidate and on the base. Kept in
/// [`EvidenceRecord::unknown`], so it is signed as written and a record without it reads as
/// before.
pub const BASELINE: &str = "baseline";

/// S5: the record field of a check with `reuse = "units"` that holds the key its
/// adapter gave each group of units it ran or reused: `{<prefix>: <64 lower-case hex>}`. A group
/// is every unit whose id starts with its prefix. Kept in [`EvidenceRecord::unknown`], so it is
/// signed as written and a record without it reads as before.
pub const UNIT_KEYS: &str = "unit_keys";

/// S5: the record field that names what a run of a check with `reuse = "units"` did not run:
/// `{"record": <the offered record's id>, "groups": <n>, "units": <n>}`, the groups it reused
/// and their units, copied from that record. Kept in [`EvidenceRecord::unknown`]; absent when
/// the run reused nothing.
pub const REUSED: &str = "reused";

/// G1294: the record field that holds the CPU seconds a check used on other machines, as its
/// result said. bay measures `cpu_s` on its own machine only, so a check that sends its work
/// elsewhere looked nearly free. Kept apart from `cpu_s`, which bay measured, in
/// [`EvidenceRecord::unknown`]; absent when the result named none.
pub const REMOTE_CPU: &str = "remote_cpu_s";

/// The longest unit `reason` an adapter may send, in bytes of UTF-8 (G240). A longer one makes
/// the run `infra_failure`; bay never cuts it.
pub const REASON_MAX_BYTES: usize = 2048;

/// The record field that holds the units that passed with nothing more to say, in a
/// smaller form than `units`: `{"ids": {<prefix>: [<rest>, ...]}, "seconds": <their sum>}`. Each
/// id is its prefix and then its rest ([`unit_id_parts`]); `seconds` is absent when none of them
/// had a time. Kept in [`EvidenceRecord::unknown`], so it is signed as written and a record
/// without it reads as before. A record of a big suite was nearly all passing units (a fleet
/// finding, 2026-11-29: one failing record held 13,334 units, 2.26 MB), and every store fetches it.
pub const PASSED: &str = "passed";

/// A record with more units than this keeps its plain passing units in [`PASSED`].
pub const COMPACT_ABOVE: usize = 256;

/// The slowest plain passing units that stay in `units` with their own times when a record is
/// made smaller: what a reader of the slow units needs.
pub const SLOWEST_KEPT: usize = 32;

/// A unit id as [`PASSED`] groups it: the prefix up to and including its last `::`, else up to
/// and including its last `/`, else empty; then the rest. The two parts make the id again.
#[must_use]
pub fn unit_id_parts(id: &str) -> (&str, &str) {
    let at = id
        .rfind("::")
        .map(|at| at + 2)
        .or_else(|| id.rfind('/').map(|at| at + 1))
        .unwrap_or(0);
    id.split_at(at)
}

/// The units of `record` that did not pass and say why, as `detail.checks[].reasons` and
/// `bay status` show them (G240).
#[must_use]
pub fn reasons(units: &[Unit]) -> Vec<serde_json::Value> {
    units
        .iter()
        .filter(|unit| unit.verdict != Verdict::Pass)
        .filter_map(|unit| {
            unit.reason.as_ref().map(|reason| {
                serde_json::json!({"unit": unit.id, "verdict": unit.verdict, "reason": reason})
            })
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvidenceRecord {
    pub schema: String,
    /// `<producer>/<id>`.
    pub id: String,
    pub kind: String,
    pub subject: Subject,
    /// What the check read besides the subject: `{"fixtures": [...]}`.
    /// Absent when it named none, and on records written before the field existed. Kept as
    /// read, whatever its shape: it is signed, and a shape this version cannot read makes
    /// only this record unreusable ([`EvidenceRecord::fixtures`]), never the note unreadable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<serde_json::Value>,
    /// The policy check this record answers.
    pub check: CheckId,
    pub policy_revision: u64,
    pub manifest_digest: String,
    /// How the policy at the accepted base reached trunk: `bay` or `outside_bay`.
    /// Absent only on records written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_provenance: Option<String>,
    pub producer: Producer,
    pub verdict: Verdict,
    pub at: String,
    /// Why the verdict is not `pass`, when it is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The units the check ran. On a record with more than [`COMPACT_ABOVE`] units,
    /// the plain passing ones past the slowest [`SLOWEST_KEPT`] are in [`PASSED`] instead; read
    /// [`EvidenceRecord::ran`], [`EvidenceRecord::unit_count`] and
    /// [`EvidenceRecord::unit_seconds`] for all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<Unit>,
    /// `declared_empty` when the check passed on an empty selection under an explicit
    /// `expected_minimum = 0`: a coverage gap (G30), never tested code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    /// The sandbox the check ran in: `sandbox-exec`, `bwrap`, or `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    /// Worker wall time of this check in seconds, measured by bay around the adapter run.
    /// Absent on records written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    /// S5: the CPU seconds, user and system, of the adapter's processes in this check, measured
    /// by bay around the adapter run ([`crate::run::child_cpu`]). Absent off Linux, on a record
    /// whose check did not run, and on records written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_s: Option<f64>,
    /// The producer key's SSH signature over the canonical JSON of the record without this
    /// field (`ssh-keygen -Y sign -n bay-producer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// Top-level fields this version does not know, kept as read: they are part of the signed
    /// payload, so a record a later version wrote still verifies here.
    #[serde(flatten)]
    pub unknown: serde_json::Map<String, serde_json::Value>,
}

impl EvidenceRecord {
    /// The `inputs` of a check that read `fixtures`: none when it read none.
    #[must_use]
    pub fn inputs_for(fixtures: &[String]) -> Option<serde_json::Value> {
        (!fixtures.is_empty()).then(|| serde_json::json!({ "fixtures": fixtures }))
    }

    /// The fixtures the record says its check read: empty on a record without `inputs`.
    /// `None` when bay cannot identify them: `inputs` is not an object, holds a key other than
    /// `fixtures` (an input this version cannot compare), or `fixtures` is not a list of
    /// strings. Such a record is never reused (G7): an unknown input never matches.
    #[must_use]
    pub fn fixtures(&self) -> Option<Vec<String>> {
        let Some(inputs) = &self.inputs else {
            return Some(Vec::new());
        };
        let inputs = inputs.as_object()?;
        if inputs.keys().any(|key| key != "fixtures") {
            return None;
        }
        let Some(fixtures) = inputs.get("fixtures") else {
            return Some(Vec::new());
        };
        fixtures
            .as_array()?
            .iter()
            .map(|fixture| fixture.as_str().map(str::to_owned))
            .collect()
    }

    /// The artifact digests the record names (`artifacts`), each a string
    /// `sha256:<64 hex>` or an object whose `digest` is one. `artifacts` stays
    /// in `unknown` as written, so it signs over the bytes its producer wrote. `None` when the
    /// field is absent or empty, or when any entry is not a digest: a list bay cannot read whole
    /// names nothing.
    #[must_use]
    pub fn artifact_digests(&self) -> Option<Vec<&str>> {
        let digests: Vec<&str> = self
            .unknown
            .get("artifacts")?
            .as_array()?
            .iter()
            .map(|entry| {
                entry
                    .as_str()
                    .or_else(|| entry.get("digest").and_then(serde_json::Value::as_str))
                    .filter(|digest| is_sha256_digest(digest))
            })
            .collect::<Option<_>>()?;
        (!digests.is_empty()).then_some(digests)
    }

    /// N-3: the units of the record that failed on its base too ([`BASELINE`]): pre-existing,
    /// so no failure of this candidate. Empty on a record judged whole-green.
    #[must_use]
    pub fn baseline_failures(&self) -> Vec<String> {
        self.unknown
            .get(BASELINE)
            .and_then(|baseline| baseline.get("failures"))
            .and_then(serde_json::Value::as_array)
            .map(|failures| {
                failures
                    .iter()
                    .filter_map(|unit| unit.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// G677: the record's verdict as an answer on main. A run judged against its base passes
    /// when each failure was already there ([`EvidenceRecord::baseline_failures`]), so a change
    /// can merge on a red main. On main those failures still stand, so as an answer there the
    /// record is a failure. G1045: every reader that judges main by a record reads this, never
    /// [`EvidenceRecord::verdict`] alone.
    #[must_use]
    pub fn verdict_on_main(&self) -> Verdict {
        if self.baseline_failures().is_empty() {
            self.verdict
        } else {
            Verdict::ProductFailure
        }
    }

    /// Moves the plain passing units (a pass with no reason and no field this
    /// version does not know) into [`PASSED`], all but the slowest [`SLOWEST_KEPT`], when the
    /// record has more than [`COMPACT_ABOVE`] units. Every other unit stays in `units` as it was.
    /// Call it before the record is signed; a record that already holds [`PASSED`] is left as is.
    pub fn keep_passing_small(&mut self) {
        if self.units.len() <= COMPACT_ABOVE || self.unknown.contains_key(PASSED) {
            return;
        }
        let plain = |unit: &Unit| {
            unit.verdict == Verdict::Pass && unit.reason.is_none() && unit.unknown.is_empty()
        };
        let mut slowest: Vec<(usize, f64)> = self
            .units
            .iter()
            .enumerate()
            .filter(|(_, unit)| plain(unit))
            .map(|(at, unit)| (at, unit.seconds.unwrap_or(0.0)))
            .collect();
        if slowest.len() <= SLOWEST_KEPT {
            return;
        }
        slowest.sort_by(|one, other| other.1.total_cmp(&one.1).then(one.0.cmp(&other.0)));
        let kept: std::collections::BTreeSet<usize> = slowest
            .iter()
            .take(SLOWEST_KEPT)
            .map(|(at, _)| *at)
            .collect();
        let mut ids: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        let mut seconds: Option<f64> = None;
        let mut units = Vec::with_capacity(self.units.len() - slowest.len() + SLOWEST_KEPT);
        for (at, unit) in std::mem::take(&mut self.units).into_iter().enumerate() {
            if !plain(&unit) || kept.contains(&at) {
                units.push(unit);
                continue;
            }
            if let Some(time) = unit.seconds {
                seconds = Some(seconds.unwrap_or(0.0) + time);
            }
            let (prefix, rest) = unit_id_parts(&unit.id);
            ids.entry(prefix.to_owned())
                .or_default()
                .push(rest.to_owned());
        }
        self.units = units;
        let mut passed = serde_json::json!({ "ids": ids });
        if let Some(sum) = seconds {
            passed["seconds"] = serde_json::json!((sum * 1000.0).round() / 1000.0);
        }
        self.unknown.insert(PASSED.to_owned(), passed);
    }

    /// The groups of [`PASSED`]: each prefix and its rests. Empty on a record without it, and
    /// when the field is not in the shape this version reads.
    fn passed_groups(&self) -> impl Iterator<Item = (&str, &Vec<serde_json::Value>)> {
        self.unknown
            .get(PASSED)
            .and_then(|passed| passed.get("ids"))
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(prefix, rests)| rests.as_array().map(|rests| (prefix.as_str(), rests)))
    }

    /// Every unit of the record with its verdict: those in `units`, then the passing units
    /// kept in [`PASSED`], each id made again from its prefix and its rest. S5
    /// reads the groups a record offers from it (`crate::check`).
    #[must_use]
    pub fn unit_verdicts(&self) -> Vec<(String, Verdict)> {
        let mut all: Vec<(String, Verdict)> = self
            .units
            .iter()
            .map(|unit| (unit.id.clone(), unit.verdict))
            .collect();
        for (prefix, rests) in self.passed_groups() {
            all.extend(
                rests
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|rest| (format!("{prefix}{rest}"), Verdict::Pass)),
            );
        }
        all
    }

    /// S5: how many of the record's units its run reused, not ran ([`REUSED`]); 0 when it
    /// reused none.
    #[must_use]
    pub fn units_reused(&self) -> u64 {
        self.unknown
            .get(REUSED)
            .and_then(|reused| reused.get("units"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    }

    /// S5: the key of each group of units the record holds ([`UNIT_KEYS`]). `None` on a record
    /// without it, and on one whose field is not an object of strings.
    #[must_use]
    pub fn unit_keys(&self) -> Option<std::collections::BTreeMap<String, String>> {
        serde_json::from_value(self.unknown.get(UNIT_KEYS)?.clone()).ok()
    }

    /// Whether unit `id` ran in this record: in `units`, whatever its verdict, or among the
    /// passing units kept in [`PASSED`].
    #[must_use]
    pub fn ran(&self, id: &str) -> bool {
        self.units.iter().any(|unit| unit.id == id) || self.kept_passing(id)
    }

    /// G1202: whether unit `id` passed in this record: in `units` with a pass, or among the
    /// passing units kept in [`PASSED`].
    ///
    /// G1279 (seen 2026-12-22: a type error, or a lint's finding, is a unit only while
    /// it fails, so no run ever listed it with a pass; a red of one read back past 249 merges, and
    /// each run a bisect made was no pass either): or the run was asked the unit, found it gone
    /// ([`crate::check::GONE`]) and passed. A run that failed says nothing of a unit it names
    /// gone: the failure may be that unit under an older name.
    #[must_use]
    pub fn passed_unit(&self, id: &str) -> bool {
        self.units
            .iter()
            .any(|unit| unit.id == id && unit.verdict == Verdict::Pass)
            || self.kept_passing(id)
            || (self.verdict == Verdict::Pass && self.names_gone(id))
    }

    /// Whether the record's run was asked unit `id` and named it gone.
    fn names_gone(&self, id: &str) -> bool {
        self.unknown
            .get(crate::check::GONE)
            .and_then(serde_json::Value::as_array)
            .is_some_and(|gone| gone.iter().any(|named| named.as_str() == Some(id)))
    }

    /// Whether unit `id` is among the passing units kept in [`PASSED`].
    fn kept_passing(&self, id: &str) -> bool {
        self.passed_groups().any(|(prefix, rests)| {
            id.strip_prefix(prefix)
                .is_some_and(|rest| rests.iter().any(|named| named.as_str() == Some(rest)))
        })
    }

    /// How many units the record holds: `units` and the passing units kept in [`PASSED`].
    #[must_use]
    pub fn unit_count(&self) -> usize {
        self.units.len()
            + self
                .passed_groups()
                .map(|(_, rests)| rests.len())
                .sum::<usize>()
    }

    /// The units' own times, summed: those in `units` and the sum [`PASSED`] keeps.
    #[must_use]
    pub fn unit_seconds(&self) -> f64 {
        let kept = self
            .unknown
            .get(PASSED)
            .and_then(|passed| passed.get("seconds"))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        self.units
            .iter()
            .filter_map(|unit| unit.seconds)
            .sum::<f64>()
            + kept
    }

    /// The bytes a producer signs: the canonical JSON of the record without its signature.
    ///
    /// # Errors
    ///
    /// The record does not serialize.
    pub fn signing_payload(&self) -> Result<Vec<u8>, String> {
        let mut value = serde_json::to_value(self).map_err(|error| error.to_string())?;
        if let Some(map) = value.as_object_mut() {
            map.remove("signature");
        }
        Ok(crate::canonical::canonical(&value)?.into_bytes())
    }

    /// Signs the record with `key`, under the namespace of the class its kind needs
    /// ([`signer_class`]): `bay-reviewer` for a `review`, `bay-approver` for an `approval`,
    /// `bay-producer` otherwise.
    ///
    /// # Errors
    ///
    /// The key cannot sign.
    pub fn sign(&mut self, key: &std::path::Path) -> Result<(), String> {
        self.signature = None;
        let payload = self.signing_payload()?;
        self.signature = Some(crate::signing::sign_data(
            key,
            signer_class(&self.kind).namespace(),
            &payload,
        )?);
        Ok(())
    }

    /// Whether the record is signed by a key in `class_file` under its producer's name, in the
    /// namespace of the class its kind needs. The caller names the file of that class
    /// ([`EvidenceRecord::verifies_in`]).
    #[must_use]
    pub fn verifies(&self, class_file: &std::path::Path) -> bool {
        let (Some(signature), Ok(payload)) = (&self.signature, self.signing_payload()) else {
            return false;
        };
        crate::signing::verify_data(
            class_file,
            &self.producer.name,
            signer_class(&self.kind).namespace(),
            &payload,
            signature,
        )
    }

    /// Whether the record verifies under `registry` against the one class file its kind names
    /// (Q12): a `review` against the reviewer file, every other kind against the producer file.
    /// It is judged at its signing time, `at`: a key rotated out since still verifies it, and a
    /// revoked one never does.
    ///
    /// # Errors
    ///
    /// The class file cannot be written.
    pub fn verifies_in(&self, git: &Git, registry: &Registry) -> Result<bool, String> {
        let file = registry.class_file_at(git, signer_class(&self.kind), &self.at)?;
        // G731: a verdict depends only on the record's bytes, its signature and the keys the
        // class file names, so a yes is kept and read back by every later process. A no is
        // never kept: ssh-keygen may have failed for a reason of the moment.
        let kept = git.answer_store().and_then(|common| {
            let (Some(signature), Ok(payload)) = (&self.signature, self.signing_payload()) else {
                return None;
            };
            let keys = std::fs::read(&file).ok()?;
            let mut input = payload;
            input.push(0);
            input.extend_from_slice(signature.as_bytes());
            input.push(0);
            input.extend_from_slice(&keys);
            let namespace = signer_class(&self.kind).namespace();
            let key = crate::facts::key(
                "ssh-keygen",
                "verify",
                &[&self.producer.name, namespace],
                Some(&input),
            );
            Some((common, key))
        });
        if let Some((common, key)) = &kept
            && crate::facts::get(common, key).as_deref() == Some(b"1")
        {
            return Ok(true);
        }
        let verified = self.verifies(&file);
        if verified && let Some((common, key)) = &kept {
            crate::facts::put(common, key, b"1");
        }
        Ok(verified)
    }
}

/// Whether `text` is `sha256:` and 64 lowercase hex digits.
fn is_sha256_digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

#[must_use]
pub fn notes_ref(producer: &str) -> String {
    format!("{EVIDENCE_PREFIX}{producer}")
}

/// The records `producer` holds on `tree`.
///
/// # Errors
///
/// A git fault, or a note that is not a list of records.
pub fn producer_records(
    git: &Git,
    producer: &str,
    tree: &str,
) -> Result<Vec<EvidenceRecord>, String> {
    records_in(git, &notes_ref(producer), tree)
}

/// [`producer_records`], on the notes ref `notes`.
fn records_in(git: &Git, notes: &str, tree: &str) -> Result<Vec<EvidenceRecord>, String> {
    match git.run(&["notes", &format!("--ref={notes}"), "show", tree]) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|error| format!("{notes} on {tree}: {error}"))
        }
        // G104b: a note whose blob the store lacks (and no fetch by id could bring) is
        // unreadable, never "no records".
        Err(error @ GitError::Failed { .. }) if failed_on_absent_note(&error) => {
            Err(format!("{notes} on {tree}: {}", error.message()))
        }
        Err(GitError::Failed { .. }) => Ok(Vec::new()),
        Err(error) => Err(error.message()),
    }
}

/// Whether a failed `notes show` found a note whose blob the store cannot read: Git says
/// `fatal: bad object <blob>`, where a tree with no note says `no note found`.
fn failed_on_absent_note(error: &GitError) -> bool {
    matches!(error, GitError::Failed { stderr, .. } if stderr.contains("fatal: bad object "))
}

/// The one writer of this process's evidence notes at a time ([`writing`]).
static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// #123: a runner writes evidence from more than one thread (an operation's checks, and each
/// post piece, `crate::executor`), and [`append`] reads the note, adds a record and writes the
/// note back. Two such writes at once keep only the later note, and a push read back against
/// the local ref (`crate::publish`) reads another thread's write as a collision. Each write of
/// the notes, and each push of them, holds this; none takes it twice.
///
/// G1290: other processes write one clone's notes too, as a deploy tool that records what its
/// place runs beside the runner does, so a lock file of the store is held with it. A store where
/// the file cannot be made has the guard of this process alone.
pub fn writing(git: &Git) -> Writing {
    let guard = WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = git.common_dir().ok().and_then(|common| {
        let dir = std::path::PathBuf::from(common).join("bay");
        std::fs::create_dir_all(&dir).ok()?;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("notes.lock"))
            .ok()?;
        file.lock().ok()?;
        Some(file)
    });
    Writing {
        _file: file,
        _guard: guard,
    }
}

/// The hold on a store's evidence notes, while it lives ([`writing`]).
pub struct Writing {
    _file: Option<std::fs::File>,
    _guard: std::sync::MutexGuard<'static, ()>,
}

/// G958: the id `record` takes in `producer`'s note on its subject tree: its own when no record
/// there holds it, else its own with `-again-<n>` for the first free `n`. A try of a candidate
/// that ended with no answer (`CHECK_UNAVAILABLE`) pushes nothing, but the records it kept stay
/// in this clone, and the next try runs again each check they do not answer: that run is a run
/// of its own, so no two runs share an id (G29) and both stay on the tree.
///
/// # Errors
///
/// A git fault or an unreadable note.
pub fn unused_id(git: &Git, producer: &str, record: &EvidenceRecord) -> Result<String, String> {
    let held = producer_records(git, producer, &record.subject.tree)?;
    Ok(free_id(&held, &record.id))
}

/// `id`, or the first `<id>-again-<n>` that no record of `held` has.
fn free_id(held: &[EvidenceRecord], id: &str) -> String {
    let taken = |id: &str| held.iter().any(|existing| existing.id == id);
    if !taken(id) {
        return id.to_owned();
    }
    let mut again = 1u32;
    loop {
        let next = format!("{id}-again-{again}");
        if !taken(&next) {
            return next;
        }
        again = again.saturating_add(1);
    }
}

/// Appends `record` to `producer`'s note on its subject tree, under [`writing`].
///
/// # Errors
///
/// A git fault, or an existing record with the same id and different content.
pub fn append(git: &Git, producer: &str, record: &EvidenceRecord) -> Result<(), String> {
    let _writing = writing(git);
    append_on(git, &notes_ref(producer), record)
}

/// [`append`] on the notes ref `notes`, for a caller that holds [`writing`].
fn append_on(git: &Git, notes: &str, record: &EvidenceRecord) -> Result<(), String> {
    let tree = &record.subject.tree;
    let mut records = records_in(git, notes, tree)?;
    if let Some(existing) = records.iter().find(|existing| existing.id == record.id) {
        if existing == record {
            return Ok(());
        }
        return Err(format!(
            "two different records under one evidence id {}",
            record.id
        ));
    }
    records.push(record.clone());
    // Compact, one line. Every store fetches every note, and pretty printing added
    // about a fifth to each. A record is signed over its canonical JSON, never over the note's
    // text, so a note an older bay wrote pretty reads the same.
    let mut text = serde_json::to_string(&records).map_err(|error| error.to_string())?;
    text.push('\n');
    let mut identity = RECORD_IDENTITY.to_vec();
    if record.kind == crate::runtime::KIND_RUNNING {
        identity.push(("GIT_AUTHOR_NAME", RUNNING_AUTHOR));
    }
    git.run_with(
        &[
            "notes",
            &format!("--ref={notes}"),
            "add",
            "-f",
            "-F",
            "-",
            tree,
        ],
        &identity,
        Some(text.as_bytes()),
    )
    .map(|_| ())
    .map_err(|error| error.message())
}

/// G1334 (seen 2026-12-27: a script's `git fetch +refs/notes/bay/evidence/*` in the clone a check ran
/// from put the remote's copy over a pass written two seconds before, and the change was blocked
/// `CHECK_UNKNOWN` with no why): appends each of `records`, one run's own, whose id `producer`'s
/// notes no longer hold. The run still knows what it saw, so another program's fetch loses nothing.
/// The answer is whether one was missing.
///
/// # Errors
///
/// As [`append`].
pub fn restore(git: &Git, producer: &str, records: &[EvidenceRecord]) -> Result<bool, String> {
    let mut missing = false;
    for record in records {
        let kept = producer_records(git, producer, &record.subject.tree)?;
        if kept.iter().all(|kept| kept.id != record.id) {
            append(git, producer, record)?;
            missing = true;
        }
    }
    Ok(missing)
}

/// What [`put_back`] found on the remote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PutBack {
    /// The notes here were wound back; they hold the remote's records again, and their own.
    Done,
    /// The notes here hold all the remote's do: whatever refused a push, it was no other writer.
    Holds,
    /// Another clone wrote the remote's tip.
    Another,
}

/// The local ref a put-back is built on, one per producer, deleted once done.
const MEND: &str = "refs/notes/bay-mend/";

/// G1416 (seen 2026-12-31: a script's `git fetch +refs/notes/bay/*` in a clone that merges put the
/// remote's older copy over two records this clone wrote seconds before and was pushing. The next
/// records grew from the older copy, and from then on every push of the clone was refused as a
/// collision with another runner): when `remote`'s tip of `producer`'s notes is a commit this
/// clone wrote itself, as its own reflog says, the notes go back to that tip with the records
/// written since on top. They are built beside the ref and take its place in one step, so a
/// process killed on the way loses none and no reader sees them without one.
///
/// A run that counted its records on the older copy may have named a new record as one it had
/// pushed: that record takes the next free id, signed again, and its retry names that id.
///
/// # Errors
///
/// A git fault, an unreadable note, or a signed record whose key is not here. The notes are then
/// as they were.
pub fn put_back(git: &Git, remote: &str, producer: &str) -> Result<PutBack, String> {
    let _writing = writing(git);
    let notes = notes_ref(producer);
    let run = |args: &[&str]| git.run(args).map_err(|error| error.message());
    let listed = run(&["ls-remote", remote, &notes])?;
    let here = git.ref_target(&notes).map_err(|error| error.message())?;
    let (Some(there), Some(here)) = (listed.split_whitespace().next(), here) else {
        return Ok(PutBack::Holds);
    };
    if !git.exists(there) {
        return Ok(PutBack::Another);
    }
    if git.is_ancestor(there, &here)? {
        return Ok(PutBack::Holds);
    }
    if !wrote(git, &notes, there) {
        return Ok(PutBack::Another);
    }
    // A note's path is its tree's id, with a `/` for each level the notes tree is fanned out.
    let changed = match git.run(&["merge-base", there, &here]) {
        Ok(since) => run(&[
            "diff-tree",
            "-r",
            "--name-only",
            "--no-renames",
            &since,
            &here,
        ])?,
        Err(_) => run(&["ls-tree", "-r", "--name-only", &here])?,
    };
    let mut trees: Vec<String> = changed.lines().map(|path| path.replace('/', "")).collect();
    trees.sort();
    trees.dedup();
    let mend = format!("{MEND}{producer}");
    run(&["update-ref", &mend, there])?;
    let built = trees
        .iter()
        .try_for_each(|tree| join(git, producer, (&notes, &mend), tree));
    // The reflog's words are those of `git notes`: this commit is one this clone wrote ([`wrote`]).
    let why = "notes: bay put back the records this clone wrote";
    let moved = built.and_then(|()| run(&["update-ref", "-m", why, &notes, &mend, &here]));
    let _ = git.run(&["update-ref", "-d", &mend]);
    moved.map(|_| PutBack::Done)
}

/// Appends to `into` each record that `producer`'s notes `from` hold on `tree` and `into` lacks.
fn join(git: &Git, producer: &str, (from, into): (&str, &str), tree: &str) -> Result<(), String> {
    let mut held = records_in(git, into, tree)?;
    let mut renamed = std::collections::BTreeMap::new();
    for mut record in records_in(git, from, tree)? {
        if held.contains(&record) {
            continue;
        }
        let id = free_id(&held, &record.id);
        // A retry comes after the run it retries.
        let retried = record.unknown.get(RETRY_OF).and_then(|of| of.as_str());
        let retried = retried.and_then(|of| renamed.get(of)).cloned();
        if id != record.id || retried.is_some() {
            if let Some(retried) = retried {
                record.unknown.insert(RETRY_OF.to_owned(), retried);
            }
            renamed.insert(record.id.clone(), serde_json::json!(id));
            record.id = id;
            if record.signature.is_some() {
                let signer = crate::signing::Keys::load(git)
                    .producer
                    .filter(|signer| signer.name == producer)
                    .ok_or_else(|| {
                        format!(
                            "{from} holds two different signed records under one id on {tree}, and {producer}'s key is not here to sign the second under its own"
                        )
                    })?;
                record.sign(&signer.key)?;
            }
        }
        append_on(git, into, &record)?;
        held.push(record);
    }
    Ok(())
}

/// Whether this clone made the notes commit `commit`: Git's log of the ref `notes` says a
/// `git notes` here wrote it. A commit that came with a fetch is another clone's.
fn wrote(git: &Git, notes: &str, commit: &str) -> bool {
    git.run(&["reflog", "show", "--format=%H %gs", notes])
        .is_ok_and(|log| {
            log.lines()
                .filter_map(|line| line.split_once(' '))
                .any(|(made, how)| made == commit && how.starts_with("notes:"))
        })
}

/// G1290: the author of a notes commit that adds a `running` record. `git notes` takes no
/// message, and a week's notes hold gigabytes of check records, so [`running_since`] finds the
/// few it wants by their author and opens no other.
const RUNNING_AUTHOR: &str = "bay running";

/// G1290: the `running` records written at or after `since` (Unix seconds), each once, from every
/// producer ref this store holds. One written by a bay before G1290 is not found.
///
/// # Errors
///
/// A git fault, or an unreadable note.
pub fn running_since(git: &Git, since: u64) -> Result<Vec<EvidenceRecord>, String> {
    let refs = listed(git)?;
    if refs.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec![
        "log".to_owned(),
        "--format=".to_owned(),
        "--raw".to_owned(),
        "--no-abbrev".to_owned(),
        "--no-renames".to_owned(),
        "--root".to_owned(),
        format!("--author=^{RUNNING_AUTHOR} "),
        format!("--since={}", crate::clock::rfc3339_of(since)),
    ];
    args.extend(refs.iter().map(|(producer, _)| notes_ref(producer)));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let log = git.run(&args).map_err(|error| error.message())?;
    // `:<modes> <blobs> <status>\t<path>`: a note's path is its tree's id, under fanout.
    let noted: std::collections::BTreeSet<String> = log
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(_, path)| path.replace('/', ""))
        .filter(|tree| crate::compact::is_object_id(tree))
        .collect();
    let trees: Vec<&str> = noted.iter().map(String::as_str).collect();
    Ok(records_on(git, &refs, &trees, Some(b"\"running\""))?
        .into_iter()
        .flatten()
        .filter(|record| {
            record.kind == crate::runtime::KIND_RUNNING
                && crate::clock::unix_of(&record.at).is_some_and(|at| at >= since)
        })
        .collect())
}

/// Every record on `tree`, from every producer ref, of the schema this bay reads.
///
/// G196: one `for-each-ref` lists the producer refs and one `git cat-file --batch` reads every
/// producer's note ([`notes_on`]), so the read spawns two `git` processes however many
/// producers there are.
///
/// # Errors
///
/// A git fault or an unreadable note.
pub fn records_for(git: &Git, tree: &str) -> Result<Vec<EvidenceRecord>, String> {
    Ok(records_for_many(git, &[tree])?.pop().unwrap_or_default())
}

/// [`records_for`] of each of `trees`, in their order: one `for-each-ref` and one
/// `cat-file --batch` for them all, never two processes a tree (seen 2026-10-29: a
/// red window of 99 landings read the evidence refs 99 times).
///
/// # Errors
///
/// A git fault, or an unreadable note.
pub fn records_for_many(git: &Git, trees: &[&str]) -> Result<Vec<Vec<EvidenceRecord>>, String> {
    records_on(git, &listed(git)?, trees, None)
}

/// [`records_for_many`] for a reader that asks only which checks failed: a tree on which no
/// producer's note names a `product_failure` has no records here, and its notes are not parsed.
///
/// G1286 (a measurement, 2026-12-23: a status took 3 s on a store whose checks observe what they
/// read. The notes of its flake window held 142 MiB, nearly all of it the paths those checks
/// read, and 4 of the window's 50 landings named a failure).
///
/// # Errors
///
/// A git fault, or an unreadable note on a tree that names a failure.
pub fn records_where_failed(git: &Git, trees: &[&str]) -> Result<Vec<Vec<EvidenceRecord>>, String> {
    // Bay writes a verdict's name as it is, with no escape (`Verdict`).
    records_on(git, &listed(git)?, trees, Some(b"product_failure"))
}

/// Every producer ref this store holds: its producer, and its notes tree.
///
/// # Errors
///
/// A git fault.
fn listed(git: &Git) -> Result<Vec<(String, String)>, String> {
    let refs = git
        .run(&[
            "for-each-ref",
            "--format=%(refname) %(tree)",
            EVIDENCE_PREFIX,
        ])
        .map_err(|error| error.message())?;
    Ok(refs
        .lines()
        .map(|line| {
            let (name, tree) = line.split_once(' ').unwrap_or((line, ""));
            (
                name.trim_start_matches(EVIDENCE_PREFIX).to_owned(),
                tree.to_owned(),
            )
        })
        .collect())
}

/// G897: [`records_for`] as a push leaves the producer refs, read by the host's hook before the
/// push moves them: each of `pushed`, a producer and the notes commit the push moves its ref to
/// (`None`: the push deletes it), stands for the ref the store holds. A landing push that carries
/// its candidate's evidence is then judged on that evidence, with no push of the notes before it.
/// A note read producer by producer, where `cat-file` cannot read the store, is read from the
/// stored refs: a pushed note is then missing, never invented.
///
/// # Errors
///
/// A git fault, or an unreadable note.
pub fn records_after(
    git: &Git,
    tree: &str,
    pushed: &[(&str, Option<&str>)],
) -> Result<Vec<EvidenceRecord>, String> {
    let mut refs = listed(git)?;
    for &(producer, commit) in pushed {
        refs.retain(|(name, _)| name != producer);
        if let Some(commit) = commit {
            let notes_tree = git
                .run(&["rev-parse", &format!("{commit}^{{tree}}")])
                .map_err(|error| error.message())?;
            refs.push((producer.to_owned(), notes_tree));
        }
    }
    Ok(records_on(git, &refs, &[tree], None)?
        .pop()
        .unwrap_or_default())
}

/// [`records_for_many`] over `refs`, each producer and its notes tree; with `naming`, only of the
/// trees a note of which holds those bytes ([`records_where_failed`]).
///
/// # Errors
///
/// A git fault, or an unreadable note.
fn records_on(
    git: &Git,
    refs: &[(String, String)],
    trees: &[&str],
    naming: Option<&[u8]>,
) -> Result<Vec<Vec<EvidenceRecord>>, String> {
    let (producers, notes_trees): (Vec<&str>, Vec<&str>) = refs
        .iter()
        .map(|(producer, tree)| (producer.as_str(), tree.as_str()))
        .unzip();
    let notes = notes_on(git, &producers, &notes_trees, trees, naming)?;
    Ok(trees
        .iter()
        .zip(notes)
        .map(|(tree, notes)| {
            let mut all = Vec::new();
            for (producer, records) in producers.iter().zip(notes) {
                // A record counts only from its own producer's ref, under its own namespaced id,
                // and only on the note of the tree it is about: a record copied onto another
                // tree's note says nothing about that tree.
                all.extend(without_conflicts(records).into_iter().filter(|record| {
                    // G86: a record of a schema major this bay does not know may mean something
                    // it cannot judge, so it never counts here; it stays on the note.
                    record.schema == EVIDENCE_SCHEMA
                        && record.producer.name == *producer
                        && record.id.starts_with(&format!("{producer}/"))
                        && record.subject.tree == *tree
                }));
            }
            all
        })
        .collect())
}

/// G196: the records each of `producers` holds on each of `trees`, in their order, as
/// [`producer_records`] reads them one by one, read through one `git cat-file --batch`.
///
/// Git finds a note at any fanout of its notes tree (`<tree>`, `ab/<rest>`, `ab/cd/<rest>`
/// and so on; `git notes add` picks one by the number of notes), so each producer's note is
/// asked at every fanout its notes tree has the directories for ([`fanouts`]) and found at the
/// one its tree holds. A tree that is not a full object id is read producer by producer as
/// before, and every tree is when `cat-file` cannot read the store. `notes_trees` holds each
/// producer's notes tree, in their order, for [`lost_note`]. With `naming`, a tree whose notes
/// all lack those bytes answers no records, and its notes are not parsed.
///
/// # Errors
///
/// A git fault, a note that is not a list of records, or a note whose blob the store lacks.
fn notes_on(
    git: &Git,
    producers: &[&str],
    notes_trees: &[&str],
    trees: &[&str],
    naming: Option<&[u8]>,
) -> Result<Vec<Vec<Vec<EvidenceRecord>>>, String> {
    let one_by_one = |tree: &str| -> Result<Vec<Vec<EvidenceRecord>>, String> {
        producers
            .iter()
            .map(|producer| producer_records(git, producer, tree))
            .collect()
    };
    if producers.is_empty() {
        return Ok(trees.iter().map(|_| Vec::new()).collect());
    }
    let fanouts = match fanouts(git, producers, notes_trees, trees) {
        Ok(fanouts) => fanouts,
        Err(GitError::Failed { .. }) => {
            return trees.iter().map(|tree| one_by_one(tree)).collect();
        }
        Err(error) => return Err(error.message()),
    };
    let mut input = String::new();
    for (tree, fanouts) in trees
        .iter()
        .zip(&fanouts)
        .filter(|(tree, _)| crate::compact::is_object_id(tree))
    {
        for (at, &fanout) in fanouts.iter().enumerate() {
            for levels in 0..=fanout {
                input.push_str(&notes_source(producers[at], notes_trees.get(at).copied()));
                input.push(':');
                input.push_str(&note_path(tree, levels));
                input.push('\n');
            }
        }
    }
    let out = if input.is_empty() {
        Vec::new()
    } else {
        match git.run_bytes(&["cat-file", "--batch"], &[], Some(input.as_bytes())) {
            Ok(out) => out,
            Err(GitError::Failed { .. }) => {
                return trees.iter().map(|tree| one_by_one(tree)).collect();
            }
            Err(error) => return Err(error.message()),
        }
    };
    let mut replies = out.as_slice();
    // found[tree][producer]: the note's blob, or `None` where `cat-file` found none; no row for
    // a tree that is not a full object id.
    let mut found: Vec<Option<Vec<Option<&[u8]>>>> = Vec::with_capacity(trees.len());
    for (tree, fanouts) in trees.iter().zip(&fanouts) {
        if !crate::compact::is_object_id(tree) {
            found.push(None);
            continue;
        }
        let mut row = Vec::with_capacity(producers.len());
        for (producer, &fanout) in producers.iter().zip(fanouts) {
            let notes = notes_ref(producer);
            let mut blob = None;
            for _ in 0..=fanout {
                if let Some(reply) = next_reply(&mut replies, &notes, tree)? {
                    if blob.is_some() {
                        return Err(format!("{notes} on {tree}: more than one note"));
                    }
                    blob = Some(reply);
                }
            }
            row.push(blob);
        }
        found.push(Some(row));
    }
    match lost_note(git, producers, notes_trees, trees, &fanouts, &found) {
        Ok(Some(lost)) => return Err(lost),
        Ok(None) => {}
        Err(GitError::Failed { .. }) => {
            return trees.iter().map(|tree| one_by_one(tree)).collect();
        }
        Err(error) => return Err(error.message()),
    }
    trees
        .iter()
        .zip(found)
        .map(|(tree, row)| {
            let Some(row) = row else {
                return one_by_one(tree);
            };
            if naming.is_some_and(|bytes| !row.iter().flatten().any(|blob| holds(blob, bytes))) {
                return Ok(vec![Vec::new(); producers.len()]);
            }
            producers
                .iter()
                .zip(row)
                .map(|(producer, blob)| {
                    let Some(blob) = blob else {
                        return Ok(Vec::new());
                    };
                    let notes = notes_ref(producer);
                    let text = std::str::from_utf8(blob)
                        .map_err(|_| format!("{notes} on {tree}: the note is not utf-8"))?;
                    serde_json::from_str(text)
                        .map_err(|error| format!("{notes} on {tree}: {error}"))
                })
                .collect()
        })
        .collect()
}

/// Whether `text` holds `bytes`.
fn holds(text: &[u8], bytes: &[u8]) -> bool {
    // A string search is many times as fast as comparing at each place, on notes of megabytes.
    match (std::str::from_utf8(text), std::str::from_utf8(bytes)) {
        (Ok(text), Ok(bytes)) => text.contains(bytes),
        // Its reader then says the note is not UTF-8.
        _ => true,
    }
}

/// G623: `cat-file --batch` answers `missing` both where a notes tree holds no
/// note and where it holds one whose blob the store lacks, so a lost note read as "no
/// records" on the batch path, where `notes show` says `bad object` (G104b). Each producer
/// `cat-file` found no note for is asked again with one `git diff-tree -r --stdin` of its notes
/// tree against the empty tree, at the note paths of `found`'s empty places: that lists an
/// entry and its blob id from the trees alone, never reading the blob. The message of the first
/// note it lists, or `None` when it lists none.
///
/// # Errors
///
/// A git fault.
fn lost_note(
    git: &Git,
    producers: &[&str],
    notes_trees: &[&str],
    trees: &[&str],
    fanouts: &[Vec<usize>],
    found: &[Option<Vec<Option<&[u8]>>>],
) -> Result<Option<String>, GitError> {
    let empty: Vec<(usize, usize)> = found
        .iter()
        .enumerate()
        .filter_map(|(at, row)| row.as_ref().map(|row| (at, row)))
        .flat_map(|(at, row)| {
            row.iter()
                .enumerate()
                .filter(|(_, blob)| blob.is_none())
                .map(move |(producer, _)| (at, producer))
        })
        .filter(|&(_, producer)| crate::compact::is_object_id(notes_trees[producer]))
        .collect();
    if empty.is_empty() {
        return Ok(None);
    }
    let mut asked: Vec<usize> = empty.iter().map(|&(_, producer)| producer).collect();
    asked.sort_unstable();
    asked.dedup();
    // A note path names one subject tree: its fanout directories and the rest of its id.
    let mut subjects: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for &(at, producer) in &empty {
        for levels in 0..=fanouts[at][producer] {
            subjects.insert(note_path(trees[at], levels), at);
        }
    }
    let mut input = String::new();
    for &producer in &asked {
        let notes_tree = notes_trees[producer];
        // Git knows the empty tree of either hash without the store holding it.
        let empty_tree = if notes_tree.len() == 64 {
            "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321"
        } else {
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
        };
        input.push_str(empty_tree);
        input.push(' ');
        input.push_str(notes_tree);
        input.push('\n');
    }
    let mut args = vec!["diff-tree", "-r", "--stdin", "--"];
    args.extend(subjects.keys().map(String::as_str));
    let out = git.run_bytes(&args, &[], Some(input.as_bytes()))?;
    // Each input line comes back as its own line, then one `:<modes> <ids> A\t<path>` line for
    // each entry the notes tree holds at a path asked.
    let mut lost = std::collections::BTreeMap::new();
    let mut seen: usize = 0;
    for line in String::from_utf8_lossy(&out).lines() {
        let Some(entry) = line.strip_prefix(':') else {
            seen += 1;
            continue;
        };
        let producer = seen.checked_sub(1).and_then(|at| asked.get(at));
        let (fields, path) = entry.split_once('\t').unwrap_or((entry, ""));
        if let (Some(&producer), Some(&at), Some(blob)) =
            (producer, subjects.get(path), fields.split(' ').nth(3))
        {
            lost.insert((at, producer), blob.to_owned());
        }
    }
    Ok(empty.iter().find_map(|&(at, producer)| {
        lost.get(&(at, producer)).map(|blob| {
            format!(
                "{} on {}: bad object {blob}: the note's blob is not in the store",
                notes_ref(producers[producer]),
                trees[at]
            )
        })
    }))
}

/// G607 (seen 2026-10-31: a records read asked each producer's note at all 20
/// fanouts a notes tree may hold it, 260 names a tree on a box with 13 producers, about 20 ms
/// a tree of every status, landing and red judgement): how many fanout directories of each of
/// `trees` each producer's notes tree holds, `fanouts[tree][producer]`. A level is asked with
/// one `git cat-file --batch-check` for every tree and producer at once, and only under a
/// directory the level above holds: a note sits under its directories, so no note is deeper
/// than they go. A tree that is not a full object id holds none.
///
/// # Errors
///
/// A git fault.
fn fanouts(
    git: &Git,
    producers: &[&str],
    notes_trees: &[&str],
    trees: &[&str],
) -> Result<Vec<Vec<usize>>, GitError> {
    let mut fanouts = vec![vec![0; producers.len()]; trees.len()];
    let mut open: Vec<(usize, usize)> = trees
        .iter()
        .enumerate()
        .filter(|(_, tree)| crate::compact::is_object_id(tree))
        .flat_map(|(at, _)| (0..producers.len()).map(move |producer| (at, producer)))
        .collect();
    let mut levels = 1;
    while !open.is_empty() {
        open.retain(|&(at, _)| levels < trees[at].len() / 2);
        let names: Vec<String> = open
            .iter()
            .map(|&(at, producer)| {
                format!(
                    "{}:{}",
                    notes_source(producers[producer], notes_trees.get(producer).copied()),
                    fanout_dir(trees[at], levels)
                )
            })
            .collect();
        let ids = git.object_ids(&names)?;
        open = open
            .into_iter()
            .zip(ids)
            .filter_map(|(at, id)| id.map(|_| at))
            .collect();
        for &(at, producer) in &open {
            fanouts[at][producer] = levels;
        }
        levels += 1;
    }
    Ok(fanouts)
}

/// G736: what a batch read names `producer`'s notes by: its notes tree `notes_tree` when that is
/// a full object id, so the answer cannot change and is kept ([`crate::git`]), else its ref.
fn notes_source(producer: &str, notes_tree: Option<&str>) -> String {
    notes_tree
        .filter(|tree| crate::compact::is_object_id(tree))
        .map_or_else(|| notes_ref(producer), str::to_owned)
}

/// The path a note on `tree` sits at in a notes tree under `levels` fanout directories of two
/// hex digits each, as Git's notes reader accepts it: `tree` itself under none.
fn note_path(tree: &str, levels: usize) -> String {
    let mut path = fanout_dir(tree, levels);
    if levels > 0 {
        path.push('/');
    }
    path.push_str(&tree[levels * 2..]);
    path
}

/// The first `levels` fanout directories on the path of a note on `tree`: `ab/cd` at two.
fn fanout_dir(tree: &str, levels: usize) -> String {
    (0..levels)
        .map(|level| &tree[level * 2..level * 2 + 2])
        .collect::<Vec<_>>()
        .join("/")
}

/// The next reply of a `git cat-file --batch` in `replies`: the blob's contents, or `None`
/// when the name it was given is `missing`. `replies` moves past it.
fn next_reply<'a>(
    replies: &mut &'a [u8],
    notes: &str,
    tree: &str,
) -> Result<Option<&'a [u8]>, String> {
    let unreadable = || format!("{notes} on {tree}: git cat-file gave no full reply");
    let end = replies
        .iter()
        .position(|&byte| byte == b'\n')
        .ok_or_else(unreadable)?;
    let header = String::from_utf8_lossy(&replies[..end]).into_owned();
    *replies = &replies[end + 1..];
    let words: Vec<&str> = header.split(' ').collect();
    match words.as_slice() {
        [_, "missing"] => Ok(None),
        [_, kind, size] => {
            let size: usize = size.parse().map_err(|_| unreadable())?;
            if replies.len() <= size || replies[size] != b'\n' {
                return Err(unreadable());
            }
            let body = &replies[..size];
            *replies = &replies[size + 1..];
            if *kind == "blob" {
                Ok(Some(body))
            } else {
                Err(format!(
                    "{notes} on {tree}: the note is a {kind}, not a blob"
                ))
            }
        }
        _ => Err(format!("{notes} on {tree}: git cat-file gave {header:?}")),
    }
}

/// The records that count, as every reader counts them (landing, promotion, status, the hook):
/// with a registry, only those signed under their producer's name by a key of the class their
/// kind needs (Q12); without one, bay runs unsigned and every record counts but an
/// `approval`, which no key can prove (G245).
///
/// # Errors
///
/// A class file cannot be written.
pub fn counted(
    git: &Git,
    records: Vec<EvidenceRecord>,
    registry: Option<&Registry>,
) -> Result<Vec<EvidenceRecord>, String> {
    Ok(tagged(git, records, registry)?
        .into_iter()
        .filter(|(_, verified)| *verified != Verified::Unverifiable)
        .map(|(record, _)| record)
        .collect())
}

/// How one record stands against the registry, as every reader names it (G160).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verified {
    /// There is no registry, or one under `signing = "approvals"` and the record is no
    /// `approval` (N-21): nothing verifies the record, and it counts unsigned.
    Unsigned,
    /// Signed under its producer's name by a key of the class its kind needs.
    Verified,
    /// A registry exists and the record does not verify under it, or there is none and the
    /// record is an `approval`, which only a registered approver key can prove (G245): it
    /// never counts.
    Unverifiable,
}

/// The trust a result names for the evidence it reports (G160): `unsigned` without a registry,
/// where every record but an `approval` counts unattested (G245); `signed` with one, where only
/// verified records count; and `approvals` with one under `[policy] signing = "approvals"`
/// (N-21), where only an `approval` record must verify and every other record counts unsigned.
/// Each record's own standing is its `verified` ([`Verified`]).
#[must_use]
pub fn trust(registry: Option<&Registry>) -> &'static str {
    match registry {
        None => "unsigned",
        Some(registry) if registry.signs_all() => "signed",
        Some(_) => "approvals",
    }
}

/// Whether a record of `kind` must verify under `registry` to count: every kind when it signs
/// all, only an `approval` under `signing = "approvals"` (N-21).
#[must_use]
pub fn signed_kind(registry: &Registry, kind: &str) -> bool {
    // N-9: a waiver, like an approval, is always signed by an approver key.
    registry.signs_all() || approver_kind(kind)
}

/// Each record with how it stands: with a registry, verified or unverifiable against the class
/// file its kind names (Q12); without one, every record is unsigned but an `approval`,
/// which is unverifiable: an unsigned yes proves nobody said it (G245). Under `signing =
/// "approvals"` (N-21) only an `approval` record is judged against its class file, and every
/// other record is unsigned, as without a registry.
///
/// # Errors
///
/// A class file cannot be written.
pub fn tagged(
    git: &Git,
    records: Vec<EvidenceRecord>,
    registry: Option<&Registry>,
) -> Result<Vec<(EvidenceRecord, Verified)>, String> {
    let Some(registry) = registry else {
        return Ok(records
            .into_iter()
            .map(|record| {
                // G245, N-9: without a registry no approver key can be verified, so no
                // `approval` or `waiver` record counts, wherever it is read.
                let verified = if approver_kind(&record.kind) {
                    Verified::Unverifiable
                } else {
                    Verified::Unsigned
                };
                (record, verified)
            })
            .collect());
    };
    records
        .into_iter()
        .map(|record| {
            if !signed_kind(registry, &record.kind) {
                return Ok((record, Verified::Unsigned));
            }
            let verified = if record.verifies_in(git, registry)? {
                Verified::Verified
            } else {
                Verified::Unverifiable
            };
            Ok((record, verified))
        })
        .collect()
}

/// What a record made by another operation must match to stand for a new run of a check
/// (Reuse, G7). The manifest digest, the check and, for a commit-keyed check, the
/// commit are matched by [`combine`].
pub struct ReuseKey<'a> {
    /// The candidate's tree.
    pub tree: &'a str,
    /// The tree of the trunk commit the candidate was merged onto. The adapter is given the
    /// paths the candidate changes against it (`changed_paths`) and may judge
    /// by them, so a verdict made on another base is never reused.
    pub base_tree: &'a str,
    pub policy_revision: u64,
    /// `bay` or `outside_bay`: a pass under an `outside_bay` policy is never
    /// read as one under a policy bay checked.
    pub policy_provenance: &'a str,
    /// The fixtures the check's policy entry names.
    pub fixtures: &'a [String],
}

/// The `records` that may stand for a new run under `key`: about the same tree on the same
/// base, under the same policy revision and provenance, with the same fixtures. A record whose
/// inputs bay cannot identify matches nothing.
#[must_use]
pub fn reusable(records: &[EvidenceRecord], key: &ReuseKey) -> Vec<EvidenceRecord> {
    records
        .iter()
        .filter(|record| {
            record.subject.tree == key.tree
                && record.subject.base_tree == key.base_tree
                && record.policy_revision == key.policy_revision
                && record.policy_provenance.as_deref() == Some(key.policy_provenance)
                && record.fixtures().as_deref() == Some(key.fixtures)
        })
        .cloned()
        .collect()
}

/// The combined verdict for one check on one tree under one manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combined {
    Pass,
    ProductFailure,
    Flaky,
    Unknown,
}

/// What a record must be about, besides the tree its note is on, to answer a check
/// (`crate::policy::CheckEntry::key`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'a> {
    /// The tree alone: a record answers every candidate with that tree.
    Tree,
    /// The candidate commit too: a record answers that commit only.
    Commit(&'a str),
    /// The tree of the base it was judged against too: a record answers every candidate with
    /// that tree judged against a base with that tree, so with the same diff.
    Base(&'a str),
}

impl Key<'_> {
    /// Whether a record about `subject` answers under this key.
    #[must_use]
    pub fn holds(self, subject: &Subject) -> bool {
        match self {
            Key::Tree => true,
            Key::Commit(commit) => subject.commit == commit,
            Key::Base(base_tree) => subject.base_tree == base_tree,
        }
    }
}

/// Combines records per check id and environment: `pass` needs a
/// `pass` and no `product_failure`; a `product_failure` beside a `pass` is flaky; `unknown`
/// and `infra_failure` never cancel a `pass`. Records made under another manifest do not count.
/// Only records that hold under the check's `key` count: a failure on one commit of a check
/// keyed by its commit is never charged to another that shares its tree. Only records of
/// kind `check` or `approval` combine ([`combines`]): a runtime or review record that names the
/// check is never its pass. The policy keeps an approval from answering a run check and a check
/// record from answering an approval check before records reach here.
#[must_use]
pub fn combine(
    records: &[EvidenceRecord],
    check: &CheckId,
    manifest_digest: &str,
    key: Key,
) -> Combined {
    let relevant = records.iter().filter(|record| {
        combines(&record.kind)
            && &record.check == check
            && record.manifest_digest == manifest_digest
            && key.holds(&record.subject)
    });
    let (mut pass, mut failure) = (false, false);
    for record in relevant {
        match record.verdict {
            Verdict::Pass => pass = true,
            Verdict::ProductFailure => failure = true,
            Verdict::InfraFailure | Verdict::Unknown => {}
        }
    }
    match (pass, failure) {
        (true, false) => Combined::Pass,
        (true, true) => Combined::Flaky,
        (false, true) => Combined::ProductFailure,
        (false, false) => Combined::Unknown,
    }
}

/// G628: the record field of a post check's `product_failure` that a rerun of the same run
/// follows (`retry_on_failure`): `{"left": <reruns left>, "until": <RFC 3339>}`, the time by
/// which the last rerun's record is due. Absent on any other record, and on every record of a
/// bay older than 0.6.23.
pub const RERUN: &str = "rerun";

/// The record field of a retry (`retry_on_failure`) that was asked for the failed units of the run
/// before it, and no others: the id of that run's record. Its pass is a pass of those units, not
/// of the whole check, which the tree's records answer together ([`combine`]). Absent on a first
/// run, and on a retry of a failure that named no unit, which runs the whole check. (A fleet
/// finding, 2026-12-23: a release gate that read one record took a retry of five units for a run
/// of the whole check.)
pub const RETRY_OF: &str = "retry_of";

/// Test builds honour `BAY_TEST_RERUN_CLOCK_SKEW_S`; a release build never does.
use crate::version::TEST_HOOKS;

/// G628: the reader's clock for a rerun's due time ([`RERUN`]): this machine's, or in a test
/// build moved forward by `BAY_TEST_RERUN_CLOCK_SKEW_S` seconds, so a test reads a rerun that
/// never came as a reader past its due time would.
#[must_use]
pub fn reader_now() -> u64 {
    let skew = std::env::var("BAY_TEST_RERUN_CLOCK_SKEW_S")
        .ok()
        .filter(|_| TEST_HOOKS)
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(0);
    crate::live::unix_now().saturating_add(skew)
}

/// How `records` answer `check` (as [`combine`] reads them) at Unix time `now`, as a state:
/// `pass`, `product_failure`, `flaky`, `unknown` when only records that answer nothing name it,
/// or `pending` when no record names it. G628: a `product_failure` whose every record is a
/// failure that waits for a rerun due after `now` ([`RERUN`]) is `pending` too, with the time
/// the first of those reruns is due: its rerun may still pass. A run's last record never waits,
/// whatever its verdict, so one such record means a run ended and its answer stands.
#[must_use]
pub fn answer(
    records: &[EvidenceRecord],
    check: &CheckId,
    manifest_digest: &str,
    key: Key,
    now: u64,
) -> (&'static str, Option<u64>) {
    let named = || {
        records.iter().filter(|record| {
            record.kind == KIND_CHECK
                && &record.check == check
                && record.manifest_digest == manifest_digest
                && key.holds(&record.subject)
        })
    };
    match combine(records, check, manifest_digest, key) {
        Combined::Pass => ("pass", None),
        Combined::Flaky => ("flaky", None),
        Combined::ProductFailure => {
            let due = named()
                .map(|record| {
                    record
                        .unknown
                        .get(RERUN)
                        .filter(|_| record.verdict == Verdict::ProductFailure)
                        .and_then(|rerun| rerun["until"].as_str().and_then(crate::clock::unix_of))
                })
                .collect::<Option<Vec<u64>>>()
                .and_then(|due| due.into_iter().min())
                .filter(|due| now < *due);
            (
                if due.is_some() {
                    "pending"
                } else {
                    "product_failure"
                },
                due,
            )
        }
        // Only an `unknown` or `infra_failure` record, or none: nothing has answered it.
        Combined::Unknown => (
            if named().next().is_some() {
                "unknown"
            } else {
                "pending"
            },
            None,
        ),
    }
}

/// The units that did not pass in the `product_failure` records of `check` that
/// [`combine`] reads, sorted, each once; `None` when one of those records names no such unit (a
/// failure of the whole run, or of its baseline), so its failure cannot be placed in a unit.
#[must_use]
pub fn failed_units(
    records: &[EvidenceRecord],
    check: &CheckId,
    manifest_digest: &str,
    key: Key,
) -> Option<Vec<String>> {
    let mut units = std::collections::BTreeSet::new();
    for record in records.iter().filter(|record| {
        combines(&record.kind)
            && &record.check == check
            && record.manifest_digest == manifest_digest
            && key.holds(&record.subject)
            && record.verdict == Verdict::ProductFailure
    }) {
        let failed: Vec<&String> = record
            .units
            .iter()
            .filter(|unit| unit.verdict != Verdict::Pass)
            .map(|unit| &unit.id)
            .collect();
        if failed.is_empty() {
            return None;
        }
        units.extend(failed.into_iter().cloned());
    }
    Some(units.into_iter().collect())
}

/// G1202: the units of `units` that passed in a record of `check` that [`combine`] reads
/// ([`EvidenceRecord::passed_unit`]), in their order. A run that picks its units by the changed
/// paths can pass the check and never run one of them.
#[must_use]
pub fn passed_units(
    records: &[EvidenceRecord],
    check: &CheckId,
    manifest_digest: &str,
    key: Key,
    units: &[String],
) -> Vec<String> {
    let answering: Vec<&EvidenceRecord> = records
        .iter()
        .filter(|record| {
            combines(&record.kind)
                && &record.check == check
                && record.manifest_digest == manifest_digest
                && key.holds(&record.subject)
        })
        .collect();
    units
        .iter()
        .filter(|unit| answering.iter().any(|record| record.passed_unit(unit)))
        .cloned()
        .collect()
}

/// G1422: whether unit `unit` passed in a run of `check` among `records`, the ones of one tree, and
/// failed in none: a unit that one run passed and another failed passed nothing.
#[must_use]
pub fn unit_passed(records: &[EvidenceRecord], check: &CheckId, unit: &str) -> bool {
    let of_check = || {
        records
            .iter()
            .filter(|record| record.kind == KIND_CHECK && &record.check == check)
    };
    let failed = |record: &EvidenceRecord| {
        record
            .units
            .iter()
            .any(|failed| failed.id == unit && failed.verdict == Verdict::ProductFailure)
    };
    of_check().any(|record| record.passed_unit(unit)) && !of_check().any(failed)
}

/// G1014: the producers whose records answer `check` (as [`combine`] reads them) with
/// `verdict`, by name, each once, in order.
#[must_use]
pub fn producers_of(
    records: &[EvidenceRecord],
    check: &CheckId,
    manifest_digest: &str,
    key: Key,
    verdict: Verdict,
) -> Vec<String> {
    let names: std::collections::BTreeSet<&str> = records
        .iter()
        .filter(|record| {
            combines(&record.kind)
                && &record.check == check
                && record.manifest_digest == manifest_digest
                && key.holds(&record.subject)
                && record.verdict == verdict
        })
        .map(|record| record.producer.name.as_str())
        .collect();
    names.into_iter().map(str::to_owned).collect()
}

/// The aggregate over a frozen manifest (G30): complete only when every required (check id,
/// environment) combines to `pass`, each under its `key`. Counts are never the measure:
/// twelve green checks may be the wrong twelve.
#[must_use]
pub fn aggregate<'a>(
    records: &[EvidenceRecord],
    manifest: &[crate::policy::ManifestEntry],
    manifest_digest: &str,
    key: &dyn Fn(&CheckId) -> Key<'a>,
) -> Vec<(CheckId, Combined)> {
    manifest
        .iter()
        .map(|entry| CheckId::new(&entry.id, &entry.environment))
        .map(|id| {
            let combined = combine(records, &id, manifest_digest, key(&id));
            (id, combined)
        })
        .filter(|(_, combined)| *combined != Combined::Pass)
        .collect()
}

/// Drops every record whose id appears with two different contents: two records under one
/// evidence id are refused, both of them (G29).
#[must_use]
pub fn without_conflicts(records: Vec<EvidenceRecord>) -> Vec<EvidenceRecord> {
    let conflicting: Vec<String> = records
        .iter()
        .filter(|record| {
            records
                .iter()
                .any(|other| other.id == record.id && other != *record)
        })
        .map(|record| record.id.clone())
        .collect();
    records
        .into_iter()
        .filter(|record| !conflicting.contains(&record.id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        COMPACT_ABOVE, CheckId, Combined, EvidenceRecord, Key, PASSED, Producer, SLOWEST_KEPT,
        Subject, Unit, Verdict, answer, combine, failed_units, unit_passed, without_conflicts,
    };

    /// G1422: a unit passed on a tree when a run of the check passed it and none failed it.
    #[test]
    fn a_unit_that_one_run_passed_and_another_failed_passed_nothing() {
        let ran = |verdict| {
            let mut ran = record("ci/1", "local", "c", verdict);
            ran.units = vec![Unit {
                id: "t".to_owned(),
                verdict,
                seconds: None,
                reason: None,
                unknown: serde_json::Map::new(),
            }];
            ran
        };
        let passed = [ran(Verdict::Pass)];
        let failed = ran(Verdict::ProductFailure);
        let id = passed[0].check.clone();
        assert!(unit_passed(&passed, &id, "t"));
        assert!(!unit_passed(&passed, &id, "other"));
        assert!(!unit_passed(&passed, &CheckId::new("lint", "local"), "t"));
        let [passed] = passed;
        assert!(!unit_passed(&[passed, failed], &id, "t"));
    }

    fn record(id: &str, environment: &str, commit: &str, verdict: Verdict) -> EvidenceRecord {
        EvidenceRecord {
            schema: super::EVIDENCE_SCHEMA.to_owned(),
            id: id.to_owned(),
            kind: "check".to_owned(),
            subject: Subject {
                tree: "t".to_owned(),
                commit: commit.to_owned(),
                base_tree: "b".to_owned(),
                unknown: serde_json::Map::new(),
            },
            inputs: None,
            check: CheckId::new("tests", environment),
            policy_revision: 1,
            manifest_digest: "m".to_owned(),
            policy_provenance: None,
            producer: Producer {
                name: "ci".to_owned(),
                version: "1".to_owned(),
                unknown: serde_json::Map::new(),
            },
            verdict,
            at: "now".to_owned(),
            why: None,
            units: Vec::new(),
            selection: None,
            sandbox: None,
            seconds: None,
            cpu_s: None,
            signature: None,
            unknown: serde_json::Map::new(),
        }
    }

    fn tests_on(environment: &str) -> CheckId {
        CheckId::new("tests", environment)
    }

    /// `record` with `units`, each an id and its verdict.
    /// G1294: a record carried onto another candidate ran nothing there, so it keeps no CPU of
    /// another machine either.
    #[test]
    fn a_carried_record_names_no_cpu_of_another_machine() {
        let mut ran = record("one", "local", "c1", Verdict::Pass);
        ran.unknown
            .insert(super::REMOTE_CPU.to_owned(), serde_json::json!(9.0));
        let onto = crate::throughput::Onto {
            tree: "t2",
            commit: "c2",
            base_tree: "b2",
        };
        let carried =
            crate::throughput::carry(&ran, "p", "two".to_owned(), &onto, &serde_json::json!({}));
        assert_eq!(carried.unknown.get(super::REMOTE_CPU), None);
        assert_eq!(carried.cpu_s, Some(0.0));
    }

    fn with_units(mut record: EvidenceRecord, units: &[(&str, Verdict)]) -> EvidenceRecord {
        record.units = units
            .iter()
            .map(|(id, verdict)| Unit {
                id: (*id).to_owned(),
                verdict: *verdict,
                seconds: None,
                reason: None,
                unknown: serde_json::Map::new(),
            })
            .collect();
        record
    }

    #[test]
    fn a_failure_names_the_units_it_failed_and_one_that_names_none_places_nothing() {
        let id = tests_on("x");
        let clippy = with_units(
            record("ci/1", "x", "c", Verdict::ProductFailure),
            &[("fmt", Verdict::Pass), ("clippy", Verdict::ProductFailure)],
        );
        let test = with_units(
            record("ci/2", "x", "c", Verdict::ProductFailure),
            &[("clippy", Verdict::Pass), ("test", Verdict::ProductFailure)],
        );
        let passed = with_units(
            record("ci/3", "x", "c", Verdict::Pass),
            &[("clippy", Verdict::Pass), ("test", Verdict::Pass)],
        );
        assert_eq!(
            failed_units(&[clippy.clone(), test, passed.clone()], &id, "m", Key::Tree),
            Some(vec!["clippy".to_owned(), "test".to_owned()])
        );
        assert_eq!(
            failed_units(&[passed], &id, "m", Key::Tree),
            Some(Vec::new())
        );
        let whole = record("ci/4", "x", "c", Verdict::ProductFailure);
        assert_eq!(failed_units(&[clippy, whole], &id, "m", Key::Tree), None);
    }

    /// G628: `record`, a failure a rerun follows, whose last rerun is due at Unix time `until`.
    fn waiting(mut record: EvidenceRecord, until: u64) -> EvidenceRecord {
        record.unknown.insert(
            super::RERUN.to_owned(),
            serde_json::json!({"left": 1, "until": crate::clock::rfc3339_of(until)}),
        );
        record
    }

    #[test]
    fn a_failure_a_rerun_follows_is_pending_until_the_rerun_is_due() {
        let due = 1_800_000_000;
        let failed = [waiting(
            record("ci/1", "x", "c", Verdict::ProductFailure),
            due,
        )];
        assert_eq!(
            answer(&failed, &tests_on("x"), "m", Key::Tree, due - 1),
            ("pending", Some(due))
        );
        assert_eq!(
            answer(&failed, &tests_on("x"), "m", Key::Tree, due),
            ("product_failure", None)
        );
    }

    #[test]
    fn the_rerun_s_record_answers_before_it_is_due() {
        let due = 1_800_000_000;
        let first = waiting(record("ci/1", "x", "c", Verdict::ProductFailure), due);
        // A rerun that fails again, or answers nothing (G580: it ran other units), ends the run:
        // the first failure stands.
        for rerun in [Verdict::ProductFailure, Verdict::Unknown] {
            let ended = [first.clone(), record("ci/2", "x", "c", rerun)];
            assert_eq!(
                answer(&ended, &tests_on("x"), "m", Key::Tree, due - 1),
                ("product_failure", None),
                "{rerun:?}"
            );
        }
        let passed = [first, record("ci/2", "x", "c", Verdict::Pass)];
        assert_eq!(
            answer(&passed, &tests_on("x"), "m", Key::Tree, due - 1),
            ("flaky", None)
        );
    }

    #[test]
    fn no_record_is_pending_and_one_that_answers_nothing_is_unknown() {
        assert_eq!(
            answer(&[], &tests_on("x"), "m", Key::Tree, 0),
            ("pending", None)
        );
        let unknown = [record("ci/1", "x", "c", Verdict::Unknown)];
        assert_eq!(
            answer(&unknown, &tests_on("x"), "m", Key::Tree, 0),
            ("unknown", None)
        );
    }

    #[test]
    fn an_older_pass_and_a_newer_unknown_or_infra_failure_is_pass() {
        for later in [Verdict::Unknown, Verdict::InfraFailure] {
            let records = [
                record("ci/1", "x", "c", Verdict::Pass),
                record("ci/2", "x", "c", later),
            ];
            assert_eq!(
                combine(&records, &tests_on("x"), "m", Key::Tree),
                Combined::Pass
            );
        }
    }

    #[test]
    fn a_pass_and_a_product_failure_in_either_order_is_flaky() {
        let one = [
            record("ci/1", "x", "c", Verdict::Pass),
            record("ci/2", "x", "c", Verdict::ProductFailure),
        ];
        let two = [
            record("ci/1", "x", "c", Verdict::ProductFailure),
            record("ci/2", "x", "c", Verdict::Pass),
        ];
        assert_eq!(
            combine(&one, &tests_on("x"), "m", Key::Tree),
            Combined::Flaky
        );
        assert_eq!(
            combine(&two, &tests_on("x"), "m", Key::Tree),
            Combined::Flaky
        );
    }

    #[test]
    fn a_pass_on_one_environment_does_not_satisfy_another() {
        let records = [record("ci/1", "x86", "c", Verdict::Pass)];
        assert_eq!(
            combine(&records, &tests_on("aarch64"), "m", Key::Tree),
            Combined::Unknown
        );
    }

    #[test]
    fn a_commit_keyed_failure_is_not_charged_to_another_commit_with_the_same_tree() {
        let records = [record("ci/1", "x", "commit-a", Verdict::ProductFailure)];
        assert_eq!(
            combine(&records, &tests_on("x"), "m", Key::Commit("commit-b")),
            Combined::Unknown
        );
        assert_eq!(
            combine(&records, &tests_on("x"), "m", Key::Commit("commit-a")),
            Combined::ProductFailure
        );
    }

    /// A record keyed by its base's tree answers any commit with its tree that is judged
    /// against a base with that tree, so with the same diff, and nothing judged against
    /// another base.
    #[test]
    fn a_base_keyed_record_answers_only_a_candidate_on_the_same_base_tree() {
        let records = [record("ci/1", "x", "commit-a", Verdict::ProductFailure)];
        assert_eq!(
            combine(&records, &tests_on("x"), "m", Key::Base("b")),
            Combined::ProductFailure
        );
        assert_eq!(
            combine(&records, &tests_on("x"), "m", Key::Base("another")),
            Combined::Unknown
        );
    }

    #[test]
    fn all_green_with_a_required_check_missing_is_incomplete() {
        use crate::policy::ManifestEntry;
        let manifest = [
            ManifestEntry {
                id: "tests".to_owned(),
                environment: "x".to_owned(),
                definition_digest: "d1".to_owned(),
            },
            ManifestEntry {
                id: "lint".to_owned(),
                environment: "x".to_owned(),
                definition_digest: "d2".to_owned(),
            },
        ];
        let records = [
            record("ci/1", "x", "c", Verdict::Pass),
            record("ci/2", "x", "c", Verdict::Pass),
        ];
        let gaps = super::aggregate(&records, &manifest, "m", &|_| Key::Tree);
        assert_eq!(
            gaps.len(),
            1,
            "two green records of one check do not cover two checks"
        );
        assert_eq!(gaps[0].0.id, "lint");
        assert_eq!(gaps[0].1, Combined::Unknown);
    }

    /// A record a later version wrote, with a top-level field this version does not know,
    /// signs over the same bytes once read here: the field is kept, so its signature still
    /// verifies on a box running an older bay.
    #[test]
    fn a_field_this_version_does_not_know_stays_in_the_signed_payload() {
        let mut written = serde_json::to_value(record("ci/1", "x", "c", Verdict::Pass)).unwrap();
        written["a_later_field"] = serde_json::json!({"since": "0.2"});
        let expected = crate::canonical::canonical(&written).unwrap().into_bytes();
        let read: EvidenceRecord = serde_json::from_value(written).unwrap();
        assert_eq!(read.signing_payload().unwrap(), expected);
    }

    /// `artifacts` in any shape another producer writes, an empty list or a list of objects,
    /// is read and signs over the bytes it was written with.
    #[test]
    fn artifacts_in_any_shape_stay_in_the_signed_payload() {
        for artifacts in [
            serde_json::json!([]),
            serde_json::json!([{"name": "app", "digest": "sha256:00"}]),
        ] {
            let mut written =
                serde_json::to_value(record("ci/1", "x", "c", Verdict::Pass)).unwrap();
            written["artifacts"] = artifacts.clone();
            let expected = crate::canonical::canonical(&written).unwrap().into_bytes();
            let read: EvidenceRecord = serde_json::from_value(written).unwrap();
            assert_eq!(read.signing_payload().unwrap(), expected, "{artifacts}");
        }
    }

    /// A runtime record that names a check's id and environment, under its manifest, with a
    /// `pass`, is an observation of a deployment, never that check's pass.
    #[test]
    fn a_runtime_record_never_combines_as_a_check() {
        for kind in ["running", "effective", "review"] {
            let mut other = record("ci/1", "x", "c", Verdict::Pass);
            other.kind = kind.to_owned();
            assert_eq!(
                combine(&[other], &tests_on("x"), "m", Key::Tree),
                Combined::Unknown,
                "{kind}"
            );
        }
    }

    /// G245, N-9: without a registry no approver key can be verified, so neither an approval
    /// nor a waiver counts; a check record still counts unsigned. A waiver is signed by the
    /// approver class.
    #[test]
    fn without_a_registry_no_approval_or_waiver_counts() {
        let git = crate::git::Git::new(".");
        let records: Vec<EvidenceRecord> = ["check", super::KIND_APPROVAL, super::KIND_WAIVER]
            .iter()
            .enumerate()
            .map(|(n, kind)| {
                let mut one = record(&format!("ci/{n}"), "x", "c", Verdict::Pass);
                one.kind = (*kind).to_owned();
                one
            })
            .collect();
        let kept = super::counted(&git, records, None).unwrap();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].kind, "check");
        assert_eq!(
            super::signer_class(super::KIND_WAIVER),
            crate::registry::KeyClass::Approver
        );
    }

    #[test]
    fn two_records_under_one_id_are_both_refused() {
        let records = vec![
            record("ci/1", "x", "c", Verdict::Pass),
            record("ci/1", "x", "c", Verdict::ProductFailure),
            record("ci/2", "x", "c", Verdict::Unknown),
        ];
        let kept = without_conflicts(records);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "ci/2");
    }

    #[test]
    fn fields_this_version_does_not_know_are_kept_in_the_signed_payload() {
        let mut timed = record("ci/1", "x", "c", Verdict::Pass);
        timed.seconds = Some(0.041);
        timed.sandbox = Some("none".to_owned());
        let mut value = serde_json::to_value(timed).unwrap();
        value["future"] = serde_json::json!(1);
        value["subject"]["future"] = serde_json::json!(true);
        value["check"]["future"] = serde_json::json!("c");
        value["producer"]["future"] = serde_json::json!(null);
        value["inputs"] = serde_json::json!({"fixtures": ["data@sha256:ab"], "plan": "default@3"});
        value["units"] =
            serde_json::json!([{"id": "t1", "verdict": "pass", "seconds": 1.0, "future": [1.5]}]);
        let signed = crate::canonical::canonical(&value).unwrap();
        value["signature"] = serde_json::json!("sig");
        let read: EvidenceRecord = serde_json::from_value(value).unwrap();
        let payload = String::from_utf8(read.signing_payload().unwrap()).unwrap();
        assert_eq!(payload, signed);
    }

    /// A record of a big suite keeps its plain passing units in `passed`, all but
    /// the slowest, and still answers for each unit, its count and its time; every unit that
    /// failed or says more stays whole.
    #[test]
    fn a_big_record_keeps_its_passing_units_small_and_answers_for_each() {
        let unit =
            |id: String, verdict: Verdict, seconds: Option<f64>, reason: Option<&str>| Unit {
                id,
                verdict,
                seconds,
                reason: reason.map(str::to_owned),
                unknown: serde_json::Map::new(),
            };
        let mut units = Vec::new();
        for at in 0..290_u32 {
            units.push(unit(
                format!("tests/test_a.py::TestA::t{at}"),
                Verdict::Pass,
                Some(f64::from(at) / 4.0),
                None,
            ));
        }
        for at in 0..6_u32 {
            units.push(unit(format!("pkg/TestB{at}"), Verdict::Pass, None, None));
        }
        units.push(unit("whole".to_owned(), Verdict::Pass, Some(0.5), None));
        units.push(unit(
            "tests/test_a.py::TestA::red".to_owned(),
            Verdict::ProductFailure,
            Some(1.0),
            Some("assert 1 == 2"),
        ));
        units.push(unit("said".to_owned(), Verdict::Pass, None, Some("slow")));
        let mut odd = unit("future".to_owned(), Verdict::Pass, None, None);
        odd.unknown
            .insert("future".to_owned(), serde_json::json!(1));
        units.push(odd);
        let all = units.clone();
        let mut record = record("ci/1", "x", "c", Verdict::ProductFailure);
        record.units = units;
        let before = serde_json::to_string(&record).unwrap().len();
        let seconds: f64 = all.iter().filter_map(|unit| unit.seconds).sum();
        record.keep_passing_small();

        let after = serde_json::to_string(&record).unwrap().len();
        assert!(after * 3 < before, "{after} of {before} bytes");
        assert_eq!(record.units.len(), SLOWEST_KEPT + 3, "{:?}", record.units);
        assert!(record.units.iter().any(|unit| unit.id.ends_with("::red")));
        assert!(record.units.iter().any(|unit| unit.id == "said"));
        assert!(record.units.iter().any(|unit| unit.id == "future"));
        let slowest = record
            .units
            .iter()
            .filter(|unit| unit.verdict == Verdict::Pass && unit.reason.is_none())
            .filter_map(|unit| unit.seconds)
            .fold(f64::INFINITY, f64::min);
        assert!((slowest - 258.0 / 4.0).abs() < 1e-9, "{slowest}");
        for unit in &all {
            assert!(record.ran(&unit.id), "{}", unit.id);
        }
        assert!(!record.ran("tests/test_a.py::TestA::t290"));
        assert!(!record.ran("tests/test_a.py::TestA::"));
        assert_eq!(record.unit_count(), all.len());
        assert!((record.unit_seconds() - seconds).abs() < 1e-6, "{seconds}");
        let passed = &record.unknown[PASSED];
        assert_eq!(
            passed["ids"]["pkg/"].as_array().unwrap().len(),
            6,
            "{passed}"
        );
        assert_eq!(passed["ids"][""], serde_json::json!(["whole"]), "{passed}");

        // Read back from its JSON, it is the same record and signs the same bytes.
        let read: EvidenceRecord =
            serde_json::from_str(&serde_json::to_string(&record).unwrap()).unwrap();
        assert_eq!(read, record);
        assert_eq!(read.signing_payload(), record.signing_payload());
        let mut again = read.clone();
        again.keep_passing_small();
        assert_eq!(again, read, "a record made small is left as is");
    }

    /// A record of up to [`COMPACT_ABOVE`] units keeps every unit as it was.
    #[test]
    fn a_small_record_keeps_every_unit_whole() {
        let ids: Vec<String> = (0..COMPACT_ABOVE).map(|at| format!("t{at}")).collect();
        let pairs: Vec<(&str, Verdict)> =
            ids.iter().map(|id| (id.as_str(), Verdict::Pass)).collect();
        let mut record = with_units(record("ci/1", "x", "c", Verdict::Pass), &pairs);
        let whole = record.clone();
        record.keep_passing_small();
        assert_eq!(record, whole);
        assert_eq!(record.unit_count(), COMPACT_ABOVE);
        assert!(record.ran("t0") && !record.ran("t-1"));
    }

    /// G7: a record stands for a new run only when every recorded input matches the key; each
    /// field alone, changed, stops the reuse.
    #[test]
    fn a_record_is_reusable_only_when_every_recorded_input_matches() {
        type Change = fn(&mut EvidenceRecord);
        let fixtures = vec!["data@sha256:aa".to_owned()];
        let mut base = record("ci/1", "x", "c", Verdict::Pass);
        base.policy_provenance = Some("bay".to_owned());
        base.inputs = EvidenceRecord::inputs_for(&fixtures);
        let key = super::ReuseKey {
            tree: "t",
            base_tree: "b",
            policy_revision: 1,
            policy_provenance: "bay",
            fixtures: &fixtures,
        };
        assert_eq!(super::reusable(std::slice::from_ref(&base), &key).len(), 1);
        let changes: [(&str, Change); 8] = [
            ("another tree", |r| r.subject.tree = "u".to_owned()),
            ("another base", |r| r.subject.base_tree = "a".to_owned()),
            ("another revision", |r| r.policy_revision = 2),
            ("outside_bay", |r| {
                r.policy_provenance = Some("outside_bay".to_owned());
            }),
            ("no provenance", |r| r.policy_provenance = None),
            ("no fixtures", |r| r.inputs = None),
            ("another fixture", |r| {
                r.inputs = Some(serde_json::json!({"fixtures": ["data@sha256:bb"]}));
            }),
            ("an input bay cannot compare", |r| {
                r.inputs = Some(serde_json::json!({"fixtures": ["data@sha256:aa"], "net": 1}));
            }),
        ];
        for (what, change) in changes {
            let mut other = base.clone();
            change(&mut other);
            assert!(super::reusable(&[other], &key).is_empty(), "{what}");
        }
    }

    /// A record whose `inputs` has a shape this version cannot read still parses (the note
    /// stays readable) and keeps its signed bytes, but its fixtures are unknown.
    #[test]
    fn inputs_of_another_shape_leave_the_note_readable_and_the_fixtures_unknown() {
        let mut value = serde_json::to_value(record("ci/1", "x", "c", Verdict::Pass)).unwrap();
        for inputs in [
            serde_json::json!({"fixtures": [{"name": "data", "digest": "sha256:aa"}]}),
            serde_json::json!({"fixtures": "data@sha256:aa"}),
            serde_json::json!(["data@sha256:aa"]),
        ] {
            value["inputs"] = inputs.clone();
            let read: Vec<EvidenceRecord> =
                serde_json::from_value(serde_json::json!([value])).unwrap();
            assert_eq!(read[0].inputs.as_ref(), Some(&inputs));
            assert_eq!(read[0].fixtures(), None, "{inputs}");
        }
        let plain = record("ci/1", "x", "c", Verdict::Pass);
        assert_eq!(plain.fixtures(), Some(Vec::new()));
    }

    /// A record is about the tree its subject names: copied onto another tree's note, it does
    /// not count there, so a pass for one tree never answers for another (G7, G29).
    #[test]
    fn a_record_copied_onto_another_trees_note_does_not_count_there() {
        use crate::change::RECORD_IDENTITY;
        let dir = tempfile::TempDir::new().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(init.success());
        let git = crate::git::Git::new(dir.path());
        let blob = git
            .run_with(&["hash-object", "-w", "--stdin"], &[], Some(b"x\n"))
            .unwrap();
        let entry = format!("100644 blob {}\tx\n", blob.trim());
        let one = git.run_with(&["mktree"], &[], Some(b"")).unwrap();
        let two = git
            .run_with(&["mktree"], &[], Some(entry.as_bytes()))
            .unwrap();
        let (one, two) = (one.trim(), two.trim());
        let mut passed = record("ci/1", "x", "c", Verdict::Pass);
        passed.subject.tree = one.to_owned();
        super::append(&git, "ci", &passed).unwrap();
        git.run_with(
            &[
                "notes",
                "--ref=refs/notes/bay/evidence/ci",
                "copy",
                one,
                two,
            ],
            RECORD_IDENTITY,
            None,
        )
        .unwrap();
        assert_eq!(super::producer_records(&git, "ci", two).unwrap().len(), 1);
        assert_eq!(super::records_for(&git, one).unwrap(), vec![passed]);
        assert_eq!(super::records_for(&git, two).unwrap(), Vec::new());
    }

    /// G1286: a reader that asks which checks failed parses the notes of a tree only when one of
    /// them names a failure, and then reads every record on it.
    ///
    /// Mutants: `notes_on` ignores `naming` (the damaged note is parsed); it asks whether the
    /// first producer's note alone names it (the failure is lost).
    #[test]
    fn a_read_of_failures_parses_no_note_of_a_tree_where_all_passed() {
        use crate::change::RECORD_IDENTITY;
        let dir = tempfile::TempDir::new().unwrap();
        let git = crate::git::Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        let blob = git
            .run_with(&["hash-object", "-w", "--stdin"], &[], Some(b"x\n"))
            .unwrap();
        let entry = format!("100644 blob {}\tx\n", blob.trim());
        let one = git.run_with(&["mktree"], &[], Some(b"")).unwrap();
        let two = git
            .run_with(&["mktree"], &[], Some(entry.as_bytes()))
            .unwrap();
        let (one, two) = (one.trim(), two.trim());
        let on = |id: &str, tree: &str, verdict: Verdict| {
            let mut made = record(id, "x", "c", verdict);
            made.subject.tree = tree.to_owned();
            made.producer.name = id.split('/').next().unwrap().to_owned();
            made
        };
        let passed = on("a/1", two, Verdict::Pass);
        let failed = on("b/1", two, Verdict::ProductFailure);
        super::append(&git, "a", &passed).unwrap();
        super::append(&git, "b", &failed).unwrap();
        git.run_with(
            &[
                "notes",
                "--ref=refs/notes/bay/evidence/a",
                "add",
                "-m",
                "damaged",
                one,
            ],
            RECORD_IDENTITY,
            None,
        )
        .unwrap();
        super::records_for(&git, one).expect_err("the damaged note is no list of records");

        let read = super::records_where_failed(&git, &[one, two]).unwrap();

        assert_eq!(read, [Vec::new(), vec![passed, failed]]);
    }

    /// A note is one line of compact JSON, and a note an older bay wrote pretty
    /// still reads.
    ///
    /// Mutant: `append` writes `to_string_pretty` (the note spans lines).
    #[test]
    fn a_note_is_one_line_of_json_and_a_pretty_one_still_reads() {
        use crate::change::RECORD_IDENTITY;
        let dir = tempfile::TempDir::new().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(init.success());
        let git = crate::git::Git::new(dir.path());
        let tree = git.run_with(&["mktree"], &[], Some(b"")).unwrap();
        let tree = tree.trim();
        let mut first = record("ci/1", "x", "c", Verdict::Pass);
        first.subject.tree = tree.to_owned();
        let mut second = record("ci/2", "x", "c", Verdict::Pass);
        second.subject.tree = tree.to_owned();
        super::append(&git, "ci", &first).unwrap();
        super::append(&git, "ci", &second).unwrap();
        let note = git
            .run(&["notes", "--ref=refs/notes/bay/evidence/ci", "show", tree])
            .unwrap();
        assert_eq!(note.trim_end().lines().count(), 1, "{note}");
        let both = vec![first, second];
        assert_eq!(super::producer_records(&git, "ci", tree).unwrap(), both);
        let pretty = serde_json::to_string_pretty(&both).unwrap() + "\n";
        git.run_with(
            &[
                "notes",
                "--ref=refs/notes/bay/evidence/ci",
                "add",
                "-f",
                "-F",
                "-",
                tree,
            ],
            RECORD_IDENTITY,
            Some(pretty.as_bytes()),
        )
        .unwrap();
        assert_eq!(super::producer_records(&git, "ci", tree).unwrap(), both);
    }
}
