//! G1130 (BACKLOG 522 item 1, a fleet laptop 2026-12-11: no command sent a question's choices;
//! only the question tool's hook set them). `bay talk` takes a question talk's choices,
//! `--option <label>[=<description>]` once each, and `--multi-select`, and sends the body the hook
//! sends for the same question.
//!
//! Guards to mutate: `src/main.rs` `talk`: drop the options from the ask (the body holds none);
//! `talk_option`: keep the whole text as the label.

use crate::support;

use serde_json::Value;
use support::talk::{TalkCase, hosted_talk};

use crate::g358_a_question_is_a_talk_the_session_opens_and_ends::{fixture, hook};

/// The body of the talk ref `name` on the host.
fn body(case: &TalkCase, name: &str) -> Value {
    let text = case
        .test_box
        .git_bare(&case.host, &["show", &format!("{name}:talk.json")]);
    serde_json::from_str(&text).unwrap()
}

/// `bay talk agent-c <args>` from `agent-b`'s clone: its exit code and result.
fn ask(case: &TalkCase, args: &[&str]) -> (i32, Value) {
    support::result_json(
        case.test_box
            .bay(&case.b)
            .env("BAY_ACTOR", "agent-b")
            .args(["talk", "agent-c"])
            .args(args),
    )
}

#[test]
fn options_from_the_command_make_the_body_the_hook_makes() {
    let case = hosted_talk();
    let (code, sent) = ask(
        &case,
        &[
            "Which colour should the button be?",
            "--decision",
            "question:cmd:0",
            "--context",
            "Button colour",
            "--option",
            "Red=Set the button to red",
            "--option",
            "Blue=Set the button to blue",
        ],
    );
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap();
    let asked = body(&case, &format!("refs/bay/talk/agent-c/{id}"));

    // The question tool asks the same question; its hook sends agent-b a talk.
    let call = fixture(
        "claude-code-2.1.310",
        "01-PreToolUse-AskUserQuestion.json",
        "s-q",
        &case.b,
    );
    hook(&case, "tool.ask", &call);
    let hooked = case.test_box.git_bare(
        &case.host,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/bay/talk/agent-b/",
        ],
    );
    let hooked = body(&case, hooked.lines().next().unwrap());
    for field in ["kind", "what", "context", "options", "multi_select"] {
        assert_eq!(asked[field], hooked[field], "{field}: {asked} {hooked}");
    }
    assert_eq!(asked["options"][1]["description"], "Set the button to blue");
}

#[test]
fn several_choices_a_fifth_and_choices_off_a_question() {
    let case = hosted_talk();
    let (code, sent) = ask(
        &case,
        &[
            "Which colours?",
            "--decision",
            "question:cmd:1",
            "--option",
            "Red",
            "--option",
            "Blue",
            "--multi-select",
        ],
    );
    assert_eq!(code, 0, "{sent}");
    let id = sent["detail"]["talk"].as_str().unwrap();
    let asked = body(&case, &format!("refs/bay/talk/agent-c/{id}"));
    assert_eq!(asked["multi_select"], true, "{asked}");
    assert_eq!(
        asked["options"][0],
        serde_json::json!({"label": "Red"}),
        "{asked}"
    );

    let mut five = vec!["Which colour?", "--decision", "question:cmd:2"];
    for label in ["A", "B", "C", "D", "E"] {
        five.extend(["--option", label]);
    }
    let (code, refused) = ask(&case, &five);
    assert_ne!(code, 0, "{refused}");
    assert!(
        refused.to_string().contains("at most 4 options"),
        "{refused}"
    );

    let (code, refused) = ask(
        &case,
        &["Which colour?", "--decision", "colour", "--option", "Red"],
    );
    assert_ne!(code, 0, "{refused}");
    assert!(
        refused.to_string().contains("belongs to a question talk"),
        "{refused}"
    );
}
