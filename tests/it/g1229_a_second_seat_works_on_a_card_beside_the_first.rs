//! G1229 (a fleet finding, 2026-12-17: two seats on one card, each start of it refused while the
//! other seat's change was live, twice in one day). `bay start <card> --part <word>` opens a
//! change of its own on a card another actor's live change works on: the part keys its claim, so
//! each part is one intent with one change, and the merge's intent trailer stays the exact card
//! id. A plain start refused on the card names the part as the way to work beside it.
//!
//! Guards to mutate, in `src/start.rs`: `claim_hash` leaving the part out (the part start is
//! refused `CHANGE_SUPERSEDED`), and the `beside` detail of `adopt_or_refuse`.

#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use support::{TestBox, check_files, passing_result, result_json};

#[test]
fn a_second_actor_works_on_a_card_beside_the_first_and_both_merge() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\ntakeover_s = 120\n".to_owned(),
    ));
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n"), ("docs/a.md", "a\n")],
        &files,
    );

    // GIVEN one actor's live change on a card
    let first = test_box.bay_ok(&repo, &["start", "CARD-TWO", "--paths", "src/"]);
    let first_id = first["change"].as_str().unwrap().to_owned();

    // WHEN another actor starts the card plainly, then as a part
    let other = test_box.clone_of(&remote, "other");
    // Each clone writes its own records: the box names every clone's producer `local`.
    test_box.git_ok(&other, &["config", "bay.producerName", "other"]);
    let (code, refused) = result_json(
        test_box
            .bay(&other)
            .env("BAY_ACTOR", "agent-b")
            .args(["start", "CARD-TWO", "--paths", "docs/"]),
    );
    assert_eq!(code, 10, "{refused}");
    assert_eq!(refused["reason"], "CHANGE_SUPERSEDED", "{refused}");
    assert_eq!(
        refused["detail"]["beside"],
        "bay start CARD-TWO --part <word> opens a change of its own on it",
        "{refused}"
    );
    let (code, second) = result_json(
        test_box
            .bay(&other)
            .env("BAY_ACTOR", "agent-b")
            .args(["start", "CARD-TWO", "--part", "docs", "--paths", "docs/"]),
    );

    // THEN the part is a change of its own, and a start of the same part picks it up
    assert_eq!(code, 0, "{second}");
    let second_id = second["change"].as_str().unwrap().to_owned();
    assert_ne!(second_id, first_id, "{second}");
    let (code, again) = result_json(
        test_box
            .bay(&other)
            .env("BAY_ACTOR", "agent-b")
            .args(["start", "CARD-TWO", "--part", "docs"]),
    );
    assert_eq!(code, 0, "{again}");
    assert_eq!(again["change"], second_id.as_str(), "{again}");

    // AND a part word outside its form is refused before anything is written
    let bad = test_box
        .bay(&other)
        .env("BAY_ACTOR", "agent-b")
        .args(["start", "CARD-TWO", "--part", "Two Words"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2), "{bad:?}");
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("lower-case letters"),
        "{bad:?}"
    );

    // AND both merge, each with the card's exact id in its intent trailer
    let view_a = PathBuf::from(first["detail"]["view"].as_str().unwrap());
    std::fs::write(view_a.join("src/a.rs"), "fn a() { 1 }\n").unwrap();
    let (code, merged) =
        result_json(
            test_box
                .bay(&view_a)
                .args(["merge", "--message", "a's part", "--wait"]),
        );
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");
    let view_b = PathBuf::from(second["detail"]["view"].as_str().unwrap());
    std::fs::write(view_b.join("docs/a.md"), "b\n").unwrap();
    let (code, merged) = result_json(test_box.bay(&view_b).env("BAY_ACTOR", "agent-b").args([
        "merge",
        "--message",
        "b's part",
        "--wait",
    ]));
    assert_eq!(code, 0, "{merged}");
    assert_eq!(merged["decision"], "merged", "{merged}");
    let log = test_box.git_bare(
        &remote,
        &[
            "log",
            "-2",
            "--format=%(trailers:key=Intent,valueonly)",
            "main",
        ],
    );
    assert_eq!(
        log.lines().filter(|line| *line == "CARD-TWO@1").count(),
        2,
        "{log}"
    );
}
