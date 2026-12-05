//! G1058 (S9 part B): a path an `[[access]]` rule covers changes only by the rule's writers.
//!
//! An `[[access]]` rule of `.bay/policy.toml` names path globs and the actors who may change
//! them. A start whose declared paths a rule covers whole, by an actor the rule does not name, is
//! refused `PATH_NOT_WRITABLE` and adds nothing; the refusal names the path, the rule by its
//! place and globs, its writers and the policy file. A change opened before the rule, or around
//! the start, is blocked `PATH_NOT_WRITABLE` by the runner when its merged tree changes a covered
//! path, and nothing merges. The host refuses a runner-signed merge of such a change, judged by
//! the rules at its parent. A writer's change merges, and the host takes it. A policy with a rule
//! is invalid under `signing = "approvals"`, where it names the approval form instead, and when
//! no rule or approval check covers `.bay/policy.toml`.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/start.rs` `open`: drop the `not_writable` line (the non-writer's start opens a change).
//! - `src/publish.rs` `build_and_check`: drop the `not_writable` line (the runner merges the
//!   non-writer's change; the host refuses its push, so the change is not blocked as named).
//! - `src/hook.rs` `publication`: drop the `self.writable` line (the host takes the forged merge).
//! - `src/policy.rs` `refusing`: drop the writers clause (the writer's change is refused too).
//! - `src/policy.rs` `validate_access`: drop the `Signing::Approvals` refusal, or the `held`
//!   refusal (each invalid policy is taken).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::talk::fresh_key;
use support::{AGENT, EXECUTOR, TestBox, TestKeys, check_files, passing_result, result_json};

/// The actor no rule names.
const BO: &str = "bo";
const RATES: &str = "billing/rates.toml";
/// `.bay/` and `billing/`, each changed only by the agent.
const RULES: &str = "\n[[access]]\npaths = [\".bay/\"]\nwriters = [\"agent\"]\n\n[[access]]\npaths = [\"billing/\"]\nwriters = [\"agent\"]\n";

struct Trunk {
    test_box: TestBox,
    repo: PathBuf,
    keys: TestKeys,
    /// Actor `bo`'s own clone, with `bo`'s agent key.
    bo_box: PathBuf,
}

/// A trunk on a bay host whose policy runs `tests` on every change, with [`RULES`] when
/// `rules`. The registry enrols agent `bo` beside `agent`; the work repository holds the agent,
/// executor and producer keys, and runs the executor.
fn trunk(rules: bool) -> Trunk {
    let test_box = TestBox::new();
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let mut check = check_files("true", &passing_result(1), 1, 60);
    if rules {
        for (path, text) in &mut check {
            if path == ".bay/policy.toml" {
                text.push_str(RULES);
            }
        }
    }
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n"), (RATES, "rate = 1\n")],
        &check,
    );
    let keys = test_box.keys();
    let bo_key = fresh_key(&test_box, BO);
    test_box.enroll_with(&repo, &keys, &keys.executor, &[(BO, bo_key.as_path())]);
    test_box.use_keys(&repo, &keys);
    let bo_box = test_box.clone_of(&host, "bo-box");
    test_box.git_ok(
        &bo_box,
        &["config", "bay.agentKey", bo_key.to_str().unwrap()],
    );
    Trunk {
        test_box,
        repo,
        keys,
        bo_box,
    }
}

impl Trunk {
    /// `bay <args>` as actor `bo` in `dir`.
    fn bo(&self, dir: &Path, args: &[&str]) -> (i32, Value) {
        result_json(self.test_box.bay(dir).env("BAY_ACTOR", BO).args(args))
    }

    /// Starts a change of the agent on `paths`: its view.
    fn start(&self, intent: &str, paths: &str) -> PathBuf {
        let started = self
            .test_box
            .bay_ok(&self.repo, &["start", intent, "--paths", paths]);
        PathBuf::from(started["detail"]["view"].as_str().unwrap())
    }

