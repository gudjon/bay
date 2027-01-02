//! `bay start`: open a change, or resume one.
//!
//! Built here (increment 1, basic): a fresh fetch of trunk, a sparse view of the declared
//! paths, the change record and its chain, pushed to the remote; `--resume` checkpoints the
//! draft, brings in a newer trunk and reports what moved. Intent claims and adoption
//! are here too.

use std::path::Path;

use serde_json::{Value, json};

use crate::change::{
    Actor, Chain, ChainError, ChangeRecord, ChangeState, Intent, IntentClaim, RECORD_SCHEMA,
    StartedFrom, actor_source, change_ref, commit_on, current_actor, freeze_draft, intent_hash,
};
use crate::git::{Git, GitError};
use crate::ids::{is_change_id, new_change_id};
use crate::inputs::{self, DeclaredInput, InputName};
use crate::merge::{Merge, merge_onto};
use crate::policy::Policy;
use crate::registry::Registry;
use crate::repo::Repo;
use crate::result::{BayResult, Decision, Reason};
use crate::signing::{Keys, Signer};
use crate::view;

#[derive(Clone)]
pub struct StartRequest {
    pub intent: Option<String>,
    /// Claim the intent's next generation after its change ended without landing, instead of
    /// adopting it (`start --new`, G272). After a landing every start claims the next generation
    /// (G293), so there `--new` changes nothing.
    pub new: bool,
    pub intent_revision: String,
    /// The part of the work on the intent this change is (`start --part`, G1229): a change of
    /// its own on a reference another live change works on.
    pub part: Option<String>,
    pub paths: Vec<String>,
    /// The named inputs given to `--input`.
    pub inputs: Vec<InputName>,
    pub resume: Option<String>,
    /// The landed change this one undoes (`bay undo`); it becomes the `Reverts:` trailer.
    pub reverts: Option<String>,
    /// The landed change this one fixes, or a post check of the policy at its base (`start
    /// --fixes`, G161); it becomes the `Fixes:` trailer.
    /// Unlike `--new`, it claims no generation of that change's intent.
    pub fixes: Option<String>,
    /// The sandbox lane of `.bay/config.toml` this change works in (`start --lane`, NEW-4): its
    /// checks run against the current trunk and it never lands.
    pub lane: Option<String>,
    /// A branch made outside bay this change takes in (`start --from`, G268): a branch name or a
    /// full ref. Its net change since its merge base with trunk is the change's first draft.
    pub from: Option<String>,
    /// The changes this one lands only after (`start --after`, repeatable, G273). Each must be a
    /// change the remote holds, other than this one; none need have landed yet.
    pub after: Vec<String>,
    /// A checkout's edits this change takes in (`bay save`, G279, G510): merged onto the base
    /// as the change's first draft.
    pub saved: Option<Saved>,
    /// Take the named change and its view over from their actor (`start <CHANGE> --adopt`,
    /// G520): the one way a view becomes another actor's.
    pub adopt: bool,
    /// G1142 (a fleet ask, 2026-12-11: giving up a change its actor left took a takeover, a view
    /// and a second command): with `adopt`, the adoption only gives the change up (`bay abandon
    /// <CHANGE> --adopt`, [`give_up`]). It takes over a view of the change this machine holds
    /// and makes none, and the actor's `max_live_changes` refuses it nothing, as the change
    /// ends at once.
    pub give_up: bool,
}

/// The edits made in a checkout that `bay save` takes in (G279): the main checkout's, or with
/// `--paths` those under the paths in the checkout it runs in (G510).
#[derive(Clone)]
pub struct Saved {
    /// A commit of the edits on the checkout's `HEAD`, which is on trunk's history, so its
    /// merge onto the base has that `HEAD` as its merge base.
    pub commit: String,
    /// The first draft's commit message (`bay save --message`).
    pub message: String,
    /// How a refusal names the checkout: `the main checkout`, or the worktree and its path.
    pub checkout: String,
    /// G1070 (K2, `bay save --commit`): the edits are a commit read from Git, and the change
    /// has no view: its drafts are made and landed with none.
    pub viewless: bool,
}

/// G1070: a save of a commit makes no view.
fn viewless(request: &StartRequest) -> bool {
    request.saved.as_ref().is_some_and(|saved| saved.viewless)
}

/// How long a start whose claim push met a held remote ref lock waits before it re-reads.
const CLAIM_LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// The paths `--paths` names, as the change declares them: `.` or `/` (the most natural first
/// guess for "all of it") names the whole tree, which a change declares by naming no path, so
/// its view is a full checkout and takes a new file anywhere. As a sparse rule, `/.` or `/`
/// matched no file, and every new file was refused.
#[must_use]
pub fn declared_paths(paths: Vec<String>) -> Vec<String> {
    let whole = |path: &String| matches!(path.trim().trim_end_matches('/'), "" | ".");
    if paths.iter().any(whole) {
        Vec::new()
    } else {
        paths
    }
}

#[must_use]
pub fn start(dir: &Path, request: &StartRequest) -> BayResult {
    start_with(dir, request, None)
}

/// G1041: why the idle wait's refresh stopped when a write reached the view since its checkpoint.
pub const WRITE_DURING_REFRESH: &str = "the view holds a write made during the refresh";

/// G1403: why the idle wait's refresh leaves a view that holds an untracked file where main adds one.
pub const IN_THE_WAY: &str = "the view holds an untracked file where main adds one";

/// What a start says that a write of the same moment stopped.
const CHANGED_SINCE: &str = "a file of the view was written while main came in, and it is kept; \
    run the command again";

/// G1425: what a start says of edits Git was told not to see, which no run of it gets past.
fn unseen_edits(view: &Path, files: &[String]) -> String {
    let quoted = |word: &str| format!("'{}'", word.replace('\'', r"'\''"));
    let files: Vec<String> = files.iter().map(|file| quoted(file)).collect();
    format!(
        "the view holds edits that Git was told not to see, so no draft holds them, and main changes \
         the same files: run git -C {} update-index --no-assume-unchanged -- {}, then run the command again",
        quoted(&view.display().to_string()),
        files.join(" ")
    )
}

/// G1397: why a checkpoint or the idle wait's refresh leaves a view that is behind its change.
const NEWER_DRAFT: &str = "the change has a newer draft from another machine or session: \
    bay start brings it into the view";

/// G1041: what the idle wait's refresh asks right before the view moves: `Some(why)` stops it
/// there (the session started a turn), `None` lets it go on.
pub type Busy<'a> = &'a dyn Fn() -> Option<String>;

/// G1041: `bay start <id>`, run by the idle wait after a `MERGE_CONFLICT` refusal
/// (`[view] refresh_on_conflict`, `crate::awaiting`): the refresh the agent would run next. It is
/// that start, except right before the view moves: it freezes the view again and needs the draft
/// its checkpoint froze, and it asks `busy`. A write since the checkpoint, or a `Some(why)`, stops
/// it there, before the view moves and before the chain records a move; the result is `failed`
/// and says why.
#[must_use]
pub fn refresh_for_wait(dir: &Path, id: &str, busy: Busy<'_>) -> BayResult {
    let request = StartRequest {
        intent: None,
        new: false,
        intent_revision: "1".to_owned(),
        part: None,
        paths: Vec::new(),
        inputs: Vec::new(),
        resume: Some(id.to_owned()),
        reverts: None,
        fixes: None,
        lane: None,
        from: None,
        after: Vec::new(),
        saved: None,
        adopt: false,
        give_up: false,
    };
    start_with(dir, &request, Some(busy))
}

fn start_with(dir: &Path, request: &StartRequest, busy: Option<Busy<'_>>) -> BayResult {
    let repo = match Repo::open_fetched_with(dir, &start_reads(request)) {
        Ok(repo) => repo,
        Err(error) => return error.into_result(),
    };
    prefetch(&repo, request);
    // G265 (N-13): a box below its disk floor (`bay.minFreeMiB`) starts nothing: no change and
    // no view, measured where the views are made. G1142: giving a change up makes no view.
    let mut floor = if request.give_up {
        Ok(None)
    } else {
        crate::disk::below_floor(&repo.git, &repo.views_dir())
    };
    // G640: below the floor, free what bay may free first, and measure again.
    let mut released = Vec::new();
    if matches!(floor, Ok(Some(_))) {
        released = reclaim(&repo, dir);
        floor = crate::disk::below_floor(&repo.git, &repo.views_dir());
    }
    match floor {
        Ok(None) => {}
        Ok(Some(low)) => {
            let mut detail = low.detail();
            if !released.is_empty() {
                detail["released_views"] = json!(released);
            }
            let mut refused = BayResult::blocked(Reason::DiskLow).with_detail(detail);
            refused.freshness = repo.freshness();
            return refused;
        }
        Err(why) => return BayResult::failed(why),
    }
    let resumed = request
        .resume
        .clone()
        .or_else(|| names_change(&repo, request));
    let result = match &resumed {
        Some(id) if request.adopt => adopt(&repo, id, request),
        Some(id) => resume(
            &repo,
            id,
            request.from.as_deref(),
            &request.paths,
            request.fixes.as_deref(),
            busy,
        ),
        None if request.adopt => Err(format!(
            "--adopt takes the id of a change to take over, and {} names no change here or on \
             the remote",
            request.intent.as_deref().unwrap_or_default()
        )),
        None => open(&repo, request),
    };
    let mut result = result.unwrap_or_else(BayResult::failed);
    // One read of the change for both statements below: `bay start` has a spawn budget (G200).
    let record = result
        .change
        .clone()
        .filter(|_| result.decision == Decision::Ok)
        .map(|id| {
            Chain::new(&repo.git)
                .read(&id)
                .map(|(_, record)| record)
                .map_err(|error| error.message())
        });
    if let Some(record) = &record {
        // NEW-8: a change opened or adopted hears of the live changes that declare its files.
        if resumed.is_none() || request.adopt {
            list_overlaps(&repo, record, &mut result);
        }
        if let Ok(record) = record {
            say_policy(&repo, record, &mut result);
        }
    }
    // G175: the opt-in warm-up of the view's history, once the view is made.
    if repo.config.warm_history() {
        warm_history(&repo, &mut result);
    }
    // G97: views of ended changes past the retention window go, newer work never.
    released.extend(reclaim(&repo, dir));
    if !released.is_empty()
        && let Some(detail) = result.detail.as_mut().and_then(Value::as_object_mut)
    {
        detail.insert("released_views".to_owned(), json!(released));
    }
    // G80: every result says which trunk it reflects, and when that trunk was fetched.
    result.freshness = result.freshness.or_else(|| repo.freshness());
    result
}

/// G300: the change a plain `bay start <CHANGE>` picks up, as `--resume <CHANGE>` does. The
/// positional names a change when it is a change id and that change's ref is here or on the
/// remote; otherwise it is an intent, as before. A start that asks for what only a new change
/// takes (`--new`, `--lane`, `--after`, a save) always opens one. `--from` with a change named
/// replaces its draft, and `--fixes` names it the repair (`resume`).
fn names_change(repo: &Repo, request: &StartRequest) -> Option<String> {
    let id = request.intent.as_deref().filter(|id| is_change_id(id))?;
    if request.new
        || request.reverts.is_some()
        || request.lane.is_some()
        || !request.after.is_empty()
        || request.saved.is_some()
    {
        return None;
    }
    let here = Chain::new(&repo.git).head(id).ok().flatten().is_some();
    (here || repo.fetch_refs(&[change_ref(id)]).is_ok()).then(|| id.to_owned())
}

/// NEW-8: a start that opened or adopted a change lists, in its detail, the live changes whose
/// declared paths overlap the change's own (`overlaps`, `crate::overlap`), from the chains this
/// repository already holds, or why they could not be read (`overlaps_unread`). It never
/// refuses: the listing is what the work may meet.
fn list_overlaps(repo: &Repo, record: &Result<ChangeRecord, String>, result: &mut BayResult) {
    let Some(id) = result.change.clone() else {
        return;
    };
    let Some(detail) = result.detail.as_mut().and_then(Value::as_object_mut) else {
        return;
    };
    let listed = record.as_ref().map_err(String::clone).and_then(|record| {
        crate::overlap::overlaps(repo, &id, &inputs::paths(&record.declared_inputs))
    });
    let (key, value) = match listed {
        Ok(overlaps) => ("overlaps", json!(overlaps)),
        Err(why) => ("overlaps_unread", json!(why)),
    };
    detail.insert(key.to_owned(), value);
}

/// What main's policy tells a start that opened or resumed `record`: [`say_pre_merge`] and
/// [`say_undeclared_inputs`], from one read of the policy (G200: a start has a spawn budget).
fn say_policy(repo: &Repo, record: &ChangeRecord, result: &mut BayResult) {
    let main = repo.trunk_tracking_ref();
    let Some(policy) = crate::policy::load_at(&repo.git, &main).ok().flatten() else {
        return;
    };
    say_pre_merge(repo, &policy, record, result);
    say_undeclared_inputs(repo, &policy, record, result);
}

/// G641: a start states, in its detail (`pre_merge`), whether a check will hold this change's
/// merge: `at_once`, and each pre-merge check a file under its declared paths can wake. A false
/// "may wait" costs a look; `at_once` is never said where the merge would wait for a check, the
/// policy or another change. A repository with no checks, a lane and an unreadable policy say
/// nothing. The merge itself judges the files the change really holds.
fn say_pre_merge(repo: &Repo, policy: &Policy, record: &ChangeRecord, result: &mut BayResult) {
    if record.lane.is_some() {
        return;
    }
    let paths = inputs::paths(&record.declared_inputs);
    let Some((said, _)) = merge_checks(repo, policy, paths, &record.after) else {
        return;
    };
    if let Some(detail) = result.detail.as_mut().and_then(Value::as_object_mut) {
        detail.insert("pre_merge".to_owned(), said);
    }
}

/// G1228: a start names, in its detail (`undeclared_inputs`), each named input whose consumers
/// its declared paths overlap and that it does not declare, with the flag that declares it
/// ([`inputs::undeclared`]); a start that has none says nothing. The policy is main's, the one
/// [`say_pre_merge`] read, so a repository with no `[[input]]` spends no process more (G200).
fn say_undeclared_inputs(
    repo: &Repo,
    policy: &Policy,
    record: &ChangeRecord,
    result: &mut BayResult,
) {
    let Some(named) = undeclared_inputs(repo, policy, &record.base, &record.declared_inputs) else {
        return;
    };
    if let Some(detail) = result.detail.as_mut().and_then(Value::as_object_mut) {
        detail.insert("undeclared_inputs".to_owned(), json!(named));
    }
}

/// [`inputs::undeclared`] of a change that declares `declared` on `base` under `policy`;
/// `None` when it names none.
fn undeclared_inputs(
    repo: &Repo,
    policy: &Policy,
    base: &str,
    declared: &[DeclaredInput],
) -> Option<Vec<Value>> {
    let paths = inputs::paths(declared);
    let named = inputs::undeclared(repo, policy, base, &paths, &inputs::names(declared));
    (!named.is_empty()).then_some(named)
}

/// G662: `bay start <intent> --paths <paths> --dry-run`: what a change to `paths` would meet, read
/// from main's policy and the live changes, with nothing written. G1234: `input_names` are the
/// named inputs its `--input` flags declare, so the preview names no input the start would declare.
#[must_use]
pub fn preview(dir: &Path, paths: &[String], input_names: &[InputName]) -> BayResult {
    let repo = match Repo::open_fetched(dir) {
        Ok(repo) => repo,
        Err(error) => return error.into_result(),
    };
    if let Err(error) = repo.fetch_trunk() {
        return BayResult::failed(error.message());
    }
    let mut detail = serde_json::Map::new();
    detail.insert("dry_run".to_owned(), json!(true));
    detail.insert("paths".to_owned(), json!(paths));
    let main = repo.trunk_tracking_ref();
    if let Err(why) = several_in_one(&repo, paths, &main) {
        return BayResult::failed(why);
    }
    let policy = crate::policy::load_at(&repo.git, &main).ok().flatten();
    if let Some((said, post)) = policy
        .as_ref()
        .and_then(|policy| merge_checks(&repo, policy, paths.to_vec(), &[]))
    {
        detail.insert("pre_merge".to_owned(), said);
        detail.insert("post_merge".to_owned(), post);
    }
    let (key, value) = match crate::overlap::overlaps(&repo, "", paths) {
        Ok(overlaps) => ("overlaps", json!(overlaps)),
        Err(why) => ("overlaps_unread", json!(why)),
    };
    detail.insert(key.to_owned(), value);
    // G1228: the named inputs a change to `paths` would consume and not declare (G1234: with
    // its `--input` flags declared, as the start declares them).
    let declared: Vec<DeclaredInput> = paths
        .iter()
        .map(|path| DeclaredInput::Path(inputs::plain(path).to_owned()))
        .chain(
            input_names
                .iter()
                .cloned()
                .map(|input| DeclaredInput::Named { input }),
        )
        .collect();
    if let Some(named) = policy
        .as_ref()
        .and_then(|policy| undeclared_inputs(&repo, policy, &main, &declared))
    {
        detail.insert("undeclared_inputs".to_owned(), json!(named));
    }
    let mut result = BayResult::ok(Value::Object(detail));
    result.freshness = repo.freshness();
    result
}

