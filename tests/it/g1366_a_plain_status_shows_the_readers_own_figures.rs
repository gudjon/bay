//! G1366 (measured 2026-12-28: a plain `bay status` was 25 KB, 18 KB of it the figures of other
//! agents and of each configuration, all read into an agent's context). A plain listing shows the
//! reader's own figures; `--json`, which programs pass, still shows them all.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/status.rs` `shorten`: keep every row (bob's row is shown to alice).
//! - `src/main.rs` `shortened`: drop the `cli.json` test (a program loses the others' rows).

use crate::support;

use serde_json::{Value, json};
use std::path::PathBuf;
use support::{TestBox, check_files, passing_result};

fn seeded(test_box: &TestBox) -> PathBuf {
    let repo = test_box.repo_any("repo");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    for (path, text) in &mut files {
        if path == ".bay/policy.toml" {
            text.push_str("\n[agent]\nmax_live_changes = 3\n");
        }
    }
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    repo
}

/// `bay status <extra>` as `actor`, through a pipe.
fn flow(case: &TestBox, repo: &std::path::Path, actor: &str, extra: &[&str]) -> Value {
    let mut command = case.bay(repo);
    let out = command
        .env("BAY_ACTOR", actor)
        .arg("status")
        .args(extra)
        .output()
        .unwrap();
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    document["detail"]["flow"].clone()
}

fn actors(flow: &Value) -> Vec<&str> {
    let rows = flow["by_actor"].as_array().unwrap().iter();
    rows.map(|row| row["actor"].as_str().unwrap()).collect()
}

#[test]
fn a_plain_status_shows_the_readers_own_figures_alone() {
    let case = TestBox::new();
    let repo = seeded(&case);
    for actor in ["alice", "bob"] {
        let mut command = case.bay(&repo);
        let out = command
            .env("BAY_ACTOR", actor)
            .args(["start", actor, "--paths", "src/"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let plain = flow(&case, &repo, "alice", &[]);
    assert_eq!(actors(&plain), ["alice"], "{plain}");
    assert_eq!(plain["live"], json!(2), "the totals stay whole: {plain}");
    assert_eq!(plain["left_out"]["actors"], json!(1), "{plain}");
    assert!(plain.get("configurations").is_none(), "{plain}");
    // The second read may be the saved listing: it is shortened too.
    let again = flow(&case, &repo, "alice", &[]);
    assert_eq!(actors(&again), ["alice"], "{again}");

    let whole = flow(&case, &repo, "alice", &["--json"]);
    assert_eq!(actors(&whole), ["alice", "bob"], "{whole}");
    assert!(whole.get("left_out").is_none(), "{whole}");
}
