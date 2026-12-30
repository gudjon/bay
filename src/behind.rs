//! G1397: a view that is behind its change. One author's two machines, or two sessions, each hold a
//! view of one change; a draft submitted from one leaves the other's view on an older one. Frozen as
//! it is, that view would put the older files over the newer draft, with no word to anyone.

use crate::change::{Chain, ChangeRecord, commit_on_by, freeze_draft, newer_base};
use crate::git::Git;
use crate::merge::{Merge, merge_from};
use crate::repo::Repo;
use crate::result::{BayResult, Reason};
use crate::{inputs, view};
use serde_json::json;

/// When the view of `record`'s change is behind its newest draft: the newest draft the view and the
/// chain share, and that newest one. The shared draft is the one the view last held, or, when a
/// checkpoint it made was set aside because the remote's chain moved apart from it
/// ([`crate::names::KEPT`]), the one before the two chains parted. `None` too for a view that names
/// no draft (an older bay made it), or none the chains link: nothing says then which files are edits.
///
/// # Errors
///
/// The chain cannot be read.
pub fn drafts(
    repo: &Repo,
    chain: &Chain,
    record: &ChangeRecord,
) -> Result<Option<(String, String)>, String> {
    let id = &record.id;
    if !view::journal(repo, id).is_some_and(view::Journal::is_complete) {
        return Ok(None);
    }
    let held = view::held(repo, id);
    if held.is_empty() {
        return Ok(None);
    }
    let linked = chain.joined(id).map_err(|error| error.message())?;
    let Some(newest) = linked.first().cloned() else {
        return Ok(None);
    };
    let mut shared = held.iter().find(|held| linked.contains(held)).cloned();
    for held in &held {
        if shared.is_none() {
            shared = before_parting(repo, chain, id, held, &linked)?;
        }
    }
    Ok(shared
        .filter(|shared| *shared != newest)
        .map(|shared| (shared, newest)))
}

/// The newest of the `linked` drafts at or before `held` in a chain of change `id` set aside here.
fn before_parting(
    repo: &Repo,
    chain: &Chain,
    id: &str,
    held: &str,
    linked: &[String],
) -> Result<Option<String>, String> {
    let kept = format!("{}{id}/", crate::names::KEPT);
    let heads = repo
        .git
        .run(&["for-each-ref", "--format=%(objectname)", &kept])
        .map_err(|error| error.message())?;
    for head in heads.lines() {
        let aside = chain.joined_from(head).map_err(|error| error.message())?;
        let mut older = aside.into_iter().skip_while(|draft| draft != held);
        if let Some(shared) = older.find(|draft| linked.contains(draft)) {
            return Ok(Some(shared));
        }
    }
    Ok(None)
}

/// Merges the change's newest draft into its view when the view is behind it, from the draft the
/// view last held, so its edits and the newer draft's are both in the next freeze. It writes
/// nothing to the chain. `Some` is the `MERGE_CONFLICT` refusal when both changed the same lines:
/// the view then holds the newest draft with the conflicts marked in its files. A view that still
/// holds markers is left as it is; its freeze refuses them.
///
/// # Errors
///
/// A git fault, or the journal cannot be written.
pub fn catch_up(
    repo: &Repo,
    chain: &Chain,
    record: &ChangeRecord,
    trunk: &str,
) -> Result<Option<BayResult>, String> {
    let Some((held, newest)) = drafts(repo, chain, record)? else {
        return Ok(None);
    };
    let id = &record.id;
    let path = repo.view_path(id);
    let view = Git::new(&path);
    let words = |commit: &str| {
        repo.git
            .run(&["log", "-1", "--format=%B", commit])
            .map_err(|error| error.message())
    };
    crate::assets::offload_view(repo, &path)?;
    let base = newer_base(&view, &record.base, trunk).unwrap_or_else(|| record.base.clone());
    let held_words = words(&held)?;
    let mine = freeze_draft(&view, &base, &held_words).map_err(|error| error.message())?;
    if !crate::publish::conflict_marked(&repo.git, &base, &mine)?.is_empty() {
        return Ok(None);
    }
    let merged = merge_from(&repo.git, &held, &newest, &mine).map_err(|error| error.message())?;
    let (tree, conflicts) = match merged {
        Merge::Clean(tree) => (tree, None),
        Merge::Conflict(paths, tree) => (tree, Some(paths)),
    };
    let said = if words(&mine)? == held_words {
        &newest
    } else {
        &mine
    };
    let caught = commit_on_by(&repo.git, &tree, &base, &words(said)?, said)
        .map_err(|error| error.message())?;
    // Git writes over a file it ignores; the freeze above holds every other one.
    let added = [
        "diff",
        "--name-only",
        "--diff-filter=A",
        "-z",
        &mine,
        &caught,
    ];
    let added = repo.git.run(&added).map_err(|error| error.message())?;
    let in_the_way: Vec<&str> = added
        .split('\0')
        .filter(|file| !file.is_empty() && path.join(file).symlink_metadata().is_ok())
        .collect();
    if !in_the_way.is_empty() {
        return Ok(Some(
            BayResult::blocked(Reason::MergeConflict)
                .with_change(id.clone())
                .with_detail(json!({
                    "conflicts": in_the_way,
                    "trunk": trunk,
                    "base": base,
                    "view": path.display().to_string(),
                    "next": "the change's newer draft from another machine or session adds the \
                        listed files, and the view holds ignored files of the same names: move \
                        them out of the view, then run the command again",
                })),
        ));
    }
    view::keep_declared(repo, id, &inputs::paths(&record.declared_inputs))
        .map_err(|error| error.message())?;
    if conflicts.is_some() {
        // A file with no lines takes no markers: the view then holds the newer draft's, and this
        // keeps the one that was here.
        let kept = format!("{}{id}.mine-{mine}", crate::names::VIEW_KEPT);
        repo.git
            .run(&["update-ref", &kept, &mine])
            .map_err(|error| error.message())?;
    }
    // Not forced: the index holds `mine`, so Git refuses to write over a file changed since.
    let writes = Git::new(&path).fetching().writing_tree();
    writes
        .run(&["read-tree", "-m", "-u", &mine, &caught])
        .and_then(|_| writes.run(&["update-ref", "--no-deref", "HEAD", &caught]))
        .map_err(|error| error.message())?;
    let declared = inputs::paths(&record.declared_inputs);
    let covered = |file: &str| {
        declared.is_empty() || declared.iter().any(|outer| inputs::within(outer, file))
    };
    crate::assets::fill_tree(repo, &path, &caught, &covered)?;
    // Last: one cut short before it merges the same draft again, which changes nothing.
    view::set_draft(repo, id, &newest)?;
    Ok(conflicts.map(|paths| {
        BayResult::blocked(Reason::MergeConflict)
            .with_change(id.clone())
            .with_detail(json!({
                "conflicts": paths,
                "trunk": trunk,
                "base": base,
                "mine": mine,
                "view": path.display().to_string(),
                "next": "another machine or session submitted a newer draft of this change that \
                    changes the same lines; the view holds both, with conflict markers in the \
                    listed paths: resolve them there, then bay merge. A binary file holds the \
                    newer draft's version; yours is in the commit `mine` names",
            }))
    }))
}
