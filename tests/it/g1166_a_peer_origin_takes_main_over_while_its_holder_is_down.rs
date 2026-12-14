//! G1166 (BACKLOG 523). A peer origin takes main over while the origin that holds it is down.
//!
//! Two origins of one hosted remote name each other (`bay.peer`) and the URL their clients reach
//! them at (`bay.originUrl`). An epoch on the hosted remote (`refs/bay-origin/epoch`) names the
//! one that holds main; only `bay host takeover` moves it, by compare-and-swap. The holder
//! serves; its peer takes no push (`ORIGIN_NOT_HOLDER`) but the holder's copy of each (G1167b). A
//! takeover is refused while the holder answers (`PEER_ANSWERS`), and while the peer may lack a
//! landing (`PEER_COPY_STALE`), unless `--accept-loss`. A client whose origin does not answer, or
//! answers that it does not hold main, reads the epoch and sends its calls to the holder.
//!
//! Asked 2026-12-01 (OE-26-12-01, AC1): the fleet lands while the machine of its origin is down.
//!
//! The guards to mutate, in `src/origin/peer.rs`: `judge` (let a follower take a push, and the
//! peer takes a landing the holder never sees); `run_takeover`'s `answers` check (drop it, and a
//! takeover splits main while the holder works); `reconcile` (adopt nothing, and a change record
//! the old holder sent is lost); `boot` (read no boot, and an origin that started again takes
//! pushes before it reads the epoch). In `src/git.rs`: `past_origin`'s epoch read (drop it, and
//! a client waits for an origin that will not come back); `followed_by` (drop it, and a client
//! whose origin follows is refused).

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g894_a_peer_whose_origin_does_not_answer_goes_to_the_hosted_remote_while_the_origin_works_through_it::merge;
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring;
use crate::support;

use support::{TestBox, formats, result_json, row};

pub const MAIN: &str = "refs/heads/main";
/// The host of the origin that holds main first.
pub const ORIGIN: &str = "origin.test";
/// The host of its peer.
pub const PEER: &str = "peer.test";

/// One ssh for every store of the box: it runs the command here, as Git does for a local path,
/// and no one answers at a host while `<box>/down/<host>` exists, nor (G1181) to a call made from
/// the directory `<box>/cut/<host>` names: a bare store's hook runs in its store, and bay in the
/// directory its `-C` names (Git runs a bare store by `--git-dir` and keeps that directory).
fn ssh(test_box: &TestBox) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let ssh = test_box.path().join("box-ssh");
    let down = test_box.path().join("down");
    let cut = test_box.path().join("cut");
    std::fs::create_dir_all(&down).unwrap();
    std::fs::create_dir_all(&cut).unwrap();
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\nhost=\"$1\"\nshift\nif [ -e '{}/'\"$host\" ]; then\n  echo \"ssh: connect to host $host port 22: Connection refused\" >&2\n  exit 255\nfi\nif [ -e '{}/'\"$host\" ] && [ \"$(pwd -P)\" = \"$(cat '{}/'\"$host\")\" ]; then\n  echo \"ssh: connect to host $host port 22: Connection timed out\" >&2\n  exit 255\nfi\ncommand=\"$*\"\nexec sh -c \"git ${{command#git-}}\"\n",
            down.display(),
            cut.display(),
            cut.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    ssh
}

/// The URL of the store `bare` at `host`.
fn url(host: &str, bare: &Path) -> String {
    format!("ssh://{host}{}", bare.display())
}

pub fn down(test_box: &TestBox, host: &str) {
    std::fs::write(test_box.path().join("down").join(host), "").unwrap();
}

pub fn up(test_box: &TestBox, host: &str) {
    std::fs::remove_file(test_box.path().join("down").join(host)).unwrap();
}

