//! Merging a draft onto trunk without touching any workspace.

use crate::git::{Git, GitError};
use std::collections::BTreeSet;

/// Git's variable naming the tree it reads `.gitattributes` from (`--attr-source`).
pub const ATTR_SOURCE: &str = "GIT_ATTR_SOURCE";

pub enum Merge {
    /// The merged result tree.
    Clean(String),
    /// The paths that conflict, and the result tree with conflict markers in them.
    Conflict(Vec<String>, String),
}

/// `git merge-tree --write-tree <trunk> <draft>`: the merge base is found by Git.
///
/// # Errors
///
/// A git fault (a conflict is not one: it is [`Merge::Conflict`]), including a draft that shares
/// no history with trunk: bay never passes `--allow-unrelated-histories` (G211).
pub fn merge_onto(git: &Git, trunk: &str, draft: &str) -> Result<Merge, GitError> {
    merge_tree(git, None, trunk, draft)
}

/// `theirs` merged onto `ours` from the `base` given, not the one Git finds.
///
/// # Errors
///
/// A git fault (a conflict is not one: it is [`Merge::Conflict`]).
pub fn merge_from(git: &Git, base: &str, ours: &str, theirs: &str) -> Result<Merge, GitError> {
    merge_tree(git, Some(base), ours, theirs)
}

/// The tree that reverts `commit` onto `trunk` (`bay undo`):
/// `git merge-tree --write-tree --merge-base=<commit> <trunk> <commit>^`.
///
/// # Errors
///
/// A git fault (a conflict is not one: it is [`Merge::Conflict`]).
pub fn revert_onto(git: &Git, trunk: &str, commit: &str) -> Result<Merge, GitError> {
    merge_tree(git, Some(commit), trunk, &format!("{commit}^"))
}

/// What stands in the base for a file of no known common text: it is no text of either side.
const NO_COMMON_TEXT: &str = "bay: the two sides share no known text of this file\n";

/// G1399: `theirs` merged onto `ours` from `base`, where each of `paths` has no known common text:
/// one the two sides hold differently is a conflict, a file one of them lacks too, whatever its
/// merge attributes say. From a guessed base, a line one side took out came back with no word.
///
/// # Errors
///
/// A git fault (a conflict is not one: it is [`Merge::Conflict`]).
pub fn merge_unshared(
    git: &Git,
    base: &str,
    ours: &str,
    theirs: &str,
    paths: &[String],
) -> Result<Merge, GitError> {
    // A link, which neither side is likely to hold: a file's mode alone then differs from the base's
    // on both sides too, and is no clean merge. Against a link, Git merges two files as from an
    // empty one, so a file that one side emptied has a file there (G1402).
    let (emptied, others): (Vec<String>, Vec<String>) = {
        let empty = emptied(git, ours, theirs)?;
        paths.iter().cloned().partition(|path| empty.contains(path))
    };
    let tree = with_files(git, base, &others, ("120000", NO_COMMON_TEXT))?;
    let tree = with_files(git, &tree, &emptied, ("100644", NO_COMMON_TEXT))?;
    let base = crate::change::commit_on_by(git, &tree, base, "no common text", ours)?;
    let none = git.run_with(&["mktree"], &[], Some(b""))?;
    merge_tree_by(git, Some(&base), ours, theirs, &none)
}

/// The files that hold no byte in one of the trees `ours` and `theirs` and differ in the other.
fn emptied(git: &Git, ours: &str, theirs: &str) -> Result<BTreeSet<String>, GitError> {
    let empty = git.run_with(&["hash-object", "--stdin"], &[], Some(b""))?;
    let args = ["diff-tree", "-r", "-z", "--no-renames", ours, theirs];
    let out = git.run(&args)?;
    let mut fields = out.split('\0');
    let mut found = BTreeSet::new();
    while let (Some(entry), Some(path)) = (fields.next(), fields.next()) {
        // `:<mode> <mode> <id> <id> <status>`
        let ids: Vec<&str> = entry.split(' ').skip(2).take(2).collect();
        if ids.iter().filter(|id| **id == empty.trim()).count() == 1 {
            found.insert(path.to_owned());
        }
    }
    Ok(found)
}

