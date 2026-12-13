//! G1173 (a fleet finding, 2026-12-13: one remote held about 440 refs of 198 changes that ended
//! over a week before, and no pass moved them). Retention now cuts a change that ended with no
//! effect, and a landed change whose record names no published commit (as `end_left` and older
//! runners wrote them), since its chain head. A runner moves the claim of each such change, and of
//! a landed change whose landed claim is neither on the host nor in its shard (a push before G1069
//! lost 159), as G1110 moves an abandoned change's claim: the claim first, its chain on a later
//! pass. The host's hook takes those cuts and deletes only for a change that ended and was cut.
//!
//! Guards to mutate: in `src/compact.rs`, `candidates` leaving a landed change's claim whose
//! landed claim is gone (the claim and its chain stay), `names_of` leaving out the claim of a
//! change with no effect (the claim stays); in `src/publish.rs`, `retention_due` leaving out a
//! landed change whose record names no published commit (it is never cut); in `src/hook.rs`,
//! `Judge::cut_unlanded` taking no landed change (the host refuses the claim's delete), or taking
//! one not cut (the claim of a change retention has not cut is deleted).

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::shards::{blob, forge, index, path, push};
use support::{TestBox, TestKeys, check_files, passing_result, result_json};

/// A host whose retention window is `window` seconds (by default when `None`), with no ref
/// budget, and an agent's clone of it with enrolled keys.
fn host_and_repo(test_box: &TestBox, window: Option<u64>) -> (PathBuf, PathBuf, TestKeys) {
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let mut files = check_files("true", &passing_result(1), 1, 60);
    if let Some(window) = window {
        files.push((
            ".bay/config.toml".to_owned(),
            format!("[retention]\nwindow_s = {window}\n"),
        ));
    }
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let keys = test_box.keys();
    test_box.enroll(&repo, &keys);
    test_box.use_keys(&repo, &keys);
    (host, repo, keys)
}

