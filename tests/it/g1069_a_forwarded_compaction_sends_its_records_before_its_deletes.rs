//! G1069 (BACKLOG 498, a fleet finding, 2026-12-06: from 12-05 19:37Z to 12-06 04:11Z, about 20
//! compaction pushes an origin in `through` mode forwarded came back refused, each with its shard
//! commits refused as `missing necessary objects` while the hosted remote took every delete of the
//! same atomic push; the next try read the deletes as stale, the origin took the hosted remote's
//! values, and 118 records were gone from both). A forwarded push that writes a record shard now
//! sends its writes first and its deletes only once the hosted remote took every write, so a
//! refused write never leaves a delete taken. Any other push still goes whole.
//!
//! Guards to mutate (each makes a case here, or the unit case in `src/origin.rs`, fail):
//! - `src/origin.rs` `waves`: one wave for every push (the first case's hosted remote sees the
//!   delete in the push it refuses, the second case's in its one push).
//! - `src/origin.rs` `waves`: split every push that deletes (the third case's hosted remote sees
//!   two pushes).
//! - `src/origin.rs` `forward`: send the next wave after a refused one (the first case's hosted
//!   remote sees a second push).

// Each case runs shell scripts (the check adapter and a hook), so these run on Unix only.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{commit_on, fleet, value};
use crate::support::TestBox;

const SHARD: &str = "refs/bay/landed-index/7";
const MARKER: &str = "refs/bay/landed/k65bdiyt";
const OTHER: &str = "refs/bay/landed/gqnrfwp7";

/// Gives `hosted` a `pre-receive` hook that writes one line to `pushes` for each push it
/// judges, each ref as `write:<name>` or `delete:<name>` in name order, then refuses a push
/// that writes a record shard when `refuse_records`.
fn log_pushes(test_box: &TestBox, hosted: &Path, refuse_records: bool) -> PathBuf {
    let pushes = test_box.path().join("pushes");
    let hooks = test_box.path().join("hosted-hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let refuse = if refuse_records {
        "case \"$refs\" in *write:refs/bay/landed-index/*) echo 'error: the test refuses a record shard' >&2; exit 1;; esac"
    } else {
        ""
    };
    let hook = hooks.join("pre-receive");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\nrefs=$(while read old new name; do case $new in *[!0]*) echo \"write:$name\";; *) echo \"delete:$name\";; esac; done | sort | tr '\\n' ' ')\necho \"push $refs\" >> '{}'\n{refuse}\nexit 0\n",
            pushes.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    test_box.git_bare(
        hosted,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    pushes
}

fn pushes(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| line.trim_end().to_owned())
        .collect()
}

/// A fleet whose origin and hosted remote both hold `MARKER` and `OTHER`, before any hook on
/// the hosted remote: the trunk, the repo, and the commit each marker names.
fn markers(test_box: &TestBox) -> (PathBuf, PathBuf, PathBuf, String) {
    let (hosted, origin, repo) = fleet(test_box);
    let trunk = value(test_box, &origin, "refs/heads/main").unwrap();
    test_box.git_ok(
        &repo,
        &[
            "push",
            "-q",
            origin.to_str().unwrap(),
            &format!("{trunk}:{MARKER}"),
            &format!("{trunk}:{OTHER}"),
        ],
    );
    for held in [&origin, &hosted] {
        assert_eq!(
            value(test_box, held, MARKER).as_deref(),
            Some(trunk.as_str())
        );
    }
    (hosted, origin, repo, trunk)
}

/// Pushes `specs` from `repo` to `origin`: whether the origin took it, and its stderr.
fn push(test_box: &TestBox, repo: &Path, origin: &Path, specs: &[String]) -> (bool, String) {
    let out = test_box
        .git(repo)
        .arg("push")
        .arg(origin.to_str().unwrap())
        .args(specs)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_refused_record_shard_leaves_every_record_it_would_replace() {
    // GIVEN an origin in `through` mode whose hosted remote refuses a push that writes a shard
    let test_box = TestBox::new();
    let (hosted, origin, repo, trunk) = markers(&test_box);
    let log = log_pushes(&test_box, &hosted, true);

    // WHEN a compaction pushes the shard that records MARKER and deletes MARKER
    let shard = commit_on(&test_box, &repo, &trunk, "records");
    let (took, stderr) = push(
        &test_box,
        &repo,
        &origin,
        &[format!("{shard}:{SHARD}"), format!(":{MARKER}")],
    );

    // THEN the hosted remote was sent the shard alone, once, and nothing after its refusal
    assert!(!took, "the refused push was taken: {stderr}");
    assert_eq!(pushes(&log), [format!("push write:{SHARD}")], "{stderr}");
    assert!(stderr.contains("refused the push"), "{stderr}");
    // AND both still hold the record the shard was to replace, and no shard
    for held in [&origin, &hosted] {
        assert_eq!(
            value(&test_box, held, MARKER).as_deref(),
            Some(trunk.as_str())
        );
        assert_eq!(value(&test_box, held, SHARD), None);
    }
}

#[test]
fn a_taken_record_shard_is_followed_by_its_deletes() {
    // GIVEN an origin in `through` mode whose hosted remote takes every push
    let test_box = TestBox::new();
    let (hosted, origin, repo, trunk) = markers(&test_box);
    let log = log_pushes(&test_box, &hosted, false);

    // WHEN a compaction pushes the shard that records MARKER and deletes MARKER
    let shard = commit_on(&test_box, &repo, &trunk, "records");
    let (took, stderr) = push(
        &test_box,
        &repo,
        &origin,
        &[format!("{shard}:{SHARD}"), format!(":{MARKER}")],
    );

    // THEN the hosted remote was sent the shard, then the delete
    assert!(took, "the push was refused: {stderr}");
    assert_eq!(
        pushes(&log),
        [
            format!("push write:{SHARD}"),
            format!("push delete:{MARKER}")
        ],
        "{stderr}"
    );
    // AND both hold the shard and no longer the record it replaced
    for held in [&origin, &hosted] {
        assert_eq!(
            value(&test_box, held, SHARD).as_deref(),
            Some(shard.as_str())
        );
        assert_eq!(value(&test_box, held, MARKER), None);
    }
}

#[test]
fn a_push_that_writes_no_record_shard_goes_whole() {
    // GIVEN an origin in `through` mode whose hosted remote takes every push
    let test_box = TestBox::new();
    let (hosted, origin, repo, trunk) = markers(&test_box);
    let log = log_pushes(&test_box, &hosted, false);

    // WHEN a push moves OTHER and deletes MARKER, with no shard
    let moved = commit_on(&test_box, &repo, &trunk, "moved");
    let (took, stderr) = push(
        &test_box,
        &repo,
        &origin,
        &[format!("{moved}:{OTHER}"), format!(":{MARKER}")],
    );

    // THEN the hosted remote was sent both in one push
    assert!(took, "the push was refused: {stderr}");
    assert_eq!(
        pushes(&log),
        [format!("push delete:{MARKER} write:{OTHER}")],
        "{stderr}"
    );
    assert_eq!(
        value(&test_box, &hosted, OTHER).as_deref(),
        Some(moved.as_str())
    );
    assert_eq!(value(&test_box, &hosted, MARKER), None);
}