fn merge_tree(git: &Git, base: Option<&str>, ours: &str, theirs: &str) -> Result<Merge, GitError> {
    // Item 1a: merge attributes (`merge=union` for an append-only list) come from
    // `ours`, main, never from the change merged onto it, so no change picks how it is merged.
    merge_tree_by(git, base, ours, theirs, ours)
}

/// [`merge_tree`], with the merge attributes of the tree `attributes`.
fn merge_tree_by(
    git: &Git,
    base: Option<&str>,
    ours: &str,
    theirs: &str,
    attributes: &str,
) -> Result<Merge, GitError> {
    let base = base.map(|base| format!("--merge-base={base}"));
    // `-z`: without it Git quotes a path with a letter outside ASCII, and no file has that name.
    let mut args = vec![
        "merge-tree",
        "--write-tree",
        "-z",
        "--name-only",
        "--no-messages",
    ];
    args.extend(base.as_deref());
    args.extend([ours, theirs]);
    // A content merge reads the blobs both sides changed: in a blob-less store, Git fetches them.
    let (code, stdout, stderr) = git
        .fetching()
        .run_status_with(&args, &[(ATTR_SOURCE, attributes)])?;
    let mut lines = stdout.split('\0');
    let tree = lines.next().unwrap_or_default().to_owned();
    // G211: Git also exits 1 for a revision it cannot read, printing no tree, so a conflict is
    // exit 1 with a tree id; anything else is a fault and builds no candidate.
    let is_tree = !tree.is_empty() && tree.bytes().all(|byte| byte.is_ascii_hexdigit());
    match code {
        0 if is_tree => settle_revision(git, base.as_deref(), ours, theirs, Vec::new(), tree),
        1 if is_tree => {
            let paths: Vec<String> = lines
                .take_while(|line| !line.is_empty())
                .map(str::to_owned)
                .collect();
            match manifest_resolved(git, base.as_deref(), ours, theirs, paths, tree)? {
                Merge::Clean(tree) => {
                    settle_revision(git, base.as_deref(), ours, theirs, Vec::new(), tree)
                }
                Merge::Conflict(paths, tree) => {
                    settle_revision(git, base.as_deref(), ours, theirs, paths, tree)
                }
            }
        }
        _ => Err(GitError::Failed {
            args: args.join(" "),
            stderr,
        }),
    }
}

/// A conflict in `.bay-assets` alone is no conflict of the work. Its lines are
/// keyed by path, so it is merged path by path (`crate::assets::merge3`): two changes that each
/// add a file merge, and only a path both sides changed differently stays a conflict. The
/// resolved manifest replaces the marked one in `tree`; the other paths stay as Git left them.
fn manifest_resolved(
    git: &Git,
    base: Option<&str>,
    ours: &str,
    theirs: &str,
    mut paths: Vec<String>,
    tree: String,
) -> Result<Merge, GitError> {
    if !paths.iter().any(|path| path == crate::assets::MANIFEST) {
        return Ok(Merge::Conflict(paths, tree));
    }
    let base = match base {
        Some(base) => base.trim_start_matches("--merge-base=").to_owned(),
        None => git.run(&["merge-base", ours, theirs])?,
    };
    let text = |commit: &str| {
        git.file_at(commit, crate::assets::MANIFEST)
            .map(Option::unwrap_or_default)
    };
    let Some(merged) = crate::assets::merge3(&text(&base)?, &text(ours)?, &text(theirs)?) else {
        return Ok(Merge::Conflict(paths, tree));
    };
    let tree = with_file(git, &tree, crate::assets::MANIFEST, &merged)?;
    paths.retain(|path| path != crate::assets::MANIFEST);
    Ok(if paths.is_empty() {
        Merge::Clean(tree)
    } else {
        Merge::Conflict(paths, tree)
    })
}

/// A temporary file's path no other merge in this process or another uses. G751 (a fleet
/// finding, 2026-11-16: a `write-tree` killed at its bound left `<index>.lock` behind, and a
/// later process that reused the process id and counter failed with "File exists"): the name
/// carries the time in nanoseconds too, so a reused process id never names a dead one's file.
fn scratch_file(name: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    std::env::temp_dir().join(format!(
        "bay-merge-{}-{nanos}-{next}.{name}",
        std::process::id()
    ))
}

