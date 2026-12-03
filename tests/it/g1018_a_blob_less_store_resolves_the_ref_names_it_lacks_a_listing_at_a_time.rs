//! G1018 (a fleet finding, 2026-12-02: a runner's pass took about 130 s, and 80 s of it went to
//! 12,039 `git rev-parse` processes). Compaction reads the object of each ref of the changes it
//! moves (`compact::settle_held`), and a runner's store holds few of those refs. In a blob-less
//! store each name the read answered `missing` cost a `rev-parse` of its own, to tell an absent
//! ref from a ref whose object the store lacks. Now full ref names are resolved by one
//! `for-each-ref` a chunk.
//!
//! Guard to mutate: `src/git.rs` `plain_ref` answering false, so each ref name resolves alone.

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{TestBox, check_files, passing_result, result_json};

/// A host whose changes retention cuts at once, and an agent's clone of it with enrolled keys.
fn host_and_repo(test_box: &TestBox) -> (PathBuf, PathBuf, support::TestKeys) {
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[retention]\nwindow_s = 0\n".to_owned(),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let keys = test_box.keys();
    test_box.enroll(&repo, &keys);
    test_box.use_keys(&repo, &keys);
    (host, repo, keys)
}

/// Lands a change on `card` that writes `file`: the refs it leaves on the host.
fn land(test_box: &TestBox, repo: &Path, card: &str, file: &str) -> Vec<String> {
    let started = test_box.bay_ok(repo, &["start", card, "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    let intent = started["detail"]["intent"].as_str().unwrap().to_owned();
    std::fs::write(view.join(file), "fn f() {}\n").unwrap();
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    let landed_intent = intent.replace("refs/bay/intent/", "refs/bay/landed-intent/");
    vec![
        format!("refs/bay/changes/{id}"),
        format!("refs/bay/requests/{id}"),
        format!("refs/bay/landed/{id}"),
        intent,
        landed_intent,
    ]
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

/// The arguments of each git process of a trace2 event log that runs `word` and is given one
/// of `names` as an argument of its own.
fn calls(trace: &Path, word: &str, names: &[String]) -> Vec<Vec<String>> {
    std::fs::read_to_string(trace)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["event"] == "start")
        .filter_map(|event| {
            let argv: Vec<String> = event["argv"]
                .as_array()?
                .iter()
                .filter_map(|arg| arg.as_str().map(str::to_owned))
                .collect();
            let given_one = argv.iter().any(|arg| names.contains(arg));
            (given_one && argv.iter().any(|arg| arg == word)).then_some(argv)
        })
        .collect()
}

#[test]
fn a_blob_less_store_resolves_the_ref_names_it_lacks_a_listing_at_a_time() {
    let test_box = TestBox::new();
    let (host, repo, keys) = host_and_repo(&test_box);
    test_box.git_bare(&host, &["config", "uploadpack.allowFilter", "true"]);
    let mut names = Vec::new();
    for (card, file) in [
        ("LEDGER-1", "src/one.rs"),
        ("LEDGER-2", "src/two.rs"),
        ("LEDGER-3", "src/three.rs"),
    ] {
        names.extend(land(&test_box, &repo, card, file));
    }
    assert_eq!(held(&test_box, &host, &names), names);

    // GIVEN a runner whose store is a blob-less clone of the host
    let executor = test_box.path().join("executor");
    test_box.git_ok(
        test_box.path(),
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            &format!("file://{}", host.display()),
            executor.to_str().unwrap(),
        ],
    );
    test_box.use_keys(&executor, &keys);

    // WHEN retention cuts the changes and its passes move their refs
    let trace = test_box.path().join("trace.json");
    for _ in 0..12 {
        if held(&test_box, &host, &names).is_empty() {
            break;
        }
        let (code, ran) = result_json(
            test_box
                .bay(&executor)
                .env("GIT_TRACE2_EVENT", &trace)
                .args(["runner", "run", "--once"]),
        );
        assert_eq!(code, 0, "{ran}");
        for entry in ran["detail"]["ran"].as_array().into_iter().flatten() {
            assert!(entry.get("error").is_none(), "{ran}");
        }
    }
    assert_eq!(held(&test_box, &host, &names), Vec::<String>::new());

    // THEN no ref of theirs was resolved by a git process of its own
    let alone = calls(&trace, "rev-parse", &names);
    assert!(
        alone.is_empty(),
        "{} ref names resolved one at a time: {:#?}",
        alone.len(),
        alone.iter().take(3).collect::<Vec<_>>()
    );
    // AND the names the store lacked were listed
    assert!(
        !calls(&trace, "for-each-ref", &names).is_empty(),
        "no listing named the refs the passes moved"
    );
}
