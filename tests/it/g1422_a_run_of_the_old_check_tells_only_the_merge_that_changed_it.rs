//! G1422 (seen 2027-01-01: a merge moved a folder and named it in the check's policy entry in
//! one change; its own run, judged by the entry from before it, failed, and thirteen merges were
//! told of the red, which the next run cleared four minutes later). A post run judges a landing
//! with its first parent's check (G91), so a failure of the landing that changed the check says
//! nothing yet of the check main has. That landing's change is told so, and wakes no session; the
//! merges before it are told only once the changed check fails.
//!
//! The same red told six merges of a unit that had passed on main 50 minutes before: the red's own
//! units had not run since an older landing, so its range held that unit's failure, and not its
//! pass.
//!
//! Guards to mutate, in `src/red_owner.rs`: each call of `old_check_owner` (`before` is told);
//! `old_check_run`'s `new_check_failed`, `changed_check` and age tests (the red is never told);
//! `new_units`' test of a later pass (`two` is told a second time).

// Each case runs shell scripts (the adapter), so these run on Unix only.
#![cfg(unix)]

use std::path::Path;

use crate::g630_a_red_that_fails_on_a_new_unit_tells_the_merge_on_its_paths::Suite;

/// The changes the `red_owner` events name, oldest first.
fn told(suite: &Suite) -> Vec<String> {
    suite
        .red_owner_events()
        .iter()
        .map(|event| event["change"].as_str().unwrap().to_owned())
        .collect()
}

/// Replaces `old` with `new` in the check's adapter.
fn edit_adapter(view: &Path, old: &str, new: &str) {
    let adapter = view.join("scripts/bay-check");
    let text = std::fs::read_to_string(&adapter).unwrap();
    assert!(text.contains(old), "{text}");
    std::fs::write(&adapter, text.replace(old, new)).unwrap();
}

/// Lands `before` on `src/`, then `changer`, which makes unit t1 say `fail` and edits the adapter
/// (`new` for `old`), and runs the check. Returns `changer`.
fn red_by_the_old_check(suite: &Suite, old: &str, new: &str) -> String {
    suite.land(&["before", "--paths", "src"], &|view| {
        std::fs::write(view.join("src/before.rs"), "x\n").unwrap();
    });
    let changer = suite.land(
        &["changer", "--paths", "src", "units", "scripts/bay-check"],
        &|view| {
            std::fs::write(view.join("src/changer.rs"), "x\n").unwrap();
            std::fs::write(view.join("units/t1"), "fail\n").unwrap();
            edit_adapter(view, old, new);
        },
    );
    let ran = suite.run();
    let red = suite.red();
    assert_eq!(red[0]["changed_check"], true, "{red} {ran}");
    changer
}

/// The one event is `changer`'s: its own run was the old check's. No session is woken.
fn only_the_changer_is_told(suite: &Suite, changer: &str) {
    let events = suite.red_owner_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["change"], changer, "{events:?}");
    assert_eq!(events[0]["old_check"], true, "{events:?}");
    let line = events[0]["line"].as_str().unwrap();
    assert!(
        line.contains("the next run of the changed check decides"),
        "{line}"
    );
    assert!(!line.contains("Fix it"), "{line}");
    assert!(suite.red_wakes().is_empty(), "{:?}", suite.red_wakes());
}

#[test]
fn a_red_the_changed_check_clears_is_told_to_the_change_that_changed_it_alone() {
    // GIVEN a change whose unit fails under the old check and passes under the one it brings.
    let suite = Suite::new();
    let changer = red_by_the_old_check(&suite, "= fail ]", "= broken ]");
    only_the_changer_is_told(&suite, &changer);

    // WHEN the next landing on the check's paths runs the changed check, which passes.
    suite.land(&["next", "--paths", "src"], &|view| {
        std::fs::write(view.join("src/next.rs"), "x\n").unwrap();
    });
    suite.run();

    // THEN the red is gone, and no one else was told.
    assert_eq!(suite.red(), serde_json::json!([]));
    only_the_changer_is_told(&suite, &changer);
}