/// G751: removes a temporary index and the lock a killed Git command left beside it.
pub(crate) fn remove_scratch_index(index: &std::path::Path) {
    let _ = std::fs::remove_file(index);
    let mut lock = index.as_os_str().to_owned();
    lock.push(".lock");
    let _ = std::fs::remove_file(std::path::PathBuf::from(lock));
}

/// `tree` with `path` holding `text`.
fn with_file(git: &Git, tree: &str, path: &str, text: &str) -> Result<String, GitError> {
    with_files(git, tree, &[path.to_owned()], ("100644", text))
}

/// `tree` with each of `paths` holding `text` under `mode`.
///
/// G1405 (seen 2026-12-28: a change that edits the policy failed five times on two machines,
/// `write-tree exceeded 30s`): the other files of a written folder are `tree`'s own, and a
/// blob-less store holds only those it read. `write-tree` looks for each, and for one it lacks
/// it walks every pack before it fails. No blob is needed to name a tree, and the one that is new
/// here is written above, so Git is told that one may be missing.
fn with_files(
    git: &Git,
    tree: &str,
    paths: &[String],
    (mode, text): (&str, &str),
) -> Result<String, GitError> {
    let blob = git.run_with(
        &["hash-object", "-w", "--stdin"],
        &[],
        Some(text.as_bytes()),
    )?;
    let index = scratch_file("index");
    let index_text = index.display().to_string();
    let envs = [("GIT_INDEX_FILE", index_text.as_str())];
    let entries: Vec<String> = paths
        .iter()
        .map(|path| format!("{mode} {blob}\t{path}\0"))
        .collect();
    let entries = entries.concat();
    let update = ["update-index", "--add", "--replace", "-z", "--index-info"];
    let resolved = git
        .run_with(&["read-tree", tree], &envs, None)
        .and_then(|_| git.run_with(&update, &envs, Some(entries.as_bytes())))
        .and_then(|_| git.run_with(&["write-tree", "--missing-ok"], &envs, None));
    remove_scratch_index(&index);
    resolved
}

/// The top-level `revision = <n>` of a policy's text: its line's index and its number.
fn stated_revision(text: &str) -> Option<(usize, u64)> {
    let mut lines = text.lines().enumerate();
    lines.find_map(|(index, line)| {
        let (key, value) = line.split_once('=')?;
        let number = value.split('#').next()?.trim().parse().ok()?;
        (key.trim() == "revision").then_some((index, number))
    })
}