/// G1181: the store `from` reaches no one at `host`; every other store still does.
pub fn cut(test_box: &TestBox, host: &str, from: &Path) {
    let from = std::fs::canonicalize(from).unwrap();
    std::fs::write(
        test_box.path().join("cut").join(host),
        from.to_str().unwrap(),
    )
    .unwrap();
}

/// G1181: every store reaches `host` again.
pub fn mend(test_box: &TestBox, host: &str) {
    std::fs::remove_file(test_box.path().join("cut").join(host)).unwrap();
}

/// Sends the calls of the store `dir` that name an ssh URL to the box's ssh.
fn by_ssh(test_box: &TestBox, ssh: &Path, dir: &Path, bare: bool) {
    for (key, value) in [
        ("core.sshCommand", ssh.to_str().unwrap()),
        ("ssh.variant", "simple"),
    ] {
        if bare {
            test_box.git_bare(dir, &["config", key, value]);
        } else {
            test_box.git_ok(dir, &["config", key, value]);
        }
    }
}

/// Names `me` as the URL of the origin `bare` and `peer` as its peer, polled every second.
pub fn peered(test_box: &TestBox, bare: &Path, me: &str, peer: &str) {
    test_box.git_bare(bare, &["config", "bay.originUrl", me]);
    test_box.git_bare(bare, &["config", "bay.peer", peer]);
    test_box.git_bare(bare, &["config", "bay.pollS", "1"]);
}

pub fn takeover(test_box: &TestBox, origin: &Path, accept_loss: bool) -> (i32, serde_json::Value) {
    let mut cmd = test_box.bay(test_box.path());
    cmd.args(["host", "takeover", origin.to_str().unwrap()]);
    if accept_loss {
        cmd.arg("--accept-loss");
    }
    result_json(&mut cmd)
}

/// A mirroring origin that holds main at epoch 1, its peer (that copied it once when `copied`),
/// and a repository whose calls go to the origin by ssh: (hosted, origin, peer, repository).
pub fn pair(test_box: &TestBox, copied: bool) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let (hosted, origin, repo) = mirroring(test_box);
    let peer = test_box.path().join("peer.git");
    let (object_format, _) = formats();
    test_box.bay_ok(
        test_box.path(),
        &[
            "host",
            peer.to_str().unwrap(),
            "--object-format",
            &object_format,
            "--upstream",
            hosted.to_str().unwrap(),
        ],
    );
    let ssh = ssh(test_box);
    for (bare, me, other) in [
        (&origin, url(ORIGIN, &origin), url(PEER, &peer)),
        (&peer, url(PEER, &peer), url(ORIGIN, &origin)),
    ] {
        by_ssh(test_box, &ssh, bare, true);
        peered(test_box, bare, &me, &other);
    }
    test_box.git_bare(&peer, &["config", "bay.upstreamMode", "mirror"]);

    let (code, took) = takeover(test_box, &origin, false);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 1, "{took}");
    assert!(took["detail"]["from"].is_null(), "{took}");
    let served = serve_once(test_box, &origin);
    assert_eq!(served["detail"]["peer"]["role"], "holder", "{served}");
    if copied {
        let served = serve_once(test_box, &peer);
        assert_eq!(served["detail"]["peer"]["role"], "follower", "{served}");
        assert_eq!(served["detail"]["peer"]["epoch"], 1, "{served}");
        assert_eq!(served["detail"]["peer"]["copied"], true, "{served}");
        assert_eq!(value(test_box, &peer, MAIN), value(test_box, &origin, MAIN));
    }

    by_ssh(test_box, &ssh, &repo, false);
    test_box.git_ok(&repo, &["config", "bay.origin", &url(ORIGIN, &origin)]);
    (hosted, origin, peer, repo)
}

