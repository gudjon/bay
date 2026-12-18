//! G1247 (a fleet finding, 2026-12-18: one `bay status` on a repository whose promotion
//! target's line holds 12 merges pushed outside bay read the policy at the parent of each of the
//! 1,478 commits behind them one by one, 2,956 reads, about 3 s). A walk judges the commits behind
//! a merge in one batch: one read names the policy at every landing's parent, the walk reads none
//! of them alone, and each landing is still found as one the merge pushed off the first-parent
//! line. Counted by a `git` wrapper on `PATH` that records the names each batch read
//! takes on its input (G194), with the open reader off (G719), whose names go on its input while
//! it runs.
//!
//! Guards to mutate: in `src/trunkline.rs` `expand`, judge each commit alone again (the
//! `publications` batch back to `.filter(|entry| is_landing(git, signatures, entry))`), and the
//! policy at each landing's parent is read alone; in `src/publish.rs` `verify_publications`,
//! `!signed` to `signed`, and no landing is found behind the merge.

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{AGENT, REGISTRAR, TestBox, check_files, key_line, passing_result, result_json};

const APPROVALS_ONLY: &str = "\n[policy]\nsigning = \"approvals\"\n";

const LANDINGS: usize = 4;

/// A trunk on a bay host under a key registry with `[policy] signing = "approvals"`, with
/// [`LANDINGS`] changes landed through bay, then put behind a merge outside bay whose first parent
/// is the commit before them and whose second parent is the last of them: the host takes it with
/// no hook, as a forge's administrator could. The work repository and the landed commits.
fn trunk() -> (TestBox, PathBuf, Vec<String>) {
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
    let base = test_box.git_bare(&host, &["rev-parse", "refs/heads/main"]);
    let mut landed = Vec::new();
    for n in 0..LANDINGS {
        let started = test_box.bay_ok(&repo, &["start", &format!("CARD-{n}"), "--paths", "src/"]);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        std::fs::write(
            view.join(format!("src/n{n}.rs")),
            format!("fn n{n}() {{}}\n"),
        )
        .unwrap();
        let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(merged["decision"], "merged", "{code}: {merged}");
        landed.push(merged["detail"]["commit"].as_str().unwrap().to_owned());
    }
    let last = landed.last().unwrap();
    test_box.git_ok(&repo, &["fetch", "-q", "origin"]);
    let merge = test_box.git_ok(
        &repo,
        &[
            "commit-tree",
            &format!("{last}^{{tree}}"),
            "-p",
            &base,
            "-p",
            last,
            "-m",
            "Merge the trunk into an old base",
        ],
    );
    test_box.git_ok(&repo, &["update-ref", "refs/outside/merge", &merge]);
    test_box.git_bare(
        &host,
        &[
            "fetch",
            "-q",
            repo.to_str().unwrap(),
            "+refs/outside/merge:refs/heads/main",
        ],
    );
    (test_box, repo, landed)
}

/// The names of each `cat-file` call the wrapper logged.
fn reads(log: &Path) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.split('\x1e')
        .filter(|call| !call.is_empty())
        .map(|call| {
            call.strip_suffix('\x1f')
                .unwrap_or(call)
                .split('\x1f')
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|args| args.iter().any(|arg| arg == "cat-file"))
        .collect()
}

fn not_linear(warnings: &Value) -> Vec<&Value> {
    warnings
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|row| row["code"] == "main_not_linear" || row["kind"] == "main_not_linear")
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn the_landings_behind_a_merge_are_judged_in_one_batch() {
    let (test_box, repo, landed) = trunk();
    let log = test_box.path().join("git-calls.log");
    let log_text = log.display();
    // One record is one write. A batch read's names go on its input, so the wrapper records them
    // as arguments of that call too.
    test_box.wrap_git(&format!(
        "batch=; for arg in \"$@\"; do case \"$arg\" in --batch|--batch-check*) batch=1;; esac; done\n\
         names=; [ -n \"$batch\" ] && names=$(cat)\n\
         record=$(printf '%s\\037' \"$PPID\" \"$@\" $names); printf '%s\\036' \"$record\" >> '{log_text}'\n\
         if [ -n \"$batch\" ]; then {{ [ -z \"$names\" ] || printf '%s\\n' \"$names\"; }} | \"$real\" \"$@\"; exit $?; fi"
    ));
    let (code, status) = result_json(
        test_box
            .bay(&repo)
            .arg("status")
            .env("BAY_TEST_OPEN_READER", "off"),
    );
    assert_eq!(code, 0, "{status}");

    // Each landing is still found behind the merge.
    let warned = not_linear(&status["detail"]["warnings"]);
    assert_eq!(warned.len(), 1, "{status}");
    assert_eq!(warned[0]["merges"], LANDINGS, "{}", warned[0]);

    // One read names the policy at every landing's parent. A check of one known commit (the last
    // landing's own record) may still read its parent alone, but the walk adds no read per landing.
    let policies: Vec<String> = landed
        .iter()
        .map(|commit| format!("{commit}^1:.bay/policy.toml"))
        .collect();
    let reads = reads(&log);
    let naming: Vec<&Vec<String>> = reads
        .iter()
        .filter(|args| args.iter().any(|arg| policies.contains(arg)))
        .collect();
    assert!(
        naming
            .iter()
            .any(|args| policies.iter().all(|policy| args.contains(policy))),
        "no read names every landing's parent policy:\n{naming:#?}"
    );
    let partial = naming
        .iter()
        .filter(|args| !policies.iter().all(|policy| args.contains(policy)))
        .count();
    assert!(
        partial < LANDINGS,
        "{partial} reads named some landings' parent policies, not all:\n{naming:#?}"
    );
}
