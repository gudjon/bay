//! G1372 (a panel, 2026-12-28: `bay status --actor` took 2.6-3.3 s and 2 s of CPU for each agent it
//! shows, every 30 s, where the read of its own listing at `--deadline 0` took 0.02 s). A look at an
//! actor at `--deadline 0` answers with what any reader on this machine last had saved for that
//! actor, and has it read again behind it.
//!
//! Guards to mutate:
//! - `src/status.rs` `of_actor`: without its `from_store` (each look builds its answer), or saving no
//!   answer that has a warning (G1375: each look at a name with no work builds it again).
//! - `src/saved.rs` `file`: `shared` always false (another reader builds its own).

// Each case runs shell scripts (the fixture's wrappers), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::time::{Duration, Instant};

use serde_json::Value;
use support::plain_talk::Plain;
use support::result_json;

/// What `reader` sees of `actor` at `--deadline 0`, an answer older than `after_s` read again.
fn look(case: &Plain, reader: &str, actor: &str, after_s: &str) -> Value {
    let (code, look) = result_json(
        case.test_box
            .bay(&case.a)
            .env("BAY_ACTOR", reader)
            .env("BAY_TEST_REFRESH_AFTER_S", after_s)
            .args(["status", "--actor", actor, "--deadline", "0"]),
    );
    assert_eq!(code, 0, "{look}");
    look["detail"].clone()
}

fn start(case: &Plain, intent: &str, path: &str) {
    let args = ["start", intent, "--paths", path];
    let mut start = case.test_box.bay(&case.a);
    let (code, started) = result_json(start.env("BAY_ACTOR", "agent-b").args(args));
    assert_eq!(code, 0, "{started}");
}

#[test]
fn a_second_look_is_the_saved_one_and_the_store_is_read_again_behind_it() {
    // GIVEN agent-b with a live change, and one look at it
    let case = Plain::approvals();
    start(&case, "Edit b", "src/b.rs");
    let first = look(&case, "agent", "agent-b", "3600");
    assert!(first["from_store"].is_null(), "{first}");

    // WHEN another reader looks
    let second = look(&case, "agent-c", "agent-b", "3600");

    // THEN it is served the first one's answer, whole
    assert_eq!(second["from_store"], true, "{second}");
    assert_eq!(second["changes"], first["changes"], "{second}");
    assert_eq!(second["actor"], "agent-b", "{second}");

    // AND once agent-b starts another change, a later look shows it
    start(&case, "Edit c", "src/c.rs");
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let later = look(&case, "agent", "agent-b", "0");
        assert_eq!(later["from_store"], true, "{later}");
        if later["changes"].as_array().unwrap().len() == 2 {
            break;
        }
        assert!(Instant::now() < until, "never read again: {later}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_look_without_a_deadline_reads_the_store() {
    let case = Plain::approvals();
    start(&case, "Edit b", "src/b.rs");
    look(&case, "agent", "agent-b", "3600");
    start(&case, "Edit c", "src/c.rs");
    let (code, now) = case.bay("agent", &["status", "--actor", "agent-b"]);
    assert_eq!(code, 0, "{now}");
    assert_eq!(
        now["detail"]["changes"].as_array().unwrap().len(),
        2,
        "{now}"
    );
}

#[test]
fn a_name_nothing_holds_is_kept_with_its_warning_until_it_has_work() {
    // GIVEN a look at a name nothing here holds
    let case = Plain::approvals();
    let first = look(&case, "agent", "agent-b", "3600");
    assert!(first["from_store"].is_null(), "{first}");
    assert_eq!(first["warnings"][0]["code"], "actor_unseen", "{first}");

    // THEN the next look is the saved one, and still warns
    let second = look(&case, "agent", "agent-b", "3600");
    assert_eq!(second["from_store"], true, "{second}");
    assert_eq!(second["warnings"][0]["code"], "actor_unseen", "{second}");

    // AND once that actor has work, a later look shows it and warns no more
    start(&case, "Edit b", "src/b.rs");
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let later = look(&case, "agent", "agent-b", "0");
        if later["warnings"].as_array().unwrap().is_empty() {
            assert_eq!(later["changes"].as_array().unwrap().len(), 1, "{later}");
            break;
        }
        assert!(Instant::now() < until, "never read again: {later}");
        std::thread::sleep(Duration::from_millis(100));
    }
}
