//! G1074 (BACKLOG 506, 468b; a fleet finding, 2026-12-06: 172 of one remote's 306 talks were
//! open, with no entry for two weeks past their reply time). No close ever came to such a talk, so
//! compaction (G1034) never moved it. A runner's idle pass over the ref budget now closes each
//! quiet talk of its own shards as `lapsed`, signed by its runner key, and a later pass moves it
//! as any closed talk. The host takes a lapsed close from any agent or runner key, only once the
//! talk's last entry and its reply time are both `[retention] talk_lapse_s` (two weeks unless set)
//! behind its clock, and only when it names its state alone.
//!
//! Guards to mutate (each makes a case here fail):
//! - `src/talk/lapse.rs` `lapsed`: the reply time dropped (the talk owed in 20 days closes).
//! - `src/talk/judge.rs` `lapsed`: answering `Ok` (the close inside the lapse is taken).
//! - `src/talk/judge.rs` `close`: the lapsed arm after the `who` check (agent-c's close is
//!   refused).
//! - `src/talk/judge.rs` `lapsed`: the field check dropped (the close naming `by` is taken).
//! - `src/executor.rs` the idle pass: the lapse step dropped (no talk closes).

#![cfg(unix)]

use crate::g1034_a_closed_talk_past_its_window_moves_into_its_shard::{SKEW, host, land};
use crate::support;

use std::path::Path;

use serde_json::{Value, json};
use support::result_json;
use support::shards::push;
use support::talk::{TalkCase, canonical, contents, forge, from_now, talk_ref};

const DAY: u64 = 86_400;

/// The default lapse, a day and an hour more, in seconds: a talk sent now and owed in an hour is
/// quiet on a clock this far on.
pub(crate) fn past_the_lapse() -> String {
    (bay::config::DEFAULT_TALK_LAPSE_S + DAY + 3600).to_string()
}

/// A discovery talk from `agent` to `agent-b` about `decision`, owed a reply `secs` from now: its
/// id.
pub(crate) fn sent(case: &TalkCase, what: &str, decision: &str, secs: u64) -> String {
    let follow_up = from_now(secs);
    let (code, sent) = case.talk(
        "agent",
        &[
            "agent-b",
            what,
            "--kind",
            "discovery",
            "--decision",
            decision,
            "--follow-up",
            &follow_up,
        ],
    );
    assert_eq!(code, 0, "{sent}");
    sent["detail"]["talk"].as_str().unwrap().to_owned()
}

/// Runner passes in `executor`, its talk clock skewed by `skew`, until `done`, at most 12: what
/// each ran. A step that failed fails the case.
pub(crate) fn passes_until(
    case: &TalkCase,
    executor: &Path,
    skew: Option<&str>,
    done: impl Fn(&TalkCase) -> bool,
) -> Vec<Value> {
    let mut passes = Vec::new();
    for _ in 0..12 {
        if done(case) {
            return passes;
        }
        let mut cmd = case.test_box.bay(executor);
        cmd.args(["runner", "run", "--once"]);
        if let Some(skew) = skew {
            cmd.env(SKEW, skew);
        }
        let (code, ran) = result_json(&mut cmd);
        assert_eq!(code, 0, "{ran}");
        for step in ran["detail"]["ran"].as_array().into_iter().flatten() {
            assert!(step.get("error").is_none(), "{ran}");
        }
        passes.push(ran);
    }
    assert!(done(case), "not done after 12 passes: {passes:?}");
    passes
}

