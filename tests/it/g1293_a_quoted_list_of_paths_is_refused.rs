//! G1293 (a fleet finding, 2026-12-23): `bay start --paths "a b c"`, one pair of quotes round
//! three paths, was taken as one path with spaces in it, with no word. The change declared a path
//! main does not hold, and its view held none of the three.
//!
//! A value main holds no path by, of whose words main holds two or more, is refused before anything
//! is written, on an opening start, a preview and the start of an open change. A path that does have
//! a space in its name is taken as before.
//!
//! Guard to mutate: `src/start.rs` `several_in_one`: drop the test of the words (the start
//! succeeds).

// Each case runs shell scripts (adapters), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use support::{TestBox, result_json, unchecked_files};

#[test]
fn one_quoted_value_that_names_two_paths_of_main_is_refused_and_writes_nothing() {
    // GIVEN main with two source files and a file whose name has a space
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let files = [
        ("src/a.rs", "fn a() {}\n"),
        ("src/b.rs", "fn b() {}\n"),
        ("docs/read me.md", "read\n"),
    ];
    test_box.seed_with_check(&repo, &files, &unchecked_files());
    let start = |args: &[&str]| result_json(test_box.bay(&repo).arg("start").args(args));
    let changes = || test_box.git_ok(&repo, &["for-each-ref", "refs/bay/changes/"]);

    // WHEN a start and its preview give both files in one pair of quotes
    let quoted = "src/a.rs src/b.rs";
    for args in [
        vec!["two files", "--paths", quoted],
        vec!["two files", "--dry-run", "--paths", quoted],
    ] {
        let (code, refused) = start(&args);
        // THEN each is refused, says how to write it, and no change is made
        assert_ne!(code, 0, "{refused}");
        assert!(
            refused.to_string().contains("--paths src/a.rs src/b.rs"),
            "{refused}"
        );
        assert_eq!(changes(), "", "{refused}");
    }

    // AND a path with a space in its name, held by main or new, is taken
    for (what, path) in [
        ("the page", "docs/read me.md"),
        ("a new page", "docs/to do.md"),
    ] {
        let (code, started) = start(&[what, "--paths", path]);
        assert_eq!(code, 0, "{started}");
    }

    // AND an open change that would declare both in one value is refused as well
    let (code, open) = start(&["one file", "--paths", "src/a.rs"]);
    assert_eq!(code, 0, "{open}");
    let id = open["change"].as_str().unwrap();
    let (code, refused) = start(&[id, "--paths", quoted]);
    assert_ne!(code, 0, "{refused}");
    assert!(
        refused.to_string().contains("give each path by itself"),
        "{refused}"
    );
}
