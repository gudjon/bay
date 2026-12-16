//! G1198 (a fleet finding, 2026-12-16: a repair that changed the policy landed while a queue
//! head checked; the head was released, queued again at the back, lost its 52 minutes of checks
//! and waited 35 more behind six changes). A head whose merging push main's policy change refused
//! keeps its place, as a head main moved does (G768, G796): it yields its turn, is rechecked under
//! the new policy, and lands before the changes behind it.
//!
//! An operation with no place yet rechecks at once, so the head first joins the queue: two
//! ordinary moves of main, as in G35 and G26, then the policy edit while it checks as head.
//!
//! Guard to mutate, in `src/publish.rs`: `recheck_under_new_policy`'s `yield_head` arm (release
//! the place and enqueue the head again: it takes a new place and lands last).

// Each case runs shell scripts (adapters, the hook), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::PathBuf;

use support::{TestBox, check_files, passing_result, result_json};

#[test]
fn a_head_refused_by_a_policy_change_keeps_its_place_and_lands_first() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let remote = test_box.path().join("repo-remote.git");
    let other = test_box.path().join("other");
    let count = test_box.path().join("pushes");
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        "[runner]\nlease_s = 30\nheartbeat_s = 1\n".to_owned(),
    ));
    test_box.seed_with_check(
        &repo,
        &[("src/a.rs", "fn a() {}\n"), ("docs/b.md", "b\n")],
        &files,
    );
    test_box.clone_of(&remote, "other");

    // Two changes, each submitted for the runner.
    let mut ids = Vec::new();
    for n in 0..2 {
        let started = test_box.bay_ok(&repo, &["start", &format!("CARD-{n}"), "--paths", "src/"]);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        std::fs::write(view.join(format!("src/f{n}.rs")), "fn f() {}\n").unwrap();
        let (code, queued) = result_json(test_box.bay(&view).arg("merge"));
        assert_eq!(code, 0, "{queued}");
        ids.push(started["change"].as_str().unwrap().to_owned());
    }
    let runner = test_box.clone_of(&remote, "runner");
    // Main moves from another clone in the runner's `pre-push` hook, on each of its first three
    // pushes to main: after the check answered, so the runner never sees a move while it checks
    // (G796), and each merging push is refused. The first two moves are ordinary, so the head
    // joins the queue; the third, while it checks as head, is a policy edit.
    let hook = runner.join(".git/hooks/pre-push");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n\
             grep -q ' refs/heads/main ' || exit 0\n\
             echo push >> '{count}'; n=$(wc -l < '{count}' | tr -d ' ')\n\
             [ \"$n\" -le 3 ] || exit 0\n\
             unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX\n\
             ( cd '{other}' && git pull -q --rebase && if [ \"$n\" -le 2 ]; then echo \"$n\" > docs/move-$n.md; else sed 's/^revision = .*/revision = 2/' .bay/policy.toml > policy.new && mv policy.new .bay/policy.toml; fi && git add docs .bay/policy.toml && git -c user.name=t -c user.email=t@t commit -q -m \"move $n\" && git push -q origin main ) >/dev/null 2>&1\n\
             exit 0\n",
            count = count.display(),
            other = other.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut ran = Vec::new();
    for _ in 0..6 {
        let pass = test_box.bay_ok(&runner, &["runner", "run", "--once"]);
        ran.extend(
            pass["detail"]["ran"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
        if test_box.trunk_change_ids(&remote).len() == 2 {
            break;
        }
    }
    // The head, the change at place 1, yielded its turn for the policy change at its place.
    let first = test_box.git_bare(&remote, &["show", "refs/bay/queue/1:entry.json"]);
    let (head, behind) = if first.contains(&format!("{}.1", ids[0])) {
        (&ids[0], &ids[1])
    } else {
        (&ids[1], &ids[0])
    };
    assert!(first.contains(&format!("{head}.1")), "{first}");
    assert!(
        ran.iter().any(|run| run["change"] == head.as_str()
            && run["reason"] == "POLICY_CHANGED"
            && run["detail"]["yielded"] == true
            && run["detail"]["seq"] == 1),
        "{ran:?}"
    );
    // It took no place again, and landed before the change behind it.
    let places = test_box.git_bare(
        &remote,
        &["for-each-ref", "--format=%(refname)", "refs/bay/queue/"],
    );
    assert_eq!(
        places.lines().collect::<Vec<_>>(),
        vec!["refs/bay/queue/1", "refs/bay/queue/2"],
        "{places}"
    );
    assert_eq!(
        test_box.trunk_change_ids(&remote),
        vec![behind.clone(), head.clone()],
        "the queue's order, newest first on trunk"
    );
    let status = test_box.bay_ok(&repo, &["status", head]);
    let op = &status["detail"]["changes"][0]["operation"];
    assert_eq!(op["policy_changed"], 1, "{status}");
    // The two ordinary moves that queued it; the policy edit is no move.
    assert_eq!(op["main_moved"], 2, "{status}");
}
