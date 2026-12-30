//! G1397: a view that is behind its change. One author's two machines, or two sessions, each hold a
//! view of one change; a draft submitted from one leaves the other's view on an older one. Frozen as
//! it is, that view would put the older files over the newer draft, with no word to anyone.

use crate::change::{Chain, ChangeRecord, ChangeState, commit_on_by, freeze_draft, newer_base};
use crate::git::Git;
use crate::merge::{Merge, merge_from, merge_unshared};
use crate::repo::Repo;
use crate::result::{BayResult, Reason};
use crate::{assets, inputs, view};
use serde_json::json;

/// A view that is behind its change.
pub struct Behind {
    /// The newest draft the view and the chain share, when one is known. A retention cut leaves no
    /// older draft, so a view from before one shares none with the change opened again (G1399).
    pub shared: Option<String>,
    /// The change's newest draft.
    pub newest: String,
}

/// Whether the view of `record`'s change is behind its newest draft. The shared draft is the one
/// the view last held, or, when a checkpoint it made was set aside because the remote's chain moved
/// apart from it ([`crate::names::KEPT`]), the one before the two chains parted. `None` too for a
/// view that names no draft (an older bay made it): nothing says then which files are edits.
///
/// # Errors
///
/// The chain cannot be read.
pub fn drafts(repo: &Repo, chain: &Chain, record: &ChangeRecord) -> Result<Option<Behind>, String> {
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
    // The chain took the draft a killed command was about to record: the view holds it, whatever a
    // later command is about to append.
    if held.len() > 1 && shared.is_some() && shared.as_ref() == held.first() {
        view::set_draft(repo, id, &held[0])?;
    }
    for held in &held {
        if shared.is_none() {
            shared = before_parting(repo, chain, id, held, &linked)?;
        }
    }
    // A landed change that was cut keeps the draft that landed, older than any the view made since.
    let parted = shared.is_none() && record.state != ChangeState::Landed;
    Ok(
        (parted || shared.as_ref().is_some_and(|shared| *shared != newest))
            .then_some(Behind { shared, newest }),
    )
}

/// The draft that `held` and the `linked` drafts share, as a chain of change `id` set aside here says:
/// `held` itself when a linked one joined after it, else the newest linked one before it.
fn before_parting(
    repo: &Repo,
    chain: &Chain,
    id: &str,
    held: &str,
    linked: &[String],
) -> Result<Option<String>, String> {
    let shares = |draft: &String| linked.contains(draft);
    for (newer, older) in around(repo, chain, id, held)? {
        if newer.iter().any(shares) {
            return Ok(Some(held.to_owned()));
        }
        if let Some(shared) = older.into_iter().find(shares) {
            return Ok(Some(shared));
        }
    }
    Ok(None)
}

/// The drafts that joined a chain after one, and those from that one back.
type Around = (Vec<String>, Vec<String>);

/// For each chain of change `id` set aside here that holds `held`: the drafts that joined after it, and
/// those from it back, the newest first.
fn around(repo: &Repo, chain: &Chain, id: &str, held: &str) -> Result<Vec<Around>, String> {
    let kept = format!("{}{id}/", crate::names::KEPT);
    let heads = repo
        .git
        .run(&["for-each-ref", "--format=%(objectname)", &kept])
        .map_err(|error| error.message())?;
    let mut found = Vec::new();
    for head in heads.lines() {
        let mut newer = chain.joined_from(head).map_err(|error| error.message())?;
        if let Some(at) = newer.iter().position(|draft| draft == held) {
            let older = newer.split_off(at);
            found.push((newer, older));
        }
    }
    Ok(found)
}

/// The tree of the `newest` draft with what the view, frozen as `mine`, changed since the draft both
/// `shared`, and the paths in conflict.
fn merged(
    repo: &Repo,
    id: &str,
    shared: Option<&str>,
    newest: &str,
    mine: &str,
) -> Result<(String, Option<Vec<String>>), String> {
    let merged = if let Some(shared) = shared {
        merge_from(&repo.git, shared, newest, mine)
    } else {
        let paths = unshared(repo, id, mine, newest)?;
        merge_unshared(&repo.git, mine, newest, mine, &paths)
    };
    match merged.map_err(|error| error.message())? {
        Merge::Clean(tree) => Ok((tree, None)),
        Merge::Conflict(paths, tree) => Ok((tree, Some(paths))),
    }
}

