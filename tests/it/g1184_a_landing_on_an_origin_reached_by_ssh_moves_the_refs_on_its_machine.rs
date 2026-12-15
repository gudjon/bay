//! G1184. A landing on an origin reached by ssh moves the refs on the origin's machine.
//!
//! Asked 2026-12-15 (the owner: the runner that merges moves main on the origin's machine, so the
//! merge and the ref move stay local there). A landing whose push goes to a bay origin by ssh
//! sends one request over the ssh a Git push of the store uses, and `bay host take` on the
//! origin's machine judges it with the origin's own judge and moves the refs in one transaction
//! whose reflog says `bay: landed in place by ssh`. Nothing needs setting, and the URL forms and
//! ssh settings Git reads all work: `ssh://host/path`, scp-like `host:path`, a port, the
//! `ssh` and `simple` variants. A machine that sets `bay.landInPlace false`, and an origin's
//! machine with no bay on its search path, push as before, and their reflog says `push`.
//!
//! The guards to mutate: `land` in `src/inplace.rs` asks `ssh::land` for an ssh origin (leave it
//! out, and every landing here reads `push`); `wanted` in `src/inplace/ssh.rs` reads
//! `bay.landInPlace` (ignore it, and the second test's first landing reads
//! `bay: landed in place by ssh`); `ssh_args` passes the port (leave it out, and the third test
//! finds no `-p 2222` in what ssh was given).

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::value;
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring;
use crate::support;

use support::{TestBox, result_json};

const MAIN: &str = "refs/heads/main";

/// The host name of the origin's machine.
const ORIGIN: &str = "origin.test";

/// The reflog message of a ref a landing moved by ssh.
const BY_SSH: &str = "bay: landed in place by ssh";

/// A stand-in for ssh: it drops ssh's options and the host, notes each call in `<box>/ssh.log`,
/// and runs Git's commands with git and bay's with the bay under test, unless `<box>/no-bay`
/// exists, as on a machine with no bay.
fn ssh(test_box: &TestBox) -> PathBuf {
    let ssh = test_box.path().join("box-ssh");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -o|-p|-P) shift 2 ;;\n    -*) shift ;;\n    *) break ;;\n  esac\ndone\nshift\ncommand=\"$*\"\ncase \"$command\" in\n  git-*) exec sh -c \"git ${{command#git-}}\" ;;\n  bay\\ *)\n    if [ -e '{no_bay}' ]; then\n      echo 'sh: 1: bay: not found' >&2\n      exit 127\n    fi\n    exec sh -c \"'{bay}' ${{command#bay }}\" ;;\nesac\necho \"sh: 1: $command: not found\" >&2\nexit 127\n",
        log = test_box.path().join("ssh.log").display(),
        no_bay = test_box.path().join("no-bay").display(),
        bay = env!("CARGO_BIN_EXE_bay"),
    );
    support::write_executable(&ssh, &script);
    ssh
}

/// A mirroring origin, and a repository whose calls go to it by ssh at `url` (the origin's path
/// in it as `{}`), with the ssh `variant`: (origin, repository).
fn by_ssh(test_box: &TestBox, url: &str, variant: &str) -> (PathBuf, PathBuf) {
    let (_, origin, repo) = mirroring(test_box);
    let ssh = ssh(test_box);
    test_box.git_ok(&repo, &["config", "core.sshCommand", ssh.to_str().unwrap()]);
    test_box.git_ok(&repo, &["config", "ssh.variant", variant]);
    let url = url.replace("{}", origin.to_str().unwrap());
    test_box.git_ok(&repo, &["config", "bay.origin", &url]);
    (origin, repo)
}

/// The reflog message of the origin's latest move of its trunk.
fn moved_by(test_box: &TestBox, origin: &Path) -> String {
    test_box.git_bare(origin, &["reflog", "show", "-n1", "--format=%gs", MAIN])
}

