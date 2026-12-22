//! G1268 (a fleet measurement, 2026-12-22: 121 of 332 `red_owner` wakes in eight days asked a
//! session that the same red had just woken for another of its changes, 16 at once the most, each
//! with a fix of its own to run). A red that names several changes of a session wakes it once,
//! for the newest; the log holds the event of each.
//!
//! Guards to mutate, in `src/red_owner.rs`: `leads`' `one == session` (a session is told for
//! another's change); `told_one`'s return for `With::Other` (each change is told).

#![cfg(unix)]

use crate::g630_a_red_that_fails_on_a_new_unit_tells_the_merge_on_its_paths::Suite;

#[test]
fn a_red_that_names_two_changes_of_a_session_wakes_it_once() {
    let suite = Suite::new();
    suite.land(&["base", "--paths", "src"], &|view| {
        std::fs::write(view.join("src/base.rs"), "x\n").unwrap();
    });
    suite.run();

    // GIVEN three merges on suite's paths since it passed, two of them one session's
    let cause = suite.land_as(
        Some("s-one"),
        &["cause", "--paths", "src", "units"],
        &|view| {
            std::fs::write(view.join("src/cause.rs"), "x\n").unwrap();
            std::fs::write(view.join("units/t1"), "fail\n").unwrap();
        },
    );
    let other = suite.land_as(Some("s-two"), &["other", "--paths", "src"], &|view| {
        std::fs::write(view.join("src/other.rs"), "x\n").unwrap();
    });
    let newer = suite.land_as(Some("s-one"), &["newer", "--paths", "src"], &|view| {
        std::fs::write(view.join("src/newer.rs"), "x\n").unwrap();
    });
    let doc = suite.land(&["doc", "--paths", "conf"], &|view| {
        std::fs::write(view.join("conf/doc"), "x\n").unwrap();
    });

    // WHEN suite fails on the tip, with no culprit
    suite.run();
    let red = suite.red();
    assert!(red[0]["culprit"].is_null(), "no culprit is pinned: {red}");

    // THEN each session is woken once, the first for its newer change
    let wakes = suite.red_wakes();
    let mut told: Vec<&str> = wakes
        .iter()
        .map(|wake| wake["change"].as_str().unwrap())
        .collect();
    told.sort_unstable();
    let mut want = [other.as_str(), newer.as_str()];
    want.sort_unstable();
    assert_eq!(told, want, "{wakes:?}");

    // AND the log holds an event for each of the three
    let events = suite.red_owner_events();
    let of = |change: &str| {
        let mut named = events.iter().filter(|event| event["change"] == change);
        let event = named
            .next()
            .unwrap_or_else(|| panic!("{change}: {events:?}"));
        assert!(named.next().is_none(), "one event a change: {events:?}");
        event
    };
    assert_eq!(of(&cause)["told_with"], newer.as_str());
    assert!(of(&cause)["wake"].is_null());
    assert_eq!(of(&newer)["more_of_yours"], 1);
    assert_eq!(of(&newer)["wake"]["result"], "woken");
    assert!(of(&other)["more_of_yours"].is_null());
    assert!(events.iter().all(|event| event["change"] != doc.as_str()));

    // AND a later pass tells no one again
    suite.run();
    assert_eq!(suite.red_wakes().len(), 2, "a session is told once");
    assert_eq!(
        suite.red_owner_events().len(),
        3,
        "an event is written once"
    );
}