/// G641: `{"at_once", "checks"}` for a change declaring `paths` after the changes `after`; `None`
/// where a repository has no checks or its policy cannot be read. G1172: with it `{"checks"}`,
/// each post-merge check those paths can wake: what main runs once the change merged.
fn merge_checks(
    repo: &Repo,
    policy: &Policy,
    paths: Vec<String>,
    after: &[String],
) -> Option<(Value, Value)> {
    let main = repo.trunk_tracking_ref();
    if policy.unchecked || policy.checks.is_empty() {
        return None;
    }
    let declared: Vec<crate::policy::DeclaredPath> = paths
        .into_iter()
        .map(|path| {
            let is_file = !path.ends_with('/')
                && repo
                    .git
                    .run(&["cat-file", "-t", &format!("{main}:{path}")])
                    .is_ok_and(|kind| kind == "blob");
            crate::policy::DeclaredPath { path, is_file }
        })
        .collect();
    let rows = |woken: Vec<(crate::policy::ManifestEntry, String, String)>| -> Vec<Value> {
        woken
            .into_iter()
            .map(|(entry, path, example)| {
                json!({"check": entry.id, "environment": entry.environment,
                    "path": path, "example": example})
            })
            .collect()
    };
    let checks = rows(policy.pre_merge(&declared));
    let post = rows(policy.post_merge(&declared));
    let holds_policy = declared.is_empty() || declared.iter().any(|path| policy.holds_policy(path));
    let at_once = checks.is_empty() && !holds_policy && after.is_empty();
    Some((
        json!({"at_once": at_once, "checks": checks}),
        json!({ "checks": post }),
    ))
}

/// G175: with `[view] warm_history`, a start that made or kept a view fetches the history of
/// its change's declared paths there, and its detail says how much (`history`).
fn warm_history(repo: &Repo, result: &mut BayResult) {
    if result.decision != Decision::Ok {
        return;
    }
    let Some(id) = result.change.clone() else {
        return;
    };
    let Some(detail) = result.detail.as_mut().and_then(Value::as_object_mut) else {
        return;
    };
    let Some(view_path) = detail.get("view").and_then(Value::as_str) else {
        return;
    };
    let view_path = std::path::PathBuf::from(view_path);
    let Ok((_, record)) = Chain::new(&repo.git).read(&id) else {
        return;
    };
    let declared = inputs::paths(&record.declared_inputs);
    detail.insert(
        "history".to_owned(),
        view::warm_history(&view_path, &declared),
    );
}

/// G640: what a start frees, in a clone a runner may never visit: this clone's day-old
/// half-written packs (G595) and the views of ended changes (G97). Returns the views released.
fn reclaim(repo: &Repo, dir: &Path) -> Vec<String> {
    crate::executor::sweep_tmp_packs(repo);
    // G781: bay's scratch refs a process that has ended left behind.
    crate::scratch::prune(&repo.git);
    // G798: the kept files no tree links, on the same hourly rule as a check's prune.
    crate::materialize::prune_kept(&repo.common_dir);
    // G813: the session records and state folders no write touched for the retention window.
    crate::session::prune_records(repo);
    release_views(repo, dir, std::time::Duration::ZERO)
}

/// G97, G795: the views of changes that ended `window` or more ago ([`release_ended`]) and the
/// day-old folders no view owns, freed. A start frees them at once; a runner's idle pass, where
/// no start may come, a day on (G1075, `crate::executor`). Returns the views released.
pub(crate) fn release_views(repo: &Repo, dir: &Path, window: std::time::Duration) -> Vec<String> {
    let mut released = release_ended(repo, dir, window);
    released.extend(view::sweep_orphans(repo));
    released
}

/// G97: before a new change, release this machine's views of changes that ended `window` or more
/// ago, keeping any that holds newer work than the revision its change ended with. The view
/// `dir` stands in, and the view of a live session on this machine (its latest work record line
/// is fresh and not ended), are in use and kept.
fn release_ended(repo: &Repo, dir: &Path, window: std::time::Duration) -> Vec<String> {
    let chain = Chain::new(&repo.git);
    let in_use = views_in_use(repo, dir);
    // Decided 2026-10-26: a view of an ended change that holds nothing newer is released at
    // once. Its work is on main or recorded on the chain; the retention window keeps the chain's
    // records, never a view (a fleet's shared checkout held 574 views). A lane change keeps its
    // own window.
    // G747 (a measurement, 2026-11-15: after G743 a start still read each of 106 views' change,
    // its drafts and its end time, about 900 Git calls, before taking the kept judgement): one
    // listing names every chain's head, and a view kept as holding something newer at that head,
    // with nothing in it moved, is passed over before anything of it is read.
    let heads = chain.heads();
    view::release_ended(repo, window, &|id| {
        if heads
            .get(id)
            .is_some_and(|head| view::kept_holding_newer(repo, id, head))
        {
            return None;
        }
        ended_view(repo, &chain, &in_use, id)
    })
}

/// G665: the views [`release_ended`] would release, removing nothing. `in_time` stops the reading
/// once it says no; then the second value is false.
pub(crate) fn would_release(
    repo: &Repo,
    dir: &Path,
    in_time: &dyn Fn() -> bool,
) -> (Vec<String>, bool) {
    let chain = Chain::new(&repo.git);
    let in_use = views_in_use(repo, dir);
    let (mut free, whole) = view::would_release(
        repo,
        std::time::Duration::ZERO,
        &|id| ended_view(repo, &chain, &in_use, id),
        in_time,
    );
    // G795: and the day-old folders no view owns.
    free.extend(view::orphans(repo, false));
    (free, whole)
}

/// The view `dir` stands in, and the view of each live session on this machine.
fn views_in_use(repo: &Repo, dir: &Path) -> Vec<String> {
    let mut in_use: Vec<String> = repo.view_change(dir).into_iter().collect();
    let lines = crate::live::lines(repo).unwrap_or_default();
    let rows = crate::live::rows_of(
        lines,
        crate::live::unix_now(),
        repo.config.takeover().as_secs(),
    );
    in_use.extend(
        rows.iter()
            .filter_map(|row| row["change"].as_str().map(str::to_owned)),
    );
    in_use
}

/// What cleanup knows of change `id`'s view: `None` while it is in use or has not ended.
///
/// G1066 (seen 2026-12-06: on one machine, 34 views of ended changes in two stores
/// outlived every start; each change's chain had moved to the shard index, so reading its chain
/// found no change and its view was never judged): a chain that moved is read from the shard
/// that keeps it ([`crate::compact::kept_chain`]), and a view kept as holding something newer at
/// that head is passed over (G747). A store that no longer holds the head reads what the change
/// left, and when it ended, from its landed marker or the shard commit that wrote it
/// ([`moved_end`]).
fn ended_view(repo: &Repo, chain: &Chain, in_use: &[String], id: &str) -> Option<view::Ended> {
    if in_use.iter().any(|used| used == id) {
        return None;
    }
    let (head, record, shard) = match chain.read(id) {
        Ok((head, record)) => (head, record, None),
        Err(ChainError::NotFound) => {
            let kept = crate::compact::kept_chain(&repo.git, id).ok()??;
            if view::kept_holding_newer(repo, id, &kept.head) {
                return None;
            }
            (kept.head, kept.record, Some(kept.index))
        }
        Err(_) => return None,
    };
    // NEW-4: a lane change never lands. Once its checks ran (`lane::CHECKED`) its work is done,
    // and its view goes after the lane's shorter window; one of a lane the config no longer
    // declares keeps the retention window.
    let lane_window = record.lane.as_deref().map(|lane| {
        repo.config.lane(lane).map_or_else(
            || repo.config.retention_window(),
            |lane| repo.config.lane_window(lane),
        )
    });
    let never_lands = lane_window.is_some()
        && record
            .operations
            .last()
            .is_some_and(|op| op.outcome.as_deref() == Some(crate::lane::CHECKED));
    let ended = never_lands
        || matches!(
            record.state,
            ChangeState::Landed | ChangeState::Abandoned | ChangeState::NoEffect
        );
    if !ended {
        return None;
    }
    let (mut placed, ended_at) = match (chain.drafts_from(&head), shard) {
        (Ok(drafts), _) => (drafts, ended_with(&repo.git, &record, &head)?),
        (Err(_), Some(index)) => moved_end(repo, id, &record, &index)?,
        (Err(_), None) => return None,
    };
    let revision = crate::status::last_revision(&record, placed.first()?);
    // The change ended with its chain's last state commit, or with what its retention cut
    // links ([`ended_with`]); a time that cannot be read is never past the window.
    let at_unix: u64 = repo
        .git
        .run(&["log", "-1", "--format=%ct", &ended_at])
        .ok()?
        .trim()
        .parse()
        .ok()?;
    placed.extend([record.base, record.base_first]);
    Some(view::Ended {
        revision,
        at_unix,
        placed,
        window: lane_window,
        head,
    })
}

/// G1067 (seen 2026-12-06: after 0.7.82, 8 of the 11 views of ended changes left in
/// one store were of landed changes, each kept until a retention window after its chain's
/// retention cut): the commit whose time is when change `record` ended, its chain's head `head`
/// held in this store. A runner cuts a chain a retention window after its change ended, so the
/// cut's own time is never the end, and a view that holds work was saved and freed two windows
/// after it. The cut links the landed revision or the latest draft first, then the published
/// commit or the abandon request (`publish::retain`): that second link is when the change
/// ended. Any other head ends there, as does a cut that links one commit: the abandon a start
/// makes of an empty change that lost its intent has no request.
fn ended_with(git: &Git, record: &ChangeRecord, head: &str) -> Option<String> {
    if !record.retention_cut {
        return Some(head.to_owned());
    }
    let parents = git.run(&["rev-list", "--parents", "-n", "1", head]).ok()?;
    Some(parents.split_whitespace().nth(2).unwrap_or(head).to_owned())
}

/// G1066: what change `id` left, whose chain moved to the shard history at `index` and whose head
/// this store no longer holds: the commits a view of it may stand at, and the commit whose time
/// is when it ended. A retention cut clears a record's operations before its chain moves, so the
/// record the shard keeps names neither. A landed change ended at the commit its landed marker
/// names, read from this store's marker or the shard record that stands in for it, and the draft
/// that landed is that commit's `Revision-Id`. An abandoned one has no marker: its view is judged
/// against its base, and it ended no later than the shard commit that wrote its chain there. Never
/// the shard's tip: each later move into the shard makes the tip newer, so a view that holds work
/// would never come due to be saved and freed (G784). `None` when any of it cannot be read: the
/// view stays.
fn moved_end(
    repo: &Repo,
    id: &str,
    record: &ChangeRecord,
    index: &str,
) -> Option<(Vec<String>, String)> {
    if record.state != ChangeState::Landed {
        let chain = format!("{}{id}", crate::names::CHANGES);
        let written = crate::compact::written_at(&repo.git, index, &chain).ok()??;
        return Some((vec![record.base.clone()], written));
    }
    let marker = format!("{}{id}", crate::names::LANDED);
    let published = match repo.git.ref_target(&marker).ok()? {
        Some(commit) => commit,
        None => crate::compact::recorded(&repo.git, &marker).ok()??,
    };
    let draft = repo
        .git
        .run(&[
            "log",
            "-1",
            "--format=%(trailers:key=Revision-Id,valueonly,separator=%x2c)",
            &published,
        ])
        .ok()?;
    let draft = draft.trim();
    crate::compact::is_object_id(draft).then(|| (vec![draft.to_owned()], published))
}

/// Refuses a `--paths` value that holds several paths in one, before anything is written: a value
/// main holds no path by, joined by commas (seen 2026-10-27: `--paths a,b,c` was read as
/// one path named `a,b,c`), or by spaces in one pair of quotes, of which main holds two or more
/// (G1293, seen 2026-12-23: `--paths "a b c"` made a view that held none of the three).
///
/// # Errors
///
/// The refusal, naming the value.
fn several_in_one(repo: &Repo, paths: &[String], base: &str) -> Result<(), String> {
    let held = |names: &[&str]| {
        let mut args = vec!["ls-tree", "--name-only", base, "--"];
        args.extend(names.iter().map(|name| name.trim_end_matches('/')));
        repo.git.run(&args).ok().map(|out| out.lines().count())
    };
    for path in paths {
        if path.contains(',') && held(&[path]) == Some(0) {
            return Err(format!(
                "--paths {path}: paths are separated by spaces, not commas; main holds no path by \
                 that name"
            ));
        }
        let words: Vec<&str> = path.split_whitespace().collect();
        if words.len() > 1
            && held(&[path]) == Some(0)
            && held(&words).is_some_and(|count| count > 1)
        {
            return Err(format!(
                "--paths \"{path}\" is one path with spaces in it, and main holds no path by that \
                 name: give each path by itself, --paths {}",
                words.join(" ")
            ));
        }
    }
    Ok(())
}

/// The refusal of a start whose `--lane` the config at trunk does not declare, whose `--fixes`
/// names no change on trunk at `base`, or whose `--after` names no change; nothing is created
/// then.
fn named_or_refused(
    repo: &Repo,
    request: &StartRequest,
    base: &str,
) -> Result<Option<BayResult>, String> {
    // Fleet findings (2026-10-27): `bay start <change> --after <id>` opened a new, empty change
    // whose intent was that change's id, while its author meant to refresh it. A change named
    // with what only a new change takes is refused, never a second change by it.
    if let Some(id) = request.intent.as_deref().filter(|id| is_change_id(id))
        && !request.new
        && (request.lane.is_some() || request.reverts.is_some() || !request.after.is_empty())
        && (Chain::new(&repo.git).head(id).ok().flatten().is_some()
            || repo.fetch_refs(&[change_ref(id)]).is_ok())
    {
        return Err(format!(
            "{id} is a change: `bay start {id}` alone refreshes it in place and keeps its place; \
             --after, --lane and --reverts open a new change, so give that one its own intent, \
             or pass --new"
        ));
    }
    several_in_one(repo, &request.paths, base)?;
    // NEW-4: a lane is one the config at trunk declares, or nothing is created.
    if let Some(lane) = &request.lane
        && repo.config.lane(lane).is_none()
    {
        let declared: Vec<&str> = repo
            .config
            .lanes
            .iter()
            .map(|lane| lane.name.as_str())
            .collect();
        return Err(format!(
            "--lane {lane}: the {} on main declares no such [[lane]] (it declares {declared:?})",
            crate::config::CONFIG_PATH
        ));
    }
    if let Some(fixed) = &request.fixes
        && let Some(refused) = fix_refused(repo, fixed, base)?
    {
        return Ok(Some(refused));
    }
    // G273: a dependency is a change the remote holds; it need not have landed.
    for dependency in &request.after {
        if !is_change_id(dependency) {
            return Err(format!("--after {dependency} is not a change id"));
        }
        let landed = format!("{}{dependency}", crate::names::LANDED);
        if !remote_has(repo, &change_ref(dependency))? && !remote_has(repo, &landed)? {
            return Err(format!(
                "--after {dependency}: the remote holds no such change"
            ));
        }
    }
    Ok(None)
}

/// G161: a fix names a change on trunk, or a post check of the policy at `base` (its red's one
/// name that never moves, `crate::red::Red::answered_by`), or nothing is written: the refusal.
fn fix_refused(repo: &Repo, fixed: &str, base: &str) -> Result<Option<BayResult>, String> {
    if !is_change_id(fixed) {
        let post = match crate::policy::load_at(&repo.git, base) {
            Ok(Some(policy)) => policy.post,
            _ => Vec::new(),
        };
        if !post.iter().any(|check| check.id == fixed) {
            let named: Vec<&str> = post.iter().map(|check| check.id.as_str()).collect();
            return Err(format!(
                "--fixes {fixed} is not a change id, and main's policy has no post check by that \
                 name (its post checks: {named:?})"
            ));
        }
    } else if crate::undo::landed_commit(repo, fixed, base)?.is_none() {
        return Ok(Some(
            BayResult::blocked(Reason::ChangeNotLanded)
                .with_change(fixed.to_owned())
                .with_detail(json!({"trunk": base, "fixes": fixed,
                "why": "a fix names a change that merged"})),
        ));
    }
    Ok(None)
}