/// The large files whose line in the list changed in the view, frozen as `mine`, since the
/// `shared` draft.
fn large_changed(
    repo: &Repo,
    shared: Option<&str>,
    mine: &str,
) -> Result<std::collections::BTreeSet<String>, String> {
    let lines = |commit: &str| assets::manifest_at(&repo.git, commit);
    let before = shared.map(lines).transpose()?.unwrap_or_default();
    let changed = lines(mine)?.into_iter();
    let changed = changed.filter(|line| !before.contains(line));
    Ok(changed.map(|line| line.path).collect())
}

/// The paths the view, frozen as `mine`, and the `newest` draft hold differently, with no draft known
/// that both saw, less those the view holds as main did and never changed: only the newest draft
/// changed these. From main alone, a text the newest draft took out reads as one the view added.
fn unshared(repo: &Repo, id: &str, mine: &str, newest: &str) -> Result<Vec<String>, String> {
    let changed = |from: &str, to: &str| {
        let args = ["diff", "--name-only", "--no-renames", "-z", from, to];
        listed(&repo.git, &args)
    };
    let mut paths = changed(mine, newest)?;
    // Each from the main commit it stands on: the newest draft's may be newer, and what main changed
    // between the two is no edit of anyone here.
    let from_main = |commit: &str, tree: &str| {
        let main = repo.git.run(&["merge-base", commit, newest]);
        changed(&main.map_err(|error| error.message())?, tree)
    };
    let here =
        stood_on(&Git::new(repo.view_path(id)), newest).and_then(|main| changed(&main, mine));
    // An edit taken back since is in an older draft alone.
    let chain = Chain::new(&repo.git);
    let mut drafts = std::collections::BTreeSet::new();
    for held in view::held(repo, id) {
        for (_, older) in around(repo, &chain, id, &held)? {
            drafts.extend(older);
        }
        drafts.insert(held);
    }
    let touched: Result<Vec<Vec<String>>, String> = std::iter::once(here)
        .chain(drafts.iter().map(|draft| from_main(draft, draft)))
        .collect();
    // The drafts the view held may be gone: then each path counts as changed here.
    if let Ok(touched) = touched {
        paths.retain(|path| touched.iter().any(|touched| touched.contains(path)));
    }
    Ok(paths)
}

/// Whether something other than a folder stands at `path` of the view, or on the way to it, or a
/// folder does at `path` itself.
fn taken(view: &std::path::Path, path: &str) -> bool {
    let mut at = view.to_path_buf();
    path.split('/').any(|part| {
        at.push(part);
        std::fs::symlink_metadata(&at).is_ok_and(|found| !found.is_dir())
    }) || at.is_dir()
}

/// Those of `paths` that Git writes into the view, whose sparse set may hold more than the declared
/// paths. All of them when Git cannot say: a full view, or a Git before 2.41.
fn written(view: &Git, paths: Vec<String>) -> Vec<String> {
    let sparse = view.run(&["config", "--bool", "core.sparseCheckout"]);
    if sparse.is_ok_and(|sparse| sparse == "true") {
        let args = ["sparse-checkout", "check-rules", "-z"];
        if let Ok(held) = view.run_with(&args, &[], Some(paths.join("\0").as_bytes())) {
            let held = held.split('\0').filter(|path| !path.is_empty());
            return held.map(str::to_owned).collect();
        }
    }
    paths
}