/// A change of intent `reference` started in `repo` that writes `src/new.rs`: its id, its claim
/// and its view.
fn started(test_box: &TestBox, repo: &Path, reference: &str) -> (String, String, PathBuf) {
    let started = test_box.bay_ok(repo, &["start", reference, "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let intent = started["detail"]["intent"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join("src/new.rs"), "fn new() {}\n").unwrap();
    (id, intent, view)
}

/// The change of `view` submitted and waited on until it ended: its result.
fn merged(test_box: &TestBox, view: &Path) -> Value {
    let (code, merged) = result_json(test_box.bay(view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    merged
}

/// The landed claim of the claim `intent`.
fn landed_claim(intent: &str) -> String {
    intent.replace("refs/bay/intent/", "refs/bay/landed-intent/")
}

/// The refs of `names` that `host` holds.
fn held(test_box: &TestBox, host: &Path, names: &[String]) -> Vec<String> {
    let listed = test_box.git_bare(host, &["for-each-ref", "--format=%(refname)", "refs/bay/"]);
    names
        .iter()
        .filter(|name| listed.lines().any(|line| line == name.as_str()))
        .cloned()
        .collect()
}

/// Runner passes in `executor` until `host` holds none of `names`, at most 12, none reporting
/// an error.
fn compact_away(test_box: &TestBox, host: &Path, executor: &Path, names: &[String]) {
    for _ in 0..12 {
        if held(test_box, host, names).is_empty() {
            return;
        }
        let ran = test_box.bay_ok(executor, &["runner", "run", "--once"]);
        for entry in ran["detail"]["ran"].as_array().into_iter().flatten() {
            assert!(entry.get("error").is_none(), "{ran}");
        }
    }
    assert_eq!(held(test_box, host, names), Vec::<String>::new());
}

/// Runner passes in a runner's clone of `host` until the claim `intent` moved, then until none of
/// `names` is left: the claim moves first, as the chain of its change waits for a later pass, and
/// its shard records it at the commit it named.
fn claim_then_chain(
    test_box: &TestBox,
    (host, keys): (&Path, &TestKeys),
    intent: &str,
    names: &[String],
) {
    let claimed = test_box.git_bare(host, &["rev-parse", intent]);
    let executor = test_box.clone_of(host, "executor");
    test_box.use_keys(&executor, keys);
    compact_away(test_box, host, &executor, &[intent.to_owned()]);
    let chain = &names[0];
    assert!(
        held(test_box, host, names).contains(chain),
        "{chain} moved with its claim"
    );
    compact_away(test_box, host, &executor, names);
    let at = format!("{}:{}", index(intent), path(intent));
    assert_eq!(test_box.git_bare(host, &["show", &at]), claimed, "{at}");
}

/// A start of `reference` in a fresh store of `host`, which claims the generation after
/// `intent`'s, as the host takes it.
fn next_generation(
    test_box: &TestBox,
    (host, keys): (&Path, &TestKeys),
    reference: &str,
    intent: &str,
) {
    let fresh = test_box.clone_of(host, "fresh");
    test_box.use_keys(&fresh, keys);
    let (code, next) = result_json(
        test_box
            .bay(&fresh)
            .args(["start", reference, "--paths", "src/"]),
    );
    assert_eq!(code, 0, "{next}");
    assert_eq!(
        next["detail"]["intent"].as_str(),
        Some(format!("{}/2", intent.strip_suffix("/1").unwrap()).as_str()),
        "{next}"
    );
}

/// Writes change `id`'s newest state in `repo` again naming no published commit, dated 2023, as
/// `end_left` and older runners wrote a landed change, and sets the host's chain to it by a fetch
/// of the host's own, so no hook judges it.
fn unpublished(test_box: &TestBox, (repo, host): (&Path, &Path), id: &str) {
    let name = format!("refs/bay/changes/{id}");
    test_box.git_ok(repo, &["fetch", "-q", "origin", &format!("+{name}:{name}")]);
    let handle = bay::repo::Repo::open(repo).unwrap();
    let chain = bay::change::Chain::new(&handle.git);
    let (head, mut record) = chain.read(id).unwrap();
    assert_eq!(record.state, bay::change::ChangeState::Landed, "{id}");
    for op in &mut record.operations {
        op.attempts.clear();
    }
    let draft = chain.latest_draft(id).unwrap();
    let state = chain
        .append(&head, &record, &draft, "landed: no publication named")
        .unwrap();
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
    let from = repo.to_str().unwrap();
    test_box.git_bare(host, &["fetch", "-q", from, &format!("+{name}:{name}")]);
}

#[test]
fn a_cut_landed_change_whose_landed_claim_was_lost_moves_its_claim_then_its_chain() {
    let test_box = TestBox::new();
    let (host, repo, keys) = host_and_repo(&test_box, Some(0));
    // GIVEN a merged change whose landed claim the host lost unrecorded
    let (id, intent, view) = started(&test_box, &repo, "LOST-1");
    merged(&test_box, &view);
    test_box.git_bare(&host, &["update-ref", "-d", &landed_claim(&intent)]);
    let names = [
        format!("refs/bay/changes/{id}"),
        format!("refs/bay/requests/{id}"),
        format!("refs/bay/landed/{id}"),
        intent.clone(),
    ];
    assert_eq!(held(&test_box, &host, &names), names);

    // WHEN retention cuts it and runners pass, THEN its claim moves, then its chain
    claim_then_chain(&test_box, (&host, &keys), &intent, &names);
    // AND a fresh store's start of its intent claims the next generation
    next_generation(&test_box, (&host, &keys), "LOST-1", &intent);
}

#[test]
fn a_change_with_no_effect_is_cut_and_moves_its_claim_then_its_chain() {
    let test_box = TestBox::new();
    let (host, repo, keys) = host_and_repo(&test_box, Some(0));
    // GIVEN a change that ended with no effect, as another landed its bytes first
    let (_, _, first) = started(&test_box, &repo, "SAME-1");
    let (id, intent, second) = started(&test_box, &repo, "SAME-2");
    merged(&test_box, &first);
    let ended = merged(&test_box, &second);
    assert_eq!(ended["state"], "no_effect", "{ended}");
    let names = [
        format!("refs/bay/changes/{id}"),
        format!("refs/bay/requests/{id}"),
        intent.clone(),
    ];
    assert_eq!(held(&test_box, &host, &names), names);

    // WHEN retention cuts it and runners pass, THEN its claim moves, then its chain
    claim_then_chain(&test_box, (&host, &keys), &intent, &names);
    // AND a fresh store's start of its intent claims the next generation
    next_generation(&test_box, (&host, &keys), "SAME-2", &intent);
}

#[test]
fn a_landed_change_whose_record_names_no_publication_is_cut_and_its_refs_move() {
    let test_box = TestBox::new();
    let (host, repo, keys) = host_and_repo(&test_box, None);
    // GIVEN a merged change whose record names no published commit, older than the window, with
    // no landed marker and no landed claim on the host
    let (id, intent, view) = started(&test_box, &repo, "BARE-1");
    merged(&test_box, &view);
    unpublished(&test_box, (&repo, &host), &id);
    for name in [format!("refs/bay/landed/{id}"), landed_claim(&intent)] {
        test_box.git_bare(&host, &["update-ref", "-d", &name]);
    }
    let names = [
        format!("refs/bay/changes/{id}"),
        format!("refs/bay/requests/{id}"),
        intent.clone(),
    ];
    assert_eq!(held(&test_box, &host, &names), names);

    // WHEN runners pass, THEN retention cuts it, and its claim moves, then its chain
    claim_then_chain(&test_box, (&host, &keys), &intent, &names);
}

#[test]
fn the_host_refuses_the_compaction_of_an_uncut_landed_changes_claim() {
    let test_box = TestBox::new();
    let (host, repo, keys) = host_and_repo(&test_box, None);
    // GIVEN a merged change retention has not cut, whose landed claim the host lost
    let (_, intent, view) = started(&test_box, &repo, "UNCUT-1");
    merged(&test_box, &view);
    test_box.git_bare(&host, &["update-ref", "-d", &landed_claim(&intent)]);

    // WHEN a runner-signed push records its claim in its shard and deletes it
    let claimed = test_box.git_bare(&host, &["rev-parse", &intent]);
    let record = [(
        path(&intent),
        blob(&test_box, &repo, &format!("{claimed}\n")),
    )];
    let forged = forge(&test_box, &repo, &keys, &intent, &record);
    let (pushed, stderr) = push(
        &test_box,
        &repo,
        &[format!("{forged}:{}", index(&intent)), format!(":{intent}")],
        &[],
    );
    // THEN the host refuses it, and keeps the claim
    assert!(!pushed, "{intent} was deleted");
    assert!(
        stderr.contains(
            "a claim is compacted only once its generation merged, or once its change was \
             abandoned and cut by retention"
        ),
        "{stderr}"
    );
    assert_eq!(test_box.git_bare(&host, &["rev-parse", &intent]), claimed);
}
