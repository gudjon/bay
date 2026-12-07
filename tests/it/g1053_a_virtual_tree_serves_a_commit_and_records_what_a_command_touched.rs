//! G1053 (BACKLOG 449; S7 step 1, the virtual checkouts design of 2026-12-04): `bay virtual-tree`
//! serves the tree of a commit read-only from the object store for one command, and writes the
//! read set of what the command found, looked up in vain, listed and read there. A view that
//! fails answers 125 and names its fault: the command never runs, and its code is never the answer.
//! G1087: with `--layer`, the command writes in the view as in a made tree, and its writes go to
//! the layer, never the store. G1088: a listing gives each entry with its attributes, and the
//! read set names each `present`.
//!
//! Guards to mutate: in `src/check/virtual_tree.rs` `Server::lookup`, the `absent` note (the
//! read set loses `missing.txt`); in `Server::list`, the `listed` note (it loses `dir`) and the
//! `present` note (it loses `dir/b.txt` and the wide files); in `Server::sizes`, pair a batch's
//! sizes in the wrong order (the wide walk sees wrong sizes); in `serve`, mount the view at the
//! mount point when a layer is given (the writes are refused).

// FUSE in a user namespace is Linux's.
#![cfg(target_os = "linux")]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Output};
use std::time::Duration;

use serde_json::Value;
use support::TestBox;

/// Whether this machine mounts FUSE in a new user namespace: `/dev/fuse` and `unshare -Urm`.
fn mounts() -> bool {
    Path::new("/dev/fuse").exists()
        && StdCommand::new("unshare")
            .args(["-Urm", "true"])
            .status()
            .is_ok_and(|status| status.success())
}

/// A trunk of three files, one in a directory no command here reaches; its commit, an empty
/// directory for the view and the path of the read set.
fn trunk(test_box: &TestBox) -> (PathBuf, String, PathBuf, PathBuf) {
    let repo = test_box.repo_any("work");
    let commit = test_box.seed_trunk(
        &repo,
        &[
            ("a.txt", "alpha\n"),
            ("dir/b.txt", "beta\n"),
            ("quiet/c.txt", "gamma\n"),
        ],
    );
    let view = test_box.path().join("view");
    std::fs::create_dir_all(&view).unwrap();
    (repo, commit, view, test_box.path().join("read-set.json"))
}

/// `bay virtual-tree <rev> <view> --read-set <set> [--layer <layer>] -- sh -c <script>`.
fn run(
    test_box: &TestBox,
    repo: &Path,
    rev: &str,
    (view, layer): (&Path, Option<&Path>),
    set: &Path,
    script: &str,
) -> Output {
    let mut bay = test_box.bay(repo);
    bay.args(["virtual-tree", rev])
        .arg(view)
        .arg("--read-set")
        .arg(set);
    if let Some(layer) = layer {
        bay.arg("--layer").arg(layer);
    }
    bay.args(["--", "sh", "-c", script])
        .timeout(Duration::from_secs(60))
        .output()
        .unwrap()
}

