//! G1382 (three gates of 2026-12-28 went red on one flaky test each, half an hour a gate): the gate
//! runs a failed test once more, alone. One that then passes is named FLAKY and stops nothing. One
//! that fails twice, a run that names no failed test, and a run with many failed tests stay red.
//!
//! Guards to mutate, all in `scripts/gate/run-tests.sh`: `red=1`, the `1 passed` read, the exit
//! 101 check, and the `$most` check.

#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use crate::support;

/// Runs the script on a stand-in for a test binary. The first run prints `names` as failed and ends
/// with `code`; a run of one test alone runs `alone`. Returns whether the run passed, its output, and
/// how many tests ran again.
fn gate(names: &[&str], code: i32, alone: &str) -> (bool, String, usize) {
    let dir = tempfile::TempDir::new().unwrap();
    let binary = dir.path().join("it");
    let again = dir.path().join("again");
    let failed = names.join("\n    ");
    support::write_executable(
        &binary,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = --exact ]; then echo \"$2\" >> '{}'; {alone}\nfi\n\
             cat <<'E'\n\nfailures:\n\n---- a::one stdout ----\n    left: 1\n\n\nfailures:\n    {failed}\n\n\
             test result: FAILED. 9 passed; 1 failed;\nE\nexit {code}\n",
            again.display()
        ),
    );
    let out = Command::new("sh")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/gate/run-tests.sh"))
        .arg(&binary)
        .arg("2")
        .output()
        .unwrap();
    let again = std::fs::read_to_string(&again).unwrap_or_default();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        again.lines().count(),
    )
}

const PASSES: &str = "echo 'test result: ok. 1 passed; 0 failed;'; exit 0";
const FAILS: &str = "echo 'test result: FAILED. 0 passed; 1 failed;'; exit 101";

#[test]
fn a_test_that_passes_alone_is_named_flaky_and_the_run_passes() {
    let (passed, said, again) = gate(&["a::one", "b::two"], 101, PASSES);
    assert!(passed, "{said}");
    assert_eq!(again, 2, "{said}");
    assert!(said.contains("gate: FLAKY a::one:"), "{said}");
    assert!(said.contains("gate: FLAKY b::two:"), "{said}");
}

#[test]
fn a_test_that_fails_twice_stays_red() {
    let only_two = format!("[ \"$2\" = b::two ] || {{ {FAILS}; }}; {PASSES}");
    let (passed, said, again) = gate(&["a::one", "b::two"], 101, &only_two);
    assert!(!passed, "{said}");
    assert_eq!(again, 2, "{said}");
    assert!(said.contains("gate: RED a::one:"), "{said}");
}

#[test]
fn a_second_run_that_ran_no_test_is_no_pass() {
    let none = "echo 'test result: ok. 0 passed; 0 failed;'; exit 0";
    let (passed, said, _) = gate(&["a::one"], 101, none);
    assert!(!passed, "{said}");
}

#[test]
fn a_crash_and_a_run_of_many_failures_are_red_at_once() {
    // A signal ends the binary with 128 + its number; no failed test is named; four tests fail.
    for (names, code) in [
        (&["a::one"][..], 139),
        (&[][..], 101),
        (&["a::one", "b::two", "c::three", "d::four"][..], 101),
    ] {
        let (passed, said, again) = gate(names, code, PASSES);
        assert!(!passed, "{said}");
        assert_eq!(again, 0, "{said}");
    }
}
