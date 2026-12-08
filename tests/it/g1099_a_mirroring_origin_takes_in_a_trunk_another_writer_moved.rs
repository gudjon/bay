//! G1099 (BACKLOG 423). An origin that mirrors takes in a commit another writer put on the hosted
//! trunk, when that loses nothing, so the hosted remote takes the trunk again.
//!
//! In `mirror` mode the origin is the authority for its trunk. A writer that reads no origin can
//! still put a commit on the hosted trunk. G1003 left it a STRAY until a person took it in, and
//! the hosted remote took no landing until then. Now the tail takes it into the origin's trunk:
//! as it is when it holds the origin's trunk, else by a merge with no conflict that the origin
//! makes, its own trunk first; the hosted remote then takes the merge as a fast-forward. A write
//! that rewrote the hosted trunk, and one that conflicts (G1003's test), stay a STRAY, never
//! written over.
//!
//! Asked 2026-12-01: the hosted remote must never be a blocker. This makes `mirror` mode safe
//! to turn on while a writer outside bay can still write the hosted trunk.
//!
//! The guards to mutate, in `src/origin/intake.rs`: `intake`'s forward check (drop it, and a
//! rewrite is merged and sent); `merged_tree`'s conflict answer (read it as clean, and a
//! conflict is merged). In `src/origin.rs`: `Tail::pass` gives the intake a hosted trunk only
//! another writer moved (leave it out, and nothing is taken until the next landing);
//! `Tail::note_trunk` reads a stray as what the hosted remote holds (read the tail state, and a
//! rewrite reads as no lag).

#![cfg(unix)]

use std::path::Path;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring;
use crate::support;

use support::{TestBox, result_json, row};

const MAIN: &str = "refs/heads/main";

/// A commit on `base` in `repo` whose `path` holds `text`, written with an index of its own.
pub fn commit_writing(
    test_box: &TestBox,
    repo: &Path,
    base: &str,
    path: &str,
    text: &str,
) -> String {
    let file = test_box.path().join("written");
    std::fs::write(&file, text).unwrap();
    let blob = test_box.git_ok(repo, &["hash-object", "-w", file.to_str().unwrap()]);
    let index = test_box.path().join("written.index");
    let indexed = |args: &[&str]| {
        let out = test_box
            .git(repo)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", base]);
    let entry = format!("100644,{blob},{path}");
    indexed(&["update-index", "--add", "--cacheinfo", &entry]);
    let tree = indexed(&["write-tree"]);
    std::fs::remove_file(&index).unwrap();
    test_box.git_ok(repo, &["commit-tree", &tree, "-p", base, "-m", "theirs"])
}

/// Puts `commit`, which `repo` holds, on the hosted trunk, as a writer that reads no origin does.
fn put(test_box: &TestBox, repo: &Path, hosted: &Path, commit: &str) {
    let spec = format!("+{commit}:{MAIN}");
    test_box.git_ok(repo, &["push", "-q", hosted.to_str().unwrap(), &spec]);
}

fn land(test_box: &TestBox, repo: &Path) -> String {
    let (_, view) = test_box.start_and_edit(repo);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    landed["detail"]["commit"].as_str().unwrap().to_owned()
}

fn doctor(test_box: &TestBox, origin: &Path) -> serde_json::Value {
    let (_, result) = result_json(test_box.bay(origin).arg("doctor"));
    result
}

#[test]
fn a_hosted_trunk_another_writer_moved_forward_alone_is_taken_as_it_is() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    let theirs = commit_writing(
        &test_box,
        &repo,
        &trunk,
        "src/theirs.rs",
        "fn theirs() {}\n",
    );
    put(&test_box, &repo, &hosted, &theirs);

    // The sweep finds it with no landing to send, and the origin's trunk takes it.
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["trunk_taken"], 1, "{served}");
    assert_eq!(tailed["trunk_merged"], 0, "{served}");
    assert_eq!(tailed["strays"], 0, "{served}");
    assert_eq!(tailed["trunk_lag_s"], 0, "{served}");
    assert_eq!(value(&test_box, &origin, MAIN), Some(theirs.clone()));
    assert_eq!(value(&test_box, &hosted, MAIN), Some(theirs.clone()));

    // The next landing goes on it, and the hosted remote takes that as a fast-forward.
    let commit = land(&test_box, &repo);
    let parent = test_box.git_bare(&origin, &["rev-parse", &format!("{commit}^1")]);
    assert_eq!(parent, theirs);
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, MAIN), Some(commit));
}

#[test]
fn a_hosted_trunk_another_writer_moved_while_a_change_landed_is_merged_and_sent() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    let theirs = commit_writing(
        &test_box,
        &repo,
        &trunk,
        "src/theirs.rs",
        "fn theirs() {}\n",
    );
    put(&test_box, &repo, &hosted, &theirs);
    let commit = land(&test_box, &repo);

    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["trunk_merged"], 1, "{served}");
    assert_eq!(tailed["strays"], 0, "{served}");
    assert_eq!(tailed["trunk_lag_s"], 0, "{served}");
    let merge = value(&test_box, &origin, MAIN).unwrap();
    assert_eq!(value(&test_box, &hosted, MAIN), Some(merge.clone()));

    // The merge is the origin's, its trunk first, and holds both writes.
    let parents = test_box.git_bare(&origin, &["log", "-1", "--format=%P", &merge]);
    assert_eq!(parents, format!("{commit} {theirs}"));
    let who = test_box.git_bare(&origin, &["log", "-1", "--format=%an <%ae>", &merge]);
    assert_eq!(who, "bay origin <origin@bay.invalid>");
    for path in ["src/new.rs", "src/theirs.rs"] {
        test_box.git_bare(&origin, &["cat-file", "-e", &format!("{merge}:{path}")]);
    }
    let result = doctor(&test_box, &origin);
    let origin_row = row(&result, "origin");
    assert!(origin_row["main"]["stray"].is_null(), "{result}");
    assert_eq!(origin_row["main"]["lag_s"], 0, "{result}");
}

#[test]
fn a_hosted_trunk_another_writer_rewrote_is_a_stray_never_written_over() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    let commit = land(&test_box, &repo);
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, MAIN), Some(commit.clone()));

    // Another writer puts over the landing a commit that does not hold it.
    let theirs = commit_writing(
        &test_box,
        &repo,
        &trunk,
        "src/theirs.rs",
        "fn theirs() {}\n",
    );
    put(&test_box, &repo, &hosted, &theirs);
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["strays"], 1, "{served}");
    assert_eq!(tailed["trunk_taken"], 0, "{served}");
    assert_eq!(tailed["trunk_merged"], 0, "{served}");
    assert_eq!(value(&test_box, &origin, MAIN), Some(commit.clone()));
    assert_eq!(value(&test_box, &hosted, MAIN), Some(theirs.clone()));
    let result = doctor(&test_box, &origin);
    assert_eq!(result["reason"], "UPSTREAM_BEHIND", "{result}");
    let origin_row = row(&result, "origin");
    assert_eq!(origin_row["state"], "red", "{result}");
    assert_eq!(origin_row["main"]["stray"], theirs.as_str(), "{result}");

    // Put back, the hosted trunk holds the origin's again, and no stray stands.
    test_box.git_bare(&hosted, &["update-ref", MAIN, &commit]);
    serve_once(&test_box, &origin);
    let result = doctor(&test_box, &origin);
    let origin_row = row(&result, "origin");
    assert!(origin_row["main"]["stray"].is_null(), "{result}");
    assert_eq!(origin_row["main"]["lag_s"], 0, "{result}");
}
