//! G1318. Talks are refs of one repository, so an agent could reach only agents of the same one.
//! A repository names another as the home of its talks (`[talk] home` in the policy on main, or
//! `git config bay.talkHome` on one box): its talks are then refs of that one, and two
//! repositories that name one home reach each other.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/home.rs` `opened`: return `None` first (each repository keeps its own talks).
//! - `src/talk/home.rs` `one_of`: the two-homes refusal left out.
//! - `src/talk/accept.rs` `receive_with`: the accept of the old place left out.
//! - `src/talk/accept.rs` `accept`: `kept::send` left out (a talk kept here is never sent).
//! - `src/talk/accept.rs` `accept`: `waiting` left out (a talk not sent yet is read).
//! - `src/talk/kept.rs` `send`: the time of the first fault not written (kept for ever).
//! - `src/talk/replies.rs` `mark`: `owed` left out (a refusal over the budget is never told).
//! - `src/agent_hook.rs` `question_talks`: `home::awaited` left out (a dialog waits for a clone).
//! - `src/talk/poll.rs` `state_file`: one file for every actor of the box.
//! - `src/talk/replies.rs` `heard_file`: the clone's file though a home is named (told twice).
//! - `src/talk/judge.rs` `elsewhere`: return false (the host refuses the close of a talk about
//!   another repository's change).

// Each case runs shell scripts (the fixture's wrappers), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{Value, json};
use support::plain_talk::{APPROVALS, Plain, TALK_ON};
use support::talk::{TalkCase, hosted_talk};
use support::{TestBox, UNCHECKED_POLICY, result_json, unchecked_files};

/// Two repositories: `agent` works in `a` of the first, `agent-b` in `b` of the second.
struct Two {
    first: PathBuf,
    second: PathBuf,
    a: PathBuf,
    b: PathBuf,
}

/// A repository of its own at `<name>.git` with a clone at `<name>`, whose main holds `tables`
/// after an unchecked policy.
fn repository(test_box: &TestBox, name: &str, tables: &str) -> (PathBuf, PathBuf) {
    let remote = test_box.bare_any(&format!("{name}.git"));
    let clone = test_box.repo_without_remote_any(name);
    test_box.add_origin(&clone, &remote);
    let mut files = unchecked_files();
    assert_eq!(files[0].0, ".bay/policy.toml");
    files[0].1 = format!("{UNCHECKED_POLICY}{tables}");
    let source = format!("fn {name}() {{}}\n");
    test_box.seed_with_check(&clone, &[("src/a.rs", source.as_str())], &files);
    (remote, clone)
}

fn home_table(home: &Path) -> String {
    format!(
        "{TALK_ON}home = {:?}\n{APPROVALS}",
        home.display().to_string()
    )
}

fn two(test_box: &TestBox, home: &Path) -> Two {
    let (first, a) = repository(test_box, "first", &home_table(home));
    let (second, b) = repository(test_box, "second", &home_table(home));
    Two {
        first,
        second,
        a,
        b,
    }
}

fn bay(test_box: &TestBox, dir: &Path, actor: &str, args: &[&str]) -> (i32, Value) {
    result_json(
        test_box
            .bay(dir)
            .env("BAY_ACTOR", actor)
            .env("BAY_SESSION", format!("s-{actor}"))
            .args(args),
    )
}

fn ok(test_box: &TestBox, dir: &Path, actor: &str, args: &[&str]) -> Value {
    let (code, result) = bay(test_box, dir, actor, args);
    assert_eq!(code, 0, "{args:?}: {result}");
    result
}