#[test]
fn a_runner_closes_a_quiet_talk_as_lapsed_and_a_later_pass_moves_it() {
    let case = host();
    let quiet = sent(&case, "Pick the wire format", "wire-format", 3600);
    let owed = sent(&case, "Pick the log format", "log-format", 20 * DAY);
    let (quiet_ref, owed_ref) = (talk_ref("agent-b", &quiet), talk_ref("agent-b", &owed));
    let opened = case
        .host_tip(&quiet_ref)
        .expect("the quiet talk is on the host");
    let owed_tip = case.host_tip(&owed_ref);
    let executor = case.test_box.clone_of(&case.host, "executor");
    case.test_box.use_keys(&executor, &case.keys);

    // WHEN a cut chain moves on today's clock THEN no talk closes
    let first = format!("refs/bay/changes/{}", land(&case, "first.rs"));
    passes_until(&case, &executor, None, |case| {
        case.host_tip(&first).is_none()
    });
    assert_eq!(case.host_tip(&quiet_ref).as_deref(), Some(opened.as_str()));
    assert_eq!(case.host_tip(&owed_ref), owed_tip);

    // WHEN a cut chain moves fifteen days and an hour on
    // (the loop ends at the pass that closes it: on this clock the next pass moves it)
    let skew = past_the_lapse();
    land(&case, "second.rs");
    let passes = passes_until(&case, &executor, Some(&skew), |case| {
        case.host_tip(&quiet_ref).as_deref() != Some(opened.as_str())
    });

    // THEN the runner closed the quiet talk as lapsed, and not the talk owed in 20 days
    let lapsed: Vec<&Value> = passes
        .iter()
        .flat_map(|ran| ran["detail"]["ran"].as_array().into_iter().flatten())
        .filter_map(|step| step.get("lapsed"))
        .collect();
    assert_eq!(lapsed, [&json!([quiet_ref])], "{passes:?}");
    let tip = case
        .host_tip(&quiet_ref)
        .expect("the closed talk is on the host");
    let close: Value = serde_json::from_str(&case.test_box.git_bare(
        &case.host,
        &["show", &format!("{tip}:entries/0001-close.json")],
    ))
    .unwrap();
    assert_eq!(close["state"], "lapsed", "{close}");
    assert_eq!(
        close["actor"],
        json!({"name": support::EXECUTOR, "session": "runner"}),
        "{close}"
    );
    assert_eq!(case.host_tip(&owed_ref), owed_tip);

    // AND a later pass moves the lapsed talk into its shard, and it shows as lapsed
    let third = format!("refs/bay/changes/{}", land(&case, "third.rs"));
    passes_until(&case, &executor, Some(&skew), |case| {
        case.host_tip(&quiet_ref).is_none() && case.host_tip(&third).is_none()
    });
    assert_eq!(case.host_tip(&owed_ref), owed_tip, "the owed talk moved");
    let (code, shown) = result_json(case.bay_as("agent-c").args(["talk", "--show", &quiet]));
    assert_eq!(code, 0, "{shown}");
    assert_eq!(shown["detail"]["closed"], "lapsed", "{shown}");
}

#[test]
fn the_host_takes_a_lapsed_close_by_any_agent_only_past_the_lapse_naming_its_state_alone() {
    let case = host();
    let quiet = sent(&case, "Pick the wire format", "wire-format", 3600);
    let owed = sent(&case, "Pick the log format", "log-format", 20 * DAY);
    let skew = past_the_lapse();
    let past = [(SKEW, skew.as_str())];
    // A lapsed close of talk `id` by `agent-c`, who is not its `who`, with `extra` fields,
    // pushed with `envs`: whether the host took it, and its stderr.
    let close = |id: &str, extra: &[(&str, &str)], envs: &[(&str, &str)]| {
        let name = talk_ref("agent-b", id);
        case.test_box.git_ok(
            &case.c,
            &["fetch", "-q", "origin", &format!("+{name}:{name}")],
        );
        let held = case.local_tip(&case.c, &name).unwrap();
        let at = bay::live::unix_now();
        let mut entry = json!({"schema": "bay.talk/1", "entry": "close", "talk": id,
            "actor": {"name": "agent-c", "session": "s-agent-c"}, "state": "lapsed",
            "at": bay::clock::rfc3339_of(at)});
        for (field, value) in extra {
            entry[*field] = json!(value);
        }
        let mut files = contents(&case.c, &held);
        files.push(("entries/0001-close.json".to_owned(), canonical(&entry)));
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let commit = forge(&case.c, &case.c_key, "agent-c", Some(&held), &files, at);
        push(&case.test_box, &case.c, &[format!("{commit}:{name}")], envs)
    };
    let lapse_days = bay::config::DEFAULT_TALK_LAPSE_S / DAY;
    let too_early = |id: &str| {
        format!(
            "talk {id} closes as lapsed only {lapse_days} days after both its last entry and its reply time"
        )
    };

    // Inside the lapse, on today's clock.
    let (taken, stderr) = close(&quiet, &[], &[]);
    assert!(!taken, "a close inside the lapse was taken");
    assert!(stderr.contains(&too_early(&quiet)), "{stderr}");
    // Past the lapse, naming the talk that superseded it.
    let (taken, stderr) = close(&quiet, &[("by", owed.as_str())], &past);
    assert!(!taken, "a lapsed close naming `by` was taken");
    assert!(
        stderr.contains("a lapsed close names its state alone, not `by`"),
        "{stderr}"
    );
    // Past the lapse of its last entry, inside the lapse of its reply time.
    let (taken, stderr) = close(&owed, &[], &past);
    assert!(
        !taken,
        "a close inside the lapse of the reply time was taken"
    );
    assert!(stderr.contains(&too_early(&owed)), "{stderr}");

    // AND past the lapse, by an agent the talk does not name, the close is taken
    let (taken, stderr) = close(&quiet, &[], &past);
    assert!(taken, "{stderr}");
    let tip = case
        .host_tip(&talk_ref("agent-b", &quiet))
        .expect("the closed talk is on the host");
    let closed: Value = serde_json::from_str(&case.test_box.git_bare(
        &case.host,
        &["show", &format!("{tip}:entries/0001-close.json")],
    ))
    .unwrap();
    assert_eq!(closed["state"], "lapsed", "{closed}");
    assert_eq!(closed["actor"]["name"], "agent-c", "{closed}");
}
