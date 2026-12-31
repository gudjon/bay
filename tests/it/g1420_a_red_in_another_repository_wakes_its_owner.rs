//! G1420: a red of main wakes the session that owns it, also when the session works in another
//! repository of its box.
//!
//! A session's hooks and its idle wait read the runners' logs of the repository they run in. A
//! session that merged into a second one and broke main there was told by nothing: the runner
//! wrote its `red_owner` event to a log the session never reads.
//!
//! Guards to mutate: `src/awaiting.rs` `note`: the `follow` call left out (the session has no place
//! in the other logs); `src/notice.rs` `MainReds::hear`: `hear_elsewhere` left out;
//! `Reds::hear_from`: `also_live` left empty (a session that does not own the red takes it), and
//! `write` left out (the next wait wakes it again).

#![cfg(unix)]

use std::path::Path;
use std::process::Output;

use crate::g630_a_red_that_fails_on_a_new_unit_tells_the_merge_on_its_paths::Suite;
use crate::g1315_a_red_wakes_its_idle_owner_on_any_machine::hook;
use crate::support::{check_files, passing_result};

fn said(out: &Output) -> (Option<i32>, String) {
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.code(), text)
}

#[test]
fn a_red_in_another_repository_wakes_the_session_that_broke_it_once() {
    let suite = Suite::new();
    suite.land(&["base", "--paths", "src"], &|view| {
        std::fs::write(view.join("src/base.rs"), "x\n").unwrap();
    });
    suite.run();

    // GIVEN two sessions at work in one repository, with no hook in the other
    let home = suite.test_box().repo_any("home-repo");
    suite.test_box().seed_with_check(
        &home,
        &[("src/a.rs", "fn a() {}\n")],
        &check_files("true", &passing_result(1), 1, 60),
    );
    let start = |session: &str| {
        let started = hook(&suite, &home, "session.start", session);
        assert!(started.status.success(), "{started:?}");
    };
    start("s-owner");
    start("s-other");
    let away = suite.elsewhere();
    let land = |session: &str, file: &str, unit: Option<&str>| {
        suite.land_in(
            &away,
            Some(session),
            &[file, "--paths", "src", "units"],
            &|view: &Path| {
                std::fs::write(view.join(format!("src/{file}.rs")), "x\n").unwrap();
                if let Some(unit) = unit {
                    std::fs::write(view.join("units").join(unit), "fail\n").unwrap();
                }
            },
        )
    };
    // WHEN both merge in the other, and the merge of one breaks its main
    land("s-other", "fine", None);
    suite.run();
    let broke = land("s-owner", "broke", Some("t1"));
    let quiet = said(&hook(&suite, &home, "talk-wait", "s-owner"));
    assert_eq!(quiet.0, Some(0), "no red yet: {quiet:?}");
    suite.run();
    assert_eq!(suite.red()[0]["check"], "suite");
    std::thread::sleep(std::time::Duration::from_secs(2));

    // THEN the wait of the session that owns the red wakes it, and says where main is red; the
    // other session's does not while the owner is live (a test's live window is 4 s)
    start("s-owner");
    let other = said(&hook(&suite, &home, "talk-wait", "s-other"));
    assert_eq!(other.0, Some(0), "{other:?}");
    let (code, text) = said(&hook(&suite, &home, "talk-wait", "s-owner"));
    assert_eq!(code, Some(2), "{text}");
    assert!(text.contains(&broke) && text.contains("suite"), "{text}");
    assert!(text.contains("elsewhere)"), "{text}");

    // AND it is told once
    let again = said(&hook(&suite, &home, "talk-wait", "s-owner"));
    assert_eq!(again.0, Some(0), "{again:?}");
}
