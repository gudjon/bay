//! G1419 (a person asked, 2026-12-31: the threads of a hosted project could merge, but ask no other
//! agent anything): with `BAY_CLOUD=1`, `bay talk` pushes what the session says as a branch of its own; a
//! runner sends it under the session's own `cloud-…` name, and keeps the replies and the talks to the
//! session where the session reads them.
//!
//! Guards to mutate:
//! - `src/cloud_talk.rs` `made_by`: leave the name's digits out (a session's own commit speaks as another
//!   session), or leave the signature out (a commit that only names the key does).
//! - `src/cloud_talk.rs` `take`: leave out the name that was signed (a copy of a branch under a like name says
//!   all of it again), or forget a mail with its branch (so does the branch, deleted and pushed again).
//! - `src/cloud_talk.rs` `say`: ask no `waits` (words that wait are said twice once others were answered).
//! - `src/cloud_talk.rs` `speak`: note no `tried` for the second thing said, or note all of them at once.
//! - `src/cloud_talk.rs` `say`: take any tip for its own (it signs the words another one pushed there).
//! - `src/talk/send.rs` `tried`: find none (a runner that died after a send sends it again).
//! - `src/cloud_talk.rs` `speak`: pass over another runner's claim (both speak).
//! - `src/cloud_talk.rs` `speak`: leave the `last` filter in `take` out (what was said is said again).
//! - `src/cloud_talk.rs` `look`: read no talk to the session (it never hears a question).
//! - `src/cloud_talk.rs` `not_its_own`: refuse nothing (it replies in a talk of two others).
//! - `src/talk/accept.rs` `accept`: drop the `Reader::One` arm (reading one talk reads them all).
//! - `src/branches.rs` `fetch`: leave the mailboxes out (nothing a session says is heard).
//! - `src/cloud_talk.rs` `show`: say no `Read` (the sender never hears that it was read).
//! - `src/branches.rs` `taken`: drop `is_mailbox` (a wide pattern merges a mailbox into main).

#![cfg(unix)]

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring_with;
use crate::support::{TestBox, result_json, write_executable};

const CONFIG: &str = "[runner]\nmerge_branches = [\"merge/*\"]\n";
/// One that names the mailboxes too.
const WIDE: &str = "[runner]\nmerge_branches = [\"b*\"]\n";
const POLICY: &str = "revision = 1\nunchecked = true\n\n[policy]\nsigning = \"approvals\"\n\n[talk]\nenabled = true\n";

struct Project {
    test_box: TestBox,
    hosted: PathBuf,
    origin: PathBuf,
    repo: PathBuf,
    session: PathBuf,
}

impl Project {
    fn new(config: &str) -> Self {
        let test_box = TestBox::new();
        let (hosted, origin, repo) = mirroring_with(&test_box, config, Some(POLICY));
        write_executable(
            &hosted.join("hooks/update"),
            "#!/bin/sh\n[ \"$BAY_CLOUD\" = 1 ] || exit 0\n\
             case \"$1\" in refs/heads/*) ;; *) echo only branches >&2; exit 1 ;; esac\n",
        );
        let clone = ["clone", "-q", hosted.to_str().unwrap(), "session"];
        test_box.git_ok(test_box.path(), &clone);
        let session = test_box.path().join("session");
        Self::named(&test_box, &session);
        Self {
            test_box,
            hosted,
            origin,
            repo,
            session,
        }
    }

    /// A clone where a session works on its first branch.
    fn named(test_box: &TestBox, session: &Path) {
        for (key, value) in [("user.name", "one"), ("user.email", "one@example.invalid")] {
            test_box.git_ok(session, &["config", key, value]);
        }
        test_box.git_ok(
            session,
            &["switch", "-q", "-c", "claude/fix", "origin/main"],
        );
    }

