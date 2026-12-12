//! G1151 (a queue read, 2026-12-12: five changes main held still named an operation queued or
//! submitted, for 19 to 33 days). Three were `ready` beside a published operation, a revision
//! an older bay requested after the landing; two were `landed`, their landed operation put back
//! to `admitted` by a later write of a runner that had not seen the landing. No visit runs an
//! operation of an ended change, and no retention cut takes a record whose newest operation is not
//! terminal, so every reader listed them as waiting for weeks. An idle runner pass now ends such a
//! change for good once main holds its publication.
//!
//! Guards to mutate: in `src/executor.rs` `pass`, the loop over the `left_waiting` chains dropped
//! (the operations stay waiting); in `src/publish.rs` `end_left`, the operation whose last attempt
//! main published left as it was (it stays `admitted`), or every other operation refused (the
//! revision main holds reads `failed`).

#![cfg(unix)]

use std::path::Path;

use crate::support;

use serde_json::Value;
use support::{TestBox, result_json, unchecked_files};

/// Writes `record` as the newest state of change `id`, dated 2023, at the remote too.
fn put_back(
    test_box: &TestBox,
    repo: &Path,
    id: &str,
    edit: impl FnOnce(&mut bay::change::ChangeRecord),
) {
    let name = format!("refs/bay/changes/{id}");
    test_box.git_ok(repo, &["fetch", "-q", "origin", &format!("+{name}:{name}")]);
    let handle = bay::repo::Repo::open(repo).unwrap();
    let chain = bay::change::Chain::new(&handle.git);
    let (head, mut record) = chain.read(id).unwrap();
    edit(&mut record);
    let draft = chain.latest_draft(id).unwrap();
    let state = chain
        .append(&head, &record, &draft, "put back on the line")
        .unwrap();
    // Older than a landing under way: the record stood for weeks.
    let tree = test_box.git_ok(repo, &["rev-parse", &format!("{state}^{{tree}}")]);
    let parents = test_box.git_ok(repo, &["show", "-s", "--format=%P", &state]);
    let message = test_box.git_ok(repo, &["show", "-s", "--format=%B", &state]);
    let mut args = vec!["commit-tree".to_owned(), tree];
    for parent in parents.split_whitespace() {
        args.extend(["-p".to_owned(), parent.to_owned()]);
    }
    args.extend(["-m".to_owned(), message]);
    let out = test_box
        .git(repo)
        .env("GIT_COMMITTER_DATE", "@1700000000 +0000")
        .args(&args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let aged = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    test_box.git_ok(repo, &["update-ref", &name, &aged]);
    test_box.git_ok(
        repo,
        &["push", "-q", "-f", "origin", &format!("{aged}:{name}")],
    );
}

/// The record of change `id` at the remote.
fn record_of(test_box: &TestBox, remote: &Path, id: &str) -> Value {
    let text = test_box.git_bare(
        remote,
        &["show", &format!("refs/bay/changes/{id}:change.json")],
    );
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{error}: {text}"))
}

/// Each operation of `record`, as its state and its outcome.
fn states(record: &Value) -> Vec<(String, String)> {
    record["operations"]
        .as_array()
        .unwrap_or_else(|| panic!("{record}"))
        .iter()
        .map(|op| {
            (
                op["state"].as_str().unwrap_or_default().to_owned(),
                op["outcome"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

/// `list` as owned pairs.
fn pairs(list: [(&str, &str); 3]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

#[test]
fn a_change_main_holds_with_an_operation_left_waiting_ends_on_an_idle_pass() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let seed = test_box.git_ok(&repo, &["rev-parse", "HEAD"]);
    let (reopened, view) = test_box.start_and_edit(&repo);
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    let reopened_at = test_box.git_bare(&remote, &["rev-parse", "main"]);
    let (put, view) = test_box.start_and_edit(&repo);
    std::fs::write(view.join("src/new.rs"), "fn newer() {}\n").unwrap();
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    let put_at = test_box.git_bare(&remote, &["rev-parse", "main"]);

    // GIVEN a landed change set back to ready, with its revision and another requested again
    put_back(&test_box, &repo, &reopened, |record| {
        record.state = bay::change::ChangeState::Ready;
        let first = record.operations[0].clone();
        let mut again = first.clone();
        again.op_id = format!("{}.2", record.id);
        again.state = bay::change::OpState::Submitted;
        again.attempts.clear();
        let mut other = again.clone();
        other.op_id = format!("{}.3", record.id);
        other.revision.clone_from(&seed);
        other.state = bay::change::OpState::Admitted;
        other.outcome = Some("QUEUED".to_owned());
        record.operations.extend([again, other]);
    });
    // AND a landed change whose landed operation a later write put back to admitted
    put_back(&test_box, &repo, &put, |record| {
        let op = record.operations.last_mut().unwrap();
        op.state = bay::change::OpState::Admitted;
        op.outcome = Some("QUEUED".to_owned());
    });
    let read = |id: &str| record_of(&test_box, &remote, id);
    assert_eq!(read(&reopened)["state"], "ready");
    assert_eq!(read(&put)["operations"][0]["state"], "admitted");

    // WHEN a runner makes an idle pass
    let executor = test_box.clone_of(&remote, "executor");
    let ran = test_box.bay_ok(&executor, &["runner", "run", "--once"]);

    // THEN the pass names each change ended, at main's publication of it
    let rows = ran["detail"]["ran"].as_array().cloned().unwrap_or_default();
    let ended = |id: &str| -> Vec<Value> {
        rows.iter()
            .filter(|row| row["change"] == id && row.get("ended_left").is_some())
            .cloned()
            .collect()
    };
    assert_eq!(
        ended(&reopened),
        [serde_json::json!({"change": reopened, "ended_left": reopened_at})],
        "{ran}"
    );
    assert_eq!(
        ended(&put),
        [serde_json::json!({"change": put, "ended_left": put_at})],
        "{ran}"
    );

    // AND the reopened change is landed: the revision main holds has no effect, the other refused
    let record = read(&reopened);
    assert_eq!(record["state"], "landed", "{record}");
    assert_eq!(
        states(&record),
        pairs([
            ("published", ""),
            ("no_effect", "no_effect"),
            ("failed", "CHANGE_ALREADY_MERGED"),
        ]),
        "{record}"
    );

    // AND the operation put back is published again
    let record = read(&put);
    assert_eq!(record["state"], "landed", "{record}");
    assert_eq!(
        states(&record),
        [("published".to_owned(), String::new())],
        "{record}"
    );

    // AND the next pass leaves both as they are
    let tips = [&reopened, &put]
        .map(|id| test_box.git_bare(&remote, &["rev-parse", &format!("refs/bay/changes/{id}")]));
    let again = test_box.bay_ok(&executor, &["runner", "run", "--once"]);
    assert!(!again.to_string().contains("ended_left"), "{again}");
    let now = [&reopened, &put]
        .map(|id| test_box.git_bare(&remote, &["rev-parse", &format!("refs/bay/changes/{id}")]));
    assert_eq!(now, tips);
}