fn read_set(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn names(record: &Value, key: &str) -> Vec<String> {
    record[key]
        .as_array()
        .unwrap_or_else(|| panic!("{key} is a list: {record}"))
        .iter()
        .map(|name| name.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_command_reads_a_commit_through_the_view_and_its_read_set_names_what_it_touched() {
    if !mounts() {
        eprintln!("skipped: no /dev/fuse, or no user namespace");
        return;
    }
    // GIVEN a trunk of three files
    let test_box = TestBox::new();
    let (repo, commit, view, set) = trunk(&test_box);
    // WHEN a command reads a file, lists a directory and asks for a file the commit lacks
    let m = view.display();
    let script = format!(
        "cat {m}/a.txt; ls {m}/dir; test -e {m}/missing.txt || echo absent; \
         grep -c bayview /proc/self/mountinfo"
    );
    let out = run(&test_box, &repo, &commit, (&view, None), &set, &script);
    // THEN it read the bytes of the commit, and saw one mount: its own
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "alpha\nb.txt\nabsent\n1\n"
    );
    // AND the read set names what it read, listed and missed, and nothing it never reached
    let record = read_set(&set);
    assert_eq!(record["schema"], "bay.read-set/1");
    assert_eq!(record["exit"], 0);
    assert!(record["fault"].is_null(), "{record}");
    assert_eq!(names(&record, "read"), ["a.txt"]);
    assert_eq!(names(&record, "listed"), ["dir"]);
    assert_eq!(names(&record, "absent"), ["missing.txt"]);
    // (dir/b.txt: the listing of dir gave its attributes, G1088)
    let present = names(&record, "present");
    for path in ["a.txt", "dir", "dir/b.txt"] {
        assert!(present.iter().any(|seen| seen == path), "{path}: {record}");
    }
    assert!(
        !present.iter().any(|seen| seen.starts_with("quiet")),
        "{record}"
    );
    // AND no mount is left outside the command's namespace
    let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    assert!(!table.contains(&view.display().to_string()), "{table}");
}

/// G1088: a listing gives each entry with its attributes, their sizes read from the store in
/// batches. A walk of a directory wider than a batch and than one listing's page sees each file
/// with the size the commit gave it, and the read set names each file `present`.
#[test]
fn a_walk_of_a_wide_directory_sees_every_file_with_its_size() {
    if !mounts() {
        eprintln!("skipped: no /dev/fuse, or no user namespace");
        return;
    }
    // GIVEN a trunk with a directory of 100 files, each of its own size
    let test_box = TestBox::new();
    let repo = test_box.repo_any("work");
    let files: Vec<(String, String)> = (0..100)
        .map(|i| (format!("wide/{i:03}-{}.txt", "x".repeat(40)), "y".repeat(i)))
        .collect();
    let seeded: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let commit = test_box.seed_trunk(&repo, &seeded);
    let view = test_box.path().join("view");
    std::fs::create_dir_all(&view).unwrap();
    let set = test_box.path().join("read-set.json");
    // WHEN a command walks the directory and prints each file's size
    let script = format!(
        "cd {}/wide && find . -type f -printf '%s %P\\n'",
        view.display()
    );
    let out = run(&test_box, &repo, &commit, (&view, None), &set, &script);
    // THEN it sees every file, each with its size in the commit
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut seen: Vec<&str> = stdout.lines().collect();
    seen.sort_unstable();
    let mut want: Vec<String> = files
        .iter()
        .map(|(path, text)| format!("{} {}", text.len(), &path["wide/".len()..]))
        .collect();
    want.sort_unstable();
    assert_eq!(seen, want);
    // AND the read set names the directory listed and each of its files present
    let record = read_set(&set);
    assert!(record["fault"].is_null(), "{record}");
    assert!(
        names(&record, "listed").iter().any(|seen| seen == "wide"),
        "{record}"
    );
    let present = names(&record, "present");
    for (path, _) in &files {
        assert!(present.iter().any(|seen| seen == path), "{path}: {record}");
    }
}

/// A check sandbox runs its command as another user of a nested user namespace, mapped back to
/// the caller. The kernel lets that user read the view: it compares the caller's own ids.
#[test]
fn a_user_of_a_nested_namespace_mapped_back_to_the_caller_reads_the_view() {
    if !mounts() || support::sandbox() != Some("bwrap") {
        eprintln!("skipped: no /dev/fuse, no user namespace or no bwrap");
        return;
    }
    // GIVEN a trunk of three files
    let test_box = TestBox::new();
    let (repo, commit, view, set) = trunk(&test_box);
    // WHEN the command reads a file as user 4321 of a namespace in the view's namespace
    let m = view.display();
    let script =
        format!("bwrap --unshare-user --uid 4321 --gid 4321 --dev-bind / / cat {m}/dir/b.txt");
    let out = run(&test_box, &repo, &commit, (&view, None), &set, &script);
    // THEN it read the bytes, and the read set names the file
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "beta\n");
    let record = read_set(&set);
    assert!(record["fault"].is_null(), "{record}");
    assert_eq!(names(&record, "read"), ["dir/b.txt"]);
}

/// G1087: an adapter makes its tree a Git repository, writes in it and deletes from it. With a
/// layer, the view takes each write as a made tree does, and keeps it in the layer.
#[test]
fn a_command_writes_in_a_layer_over_the_view_and_the_store_keeps_none_of_it() {
    if !mounts() {
        eprintln!("skipped: no /dev/fuse, or no user namespace");
        return;
    }
    // GIVEN a trunk of three files, and a layer for the view's writes
    let test_box = TestBox::new();
    let (repo, commit, view, set) = trunk(&test_box);
    let layer = test_box.path().join("layer");
    // WHEN a command runs git init in the view, writes a file, deletes one and reads two
    let m = view.display();
    let script = format!(
        "git init -q {m} && echo new > {m}/new.txt && rm -f {m}/dir/b.txt && cat {m}/new.txt {m}/a.txt \
         && test ! -e {m}/dir/b.txt && echo deleted"
    );
    let out = run(
        &test_box,
        &repo,
        &commit,
        (&view, Some(&layer)),
        &set,
        &script,
    );
    // THEN each write was taken, and the command read its own file and the commit's
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "new\nalpha\ndeleted\n"
    );
    // AND the read set names the commit's file it read, and the names it made as absent there
    let record = read_set(&set);
    assert!(record["fault"].is_null(), "{record}");
    let read = names(&record, "read");
    assert!(read.iter().any(|path| path == "a.txt"), "{record}");
    assert!(!read.iter().any(|path| path == "new.txt"), "{record}");
    let absent = names(&record, "absent");
    for path in [".git", "new.txt"] {
        assert!(absent.iter().any(|seen| seen == path), "{path}: {record}");
    }
    // AND the writes are in the layer, and the store never had them
    assert_eq!(
        std::fs::read_to_string(layer.join("upper/new.txt")).unwrap(),
        "new\n"
    );
    assert!(layer.join("upper/.git/HEAD").is_file());
    let written = layer.join("upper/new.txt");
    let oid = test_box.git_ok(&repo, &["hash-object", &written.display().to_string()]);
    let held = test_box
        .git(&repo)
        .args(["cat-file", "-e", oid.trim()])
        .output()
        .unwrap();
    assert!(!held.status.success(), "the store holds {oid}");
    // AND no mount is left outside the command's namespace
    let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    assert!(!table.contains(&view.display().to_string()), "{table}");
    // AND without a layer, the view refuses the same write
    let refused = run(
        &test_box,
        &repo,
        &commit,
        (&view, None),
        &set,
        &format!("echo new > {m}/new.txt"),
    );
    assert_ne!(refused.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("Read-only file system"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
}

#[test]
fn a_view_that_cannot_be_served_answers_125_and_never_runs_the_command() {
    // GIVEN a trunk, and a revision that names nothing
    let test_box = TestBox::new();
    let (repo, _, view, set) = trunk(&test_box);
    let marker = test_box.path().join("ran");
    // WHEN a command is run on a view of it
    let script = format!("touch {}", marker.display());
    let out = run(&test_box, &repo, "nosuchrev", (&view, None), &set, &script);
    // THEN the answer is the view's fault, named on stderr and in the read set
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(125), "stderr: {stderr}");
    assert!(stderr.contains("bay: virtual-tree:"), "{stderr}");
    let record = read_set(&set);
    assert_eq!(record["schema"], "bay.read-set/1");
    assert!(record["fault"].is_string(), "{record}");
    assert!(record["exit"].is_null(), "{record}");
    // AND the command never ran
    assert!(!marker.exists());
}