/// Lands a change from `repo`: main's new commit.
pub fn land(test_box: &TestBox, repo: &Path) -> String {
    let (id, view) = test_box.start_and_edit(repo);
    // Each landing edits the file anew, so main never holds its edits already.
    std::fs::write(view.join("src/new.rs"), format!("// {id}\nfn new() {{}}\n")).unwrap();
    let (code, landed, stderr) = merge(test_box, &view);
    assert_eq!(code, Some(0), "{landed}\n{stderr}");
    landed["detail"]["commit"]
        .as_str()
        .unwrap_or_else(|| panic!("{landed}\n{stderr}"))
        .to_owned()
}

/// The words a push of `commit` from `repo` to the origin `bare` met, when it was refused.
fn refusal(test_box: &TestBox, repo: &Path, bare: &Path, commit: &str, boot: &str) -> String {
    let out = test_box
        .git(repo)
        .env("BAY_TEST_BOOT_ID", boot)
        .args([
            "push",
            bare.to_str().unwrap(),
            &format!("{commit}:refs/heads/g1166"),
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_peer_takes_main_over_from_an_origin_that_does_not_answer_and_the_origin_then_follows() {
    let test_box = TestBox::new();
    let (hosted, origin, peer, repo) = pair(&test_box, true);
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
    let boot = boot.trim();

    // A change lands on the origin, and its peer copies it.
    let first = land(&test_box, &repo);
    assert_eq!(value(&test_box, &origin, MAIN), Some(first.clone()));
    serve_once(&test_box, &peer);
    assert_eq!(value(&test_box, &peer, MAIN), Some(first.clone()));
    let (_, doctor) = result_json(test_box.bay(&peer).arg("doctor"));
    assert_eq!(
        row(&doctor, "origin")["peer"]["role"],
        "follower",
        "{doctor}"
    );

    // The peer takes no push while the origin holds main, and no takeover while it answers.
    let said = refusal(&test_box, &repo, &peer, &first, boot);
    assert!(said.contains("ORIGIN_NOT_HOLDER"), "{said}");
    let (code, answered) = takeover(&test_box, &peer, false);
    assert_eq!(code, 10, "{answered}");
    assert_eq!(answered["reason"], "PEER_ANSWERS", "{answered}");

    // The origin stops answering, and the peer takes main over at epoch 2.
    down(&test_box, ORIGIN);
    let (code, took) = takeover(&test_box, &peer, false);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 2, "{took}");
    assert_eq!(took["detail"]["from"]["epoch"], 1, "{took}");

    // The next change lands on the peer: the store reads the epoch and goes there.
    let second = land(&test_box, &repo);
    assert_eq!(value(&test_box, &peer, MAIN), Some(second.clone()));
    assert_eq!(value(&test_box, &origin, MAIN), Some(first));
    let recorded = std::fs::read_to_string(repo.join(".git/bay/origin-down")).unwrap();
    assert_eq!(
        recorded,
        format!("peer {}\n{}\n", url(ORIGIN, &origin), url(PEER, &peer))
    );
    let served = serve_once(&test_box, &peer);
    assert_eq!(served["detail"]["peer"]["role"], "holder", "{served}");
    assert_eq!(value(&test_box, &hosted, MAIN), Some(second.clone()));

    // Back, the old origin follows the peer and takes no push.
    up(&test_box, ORIGIN);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["peer"]["role"], "follower", "{served}");
    assert_eq!(served["detail"]["peer"]["epoch"], 2, "{served}");
    assert_eq!(value(&test_box, &origin, MAIN), Some(second.clone()));
    let said = refusal(&test_box, &repo, &origin, &second, boot);
    assert!(said.contains("ORIGIN_NOT_HOLDER"), "{said}");

    // A store that sends its calls to the old origin again is told so, and goes to the peer.
    std::fs::remove_file(repo.join(".git/bay/origin-down")).unwrap();
    let third = land(&test_box, &repo);
    assert_eq!(value(&test_box, &peer, MAIN), Some(third));
}

#[test]
fn a_takeover_keeps_what_the_old_origin_sent_the_hosted_remote_after_its_peer_last_copied_it() {
    let test_box = TestBox::new();
    let (hosted, origin, peer, repo) = pair(&test_box, true);

    // The peer does not answer, so the origin lands a change alone and sends it; then the origin
    // stops answering and the peer is back.
    down(&test_box, PEER);
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, landed, stderr) = merge(&test_box, &view);
    assert_eq!(code, Some(0), "{landed}\n{stderr}");
    let commit = landed["detail"]["commit"].as_str().unwrap().to_owned();
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, MAIN), Some(commit.clone()));
    assert_ne!(value(&test_box, &peer, MAIN), Some(commit.clone()));
    down(&test_box, ORIGIN);
    up(&test_box, PEER);

    // The epoch says its holder took a landing alone: the takeover needs --accept-loss.
    let (code, stale) = takeover(&test_box, &peer, false);
    assert_eq!(code, 10, "{stale}");
    assert_eq!(stale["reason"], "PEER_COPY_STALE", "{stale}");
    assert_eq!(stale["detail"]["alone"], true, "{stale}");

    // The takeover takes the change's record from the hosted remote, and the tail takes main.
    let (code, took) = takeover(&test_box, &peer, true);
    assert_eq!(code, 0, "{took}");
    assert!(
        took["detail"]["reconciled"]["adopted"].as_u64().unwrap() > 0,
        "{took}"
    );
    let record = format!("refs/bay/changes/{id}");
    assert_eq!(
        value(&test_box, &peer, &record),
        value(&test_box, &hosted, &record)
    );
    let served = serve_once(&test_box, &peer);
    assert_eq!(served["detail"]["peer"]["role"], "holder", "{served}");
    assert_eq!(value(&test_box, &peer, MAIN), Some(commit.clone()));
    assert_eq!(value(&test_box, &hosted, MAIN), Some(commit));
}

