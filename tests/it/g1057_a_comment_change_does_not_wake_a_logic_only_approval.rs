//! G1057 (S9 part A): a comment change does not wake a `logic_only` approval check.
//!
//! An approval check with `logic_only = true` skips a changed path it covers whose change
//! touches only comments no tool reads and spaces outside strings (`bay::comments`). Such a
//! change lands with no person, and the landing names each such path under
//! `detail.not_required[].comments_only`, so a person can audit what did not ask them. Any other
//! change wakes it: a logic edit on a line that also holds a comment, and any change to a file
//! the lexer does not model (`.md`). A change that wakes it for one path names the comment-only
//! paths beside the ones to approve (`detail.approval.checks[].comments_only`), in the refusal
//! and in `bay status`. An approval holds across a landing that changed a covered file only in
//! comments (G292), and is set aside by one that changed its logic.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/policy.rs` `Policy::unwoken`: `self.logic_changes(entry, changed)` to
//!   `Cow::Borrowed(changed)` (the comment-only change waits).
//! - `src/policy.rs` `Policy::judging`: `if covered.is_empty()` to `if true` (nothing is
//!   comment-only: the comment-only change waits).
//! - `src/publish.rs` `run_policy`: drop `let policy: &policy::Policy = &judged;` (the runner
//!   asks the approval of the comment-only change).
//! - `src/hook.rs` `evidence_passes`: drop the `policy.judging` line (the host refuses the
//!   comment-only landing).
//! - `src/throughput.rs` `carried_approvals`: drop the `entry.is_logic_only()` clause of
//!   `same` (a landing that changed only comments sets the approval aside).
//! - `src/publish.rs` `approval_rows`: drop `row["comments_only"] = json!(comments_only);`.
//! - `src/policy.rs` `Policy::woken_paths`: `&self.logic_changes(entry, changed)` to
//!   `changed` (the row asks approval of the comment-only path too).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::talk::fresh_key;
use support::{
    AGENT, EXECUTOR, PRODUCER, REGISTRAR, TestBox, TestKeys, check_files, key_line, passing_result,
    result_json,
};

const APPROVER: &str = "approver-a";
const CHECK: &str = "billing-approval";
const APPROVAL: &str = "\n[[check]]\nid = \"billing-approval\"\nenvironment = \"people\"\nkind = \"approval\"\nwhen_paths = [\"billing/\"]\nlogic_only = true\n";

const RATES: &str = "billing/rates.rs";
const CALC: &str = "billing/calc.py";
const NOTES: &str = "billing/notes.md";
const RATES_TEXT: &str = "fn rate() -> u32 {\n    1 // one\n}\n";
const CALC_TEXT: &str = "x = 1  # a\n";

struct Trunk {
    test_box: TestBox,
    repo: PathBuf,
    /// The approver's own clone, with `bay.approverName` and `bay.approverKey`.
    approver_box: PathBuf,
}

/// The registry files: the test registry, with `approvers` as the whole approver file.
fn files(keys: &TestKeys, approvers: &str) -> Vec<(&'static str, String)> {
    vec![
        ("agent", key_line(AGENT, &keys.agent)),
        ("runner", key_line(EXECUTOR, &keys.executor)),
        ("producer", key_line(PRODUCER, &keys.producer)),
        ("approver", approvers.to_owned()),
        ("registry", key_line(REGISTRAR, &keys.registry)),
    ]
}

/// A trunk on a bay host whose policy runs `tests` on every change and asks a `logic_only`
/// approval for `billing/`; the registry enrols approver `approver-a`. The work repository
/// holds the agent, executor and producer keys, and runs the executor.
fn trunk() -> Trunk {
    let test_box = TestBox::new();
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let mut check = check_files("true", &passing_result(1), 1, 60);
    for (path, text) in &mut check {
        if path == ".bay/policy.toml" {
            text.push_str(APPROVAL);
        }
    }
    test_box.seed_with_check(
        &repo,
        &[
            ("src/a.rs", "fn a() {}\n"),
            (RATES, RATES_TEXT),
            (CALC, CALC_TEXT),
            (NOTES, "# Notes\n"),
        ],
        &check,
    );
    let keys = test_box.keys();
    let approver_key = fresh_key(&test_box, APPROVER);
    test_box.enroll_files(
        &repo,
        &keys,
        &files(&keys, &key_line(APPROVER, &approver_key)),
    );
    test_box.use_keys(&repo, &keys);
    let approver_box = test_box.clone_of(&host, "approver-box");
    test_box.git_ok(&approver_box, &["config", "bay.approverName", APPROVER]);
    test_box.git_ok(
        &approver_box,
        &["config", "bay.approverKey", approver_key.to_str().unwrap()],
    );
    Trunk {
        test_box,
        repo,
        approver_box,
    }
}