    /// Another session of the project, on a branch of the same name.
    fn beside(mut self) -> (Self, PathBuf) {
        let clone = ["clone", "-q", self.hosted.to_str().unwrap(), "beside"];
        self.test_box.git_ok(self.test_box.path(), &clone);
        let beside = self.test_box.path().join("beside");
        Self::named(&self.test_box, &beside);
        let first = std::mem::replace(&mut self.session, beside);
        (self, first)
    }

    /// Every talk to the steward, ended ones too, as the origin holds them.
    fn to_steward(&self) -> usize {
        let args = [
            "for-each-ref",
            "--format=%(refname)",
            "refs/bay/talk/steward/",
        ];
        self.test_box.git_ok(&self.origin, &args).lines().count()
    }

    /// bay in the hosted session.
    fn cloud(&self, args: &[&str]) -> Value {
        let mut bay = self.test_box.bay(&self.session);
        result_json(bay.env("BAY_CLOUD", "1").args(args)).1
    }

    /// bay as the agent `name` on a machine of the project.
    fn agent(&self, name: &str, args: &[&str]) -> Value {
        let mut bay = self.test_box.bay(&self.repo);
        result_json(bay.env("BAY_ACTOR", name).args(args)).1
    }

    /// What passes by itself: the origin takes the branches in, a runner passes, the tail sends.
    fn round(&self) {
        serve_once(&self.test_box, &self.origin);
        // The look of a pass comes each half minute.
        let _ = std::fs::remove_file(self.repo.join(".git/bay/cloud-talk.json"));
        self.test_box
            .bay_ok(&self.repo, &["runner", "run", "--once"]);
        serve_once(&self.test_box, &self.origin);
    }