/// Lands one change from a new view of `repo` that adds `src/{name}.rs`; its landed commit.
fn land(test_box: &TestBox, repo: &Path, name: &str) -> String {
    let (_, view) = test_box.start_and_edit(repo);
    std::fs::write(
        view.join(format!("src/{name}.rs")),
        format!("fn {name}() {{}}\n"),
    )
    .unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    landed["detail"]["commit"]
        .as_str()
        .unwrap_or_else(|| panic!("{landed}"))
        .to_owned()
}

#[test]
fn a_landing_on_an_origin_reached_by_ssh_moves_the_refs_on_its_machine() {
    let test_box = TestBox::new();
    let (origin, repo) = by_ssh(&test_box, &format!("ssh://{ORIGIN}{{}}"), "simple");

    let first = land(&test_box, &repo, "first");
    assert_eq!(value(&test_box, &origin, MAIN), Some(first.clone()));
    assert_eq!(moved_by(&test_box, &origin), BY_SSH);
    // The landing's tracking ref moved with it, as a push moves it.
    assert_eq!(
        test_box.git_ok(&repo, &["rev-parse", "refs/remotes/origin/main"]),
        first
    );

    // The next landing builds on the first, and the origin holds every object of its trunk.
    let second = land(&test_box, &repo, "second");
    assert_eq!(value(&test_box, &origin, MAIN), Some(second.clone()));
    assert_eq!(moved_by(&test_box, &origin), BY_SSH);
    let parents = test_box.git_bare(&origin, &["rev-list", "--parents", "-n1", &second]);
    assert!(
        parents.split(' ').any(|parent| parent == first),
        "{parents}"
    );
    test_box.git_bare(&origin, &["fsck", "--connectivity-only", "--no-dangling"]);
}

#[test]
fn a_machine_that_turns_it_off_or_an_origin_machine_with_no_bay_pushes() {
    let test_box = TestBox::new();
    let (origin, repo) = by_ssh(&test_box, &format!("ssh://{ORIGIN}{{}}"), "simple");

    test_box.git_ok(&repo, &["config", "bay.landInPlace", "false"]);
    let first = land(&test_box, &repo, "first");
    assert_eq!(value(&test_box, &origin, MAIN), Some(first));
    assert_eq!(moved_by(&test_box, &origin), "push");

    // On again, the origin's machine has no bay: the landing pushes.
    test_box.git_ok(&repo, &["config", "--unset", "bay.landInPlace"]);
    std::fs::write(test_box.path().join("no-bay"), "").unwrap();
    let second = land(&test_box, &repo, "second");
    assert_eq!(value(&test_box, &origin, MAIN), Some(second));
    assert_eq!(moved_by(&test_box, &origin), "push");
}

#[test]
fn an_scp_like_url_and_an_ssh_port_reach_the_origin_as_a_push_would() {
    let test_box = TestBox::new();
    let (origin, repo) = by_ssh(&test_box, &format!("{ORIGIN}:{{}}"), "simple");

    let first = land(&test_box, &repo, "first");
    assert_eq!(value(&test_box, &origin, MAIN), Some(first));
    assert_eq!(moved_by(&test_box, &origin), BY_SSH);

    // OpenSSH's words for a port.
    let url = format!("ssh://{ORIGIN}:2222{}", origin.display());
    test_box.git_ok(&repo, &["config", "bay.origin", &url]);
    test_box.git_ok(&repo, &["config", "ssh.variant", "ssh"]);
    let second = land(&test_box, &repo, "second");
    assert_eq!(value(&test_box, &origin, MAIN), Some(second));
    assert_eq!(moved_by(&test_box, &origin), BY_SSH);
    let log = std::fs::read_to_string(test_box.path().join("ssh.log")).unwrap();
    let took = format!("-p 2222 {ORIGIN} bay host take '{}'", origin.display());
    assert!(log.lines().any(|line| line == took), "{log}");
}
