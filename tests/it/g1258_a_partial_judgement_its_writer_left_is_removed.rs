//! G1258 (a fleet finding, 2026-12-21: 16 partial judgements of up to 0.8 MB, each of a status
//! stopped while it wrote, stood in one store for weeks): the next judgement saved removes each
//! one an hour old, and leaves a younger one, which its writer may still rename.
//!
//! Guard to mutate: `remove_partials` in `src/red.rs` without its age test, or not called.

#![cfg(unix)]

use std::time::{Duration, SystemTime};

use crate::g1202_a_pass_that_never_ran_the_failing_unit_is_no_pass_of_it::trunk;

#[test]
fn the_next_judgement_removes_the_partial_ones_an_hour_old() {
    // GIVEN a store with one partial judgement two hours old, one just written, and another file
    // two hours old
    let trunk = trunk(false);
    trunk.add_suite();
    let bay = trunk.repo.join(".git/bay");
    std::fs::create_dir_all(&bay).unwrap();
    let old = SystemTime::now() - Duration::from_secs(7200);
    let make = |name: &str, aged: bool| {
        let path = bay.join(name);
        std::fs::write(&path, "{\"bay\":").unwrap();
        if aged {
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(old).unwrap();
        }
        path
    };
    let left = make("red-judged.json.4100001.tmp", true);
    let young = make("red-judged.json.4100002.tmp", false);
    let other = make("other.json.4100001.tmp", true);

    // WHEN a landing is made and a status judges the trunk
    trunk.land_and_run("good", &[("src/one.rs", "fn one() {}\n")]);
    let _ = trunk.red();

    // THEN the judgement is saved, and only the old partial one is gone
    assert!(
        bay.join("red-judged.json").exists(),
        "no judgement was saved"
    );
    assert!(!left.exists(), "the partial judgement two hours old stands");
    assert!(young.exists(), "a judgement being written was removed");
    assert!(other.exists(), "a file of another name was removed");
}
