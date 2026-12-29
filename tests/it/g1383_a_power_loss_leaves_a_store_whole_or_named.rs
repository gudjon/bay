//! G1383, G1384, G1385 (seen 2026-12-29: two machines lost power). Git syncs neither a ref nor a
//! loose object by default, so a runner's clone came back with its newest ref tables empty. Git
//! reads such a store as one with no refs, so bay said `CONFIG_MISSING` ("not set up") for four
//! hours. And a peer origin had taken no copy for two and a half days, which its holder's doctor
//! called degraded, never red.
//!
//! Guards to mutate: `executor::sync_writes`'s write (the clone syncs no ref), and its read of the
//! site's value (it is overwritten); `repo::empty_ref_tables` as none (the store reads as
//! `CONFIG_MISSING`, and doctor names no table); `stale` of a holder in `origin::peer::doctor`
//! (drop it, and a holder alone for long is only degraded; drop its bound, and one alone for a
//! moment is red).

#![cfg(unix)]

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::g1166_a_peer_origin_takes_main_over_while_its_holder_is_down::{PEER, down, land, pair};
use crate::support;

use support::{TestBox, formats, result_json, row, unchecked_files};

/// A child killed when the test ends, so a failed assertion never leaves it running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `core.fsync` of the clone at `dir`, empty when unset.
fn synced(test_box: &TestBox, dir: &Path) -> String {
    let out = test_box
        .git(dir)
        .args(["config", "--local", "--get", "core.fsync"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn a_looping_runner_syncs_what_its_clone_writes_unless_the_site_chose() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let remote = test_box.path().join("repo-remote.git");
    // The chosen one first: the presence below is then its own runner's, written after it would
    // have set the clone.
    for (name, chosen, expected) in [
        ("chosen", Some("reference"), "reference"),
        ("plain", None, "committed"),
    ] {
        let clone = test_box.path().join(name);
        test_box.git_ok(
            test_box.path(),
            &[
                "clone",
                "-q",
                "--no-local",
                remote.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        if let Some(value) = chosen {
            test_box.git_ok(&clone, &["config", "core.fsync", value]);
        }
        let log = test_box.path().join(format!("{name}.log"));
        let mut child = Reaped(
            test_box
                .bay_process(&clone)
                .args(["--json", "runner", "run", "--interval-s", "1"])
                .env("BAY_DISABLE_AUTOUPDATE", "1")
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(&log).unwrap())
                .spawn()
                .unwrap(),
        );
        // The runner publishes its presence in its first pass, after it set the clone.
        let start = Instant::now();
        let ran = || {
            !test_box
                .git_ok(&remote, &["for-each-ref", "refs/bay/executor"])
                .is_empty()
                && synced(&test_box, &clone) == expected
        };
        while !ran() {
            assert!(
                start.elapsed() < Duration::from_secs(60) && child.0.try_wait().unwrap().is_none(),
                "{name}: core.fsync is {:?}: {}",
                synced(&test_box, &clone),
                std::fs::read_to_string(&log).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn a_store_whose_newest_ref_table_is_empty_is_damaged_and_not_unset() {
    // Only a reftable store has tables; the files format's empty refs are doctor's already.
    if formats().1 != "reftable" {
        return;
    }
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());

    // GIVEN the newest table is an empty file, and a remote this store cannot reach
    let gone = test_box.path().join("gone.git");
    test_box.git_ok(
        &repo,
        &["remote", "set-url", "origin", gone.to_str().unwrap()],
    );
    let tables = repo.join(".git/reftable");
    let list = std::fs::read_to_string(tables.join("tables.list")).unwrap();
    let newest = list.lines().last().unwrap();
    std::fs::write(tables.join(newest), "").unwrap();

    // WHEN a command reads the config THEN it fails and names the table, never CONFIG_MISSING:
    // where the remote's HEAD, a ref too, named main, and where the site's config does
    for named in [false, true] {
        if named {
            test_box.git_ok(&repo, &["config", "bay.main", "main"]);
        }
        let (code, result) = result_json(test_box.bay(&repo).arg("status"));
        assert_eq!(code, 20, "{result}");
        assert_ne!(result["reason"], "CONFIG_MISSING", "{result}");
        let detail = result["detail"].as_str().unwrap_or_default();
        assert!(
            detail.contains("the store is damaged") && detail.contains(newest),
            "{result}"
        );
    }

    // AND doctor names it too, with how to recover
    let (code, doctor) = result_json(test_box.bay(&repo).arg("doctor"));
    let detail = doctor["detail"].as_str().unwrap_or_default();
    assert_eq!(code, 20, "{doctor}");
    assert!(
        detail.contains(newest) && detail.contains("reftable/tables.list"),
        "{doctor}"
    );
}

#[test]
fn a_holder_whose_peer_takes_no_copy_for_long_is_red() {
    let test_box = TestBox::new();
    let (_, origin, _, repo) = pair(&test_box, true);
    down(&test_box, PEER);
    land(&test_box, &repo);

    // Alone for a moment: degraded, and it says for how long.
    let (_, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    let held = row(&doctor, "origin");
    assert_eq!(held["state"], "degraded", "{doctor}");
    assert!(held["peer"]["alone_s"].is_u64(), "{doctor}");

    // Alone for longer than the site's bound: red, with the reason.
    test_box.git_bare(&origin, &["config", "bay.lagRedS", "1"]);
    std::thread::sleep(Duration::from_secs(3));
    let (_, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    assert_eq!(row(&doctor, "origin")["state"], "red", "{doctor}");
    assert_eq!(doctor["reason"], "PEER_COPY_STALE", "{doctor}");
}