#[test]
fn a_red_the_changed_check_fails_too_is_told_as_before() {
    // GIVEN a change whose unit fails under the old check and under the one it brings.
    let suite = Suite::new();
    let changer = red_by_the_old_check(&suite, "#!/bin/sh\n", "#!/bin/sh\n# edited\n");
    only_the_changer_is_told(&suite, &changer);

    // WHEN the changed check runs on the next landing and fails as well.
    suite.land(&["next", "--paths", "src"], &|view| {
        std::fs::write(view.join("src/next.rs"), "x\n").unwrap();
    });
    suite.run();

    // THEN the changer, where the check was first seen failing, is told of the red and woken.
    assert_eq!(told(&suite), [changer.as_str(), changer.as_str()]);
    assert_eq!(
        suite.red_owner_events()[1]["old_check"],
        serde_json::Value::Null
    );
    let wakes = suite.red_wakes();
    assert_eq!(wakes.len(), 1, "{wakes:?}");
    assert_eq!(wakes[0]["change"], changer.as_str(), "{wakes:?}");
}

/// A suite whose check runs the units its changed paths name (`src/<unit>`) and the ones the red
/// asks for, each of which passed on main. `one` breaks t3; `two` removes it and breaks t2, and
/// the failing run says nothing of t3; t2 is mended. Main is green with no pass of t3 since `one`,
/// so a later red of t3 starts there and holds t2's failure and its pass. Returns `two`.
fn a_red_no_pass_ended(suite: &Suite) -> String {
    suite.land(
        &["sel", "--paths", "src", "units", "scripts/bay-check"],
        &|view| {
            std::fs::write(view.join("src/sel.rs"), "x\n").unwrap();
            std::fs::write(view.join("units/t3"), "pass\n").unwrap();
            edit_adapter(
                view,
                "wanted=$(ls units)",
                "wanted=$(printf '%s' \"$changed\" | tr ',' '\\n' | sed -n 's|^\"src/\\(t[0-9]\\)\"$|\\1|p')",
            );
            // A unit asked for that main no longer has is gone.
            edit_adapter(
                view,
                "[ -f \"units/$u\" ] || continue",
                "[ -f \"units/$u\" ] || { gone=\"$gone${gone:+,}\\\"$u\\\"\"; continue; }",
            );
            edit_adapter(
                view,
                r#""completed":%s},"checks":[%s]}' "$commit" "$tree" "$n" "$n""#,
                r#""completed":%s,"gone":[%s]},"checks":[%s]}' "$commit" "$tree" "$n" "$n" "$gone""#,
            );
        },
    );
    suite.run();
    // A pass of the changed check, so no later red is the one that changed it.
    touches(suite, &["t1", "t2", "t3"]);
    let one = breaks(suite, "t3");
    // As the red's fix: another change on the check's paths would be checked before it merges.
    let two = suite.land(
        &["two", "--paths", "src", "units", "--fixes", &one],
        &|view| {
            std::fs::write(view.join("src/t2"), "two\n").unwrap();
            std::fs::write(view.join("units/t2"), "fail\n").unwrap();
            std::fs::remove_file(view.join("units/t3")).unwrap();
        },
    );
    suite.run();
    suite.land(&["mend", "--paths", "units"], &|view| {
        std::fs::write(view.join("units/t2"), "pass\n").unwrap();
    });
    suite.run();
    assert_eq!(suite.red(), serde_json::json!([]));
    // `one` broke t3, and then is one of two that may have broken t2.
    assert_eq!(told(suite), [&one, &one, &two].map(String::as_str));
    two
}

/// Lands a change on `src/` that makes the check run `units`, which pass.
fn touches(suite: &Suite, units: &[&str]) {
    suite.land(&["touch", "--paths", "src"], &|view| {
        for unit in units {
            std::fs::write(view.join("src").join(unit), "base\n").unwrap();
        }
    });
    suite.run();
    assert_eq!(suite.red(), serde_json::json!([]));
}

/// Lands a change that breaks `unit`, and runs the check, which fails.
fn breaks(suite: &Suite, unit: &str) -> String {
    // New text each time, so that the unit's path is a changed one when it breaks again.
    let text = format!("broken, {} told\n", told(suite).len());
    let change = suite.land(&[unit, "--paths", "src", "units"], &|view| {
        std::fs::write(view.join("src").join(unit), &text).unwrap();
        std::fs::write(view.join("units").join(unit), "fail\n").unwrap();
    });
    suite.run();
    assert_eq!(suite.red()[0]["check"], "suite", "{unit}");
    change
}