    /// `bay merge --wait` in `view`, which must merge.
    fn merged(&self, view: &Path) {
        let (code, landed) = result_json(self.test_box.bay(view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{landed}");
        assert_eq!(landed["decision"], "merged", "{landed}");
    }

    /// One executor pass from the work repository: its row for change `id`, if it ran one.
    fn pass(&self, id: &str) -> Option<Value> {
        let ran = self
            .test_box
            .bay_ok(&self.repo, &["runner", "run", "--once"]);
        ran["detail"]["ran"]
            .as_array()
            .unwrap_or_else(|| panic!("no ran rows: {ran}"))
            .iter()
            .find(|row| row["change"] == id)
            .cloned()
    }

    /// The commit the remote's trunk names.
    fn trunk_tip(&self) -> String {
        let listed = self
            .test_box
            .git_ok(&self.repo, &["ls-remote", "origin", "refs/heads/main"]);
        listed.split_whitespace().next().unwrap().to_owned()
    }
}

/// `bo` opens a change on `billing/` while no rule covers it and writes [`RATES`]; then the agent
/// merges [`RULES`] and `bo` asks to merge. Returns the trunk and `bo`'s change id.
fn rules_after_start() -> (Trunk, String) {
    let trunk = trunk(false);
    let (code, started) = trunk.bo(&trunk.bo_box, &["start", "CARD-bo", "--paths", "billing/"]);
    assert_eq!(code, 0, "{started}");
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(RATES), "rate = 3\n").unwrap();
    let rules = trunk.start("CARD-rules", ".bay/");
    let policy = rules.join(".bay/policy.toml");
    let text = std::fs::read_to_string(&policy).unwrap();
    std::fs::write(&policy, format!("{text}{RULES}")).unwrap();
    trunk.merged(&rules);
    let (code, submitted) = trunk.bo(&view, &["merge"]);
    assert_eq!(code, 0, "{submitted}");
    (trunk, id)
}

#[test]
fn a_writer_merges_a_covered_path_and_a_non_writers_start_is_refused_naming_the_rule() {
    let trunk = trunk(true);
    let before = trunk.trunk_tip();
    for (paths, path) in [("billing/", "billing"), (RATES, RATES)] {
        let (code, refused) = trunk.bo(&trunk.bo_box, &["start", "CARD-bo", "--paths", paths]);
        assert_eq!(code, 10, "{refused}");
        assert_eq!(refused["reason"], "PATH_NOT_WRITABLE", "{refused}");
        assert!(refused["change"].is_null(), "nothing was added: {refused}");
        let detail = &refused["detail"];
        assert_eq!(detail["path"], path, "{refused}");
        assert_eq!(
            detail["rule"],
            json!({"index": 2, "paths": ["billing/"]}),
            "{refused}"
        );
        assert_eq!(detail["writers"], json!([AGENT]), "{refused}");
        assert_eq!(detail["actor"], BO, "{refused}");
        assert_eq!(detail["policy"], ".bay/policy.toml", "{refused}");
    }
    // A path no rule covers is open to every actor.
    let (code, opened) = trunk.bo(&trunk.bo_box, &["start", "CARD-src", "--paths", "src/"]);
    assert_eq!(code, 0, "{opened}");

    // The writer's change to the covered path merges, and the host takes it.
    let view = trunk.start("CARD-rates", "billing/");
    std::fs::write(view.join(RATES), "rate = 2\n").unwrap();
    trunk.merged(&view);
    assert_ne!(trunk.trunk_tip(), before, "the writer's change merged");
}

#[test]
fn a_non_writer_who_started_before_the_rule_is_refused_by_the_runner() {
    let (trunk, id) = rules_after_start();
    let before = trunk.trunk_tip();
    let row = trunk.pass(&id).expect("the pass takes bo's change");
    assert_eq!(row["decision"], "blocked", "{row}");
    assert_eq!(row["reason"], "PATH_NOT_WRITABLE", "{row}");
    assert_eq!(row["detail"]["path"], RATES, "{row}");
    assert_eq!(row["detail"]["rule"]["index"], 2, "{row}");
    assert_eq!(row["detail"]["actor"], BO, "{row}");
    assert_eq!(trunk.trunk_tip(), before, "nothing merged");
}

#[test]
fn the_host_refuses_a_runner_signed_merge_of_a_non_writers_change() {
    let (trunk, id) = rules_after_start();
    // The pass refuses the change, and leaves its revision in the work repository.
    trunk.pass(&id).expect("the pass takes bo's change");
    let (test_box, repo) = (&trunk.test_box, &trunk.repo);
    let tip = trunk.trunk_tip();
    let requests = format!("refs/bay/requests/{id}");
    test_box.git_ok(repo, &["fetch", "-q", "origin", "main", &requests]);
    let listed = test_box.git_ok(repo, &["ls-remote", "origin", &requests]);
    let request = listed.split_whitespace().next().unwrap().to_owned();
    let record: Value =
        serde_json::from_str(&test_box.git_ok(repo, &["show", &format!("{request}:request.json")]))
            .unwrap();
    let revision = record["revision"].as_str().unwrap().to_owned();

    // The rules' own merge, made over as a merge of bo's revision onto it and signed by the
    // runner key, as a runner without the rules would make it.
    let field = |key: &str| {
        let value = test_box
            .git_ok(
                repo,
                &[
                    "log",
                    "-1",
                    &format!("--format=%(trailers:key={key},valueonly)"),
                    &tip,
                ],
            )
            .trim()
            .to_owned();
        assert!(!value.is_empty(), "{tip} has no {key}");
        value
    };
    let message = test_box
        .git_ok(repo, &["log", "-1", "--format=%B", &tip])
        .replace(&field("Change-Id"), &id)
        .replace(&field("Revision-Id"), &revision)
        .replace(&field("Request-Id"), &request);
    let merged = test_box.git_ok(repo, &["merge-tree", "--write-tree", &tip, &revision]);
    let tree = merged.lines().next().unwrap().to_owned();
    let forged = signed_commit(test_box, repo, &trunk.keys.executor, &tree, &tip, &message);
    let why = refused(
        test_box,
        repo,
        &[
            &format!("{forged}:refs/heads/main"),
            &format!("{forged}:refs/bay/landed/{id}"),
        ],
    );
    assert!(why.contains("PATH_NOT_WRITABLE"), "{why}");
    assert!(why.contains(RATES), "{why}");
    assert!(why.contains(&format!("{BO}'s")), "{why}");
    assert_eq!(trunk.trunk_tip(), tip, "nothing merged");
}

/// A commit of `tree` on `parent`, signed by `key` as the executor, with `message`.
fn signed_commit(
    test_box: &TestBox,
    repo: &Path,
    key: &Path,
    tree: &str,
    parent: &str,
    message: &str,
) -> String {
    let signing = format!("user.signingkey={}", key.display());
    let user = format!("user.name={EXECUTOR}");
    let out = test_box
        .git(repo)
        .args([
            "-c",
            "gpg.format=ssh",
            "-c",
            signing.as_str(),
            "-c",
            user.as_str(),
            "-c",
            "user.email=x@bay.invalid",
            "commit-tree",
            "-S",
            tree,
            "-p",
            parent,
            "-m",
            message,
        ])
        .env("GIT_AUTHOR_NAME", EXECUTOR)
        .env("GIT_COMMITTER_NAME", EXECUTOR)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Pushes `refspecs` atomically, which the host must refuse: its stderr.
fn refused(test_box: &TestBox, repo: &Path, refspecs: &[&str]) -> String {
    let out = test_box
        .git(repo)
        .args(["push", "--atomic", "origin"])
        .args(refspecs)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "push {refspecs:?} was accepted: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The `POLICY_INVALID` refusal of a change on a trunk whose policy ends with `extra`.
fn invalid(extra: &str) -> Value {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let mut check = check_files("true", &passing_result(1), 1, 60);
    for (path, text) in &mut check {
        if path == ".bay/policy.toml" {
            text.push_str(extra);
        }
    }
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &check);
    let (_, view) = test_box.start_and_edit(&repo);
    let (code, result) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 10, "{result}");
    assert_eq!(result["reason"], "POLICY_INVALID", "{result}");
    result
}

#[test]
fn access_rules_under_approvals_signing_make_the_policy_invalid_and_name_the_approval_form() {
    let result = invalid(&format!("\n[policy]\nsigning = \"approvals\"\n{RULES}"));
    assert!(
        result.to_string().contains("approval [[check]]"),
        "{result}"
    );
}

#[test]
fn access_rules_that_leave_the_policy_file_open_make_the_policy_invalid() {
    let result = invalid("\n[[access]]\npaths = [\"billing/\"]\nwriters = [\"agent\"]\n");
    assert!(
        result.to_string().contains(".bay/policy.toml covered"),
        "{result}"
    );
}
