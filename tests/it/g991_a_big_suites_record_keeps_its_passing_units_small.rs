//! BACKLOG 409 (a fleet finding, 2026-11-29: one failing record of a big suite held all 13,334
//! of its units, 2.26 MB, and every store fetches it): a record with more units than
//! `COMPACT_ABOVE` keeps its plain passing units in `passed`, all but the slowest, signed as
//! written; `bay status` still sums every unit's time.

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use bay::evidence::{self, EvidenceRecord};
use support::{PRODUCER, TestBox, check_files, result_json};

/// A check result with 300 passing units: unit `i` takes `i + 0.25` seconds.
const BIG_RESULT: &str = r#"printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"discovered":300,"selected":300,"completed":300},"checks":[' "$commit" "$tree"
i=0
while [ $i -lt 300 ]; do
  [ $i -gt 0 ] && printf ','
  printf '{"id":"tests/test_a.py::TestA::t%d","verdict":"pass","seconds":%d.25}' $i $i
  i=$((i + 1))
done
printf ']}'"#;

#[test]
fn a_big_suites_record_keeps_its_passing_units_small() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", BIG_RESULT, 1, 60),
    );
    let keys = test_box.keys();
    test_box.enroll(&repo, &keys);
    test_box.use_keys(&repo, &keys);
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");

    let commit = landed["detail"]["commit"].as_str().unwrap();
    let tree = test_box.git_ok(&repo, &["rev-parse", &format!("{commit}^{{tree}}")]);
    let note = test_box.git_ok(
        &repo,
        &[
            "notes",
            &format!("--ref=refs/notes/bay/evidence/{PRODUCER}"),
            "show",
            &tree,
        ],
    );
    let records: Vec<serde_json::Value> = serde_json::from_str(&note).unwrap();
    let [json] = records.as_slice() else {
        panic!("one record on the landed tree: {note}");
    };
    let units = json["units"].as_array().unwrap();
    assert_eq!(units.len(), evidence::SLOWEST_KEPT, "{note}");
    assert!(
        units.iter().all(|unit| unit["seconds"]
            .as_f64()
            .is_some_and(|seconds| seconds >= 268.0)),
        "the slowest stay whole: {note}"
    );
    let passed = &json[evidence::PASSED];
    assert_eq!(
        passed["ids"]["tests/test_a.py::TestA::"]
            .as_array()
            .map(Vec::len),
        Some(268),
        "{note}"
    );
    assert_eq!(passed["ids"]["tests/test_a.py::TestA::"][0], "t0", "{note}");
    assert_eq!(passed["seconds"], 35845.0, "{note}");

    let record: EvidenceRecord = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(record.unit_count(), 300);
    assert!(record.ran("tests/test_a.py::TestA::t0") && record.ran("tests/test_a.py::TestA::t299"));
    let producers = repo
        .join(".git/bay/registry")
        .join(test_box.git_ok(&repo, &["rev-parse", "refs/bay/registry"]))
        .join("producer");
    assert!(record.verifies(&producers), "the small form is signed");
    let mut altered = json.clone();
    altered[evidence::PASSED]["ids"]["tests/test_a.py::TestA::"][0] = serde_json::json!("t9999");
    let altered: EvidenceRecord = serde_json::from_value(altered).unwrap();
    assert!(
        !altered.verifies(&producers),
        "a changed passing id breaks the signature"
    );

    let status = test_box.bay_ok(&repo, &["status", &id]);
    let change = &status["detail"]["changes"][0];
    assert_eq!(
        change["operation"]["cost"]["unit_seconds"], 44925.0,
        "every unit's time is summed: {change}"
    );
}
