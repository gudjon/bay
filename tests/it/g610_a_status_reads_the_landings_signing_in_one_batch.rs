//! G610 (a fleet finding, 2026-10-31: under `[policy] signing = "approvals"` each `bay status`
//! read the policy at the parent of each of 49 landings apart, to judge each one landed through
//! bay, about 2 s). A status reads those policies in one batch, each distinct text once, and
//! still counts every landing through bay. Four landings cost no more single policy reads than
//! one in any one process. G1248: counted by a `git` wrapper on `PATH` that records the names
//! each `cat-file` call reads, on its arguments or its input (G194, G1247), with the open reader
//! off (G719): a read on that reader, or a batch read, takes its names on its input, which a
//! trace of spawn arguments (G171) never sees, so a count of those arguments was 0 for one
//! landing and for four whatever the code did.
//!
//! Guards to mutate: in `src/unattributed.rs` `scan`, judge each landing alone
//! (`published.contains(commit)` back to `is_publication` of the entry), and the single reads
//! grow with the landings (G1248: they did not grow in the count this file made before); in `src/policy.rs`
//! `signing_stated_many`, keep `Signing::All` for each batched text, and the landings no longer
//! count through bay.

// Each landing runs a shell check adapter, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{AGENT, REGISTRAR, TestBox, check_files, key_line, passing_result, result_json};

const APPROVALS_ONLY: &str = "\n[policy]\nsigning = \"approvals\"\n";

/// A trunk on a bay host under a key registry with `[policy] signing = "approvals"`, and
/// `landings` changes landed on it through bay.
fn trunk(landings: usize) -> (TestBox, PathBuf) {
    let test_box = TestBox::new();
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let mut check = check_files("true", &passing_result(1), 1, 60);
    for (path, text) in &mut check {
        if path == ".bay/policy.toml" {
            text.push_str(APPROVALS_ONLY);
        }
    }
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &check);
    let keys = test_box.keys();
    test_box.enroll_files(
        &repo,
        &keys,
        &[
            ("agent", key_line(AGENT, &keys.agent)),
            ("registry", key_line(REGISTRAR, &keys.registry)),
        ],
    );
    for n in 0..landings {
        let started = test_box.bay_ok(&repo, &["start", &format!("CARD-{n}"), "--paths", "src/"]);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        std::fs::write(
            view.join(format!("src/n{n}.rs")),
            format!("fn n{n}() {{}}\n"),
        )
        .unwrap();
        let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(landed["decision"], "merged", "{code}: {landed}");
    }
    (test_box, repo)
}

/// One `bay status` in `repo`, with the open reader off: its `unattributed` rows, how many
/// `cat-file` calls read the policy file of one commit alone in the process that made the most
/// of them, and the most policy files one call read.
fn status(test_box: &TestBox, repo: &Path, name: &str) -> (Value, usize, usize) {
    let log = test_box.path().join(format!("{name}-calls.log"));
    let log_text = log.display();
    // One record is one call: the process that made it, its arguments, then the names a batch
    // read takes on its input.
    test_box.wrap_git(&format!(
        "batch=; for arg in \"$@\"; do case \"$arg\" in --batch|--batch-check*) batch=1;; esac; done\n\
         names=; [ -n \"$batch\" ] && names=$(cat)\n\
         record=$(printf '%s\\037' \"$PPID\" \"$@\" $names); printf '%s\\036' \"$record\" >> '{log_text}'\n\
         if [ -n \"$batch\" ]; then {{ [ -z \"$names\" ] || printf '%s\\n' \"$names\"; }} | \"$real\" \"$@\"; exit $?; fi"
    ));
    let (code, result) = result_json(
        test_box
            .bay(repo)
            .arg("status")
            .env("BAY_TEST_OPEN_READER", "off"),
    );
    assert_eq!(code, 0, "{result}");
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let mut single: BTreeMap<&str, usize> = BTreeMap::new();
    let mut most = 0;
    for call in text.split('\x1e').filter(|call| !call.is_empty()) {
        let mut fields = call.strip_suffix('\x1f').unwrap_or(call).split('\x1f');
        let pid = fields.next().unwrap_or_default();
        let args: Vec<&str> = fields.collect();
        if !args.contains(&"cat-file") {
            continue;
        }
        let policies = args
            .iter()
            .filter(|arg| arg.ends_with(":.bay/policy.toml"))
            .count();
        most = most.max(policies);
        if policies == 1 {
            *single.entry(pid).or_insert(0) += 1;
        }
    }
    let single = single.into_values().max().unwrap_or(0);
    (result["detail"]["unattributed"].clone(), single, most)
}

#[test]
fn four_landings_cost_no_more_single_policy_reads_than_one() {
    let (one_box, one) = trunk(1);
    let (four_box, four) = trunk(4);
    let (_, with_one, _) = status(&one_box, &one, "one");
    let (rows, with_four, batched) = status(&four_box, &four, "four");
    // The wrapper sees the reads: one call names the policy at each of the four landings' parents.
    assert!(
        batched >= 4,
        "no call read the four landings' policies: {batched}"
    );
    assert!(
        with_four <= with_one,
        "four landings read {with_four} policies alone, one read {with_one}"
    );
    assert!(rows["through_bay"].as_u64().unwrap() >= 4, "{rows}");
    assert_eq!(
        rows["count"], 0,
        "a landing through bay counted around it: {rows}"
    );
}
