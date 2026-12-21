//! G1262 (fleet-install 0.7.154, 2026-12-21: on two boxes pinned at the installed bay, `bay
//! update` said "there is nothing newer to install" two minutes after a release, and the next
//! run a minute later installed it). The release list could not be read, and the pin stood in
//! for the newest release. On a box at its pin, a release list that cannot be read is
//! `UPDATE_UNAVAILABLE`, as on a box with no pin: the newest release is not known.
//!
//! Guard to mutate: `src/update.rs` `resolve`: the filter on a pin above `BAY` when the list
//! cannot be read.

// Each case runs shell scripts (adapters, a wrapper on PATH), so these run on Unix only.
#![cfg(unix)]

use crate::release_fixture;

use release_fixture::Fixture;

#[test]
fn a_box_at_its_pin_with_no_release_list_is_never_told_nothing_is_newer() {
    let fixture = Fixture::new();
    fixture.box_config("bay.updateVersion", bay::version::BAY);

    for args in [&["--check"][..], &[]] {
        let (code, result) = fixture.update(fixture.path(), args);
        assert_eq!(code, 10, "{result}");
        assert_eq!(result["reason"], "UPDATE_UNAVAILABLE", "{result}");
        assert!(result["detail"]["why"].is_string(), "{result}");
        let say = result["say"].as_str().unwrap();
        assert!(!say.contains("nothing newer"), "{say}");
    }
    fixture.assert_untouched();
}
