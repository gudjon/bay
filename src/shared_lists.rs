//! G1391 (a trial of 2026-12-29: two branches that each added one line to the end of one list
//! conflicted, and both merged once `.gitattributes` marked it `merge=union`): `bay setup` names
//! the lists that the project's own history shows everybody adds to, with the lines that let two
//! such changes merge. It writes none of them: a union merge keeps both sides' lines and never
//! asks, so a person decides it for each file.

use std::collections::BTreeMap;

use crate::git::Git;

/// How many of the newest commits are read.
const COMMITS: &str = "-n300";

/// The fewest commits that changed a file before it is named.
const FEWEST: u32 = 5;

/// The most files named.
const MOST: usize = 5;

/// The kinds of file whose lines stand alone, so both sides' lines still read well together.
const LINE_KINDS: [&str; 6] = ["md", "txt", "csv", "tsv", "jsonl", "ndjson"];

/// The files in HEAD that at least [`FEWEST`] of the newest commits changed, four of five or more
/// by adding lines alone, and that no `merge` attribute covers; the most changed first. Empty when
/// the history cannot be read: it is a suggestion.
pub(crate) fn find(git: &Git) -> Vec<String> {
    let log = [
        "-c",
        "core.quotePath=false",
        "log",
        COMMITS,
        "--no-merges",
        "--no-renames",
        "--numstat",
        "--format=",
        "HEAD",
    ];
    let Ok(numstat) = git.run(&log) else {
        return Vec::new();
    };
    let mut lists = added_to(&numstat);
    lists.retain(|path| {
        git.run(&["cat-file", "-e", &format!("HEAD:{path}")])
            .is_ok()
            && git
                .run(&["check-attr", "merge", "--", path])
                .is_ok_and(|out| out.trim_end().ends_with(": unspecified"))
    });
    lists.truncate(MOST);
    lists
}

/// The lists in the rows of a `git log --numstat`, the most changed first.
fn added_to(numstat: &str) -> Vec<String> {
    let mut seen: BTreeMap<&str, (u32, u32)> = BTreeMap::new();
    for line in numstat.lines() {
        let mut columns = line.splitn(3, '\t');
        let (Some(_), Some(removed), Some(path)) = (columns.next(), columns.next(), columns.next())
        else {
            continue;
        };
        let kind = path.rsplit_once('.').map_or("", |(_, kind)| kind);
        if LINE_KINDS.contains(&kind) {
            let (changed, only_added) = seen.entry(path).or_default();
            *changed += 1;
            *only_added += u32::from(removed == "0");
        }
    }
    let mut lists: Vec<(&str, u32)> = seen
        .into_iter()
        .filter(|(_, (changed, only_added))| *changed >= FEWEST && only_added * 5 >= changed * 4)
        .map(|(path, (changed, _))| (path, changed))
        .collect();
    lists.sort_by_key(|(_, changed)| std::cmp::Reverse(*changed));
    lists.into_iter().map(|(path, _)| path.to_owned()).collect()
}

/// The line of `.gitattributes` that marks `path`.
pub(crate) fn mark(path: &str) -> String {
    // A pattern with a space or a quote is written quoted.
    if path.contains(|c: char| c.is_whitespace() || c == '"') {
        return format!("{path:?} merge=union");
    }
    format!("{path} merge=union")
}

/// What `bay setup` says of `lists`; empty with none.
pub(crate) fn advice(lists: &[String]) -> String {
    if lists.is_empty() {
        return String::new();
    }
    let marks: Vec<String> = lists.iter().map(|path| mark(path)).collect();
    format!(
        "\n\nMost changes only add lines to these files, so two changes at once conflict there. To keep both sides' lines, add to .gitattributes:\n  {}\nMark only lists of single lines: Git then never asks, and can put two longer blocks into each other.",
        marks.join("\n  ")
    )
}

#[cfg(test)]
mod tests {
    use super::{added_to, advice, mark};

    #[test]
    fn a_list_is_a_line_file_most_changes_only_add_to() {
        let mut numstat = String::new();
        for n in 0..5 {
            numstat.push_str("1\t0\tnotes/log.md\n1\t0\tsrc/a.rs\n3\t2\tREADME.md\n");
            if n < 4 {
                numstat.push_str("1\t0\tfew.md\n");
            }
        }
        numstat.push_str("0\t1\tnotes/log.md\n-\t-\tlogo.png\n");
        assert_eq!(added_to(&numstat), ["notes/log.md"]);
    }

    #[test]
    fn a_mark_quotes_a_name_with_a_space() {
        assert_eq!(mark("a.md"), "a.md merge=union");
        assert_eq!(mark("a b.md"), "\"a b.md\" merge=union");
        assert_eq!(advice(&[]), "");
    }
}