/// The paths Git names with `args`, which hold `-z`. A name that is no UTF-8 is given as near as text
/// can: main may hold one, and it must stop no command.
fn listed(git: &Git, args: &[&str]) -> Result<Vec<String>, String> {
    let out = git.run_bytes(args, &[], None);
    let out = out.map_err(|error| error.message())?;
    let names = out.split(|byte| *byte == 0).filter(|name| !name.is_empty());
    Ok(names
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

/// The ignored files of the view `view` that a move from commit `mine` to `caught` would write over
/// or delete: one at the path of a file it adds, or in the place of a folder of one. With `filled`,
/// the large files of that commit are written too, and so is a file outside the view's sparse set;
/// without, a file made since `mine` that Git does not ignore counts as well.
/// Git takes such a file for one nobody needs; every other file is in `mine`.
///
/// # Errors
///
/// A git fault.
pub fn in_the_way(
    view: (&Git, &std::path::Path),
    mine: &str,
    caught: &str,
    filled: Option<&str>,
) -> Result<Vec<String>, String> {
    let (view, root) = view;
    let range = ["--diff-filter=A", "-z", mine, caught];
    let mut added = listed(
        view,
        &[&["diff", "--name-only", "--no-renames"], &range[..]].concat(),
    )?;
    // The files the manifest of large files adds are written too.
    let held = assets::manifest_at(view, mine)?;
    if let Some(filled) = filled {
        added.extend(
            assets::manifest_at(view, filled)?
                .into_iter()
                .map(|entry| entry.path)
                .filter(|path| !held.iter().any(|entry| entry.path == *path)),
        );
    }
    // Most often nothing stands there, and the ignored files, which can be many, are not listed.
    added.retain(|path| taken(root, path));
    if filled.is_none() && !added.is_empty() {
        added = written(view, added);
    }
    if added.is_empty() {
        return Ok(Vec::new());
    }
    let tops: std::collections::BTreeSet<String> = added
        .iter()
        .filter_map(|path| path.split('/').next())
        .map(|top| format!(":(top,literal){top}"))
        .collect();
    let mut args = vec!["ls-files", "-z", "-o"];
    if filled.is_some() {
        args.extend(["-i", "--exclude-standard"]);
    }
    args.push("--");
    args.extend(tops.iter().map(String::as_str));
    let mut found = listed(view, &args)?;
    found.retain(|file| {
        added
            .iter()
            .any(|path| inputs::within(file, path) || inputs::within(path, file))
            // A large file of the view's own draft: the store holds its bytes.
            && !held.iter().any(|entry| entry.path == *file)
    });
    Ok(found)
}

/// The commit of main that the view `view` and the `newest` draft both stand on.
fn stood_on(view: &Git, newest: &str) -> Result<String, String> {
    view.run(&["merge-base", "HEAD", newest])
        .map_err(|error| error.message())
}

/// G1400: the files the `newest` draft, on the main commit `base`, changed in a view that held `mine`
/// and holds `caught` now, less those only main changed since `old`, the one the view stood on, and
/// the `conflicts`, which the refusal names. It is told, never relied on: a
/// name Git cannot give is left out, and no fault of it stops a merge that is done.
fn taken_in(
    view: &Git,
    (old, mine, caught): (&str, &str, &str),
    (base, newest): (&str, &str),
    conflicts: &[String],
) -> Vec<String> {
    let changed = |from: &str, to: &str| -> std::collections::BTreeSet<String> {
        let args = ["diff", "--name-only", "--no-renames", "-z", from, to];
        let names = listed(view, &args).unwrap_or_default();
        names.into_iter().collect()
    };
    let (theirs, here) = (changed(base, newest), changed(old, mine));
    let differs = changed(newest, caught);
    let mut files = changed(mine, caught);
    files.retain(|file| {
        // Main's own text there: the newer draft took an edit back, unless one made here still stands.
        let taken_back = here.contains(file) && !differs.contains(file);
        (theirs.contains(file) || taken_back) && !conflicts.contains(file)
    });
    files.into_iter().collect()
}

/// `result`, naming the `files` a command took in ([`catch_up`]).
#[must_use]
pub fn name_taken_in(mut result: BayResult, files: &[String]) -> BayResult {
    // A retry may take the same file in again.
    let files: std::collections::BTreeSet<&String> = files.iter().collect();
    if !files.is_empty() {
        result.detail.get_or_insert_with(|| json!({}))["taken_in"] = json!(files);
    }
    result
}

/// The refusal over `conflicts`, the paths both the view and the newer draft changed.
fn both_changed(id: &str, conflicts: &[String], detail: [(&str, &str); 4]) -> BayResult {
    let mut said = json!({
        "conflicts": conflicts,
        "next": "another machine or session submitted a newer draft of this change that \
            changes the same lines; the view holds both, with conflict markers in the \
            listed paths: resolve them there, then bay merge. A binary file holds the \
            newer draft's version; yours is in the commit `mine` names. A file that one \
            side deleted has no markers: keep it or delete it",
    });
    for (key, value) in detail {
        said[key] = json!(value);
    }
    BayResult::blocked(Reason::MergeConflict)
        .with_change(id)
        .with_detail(said)
}

/// Merges the change's newest draft into its view when the view is behind it, from the draft the
/// view last held, so its edits and the newer draft's are both in the next freeze. It writes
/// nothing to the chain. `Some` is the `MERGE_CONFLICT` refusal when both changed the same lines:
/// the view then holds the newest draft with the conflicts marked in its files. A view that still
/// holds markers is left as it is; its freeze refuses them. G1400: otherwise, the files the newer
/// draft changed in the view, for the command to name.
///
/// # Errors
///
/// A git fault, or the journal cannot be written.
pub fn catch_up(
    repo: &Repo,
    chain: &Chain,
    record: &ChangeRecord,
    trunk: &str,
) -> Result<Result<Vec<String>, BayResult>, String> {
    let Some(Behind { shared, newest }) = drafts(repo, chain, record)? else {
        return Ok(Ok(Vec::new()));
    };
    let id = &record.id;
    let path = repo.view_path(id);
    let view = Git::new(&path);
    let words = |commit: &str| {
        repo.git
            .run(&["log", "-1", "--format=%B", commit])
            .map_err(|error| error.message())
    };
    assets::offload_view(repo, &path)?;
    let base = newer_base(&view, &record.base, trunk).unwrap_or_else(|| record.base.clone());
    let held_words = words(shared.as_ref().unwrap_or(&newest))?;
    let mine = freeze_draft(&view, &base, &held_words).map_err(|error| error.message())?;
    if !crate::publish::conflict_marked(&repo.git, &base, &mine)?.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let (tree, conflicts) = merged(repo, id, shared.as_deref(), &newest, &mine)?;
    let said = if words(&mine)? == held_words {
        &newest
    } else {
        &mine
    };
    let caught = commit_on_by(&repo.git, &tree, &base, &words(said)?, said)
        .map_err(|error| error.message())?;
    // A manifest with conflict markers names no files: the view then takes the newer draft's.
    let manifest = |paths: &Vec<String>| paths.iter().any(|file| file == assets::MANIFEST);
    let filled = if conflicts.as_ref().is_some_and(manifest) {
        &newest
    } else {
        &caught
    };
    let in_the_way = in_the_way((&view, &path), &mine, &caught, Some(filled))?;
    if !in_the_way.is_empty() {
        return Ok(Err(BayResult::blocked(Reason::MergeConflict)
            .with_change(id.clone())
            .with_detail(json!({
                "conflicts": in_the_way,
                "trunk": trunk,
                "base": base,
                "view": path.display().to_string(),
                "next": "the change's newer draft from another machine or session adds the \
                    listed files, and the view holds ignored files of the same names: move \
                    them out of the view, then run the command again",
            }))));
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
    let old = stood_on(&view, &newest).unwrap_or_else(|_| base.clone());
    // Not forced: the index holds `mine`, so Git refuses to write over a file changed since.
    let writes = Git::new(&path).fetching().writing_tree();
    writes
        .run(&["read-tree", "-m", "-u", &mine, &caught])
        .and_then(|_| writes.run(&["update-ref", "--no-deref", "HEAD", &caught]))
        .map_err(|error| error.message())?;
    let declared = inputs::paths(&record.declared_inputs);
    view::show_conflicts(
        repo,
        id,
        &declared,
        conflicts.as_deref().unwrap_or_default(),
    )
    .map_err(|error| error.message())?;
    // With its list in conflict, a large file changed here since the shared draft stays as it is.
    let kept = if *filled == newest {
        large_changed(repo, shared.as_deref(), &mine)?
    } else {
        std::collections::BTreeSet::new()
    };
    let covered = |file: &str| {
        let declared =
            declared.is_empty() || declared.iter().any(|outer| inputs::within(outer, file));
        declared && !kept.contains(file)
    };
    assets::fill_tree(repo, &path, filled, &covered)?;
    // Last: one cut short before it merges the same draft again, which changes nothing.
    view::set_draft(repo, id, &newest)?;
    let listed = conflicts.as_deref().unwrap_or_default();
    let named = taken_in(&view, (&old, &mine, &caught), (&base, &newest), listed);
    let Some(paths) = conflicts else {
        return Ok(Ok(named));
    };
    let at = path.display().to_string();
    let detail = [
        ("trunk", trunk),
        ("base", &base),
        ("mine", &mine),
        ("view", &at),
    ];
    let refusal = both_changed(id, &paths, detail);
    Ok(Err(name_taken_in(refusal, &named)))
}