/// `text` with its `revision` line stating `revision`, whatever follows it on the line.
fn with_revision(text: &str, at: usize, revision: u64) -> String {
    let mut out = String::new();
    for (index, line) in text.lines().enumerate() {
        if index == at {
            let comment = line.split_once('#').map(|(_, comment)| comment);
            out.push_str("revision = ");
            out.push_str(&revision.to_string());
            if let Some(comment) = comment {
                out.push_str(" #");
                out.push_str(comment);
            }
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// G675 (a lint change sat blocked 262 s: it edited a check's script and had not raised the
/// policy's `revision`). `revision` only says the policy changed, so a merged `tree` that changes
/// the policy or an adapter path of main's policy states main's revision plus one, unless it
/// already states more. A policy main or the tree cannot read is left as it is, to its refusal.
///
/// # Errors
///
/// A git fault.
pub fn raise_revision(git: &Git, trunk: &str, tree: &str) -> Result<String, String> {
    let Ok(Some(base)) = crate::policy::load_at(git, trunk) else {
        return Ok(tree.to_owned());
    };
    if !crate::policy::policy_changed(git, trunk, tree, Some(&base))? {
        return Ok(tree.to_owned());
    }
    let path = crate::policy::POLICY_PATH;
    let Some(text) = git.file_at(tree, path).map_err(|error| error.message())? else {
        return Ok(tree.to_owned());
    };
    let Some((at, stated)) = stated_revision(&text) else {
        return Ok(tree.to_owned());
    };
    let main = crate::policy::revision_at(git, trunk)?
        .unwrap_or(0)
        .max(base.revision);
    if stated > main {
        return Ok(tree.to_owned());
    }
    with_file(git, tree, path, &with_revision(&text, at, main + 1)).map_err(|error| error.message())
}

/// G668 (seen 2026-11-06: a policy edited 58 times in a week, and two unrelated edits
/// collided on `revision`, twice in one hour; two that raise it to one number merge cleanly and
/// then fail "must raise"). `revision` only says the policy changed, so when main and a change
/// both raised it, that is no disagreement: the rest of the file merges as ever, and the result
/// states the next number. A change that did not raise it is left to its refusal, and a conflict
/// in the rest of the file stays one.
fn settle_revision(
    git: &Git,
    base: Option<&str>,
    ours: &str,
    theirs: &str,
    mut paths: Vec<String>,
    tree: String,
) -> Result<Merge, GitError> {
    let unchanged = |paths: Vec<String>, tree: String| {
        if paths.is_empty() {
            Merge::Clean(tree)
        } else {
            Merge::Conflict(paths, tree)
        }
    };
    let path = crate::policy::POLICY_PATH;
    // One read for the common case, a change that leaves the policy alone.
    let blob = |commit: &str| format!("{commit}:{path}");
    let (ours_blob, theirs_blob) = (blob(ours), blob(theirs));
    let (_, blobs, _) = git.run_status_with(&["rev-parse", &ours_blob, &theirs_blob], &[])?;
    let blobs: Vec<&str> = blobs.lines().collect();
    if blobs.len() != 2 || blobs[0] == blobs[1] {
        return Ok(unchanged(paths, tree));
    }
    let base = match base {
        Some(base) => base.trim_start_matches("--merge-base=").to_owned(),
        None => git.run(&["merge-base", ours, theirs])?,
    };
    let text = |commit: &str| git.file_at(commit, path);
    let (Some(base_text), Some(ours_text), Some(theirs_text)) =
        (text(&base)?, text(ours)?, text(theirs)?)
    else {
        return Ok(unchanged(paths, tree));
    };
    let (Some(at_base), Some(at_ours), Some(at_theirs)) = (
        stated_revision(&base_text),
        stated_revision(&ours_text),
        stated_revision(&theirs_text),
    ) else {
        return Ok(unchanged(paths, tree));
    };
    let start = at_base.1;
    if at_ours.1 <= start || at_theirs.1 <= start {
        return Ok(unchanged(paths, tree));
    }
    // The three texts, stating one number, so that only the rest of the file can disagree.
    let files = [
        (
            scratch_file("ours"),
            with_revision(&ours_text, at_ours.0, start),
        ),
        (
            scratch_file("base"),
            with_revision(&base_text, at_base.0, start),
        ),
        (
            scratch_file("theirs"),
            with_revision(&theirs_text, at_theirs.0, start),
        ),
    ];
    let written = files
        .iter()
        .try_for_each(|(file, body)| std::fs::write(file, body))
        .map_err(GitError::Spawn);
    let paths_text = files.each_ref().map(|(file, _)| file.display().to_string());
    let outcome = written.and_then(|()| {
        git.run_status_with(
            &[
                "merge-file",
                "-p",
                &paths_text[0],
                &paths_text[1],
                &paths_text[2],
            ],
            &[],
        )
    });
    for (file, _) in &files {
        let _ = std::fs::remove_file(file);
    }
    let (code, merged, _) = outcome?;
    if code != 0 {
        return Ok(unchanged(paths, tree));
    }
    let next = at_theirs.1.max(at_ours.1 + 1);
    let Some((at, _)) = stated_revision(&merged) else {
        return Ok(unchanged(paths, tree));
    };
    let tree = with_file(git, &tree, path, &with_revision(&merged, at, next))?;
    paths.retain(|conflicted| conflicted != path);
    Ok(unchanged(paths, tree))
}

#[cfg(test)]
mod tests {
    /// G751: a temporary index is removed with the lock a killed Git command left beside it,
    /// and two names made at once in one process never meet.
    #[test]
    fn a_scratch_index_goes_with_its_lock_and_never_repeats() {
        let index = super::scratch_file("index");
        assert_ne!(index, super::scratch_file("index"));
        let mut lock = index.as_os_str().to_owned();
        lock.push(".lock");
        let lock = std::path::PathBuf::from(lock);
        std::fs::write(&index, "i").unwrap();
        std::fs::write(&lock, "l").unwrap();
        super::remove_scratch_index(&index);
        assert!(!index.exists() && !lock.exists(), "{}", lock.display());
    }
}