#[test]
fn a_unit_new_in_a_run_of_the_old_check_is_told_to_the_change_that_changed_it_alone() {
    // GIVEN a red of t3 that no pass of t3 ended.
    let suite = Suite::new();
    a_red_no_pass_ended(&suite);
    let (before, woken) = (told(&suite), suite.red_wakes().len());

    // WHEN two changes land on the check's paths before its next run, and the second changes the
    // check and makes t2 and t3 fail under the old one.
    suite.land(&["before", "--paths", "src"], &|view| {
        std::fs::write(view.join("src/before.rs"), "x\n").unwrap();
    });
    let changer = suite.land(
        &["changer", "--paths", "src", "units", "scripts/bay-check"],
        &|view| {
            for unit in ["t2", "t3"] {
                std::fs::write(view.join("src").join(unit), "changer\n").unwrap();
                std::fs::write(view.join("units").join(unit), "fail\n").unwrap();
            }
            edit_adapter(view, "= fail ]", "= broken ]");
        },
    );
    suite.run();

    // THEN the second alone is told of t2, as the one that changed the check, and is not woken.
    assert_eq!(told(&suite), [before, vec![changer]].concat());
    assert_eq!(suite.red_owner_events()[3]["old_check"], true);
    assert_eq!(suite.red_wakes().len(), woken, "{:?}", suite.red_wakes());
}

#[test]
fn a_red_the_changed_check_fails_on_the_same_merge_is_told_as_before() {
    // GIVEN runners that run the changed check on the merge that changed it (`bisect_post`).
    let suite = Suite::new();
    suite.land(&["bisect", "--paths", ".bay/config.toml"], &|view| {
        let config = view.join(".bay/config.toml");
        let text = std::fs::read_to_string(&config).unwrap();
        let text = text.replace("bisect_post = false", "bisect_post = true");
        std::fs::write(&config, text).unwrap();
    });

    // WHEN a change whose unit fails under the old check and under the one it brings has landed.
    let changer = red_by_the_old_check(&suite, "#!/bin/sh\n", "#!/bin/sh\n# edited\n");
    suite.run();

    // THEN main does not move, and the red of the changed check is told, and wakes a session.
    assert_eq!(suite.red()[0]["changed_check"], true, "{}", suite.red());
    let told = suite.red_owner_events();
    assert!(
        told.iter()
            .any(|event| event["change"] == changer.as_str() && event["old_check"] != true),
        "{told:#?}"
    );
    assert_eq!(suite.red_wakes()[0]["change"], changer.as_str());
}

#[test]
fn a_red_the_changed_check_never_answers_is_told_as_before_after_the_wait() {
    // GIVEN a red of the old check, told to the change that changed it alone.
    let suite = Suite::new();
    let changer = red_by_the_old_check(&suite, "= fail ]", "= broken ]");
    only_the_changer_is_told(&suite, &changer);

    // WHEN the changed check has not run, and the wait for it has passed.
    suite.run_with("BAY_TEST_NEW_CHECK_WAIT_S", "0");

    // THEN the red is told as one of the changed check is, and its session is woken.
    assert_eq!(told(&suite), [changer.as_str(), changer.as_str()]);
    let events = suite.red_owner_events();
    assert_eq!(events[1]["old_check"], serde_json::Value::Null);
    assert_eq!(suite.red_wakes().len(), 1, "{:?}", suite.red_wakes());
}

#[test]
fn a_unit_that_passed_since_is_not_told_again_by_a_later_red() {
    // GIVEN a red of t3 that no pass of t3 ended, and one of t2 since, told and mended.
    let suite = Suite::new();
    let two = a_red_no_pass_ended(&suite);
    let before = told(&suite);

    // WHEN t3 fails again, in a red whose range holds t2's failure and its pass.
    breaks(&suite, "t3");

    // THEN no one is told of t2 again: it passed on main since.
    let red = suite.red();
    assert!(
        red[0]["suspect"]["failing"]
            .as_array()
            .is_some_and(|failing| failing.iter().any(|mark| mark["change"] == two.as_str())),
        "{red:#}"
    );
    assert_eq!(told(&suite), before);
}