    /// Says `args` in the session while the rest of the project runs, and gives its result.
    fn said(&self, args: &[&str]) -> Value {
        std::thread::scope(|scope| {
            // On a busy machine a minute may pass first: the same command again waits on.
            let saying = scope.spawn(|| {
                let mut said = self.cloud(args);
                for _ in 0..9 {
                    if said["state"] != "handed_on" {
                        break;
                    }
                    said = self.cloud(args);
                }
                said
            });
            while !saying.is_finished() {
                self.round();
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            saying.join().unwrap()
        })
    }

    /// How often the session's talk `id` was read, as its sender sees it.
    fn acks(&self, id: &str) -> usize {
        let shown = self.agent("steward", &["talk", "--show", id]);
        let entries = shown["detail"]["entries"].as_array().unwrap();
        let ack = |entry: &&Value| entry["kind"] == "ack";
        entries.iter().filter(ack).count()
    }

    fn talks(&self) -> Vec<Value> {
        let status = self.cloud(&["status"]);
        status["detail"]["talk"]["talks"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }
}

/// The public key of the session in `clone`: its type and its blob.
fn key_of(clone: &Path) -> String {
    let key = std::process::Command::new("ssh-keygen")
        .args(["-y", "-f"])
        .arg(clone.join(".git/bay/cloud-key"))
        .output()
        .unwrap();
    let key = String::from_utf8(key.stdout).unwrap();
    let words: Vec<&str> = key.split_whitespace().take(2).collect();
    words.join(" ")
}

fn main_of(test_box: &TestBox, bare: &Path) -> Option<String> {
    value(test_box, bare, "refs/heads/main")
}

#[test]
fn it_asks_an_agent_reads_the_answer_and_answers_a_question_to_it() {
    let project = Project::new(CONFIG);
    project.agent(
        "steward",
        &["talk", "--first-time", "--no-reply", "ann", "hello"],
    );

    let sent = project.said(&["talk", "steward", "Which port is free?"]);
    assert_eq!(sent["state"], "sent", "{sent}");
    let id = sent["detail"]["id"].as_str().unwrap().to_owned();
    let name = sent["detail"]["name"].as_str().unwrap().to_owned();
    assert!(name.starts_with("cloud-fix-"), "{name}");

    // The agent sees a talk like any other, from the session's own name.
    let waiting = project.agent("steward", &["talk", "--waiting", "steward"]);
    let row = &waiting["detail"]["talks"][0];
    assert_eq!(row["talk"].as_str(), Some(id.as_str()), "{waiting}");
    assert_eq!(row["from"].as_str(), Some(name.as_str()), "{waiting}");
    let answered = project.agent("steward", &["talk", "--answer", &id, "4300"]);
    assert_eq!(answered["decision"], "ok", "{answered}");
    project.round();
    let shown = project.cloud(&["talk", "--show", &id]);
    assert_eq!(shown["detail"]["replies"][0]["value"], "4300", "{shown}");

    // A question to the session: read once the session read it, and answered from there.
    let asked = project.agent("steward", &["talk", &name, "Are you done?"]);
    assert_eq!(asked["state"], "sent", "{asked}");
    let question = asked["detail"]["talk"].as_str().unwrap().to_owned();
    let other = project.agent("steward", &["talk", &name, "And the other one?"]);
    let other = other["detail"]["talk"].as_str().unwrap().to_owned();
    project.round();
    let there = project.talks();
    let there = there.iter().find(|row| row["id"] == question.as_str());
    assert_eq!(there.unwrap()["what"], "Are you done?");
    assert_eq!(
        project.acks(&question),
        0,
        "its mail holds it; it has not read it"
    );
    project.cloud(&["talk", "--show", &question]);
    project.round();
    assert_eq!(project.acks(&question), 1);
    assert_eq!(project.acks(&other), 0, "it read the one, not the other");
    let answer = project.said(&["talk", "--answer", &question, "Yes, all of it."]);
    assert_eq!(answer["decision"], "ok", "{answer}");
    let shown = project.agent("steward", &["talk", "--show", &question]);
    assert_eq!(
        shown["detail"]["answer"]["value"], "Yes, all of it.",
        "{shown}"
    );

    // Nothing was said twice.
    project.round();
    let status = project.agent("steward", &["talk", "--waiting", "steward"]);
    assert_eq!(
        status["detail"]["talks"].as_array().unwrap().len(),
        0,
        "{status}"
    );
}

#[test]
fn a_pushed_branch_speaks_as_no_other_agent() {
    let project = Project::new(WIDE);
    let main = main_of(&project.test_box, &project.hosted);
    project.agent(
        "steward",
        &["talk", "--first-time", "--no-reply", "ann", "hello"],
    );
    let sent = project.said(&["talk", "steward", "First."]);
    let name = sent["detail"]["name"].as_str().unwrap();
    let mine = format!("refs/heads/bay-talk/{name}");
    let tip = value(&project.test_box, &project.hosted, &mine).unwrap();
    // One has the name of an agent; one is no mailbox, has no date, and comes first.
    let tree = project
        .test_box
        .git_ok(&project.session, &["rev-parse", "HEAD^{tree}"]);
    let raw = project.test_box.path().join("raw");
    let text = format!(
        "tree {}\nauthor a <a> \ncommitter a <a> \n\nx\n",
        tree.trim()
    );
    std::fs::write(&raw, text).unwrap();
    let literal = [
        "hash-object",
        "-t",
        "commit",
        "-w",
        "--literally",
        raw.to_str().unwrap(),
    ];
    let junk = project.test_box.git_ok(&project.session, &literal);
    let as_ann = format!("{tip}:refs/heads/bay-talk/cloud-ops");
    let broken = format!(
        "{}:refs/heads/bay-talk/cloud-a-0000000000000000",
        junk.trim()
    );
    project.test_box.git_ok(
        &project.session,
        &["push", "-q", "origin", &as_ann, &broken],
    );
    project.round();
    project.round();
    let waiting = project.agent("steward", &["talk", "--waiting", "steward"]);
    let talks = waiting["detail"]["talks"].as_array().unwrap();
    assert_eq!(talks.len(), 1, "{waiting}");
    assert_eq!(talks[0]["from"], name, "{waiting}");

    // An id of a talk between two others brings it no word of that talk.
    let theirs = project.agent("steward", &["talk", "ann", "Between us two."]);
    let id = theirs["detail"]["talk"].as_str().unwrap().to_owned();
    let refused = project.said(&["talk", "--backbrief", &id, "done"]);
    assert_eq!(refused["decision"], "blocked", "{refused}");
    project.round();
    assert!(
        project.talks().iter().all(|row| row["id"] != id.as_str()),
        "{:?}",
        project.talks()
    );
    assert_eq!(main_of(&project.test_box, &project.hosted), main);

    // Work that would merge under any other name of the pattern, beside work that does.
    let git = |args: &[&str]| project.test_box.git_ok(&project.session, args);
    for (file, branch) in [("hidden", "bay-talk/work"), ("plain", "b-work")] {
        git(&["switch", "-q", "--detach", "origin/main"]);
        std::fs::write(project.session.join(file), "x\n").unwrap();
        git(&["add", file]);
        git(&["commit", "-q", "-m", file]);
        let work = format!("HEAD:refs/heads/{branch}");
        git(&["push", "-q", "origin", &work]);
    }
    let files = || {
        let args = ["ls-tree", "-r", "--name-only", "main"];
        project.test_box.git_ok(&project.hosted, &args)
    };
    for _ in 0..10 {
        if files().contains("plain") {
            break;
        }
        project.round();
    }
    project.round();
    assert!(files().contains("plain"), "{}", files());
    assert!(!files().contains("hidden"), "no mailbox is work");
}

#[test]
fn nobody_else_who_may_push_speaks_as_a_session() {
    let project = Project::new(CONFIG);
    let hello = ["talk", "--first-time", "--no-reply", "ann", "hello"];
    project.agent("steward", &hello);
    let sent = project.said(&["talk", "steward", "Mine."]);
    let name = sent["detail"]["name"].as_str().unwrap().to_owned();
    let mailbox = format!("refs/heads/bay-talk/{name}");
    let (project, first) = project.beside();
    let git = |dir: &Path, args: &[&str]| project.test_box.git_ok(dir, args).trim().to_owned();

    // Another session, on a branch of the same name, has a name of its own.
    let other = project.said(&["talk", "steward", "Of the other."]);
    let theirs = other["detail"]["name"].as_str().unwrap().to_owned();
    assert_ne!(theirs, name);
    assert_eq!(project.to_steward(), 2);

    // Its own signed words, pushed as the first one's: one more of them, so that a number is new.
    let more = project.said(&["talk", "steward", "More of the other."]);
    assert_eq!(more["state"], "sent", "{more}");
    let tip = value(
        &project.test_box,
        &project.hosted,
        &format!("refs/heads/bay-talk/{theirs}"),
    );
    let copied = format!("+{}:{mailbox}", tip.unwrap());
    git(&project.session, &["push", "-q", "origin", &copied]);
    project.round();
    project.round();
    assert_eq!(project.to_steward(), 3, "a copy of another session's words");

    // The first one's public key beside words it never signed.
    let forged = serde_json::json!({"schema": "bay.cloud-said/1", "key": key_of(&first),
        "name": name, "said": [{"n": 7, "do": "talk", "to": "steward", "what": "Forged."}]});
    std::fs::write(project.session.join("said.json"), forged.to_string()).unwrap();
    git(&project.session, &["add", "said.json"]);
    git(&project.session, &["commit", "-q", "-m", "forged"]);
    let forged = format!("+HEAD:{mailbox}");
    git(&project.session, &["push", "-q", "origin", &forged]);
    project.round();
    project.round();
    assert_eq!(project.to_steward(), 3, "words its key did not sign");

    // The same words, signed with the other session's own key.
    let key = project.session.join(".git/bay/cloud-key");
    let key = format!("user.signingKey={}", key.display());
    let ssh = ["-c", "gpg.format=ssh", "-c", &key];
    let words = std::fs::read_to_string(project.session.join("said.json")).unwrap();
    let mut words: Value = serde_json::from_str(&words).unwrap();
    words["key"] = key_of(&project.session).into();
    std::fs::write(project.session.join("said.json"), words.to_string()).unwrap();
    git(&project.session, &["add", "said.json"]);
    let commit = [&ssh[..], &["commit", "-q", "-S", "-m", "signed"]].concat();
    git(&project.session, &commit);
    git(&project.session, &["push", "-q", "origin", &forged]);
    project.round();
    project.round();
    assert_eq!(project.to_steward(), 3, "another key than its name ends in");

    // The session itself speaks on, and signs none of what stood there.
    let project = Project {
        session: first,
        ..project
    };
    let again = project.said(&["talk", "steward", "Mine again."]);
    assert_eq!(again["state"], "sent", "{again}");
    assert_eq!(again["detail"]["name"], name.as_str());
    project.round();
    assert_eq!(project.to_steward(), 4);
}

#[test]
fn a_runner_that_dies_after_it_sent_a_talk_sends_it_once() {
    let project = Project::new(CONFIG);
    let hello = ["talk", "--first-time", "--no-reply", "ann", "hello"];
    project.agent("steward", &hello);
    let sent = project.said(&["talk", "steward", "Which port is free?"]);
    let id = sent["detail"]["id"].as_str().unwrap().to_owned();
    let mail = format!(
        "refs/bay/branch/bay-talk/{}",
        sent["detail"]["name"].as_str().unwrap()
    );
    // Its answer ends the talk.
    let answered = project.agent("steward", &["talk", "--answer", &id, "4300"]);
    assert_eq!(answered["decision"], "ok", "{answered}");
    let git = |dir: &Path, args: &[&str]| project.test_box.git_ok(dir, args).trim().to_owned();

    // The mail as the runner left it when it died between the send and its record.
    let claimed = git(
        &project.origin,
        &["log", "--format=%H", "--grep=(claimed)", "-1", &mail],
    );
    let wind_back = || {
        for dir in [&project.origin, &project.repo] {
            git(dir, &["update-ref", &mail, &claimed]);
        }
    };
    wind_back();
    // Another runner leaves it to the one that claimed it a moment ago.
    let old = project
        .test_box
        .git(&project.repo)
        .args(["config", "bay.runnerName"])
        .output()
        .unwrap();
    git(&project.repo, &["config", "bay.runnerName", "another"]);
    project.round();
    assert_eq!(git(&project.origin, &["rev-parse", &mail]), claimed);
    let old = String::from_utf8(old.stdout).unwrap();
    if old.trim().is_empty() {
        git(&project.repo, &["config", "--unset", "bay.runnerName"]);
    } else {
        git(&project.repo, &["config", "bay.runnerName", old.trim()]);
    }
    project.round();
    assert_ne!(git(&project.origin, &["rev-parse", &mail]), claimed);
    assert_eq!(project.to_steward(), 1, "the same talk, not a second one");
    let shown = project.cloud(&["talk", "--show", &id]);
    assert_eq!(shown["detail"]["replies"][0]["value"], "4300", "{shown}");

    // The same words said anew are a new talk.
    let again = project.said(&["talk", "steward", "Which port is free?"]);
    assert_eq!(again["state"], "sent", "{again}");
    assert_ne!(again["detail"]["id"], id.as_str());
    assert_eq!(project.to_steward(), 2);
}

#[test]
fn a_copy_of_what_a_session_said_says_nothing_again() {
    let project = Project::new(CONFIG);
    let hello = ["talk", "--first-time", "--no-reply", "ann", "hello"];
    project.agent("steward", &hello);
    let sent = project.said(&["talk", "steward", "Once."]);
    let name = sent["detail"]["name"].as_str().unwrap().to_owned();
    // An open talk would hide it: the same ask joins that one.
    let id = sent["detail"]["id"].as_str().unwrap();
    let answered = project.agent("steward", &["talk", "--answer", id, "yes"]);
    assert_eq!(answered["decision"], "ok", "{answered}");
    let git = |dir: &Path, args: &[&str]| project.test_box.git_ok(dir, args).trim().to_owned();
    let mailbox = format!("refs/heads/bay-talk/{name}");
    let tip = value(&project.test_box, &project.hosted, &mailbox).unwrap();
    git(&project.session, &["fetch", "-q", "origin", &mailbox]);

    // Under a name that ends in the same digits.
    let digits = name.rsplit('-').next().unwrap();
    let copy = format!("{tip}:refs/heads/bay-talk/cloud-copy-{digits}");
    git(&project.session, &["push", "-q", "origin", &copy]);
    project.round();
    project.round();
    assert_eq!(project.to_steward(), 1, "a copy under another name");

    // Under its own name, once the branch was gone.
    let gone = format!(":{mailbox}");
    git(&project.session, &["push", "-q", "origin", &gone]);
    project.round();
    project.round();
    let there = value(&project.test_box, &project.origin, &mailbox);
    assert_eq!(there, None, "the origin saw it go");
    let back = format!("{tip}:{mailbox}");
    git(&project.session, &["push", "-q", "origin", &back]);
    project.round();
    project.round();
    assert_eq!(project.to_steward(), 1, "a branch pushed again");
}

#[test]
fn words_that_wait_are_never_said_twice() {
    let project = Project::new(CONFIG);
    let hello = ["talk", "--first-time", "--no-reply", "ann", "hello"];
    project.agent("steward", &hello);
    // The host signs its commits with a program of its own.
    let signs = ["config", "gpg.ssh.program", "/nonexistent/host-signer"];
    project.test_box.git_ok(&project.session, &signs);

    // No runner passes for the minute the session waits, twice.
    let first = ["talk", "steward", "First."];
    let second = ["talk", "steward", "Second."];
    for words in [first, second] {
        let waits = project.cloud(&words);
        assert_eq!(waits["state"], "handed_on", "{waits}");
    }
    let sent = project.said(&second);
    assert_eq!(sent["state"], "sent", "{sent}");
    let sent = project.said(&["talk", "steward", "Third."]);
    assert_eq!(sent["state"], "sent", "{sent}");

    // The first is answered by now, so that the same words would be a new talk.
    let talks = project.talks();
    let asked = talks.iter().find(|row| row["what"] == "First.");
    let id = asked.unwrap()["id"].as_str().unwrap();
    let answered = project.agent("steward", &["talk", "--answer", id, "yes"]);
    assert_eq!(answered["decision"], "ok", "{answered}");
    let again = project.said(&first);
    assert_eq!(again["detail"]["id"], id, "{again}");
    assert_eq!(again["state"], "sent", "{again}");
    assert_eq!(project.to_steward(), 3);
    let shown = project.agent(
        "steward",
        &["talk", "--show", again["detail"]["id"].as_str().unwrap()],
    );
    assert_eq!(shown["detail"]["what"], "First.", "{shown}");

    // The runner noted each of the two just before it sent it, never both at once.
    let mail = format!(
        "refs/bay/branch/bay-talk/{}",
        again["detail"]["name"].as_str().unwrap()
    );
    for (how, noted) in [("(claimed)", 1), ("(trying)", 2)] {
        let grep = format!("--grep={how}");
        let log = ["log", "--reverse", "--format=%H", &grep, &mail];
        let commits = project.test_box.git_ok(&project.origin, &log);
        let commit = commits.lines().next().unwrap().to_owned();
        let file = format!("{commit}:mail.json");
        let mail = project.test_box.git_ok(&project.origin, &["show", &file]);
        let mail: Value = serde_json::from_str(&mail).unwrap();
        assert_eq!(mail["tried"].as_object().unwrap().len(), noted, "{how}");
    }
}