fn talks(test_box: &TestBox, remote: &Path) -> Vec<String> {
    test_box
        .git_bare(
            remote,
            &["for-each-ref", "--format=%(refname)", "refs/bay/talk/"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
}

fn id_of(sent: &Value) -> String {
    sent["detail"]["talk"].as_str().unwrap().to_owned()
}

fn acked(status: &Value) -> Value {
    status["detail"]["talk_accept"]["acked"].clone()
}

fn body(test_box: &TestBox, remote: &Path, name: &str) -> Value {
    serde_json::from_str(&test_box.git_bare(remote, &["show", &format!("{name}:talk.json")]))
        .unwrap()
}

/// Lands `file` on main of `dir`'s repository as `actor`: the change's id.
fn land(test_box: &TestBox, dir: &Path, actor: &str, words: &[&str], file: &str) -> String {
    let mut args = vec!["start"];
    args.extend(words);
    args.extend(["--paths", "src/"]);
    let started = ok(test_box, dir, actor, &args);
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(view.join(file), format!("// {words:?}\n")).unwrap();
    ok(test_box, &view, actor, &["merge", "--wait"]);
    started["change"].as_str().unwrap().to_owned()
}

/// T1 and T13: the ask, its read, its reply and the read of that cross two repositories, every
/// byte of the text as it was sent.
#[test]
fn an_ask_in_one_repository_is_read_and_answered_in_another() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    let said = format!(
        "Line one: \"quotes\", 'single', `ticks` and $HOME\n\n  - indented\n{}",
        "Ä long line. ".repeat(300)
    );
    let sent = ok(test_box, &two.a, "agent", &["talk", "agent-b", &said]);
    let id = id_of(&sent);
    let name = format!("refs/bay/talk/agent-b/{id}");
    let held = talks(test_box, &home.remote);
    assert_eq!(held, std::slice::from_ref(&name), "{sent}");
    assert_eq!(talks(test_box, &two.first), Vec::<String>::new());
    let first = two.first.display().to_string();
    assert_eq!(
        body(test_box, &home.remote, &name)["in"],
        first.trim_end_matches(".git"),
    );

    let read = ok(test_box, &two.b, "agent-b", &["status"]);
    assert_eq!(acked(&read), json!([id]), "{read}");
    let shown = ok(test_box, &two.b, "agent-b", &["talk", "--show", &id]);
    assert!(
        shown["detail"]
            .to_string()
            .contains(&json!(said).to_string()),
        "{shown}"
    );
    ok(
        test_box,
        &two.b,
        "agent-b",
        &["talk", "--answer", &id, "It is read"],
    );
    assert_eq!(talks(test_box, &two.second), Vec::<String>::new());
    let back = ok(test_box, &two.a, "agent", &["talk", "--show", &id]);
    assert!(back.to_string().contains("It is read"), "{back}");
}

/// T3: a repository that is its own home, by either spelling, keeps its talks as before.
#[test]
fn a_repository_that_names_itself_is_as_one_that_names_none() {
    let home = Plain::approvals();
    let own = format!("file://{}", home.remote.display());
    home.test_box
        .git_ok(&home.a, &["config", "bay.talkHome", &own]);
    let (code, sent) = home.talk("agent", &["agent-b", "Read the note"]);
    assert_eq!(code, 0, "{sent}");
    let name = format!("refs/bay/talk/agent-b/{}", id_of(&sent));
    assert_eq!(home.body(&name)["in"], Value::Null);
    let tip = home
        .test_box
        .git(&home.a)
        .args(["rev-parse", "-q", "--verify", &name])
        .output();
    assert!(
        tip.unwrap().status.success(),
        "not a ref of the clone itself"
    );
}

/// T7: the box and main name two homes: no talk is sent to either.
#[test]
fn two_homes_named_at_once_are_refused() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    let other = two.second.display().to_string();
    test_box.git_ok(&two.a, &["config", "bay.talkHome", &other]);
    let (code, refused) = bay(test_box, &two.a, "agent", &["talk", "agent-b", "Pick"]);
    assert_ne!(code, 0, "{refused}");
    assert!(refused.to_string().contains("bay.talkHome"), "{refused}");
    assert_eq!(talks(test_box, &home.remote), Vec::<String>::new());
    assert_eq!(talks(test_box, &two.second), Vec::<String>::new());
}

/// T4: a landing in the repository a talk is about closes it in the home.
fn a_landing_closes_its_talk(test_box: &TestBox, home: &Path, two: &Two) {
    let change = land(test_box, &two.a, "agent", &["CARD-x"], "src/x.rs");
    let sent = ok(
        test_box,
        &two.a,
        "agent-c",
        &[
            "talk", "agent", "Fix x", "--kind", "delivery", "--change", &change,
        ],
    );
    let id = id_of(&sent);
    let read = ok(test_box, &two.a, "agent", &["status"]);
    assert_eq!(acked(&read), json!([id]), "{read}");
    let fix = land(
        test_box,
        &two.a,
        "agent",
        &["CARD-fix", "--fixes", &change],
        "src/x.rs",
    );
    let status = ok(test_box, &two.a, "agent", &["status"]);
    let closed = &status["detail"]["talk_accept"]["closed"][0];
    assert_eq!(closed["talk"], id.as_str(), "{status}");
    assert_eq!(closed["fixed_by"], fix.as_str(), "{status}");
    let name = format!("refs/bay/talk/agent/{id}");
    let files = test_box.git_bare(home, &["ls-tree", "-r", "--name-only", &name]);
    assert!(
        files.contains("-close.json"),
        "not closed at the home: {files}"
    );
}

