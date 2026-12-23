//! G1296 (a measurement, 2026-12-23: a runner's store was sent the whole history of one evidence
//! ref, 266 MB, for one new record on it, and at the same minute a status sweep was sent it once
//! more): a fetch tells the remote which commits the store holds newest first, and Git stops
//! telling after 256 in a row that the remote does not know. A store holds many commits its
//! remote never had, all of them newer than a ref nobody wrote for weeks. So the old value of
//! that ref was never named, and the remote sent the ref from its first commit.
//!
//! The commits that tell the remote the most are the values, from the last fetch, of the refs a
//! fetch writes. This module names those to Git (`--negotiation-tip`), with the remote's tracking
//! refs for the commits a new ref starts from, and Git tells the remote of nothing else.

use std::collections::BTreeSet;

use crate::fetch_unchanged::Spec;

/// Where the fetch `args` may write and what a new ref of it may start from, as `for-each-ref`
/// and `--negotiation-tip` take them: the remote's tracking refs first, then each destination.
/// `None` for a call that is no plain `fetch [options] <remote> <spec>...` with a destination for
/// every spec: it runs as Git would run it.
#[must_use]
pub fn places(args: &[&str]) -> Option<(String, Vec<String>)> {
    let (&"fetch", rest) = args.split_first()? else {
        return None;
    };
    if rest
        .iter()
        .any(|word| *word == "--stdin" || word.starts_with("--negotiation"))
    {
        return None;
    }
    let mut words = rest.iter().filter(|word| !word.starts_with('-'));
    let remote = words.next()?;
    let mut to = Vec::new();
    for word in words.filter(|word| !word.starts_with('^')) {
        to.push(Spec::parse(word)?.destination().to_owned());
    }
    (!to.is_empty()).then(|| (format!("refs/remotes/{remote}/*"), to))
}

