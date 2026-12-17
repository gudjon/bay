//! G1228. A start names the named inputs its paths consume and it does not declare.
//!
//! A change that edits a consumer of a named input it does not declare is never invalidated
//! when the input moves: nothing told its actor to declare it. `bay start --paths` (and
//! `--dry-run`) name, in `undeclared_inputs`, each `[[input]]` whose cached answer at the base
//! names a consumer, not historical, that the paths overlap, with the flag that declares it. A
//! declared input, a historical consumer and paths that overlap no consumer are not named, and a
//! start never runs a provider: it reads the provider cache only.
//!
//! Mutations this file catches: name a declared input (case 2), also in a dry-run that declares
//! it with `--input` (G1234: the preview dropped the flag); name a historical consumer
//! (case 3); run the provider of an undeclared input at start (case 4: the cache stays empty).

// The provider is a shell script, so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use support::{TestBox, check_files, write_executable};

const INPUT: &str = "contract:api";

/// The provider: the version is `api/version`; `src/` is an executable consumer and
/// `docs/archive/` a historical one.
const PROVIDER: &str = "#!/bin/sh\ncat >/dev/null\nv=$(cat api/version) || exit 1\nprintf '{\"version\":\"%s\",\"consumers\":[{\"path\":\"src/\",\"kind\":\"executable\"},{\"path\":\"docs/archive/\",\"kind\":\"historical\"}]}' \"$v\"\n";

/// A trunk with one check and the `[[input]]` entry for `contract:api`.
fn trunk() -> (TestBox, PathBuf) {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    std::fs::create_dir_all(repo.join("scripts")).unwrap();
    write_executable(&repo.join("scripts/api-version"), PROVIDER);
    let mut files = check_files("", "", 1, 60);
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            let _ = write!(
                text,
                "\n[[input]]\nname = \"{INPUT}\"\nprovider = \"scripts/api-version\"\nadapter = [\"scripts/api-version\"]\npath = [\"/usr/bin\", \"/bin\"]\n"
            );
        }
    }
    test_box.seed_with_check(
        &repo,
        &[
            ("src/a.rs", "fn a() {}\n"),
            ("api/version", "v17\n"),
            ("docs/archive/old.md", "cites v17\n"),
            ("tools/x.sh", "true\n"),
        ],
        &files,
    );
    (test_box, repo)
}

/// The detail of `bay start <intent> <args>`.
fn start(test_box: &TestBox, repo: &Path, intent: &str, args: &[&str]) -> serde_json::Value {
    let mut all = vec!["start", intent];
    all.extend(args);
    test_box.bay_ok(repo, &all)["detail"].clone()
}

/// How many provider answers this repository's cache holds: one per provider run.
fn cached(repo: &Path) -> usize {
    std::fs::read_dir(repo.join(".git/bay/inputs")).map_or(0, Iterator::count)
}

/// Fills the provider cache at main: a start that declares the input runs the provider once.
fn warm(test_box: &TestBox, repo: &Path) {
    start(
        test_box,
        repo,
        "CARD-WARM",
        &["--input", INPUT, "--paths", "api/"],
    );
    assert!(
        cached(repo) > 0,
        "the declared input's provider ran at start"
    );
}

#[test]
fn a_start_on_a_consumer_names_the_input_it_does_not_declare() {
    let (test_box, repo) = trunk();
    warm(&test_box, &repo);
    let detail = start(&test_box, &repo, "CARD-1", &["--paths", "src/a.rs"]);
    assert_eq!(
        detail["undeclared_inputs"],
        serde_json::json!([{"input": INPUT, "consumers": ["src/"], "add": format!("--input {INPUT}")}]),
        "{detail}"
    );
    let preview = start(
        &test_box,
        &repo,
        "CARD-2",
        &["--paths", "src/", "--dry-run"],
    );
    assert_eq!(preview["undeclared_inputs"][0]["input"], INPUT, "{preview}");
}

#[test]
fn a_declared_input_is_not_named() {
    let (test_box, repo) = trunk();
    warm(&test_box, &repo);
    let detail = start(
        &test_box,
        &repo,
        "CARD-1",
        &["--input", INPUT, "--paths", "src/"],
    );
    assert!(detail.get("undeclared_inputs").is_none(), "{detail}");
    let preview = start(
        &test_box,
        &repo,
        "CARD-2",
        &["--input", INPUT, "--paths", "src/", "--dry-run"],
    );
    assert!(preview.get("undeclared_inputs").is_none(), "{preview}");
}

#[test]
fn a_historical_consumer_or_an_unrelated_path_is_not_named() {
    let (test_box, repo) = trunk();
    warm(&test_box, &repo);
    let detail = start(
        &test_box,
        &repo,
        "CARD-1",
        &["--paths", "docs/archive/old.md", "tools/"],
    );
    assert!(detail.get("undeclared_inputs").is_none(), "{detail}");
}

#[test]
fn a_start_never_runs_a_provider_for_an_input_it_does_not_declare() {
    let (test_box, repo) = trunk();
    let detail = start(&test_box, &repo, "CARD-1", &["--paths", "src/"]);
    assert_eq!(
        cached(&repo),
        0,
        "a start ran the provider of an undeclared input"
    );
    assert!(detail.get("undeclared_inputs").is_none(), "{detail}");
}
