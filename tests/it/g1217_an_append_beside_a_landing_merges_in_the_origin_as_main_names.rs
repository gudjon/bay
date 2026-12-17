//! G1217 (BACKLOG 2026-12-17 10:54Z). A mirroring origin merges a write from outside bay with the
//! merge attributes of its own trunk, as every merge bay makes does.
//!
//! The intake (G1099) merges a write that another writer put on the hosted trunk into the
//! origin's trunk. The origin is a bare repository, and git reads no `.gitattributes` there
//! unless it is told where to read them. So an append-only list that main names
//! `merge=union` conflicted in the intake's merge, and an append beside a landing stayed a
//! STRAY for a person. Now the intake reads the attributes from the origin's trunk
//! (`GIT_ATTR_SOURCE`), as `merge::merge_tree` does.
//!
//! The guard to mutate, in `src/origin/intake.rs`: `merged_tree`'s attribute source (drop it,
//! and the append stays a stray).

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring;
use crate::g1099_a_mirroring_origin_takes_in_a_trunk_another_writer_moved::commit_writing;
use crate::support::{TestBox, result_json};

const MAIN: &str = "refs/heads/main";
const LIST: &str = "src/list.txt";

/// Puts `commit`, which `repo` holds, on the hosted trunk, as a writer that reads no origin does.
fn put(test_box: &TestBox, repo: &Path, hosted: &Path, commit: &str) {
    let spec = format!("+{commit}:{MAIN}");
    test_box.git_ok(repo, &["push", "-q", hosted.to_str().unwrap(), &spec]);
}

/// A change in `repo` on `src/` that writes `text` to the list; returns its view.
fn opened(test_box: &TestBox, repo: &Path, text: &str) -> PathBuf {
    let started = test_box.bay_ok(repo, &["start", "CARD-1217", "--paths", "src/"]);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(LIST), text).unwrap();
    view
}

#[test]
fn an_append_beside_a_landing_merges_in_the_origin_as_the_union_main_names() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);

    // Main names the list append-only: another writer puts the attribute and the list there,
    // and the origin takes both as they are.
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    let union = format!("{LIST} merge=union\n");
    let named = commit_writing(&test_box, &repo, &trunk, ".gitattributes", &union);
    let listed = commit_writing(&test_box, &repo, &named, LIST, "one\n");
    put(&test_box, &repo, &hosted, &listed);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["tailed"]["trunk_taken"], 1, "{served}");
    assert_eq!(value(&test_box, &origin, MAIN), Some(listed.clone()));

    // Another writer appends to the list on the hosted trunk while a landing appends to it too.
    let theirs = commit_writing(&test_box, &repo, &listed, LIST, "one\ntheirs\n");
    put(&test_box, &repo, &hosted, &theirs);
    let view = opened(&test_box, &repo, "one\nmine\n");
    let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");

    // The origin merges the two appends as the union, and the hosted remote takes the merge.
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["trunk_merged"], 1, "{served}");
    assert_eq!(tailed["strays"], 0, "{served}");
    let merge = value(&test_box, &origin, MAIN).unwrap();
    assert_eq!(value(&test_box, &hosted, MAIN), Some(merge.clone()));
    let list = test_box.git_bare(&origin, &["show", &format!("{merge}:{LIST}")]);
    assert!(list.contains("mine") && list.contains("theirs"), "{list}");
}
