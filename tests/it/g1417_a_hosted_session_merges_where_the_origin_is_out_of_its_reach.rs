//! G1417 (a person asked, 2026-12-31: the hosted sessions of a team whose repository merges on its
//! own bay origin reach the hosted remote alone): with `BAY_CLOUD=1` bay talks to the hosted remote
//! only, whatever origin main's config or the clone names. The origin's serve takes the pushed branch
//! in, a runner there merges it, and the tail sends the answer back beside the branch, also in
//! `main` mode, where the hosted remote holds no other record of bay's.
//!
//! Guards to mutate:
//! - `src/repo.rs` `origin_route`: drop the `cloud::on` return (the session asks for the origin).
//! - `src/origin.rs` `kept_there`: `records` alone (no answer reaches a session in `main` mode).
//! - `src/cloud.rs` `runner_gone`: drop the read of `ORIGIN_TRUNK` (the session hears that no runner is
//!   alive, where the hosted remote never shows one).

// The origin's hooks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring_with;
use crate::support::{TestBox, result_json, write_executable};

const MAIN: &str = "refs/heads/main";
const BRANCH: &str = "refs/heads/merge/work";
const ANSWER: &str = "refs/bay/branch/merge/work";

struct Hosted<'a> {
    test_box: &'a TestBox,
    dir: PathBuf,
    asked: PathBuf,
}

impl Hosted<'_> {
    fn bay(&self, args: &[&str]) -> (i32, Value) {
        let ssh = self.test_box.path().join("no-ssh");
        let mut bay = self.test_box.bay(&self.dir);
        result_json(
            bay.env("BAY_CLOUD", "1")
                .env("GIT_SSH_COMMAND", ssh)
                .args(args),
        )
    }
}

/// A clone of `hosted` as a hosted session gets it: its origin is a machine it cannot reach, and the
/// hosted remote takes nothing but branches from it.
fn session<'a>(test_box: &'a TestBox, hosted: &Path) -> Hosted<'a> {
    let asked = test_box.path().join("asked");
    let ssh = format!("#!/bin/sh\necho asked >> '{}'\nexit 255\n", asked.display());
    write_executable(&test_box.path().join("no-ssh"), &ssh);
    write_executable(
        &hosted.join("hooks/update"),
        "#!/bin/sh\n[ \"$BAY_CLOUD\" = 1 ] || exit 0\n\
         case \"$1\" in refs/heads/*) ;; *) echo only branches >&2; exit 1 ;; esac\n",
    );
    let clone = ["clone", "-q", hosted.to_str().unwrap(), "session"];
    test_box.git_ok(test_box.path(), &clone);
    let dir = test_box.path().join("session");
    for (key, value) in [
        ("user.name", "one"),
        ("user.email", "one@example.invalid"),
        ("bay.origin", "ssh://origin.invalid/origin.git"),
    ] {
        test_box.git_ok(&dir, &["config", key, value]);
    }
    test_box.git_ok(&dir, &["switch", "-q", "-c", "work", "origin/main"]);
    Hosted {
        test_box,
        dir,
        asked,
    }
}

/// The trip of one piece of work in the origin's `mode`, to its answer in the session.
fn trip(mode: &str) {
    let test_box = TestBox::new();
    let config = "[runner]\nmerge_branches = [\"merge/*\"]\n";
    let (hosted, origin, repo) = mirroring_with(&test_box, config, None);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", mode]);
    test_box.git_bare(&origin, &["config", "bay.mainQuietS", "0"]);
    test_box.bay_ok(&repo, &["runner", "run", "--once"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], mode, "{served}");
    let session = session(&test_box, &hosted);

    std::fs::write(session.dir.join("src/b.rs"), "fn b() {}\n").unwrap();
    let (_, sent) = session.bay(&["merge", "-m", "Add b", "--wait=1"]);
    assert_eq!(sent["decision"], "queued", "{sent}");
    assert_eq!(sent["detail"]["work_sent"], "unanswered", "{sent}");
    let tip = value(&test_box, &hosted, BRANCH).unwrap();

    // The origin takes the branch in, its runner merges it, and the tail sends both back.
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &origin, BRANCH), Some(tip.clone()));
    test_box.bay_ok(&repo, &["runner", "run", "--once"]);
    serve_once(&test_box, &origin);
    let main = value(&test_box, &origin, MAIN);
    assert_eq!(value(&test_box, &hosted, MAIN), main);

    let (code, told) = session.bay(&["status"]);
    assert_eq!(code, 0, "{told}");
    assert_eq!(told["decision"], "merged", "{told}");
    assert_eq!(told["detail"]["merged"].as_str(), main.as_deref(), "{told}");
    assert!(!session.asked.exists(), "the session asked for the origin");

    // The branch deleted there, its answer goes from both.
    test_box.git_bare(&hosted, &["update-ref", "-d", BRANCH]);
    serve_once(&test_box, &origin);
    test_box.bay_ok(&repo, &["runner", "run", "--once"]);
    serve_once(&test_box, &origin);
    for bare in [&origin, &hosted] {
        assert_eq!(value(&test_box, bare, ANSWER), None);
    }
}

#[test]
fn a_session_that_reaches_the_hosted_remote_alone_merges_through_a_mirroring_origin() {
    trip("mirror");
}

#[test]
fn it_hears_its_answer_from_an_origin_that_keeps_bays_records_to_itself() {
    trip("main");
}
