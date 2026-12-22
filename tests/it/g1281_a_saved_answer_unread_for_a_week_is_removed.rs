//! G1281 (a measurement, 2026-12-22: two stores kept 9,709 saved status answers in 161 MB, 85 % of
//! them saved over a week ago, with 84 partial ones that stopped writers left; nothing ever removed
//! one). The next answer saved removes each answer saved a week ago or more, and each partial answer
//! or lock of a read again an hour old. A read of an answer has it built again and saved anew, so one
//! that old has had no reader.
//!
//! Guards to mutate: in `src/saved.rs` `remove_unread`, return at once, and the old files stand;
//! take `LEFT_S` for every file, and the answer two days old goes.

use crate::support;

use std::time::{Duration, SystemTime};

use support::{TestBox, unchecked_files};

const HOUR_S: u64 = 3600;

#[test]
fn the_next_answer_saved_removes_what_no_one_has_read_for_a_week() {
    // GIVEN a store that keeps answers saved eight days and two days ago, a partial answer and a
    // lock two hours old, a partial answer just written, and a file of another kind
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    let answers = repo.join(".git/bay/status-answers");
    std::fs::create_dir_all(&answers).unwrap();
    let make = |name: &str, hours: u64| {
        let path = answers.join(name);
        std::fs::write(&path, "{}").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(hours * HOUR_S))
            .unwrap();
        path
    };
    let gone = [
        make("unread.json", 8 * 24),
        make("left.4100001.tmp", 2),
        make("left.refresh", 2),
    ];
    let kept = [
        make("read.json", 2 * 24),
        make("written.4100002.tmp", 0),
        make("other.txt", 8 * 24),
    ];

    // WHEN a status saves its answer
    let answer = test_box.bay_ok(&repo, &["status", "--deadline", "120"]);
    support::answered_sweep_ended(&repo, &answer);

    // THEN what no one has read for a week and what stopped processes left is gone, and only that
    for path in &gone {
        assert!(!path.exists(), "{} stands", path.display());
    }
    for path in &kept {
        assert!(path.exists(), "{} was removed", path.display());
    }
}