impl Trunk {
    /// Starts a change under `intent` on `billing/` that writes each `(path, text)`. Returns
    /// the change id and its view.
    fn start(&self, intent: &str, writes: &[(&str, &str)]) -> (String, PathBuf) {
        let started = self
            .test_box
            .bay_ok(&self.repo, &["start", intent, "--paths", "billing/"]);
        let id = started["change"].as_str().unwrap().to_owned();
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        for (path, text) in writes {
            std::fs::write(view.join(path), text).unwrap();
        }
        (id, view)
    }

    fn land(&self, view: &Path) -> (i32, Value) {
        result_json(self.test_box.bay(view).args(["merge", "--wait"]))
    }

    /// The approver reads change `id` from its own clone and says yes to candidate `commit`.
    fn approve(&self, id: &str, commit: &str) {
        self.test_box.bay_ok(&self.approver_box, &["status", id]);
        let (code, recorded) = result_json(self.test_box.bay(&self.approver_box).args([
            "evidence",
            "record",
            "--kind",
            "approval",
            "--check",
            CHECK,
            "--verdict",
            "pass",
            "--commit",
            commit,
        ]));
        assert_eq!(code, 0, "{recorded}");
    }

    /// A change writing `writes` held `APPROVAL_PENDING`: its id, its view, and the refusal.
    fn held(&self, intent: &str, writes: &[(&str, &str)]) -> (String, PathBuf, Value) {
        let (id, view) = self.start(intent, writes);
        let (code, waiting) = self.land(&view);
        assert_eq!(code, 10, "{waiting}");
        assert_eq!(waiting["reason"], "APPROVAL_PENDING", "{waiting}");
        (id, view, waiting)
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

/// The candidate commit an `APPROVAL_PENDING` refusal names, after checking its one row is
/// `billing-approval`, pending.
fn pending_candidate(result: &Value) -> String {
    assert_eq!(result["reason"], "APPROVAL_PENDING", "{result}");
    let approval = &result["detail"]["approval"];
    assert_eq!(approval["checks"][0]["check"], CHECK, "{result}");
    assert_eq!(approval["checks"][0]["state"], "pending", "{result}");
    approval["commit"].as_str().unwrap().to_owned()
}

#[test]
fn a_comment_change_to_a_gated_file_lands_with_no_approval_and_names_the_path() {
    let trunk = trunk();
    let before = trunk.trunk_tip();
    let (_, view) = trunk.start(
        "CARD-comment",
        &[(RATES, "fn rate() -> u32 {\n    1   // the rate\n}\n")],
    );
    let (code, landed) = trunk.land(&view);
    assert_eq!(code, 0, "{landed}");
    assert_eq!(landed["decision"], "merged", "{landed}");
    assert_ne!(trunk.trunk_tip(), before, "the comment change landed");
    let skipped = landed["detail"]["not_required"]
        .as_array()
        .unwrap_or_else(|| panic!("no not_required rows: {landed}"));
    let row = skipped
        .iter()
        .find(|row| row["check"] == CHECK)
        .unwrap_or_else(|| panic!("the approval is not named as not required: {landed}"));
    assert_eq!(row["comments_only"], json!([RATES]), "{landed}");
    assert!(
        row["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("logic_only")),
        "{landed}"
    );
}

#[test]
fn a_logic_edit_on_a_line_with_a_comment_waits() {
    let trunk = trunk();
    let (_, _, waiting) = trunk.held("CARD-calc", &[(CALC, "x = 2  # a\n")]);
    pending_candidate(&waiting);
    let row = &waiting["detail"]["approval"]["checks"][0];
    assert_eq!(row["paths"], json!([CALC]), "{waiting}");
    assert!(row["comments_only"].is_null(), "{waiting}");
}

#[test]
fn a_change_to_a_file_the_lexer_does_not_model_waits() {
    let trunk = trunk();
    let (_, _, waiting) = trunk.held("CARD-notes", &[(NOTES, "# Notes\n<!-- a note -->\n")]);
    pending_candidate(&waiting);
    let row = &waiting["detail"]["approval"]["checks"][0];
    assert_eq!(row["paths"], json!([NOTES]), "{waiting}");
}

#[test]
fn a_woken_approval_names_the_comment_only_paths_beside_the_ones_to_approve() {
    let trunk = trunk();
    let (id, _, waiting) = trunk.held(
        "CARD-both",
        &[
            (RATES, "fn rate() -> u32 {\n    1 // the rate\n}\n"),
            (CALC, "x = 2  # a\n"),
        ],
    );
    let candidate = pending_candidate(&waiting);
    let row = &waiting["detail"]["approval"]["checks"][0];
    assert_eq!(row["paths"], json!([CALC]), "{waiting}");
    assert_eq!(row["comments_only"], json!([RATES]), "{waiting}");

    // `bay status` says the same.
    let status = trunk.test_box.bay_ok(&trunk.repo, &["status", &id]);
    let approval = &status["detail"]["changes"][0]["operation"]["approval"];
    assert_eq!(approval["commit"], candidate.as_str(), "{status}");
    assert_eq!(approval["checks"][0]["paths"], json!([CALC]), "{status}");
    assert_eq!(
        approval["checks"][0]["comments_only"],
        json!([RATES]),
        "{status}"
    );
}

#[test]
fn an_approval_holds_across_a_comment_change_and_not_across_a_logic_change() {
    let trunk = trunk();
    let (first, _, waiting) = trunk.held(
        "CARD-rates",
        &[(RATES, "fn rate() -> u32 {\n    2 // one\n}\n")],
    );
    let approved = pending_candidate(&waiting);
    trunk.approve(&first, &approved);

    // A change that edits only a comment of another gated file lands with no approval.
    let (_, comment) = trunk.start("CARD-comment", &[(CALC, "x = 1  # the base\n")]);
    let (code, landed) = trunk.land(&comment);
    assert_eq!(code, 0, "{landed}");

    // The approval holds: the pass rebuilds the change on the new trunk and lands it.
    let row = trunk
        .pass(&first)
        .expect("the pass asks the waiting change again");
    assert_eq!(row["decision"], "merged", "{row}");
    let carried = &row["detail"]["carried_approvals"][0];
    assert_eq!(carried["check"], CHECK, "{row}");
    assert_eq!(carried["commit"], approved.as_str(), "{row}");
    assert_ne!(trunk.trunk_tip(), approved, "a new candidate landed");

    // A second approved change, then a landing that changes the logic of a gated file.
    let (second, _, waiting) = trunk.held(
        "CARD-rates-again",
        &[(RATES, "fn rate() -> u32 {\n    3 // one\n}\n")],
    );
    let approved = pending_candidate(&waiting);
    trunk.approve(&second, &approved);
    let (calc, calc_view, waiting) = trunk.held("CARD-calc", &[(CALC, "x = 5  # the base\n")]);
    trunk.approve(&calc, &pending_candidate(&waiting));
    let (code, landed) = trunk.land(&calc_view);
    assert_eq!(code, 0, "{landed}");
    let moved = trunk.trunk_tip();

    // The approval is set aside, and the path whose logic changed is named.
    let row = trunk
        .pass(&second)
        .expect("the pass asks the waiting change again");
    assert_eq!(row["decision"], "blocked", "{row}");
    assert_ne!(pending_candidate(&row), approved, "{row}");
    assert_eq!(
        trunk.trunk_tip(),
        moved,
        "nothing landed on the old approval"
    );
    assert_eq!(
        row["detail"]["approval"]["checks"][0]["set_aside"][0]["paths"],
        json!([CALC]),
        "{row}"
    );
}