#[test]
fn a_landing_in_its_repository_closes_a_talk_in_the_home() {
    let home = Plain::approvals();
    let two = two(&home.test_box, &home.remote);
    a_landing_closes_its_talk(&home.test_box, &home.remote, &two);
}

/// T5: the same with every write signed and a home whose host judges each push.
#[test]
fn a_judging_home_takes_the_close_of_a_talk_about_another_repository() {
    let case: TalkCase = hosted_talk();
    let test_box = &case.test_box;
    let two = two(test_box, &case.host);
    // `agent` and `agent-c` both work in the first repository, each with its own key.
    test_box.use_keys(&two.a, &case.keys);
    let key = case.c_key.display().to_string();
    let asker = test_box.clone_of(&two.first, "asker");
    test_box.git_ok(&asker, &["config", "bay.agentKey", &key]);
    let change = land(test_box, &two.a, "agent", &["CARD-x"], "src/x.rs");
    let args = [
        "talk", "agent", "Fix x", "--kind", "delivery", "--change", &change,
    ];
    let id = id_of(&ok(test_box, &asker, "agent-c", &args));
    let read = ok(test_box, &two.a, "agent", &["status"]);
    assert_eq!(acked(&read), json!([id]), "{read}");
    let words = ["CARD-fix", "--fixes", &change];
    land(test_box, &two.a, "agent", &words, "src/x.rs");
    let status = ok(test_box, &two.a, "agent", &["status"]);
    assert_eq!(
        status["detail"]["talk_accept"]["closed"][0]["talk"],
        id.as_str(),
        "{status}"
    );
    let files = case.files(None, &format!("refs/bay/talk/agent/{id}"));
    assert!(
        files.iter().any(|file| file.ends_with("-close.json")),
        "not closed at the home: {files:?}"
    );
}

/// T6: a talk sent while the home is out of reach goes with the sender's next read of its talks.
#[test]
fn a_talk_kept_while_the_home_is_away_is_sent_by_the_next_read() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    // The box has the home's clone already.
    ok(test_box, &two.a, "agent", &["status"]);
    let away = home.remote.with_extension("away");
    std::fs::rename(&home.remote, &away).unwrap();
    let kept = ok(
        test_box,
        &two.a,
        "agent",
        &["talk", "agent-b", "Read the note"],
    );
    assert_eq!(kept["state"], "not_pushed", "{kept}");
    std::fs::rename(&away, &home.remote).unwrap();
    assert_eq!(talks(test_box, &home.remote), Vec::<String>::new());

    // The two actors share the home's clone, so either one's read sends it.
    ok(test_box, &two.b, "agent-c", &["status"]);
    let name = format!("refs/bay/talk/agent-b/{}", id_of(&kept));
    let held = talks(test_box, &home.remote);
    assert_eq!(held, std::slice::from_ref(&name));
    // Once: a talk that left the remote since is not pushed again.
    test_box.git_bare(&home.remote, &["update-ref", "-d", &name]);
    ok(test_box, &two.a, "agent", &["status"]);
    assert_eq!(talks(test_box, &home.remote), Vec::<String>::new());
}

/// Sends a talk from `agent` to `agent-b` while the home is out of reach: its id.
fn kept(test_box: &TestBox, home: &Path, two: &Two) -> String {
    ok(test_box, &two.a, "agent", &["status"]);
    let away = home.with_extension("away");
    std::fs::rename(home, &away).unwrap();
    let args = ["talk", "agent-b", "Read the note"];
    let kept = ok(test_box, &two.a, "agent", &args);
    assert_eq!(kept["state"], "not_pushed", "{kept}");
    std::fs::rename(&away, home).unwrap();
    id_of(&kept)
}

/// The home refuses every push with `why`, until the hook at the returned path is removed.
#[cfg(unix)]
fn refusing(home: &Path, why: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let hook = home.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\necho '{why}' >&2\nexit 1\n")).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    hook
}

/// T11: a fault of the home that judges no talk loses none: the talk goes with a later read.
#[cfg(unix)]
#[test]
fn a_kept_talk_outlives_a_fault_of_the_home() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    let id = kept(test_box, &home.remote, &two);
    let hook = refusing(&home.remote, "cannot lock ref");
    ok(test_box, &two.a, "agent", &["status"]);
    assert_eq!(talks(test_box, &home.remote), Vec::<String>::new());
    // The recipient shares the clone, and reads no talk that is not sent yet.
    let early = ok(test_box, &two.b, "agent-b", &["status"]);
    assert_eq!(acked(&early), json!([]), "{early}");
    std::fs::remove_file(hook).unwrap();
    let read = ok(test_box, &two.b, "agent-b", &["status"]);
    assert_eq!(acked(&read), json!([id]), "{read}");
    let name = format!("refs/bay/talk/agent-b/{id}");
    assert_eq!(talks(test_box, &home.remote), [name]);
}