/// The options that name `places` to Git, each only when one of the store's refs, `held`, is
/// there: Git warns of a pattern that matches no ref, and refuses an absent name. None when the
/// store holds no tracking ref of the remote: a new ref would then come with all its history.
#[must_use]
pub fn options((tracking, written): &(String, Vec<String>), held: &[&str]) -> Vec<String> {
    let is_held = |place: &str| match place.split_once('*') {
        None => held.contains(&place),
        Some((before, after)) => held.iter().any(|name| {
            name.strip_prefix(before)
                .is_some_and(|rest| rest.ends_with(after))
        }),
    };
    if !is_held(tracking) {
        return Vec::new();
    }
    let named: BTreeSet<&String> = written.iter().filter(|place| is_held(place)).collect();
    std::iter::once(tracking)
        .chain(named.into_iter().filter(|place| *place != tracking))
        .map(|place| format!("--negotiation-tip={place}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{options, places};
    use crate::git::Git;
    use std::fmt::Write as _;
    use std::path::Path;
    use std::process::{Command, Stdio};

    #[test]
    fn a_fetch_names_the_refs_it_writes_and_the_remotes_branches() {
        let found = places(&[
            "fetch",
            "-q",
            "origin",
            "+refs/bay/live/*:refs/bay/live/*",
            "+refs/heads/main:refs/bay/trunk",
            "^refs/bay/live/x",
        ])
        .unwrap();
        assert_eq!(found.0, "refs/remotes/origin/*");
        let named = |held: &[&str]| options(&found, held);
        assert_eq!(
            named(&["refs/remotes/origin/main", "refs/bay/live/a"]),
            [
                "--negotiation-tip=refs/remotes/origin/*",
                "--negotiation-tip=refs/bay/live/*"
            ]
        );
        // With no tracking ref the fetch runs as Git would run it.
        assert_eq!(
            named(&["refs/bay/live/a", "refs/bay/trunk"]),
            Vec::<String>::new()
        );
        for other in [
            &["fetch", "origin"][..],
            &["fetch", "origin", "refs/heads/main"],
            &["fetch", "--stdin", "origin", "+refs/a:refs/a"],
            &["ls-remote", "origin", "refs/a:refs/a"],
            &[
                "-c",
                "fetch.negotiationAlgorithm=noop",
                "fetch",
                "origin",
                "+refs/a:refs/a",
            ],
        ] {
            assert_eq!(places(other), None, "{other:?}");
        }
    }

    fn git(at: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(at)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn import(at: &Path, stream: &str) {
        use std::io::Write as _;
        let mut child = Command::new("git")
            .arg("-C")
            .arg(at)
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(stream.as_bytes()).unwrap();
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }

    /// `count` commits on `name` (or, `apart`, each alone on a ref of its own under it), the
    /// first at `from` seconds.
    fn commits(name: &str, count: u64, from: u64, apart: bool) -> String {
        let mut stream = String::new();
        for at in 0..count {
            let to = if apart {
                format!("{name}/{at}")
            } else {
                name.to_owned()
            };
            writeln!(
                stream,
                "commit {to}\ncommitter t <t@example.invalid> {} +0000\ndata 1\nx\nM 100644 inline f{at}\ndata <<END\n{name} {at}\nEND\n",
                from + at
            )
            .unwrap();
        }
        stream
    }

    fn objects(at: &Path) -> u64 {
        git(at, &["count-objects", "-v"])
            .lines()
            .filter_map(|line| line.split_once(": "))
            .filter(|(key, _)| matches!(*key, "count" | "in-pack"))
            .map(|(_, count)| count.parse::<u64>().unwrap())
            .sum()
    }

    /// G1296: one new commit on a ref idle for a long time brings that commit, not the ref's
    /// history, to a store that holds hundreds of newer commits the remote never had. The sweep
    /// of a status read (`--dry-run`) brings no more.
    #[test]
    fn a_new_commit_on_an_idle_ref_does_not_bring_its_history() {
        let dir = tempfile::tempdir().unwrap();
        let (origin, store) = (dir.path().join("origin.git"), dir.path().join("store.git"));
        for at in [&origin, &store] {
            git(dir.path(), &["init", "-q", "--bare", at.to_str().unwrap()]);
        }
        // GIVEN a store that holds the remote's idle ref and its main, and 600 commits of its own.
        import(
            &origin,
            &commits("refs/bay/idle", 400, 1_700_000_000, false),
        );
        import(
            &origin,
            &commits("refs/heads/main", 50, 1_765_000_000, false),
        );
        let url = format!("file://{}", origin.display());
        git(&store, &["remote", "add", "origin", &url]);
        let specs = [
            "+refs/bay/idle:refs/bay/idle",
            "+refs/heads/*:refs/remotes/origin/*",
        ];
        git(&store, &["fetch", "-q", "origin", specs[0], specs[1]]);
        import(&store, &commits("refs/own", 600, 1_760_000_000, true));
        // WHEN one commit lands on each of them at the remote, and the store fetches.
        for name in ["refs/bay/idle", "refs/heads/main"] {
            let tree = git(&origin, &["rev-parse", &format!("{name}^{{tree}}")]);
            let new = git(&origin, &["commit-tree", &tree, "-p", name, "-m", "new"]);
            git(&origin, &["update-ref", name, &new]);
        }
        let before = objects(&store);
        let read = Git::new(&store);
        let sweep = ["fetch", "--dry-run", "--porcelain", "--no-tags", "origin"];
        read.run(&[&sweep[..], &specs].concat()).unwrap();
        let swept = objects(&store) - before;
        read.run(&["fetch", "-q", "--no-tags", "origin", specs[0], specs[1]])
            .unwrap();
        // THEN the two commits came, once or twice, and none of the 1,200 objects behind them.
        let brought = objects(&store) - before;
        assert!(swept <= 4 && brought <= 6, "{swept} then {brought}");
        for name in ["refs/bay/idle", "refs/heads/main"] {
            let here = name.replace("refs/heads", "refs/remotes/origin");
            assert_eq!(
                git(&store, &["rev-parse", &here]),
                git(&origin, &["rev-parse", name])
            );
        }
    }
}