/// G273: `request`'s `--after` names `change` itself, or a change that lands only after
/// `change` (directly or through others), so neither could ever land: the refusal, with nothing
/// written. The walk reads each named change's record from the remote, at most
/// [`AFTER_WALK_MAX`] of them.
fn after_itself(repo: &Repo, request: &StartRequest, change: &str) -> Option<String> {
    if request.after.iter().any(|dependency| dependency == change) {
        return Some(format!(
            "--after {change} names the change itself: a change cannot merge after itself"
        ));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut next: Vec<String> = request.after.clone();
    while let Some(dependency) = next.pop() {
        if seen.contains(&dependency) || seen.len() >= AFTER_WALK_MAX {
            continue;
        }
        seen.push(dependency.clone());
        // Read at the remote's head, never moving a local copy of the chain back (G199).
        let Ok(crate::repo::RemoteRecord { record, .. }) = repo.remote_record(&dependency) else {
            continue;
        };
        if record.after.iter().any(|named| named == change) {
            return Some(format!(
                "--after {dependency}: change {dependency} merges only after {change}, so \
                 neither could merge"
            ));
        }
        next.extend(record.after);
    }
    None
}

/// The refusal of a `--new` start while the intent's newest change is live.
fn still_live(intent: &str, generation: u64, change: &str) -> BayResult {
    BayResult::blocked(Reason::ChangeSuperseded)
        .with_change(change.to_owned())
        .with_detail(json!({"intent": intent, "generation": generation,
            "why": format!("change {change} of generation {generation} is live: the next \
                generation needs it merged or given up"),
            "recovery": format!("bay abandon from its view gives it up; bay start {intent} \
                without --new adopts it")}))
}

/// The most dependency records [`after_itself`] reads.
const AFTER_WALK_MAX: usize = 64;

fn open(repo: &Repo, request: &StartRequest) -> Result<BayResult, String> {
    let intent = request
        .intent
        .clone()
        .ok_or("bay start needs an intent, or a change id")?;
    let base = repo.fetch_trunk().map_err(|error| error.message())?;
    let me = current_actor(&repo.common_dir)?;
    if let Some(refused) = actor_unnamed(repo, &me, &base)? {
        return Ok(refused);
    }
    if let Some(refused) = named_or_refused(repo, request, &base)? {
        return Ok(refused);
    }
    // G264: the most live changes one actor may hold, as the policy at the base sets it.
    let limit = crate::policy::max_live_changes_at(&repo.git, &base)?;
    // G268: the outside branch is resolved, judged against the declared paths and merged onto
    // the base before any claim is written, so a refusal creates nothing. G279: so are the
    // checkout's edits a save takes in.
    let taken_in = match takes_in(repo, request, &base)? {
        Ok(taken_in) => taken_in,
        Err(refusal) => return Ok(refusal),
    };
    // G268: an outside branch with no `--paths` declares the paths it changes, never the whole
    // tree, so its claim holds only what it touches.
    let derived;
    let request = match &taken_in {
        Some(taken) if request.paths.is_empty() && request.from.is_some() => {
            derived = StartRequest {
                paths: taken.changed.clone(),
                ..request.clone()
            };
            &derived
        }
        _ => request,
    };
    // S9 part B: a declared path the actor may not change is refused before anything is
    // written. It saves the work; the runner and the host hook are the guard.
    if let Some(refused) = not_writable(repo, &me, &request.paths, &base)? {
        return Ok(refused);
    }
    let hash = claim_hash(&intent, request);
    // One intent, one change, by claim. A lost race re-reads the claims.
    let mut locked = false;
    for _ in 0..5 {
        let claims = remote_claims(repo, &hash)?;
        let (generation, supersedes) = match claims.last_key_value() {
            None => (1, None),
            // G1110: a compacted claim whose change this store cannot name closed its generation.
            Some((generation, None)) => (generation + 1, None),
            Some((generation, Some(change))) => {
                let merged = claim_merged(repo, &hash, *generation, change)?;
                // The record is read only when the claims do not say the change merged.
                let fetched = if merged {
                    None
                } else {
                    Some(fetched_record(repo, change)?)
                };
                let record = fetched.as_ref().map(Fetched::record);
                let state = record.map_or(ChangeState::Landed, |record| record.state);
                // G890 (seen 2026-11-24: 12 landed changes had their landed marker
                // and no merged claim, so a start of each intent answered CHANGE_ALREADY_MERGED
                // and its `--new` answered CHANGE_SUPERSEDED): a change whose record reads
                // landed and whose landed marker the remote holds merged, with or without its
                // merged claim. The remote's hook closes the generation on the marker too.
                // G902 (seen 2026-11-25: a host answered a batch's push with a fault
                // and kept trunk and the records but not every member's markers; 20 landings in
                // three days had no landed marker, and a start of one's intent adopted the merged
                // change while its `--new` answered CHANGE_SUPERSEDED): with no marker, its one
                // publication on trunk says the same ([`crate::undo::unmarked`]), as the host's
                // hook reads it (G1174).
                let landed = merged
                    || (state == ChangeState::Landed
                        && (remote_has(repo, &format!("{}{change}", crate::names::LANDED))?
                            || published_on(repo, record, change, &base)?));
                match (landed, request.new) {
                    // G293: a landed change closes its generation, so any start claims the
                    // next one, `--new` or not; the new change supersedes the landed one.
                    (true, _) => (generation + 1, Some(change.clone())),
                    // G272: a change that ended without landing closes its generation too.
                    (false, _) if opens_next(request, state) => {
                        (generation + 1, Some(change.clone()))
                    }
                    // G921: a change whose chain moved into its shard index ended for good, and
                    // no start takes it up again: any start claims the next generation.
                    (false, _) if matches!(fetched, Some(Fetched::Compacted(_))) => {
                        (generation + 1, Some(change.clone()))
                    }
                    (false, true) => {
                        return Ok(still_live(&intent, *generation, change));
                    }
                    (false, false) => {
                        if let Some(refused) =
                            own_abandoned(repo, request, &me, &intent, change, record)?
                        {
                            return Ok(refused);
                        }
                        let it = adopt_or_refuse(repo, request, &me, change, &base, limit, 1)?;
                        return newer_tip(repo, request, change, taken_in, it);
                    }
                }
            }
        };
        // G264: a new change is one more the actor holds; at the limit nothing is created.
        if let Some(refusal) = wip_limit(repo, &base, limit, &me)? {
            return Ok(refusal);
        }
        let claim = IntentClaim {
            hash: hash.clone(),
            generation,
        };
        let opened = create(
            repo,
            request,
            &intent,
            &me,
            &base,
            claim,
            supersedes,
            taken_in.as_ref(),
            &mut locked,
        )?;
        if let Some(result) = opened {
            return Ok(result);
        }
    }
    Err(unopened(&intent, locked))
}

/// Why no try of a start opened a change for `intent`. G1312: with `locked`, no other start took
/// the claim; the remote took no ref write at all.
fn unopened(intent: &str, locked: bool) -> String {
    if locked {
        return format!(
            "the claim on {intent} was not written: the last try found the remote's refs locked. \
             A writer that was killed leaves such a lock: bay doctor, run in the remote's \
             repository, names it"
        );
    }
    format!("the claim on {intent} kept moving; try again")
}

/// G152: a policy at `base` that requires a named actor refuses a name from a default, before
/// any claim or adoption is written.
fn actor_unnamed(repo: &Repo, me: &Actor, base: &str) -> Result<Option<BayResult>, String> {
    let source = actor_source();
    if !source.is_default() || !crate::policy::requires_actor_at(&repo.git, base)? {
        return Ok(None);
    }
    Ok(Some(BayResult::blocked(Reason::ActorUnnamed).with_detail(
        json!({
            "actor": me.name,
            "actor_source": source,
            "policy": crate::policy::POLICY_PATH,
            "base": base,
            "recovery": "set BAY_ACTOR to this session's own actor name and start again",
        }),
    )))
}

/// `wip_limit` for adopting a change `owner` holds: adopting one's own change adds none.
fn adopt_limit(
    repo: &Repo,
    base: &str,
    limit: Option<u64>,
    me: &Actor,
    owner: &str,
) -> Result<Option<BayResult>, String> {
    if owner == me.name {
        return Ok(None);
    }
    wip_limit(repo, base, limit, me)
}

/// S9 part B: `PATH_NOT_WRITABLE` when a path the start declares is one an `[[access]]` rule of
/// the policy at `base` covers ([`crate::policy::Policy::unwritable_declared`]) and `me` is none
/// of that rule's writers. No policy, an invalid one or no rule refuses nothing here: the merge
/// judges the policy.
fn not_writable(
    repo: &Repo,
    me: &Actor,
    paths: &[String],
    base: &str,
) -> Result<Option<BayResult>, String> {
    let policy = match crate::policy::load_at(&repo.git, base) {
        Ok(Some(policy)) => policy,
        Ok(None) | Err(crate::policy::LoadError::Invalid(_)) => return Ok(None),
        Err(crate::policy::LoadError::Git(error)) => return Err(error),
    };
    if policy.access.is_empty() || paths.is_empty() {
        return Ok(None);
    }
    let declared = declared_at(repo, base, paths)?;
    Ok(policy
        .unwritable_declared(&me.name, &declared)
        .map(|found| {
            BayResult::blocked(Reason::PathNotWritable).with_detail(found.detail(&me.name))
        }))
}

/// The declared `paths` as [`crate::policy::DeclaredPath`]s, each a file when `base` holds a
/// file there, read by one `git ls-tree`. A path ending in `/` is a directory.
fn declared_at(
    repo: &Repo,
    base: &str,
    paths: &[String],
) -> Result<Vec<crate::policy::DeclaredPath>, String> {
    let named: Vec<&str> = paths
        .iter()
        .map(String::as_str)
        .filter(|path| !path.ends_with('/'))
        .collect();
    let mut files = std::collections::HashSet::new();
    if !named.is_empty() {
        let mut args = vec!["ls-tree", "-z", "--full-tree", base, "--"];
        args.extend(&named);
        let listed = repo.git.run(&args).map_err(|error| error.message())?;
        for entry in listed.split('\0') {
            if let Some((meta, path)) = entry.split_once('\t')
                && meta.split(' ').nth(1) == Some("blob")
            {
                files.insert(path.to_owned());
            }
        }
    }
    Ok(paths
        .iter()
        .map(|path| crate::policy::DeclaredPath {
            path: path.clone(),
            is_file: files.contains(path.as_str()),
        })
        .collect())
}

/// G264 (N-11): under a policy at the base with `[agent] max_live_changes = N`, the refusal
/// `WIP_LIMIT` when `me` already holds N live changes (not landed, abandoned or superseded; a
/// lane change counts), by the chains this repository holds. Its detail names each one, its
/// change id and intent. No limit refuses nothing.
fn wip_limit(
    repo: &Repo,
    base: &str,
    limit: Option<u64>,
    me: &Actor,
) -> Result<Option<BayResult>, String> {
    let Some(limit) = limit else {
        return Ok(None);
    };
    // G1390: one actor holds the branches of every session, and none of them can clear its list.
    if crate::branches::takes_branches(&me.name) {
        return Ok(None);
    }
    let live = crate::overlap::held_by(repo, &me.name)?;
    if u64::try_from(live.len()).unwrap_or(u64::MAX) < limit {
        return Ok(None);
    }
    Ok(Some(BayResult::blocked(Reason::WipLimit).with_detail(json!({
        "actor": me.name,
        "max_live_changes": limit,
        "live_changes": live,
        "policy": crate::policy::POLICY_PATH,
        "base": base,
        "recovery": "merge one of the live changes, or give one up with bay abandon, then start again",
    }))))
}

/// Whether the remote holds a claim on the intent, so a further start claims its next
/// generation (`bay undo`).
///
/// # Errors
///
/// A git fault.
pub fn claimed(repo: &Repo, intent: &str, revision: &str) -> Result<bool, String> {
    Ok(!remote_claims(repo, &intent_hash(intent, revision))?.is_empty())
}

/// `word` as one shell argument: as it is when it holds nothing a shell reads, else quoted.
fn argument(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:@#+=,".contains(&b));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// A `--part` word (G1229): one to 32 lower-case letters, digits or `-`.
///
/// # Errors
///
/// A word outside that form, saying the form.
pub fn part_word(word: &str) -> Result<String, String> {
    let fits = (1..=32).contains(&word.len())
        && word
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if fits {
        Ok(word.to_owned())
    } else {
        Err("a part is one to 32 lower-case letters, digits or '-'".to_owned())
    }
}

/// The hash of the claim a start of `intent` takes: of the intent and its part (G1229).
fn claim_hash(intent: &str, request: &StartRequest) -> String {
    intent_hash(
        &crate::change::claim_key(intent, request.part.as_deref()),
        &request.intent_revision,
    )
}

/// The claims on an intent the remote holds: generation → change id.
/// G733: what a new change's start reads from the remote after trunk, in one round trip: the
/// claims on its intent, the shard index and, when this store holds one, the registry. A start
/// that resumes, or names no intent, reads them as before.
fn prefetch(repo: &Repo, request: &StartRequest) {
    let Some(intent) = request
        .intent
        .as_deref()
        .filter(|_| request.resume.is_none())
    else {
        return;
    };
    let mut refspecs = vec![
        claims_refspec(&claim_hash(intent, request)),
        crate::compact::refspec(),
    ];
    if repo
        .git
        .ref_target(crate::registry::REGISTRY_REF)
        .ok()
        .flatten()
        .is_some()
    {
        refspecs.push(Repo::registry_refspec());
    }
    repo.prefetch(&refspecs);
}

/// G775 (a measurement, 2026-11-17: 469 starts on a busy box spent 18.1 s of their 23.4 s median
/// on the network, in four fetches, an `ls-remote` and a push, each a round trip of 1.4 to 2.5 s
/// whatever it carried): what a new change's start reads from the remote, as patterns a remote
/// without those refs answers with nothing, so the opening fetch of trunk brings them in the same
/// round trip: the intent's claims and merged claims, the shard index and the registry.
fn start_reads(request: &StartRequest) -> Vec<String> {
    let Some(intent) = request
        .intent
        .as_deref()
        .filter(|_| request.resume.is_none())
    else {
        return Vec::new();
    };
    let hash = claim_hash(intent, request);
    vec![
        claims_refspec(&hash),
        merged_claims_refspec(&hash),
        crate::compact::refspec(),
        Repo::registry_pattern(),
    ]
}

/// The refspec of every merged claim on the intent of `hash`.
fn merged_claims_refspec(hash: &str) -> String {
    let prefix = format!("{}{hash}/", crate::names::LANDED_INTENT);
    format!("+{prefix}*:{prefix}*")
}

/// Whether generation `generation` of the intent hashed `hash`, which `change` claimed, merged.
/// G775: when this start's opening fetch brought the intent's merged claims and the shard index
/// and no read has taken them, the answer is local: a change's merge pushes its marker and its
/// merged claim in one atomic push, and a claim is create-only, so the merged claim of the
/// generation `change` claimed is there when `change` merged by its landing. A change marked
/// landed apart from its landing has no merged claim; `open` reads that from its record (G890).
/// Else the remote is asked.
fn claim_merged(repo: &Repo, hash: &str, generation: u64, change: &str) -> Result<bool, String> {
    if repo.take_prefetched(&merged_claims_refspec(hash)) {
        let merged = claim_of(hash, generation).landed_ref();
        if repo
            .git
            .ref_target(&merged)
            .map_err(|error| error.message())?
            .is_some()
        {
            return Ok(true);
        }
        let marker = format!("{}{change}", crate::names::LANDED);
        return Ok(crate::compact::recorded(&repo.git, &merged)?.is_some()
            || crate::compact::recorded(&repo.git, &marker)?.is_some());
    }
    remote_has(repo, &format!("{}{change}", crate::names::LANDED))
}

/// The refspec of every claim on the intent of `hash`.
fn claims_refspec(hash: &str) -> String {
    let prefix = format!("{}{hash}/", crate::names::INTENT);
    format!("+{prefix}*:{prefix}*")
}

/// The claims on the intent of `hash`, by generation: each with the change that holds it, or
/// `None` for a compacted claim whose change this store cannot name, a closed generation
/// ([`compacted_claims`]).
fn remote_claims(
    repo: &Repo,
    hash: &str,
) -> Result<std::collections::BTreeMap<u64, Option<String>>, String> {
    let prefix = format!("{}{hash}/", crate::names::INTENT);
    let refspec = claims_refspec(hash);
    if !repo.take_prefetched(&refspec) {
        let _ = repo
            .git
            .run(&["fetch", "-q", "--no-tags", repo.remote(), &refspec]);
    }
    let refs = repo
        .git
        .run(&["for-each-ref", "--format=%(objectname) %(refname)", &prefix])
        .map_err(|error| error.message())?;
    let chain = Chain::new(&repo.git);
    let mut claims = std::collections::BTreeMap::new();
    for line in refs.lines() {
        let Some((commit, name)) = line.split_once(' ') else {
            continue;
        };
        let Some(generation) = name
            .strip_prefix(&prefix)
            .and_then(|number| number.parse().ok())
        else {
            continue;
        };
        let record = chain.record_at(commit).map_err(|error| error.message())?;
        claims.insert(generation, Some(record.id));
    }
    compacted_claims(repo, hash, &mut claims)?;
    Ok(claims)
}

/// Whether `state` ends a change without a landing (G272): abandoned, superseded or no effect.
/// Such a change closes its generation, so `start --new` may claim the next one; a plain start
/// adopts it, unless it ended with nothing to add ([`opens_next`]) or its own actor abandoned it
/// ([`own_abandoned`]).
fn ended_unlanded(state: ChangeState) -> bool {
    matches!(
        state,
        ChangeState::Abandoned | ChangeState::Superseded | ChangeState::NoEffect
    )
}

/// G1177 (seen 2026-12-14: after `bay abandon`, its own actor's `bay start` of the
/// same intent answered ok with the abandoned change in its old view; the reopen's checkpoint took
/// the view's abandoned edits into the change, and its merge landed them, with no word in either
/// result): a plain start by intent never takes up its own actor's abandoned change. It is refused
/// `CHANGE_ABANDONED`, naming the change, its view, the paths its draft changes (`drafted`) and
/// the view's edits no checkpoint records (`unsaved`); nothing is written, so the change and its
/// view stay as they were. `bay start <change>` takes it up with that work (G745), and
/// `bay start <intent> --new` opens a fresh change (G272). Another actor's start still adopts a
/// change given up (G40), and its result says `adopted`. A save is left to [`adopt_or_refuse`].
fn own_abandoned(
    repo: &Repo,
    request: &StartRequest,
    me: &Actor,
    intent: &str,
    change: &str,
    record: Option<&ChangeRecord>,
) -> Result<Option<BayResult>, String> {
    let Some(record) = record else {
        return Ok(None);
    };
    // The actor's name, not its session: each process of one actor opens a session of its own.
    if record.state != ChangeState::Abandoned
        || record.actor.name != me.name
        || request.saved.is_some()
    {
        return Ok(None);
    }
    let draft = newest_draft(&Chain::new(&repo.git), change)?;
    let drafted = crate::check::changed_paths(&repo.git, &record.base, &draft)?;
    let path = repo.view_path(change);
    let held = view::exists(&path);
    let unsaved = if held {
        view::unsaved_paths(&path, &draft).map_err(|error| error.message())?
    } else {
        Vec::new()
    };
    Ok(Some(
        BayResult::blocked(Reason::ChangeAbandoned)
            .with_change(change)
            .with_detail(json!({
                "intent": intent,
                "state": record.state,
                "view": held.then(|| path.display().to_string()),
                "drafted": drafted,
                "unsaved": unsaved,
                "why": format!("you abandoned change {change}: a plain start never reopens it"),
                "recovery": format!("bay start {change} takes it up with its work; bay start \
                    {intent} --new opens a fresh change"),
            })),
    ))
}

/// Whether a start claims the generation after the newest change of its intent, which did not
/// land and whose record reads `state`: `--new` after any end without a landing (G272); and (G688)
/// a branch taken in again, or any start once the change ended with nothing to add, which can never
/// merge. Neither takes up the ended change's old draft.
fn opens_next(request: &StartRequest, state: ChangeState) -> bool {
    ended_unlanded(state)
        && (request.new || request.from.is_some() || state == ChangeState::NoEffect)
}

/// A change's record as the remote holds it ([`fetched_record`]).
enum Fetched {
    /// Its chain's, at the remote's head.
    Chain(ChangeRecord),
    /// G921: the record its shard index keeps, once the change ended and retention cut its chain
    /// and moved it there.
    Compacted(ChangeRecord),
}

impl Fetched {
    const fn record(&self) -> &ChangeRecord {
        match self {
            Self::Chain(record) | Self::Compacted(record) => record,
        }
    }
}

/// The current record of `change`'s chain as the remote holds it ([`Repo::remote_record`]):
/// this store's chain moves only forward, and keeps local work the remote lacks (G289). Once
/// the chain moved into its shard index, the record kept there (G921).
fn fetched_record(repo: &Repo, change: &str) -> Result<Fetched, String> {
    match repo.remote_record(change) {
        Ok(remote) => Ok(Fetched::Chain(remote.record)),
        Err(error) => match crate::compact::remote_kept(repo, change)? {
            Some(record) => Ok(Fetched::Compacted(record)),
            None => Err(error),
        },
    }
}

/// G902: whether `record`, read landed, has its one publication on `base`, whatever markers
/// the remote holds for it.
fn published_on(
    repo: &Repo,
    record: Option<&ChangeRecord>,
    change: &str,
    base: &str,
) -> Result<bool, String> {
    match record {
        Some(record) => Ok(crate::undo::unmarked(repo, record, change, base)?.is_some()),
        None => Ok(false),
    }
}

/// G272: the newer generation of `record`'s intent that the remote claims, when `record` ended
/// without landing: generation and change id. Re-opening such a change would put two live
/// changes on one intent, so adoption and resume refuse it.
fn newer_generation(
    repo: &Repo,
    record: &ChangeRecord,
) -> Result<Option<(u64, Option<String>)>, String> {
    let Some(claim) = &record.claim else {
        return Ok(None);
    };
    if !ended_unlanded(record.state) {
        return Ok(None);
    }
    let claims = remote_claims(repo, &claim.hash)?;
    Ok(claims
        .range(claim.generation + 1..)
        .next_back()
        .map(|(generation, change)| (*generation, change.clone())))
}

/// `CHANGE_SUPERSEDED` for change `id`, which ended without landing behind the newer
/// generation `newer` of its intent (G272), whose change is `None` when its claim was
/// compacted and this store cannot name it (G1110).
fn superseded_by_newer(
    id: &str,
    record: &ChangeRecord,
    newer: &(u64, Option<String>),
) -> BayResult {
    let (generation, change) = newer;
    let (holder, next) = match change {
        Some(change) => (format!("change {change}"), change.as_str()),
        None => (
            "a change that ended".to_owned(),
            record.intent.reference.as_str(),
        ),
    };
    BayResult::blocked(Reason::ChangeSuperseded)
        .with_change(id)
        .with_detail(json!({
            "intent": record.intent.reference,
            "state": record.state,
            "superseded_by": change,
            "generation": generation,
            "why": format!("change {id} ended without merging and generation {generation} of \
                its intent is {holder}"),
            "recovery": format!("bay start {next} continues the intent"),
        }))
}

/// (Seen 2026-11-14, bay 0.6.70: h3u6cttl's start ended after its
/// chain was written and before its claim was pushed; a second start of the same intent claimed
/// that generation and landed; the next day `bay start h3u6cttl` pushed the first chain as it
/// was, and its publish was refused `CHANGE_ALREADY_MERGED` while its work was not on main).
/// A change has not won its generation when the remote's claim of it names another change, or
/// none, or when another change merged it. Picked up, such a change claims its intent's next
/// free generation: one atomic push of its chain and the new claim, which is create-only as a
/// start's is (G198). G840: the claim commit reaches this store's chain only once the remote
/// holds it with its claim, and when the remote's chain moved on meanwhile (another push of the
/// chain), the start reads it again and claims on it. While the intent's newest generation is
/// another live change, it claims nothing, as an intent has one live change, and names that
/// change; its merge is then refused `CHANGE_SUPERSEDED` once that change merges, and a start
/// after that claims. Main is fetched first: a merge is read by its commit.
/// `None` when the change won its generation, or has no claim; else what it claimed, or the
/// live change it waits on.
fn claim_unwon(
    repo: &Repo,
    chain: &Chain,
    head: &mut String,
    record: &mut ChangeRecord,
) -> Result<Option<Value>, String> {
    let id = record.id.clone();
    // The generation the change had not won, and who holds it, as first read: a chain read again
    // from the remote (G840) may carry a claim this start made and could not finish.
    let mut first: Option<(u64, Option<String>)> = None;
    for _ in 0..ADOPT_ATTEMPTS {
        let Some(claim) = record.claim.clone() else {
            return Ok(None);
        };
        let claims = remote_claims(repo, &claim.hash)?;
        let held_by = claims.get(&claim.generation).cloned().flatten();
        let merged_by = match crate::compact::remote_marker(repo, &claim.landed_ref())? {
            Some(landed) => Some(merged_change(repo, &landed, &claim.landed_ref())?),
            None => None,
        };
        // Its own merge is a landed change's, which a start never reopens (G417).
        if merged_by.as_deref() == Some(id.as_str())
            || (merged_by.is_none() && held_by.as_deref() == Some(id.as_str()))
        {
            return Ok(None);
        }
        let (unwon, unwon_by) = first
            .get_or_insert_with(|| {
                (
                    claim.generation,
                    merged_by.clone().or_else(|| held_by.clone()),
                )
            })
            .clone();
        if let Some((newest, Some(change))) = claims.last_key_value()
            && *change != id
            && !remote_has(repo, &claim_of(&claim.hash, *newest).landed_ref())?
            && fetched_record(repo, change)?.record().state.is_live()
        {
            return Ok(Some(json!({
                "generation": null,
                "unwon": unwon,
                "held_by": unwon_by,
                "waits_on": change,
                "why": format!("change {id} never won generation {unwon} of its intent, and \
                    generation {newest} is live change {change}: it claims one once {change} \
                    merges or ends"),
            })));
        }
        let generation = claims
            .keys()
            .next_back()
            .map_or(claim.generation, |newest| {
                (newest + 1).max(claim.generation)
            });
        let before = head.clone();
        let mut claimed = before.clone();
        if generation != claim.generation {
            record.claim = Some(claim_of(&claim.hash, generation));
            let draft = newest_draft(chain, &id)?;
            // G840 (seen 2026-11-21: a start's claim commit reached the remote
            // without its claim, pushed by the view's checkpoint as the start pushed both, and
            // the start then failed): the claim commit is made beside the chain, and this store's
            // chain takes it only once the remote holds it with its claim.
            claimed = chain
                .commit_on(
                    &before,
                    record,
                    &draft,
                    None,
                    &format!("claim generation {generation}"),
                )
                .map_err(|error| error.message())?;
        }
        let intent_ref = claim_of(&claim.hash, generation).intent_ref();
        match push_claim(repo, &id, &before, &claimed, &intent_ref)? {
            Ok(()) => {
                *head = claimed;
                return Ok(Some(json!({
                    "generation": generation,
                    "unwon": unwon,
                    "held_by": unwon_by,
                })));
            }
            Err(error) => {
                record.claim = Some(claim);
                // G840: the remote's chain moved on from the one this start read (a checkpoint
                // pushed a newer one): the start reads it again and claims on it.
                let _ = repo.remote_chain(&id);
                let (read_head, read) = chain.read(&id).map_err(|error| error.message())?;
                if read_head != before {
                    *head = read_head;
                    *record = read;
                    continue;
                }
                // Another start claimed that generation first: the claims are read again.
                if !remote_has(repo, &intent_ref)? && !error.message().contains("cannot lock ref") {
                    return Err(format!(
                        "the claim of generation {generation} could not be pushed: {}",
                        error.message()
                    ));
                }
                std::thread::sleep(CLAIM_LOCK_WAIT);
            }
        }
    }
    Err(format!(
        "change {id} could not claim a generation of its intent: newer starts claimed each one first"
    ))
}

/// G843 (seen 2026-11-21: a start's create push was refused, yet the remote held its
/// chain and not its claim; the start then made a second change, and the first stayed open and
/// empty): the remote holds this start's chain at `head`. The start claims for that chain as a
/// resumed change does: the generation it read while that one is free, else the
/// next free one. `Some` names the claim the chain holds then. While another live change holds
/// the intent's newest generation, the chain is ended as abandoned and `None` lets the start
/// read the claims again: the intent keeps one live change, and no empty change stays open.
fn claim_taken_chain(
    repo: &Repo,
    chain: &Chain,
    head: &mut String,
    record: &mut ChangeRecord,
) -> Result<Option<String>, String> {
    let id = record.id.clone();
    let claimed = claim_unwon(repo, chain, head, record)?;
    let waits_on = claimed
        .as_ref()
        .and_then(|claimed| claimed["waits_on"].as_str().map(str::to_owned));
    let Some(holder) = waits_on else {
        let claim = record
            .claim
            .as_ref()
            .ok_or_else(|| format!("change {id} of a start holds no claim"))?;
        return Ok(Some(claim.intent_ref()));
    };
    record.state = ChangeState::Abandoned;
    let draft = newest_draft(chain, &id)?;
    let ended = chain
        .commit_on(
            head,
            record,
            &draft,
            None,
            &format!("abandon {id}: change {holder} holds its intent"),
        )
        .map_err(|error| error.message())?;
    let name = change_ref(&id);
    repo.git
        .run(&[
            "push",
            "-q",
            &format!("--force-with-lease={name}:{head}"),
            repo.remote(),
            &format!("{ended}:{name}"),
        ])
        .map_err(|error| {
            format!(
                "change {id} is on the remote without its claim and change {holder} holds its \
                 intent, and it could not be ended: {}; bay abandon {id} ends it",
                error.message()
            )
        })?;
    let _ = repo.git.run(&["update-ref", &name, &ended, head]);
    Ok(None)
}

/// G840: pushes `claimed` as change `id`'s chain with its claim `intent_ref`, in one atomic
/// push whose claim is create-only (G198); only then does this store's chain, read at `before`,
/// take it. A chain here that moved meanwhile is settled on the remote's (`Repo::settle_chain`),
/// which sets aside what it held. The inner error is the refused push.
fn push_claim(
    repo: &Repo,
    id: &str,
    before: &str,
    claimed: &str,
    intent_ref: &str,
) -> Result<Result<(), GitError>, String> {
    let name = change_ref(id);
    if let Err(refused) = repo.git.run(&[
        "push",
        "-q",
        "--atomic",
        &format!("--force-with-lease={intent_ref}:"),
        repo.remote(),
        &format!("{claimed}:{name}"),
        &format!("{claimed}:{intent_ref}"),
    ]) {
        return Ok(Err(refused));
    }
    // The claim is the remote's now; its local copy is created, never moved (G198).
    let _ = repo.git.run(&["update-ref", intent_ref, claimed, ""]);
    if claimed != before
        && repo
            .git
            .run(&["update-ref", &name, claimed, before])
            .is_err()
    {
        repo.settle_chain(id, claimed)
            .map_err(|error| error.message())?;
    }
    Ok(Ok(()))
}

/// Generation `generation` of the intent hashed `hash`.
fn claim_of(hash: &str, generation: u64) -> IntentClaim {
    IntentClaim {
        hash: hash.to_owned(),
        generation,
    }
}

/// Whether the remote holds the marker `name`: as a ref, or compacted into its shard index,
/// where the record stands in for the ref.
fn remote_has(repo: &Repo, name: &str) -> Result<bool, String> {
    Ok(crate::compact::remote_marker(repo, name)?.is_some())
}

/// The claims on `hash` the shard indexes record, beyond `claims`: generations run
/// from 1 without a gap, so each missing one is looked up until one is recorded nowhere. A
/// claim was compacted with its landed claim, whose publication names the change, or (G1110)
/// alone, once its change was abandoned and cut; one with no landed claim is read here
/// ([`unrecorded_merge`]).
fn compacted_claims(
    repo: &Repo,
    hash: &str,
    claims: &mut std::collections::BTreeMap<u64, Option<String>>,
) -> Result<(), String> {
    crate::compact::fetch(repo)?;
    for generation in 1.. {
        if claims.contains_key(&generation) {
            continue;
        }
        let claim = IntentClaim {
            hash: hash.to_owned(),
            generation,
        };
        if crate::compact::recorded(&repo.git, &claim.intent_ref())?.is_none() {
            return Ok(());
        }
        // The shards are fetched: a compacted landed claim needs no further remote read.
        let landed = match crate::compact::recorded(&repo.git, &claim.landed_ref())? {
            Some(landed) => Some(landed),
            None => crate::compact::remote_marker(repo, &claim.landed_ref())?,
        };
        let change = match landed {
            Some(landed) => Some(merged_change(repo, &landed, &claim.landed_ref())?),
            None => unrecorded_merge(repo, &claim)?,
        };
        claims.insert(generation, change);
    }
    Ok(())
}

/// The change of the compacted claim `claim`, which has no landed claim, as this store holds it:
/// G1068 (seen 2026-12-06: on one remote 34 claims were recorded in their shards
/// while their landed claims were neither on the remote nor in a shard, so each start of their
/// intents was refused), its own copy of the landed claim first: a landed claim is created once
/// and never moved, so the copy is the one the remote held. Else the commit the claim records, a
/// commit of the claiming change's chain, read as a claim on the remote is read
/// ([`remote_claims`]). G1110: `None` when this store holds neither, as a store that never read
/// an abandoned change's chain: a claim is compacted only from a closed generation.
///
/// # Errors
///
/// A git fault.
fn unrecorded_merge(repo: &Repo, claim: &IntentClaim) -> Result<Option<String>, String> {
    let landed_ref = claim.landed_ref();
    if let Some(landed) = repo
        .git
        .ref_target(&landed_ref)
        .map_err(|error| error.message())?
    {
        return merged_change(repo, &landed, &landed_ref).map(Some);
    }
    if let Some(claimed) = crate::compact::recorded(&repo.git, &claim.intent_ref())?
        && repo.git.exists(&format!("{claimed}^{{commit}}"))
    {
        return Chain::new(&repo.git)
            .record_at(&claimed)
            .map(|record| Some(record.id))
            .map_err(|error| error.message());
    }
    Ok(None)
}

/// The change the merge `landed`, which the merged claim `marker` names, carries in its
/// `Change-Id` trailer.
///
/// # Errors
///
/// A git fault, or a merge that names no one change.
pub(crate) fn merged_change(repo: &Repo, landed: &str, marker: &str) -> Result<String, String> {
    let change = repo
        .git
        .run(&[
            "log",
            "-1",
            "--format=%(trailers:key=Change-Id,valueonly,separator=%x2c)",
            landed,
        ])
        .map_err(|error| error.message())?;
    let change = change.trim();
    if !is_change_id(change) {
        return Err(format!(
            "the merge {landed} of {marker} names no one change"
        ));
    }
    Ok(change.to_owned())
}

/// An outside branch a start takes in (`start --from`, G268): what the record keeps of it, and
/// the draft on the base that holds its net change. A checkout's edits a save takes in
/// (G279) keep no `from`.
struct TakenIn {
    from: Option<StartedFrom>,
    draft: String,
    /// The paths the outside branch changes since its merge base with trunk: what a start
    /// with `--from` and no `--paths` declares (G268).
    changed: Vec<String>,
}

/// What a start takes in: the outside branch `--from` names ([`take_in`]), the edits a save
/// carries ([`take_saved`]), or `None` for neither. The inner `Err` is the refusal.
fn takes_in(
    repo: &Repo,
    request: &StartRequest,
    base: &str,
) -> Result<Result<Option<TakenIn>, BayResult>, String> {
    Ok(match (&request.from, &request.saved) {
        (None, None) => Ok(None),
        (Some(reference), _) => take_in(repo, reference, base, &request.paths)?.map(Some),
        (None, Some(saved)) => take_saved(repo, saved, base)?.map(Some),
    })
}

/// Takes in the branch made outside bay that `reference` names (G268): the commit the remote's
/// branch or ref of that name holds, or this repository's only when the remote has none
/// ([`resolve_from`]); every path it changes since its merge base with trunk, which the
/// declared `paths` must cover, or the start is the `PATHS_UNDECLARED` refusal; and the
/// three-way merge of it onto `base` (`merge_onto`, the merge a candidate is built with),
/// committed on `base` as the change's first draft. A conflict is the `MERGE_CONFLICT` refusal;
/// nothing is written but objects no ref names.
fn take_in(
    repo: &Repo,
    reference: &str,
    base: &str,
    paths: &[String],
) -> Result<Result<TakenIn, BayResult>, String> {
    let (commit, source) = match resolve_from(repo, reference)? {
        Resolved::Commit(commit, source) => (commit, source),
        Resolved::Diverged {
            full,
            remote,
            local,
        } => {
            return Ok(Err(BayResult::blocked(Reason::BranchDiverged).with_detail(json!({
                "ref": reference,
                "full": full,
                "remote": remote,
                "local": local,
                "why": format!("--from {reference}: the remote's {full} is {remote}, and this repository's is {local}, with commits the remote's lacks"),
            }))));
        }
    };
    let from = StartedFrom {
        reference: reference.to_owned(),
        commit: commit.clone(),
        source: Some(source.to_owned()),
    };
    let merge_base = repo.git.run(&["merge-base", base, &commit]).map_err(|_| {
        format!("--from {reference}: {commit} shares no history with main ({base})")
    })?;
    // `--no-renames`: which paths changed is read from trees alone, never from blob contents.
    let changed = repo
        .git
        .run(&[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            &merge_base,
            &commit,
        ])
        .map_err(|error| error.message())?;
    let changed: Vec<String> = changed
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect();
    // A change that declares no paths holds the whole tree.
    let uncovered: Vec<&str> = changed
        .iter()
        .map(String::as_str)
        .filter(|path| {
            !paths.is_empty() && !paths.iter().any(|declared| inputs::within(declared, path))
        })
        .collect();
    // N-5: a branch that changes a path the change does not declare is refused, never taken
    // in whole: nothing is created, and a start whose `--paths` cover them can succeed.
    if !uncovered.is_empty() {
        return Ok(Err(BayResult::blocked(Reason::PathsUndeclared)
            .with_detail(json!({
                "uncovered": uncovered,
                "declared": paths,
                "from": from,
                "why": format!("--from {reference} changes paths --paths does not declare"),
                "recovery": "start again with --paths covering them",
            }))));
    }
    match merge_onto(&repo.git, base, &commit).map_err(|error| error.message())? {
        Merge::Conflict(conflicts, _) => Ok(Err(BayResult::blocked(Reason::MergeConflict)
            .with_detail(json!({
                "conflicts": conflicts,
                "from": from,
                "trunk": base,
                "next": "bring main into the branch outside bay, then start again",
            })))),
        Merge::Clean(tree) => {
            // The branch's own words, oldest first as a squash says them, and its author.
            let messages = repo
                .git
                .run(&[
                    "log",
                    "--reverse",
                    "--format=%B%x00",
                    &format!("{merge_base}..{commit}"),
                ])
                .map_err(|error| error.message())?;
            let message: Vec<&str> = messages
                .split('\0')
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .collect();
            let message = if message.is_empty() {
                format!("start --from {reference}")
            } else {
                message.join("\n\n")
            };
            let draft = crate::change::commit_on_by(&repo.git, &tree, base, &message, &commit)
                .map_err(|error| error.message())?;
            Ok(Ok(TakenIn {
                from: Some(from),
                draft,
                changed,
            }))
        }
    }
}

/// Takes in a checkout's edits (`bay save`, G279): `saved.commit` holds them on the
/// checkout's `HEAD`, which is on trunk's history, so the three-way merge onto `base`
/// (`merge_onto`, the merge a candidate is built with) has that `HEAD` as its merge base. The
/// merge, committed on `base` with the save's message, is the change's first draft. A conflict
/// with newer trunk is the `MERGE_CONFLICT` refusal; nothing is written but objects no ref
/// names, and the checkout is never touched.
fn take_saved(
    repo: &Repo,
    saved: &Saved,
    base: &str,
) -> Result<Result<TakenIn, BayResult>, String> {
    match merge_onto(&repo.git, base, &saved.commit).map_err(|error| error.message())? {
        Merge::Conflict(conflicts, _) => Ok(Err(BayResult::blocked(Reason::MergeConflict)
            .with_detail(json!({
                "conflicts": conflicts,
                "trunk": base,
                "next": format!(
                    "main changed the same lines since {}'s HEAD: bring those files up to main, \
                     redo the edits there, then save again",
                    saved.checkout
                ),
            })))),
        Merge::Clean(tree) => {
            let draft = commit_on(&repo.git, &tree, base, &saved.message)
                .map_err(|error| error.message())?;
            Ok(Ok(TakenIn {
                from: None,
                draft,
                changed: Vec::new(),
            }))
        }
    }
}

/// The commit `reference` names (G268), and where it was read (N-5): `remote` when the remote
/// has that branch (`<name>` is `refs/heads/<name>`) or full ref, fetched into a ref of bay's
/// own that is deleted once read, even when this repository holds a branch of the same name,
/// which may be stale; `local` only when the remote has none, as a full ref, a branch or any
/// revision this repository holds. A remote bay cannot list is an error, never a fall back to
/// a local copy.
fn resolve_from(repo: &Repo, reference: &str) -> Result<Resolved, String> {
    if reference.is_empty() || reference.starts_with('-') {
        return Err(format!("--from {reference:?} names no branch or ref"));
    }
    let remote = repo.remote();
    let full = if reference.starts_with("refs/") {
        reference.to_owned()
    } else {
        format!("refs/heads/{reference}")
    };
    let listed = repo
        .git
        .run(&["ls-remote", remote, &full])
        .map_err(|error| {
            format!(
                "--from {reference}: the remote {remote} cannot be listed: {}",
                error.message()
            )
        })?;
    // `ls-remote` matches a pattern's tail: only the exact name is the remote's.
    let on_remote = listed.lines().any(|line| {
        line.split_once('\t')
            .is_some_and(|(_, name)| name.trim() == full)
    });
    if on_remote {
        let remote_tip = fetch_from(repo, remote, reference, &full)?;
        // N-5: a local branch of the name that is only behind the remote's is stale, and the
        // remote's is taken. One that holds commits the remote's lacks (a local rebase, an
        // unpushed commit) is never dropped silently: the start names both.
        if let Ok(local) =
            repo.git
                .run(&["rev-parse", "--verify", "-q", &format!("{full}^{{commit}}")])
            && local != remote_tip
            && repo
                .git
                .run(&["merge-base", "--is-ancestor", &local, &remote_tip])
                .is_err()
        {
            return Ok(Resolved::Diverged {
                full,
                remote: remote_tip,
                local,
            });
        }
        return Ok(Resolved::Commit(remote_tip, "remote"));
    }
    repo.git
        .run(&[
            "rev-parse",
            "--verify",
            "-q",
            &format!("{reference}^{{commit}}"),
        ])
        .map(|commit| Resolved::Commit(commit, "local"))
        .map_err(|_| {
            format!(
                "--from {reference}: the remote {remote} has no {full}, and this repository holds \
                 no such branch, ref or commit"
            )
        })
}

/// What `--from <reference>` names ([`resolve_from`]).
enum Resolved {
    /// The commit, and where it was read: `remote` or `local`.
    Commit(String, &'static str),
    /// The remote has the branch, and this repository's copy holds commits the remote's lacks:
    /// the `BRANCH_DIVERGED` refusal, naming both.
    Diverged {
        full: String,
        remote: String,
        local: String,
    },
}

/// The commit the remote's `full` holds, fetched into a ref of bay's own that is deleted once
/// read.
fn fetch_from(repo: &Repo, remote: &str, reference: &str, full: &str) -> Result<String, String> {
    let fetched = format!("{}from", crate::scratch::own(crate::names::FETCH));
    let commit = repo
        .git
        .run(&[
            "fetch",
            "-q",
            "--no-tags",
            remote,
            &format!("+{full}:{fetched}"),
        ])
        .and_then(|_| {
            repo.git.run(&[
                "rev-parse",
                "--verify",
                "-q",
                &format!("{fetched}^{{commit}}"),
            ])
        });
    let _ = repo.git.run(&["update-ref", "-d", &fetched]);
    commit.map_err(|error| {
        format!(
            "--from {reference}: the remote {remote} has {full}, and it cannot be \
                     fetched: {}",
            error.message()
        )
    })
}

/// The paths and the named inputs `request` declares, in that order.
fn declared_inputs(request: &StartRequest) -> Vec<DeclaredInput> {
    request
        .paths
        .iter()
        .cloned()
        .map(DeclaredInput::Path)
        .chain(
            request
                .inputs
                .iter()
                .cloned()
                .map(|input| DeclaredInput::Named { input }),
        )
        .collect()
}

/// Creates the change and its claim in one atomic push, so a crash never leaves a claim
/// without a change. Returns `None` when another start claimed the generation first, or, with
/// `locked` set (G1312), when the remote's refs were locked. A change that takes in an outside
/// branch (G268) starts from its draft rather than from `base`.
#[allow(clippy::too_many_arguments)]
fn create(
    repo: &Repo,
    request: &StartRequest,
    intent: &str,
    me: &Actor,
    base: &str,
    claim: IntentClaim,
    supersedes: Option<String>,
    taken_in: Option<&TakenIn>,
    locked: &mut bool,
) -> Result<Option<BayResult>, String> {
    let id = new_change_id().map_err(|error| error.to_string())?;
    let mut intent_ref = claim.intent_ref();
    let declared_inputs = declared_inputs(request);
    let mut record = ChangeRecord {
        schema: RECORD_SCHEMA.to_owned(),
        id: id.clone(),
        intent: Intent {
            reference: intent.to_owned(),
            revision: request.intent_revision.clone(),
            part: request.part.clone(),
        },
        actor: me.clone(),
        actor_source: Some(actor_source()),
        requester: crate::change::requester(),
        base_first: base.to_owned(),
        base: base.to_owned(),
        observed_remote: base.to_owned(),
        declared_inputs,
        observed_inputs: Vec::new(),
        observed_versions: std::collections::BTreeMap::new(),
        validated_candidate: None,
        state: ChangeState::Open,
        superseded_by: None,
        claim: Some(claim),
        supersedes,
        reverts: request.reverts.clone(),
        fixes: request.fixes.clone(),
        adopted_from: Vec::new(),
        operations: Vec::new(),
        retention_cut: false,
        receipts: Vec::new(),
        lane: request.lane.clone(),
        from: taken_in.and_then(|taken_in| taken_in.from.clone()),
        after: dedup(&request.after),
        started_at: Some(crate::live::unix_now()),
        viewless: viewless(request),
        bay_version: Some(crate::version::BAY.to_owned()),
        pauses: Vec::new(),
        spent: None,
    };
    let draft = taken_in.map_or(base, |taken_in| taken_in.draft.as_str());
    // The view is of `base`, so what the actor reads there is what it observed.
    record.observed_versions = inputs::observe(repo, &record, base);
    let mut chain = Chain::new(&repo.git);
    chain.sign_with(agent_signer(repo, &me.name)?);
    let mut head = chain
        .create(&record, draft, &format!("start {intent}"))
        .map_err(|error| error.message())?;
    let name = change_ref(&id);
    // A start that ends here leaves a chain whose claim the remote never took.
    if std::env::var("BAY_TEST_KILL_AT").is_ok_and(|at| at == "start-before-claim-push") {
        std::process::exit(137);
    }
    // G198: both refs are create-only. A lease that expects no ref refuses one that exists,
    // even when the new value fast-forwards it, so of racing starts exactly one creates the
    // claim and every other one re-reads the claims.
    if let Err(error) = repo.git.run(&[
        "push",
        "-q",
        "--atomic",
        &format!("--force-with-lease={name}:"),
        &format!("--force-with-lease={intent_ref}:"),
        repo.remote(),
        &format!("{name}:{name}"),
        &format!("{head}:{intent_ref}"),
    ]) {
        // G843 (seen 2026-11-21: one start made two changes, and the first stayed
        // open and empty): the host may take the chain of a create push it refused, without the
        // claim. The start then claims for that chain, and never leaves it for a new one.
        if crate::compact::remote_marker(repo, &name)?.as_deref() == Some(head.as_str()) {
            match claim_taken_chain(repo, &chain, &mut head, &mut record)? {
                Some(claimed) => intent_ref = claimed,
                None => return Ok(None),
            }
        } else {
            let _ = repo.git.run(&["update-ref", "-d", &name, &head]);
            return unwon(repo, &intent_ref, &error.message(), locked);
        }
    }
    // The claim is the remote's now; its local copy is created, never moved (G198).
    let _ = repo.git.run(&["update-ref", &intent_ref, &head, ""]);
    let view = new_view(repo, &record, &id, draft, &request.paths)?;
    let detail = json!({
        "view": view,
        "base": base,
        "paths": request.paths,
        "inputs": request.inputs,
        "observed_versions": record.observed_versions,
        "intent": intent_ref,
        "actor": record.actor,
        "actor_source": record.actor_source,
        "fixes": record.fixes,
        "supersedes": record.supersedes,
        "lane": record.lane,
        "from": record.from,
        "after": record.after,
        "pushed": true,
    });
    Ok(Some(BayResult::ok(detail).with_change(id)))
}

/// What a create push that `refused` without leaving its chain on the remote says of the claim
/// `intent_ref`: `None` when another start holds it, or, with `locked` set, when the remote's ref
/// lock was held.
fn unwon(
    repo: &Repo,
    intent_ref: &str,
    refused: &str,
    locked: &mut bool,
) -> Result<Option<BayResult>, String> {
    *locked = false;
    if remote_has(repo, intent_ref)? {
        return Ok(None);
    }
    // The remote's ref lock was held by a writer that has not committed yet: the claim
    // is undecided, never a fault. Re-read the claims after a short wait.
    if refused.contains("cannot lock ref") {
        *locked = true;
        std::thread::sleep(CLAIM_LOCK_WAIT);
        return Ok(None);
    }
    Err(format!(
        "the change and its claim could not be pushed: {refused}"
    ))
}

/// The view of a new change, made at `draft`; none for a viewless change (G1070).
fn new_view(
    repo: &Repo,
    record: &ChangeRecord,
    id: &str,
    draft: &str,
    paths: &[String],
) -> Result<Option<String>, String> {
    if record.viewless {
        return Ok(None);
    }
    let view = view::create(repo, id, draft, paths).map_err(|error| error.message())?;
    Ok(Some(view.display().to_string()))
}

/// G273: an adoption's `--after` adds the changes it names to the change's dependencies, in
/// one state commit on `head`, pushed; nothing is appended when it adds none.
fn add_dependencies(
    repo: &Repo,
    request: &StartRequest,
    me: &Actor,
    change: &str,
    (chain, head): (&mut Chain, &str),
    record: &mut ChangeRecord,
) -> Result<(), String> {
    let name = change_ref(change);
    let added: Vec<String> = dedup(&request.after)
        .into_iter()
        .filter(|dependency| !record.after.contains(dependency))
        .collect();
    if !added.is_empty() {
        record.after.extend(added.iter().cloned());
        chain.sign_with(agent_signer(repo, &me.name)?);
        let draft = newest_draft(chain, change)?;
        let before = head.to_owned();
        let head = chain
            .append(
                head,
                record,
                &draft,
                &format!("{change} lands after {}", added.join(", ")),
            )
            .map_err(|error| error.message())?;
        if let Err(error) = repo
            .git
            .run(&["push", "-q", repo.remote(), &format!("{name}:{name}")])
        {
            let _ = repo.git.run(&["update-ref", &name, &before, &head]);
            return Err(format!(
                "the dependencies could not be pushed: {}",
                error.message()
            ));
        }
    }
    Ok(())
}

/// How many times an adoption reads the chain and pushes before a moving chain fails it.
const ADOPT_ATTEMPTS: usize = 3;

/// G1142: the `event` of a give-up of a change that had already ended: nothing was written.
pub(crate) const ALREADY_ENDED: &str = "already_ended";

/// G1142 (a fleet ask, 2026-12-11: giving up a change its actor left took `bay start <CHANGE>
/// --adopt`, which made a view, then `bay abandon`): `bay abandon <CHANGE> --adopt --why`.
/// It adopts the change as `--adopt` does ([`adopt_or_refuse`]: at once from a change given up
/// or idle past the takeover window, else after the window while its actor works), takes over a
/// view of it this machine holds and makes none, and is not refused by the actor's
/// `max_live_changes`. Then it gives the change up as its new actor, with `why` in the signed
/// request, and the result names the actor before (`adopted_from`). A change that already
/// ended is given up by nothing.
#[must_use]
pub fn give_up(dir: &Path, id: &str, why: &str) -> BayResult {
    let request = StartRequest {
        intent: None,
        new: false,
        intent_revision: "1".to_owned(),
        part: None,
        paths: Vec::new(),
        inputs: Vec::new(),
        resume: Some(id.to_owned()),
        reverts: None,
        fixes: None,
        lane: None,
        from: None,
        after: Vec::new(),
        saved: None,
        adopt: true,
        give_up: true,
    };
    let adopted = start_with(dir, &request, None);
    let Some(taken) = adopted
        .detail
        .clone()
        .filter(|detail| adopted.decision == Decision::Ok && detail["event"] != ALREADY_ENDED)
    else {
        return adopted;
    };
    let mut abandoned = crate::publish::land(dir, Some(id), false, None, Some(Some(why)), None);
    if abandoned.decision == Decision::Ok
        && let Some(detail) = abandoned.detail.as_mut().and_then(Value::as_object_mut)
    {
        for key in ["adopted_from", "view_adopted_from", "view"] {
            detail.insert(key.to_owned(), taken[key].clone());
        }
    }
    abandoned
}

/// The intent already has a live change: the same actor adopts it, unless another live
/// session of that name holds it (`CHANGE_HELD`, [`live_holder`]); anyone adopts it once it is
/// abandoned, superseded without a landing, or idle past the takeover window on this observer's
/// clock; otherwise `CHANGE_SUPERSEDED` names it. A start by intent never adopts another
/// actor's change whose operation waits in the queue: only `--adopt` does (G1027). Adopting
/// another actor's change is one more
/// live change `me` holds, so the policy's `limit` applies to it (G264). An adoption whose push
/// meets a chain a runner moved in between reads it again and adopts on it, up to
/// [`ADOPT_ATTEMPTS`] times (G402).
#[allow(clippy::too_many_lines)]
fn adopt_or_refuse(
    repo: &Repo,
    request: &StartRequest,
    me: &Actor,
    change: &str,
    base: &str,
    limit: Option<u64>,
    attempt: usize,
) -> Result<BayResult, String> {
    let name = change_ref(change);
    // G289: this store's chain moves only forward; local work the remote lacks is kept, and an
    // adoption's push carries it.
    let remote = repo.remote_chain(change).map_err(|error| error.message())?;
    let mut chain = Chain::new(&repo.git);
    let (mut head, mut record) = chain.read(change).map_err(|error| error.message())?;
    same_from(request, &record, change)?;
    // G1070: a commit saved with no view never drafts a change a view of this machine holds:
    // the view's next freeze would set its draft back.
    if viewless(request) && view::exists(&repo.view_path(change)) {
        return Ok(BayResult::failed(format!(
            "change {change} of this intent has a view on this machine ({}): merge its edits \
             there with bay merge, or save the commit under another intent",
            repo.view_path(change).display()
        ))
        .with_change(change));
    }
    // G273: a change never lands after itself.
    if let Some(why) = after_itself(repo, request, change) {
        return Err(why);
    }
    // G1142: a change that already ended is given up by nothing: no adoption is written.
    if request.give_up
        && matches!(
            record.state,
            ChangeState::Abandoned | ChangeState::Superseded | ChangeState::NoEffect
        )
    {
        return Ok(
            BayResult::ok(json!({"state": record.state, "event": ALREADY_ENDED,
            "actor": record.actor}))
            .with_change(change),
        );
    }
    let takers = [&record.actor.name, &me.name].map(|name| crate::branches::takes_branches(name));
    let free = record.actor.name == me.name
        || takers == [true, true] // G1390: one actor on several machines
        || matches!(
            record.state,
            ChangeState::Abandoned | ChangeState::Superseded | ChangeState::NoEffect
        );
    if !free {
        // G1027 (seen 2026-12-03: a start by intent watched another
        // actor's change for the whole window and took it over while its operation waited in
        // the queue): a change in the queue makes no edits, so its quiet is no sign its actor
        // left. A start by intent leaves it to its actor at once; `--adopt` takes it over.
        if !request.adopt
            && let Some(op) = record.operations.iter().find(|op| record.waits(op))
        {
            return Ok(BayResult::blocked(Reason::ChangeSuperseded)
                .with_change(change)
                .with_detail(json!({"held_by": record.actor,
                    "held_by_source": record.actor_source,
                    "why": format!("its operation {} waits in the queue", op.op_id),
                    "recovery": format!("bay start {change} --adopt takes it over")})));
        }
        // G1076 (seen 2026-12-06: a start by intent took over another
        // actor's change once its chain was quiet for the takeover window, while that actor's
        // view on this machine held a commit its chain did not record yet): work a view holds
        // and no checkpoint records is no part of the chain's quiet. A start leaves a change
        // whose view here holds such work to its actor at once; `--adopt` takes it over.
        if !request.adopt
            && let Some(why) = view_holds_work(repo, &chain, change, &me.name)
        {
            return Ok(BayResult::blocked(Reason::ChangeSuperseded)
                .with_change(change)
                .with_detail(json!({"held_by": record.actor,
                    "held_by_source": record.actor_source,
                    "why": why,
                    "recovery": format!("bay start {change} --adopt takes it over")})));
        }
        if let Some(why) = holder_works(repo, change, &remote, &record.actor.name, request.adopt)? {
            let mut detail = json!({"held_by": record.actor,
                "held_by_source": record.actor_source, "why": why});
            // G1226: a start that did not watch says how to take the change over.
            if !request.adopt {
                detail["recovery"] = json!(format!(
                    "bay start {change} --adopt takes it over once its actor is idle for the \
                     takeover window"
                ));
                // G1229: or the work goes on beside it, a part of the intent with a claim of its
                // own.
                detail["beside"] = json!(format!(
                    "bay start {} --part <word> opens a change of its own on it",
                    argument(&record.intent.reference)
                ));
            }
            return Ok(BayResult::blocked(Reason::ChangeSuperseded)
                .with_change(change)
                .with_detail(detail));
        }
        (head, record) = chain.read(change).map_err(|error| error.message())?;
    }
    if remote_has(repo, &format!("{}{change}", crate::names::LANDED))? {
        return Ok(BayResult::blocked(Reason::ChangeAlreadyLanded).with_change(change));
    }
    // Another live session of the same name holds the change.
    if record.actor.name == me.name
        && !matches!(
            record.state,
            ChangeState::Abandoned | ChangeState::Superseded | ChangeState::NoEffect
        )
        && let Some(held) = live_holder(repo, change, me)?
    {
        return Ok(BayResult::blocked(Reason::ChangeHeld)
            .with_change(change)
            .with_detail(held));
    }
    if !request.give_up
        && let Some(refusal) = adopt_limit(repo, base, limit, me, &record.actor.name)?
    {
        return Ok(refusal);
    }
    let previous = record.actor.clone();
    let previous_source = record.actor_source;
    // G745 (seen 2026-11-15: after `bay abandon`, its own actor's `bay start` of the
    // change answered ready with the change still abandoned, and the same start released its
    // view as an ended change's): a start by its own actor reopens an abandoned change, as an
    // adoption does, so it is live again before its view is judged.
    let reopens = previous == *me && record.state == ChangeState::Abandoned;
    // G1300: its actor picks the change up, so what it waited for is over.
    let resumes = record.end_pause(crate::live::unix_now());
    if previous != *me || reopens || resumes {
        if previous != *me {
            record.adopted_from.push(previous.clone());
        }
        record.actor = me.clone();
        record.actor_source = Some(actor_source());
        // The requester follows the actor that holds the change.
        record.requester = crate::change::requester();
        if record.state == ChangeState::Abandoned {
            record.state = ChangeState::Open;
        }
        // Adopting a chain that retention already cut re-roots it. The adoption appends a
        // live state commit to the kept head, so the chain reads its drafts again, and a later
        // landing can be cut in turn.
        record.retention_cut = false;
        chain.sign_with(agent_signer(repo, &me.name)?);
        let draft = newest_draft(&chain, change)?;
        let first_head = head.clone();
        head = chain
            .append(
                &head,
                &record,
                &draft,
                &if previous == *me {
                    format!("reopen {change} by {}", me.name)
                } else {
                    format!("adopt {change} by {}", me.name)
                },
            )
            .map_err(|error| error.message())?;
        if let Err(error) = repo
            .git
            .run(&["push", "-q", repo.remote(), &format!("{name}:{name}")])
        {
            let _ = repo.git.run(&["update-ref", &name, &first_head, &head]);
            let why = error.message();
            // The host judged the takeover window on its own clock and found the holder active.
            if why.contains(Reason::ChangeSuperseded.code()) {
                return Ok(BayResult::blocked(Reason::ChangeSuperseded)
                    .with_change(change)
                    .with_detail(json!({"held_by": previous,
                        "held_by_source": previous_source, "why": why})));
            }
            // A runner wrote the chain between the read and this push (a heartbeat, a receipt).
            if crate::git::ref_moved(&why) && attempt < ADOPT_ATTEMPTS {
                return adopt_or_refuse(repo, request, me, change, base, limit, attempt + 1);
            }
            return Err(format!("the adoption could not be pushed: {why}"));
        }
    }
    add_dependencies(repo, request, me, change, (&mut chain, &head), &mut record)?;
    let path = repo.view_path(change);
    // G520: an adoption takes this machine's view over too, and names the actor it was for.
    // G1070: a save of a commit makes no view and takes none over; it lands its own draft.
    let mut view_adopted_from = None;
    let with_view = !viewless(request);
    if with_view {
        if view::exists(&path) {
            view_adopted_from = view::take_over(repo, change, &me.name)?;
        } else if !request.give_up {
            let draft = newest_draft(&chain, change)?;
            view::create(
                repo,
                change,
                &draft,
                &inputs::paths(&record.declared_inputs),
            )
            .map_err(|error| error.message())?;
        }
    }
    let mut detail = json!({
        "view": (with_view && view::exists(&path)).then(|| path.display().to_string()),
        "adopted": previous != *me || view_adopted_from.is_some(),
        "adopted_from": previous,
        "view_adopted_from": view_adopted_from,
        "actor": record.actor,
        "actor_source": record.actor_source,
        "paths": request.paths,
        "after": record.after,
    });
    add_behind(repo, &mut detail, change, &record.base, base)?;
    Ok(BayResult::ok(detail).with_change(change))
}

/// G272: an adopted change's detail says how far trunk moved past its base (`behind`, trunk
/// first-parent commits in `base..trunk`) and, when it moved, how to bring that trunk in.
fn add_behind(
    repo: &Repo,
    detail: &mut serde_json::Value,
    change: &str,
    base: &str,
    trunk: &str,
) -> Result<(), String> {
    let behind: u64 = repo
        .git
        .run(&[
            "rev-list",
            "--first-parent",
            "--count",
            &format!("{base}..{trunk}"),
        ])
        .map_err(|error| error.message())?
        .trim()
        .parse()
        .map_err(|_| "git rev-list --count printed no count".to_owned())?;
    detail["behind"] = json!(behind);
    if behind > 0 {
        detail["recovery"] = json!(format!("bay start {change} brings in the newer main"));
    }
    Ok(())
}

/// G1389 (seen 2026-12-29: a branch whose checks failed was pushed again with the fix, and
/// `bay merge --from` of it answered the old refusal, as the change kept the old draft): a start
/// of a branch whose change took in an older tip of it replaces the draft with the new tip's, as
/// `bay start <change> --from <branch>` does, and declares the paths the branch changes now.
/// `adopted` is the adoption's answer, given back as it is when it refused or the tip is the same.
fn newer_tip(
    repo: &Repo,
    request: &StartRequest,
    change: &str,
    taken_in: Option<TakenIn>,
    adopted: BayResult,
) -> Result<BayResult, String> {
    let Some((reference, from)) = request
        .from
        .as_deref()
        .zip(taken_in.and_then(|taken| taken.from))
    else {
        return Ok(adopted);
    };
    if adopted.decision != Decision::Ok {
        return Ok(adopted);
    }
    let (_, record) = Chain::new(&repo.git)
        .read(change)
        .map_err(|error| error.message())?;
    // Before the resume too: its checkpoint would record the older push as the newest draft.
    let kept = if older_view(repo, &record)? {
        newest_in_view(repo, &record)?
    } else {
        None
    };
    let held = record.from.as_ref().map(|held| &held.commit);
    let mut answer = if held == Some(&from.commit) {
        adopted
    } else {
        resume(repo, change, Some(reference), &request.paths, None, None)?
    };
    if let Some((kept, detail)) = kept.zip(answer.detail.as_mut()) {
        detail["unsaved_kept"] = json!(kept.display().to_string());
    }
    Ok(answer)
}

/// G1390: whether the view of a branch's change holds an older draft than the change's newest,
/// which another machine made: submitted as they are, its files would undo that one. Nobody works
/// in a runner's view, so there any other files than the newest draft's are older ones. A person's
/// view is older when nothing in it changed since the draft it last held ([`view::draft`]): any
/// other difference is an edit, a return to an earlier text too, and the author's to submit.
fn older_view(repo: &Repo, record: &ChangeRecord) -> Result<bool, String> {
    let path = repo.view_path(&record.id);
    if !view::exists(&path) {
        return Ok(false);
    }
    let runners = crate::branches::takes_branches(&record.actor.name);
    if !view::journal(repo, &record.id).is_some_and(view::Journal::is_complete) {
        return Ok(runners);
    }
    let chain = Chain::new(&repo.git);
    let differs = |draft: &str| view::uncheckpointed(&path, draft).map_err(|error| error.message());
    if !differs(&newest_draft(&chain, &record.id)?)? {
        return Ok(false);
    }
    if runners {
        return Ok(true);
    }
    match crate::behind::drafts(repo, &chain, record)? {
        Some(behind) => behind
            .shared
            .map_or(Ok(false), |shared| Ok(!differs(&shared)?)),
        None => Ok(false),
    }
}

/// Makes the view of `record`'s change again at its newest draft. It writes nothing to the chain,
/// so one cut short leaves no older push there as the newest draft. Gives the path a file that no
/// draft holds, such as an ignored one, was moved aside to.
fn newest_in_view(
    repo: &Repo,
    record: &ChangeRecord,
) -> Result<Option<std::path::PathBuf>, String> {
    let newest = newest_draft(&Chain::new(&repo.git), &record.id)?;
    let held = view::draft(repo, &record.id).unwrap_or_else(|| newest.clone());
    // First: a removal cut short leaves a view that is made again, not one with files deleted.
    view::set_journal(repo, &record.id, view::Journal::Creating)?;
    let declared = inputs::paths(&record.declared_inputs);
    let kept = view::discard(repo, &record.id, &held).map_err(|error| error.message())?;
    view::create(repo, &record.id, &newest, &declared).map_err(|error| error.message())?;
    Ok(kept)
}

/// G268: an outside branch opens a change of its own. A start whose `--from` is not the branch
/// the intent's live change took in (or that change took in none) never adopts it, which would
/// drop the branch; a retry of the same start adopts as any other. G1390: the change a runner's
/// take opened after the branch's older push merged (G754) names no branch, and carries it.
fn same_from(request: &StartRequest, record: &ChangeRecord, change: &str) -> Result<(), String> {
    let followed = record.from.is_none() && crate::branches::takes_branches(&record.actor.name);
    match &request.from {
        Some(reference)
            if !followed
                && record.from.as_ref().map(|from| from.reference.as_str())
                    != Some(reference.as_str()) =>
        {
            Err(format!(
                "--from {reference}: the intent already has the change {change}; resume it with \
                 start {change}, or start another intent"
            ))
        }
        _ => Ok(()),
    }
}

/// Another live session of `me`'s actor name that holds `change`
/// a heartbeat in a live ref, signed by that actor, whose row of the change is another
/// session's, not `ended`, and younger than the takeover window. `CHANGE_HELD`'s detail: the
/// holder (actor and session), its machine and the heartbeat's age. The live refs are fetched
/// first; offline, the ones this repository holds are read. `me`'s own session holds nothing
/// against itself, so the holder's own `start` adopts its change.
fn live_holder(repo: &Repo, change: &str, me: &Actor) -> Result<Option<serde_json::Value>, String> {
    let live = format!("+{p}*:{p}*", p = crate::live::LIVE_PREFIX);
    let _ = repo
        .git
        .run(&["fetch", "-q", "--no-tags", repo.remote(), &live]);
    repo.fetch_registry();
    let agents = crate::live::agents_file(&repo.git)?;
    let window = repo.config.takeover().as_secs();
    let now = crate::live::unix_now();
    for (live_ref, tip) in crate::live::tips(&repo.git)? {
        let Some(holder) = crate::live::other_session_of(
            &repo.git,
            &tip,
            change,
            me,
            agents.as_deref(),
            now,
            window,
        )?
        else {
            continue;
        };
        let machine = live_ref
            .strip_prefix(crate::live::LIVE_PREFIX)
            .unwrap_or(&live_ref);
        return Ok(Some(json!({
            "holder": {"actor": me.name, "session": holder.session},
            "machine": machine,
            "heartbeat_age_s": holder.age_s,
        })));
    }
    Ok(None)
}

/// G1076: why the view of `change` on this machine holds work that no checkpoint records (its
/// files differ from the change's latest draft, or it holds untracked files) of another actor
/// than `me`; `None` when there is no view here, the view is `me`'s, or it holds no such work.
/// A view that cannot be read counts as holding work: no start takes edits it could not see.
fn view_holds_work(repo: &Repo, chain: &Chain, change: &str, me: &str) -> Option<String> {
    let path = repo.view_path(change);
    if !view::exists(&path) {
        return None;
    }
    let owner = view::actor(repo, change);
    if owner.as_deref() == Some(me) {
        return None;
    }
    let held = match chain.newest_draft(change) {
        Ok(draft) => view::uncheckpointed(&path, &draft).unwrap_or(true),
        Err(_) => true,
    };
    held.then(|| {
        format!(
            "its view on this machine ({}) holds work of {} that its chain does not record",
            path.display(),
            owner.as_deref().unwrap_or("its actor")
        )
    })
}

/// Watches the chain and the live refs for the takeover window: a remote chain that
/// moves on from `head`, its remote head, or a new heartbeat naming the change signed by
/// `actor`, its current actor, means that actor is working, and the answer says why. A
/// heartbeat signed by anyone else is not that actor's activity, so no session keeps a dead
/// peer's change un-adoptable. The chain is read by [`Repo::remote_chain`], never over this
/// store's copy (G289). A receipt on the chain is no work of its actor (G994). Only `watch`
/// (`--adopt`) watches; without it the answer is at once (G1226).
fn holder_works(
    repo: &Repo,
    change: &str,
    head: &str,
    actor: &str,
    watch: bool,
) -> Result<Option<String>, String> {
    let window = repo.config.takeover();
    let live = format!("+{p}*:{p}*", p = crate::live::LIVE_PREFIX);
    let fetch_live = || {
        let _ = repo
            .git
            .run(&["fetch", "-q", "--no-tags", repo.remote(), &live]);
    };
    fetch_live();
    repo.fetch_registry();
    let agents = crate::live::agents_file(&repo.git)?;
    let mut tips = crate::live::tips(&repo.git)?;
    // G697 (seen 2026-11-11: taking over 38 changes whose actors were gone for days
    // took about four minutes each, each one watched for the full window). A chain whose head
    // was written longer than the window ago, with no heartbeat of its actor naming it written
    // within the window, already shows its actor idle for the window: it is taken at once.
    let now = crate::live::unix_now();
    // G994 (seen 2026-11-30: another actor's refused `bay abandon` wrote its receipt
    // on the chain, and the `--adopt` after it watched the full window, saying nothing, until the
    // caller's timeout ended it): a receipt is no work of the change's actor, so the chain's quiet
    // is read from its newest state that is not one.
    let work = crate::publish::last_work(&repo.git, head);
    let quiet = work.as_ref().map(|(_, at)| now.saturating_sub(*at));
    let idle = quiet.is_some_and(|quiet| quiet >= window.as_secs());
    // G1226 (seen 2026-12-17: a plain `bay start` of a card whose change another
    // actor worked on watched it for the whole 900 s window, saying nothing more, while the
    // answer was already known): a start without `--adopt` takes a change idle past the window
    // at once and otherwise answers at once; the watch belongs to `--adopt`.
    if idle || !watch {
        let beats = crate::live::beating_on(
            &repo.git,
            &tips,
            change,
            actor,
            agents.as_deref(),
            window.as_secs(),
        )?;
        if idle && beats.is_none() {
            return Ok(None);
        }
        if !watch {
            return Ok(Some(match (beats, quiet) {
                (Some(live_ref), _) => format!("its actor's heartbeat on {live_ref} names it"),
                (None, Some(quiet)) => format!(
                    "its actor worked on it {quiet} s ago, under the takeover window of {} s",
                    window.as_secs()
                ),
                (None, None) => "its actor's last work on it is unknown".to_owned(),
            }));
        }
    }
    // G994: a watch of the whole window says so before it starts, so a caller's timeout is never
    // read as a hang.
    crate::stderr_line!(
        "bay: change {change} of {actor} was last worked on {} s ago; watching it for up to {} s \
         before taking it over",
        quiet.map_or_else(
            || "an unknown number of".to_owned(),
            |quiet| quiet.to_string()
        ),
        window.as_secs()
    );
    let worked = work.map(|(commit, _)| commit);
    let seen = std::time::Instant::now();
    while seen.elapsed() < window {
        std::thread::sleep(std::time::Duration::from_millis(200).min(window));
        // G994: a chain that moved by receipts only did not move for its actor.
        let moved = repo.remote_chain(change).is_ok_and(|remote| {
            remote != head
                && crate::publish::last_work(&repo.git, &remote).map(|(commit, _)| commit) != worked
        });
        fetch_live();
        if moved {
            return Ok(Some("its actor is working on it".to_owned()));
        }
        let now = crate::live::tips(&repo.git)?;
        for (live_ref, tip) in &now {
            if tips.get(live_ref) != Some(tip)
                && crate::live::heartbeat_of(
                    &repo.git,
                    tip,
                    change,
                    actor,
                    agents.as_deref(),
                    window.as_secs(),
                )?
            {
                return Ok(Some(format!(
                    "its actor's heartbeat on {live_ref} names it"
                )));
            }
        }
        tips = now;
    }
    Ok(None)
}

/// `start <CHANGE> --from <ref>`: the branch's net change on `trunk` becomes the change's
/// draft, appended to its chain at `head`, and its view is made again at that draft. Returns
/// the draft, or the refusal [`take_in`] gives.
fn replace_draft(
    repo: &Repo,
    chain: &Chain,
    (head, record): (&mut String, &mut ChangeRecord),
    trunk: &str,
    reference: &str,
    saved: &str,
) -> Result<Result<String, BayResult>, String> {
    let id = record.id.clone();
    let declared = inputs::paths(&record.declared_inputs);
    let taken = match take_in(repo, reference, trunk, &declared)? {
        Ok(taken) => taken,
        Err(refusal) => return Ok(Err(refusal)),
    };
    record.from = taken.from;
    trunk.clone_into(&mut record.base);
    *head = chain
        .append(
            head,
            record,
            &taken.draft,
            &format!("start --from {reference}"),
        )
        .map_err(|error| error.message())?;
    // The view's edits were checkpointed into `saved` before this; whatever is newer is kept.
    view::discard(repo, &id, saved).map_err(|error| error.message())?;
    view::create(repo, &id, &taken.draft, &declared).map_err(|error| error.message())?;
    Ok(Ok(taken.draft))
}

/// G417 (seen 2026-10-27): `bay start` on a change already on main reopened it,
/// `bay merge` queued a new edit behind the merged revision, and that edit was refused later
/// with no word to its author. A change on main is never reopened; more work is a new change.
/// Nothing in its view is touched.
fn already_on_main(repo: &Repo, id: &str, record: &ChangeRecord) -> Option<BayResult> {
    matches!(record.state, ChangeState::Landed | ChangeState::NoEffect).then(|| {
        BayResult::blocked(Reason::ChangeAlreadyLanded)
            .with_change(id)
            .with_detail(json!({
                "state": record.state,
                "view": repo.view_path(id).display().to_string(),
                "next_step": "this change is already on main; for more edits start a new change with its own intent, and copy any new work from the view shown",
            }))
    })
}

/// G1180 (seen 2026-12-14: `bay abandon <CHANGE> --adopt` of a change retention
/// had cut failed on the fetch of its chain, and changed nothing): a change whose chain moved
/// into its shard index ended for good (G921), and `record` is the record kept there. One on
/// main is refused as such; a give-up of any other writes nothing, as of any change that ended
/// (G1142).
fn ended_for_good(
    repo: &Repo,
    id: &str,
    request: &StartRequest,
    record: &ChangeRecord,
) -> Option<BayResult> {
    if let Some(refused) = already_on_main(repo, id, record) {
        return Some(refused);
    }
    request.give_up.then(|| {
        BayResult::ok(json!({"state": record.state, "event": ALREADY_ENDED,
            "actor": record.actor}))
        .with_change(id)
    })
}

/// G520: `bay start <CHANGE> --adopt`, the one explicit take-over of a change and its view. It
/// adopts the change as `bay start <intent>` adopts its intent's live change ([`adopt_or_refuse`]:
/// at once from the same actor or a change given up, else after the takeover window while its
/// actor works), records the new actor, and names the one before: `adopted_from` for the change,
/// `view_adopted_from` for this machine's view. A change on main, or one a newer generation of
/// its intent replaced, is never adopted.
fn adopt(repo: &Repo, id: &str, request: &StartRequest) -> Result<BayResult, String> {
    let chain = Chain::new(&repo.git);
    if chain.head(id).map_err(|error| error.message())?.is_none()
        && let Err(error) = repo.fetch_refs(&[change_ref(id)])
    {
        if let Some(record) = crate::compact::remote_kept(repo, id)?
            && let Some(ended) = ended_for_good(repo, id, request, &record)
        {
            return Ok(ended);
        }
        return Err(error.message());
    }
    let _ = repo.remote_chain(id);
    let (_, record) = chain.read(id).map_err(|error| error.message())?;
    if let Some(refused) = already_on_main(repo, id, &record) {
        return Ok(refused);
    }
    if let Some(newer) = newer_generation(repo, &record)? {
        return Ok(superseded_by_newer(id, &record, &newer));
    }
    let base = repo.fetch_trunk().map_err(|error| error.message())?;
    let me = current_actor(&repo.common_dir)?;
    if let Some(refused) = actor_unnamed(repo, &me, &base)? {
        return Ok(refused);
    }
    let limit = crate::policy::max_live_changes_at(&repo.git, &base)?;
    adopt_or_refuse(repo, request, &me, id, &base, limit, 1)
}

/// Picks up change `id`; with `from`, a branch made outside bay (`start <CHANGE> --from`), its
/// net change on the newest trunk replaces the change's draft, after the view's own edits are
/// checkpointed, so a rebased branch lands under its change and never needs a new name. With
/// `paths`, the change also declares each one it does not cover yet, and its view holds them.
#[allow(clippy::too_many_lines)]
fn resume(
    repo: &Repo,
    id: &str,
    from: Option<&str>,
    paths: &[String],
    fixes: Option<&str>,
    busy: Option<Busy<'_>>,
) -> Result<BayResult, String> {
    if !is_change_id(id) {
        return Err(format!("{id} is not a change id"));
    }
    let mut chain = Chain::new(&repo.git);
    if chain.head(id).map_err(|error| error.message())?.is_none() {
        repo.fetch_refs(&[change_ref(id)]).map_err(|error| {
            format!(
                "change {id} is not here or on the remote: {}",
                error.message()
            )
        })?;
    }
    // The remote's chain says whether the change landed since this store last read it.
    let _ = repo.remote_chain(id);
    let (mut head, mut record) = chain.read(id).map_err(|error| error.message())?;
    if let Some(refused) = already_on_main(repo, id, &record) {
        return Ok(refused);
    }
    // G272: a change that ended without landing is never resumed behind a newer generation of
    // its intent (plain `start` adopts only the newest claim's change).
    if let Some(newer) = newer_generation(repo, &record)? {
        return Ok(superseded_by_newer(id, &record, &newer));
    }
    // G520: the view's actor picks it up; with no view here, the change's actor, for whom it is
    // made. Anyone else takes it over first (`--adopt`), before anything is written.
    let refused = if view::exists(&repo.view_path(id)) {
        view::not_yours(repo, id)
    } else {
        view::refused_for(repo, id, &record.actor.name)
    };
    if let Some(refused) = refused {
        return Ok(refused);
    }
    chain.sign_with(agent_signer(repo, &record.actor.name)?);
    let trunk = repo.fetch_trunk().map_err(|error| error.message())?;
    several_in_one(repo, paths, &trunk)?;
    // (Seen 2026-11-03: a change that waited on main's red was itself
    // its repair, and only a new change could say so, at the back of the line and without the
    // approver's waiver): `--fixes` names this change the repair, judged as an opening start
    // judges it (G161), before anything is written. A change fixes one change or check.
    let fix_added = fixes.filter(|fixed| record.fixes.as_deref() != Some(*fixed));
    if let Some(fixed) = fix_added {
        if let Some(other) = &record.fixes {
            return Err(format!(
                "change {id} already fixes {other}: a change fixes one change or check"
            ));
        }
        if let Some(refused) = fix_refused(repo, fixed, &trunk)? {
            return Ok(refused);
        }
    }
    let claim = claim_unwon(repo, &chain, &mut head, &mut record)?;
    let latest = newest_draft(&chain, id)?;
    // (Seen 2026-10-30: `start <change> --paths` kept the change's old
    // paths, so the only way to widen a change was a new change at the back of the line): the
    // change declares the paths it does not cover yet and keeps its place. So does
    // a repair; its `Fixes:` is read from the record by every later pass and by the merge.
    let paths_added = declare_paths(&mut record, paths);
    if let Some(fixed) = fix_added {
        record.fixes = Some(fixed.to_owned());
    }
    // G745: a start of an abandoned change by its own actor opens it again, before its view is
    // made or judged.
    let reopens = record.state == ChangeState::Abandoned;
    if reopens {
        record.state = ChangeState::Open;
        // G1399: as an adoption's: this state is no cut, so its first parent is a state, no draft.
        record.retention_cut = false;
    }
    // G1300: its actor picks the change up, so what it waited for is over. The idle wait's own
    // refresh is nobody picking it up.
    let resumes = busy.is_none() && record.end_pause(crate::live::unix_now());
    if !paths_added.is_empty() || fix_added.is_some() || reopens || resumes {
        let message = if reopens {
            "reopen"
        } else if resumes {
            "pause over"
        } else if fix_added.is_some() {
            "declare fix"
        } else {
            "declare paths"
        };
        head = chain
            .append(&head, &record, &latest, message)
            .map_err(|error| error.message())?;
    }

    let view_path = repo.view_path(id);
    let mut draft = latest.clone();
    let mut checkpointed = false;
    let complete = view::journal(repo, id).is_some_and(view::Journal::is_complete);
    let mut unsaved_kept = None;
    let mut taken_in = Vec::new();
    if view::exists(&view_path) && !complete {
        // A half-made view (start was killed mid-creation, or its journal was lost) is made
        // again; any file in it that no draft holds is kept aside, never deleted.
        unsaved_kept = view::discard(repo, id, &latest).map_err(|error| error.message())?;
    }
    if view::exists(&view_path) {
        // G1397: before the checkpoint, which would record the older files as the newest draft.
        if busy.is_some() && crate::behind::drafts(repo, &chain, &record)?.is_some() {
            return Err(NEWER_DRAFT.to_owned());
        }
        match crate::behind::catch_up(repo, &chain, &record, &trunk)? {
            Ok(named) => taken_in = named,
            Err(refusal) => return Ok(refusal),
        }
        match checkpoint_view(repo, &chain, &head, &mut record, &latest)? {
            Checkpoint::Made(new_head, frozen) => {
                head = new_head;
                draft = frozen;
                checkpointed = true;
            }
            Checkpoint::Same => {}
            Checkpoint::Marked(paths) => {
                let refusal = markers_left(repo, id, &paths, &trunk);
                return Ok(crate::behind::name_taken_in(refusal, &taken_in));
            }
        }
        view::keep_declared(repo, id, &inputs::paths(&record.declared_inputs))
            .map_err(|error| error.message())?;
    } else {
        view::create(repo, id, &latest, &inputs::paths(&record.declared_inputs))
            .map_err(|error| error.message())?;
    }

    let old_base = record.base.clone();
    if let Some(reference) = from {
        let saved = draft.clone();
        match replace_draft(
            repo,
            &chain,
            (&mut head, &mut record),
            &trunk,
            reference,
            &saved,
        )? {
            Ok(taken) => draft = taken,
            Err(refusal) => {
                let refusal = refusal.with_change(id);
                return Ok(crate::behind::name_taken_in(refusal, &taken_in));
            }
        }
    }
    let moved_paths = if trunk == record.base {
        Vec::new()
    } else {
        match bring_in_trunk(repo, &chain, &head, &mut record, &draft, &trunk, busy)? {
            Ok(changed) => changed,
            Err(refusal) => return Ok(crate::behind::name_taken_in(refusal, &taken_in)),
        }
    };
    // H7, G72: the view keeps the agent product's hook-settings file, at the commit it holds now.
    view::keep_hook_settings(repo, id, &inputs::paths(&record.declared_inputs))
        .map_err(|error| error.message())?;

    // The view now holds `base`, so its versions are what the actor observed. A view left
    // on the old base (a conflict above) never counts as observing the new one.
    let observed = inputs::observe(repo, &record, &record.base);
    if observed != record.observed_versions {
        record.observed_versions = observed;
        let head = chain
            .head(id)
            .map_err(|error| error.message())?
            .ok_or("the change chain vanished")?;
        let draft = newest_draft(&chain, id)?;
        chain
            .append(&head, &record, &draft, "observe inputs")
            .map_err(|error| error.message())?;
    }

    let pushed = push_change(repo, id);
    // Every resume scans base_first..trunk, so it says when the change already landed.
    let landed = crate::publish::scan(&repo.git, &record.base_first, &trunk, id)?
        .publications
        .first()
        .map(|found| json!({"commit": found.commit, "revision": found.revision}));
    Ok(BayResult::ok(json!({
        "view": view_path.display().to_string(),
        "base": record.base,
        "trunk_moved": trunk != old_base,
        "moved_paths": moved_paths,
        "taken_in": taken_in,
        "checkpointed": checkpointed,
        "observed_versions": record.observed_versions,
        "pushed": pushed,
        "landed": landed,
        "unsaved_kept": unsaved_kept.map(|path| path.display().to_string()),
        "paths_added": paths_added,
        "fix_added": fix_added,
        "claim": claim,
    }))
    .with_change(id))
}

/// Declares on `record` each of `paths` that it does not cover yet, and returns them. A change
/// that declares no path holds the whole tree, so it covers every one.
fn declare_paths(record: &mut ChangeRecord, paths: &[String]) -> Vec<String> {
    let declared = inputs::paths(&record.declared_inputs);
    if declared.is_empty() {
        return Vec::new();
    }
    let mut added: Vec<String> = Vec::new();
    for path in paths {
        if !declared
            .iter()
            .chain(&added)
            .any(|outer| inputs::within(outer, path))
        {
            added.push(path.clone());
        }
    }
    record
        .declared_inputs
        .extend(added.iter().cloned().map(DeclaredInput::Path));
    added
}

/// What a checkpoint of a view did ([`checkpoint_view`]).
enum Checkpoint {
    /// The view holds nothing new.
    Same,
    /// The chain's new head and the new draft.
    Made(String, String),
    /// G990: the paths in which the view still holds the conflict markers a
    /// refresh wrote. Nothing is appended.
    Marked(Vec<String>),
}

/// The checkpoint of `record`'s view: what it observed, and its files frozen as a draft on its
/// base, appended to the chain at `head` when its tree differs from the `latest` draft.
///
/// G990 (seen 2026-11-29: a refresh that conflicted left the view on
/// main with the markers, and the next `bay start` froze them into a checkpoint, pushed it and
/// answered ok): a view that still adds a marker a refresh wrote is never frozen into the chain.
fn checkpoint_view(
    repo: &Repo,
    chain: &Chain,
    head: &str,
    record: &mut ChangeRecord,
    latest: &str,
) -> Result<Checkpoint, String> {
    let id = record.id.clone();
    let view_path = repo.view_path(&id);
    let declared = inputs::paths(&record.declared_inputs);
    view::record_observed(repo, &view_path, &declared, &mut record.observed_inputs)
        .map_err(|error| error.message())?;
    // A checkpoint is pushed, so a large file leaves it as it leaves a merge.
    crate::assets::offload_view(repo, &view_path)?;
    if let Ok(Some(trunk)) = repo.git.ref_target(&repo.trunk_tracking_ref())
        && let Some(base) = crate::change::newer_base(&Git::new(&view_path), &record.base, &trunk)
    {
        record.base = base;
    }
    let frozen = freeze_draft(&Git::new(&view_path), &record.base, "checkpoint")
        .map_err(|error| error.message())?;
    // Before the same-draft test: a chain an older bay froze the markers into still says so.
    let marked = crate::publish::conflict_marked(&repo.git, &record.base, &frozen)?;
    if !marked.is_empty() {
        return Ok(Checkpoint::Marked(marked));
    }
    if crate::change::same_draft(&repo.git, &frozen, latest).map_err(|error| error.message())? {
        view::set_draft(repo, &id, latest)?;
        return Ok(Checkpoint::Same);
    }
    view::set_next(repo, &id, &frozen)?;
    let head = chain
        .append(head, record, &frozen, "checkpoint")
        .map_err(|error| error.message())?;
    view::set_journal(repo, &id, view::Journal::Checkpointed)?;
    view::set_draft(repo, &id, &frozen)?;
    Ok(Checkpoint::Made(head, frozen))
}

/// The checkpoint the agent hook starts (G165: at the session's end, and on the idle timer
/// `[hooks] checkpoint_idle_s`): `bay start`'s checkpoint of the view of change `id`,
/// pushed like any checkpoint, without its fetch of trunk, so the view the session works in
/// never moves under it. A change with no complete view here has nothing to checkpoint.
#[must_use]
pub fn checkpoint(dir: &Path, id: &str) -> BayResult {
    let repo = match Repo::open(dir) {
        Ok(repo) => repo,
        Err(why) => return BayResult::failed(why),
    };
    checkpoint_here(&repo, id).unwrap_or_else(BayResult::failed)
}

fn checkpoint_here(repo: &Repo, id: &str) -> Result<BayResult, String> {
    if !is_change_id(id) {
        return Err(format!("{id} is not a change id"));
    }
    let mut chain = Chain::new(&repo.git);
    let (head, mut record) = chain.read(id).map_err(|error| error.message())?;
    let view_path = repo.view_path(id);
    let complete = view::journal(repo, id).is_some_and(view::Journal::is_complete);
    if !view::exists(&view_path) || !complete {
        return Ok(BayResult::ok(json!({"checkpointed": false,
            "why": "the change has no complete view here"}))
        .with_change(id));
    }
    // G1397: the view never moves under its session here, so its next start or merge catches up.
    if crate::behind::drafts(repo, &chain, &record)?.is_some() {
        return Ok(BayResult::ok(json!({
            "view": view_path.display().to_string(),
            "checkpointed": false,
            "why": NEWER_DRAFT,
        }))
        .with_change(id));
    }
    chain.sign_with(agent_signer(repo, &record.actor.name)?);
    let latest = newest_draft(&chain, id)?;
    let draft = match checkpoint_view(repo, &chain, &head, &mut record, &latest)? {
        Checkpoint::Made(_, draft) => Some(draft),
        Checkpoint::Same => None,
        // G990: the hook leaves the chain as it is; the session's next `bay start` or `bay
        // merge` names the paths.
        Checkpoint::Marked(paths) => {
            return Ok(BayResult::ok(json!({
                "view": view_path.display().to_string(),
                "checkpointed": false,
                "why": "the view still holds conflict markers",
                "conflicts": paths,
            }))
            .with_change(id));
        }
    };
    let pushed = push_change(repo, id);
    Ok(BayResult::ok(json!({
        "view": view_path.display().to_string(),
        "checkpointed": draft.is_some(),
        "draft": draft.unwrap_or(latest),
        "pushed": pushed,
    }))
    .with_change(id))
}

/// G990: `MERGE_CONFLICT` when a start finds the view of change `id` still holding the
/// conflict markers a refresh wrote in `paths`: nothing is frozen, and the view stays as it is.
fn markers_left(repo: &Repo, id: &str, paths: &[String], trunk: &str) -> BayResult {
    let mut left = BayResult::blocked(Reason::MergeConflict)
        .with_change(id)
        .with_detail(json!({
            "conflicts": paths,
            "trunk": trunk,
            "view": repo.view_path(id).display().to_string(),
            "next": "the view still holds conflict markers in the listed paths: resolve them \
                there, then bay start or bay merge",
        }));
    left.next = Some(IN_THE_VIEW.to_owned());
    left
}

/// G1429 (seen 2027-01-01, a first use from the public text alone): the next step once the view
/// holds the conflict. The reason's own step names `bay start`, the command that just ran.
const IN_THE_VIEW: &str =
    "Resolve the listed paths in the view `detail` names, then `bay merge` again.";

/// Merges the draft onto the newer trunk, moves the view there and records the new base.
/// Returns the declared paths trunk changed, or the `MERGE_CONFLICT` refusal, with the view on
/// trunk and the conflicts marked in its files.
fn bring_in_trunk(
    repo: &Repo,
    chain: &Chain,
    head: &str,
    record: &mut ChangeRecord,
    draft: &str,
    trunk: &str,
    busy: Option<Busy<'_>>,
) -> Result<Result<Vec<String>, BayResult>, String> {
    let old_base = record.base.clone();
    // `--no-renames`: which paths changed is read from trees alone, never from blob contents.
    let mut args = vec![
        "diff",
        "--name-only",
        "--no-renames",
        old_base.as_str(),
        trunk,
        "--",
    ];
    let declared = inputs::paths(&record.declared_inputs);
    args.extend(declared.iter().map(String::as_str));
    let changed = repo.git.run(&args).map_err(|error| error.message())?;
    let changed: Vec<String> = changed.lines().map(str::to_owned).collect();
    let merged = merge_onto(&repo.git, trunk, draft).map_err(|error| error.message())?;
    let (tree, conflicts) = match merged {
        Merge::Clean(tree) => (tree, None),
        Merge::Conflict(paths, tree) => (tree, Some(paths)),
    };
    // Seen (2026-10-26): a refresh keeps the draft's own message and author; it used
    // to replace them with "resume onto trunk".
    let message = repo
        .git
        .run(&["log", "-1", "--format=%B", draft])
        .ok()
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| "resume onto trunk".to_owned());
    let rebased = crate::change::commit_on_by(&repo.git, &tree, trunk, &message, draft)
        .map_err(|error| error.message())?;
    let view_path = repo.view_path(&record.id);
    // G1041: the idle wait's refresh moves the view only when no write reached it since its
    // checkpoint and its session has not started a turn; else nothing moves and nothing is
    // appended. A turn records its start before its agent can call a tool, so no write of that
    // turn reaches the view while it moves.
    if let Some(busy) = busy {
        test_write_during_refresh(&view_path);
        let now = freeze_draft(&Git::new(&view_path), &old_base, "checkpoint")
            .map_err(|error| error.message())?;
        if !crate::change::same_draft(&repo.git, &now, draft).map_err(|error| error.message())? {
            return Err(WRITE_DURING_REFRESH.to_owned());
        }
        if let Some(why) = busy() {
            return Err(why);
        }
    } else {
        test_write_during_refresh(&view_path);
    }
    // G212: the sparse checkout fetches only the declared files it writes.
    let stopped = match move_onto_main(&view_path, draft, &rebased)? {
        Moved::Yes => None,
        Moved::ChangedSince if busy.is_some() => return Err(WRITE_DURING_REFRESH.to_owned()),
        Moved::ChangedSince => return Err(CHANGED_SINCE.to_owned()),
        Moved::Unseen(files) => return Err(unseen_edits(&view_path, &files)),
        Moved::InTheWay(_) if busy.is_some() => return Err(IN_THE_WAY.to_owned()),
        Moved::InTheWay(files) => Some(files),
    };
    if let Some(files) = stopped {
        return Ok(Err(BayResult::blocked(Reason::MergeConflict)
            .with_change(record.id.clone())
            .with_detail(json!({
                "conflicts": files,
                "trunk": trunk,
                "base": old_base,
                "view": view_path.display().to_string(),
                "next": "main adds the listed files, and the view holds files of the same names \
                    that Git does not track: move them out of the view, then run the command again",
            }))));
    }
    // A conflict moves the view onto trunk too, with the conflict markers in the
    // listed paths, so the repair is made against main (as `bay undo` leaves its view). The
    // view's base is trunk now (G416 reads it at the next freeze); the chain keeps the last
    // draft, which holds no markers, and `bay merge` refuses one that still does.
    if let Some(paths) = conflicts {
        view::show_conflicts(repo, &record.id, &declared, &paths)
            .map_err(|error| error.message())?;
        let mut shown = BayResult::blocked(Reason::MergeConflict)
            .with_change(record.id.clone())
            .with_detail(json!({
                "conflicts": paths,
                "trunk": trunk,
                "base": old_base,
                "view": repo.view_path(&record.id).display().to_string(),
                "next": "the view is on main now, with conflict markers in the listed paths: \
                    main's text is under <<<<<<<, yours is above >>>>>>>; resolve them there, \
                    then bay merge",
            }));
        shown.next = Some(IN_THE_VIEW.to_owned());
        return Ok(Err(shown));
    }
    trunk.clone_into(&mut record.base);
    trunk.clone_into(&mut record.observed_remote);
    view::set_next(repo, &record.id, &rebased)?;
    chain
        .append(head, record, &rebased, "resume: trunk moved")
        .map_err(|error| error.message())?;
    view::set_draft(repo, &record.id, &rebased)?;
    Ok(Ok(changed))
}

/// How [`move_onto_main`] ended. Only `Yes` moved a file.
enum Moved {
    Yes,
    /// Files Git does not track stand where main adds one.
    InTheWay(Vec<String>),
    /// A file main changes was written since the view was saved.
    ChangedSince,
    /// G1425: files main changes that hold edits under `git update-index --assume-unchanged`.
    Unseen(Vec<String>),
}

/// G1403: moves the view at `path`, saved as commit `draft`, onto commit `rebased`, and writes over
/// no file: neither one changed since, nor one Git does not track, which no draft holds.
fn move_onto_main(path: &Path, draft: &str, rebased: &str) -> Result<Moved, String> {
    // Looked for here: in a sparse view, Git 2.56 writes over such a file despite the flag below.
    let files = crate::behind::in_the_way((&Git::new(path), path), draft, rebased, None)?;
    if !files.is_empty() {
        return Ok(Moved::InTheWay(files));
    }
    let writes = Git::new(path).fetching().writing_tree();
    // The index holds `draft`, so from there the files, the index and `HEAD` move in one command.
    writes
        .run(&["update-ref", "--no-deref", "HEAD", draft])
        .map_err(|error| error.message())?;
    let args = [
        "checkout",
        "-q",
        "--detach",
        "--no-overwrite-ignore",
        rebased,
    ];
    let (code, _, said) = writes.run_status(&args).map_err(|error| error.message())?;
    if code == 0 {
        return Ok(Moved::Yes);
    }
    if said.contains("Your local changes to the following files") || said.contains("not uptodate") {
        // Git tags such a file with a small letter.
        let tagged = writes
            .run(&["ls-files", "-v", "-z"])
            .map_err(|error| error.message())?;
        // One form of the message lists the files, the other names one in its sentence.
        let names = |file: &str| {
            said.lines()
                .any(|line| line.strip_prefix('\t') == Some(file))
                || said.contains(&format!("Entry '{file}' not uptodate"))
        };
        let unseen: Vec<String> = tagged
            .split('\0')
            .filter(|row| row.starts_with(|tag: char| tag.is_ascii_lowercase()))
            .filter_map(|row| row.get(2..))
            .filter(|file| names(file))
            .map(str::to_owned)
            .collect();
        return Ok(if unseen.is_empty() {
            Moved::ChangedSince
        } else {
            Moved::Unseen(unseen)
        });
    }
    let files: Vec<String> = said
        .lines()
        .filter_map(|line| line.strip_prefix('\t').map(str::to_owned))
        .collect();
    if files.is_empty() {
        return Err(format!("git checkout of main failed: {said}"));
    }
    Ok(Moved::InTheWay(files))
}

/// G1041: in a test build, `BAY_TEST_REFRESH_WRITE` names a file of the view that is made or gets
/// one more line right before the idle wait's refresh freezes the view again: a write that reached the view
/// during the refresh. A release build never reads it.
fn test_write_during_refresh(view: &Path) {
    use std::io::Write as _;
    if !crate::version::TEST_HOOKS {
        return;
    }
    let Some(name) = std::env::var_os("BAY_TEST_REFRESH_WRITE") else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(view.join(name))
    {
        let _ = writeln!(file, "written during the refresh");
    }
}

/// The newest draft of change `id` ([`Chain::newest_draft`]).
fn newest_draft(chain: &Chain, id: &str) -> Result<String, String> {
    chain.newest_draft(id).map_err(|error| error.message())
}

/// `after` in the order given, each change once.
fn dedup(after: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for change in after {
        if !out.contains(change) {
            out.push(change.clone());
        }
    }
    out
}

/// The agent's signer when the repository has a key registry: this machine's agent
/// key under the actor's name. Without a registry, or under `[policy] signing = "approvals"`
/// (N-21), bay runs unsigned.
pub(crate) fn agent_signer(repo: &Repo, actor: &str) -> Result<Option<Signer>, String> {
    repo.fetch_registry();
    if Registry::current(&repo.git)?
        .as_ref()
        .is_none_or(|registry| !registry.signs_all())
    {
        return Ok(None);
    }
    let key = Keys::load(&repo.git).agent.ok_or(
        "the repository has a key registry and this machine has no agent key (git config bay.agentKey)",
    )?;
    Ok(Some(Signer {
        key,
        name: actor.to_owned(),
    }))
}

/// Pushes the change chain. A chain only appends, so this is a fast-forward; a refusal or an
/// unreachable remote leaves the chain local and is reported, never forced.
fn push_change(repo: &Repo, id: &str) -> bool {
    let name = change_ref(id);
    repo.git
        .run(&["push", "-q", repo.remote(), &format!("{name}:{name}")])
        .is_ok()
}
