//! G1131 (BACKLOG 522 item 2, a fleet laptop 2026-12-11: a question talk's close could not say
//! what became of its answer). The `ended` close of a question talk says whether the question
//! tool took the talk's answer: `taken` true, or `taken` false and the `reason`, `ANSWER_LATE`
//! (an answer came after the tool's wait ended) or `NO_ANSWER` (G358). The host refuses an ended
//! close that names one without the other, and `taken` on any other close.
//!
//! Guards to mutate: `src/agent_hook.rs` `ask`: remember no taken talk (the close reads not
//! taken); `src/talk/accept.rs` `end_questions`: name `NO_ANSWER` always (a late answer reads as
//! none); `src/talk/judge.rs` `ended`: take any `taken` and `reason`.

use crate::support;

use serde_json::Value;
use support::talk::TalkCase;

use crate::g358_a_question_is_a_talk_the_session_opens_and_ends::{fixture, hook as step};
use crate::g360_a_persons_answer_reaches_the_agent_as_theirs::{
    alice_answers, call, case, hook, reply, talks,
};

/// The session `s-q` goes on: its next prompt ends its question talks.
fn go_on(case: &TalkCase) {
    let prompt = fixture(
        "claude-code-2.1.302",
        "02-UserPromptSubmit.json",
        "s-q",
        &case.b,
    );
    step(case, "turn.start", &prompt);
}

/// The close entry of the talk ref `name` on the host.
fn close_of(case: &TalkCase, name: &str) -> Value {
    let git = |args: &[&str]| case.test_box.git_bare(&case.host, args);
    let entries = git(&["ls-tree", "-r", "--name-only", name, "entries/"]);
    let close = entries
        .lines()
        .find(|path| path.ends_with("-close.json"))
        .unwrap_or_else(|| panic!("the question talk stayed open: {entries}"));
    serde_json::from_str(&git(&["show", &format!("{name}:{close}")])).unwrap()
}

#[test]
fn an_answer_the_question_tool_took_closes_as_taken() {
    let case = case(30);
    let child = hook(&case, &call(&case, "01-PreToolUse-AskUserQuestion.json"));
    let names = talks(&case, 1);
    alice_answers(&case, &names[0], "Blue");
    let reply = reply(child);
    assert_eq!(
        reply["hookSpecificOutput"]["permissionDecision"], "allow",
        "{reply}"
    );

    go_on(&case);
    let close = close_of(&case, &names[0]);
    assert_eq!(close["state"], "ended", "{close}");
    assert_eq!(close["taken"], true, "{close}");
    assert!(close.get("reason").is_none(), "{close}");
}

#[test]
fn an_answer_after_the_wait_closes_as_not_taken_and_late() {
    let case = case(2);
    let child = hook(&case, &call(&case, "01-PreToolUse-AskUserQuestion.json"));
    let names = talks(&case, 1);
    // The wait ends with no answer, so the product's own dialog opens; the answer comes after.
    assert_eq!(reply(child), Value::Null);
    alice_answers(&case, &names[0], "Blue");

    go_on(&case);
    let close = close_of(&case, &names[0]);
    assert_eq!(close["state"], "ended", "{close}");
    assert_eq!(close["taken"], false, "{close}");
    assert_eq!(close["reason"], "ANSWER_LATE", "{close}");
}