/// T13: the day a fault may last counts from the first refusal, which the talk's file keeps; after
/// it the talk is given up, and its sender is told.
#[cfg(unix)]
#[test]
fn a_kept_talk_is_given_up_a_day_after_the_first_fault() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    let id = kept(test_box, &home.remote, &two);
    refusing(&home.remote, "cannot lock ref");
    ok(test_box, &two.a, "agent", &["status"]);
    let file = clones(test_box)[0].join(".git/bay/talk-kept").join(&id);
    let text = std::fs::read_to_string(&file).unwrap();
    let (name, since) = text.split_once('\n').expect("the first refusal is kept");
    let since: u64 = since.parse().unwrap();
    std::fs::write(&file, format!("{name}\n{}", since - 23 * 3600)).unwrap();
    ok(test_box, &two.a, "agent", &["status"]);
    assert!(file.exists(), "given up within the day");
    std::fs::write(&file, format!("{name}\n{}", since - 25 * 3600)).unwrap();
    ok(test_box, &two.a, "agent", &["status"]);
    assert!(!file.exists(), "kept for ever");
    assert!(turn(test_box, &two.a, "agent").contains(&id));
}

/// The clones of talk homes this machine holds.
fn clones(test_box: &TestBox) -> Vec<PathBuf> {
    let homes = test_box.home.join(".local/state/bay/homes");
    let Ok(homes) = std::fs::read_dir(homes) else {
        return Vec::new();
    };
    homes
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

/// T14: a refusal the hour's notice budget held back is told later: nothing else lists it.
#[cfg(unix)]
#[test]
fn a_refusal_over_the_notice_budget_is_told_later() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    let id = kept(test_box, &home.remote, &two);
    let hook = refusing(&home.remote, "TALK_REFUSED: the recipient is not known");
    ok(test_box, &two.b, "agent-c", &["status"]);
    std::fs::remove_file(hook).unwrap();
    let config = two.a.join(".bay/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    let small = format!("{text}\n[hooks]\nnotice_budget_bytes = 1\n");
    test_box.commit_config(&two.a, &small);
    let said = turn(test_box, &two.a, "agent");
    assert!(!said.contains(&id), "{said}");
    test_box.commit_config(&two.a, &text);
    let said = turn(test_box, &two.a, "agent");
    assert!(said.contains(&id), "{said}");
    let said = turn(test_box, &two.a, "agent");
    assert!(!said.contains(&id), "told twice: {said}");
}

/// T15: a person's dialog does not wait for the first clone of the home.
#[test]
fn a_question_does_not_wait_for_the_first_clone_of_the_home() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    let payload = json!({"session_id": "s-agent", "cwd": two.a, "hook_event_name": "PreToolUse",
        "tool_name": "AskUserQuestion", "tool_use_id": "toolu_1", "tool_input": {"questions":
        [{"question": "Which codec?", "options": [{"label": "opus"}, {"label": "aac"}]}]}});
    hook(test_box, &two.a, "agent", "tool.ask", &payload);
    assert_eq!(clones(test_box), Vec::<PathBuf>::new());
}

/// T12: another actor's read may be the one that learns the home refuses a kept talk: its sender
/// is told, once.
#[cfg(unix)]
#[test]
fn the_sender_hears_that_its_kept_talk_was_refused() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    let id = kept(test_box, &home.remote, &two);
    let hook = refusing(&home.remote, "TALK_REFUSED: the recipient is not known");
    ok(test_box, &two.b, "agent-c", &["status"]);
    std::fs::remove_file(hook).unwrap();

    let lines = |dir: &Path, actor: &str| -> Vec<String> {
        let wait = test_box
            .bay_process(dir)
            .env("BAY_ACTOR", actor)
            .env("BAY_SESSION", format!("s-{actor}"))
            .env("BAY_TEST_TALK_POLL_MS", "1")
            .env("BAY_TEST_TALK_WAIT_S", "20")
            .args(["hook", "talk-wait"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        String::from_utf8(wait.stderr)
            .unwrap()
            .lines()
            .filter(|line| line.contains(&id))
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(lines(&two.b, "agent-c").len(), 0, "told to another actor");
    let told = lines(&two.a, "agent");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].contains("(TALK_REFUSED): it is not sent"),
        "{told:?}"
    );
    assert_eq!(lines(&two.a, "agent").len(), 0, "told twice");
    assert_eq!(talks(test_box, &home.remote), Vec::<String>::new());
}

