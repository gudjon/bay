//! What a read needs of each closed talk, kept in one file by the talk's tip (G1327).
//!
//! Closed talks stay on their refs for days, so a store holds far more of them than open ones, and
//! each read of the talks parsed them all: at 6,290 talks a poll that found new ones took 1.9 s, and
//! 0.6 s without the closed ones (a measurement, 2026-12-26). A tip names a commit, whose content never changes, so what this
//! file says of a tip stays true and a read skips the talks it does not want. The file is a cache:
//! a line it lacks, or that does not parse, is a talk read whole.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;

use super::{TALK_PREFIX, Talk, batch};
use crate::git::Git;

/// The largest file kept. Past it the file is dropped, and the next read writes it again.
const MOST_BYTES: u64 = 16 * 1024 * 1024;
/// What ends a line: two writers at once may leave a part of one.
const END: &str = ".";

/// One closed talk, as much of it as its line holds.
pub(super) struct Closed<'a> {
    pub who: &'a str,
    pub id: &'a str,
    pub from: &'a str,
    pub asker: &'a str,
    /// When its last entry was written ([`Talk::moved`]).
    pub moved: u64,
    /// It holds a close entry; a discovery talk an answer closed holds none.
    pub close: bool,
    /// It superseded another talk.
    pub supersedes: bool,
}

/// The lines of one store's file, each by its tip.
pub(super) struct Index {
    path: Option<PathBuf>,
    lines: HashMap<String, String>,
}

impl Index {
    /// The file of the store `git` reads; empty when there is none.
    pub(super) fn open(git: &Git) -> Self {
        let path = git
            .common_dir()
            .ok()
            .map(|dir| PathBuf::from(dir).join("bay").join("talk-closed"));
        let text = path
            .as_ref()
            .filter(|path| std::fs::metadata(path).is_ok_and(|file| file.len() <= MOST_BYTES))
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        let lines = text
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(tip, rest)| (tip.to_owned(), rest.to_owned()))
            .collect();
        Self { path, lines }
    }

    /// The closed talk on ref `name` at `tip`, when the file holds it.
    pub(super) fn get<'a>(&'a self, name: &'a str, tip: &str) -> Option<Closed<'a>> {
        let (who, id) = name.strip_prefix(TALK_PREFIX)?.split_once('/')?;
        let fields: Vec<&str> = self.lines.get(tip)?.split('\t').collect();
        let [close, supersedes, moved, from, asker, END] = fields.as_slice() else {
            return None;
        };
        Some(Closed {
            who,
            id,
            from,
            asker,
            moved: moved.parse().ok()?,
            close: *close == "1",
            supersedes: *supersedes == "1",
        })
    }

    /// Adds the closed ones of `talks` that the file lacks. Best effort.
    pub(super) fn add(&self, git: &Git, talks: &[Talk]) {
        let lacked: Vec<&Talk> = talks
            .iter()
            .filter(|talk| talk.closed() && !self.lines.contains_key(&talk.tip))
            .collect();
        let Some(path) = self.path.as_ref().filter(|_| !lacked.is_empty()) else {
            return;
        };
        let tips: Vec<String> = lacked.iter().map(|talk| talk.tip.clone()).collect();
        let Ok(commits) = batch(git, &tips) else {
            return;
        };
        let new: String = lacked
            .iter()
            .zip(commits)
            .filter_map(|(talk, commit)| line(talk, committed(&commit?.1)?))
            .collect();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let full = std::fs::metadata(path).is_ok_and(|file| file.len() > MOST_BYTES);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(!full)
            .write(true)
            .truncate(full)
            .open(path);
        if let Ok(mut file) = file {
            let _ = file.write_all(new.as_bytes());
        }
    }
}

/// The committer time of the commit object `commit`, in Unix seconds.
pub(super) fn committed(commit: &[u8]) -> Option<u64> {
    commit
        .split(|byte| *byte == b'\n')
        .take_while(|line| !line.is_empty())
        .find_map(|line| line.strip_prefix(b"committer "))
        .and_then(|line| line.rsplit(|byte| *byte == b' ').nth(1))
        .and_then(|time| std::str::from_utf8(time).ok()?.parse().ok())
}

/// The line of one closed talk; `None` for a name that would break the line.
fn line(talk: &Talk, committed: u64) -> Option<String> {
    let flag = |set: bool| if set { "1" } else { "0" };
    let moved = committed.max(talk.sent()).to_string();
    let fields = [
        talk.tip.as_str(),
        flag(talk.has("close")),
        flag(talk.supersedes().is_some()),
        &moved,
        talk.from_name(),
        talk.asker(),
        END,
    ];
    let whole = |field: &&str| !field.contains(['\t', '\n', '\r']);
    fields.iter().all(whole).then(|| fields.join("\t") + "\n")
}