#[test]
fn a_takeover_by_a_peer_that_never_copied_its_holder_is_refused_unless_the_loss_is_accepted() {
    let test_box = TestBox::new();
    let (_, _, peer, _) = pair(&test_box, false);
    down(&test_box, ORIGIN);

    let (code, stale) = takeover(&test_box, &peer, false);
    assert_eq!(code, 10, "{stale}");
    assert_eq!(stale["reason"], "PEER_COPY_STALE", "{stale}");
    assert!(stale["detail"]["copied_s_ago"].is_null(), "{stale}");

    let (code, took) = takeover(&test_box, &peer, true);
    assert_eq!(code, 0, "{took}");
    assert_eq!(took["detail"]["epoch"], 2, "{took}");
    assert_eq!(
        took["detail"]["reconciled"]["tail_state_copied"], false,
        "{took}"
    );
}

#[test]
fn an_origin_whose_machine_started_again_takes_no_push_until_it_reads_the_epoch() {
    let test_box = TestBox::new();
    let (_, origin, repo) = mirroring(&test_box);
    peered(
        &test_box,
        &origin,
        origin.to_str().unwrap(),
        "ssh://peer.test/nowhere.git",
    );
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    let (code, took) = result_json(
        test_box
            .bay(test_box.path())
            .env("BAY_TEST_BOOT_ID", "one")
            .args(["host", "takeover", origin.to_str().unwrap()]),
    );
    assert_eq!(code, 0, "{took}");

    // Its machine started again: it reads the epoch before it takes a push.
    let said = refusal(&test_box, &repo, &origin, &trunk, "two");
    assert!(said.contains("ORIGIN_NOT_HOLDER"), "{said}");
    let (code, served) = result_json(
        test_box
            .bay(test_box.path())
            .env("BAY_TEST_BOOT_ID", "two")
            .args(["host", "serve", origin.to_str().unwrap(), "--once"]),
    );
    assert_eq!(code, 0, "{served}");
    assert_eq!(served["detail"]["peer"]["role"], "holder", "{served}");
    let said = refusal(&test_box, &repo, &origin, &trunk, "two");
    assert!(!said.contains("ORIGIN_NOT_HOLDER"), "{said}");
}