/// T8: a talk open when the repository named its home is read, answered and seen where it is.
#[test]
fn a_talk_of_the_time_before_the_home_is_still_read_and_answered() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let (remote, a) = repository(test_box, "first", &format!("{TALK_ON}{APPROVALS}"));
    let b = test_box.clone_of(&remote, "b-first");
    let sent = ok(
        test_box,
        &a,
        "agent",
        &["talk", "agent-b", "Read the old note"],
    );
    let old = id_of(&sent);
    assert_eq!(talks(test_box, &remote).len(), 1);
    let url = home.remote.display().to_string();
    for clone in [&a, &b] {
        test_box.git_ok(clone, &["config", "bay.talkHome", &url]);
    }
    let new = id_of(&ok(
        test_box,
        &a,
        "agent",
        &["talk", "agent-b", "Read the new note"],
    ));
    assert_eq!(talks(test_box, &home.remote).len(), 1);

    let read = ok(test_box, &b, "agent-b", &["status"]);
    assert_eq!(acked(&read), json!([new, old]), "{read}");
    for id in [&old, &new] {
        let back = ok(test_box, &b, "agent-b", &["talk", "--answer", id, "taken"]);
        assert_eq!(back["state"], "answered", "{back}");
    }
    assert_eq!(talks(test_box, &remote).len(), 1, "the old talk moved");
    let shown = ok(test_box, &a, "agent", &["talk", "--show", &old]);
    assert!(shown.to_string().contains("taken"), "{shown}");
}

/// T10: one actor waits in both repositories on one box: a talk to it wakes one of the two waits,
/// and the reply to a talk it sent wakes one wait, once.
#[test]
fn one_actor_in_two_repositories_is_woken_once() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    let asked = id_of(&ok(
        test_box,
        &two.b,
        "agent-b",
        &["talk", "agent", "Pick the codec", "--decision", "codec"],
    ));
    let wait = |dir: &Path, session: &str, limit: &str| {
        test_box
            .bay_process(dir)
            .env("BAY_ACTOR", "agent")
            .env("BAY_SESSION", session)
            .env("BAY_TEST_TALK_POLL_MS", "1")
            .env("BAY_TEST_TALK_WAIT_S", limit)
            .args(["hook", "talk-wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let both = |limit: &str| {
        let waits = [wait(&two.a, "s-one", limit), wait(&two.b, "s-two", limit)];
        waits.map(|wait| String::from_utf8(wait.wait_with_output().unwrap().stderr).unwrap())
    };
    let told = |said: &[String; 2], id: &str| said.iter().filter(|one| one.contains(id)).count();

    // Long enough for several polls of each wait: the one not woken ends at its limit.
    let said = both("300");
    assert_eq!(told(&said, &asked), 1, "{said:?}");

    let sent = id_of(&ok(
        test_box,
        &two.a,
        "agent",
        &["talk", "agent-b", "Pick the rate", "--decision", "rate"],
    ));
    ok(test_box, &two.b, "agent-b", &["status"]);
    ok(
        test_box,
        &two.b,
        "agent-b",
        &["talk", "--answer", &sent, "fast"],
    );
    let said = wait(&two.a, "s-one", "300").wait_with_output().unwrap();
    let said = String::from_utf8(said.stderr).unwrap();
    assert!(said.contains(&sent), "{said}");
    let said = both("300");
    assert_eq!(told(&said, &sent), 0, "told again: {said:?}");
}

/// What `bay hook <event>` says to a session of `actor` in `dir`.
fn hook(test_box: &TestBox, dir: &Path, actor: &str, event: &str, payload: &Value) -> String {
    let mut child = test_box
        .bay_process(dir)
        .env("BAY_ACTOR", actor)
        .args(["hook", event])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    std::io::Write::write_all(&mut stdin, payload.to_string().as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn turn(test_box: &TestBox, dir: &Path, actor: &str) -> String {
    let payload = json!({"session_id": format!("s-{actor}"), "cwd": dir,
        "hook_event_name": "UserPromptSubmit", "prompt": "Go on"});
    hook(test_box, dir, actor, "turn.start", &payload)
}

/// T9: two actors of one box share the home's clone, and the poll of one does not hold back the
/// other's.
#[test]
fn one_actors_poll_does_not_hold_back_anothers() {
    let home = Plain::approvals();
    let test_box = &home.test_box;
    let two = two(test_box, &home.remote);
    let sent = ok(
        test_box,
        &two.a,
        "agent",
        &["talk", "agent-b", "Read the note"],
    );
    turn(test_box, &two.a, "agent");
    let told = turn(test_box, &two.b, "agent-b");
    assert!(told.contains(&id_of(&sent)), "{told}");
}