#[cfg(test)]
mod tests {
    use super::Index;
    use crate::git::Git;
    use crate::talk::{open_talks, sent_to, talks_where};
    use serde_json::json;

    const ALL: &str = "refs/bay/talk/";

    /// A talk from `from` to `b` on its ref, closed or open: its tip. One from `c` superseded `one`.
    fn talk(git: &Git, id: &str, from: &str, closed: bool) -> String {
        let blob = |text: String| {
            let oid = git.run_bytes(
                &["hash-object", "-w", "--stdin"],
                &[],
                Some(text.as_bytes()),
            );
            String::from_utf8(oid.unwrap()).unwrap().trim().to_owned()
        };
        let tree = |lines: String| {
            let oid = git.run_bytes(&["mktree"], &[], Some(lines.as_bytes()));
            String::from_utf8(oid.unwrap()).unwrap().trim().to_owned()
        };
        let mut body = json!({"from": {"name": from}, "sent": "2026-10-19T12:00:00Z"});
        if from == "c" {
            body["supersedes"] = json!("one");
        }
        let body = blob(body.to_string());
        let mut root = format!("100644 blob {body}\ttalk.json\n");
        if closed {
            let entry = blob(json!({"entry": "close"}).to_string());
            let entries = tree(format!("100644 blob {entry}\t0001-close.json\n"));
            root = format!("040000 tree {entries}\tentries\n{root}");
        }
        let tree = tree(root);
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        let commit = ["commit-tree", tree.as_str(), "-m", id];
        let tip = git.run(&[&who[..], &commit[..]].concat()).unwrap();
        let tip = tip.trim().to_owned();
        git.run(&["update-ref", &format!("refs/bay/talk/b/{id}"), &tip])
            .unwrap();
        tip
    }

    fn ids(talks: &[crate::talk::Talk]) -> Vec<&str> {
        talks.iter().map(|talk| talk.id.as_str()).collect()
    }

    #[test]
    fn a_closed_talk_is_noted_once_and_a_torn_line_is_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        let ended = talk(&git, "one", "a", true);
        let open = talk(&git, "two", "a", false);
        talk(&git, "three", "c", true);
        let file = dir.path().join(".git/bay/talk-closed");

        // The first read finds no file, and leaves a line of each closed talk alone.
        assert_eq!(ids(&open_talks(&git, ALL, |_| true).unwrap()), ["two"]);
        let written = std::fs::read_to_string(&file).unwrap();
        assert_eq!(written.lines().count(), 2, "{written}");
        assert!(written.contains(&ended) && !written.contains(&open));
        let index = Index::open(&git);
        let noted = index.get("refs/bay/talk/b/one", &ended).unwrap();
        assert_eq!((noted.who, noted.id), ("b", "one"));
        assert_eq!((noted.from, noted.asker), ("a", "a"));
        assert!(noted.close && !noted.supersedes);
        // Its last entry was written now, long after the talk was sent.
        assert!(noted.moved.abs_diff(crate::live::unix_now()) < 600);

        // The reads after it give the same, and add no line.
        assert_eq!(ids(&open_talks(&git, ALL, |_| true).unwrap()), ["two"]);
        talk(&git, "zero", "d", true);
        assert_eq!(open_talks(&git, ALL, |_| true).unwrap().len(), 1);
        let written = std::fs::read_to_string(&file).unwrap();
        // One that superseded a talk is read whoever sent it; another agent's is not.
        let sent = sent_to(&git, "b", "a").unwrap();
        assert_eq!(ids(&sent), ["one", "three", "two"]);
        assert_eq!(talks_where(&git, ALL, |_| true).unwrap().len(), 4);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), written);

        // What the file says of a tip is taken: that talk is not read.
        let line = written.lines().next().unwrap();
        let (_, rest) = line.split_once('\t').unwrap();
        std::fs::write(&file, format!("{open}\t{rest}\n")).unwrap();
        assert_eq!(open_talks(&git, ALL, |_| true).unwrap().len(), 0);

        // A line cut short says nothing: the talk is read.
        for torn in [rest.trim_end_matches('.'), "1\t0", ""] {
            std::fs::write(&file, format!("{open}\t{torn}\n")).unwrap();
            assert_eq!(ids(&open_talks(&git, ALL, |_| true).unwrap()), ["two"]);
        }
    }
}
