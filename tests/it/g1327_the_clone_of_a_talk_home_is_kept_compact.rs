//! G1327. Each fetch of the talk home brings a few objects, which Git keeps loose, and no runner
//! and no status sweep reads that clone: after 6,290 talks it held 29,589 loose objects and no
//! pack, and each send read them all again (0.7 s, against 0.2 s once packed). The commands that
//! use the clone compact it; each looks at most once an hour.
//!
//! Guards to mutate (each makes the case here fail):
//! - `src/talk/home.rs` `opened`: `packs::bound_home` left out.
//! - `src/packs.rs` `bound_home`: the loose-object test left out of it (never compacted).

// The compaction starts behind a shell, as on Unix.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use support::plain_talk::Plain;
use support::result_json;

/// A line of `git count-objects -v` in `dir`.
fn counted(home: &Plain, dir: &Path, what: &str) -> usize {
    home.test_box
        .git_ok(dir, &["count-objects", "-v"])
        .lines()
        .find_map(|line| line.strip_prefix(what)?.strip_prefix(": ")?.parse().ok())
        .unwrap()
}

#[test]
fn the_clone_is_compacted_by_the_commands_that_use_it() {
    let home = Plain::approvals();
    let other = home.test_box.bare_any("other.git");
    let clone = home.test_box.repo_without_remote_any("other");
    home.test_box.add_origin(&clone, &other);
    let files = support::unchecked_files();
    home.test_box
        .seed_with_check(&clone, &[("src/a.rs", "fn a() {}\n")], &files);
    let at = home.remote.display().to_string();
    home.test_box
        .git_ok(&clone, &["config", "bay.talkHome", &at]);
    let state = home.remote.parent().unwrap().join("state-1327");
    let status = |loose: &str| {
        let (code, result) = result_json(
            home.test_box
                .bay(&clone)
                .env("BAY_ACTOR", "agent")
                .env("BAY_SESSION", "s-agent")
                .env("XDG_STATE_HOME", &state)
                .env("BAY_TEST_LOOSE_OBJECTS", loose)
                .arg("status"),
        );
        assert_eq!(code, 0, "{result}");
    };
    // One object in the folder Git samples counts as 256, so the first use has a high limit.
    status("100000");
    let kept: PathBuf = std::fs::read_dir(state.join("bay/homes"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_dir())
        .unwrap();

    // GIVEN thousands of loose objects in the clone, and a last look an hour ago
    let loose = home.remote.parent().unwrap().join("loose");
    std::fs::create_dir(&loose).unwrap();
    let mut add = vec!["hash-object".to_owned(), "-w".to_owned()];
    for n in 0..2000 {
        let file = loose.join(n.to_string());
        std::fs::write(&file, format!("object {n}\n")).unwrap();
        add.push(file.display().to_string());
    }
    let add: Vec<&str> = add.iter().map(String::as_str).collect();
    home.test_box.git_ok(&kept, &add);
    assert!(counted(&home, &kept, "count") >= 2000);
    std::fs::remove_file(kept.join(".git/bay/talk-home.json")).unwrap();

    // WHEN a command uses it, THEN one compaction packs them, and a home so kept still works
    status("200");
    let deadline = Instant::now() + Duration::from_secs(60);
    while counted(&home, &kept, "count") >= 200 {
        assert!(Instant::now() < deadline, "the clone was not compacted");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(counted(&home, &kept, "in-pack") >= 2000);
    status("200");
}
