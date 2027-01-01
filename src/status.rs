//! `bay status`: current state, derived on read.
//!
//! "Landed" comes from trunk, never from the chain alone: a change whose publication is on
//! trunk is landed even when its chain was not updated before a crash. Built here: one change
//! or every local change, with freshness, and each change's named inputs judged at trunk:
//! `invalidated` while trunk requires a version it has not observed, `repairing`
//! while no candidate is validated under an observed one. Leftovers (G41) are a later item.
//! `bay status` also fetches the remote's `refs/bay/live/*` and records that fetch, from which
//! `--all` reads the fleet map ([`crate::fleet`], G23), failing closed without it (G49).
//! Completion is reported per dimension, `running` and `effective` from counted runtime
//! records ([`crate::runtime`]), with the selected profile's verdict ([`crate::completion`]).
//! After a fetch it accepts and acks this actor's talks ([`crate::talk::receive`]), and
//! says so in `detail.talk_accept`. Trunk commits that did not land through bay (merges and
//! pushes outside it) are named and counted under `detail.unattributed`
//! ([`crate::unattributed`], G85). With operations queued and no fresh executor presence on
//! record (`crate::presence`, G67), `detail.warnings` names `no_live_executor`. N-20: each merge
//! outside bay in the red window that pushed bay landings off trunk's first-parent line is named
//! there as `trunk_not_linear` ([`crate::trunkline`]). G309: `detail.flow` names the flow of
//! work, live changes by actor beside the WIP limit, landings, cycle time, the oldest live change
//! and the changes waiting for an approval, derived from the chains on read ([`crate::flow`]).

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::change::{CHANGES_PREFIX, Chain, ChangeRecord, change_ref};
use crate::clock::now_rfc3339;
use crate::completion::{self, Dimension, Need};
use crate::evidence::{self, EvidenceRecord};
use crate::inputs::Probe;
use crate::publish::{scan, scan_many};
use crate::receipts::{self, Receipt};
use crate::repo::Repo;
use crate::result::{BayResult, Freshness, Reason};
use crate::runtime::Confirmed;
use crate::sweep::{self, Swept};
use crate::sweeper::Answer;
use crate::view;

/// G619: how long, in seconds, a status read waits for the remote by default before it answers
/// from the store ([`fetch_swept`]). The local read after it is not bounded by it: on a store of
/// 3,490 chains, at load 63-80 on 14 cores, a read served from a sweep took 4.5-7.9 s in all
/// before G624 cut its git work (2026-11-01). After it, the same read used 3.2-3.4 s of CPU
/// against 3.75-3.9 s; its wall time, at load 59-75, stayed in the noise (3.5-8.1 s).
pub const STATUS_DEADLINE_S: u64 = 3;

/// The deadline of a read that names none: [`STATUS_DEADLINE_S`], or in a test build
/// `BAY_TEST_STATUS_DEADLINE_S`.
#[must_use]
pub fn default_deadline() -> Duration {
    Duration::from_secs(
        std::env::var("BAY_TEST_STATUS_DEADLINE_S")
            .ok()
            .filter(|_| TEST_HOOKS)
            .and_then(|text| text.parse().ok())
            .unwrap_or(STATUS_DEADLINE_S),
    )
}

/// `bay status [change]`, waiting for the remote at most `deadline` from now (G619).
#[must_use]
pub fn status(dir: &Path, change: Option<&str>, deadline: Duration) -> BayResult {
    if deadline.is_zero() {
        crate::sweeper::only_looks();
    }
    if deadline.is_zero()
        && let Some(mut saved) = from_store(dir, change)
    {
        trim_outside_own_checkout(dir, change, &mut saved);
        return saved;
    }
    if change.is_none()
        && !crate::saved::refreshing()
        && let Some(mut saved) = saved_listing(dir, deadline)
    {
        unchanged(dir, change, &mut saved);
        trim_outside_own_checkout(dir, change, &mut saved);
        return saved;
    }
    let Some(_turn) = refresh_turn(dir, change) else {
        return BayResult::ok(json!({"read_again": null}));
    };
    let mut result = run(dir, change, deadline).unwrap_or_else(BayResult::failed);
    // G971: a read that left before its listing leaves the listing to its sweep.
    crate::sweeper::listing_saved_here(false);
    crate::saved::refreshed(dir, change);
    unchanged(dir, change, &mut result);
    trim_outside_own_checkout(dir, change, &mut result);
    result
}

/// G962 (2026-11-28; measured on a 13.6 KB listing read in a linked
/// worktree: flakes 3.5 KB, targets 1.7 KB): a listing read in a linked worktree, not in its
/// store's own checkout, keeps of the flake rows the ones that flaked, and of each promotion
/// target its decision (`name`, `from`, `lag`, `promotable.commit`). `detail.trimmed` counts
/// what it left out and names the checkout that shows it whole. An agent there reads the listing
/// for its own changes, every time. A view's read is of one change and shows neither (G748);
/// `flow` stays whole everywhere, as a panel reads it in a linked worktree.
fn trim_outside_own_checkout(dir: &Path, change: Option<&str>, result: &mut BayResult) {
    if change.is_some() || crate::saved::own_checkout(dir).is_some() {
        return;
    }
    // A failed read's detail may be no listing at all: only its own sections are trimmed.
    let (Some((_, common)), Some(detail)) = (
        crate::saved::checkout(dir),
        result.detail.as_mut().and_then(Value::as_object_mut),
    ) else {
        return;
    };
    let mut quiet = 0;
    if let Some(rows) = detail.get_mut("flakes").and_then(Value::as_array_mut) {
        let before = rows.len();
        rows.retain(|row| row["flaky"].as_u64().is_some_and(|flaky| flaky > 0));
        quiet = before - rows.len();
    }
    let mut targets = 0;
    if let Some(rows) = detail.get_mut("targets").and_then(Value::as_array_mut) {
        for row in rows.iter_mut().filter(|row| row.get("unread").is_none()) {
            targets += 1;
            *row = json!({
                "name": row["name"],
                "from": row["from"],
                "lag": row["lag"],
                "promotable": {"commit": row["promotable"]["commit"]},
            });
        }
    }
    if quiet == 0 && targets == 0 {
        return;
    }
    let whole_in = common
        .parent()
        .filter(|_| common.file_name() == Some(std::ffi::OsStr::new(".git")));
    detail.insert(
        "trimmed".to_owned(),
        json!({
            "flakes_quiet": quiet,
            "targets": targets,
            "whole_in": whole_in.map(|root| root.display().to_string()),
        }),
    );
}

/// The file in a session's state that keeps what its last status reads found (G776).
const READS_FILE: &str = "status-reads.json";

/// G776 (a measurement, 2026-11-17: 61 agent sessions read `bay status` 12,452 times in a day, a
/// median of 315 each, most of them finding what the read before had found): a read whose
/// changes stand as the session's earlier read of the same thing found them names how long,
/// in `detail.unchanged_s`, and the change a wait in one call would watch, in
/// `detail.wait_with`. The session is `BAY_SESSION`, which bay's hook gives each command of an
/// agent's session; a read with none, or in the background read again, is not judged.
fn unchanged(dir: &Path, change: Option<&str>, result: &mut BayResult) {
    if result.decision != crate::result::Decision::Ok || crate::saved::refreshing() {
        return;
    }
    let Ok(session) = std::env::var("BAY_SESSION") else {
        return;
    };
    let safe = !session.is_empty()
        && session.len() <= 128
        && session
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    let (Some((_, common)), Some(detail), true) =
        (crate::saved::checkout(dir), result.detail.as_mut(), safe)
    else {
        return;
    };
    let path = common
        .join("bay")
        .join("session-state")
        .join(&session)
        .join(READS_FILE);
    let mut reads: serde_json::Map<String, Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let key = change.unwrap_or("").to_owned();
    // G1374 (0.7.188, seen 2026-12-28): a look at an actor named its key as the change to wait with
    // (`bay merge --actor=NAME --wait=3600`, no command), and called its answer unchanged after the
    // actor answered a talk. It names no wait, since its changes are the actor's, and its talks count.
    let look = change.is_some_and(crate::saved::is_actor_key);
    let print = if look {
        json!([standing_of(detail), talks_of(detail)])
    } else {
        standing_of(detail)
    };
    let now = crate::live::unix_now();
    match reads.get(&key) {
        Some(earlier) if earlier["print"] == print => {
            let since = now.saturating_sub(earlier["at"].as_u64().unwrap_or(now));
            detail["unchanged_s"] = json!(since);
            if !look && let Some(wait) = change.map(str::to_owned).or_else(|| one_under_way(detail))
            {
                detail["wait_with"] = json!(wait);
            }
        }
        _ => {
            reads.insert(key, json!({"print": print, "at": now}));
            if let Some(parent) = path.parent()
                && std::fs::create_dir_all(parent).is_ok()
            {
                let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
                if std::fs::write(&tmp, Value::Object(reads).to_string()).is_ok() {
                    let _ = crate::durable::rename(&tmp, &path);
                }
            }
        }
    }
}

/// What a look at an actor shows of its talks: the ones it owes, and where each open one stands.
fn talks_of(detail: &Value) -> Value {
    let open: Vec<Value> = detail["talks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|talk| json!([talk["talk"], talk["standing"], talk["owes"]]))
        .collect();
    json!([detail["talks_owed"], open])
}

/// What a reader of `detail` acts on, of each change it names: its state and its operation's
/// id, state, outcome, tries and place in line. Times and ages, which move every second, are
/// not part of it.
fn standing_of(detail: &Value) -> Value {
    detail["changes"]
        .as_array()
        .map(|changes| {
            changes
                .iter()
                .map(|row| {
                    let op = &row["operation"];
                    json!([
                        row["change"],
                        row["state"],
                        op["op_id"],
                        op["state"],
                        op["outcome"],
                        op["attempts"],
                        op["line"]["place"],
                        op["conflict"].is_null(),
                    ])
                })
                .collect::<Vec<_>>()
        })
        .map_or(Value::Null, Value::from)
}

/// The one change of `detail` whose operation is under way, when it names exactly one.
fn one_under_way(detail: &Value) -> Option<String> {
    let under_way: Vec<&str> = detail["changes"]
        .as_array()?
        .iter()
        .filter(|row| {
            matches!(
                row["operation"]["state"].as_str(),
                Some("submitted" | "admitted" | "running" | "checked")
            )
        })
        .filter_map(|row| row["change"].as_str())
        .collect();
    (under_way.len() == 1).then(|| under_way[0].to_owned())
}

/// G778: a read that may wait for nothing answers with what this machine last saved for it, its
/// age named, and has it read again in the background once it is a few seconds old; `None` when
/// nothing was saved for it, or in the read again itself.
#[must_use]
pub fn from_store(dir: &Path, change: Option<&str>) -> Option<BayResult> {
    if crate::saved::refreshing() {
        return None;
    }
    let (mut saved, old) = crate::saved::from_store(dir, change)?;
    let again = old.then(|| crate::saved::refresh(dir, change)).flatten();
    unchanged(dir, change, &mut saved);
    // G1349: who reads it again, so a program that reads often can wait for its end.
    if let (Some(pid), Some(detail)) = (again, saved.detail.as_mut()) {
        detail["read_again"] = json!({"pid": pid});
    }
    Some(saved)
}

/// G714: the listing at `dir` from its saved answer, when the store stands as it was built from
/// ([`crate::saved`]) and the read would wait for no sweep: inside the last sweep's window, or past
/// it when that sweep took longer than `deadline` (G710). `None` when it must be read.
#[must_use]
pub fn saved_listing(dir: &Path, deadline: Duration) -> Option<BayResult> {
    let (_, common) = crate::saved::own_checkout(dir)?;
    let open = sweep::open_by_time(&common, crate::live::unix_now());
    if !open && sweep::last_took(&common).is_none_or(|took| Duration::from_secs(took) <= deadline) {
        return None;
    }
    let mut saved = crate::saved::answer(dir)?;
    if !open {
        stale_saved(dir, &common, &mut saved);
    }
    Some(saved)
}

/// A saved answer served past its sweep's window: it starts the sweep and leaves it running, as a
/// read past its deadline does (G710), and says how old the answer's view of the remote is
/// (`stale_read`), and since when the remote has not answered (G684).
fn stale_saved(dir: &Path, common: &Path, saved: &mut BayResult) {
    let sweep = crate::sweeper::leave_running(dir);
    let Some(detail) = saved.detail.as_mut() else {
        return;
    };
    let mut warning = json!({
        "code": "stale_read",
        "fetched_at": detail["fetched_at"],
        "stale_s": detail["stale_s"],
        "waited_ms": 0,
        "sweep": sweep,
        "note": STALE_NOTE,
    });
    if let Some(unreached) = sweep::last_unreached(common) {
        warning["note"] = json!(UNREACHED_NOTE);
        warning["unreached"] = json!({"since": unreached["since"], "why": unreached["why"]});
    }
    let mut warnings: Vec<Value> = detail["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row["code"] != "stale_read")
        .collect();
    warnings.insert(0, warning);
    detail["warnings"] = Value::from(warnings);
}

/// The note of a `stale_read` warning.
const STALE_NOTE: &str = "the remote sweep had not ended by this read's deadline: this is the store as the last sweep left it; the sweep runs on, and a read after it ends shows what it brought";

/// The note of a `stale_read` warning when the remote has not answered the store's sweeps (G684).
const UNREACHED_NOTE: &str = "the remote has not answered this store's sweeps: this is the store as the last sweep that reached it left it; a read once the remote answers shows what changed";

/// What a cached read says instead of a fetch time: it never synchronized.
pub const CACHED: &str = "local cache (not fetched by this read)";

/// The state of the local changes `select` picks, read from this repository's own refs only
/// ("Local caches and cursors are allowed; status shows its last
/// synchronization point"). Used by the agent hook, where latency is a measured interface: it
/// pushes no receipt, fetches nothing, and writes no view journal (leftovers are not read).
/// The trunk it judges against is the remote-tracking ref, the last synchronization point,
/// and `freshness.fetched_at` says it was not fetched. `select` sees each change's id and
/// record before any trunk scan, so changes it drops cost one chain read.
///
/// # Errors
///
/// No repository, no tracking ref of the remote trunk, or a git fault.
pub fn cached(
    repo: &Repo,
    select: &dyn Fn(&str, &ChangeRecord) -> bool,
) -> Result<BayResult, String> {
    cached_with(repo, select, false)
}

/// [`cached`], each live row with when it is on main (`eta`) when `estimates` asks for it: a
/// hook, which reads in a bounded time, does not.
fn cached_with(
    repo: &Repo,
    select: &dyn Fn(&str, &ChangeRecord) -> bool,
    estimates: bool,
) -> Result<BayResult, String> {
    let trunk = repo
        .git
        .run(&["rev-parse", "--verify", &repo.trunk_tracking_ref()])
        .map_err(|error| error.message())?;
    let pending = receipts::pending(repo);
    // W5: every chain in one batch (G200b), never one read per change.
    let chains = Chain::new(&repo.git)
        .read_all()
        .map_err(|error| error.message())?;
    let shared = Shared {
        estimates,
        ..Shared::at(&trunk)
    };
    let mut changes = Vec::new();
    for held in chains {
        let (id, record) = (held.id.as_str(), held.record);
        if !select(id, &record) {
            continue;
        }
        let unsynced: Vec<&Receipt> = pending
            .iter()
            .map(|(_, receipt)| receipt)
            .filter(|receipt| receipt.change == id)
            .collect();
        changes.push(describe(
            repo,
            &record,
            &trunk,
            &unsynced,
            &Read::Cached,
            &shared,
        )?);
    }
    let mut result = BayResult::ok(json!({"changes": changes, "trunk": trunk}));
    result.freshness = Some(Freshness {
        trunk,
        fetched_at: CACHED.to_owned(),
    });
    Ok(result)
}

/// `bay status --actor <name>` (G1350): the live changes and the open talks of `actor`, for a reader
/// that is not it. It answers from this machine's copies alone, as `bay status --all` does: it
/// fetches nothing, accepts no talk of either actor and saves no listing, so a panel or a
/// watching tool can look at an agent and act for nobody. At most [`LISTED`] changes are described, the rest
/// named. A name that no change and no open talk here holds is warned of (`actor_unseen`): an empty
/// answer for a mistyped name must not read as an agent with no work. G1369 (a panel, 2026-12-28:
/// it could not move to this read without them): each live row has its `eta` and `red_on_paths`, and
/// the answer the `talks_owed` of `actor` and how old the copies are (`fetched_at`, `stale_s`).
///
/// G1372 (a measurement, 2026-12-28: 2.6-3.3 s with 2 s of CPU a read, for each of a panel's agents
/// every 30 s, where `--deadline 0` took 0.02 s): a read that waits for nothing (`at_once`) answers
/// with what any reader here last had saved for `actor`, and has it read again behind it (G778).
#[must_use]
pub fn of_actor(dir: &Path, actor: &str, at_once: bool) -> BayResult {
    let key = crate::saved::actor_key(actor);
    if at_once && let Some(saved) = from_store(dir, Some(&key)) {
        return saved;
    }
    let Some(_turn) = refresh_turn(dir, Some(&key)) else {
        return BayResult::ok(json!({"read_again": null}));
    };
    let before = crate::saved::Before::of(dir, Some(&key), false);
    let result = read_of_actor(dir, actor).unwrap_or_else(BayResult::failed);
    // G1375 (a panel, 2026-12-28: 5 of the 9 people it shows have no work on the machine, and each
    // look at one cost 1.8-2.1 s): the answer for a name nothing here holds is kept too, with its
    // `actor_unseen` warning. A read that failed is not.
    if let Some(before) = before
        && result.decision == crate::result::Decision::Ok
    {
        before.save(&result, true);
    }
    crate::saved::refreshed(dir, Some(&key));
    result
}

/// G1349: the turn of a read of `change` at `dir`; `None` when a read again got none, which then
/// builds nothing.
fn refresh_turn(dir: &Path, change: Option<&str>) -> Option<crate::saved::Turn> {
    let turn = crate::saved::turn(dir, change);
    if turn.is_none() {
        crate::saved::refreshed(dir, change);
    }
    turn
}

fn read_of_actor(dir: &Path, actor: &str) -> Result<BayResult, String> {
    let _kept = crate::git::ref_reads_kept();
    let repo = match Repo::open_with(dir, crate::repo::Fetch::Never) {
        Ok(repo) => repo,
        Err(error) => return Ok(error.into_result()),
    };
    let live: std::collections::BTreeSet<String> = live_ids(&repo)?.into_iter().collect();
    let seen = std::cell::Cell::new(false);
    let picked = std::cell::Cell::new(0_usize);
    let more = std::cell::RefCell::new(Vec::new());
    let select = |id: &str, record: &ChangeRecord| {
        if record.actor.name != actor {
            return false;
        }
        seen.set(true);
        if !live.contains(id) {
            return false;
        }
        if picked.get() >= LISTED {
            more.borrow_mut().push(id.to_owned());
            return false;
        }
        picked.set(picked.get() + 1);
        true
    };
    let mut result = cached_with(&repo, &select, true)?;
    let talks = talk_rows_of(&repo, actor);
    // G1369: how old the copies are, by the store's last sweep, as a read that could not fetch says.
    let (view_at, view_unix) = sweep::last(&repo.common_dir).unzip();
    let unseen = !seen.get() && talks.as_array().is_some_and(Vec::is_empty);
    if let Some(detail) = result.detail.as_mut() {
        detail["actor"] = json!(actor);
        if let Some(trunk) = detail["trunk"].as_str().map(str::to_owned)
            && let Some(changes) = detail["changes"].as_array_mut()
        {
            red_on_paths(&repo, &trunk, changes);
        }
        detail["talks_owed"] = talks_owed_by(actor, &talks);
        detail["fetched_at"] = json!(view_at);
        detail["stale_s"] =
            json!(view_unix.map(|unix| crate::live::unix_now().saturating_sub(unix)));
        detail["more_changes"] = more_changes(&more.borrow());
        detail["talks"] = talks;
        detail["warnings"] = if unseen {
            json!([{
                "code": "actor_unseen",
                "note": "no change and no open talk on this machine names this actor: check the name",
            }])
        } else {
            json!([])
        };
    }
    Ok(result)
}

/// Fetches the remote trunk; returns trunk's tip and the time of the trunk fetch, taken before
/// any other fetch so it never overstates trunk's freshness. Offline, the tracking ref is the
/// trunk and there is no fetch time.
fn synchronize(repo: &Repo) -> Result<(String, Option<String>), String> {
    match repo.fetch_trunk() {
        Ok(trunk) => Ok((trunk, Some(now_rfc3339()))),
        Err(_) => Ok((
            repo.git
                .run(&["rev-parse", "--verify", &repo.trunk_tracking_ref()])
                .map_err(|error| error.message())?,
            None,
        )),
    }
}

/// Reads each change of `ids` fresh from the remote ([`Repo::remote_chain`]): a fast-forward
/// brings what an executor recorded elsewhere, a retention cut replaces the local chain, and
/// local work the remote lacks is kept (G289).
fn refresh_chains(repo: &Repo, chain: &Chain, ids: &[String]) -> Result<(), String> {
    for id in ids {
        // Local work the remote lacks was pushed by the sync above, or is kept here.
        let _ = repo.remote_chain(id);
        // A change named here but not local is read from the remote.
        if chain.head(id).map_err(|error| error.message())?.is_none()
            && let Err(error) = repo.fetch_refs(&[change_ref(id)])
            // G921: a change whose chain moved into its shard index reads from the record kept
            // there.
            && crate::compact::remote_kept(repo, id)?.is_none()
        {
            return Err(format!(
                "change {id} is not here or on the remote: {}",
                error.message()
            ));
        }
    }
    Ok(())
}

/// The changes a status read names, their chains refreshed from the remote: the one named, or
/// every live one this repository holds (the 0.5.3 status patch, owner 2026-10-25). An ended
/// change (merged, abandoned, superseded, no effect) never comes back, so its record here is
/// final, and `bay status <change>` still reads it whole. A listing refreshes in one fetch.
fn listed(repo: &Repo, chain: &Chain, named: Option<String>) -> Result<Vec<String>, String> {
    if let Some(id) = named {
        let ids = vec![id];
        refresh_chains(repo, chain, &ids)?;
        return Ok(ids);
    }
    let ids = live_ids(repo)?;
    let _ = repo.remote_chains(&ids);
    Ok(ids)
}

/// Every change this repository holds that has not ended.
///
/// G708 (seen 2026-11-13: a status listing named five changes whose own reads said
/// they were on main): ended is [`crate::overlap::counts_live`]'s rule, which also reads a
/// published operation, a landed marker and a refusal as already merged, not the chain's state
/// alone.
fn live_ids(repo: &Repo) -> Result<Vec<String>, String> {
    // W5: every chain's record in one batch (G200b); a chain it cannot read stays listed.
    let (chains, landed) = crate::overlap::read_chains(repo)?;
    let ended_here: std::collections::BTreeSet<String> = chains
        .into_iter()
        .filter(|held| !crate::overlap::counts_live(held, &landed))
        .map(|held| held.id)
        .collect();
    Ok(repo
        .git
        .run(&["for-each-ref", "--format=%(refname)", CHANGES_PREFIX])
        .map_err(|error| error.message())?
        .lines()
        .map(|name| name.trim_start_matches(CHANGES_PREFIX).to_owned())
        .filter(|id| !ended_here.contains(id))
        .collect())
}

/// G615: [`listed`] from what a sweep found: each chain of the changes the read names moves by
/// [`Repo::remote_chain`]'s rule, and only a chain that moved is touched. A fast-forward, and a
/// chain this store lacks, move by compare-and-swap in one transaction; a chain the remote's is
/// not a fast-forward of (local work ahead, a chain apart, a retention cut) is settled as one git
/// refused; one the remote lacks is kept. Every other chain this store holds that the sweep moved
/// moves by the same rule ([`settle_held`], G849).
fn settle_listed(
    repo: &Repo,
    chain: &Chain,
    named: Option<String>,
    swept: &Swept,
) -> Result<Vec<String>, String> {
    let is_named = named.is_some();
    // G619: every sweep settles every live chain, so each one serves the reads in its window.
    let mut settled = live_ids(repo)?;
    let ids = match named {
        Some(id) => {
            if !settled.contains(&id) {
                settled.push(id.clone());
            }
            vec![id]
        }
        None => settled.clone(),
    };
    let mut updates = Vec::new();
    for id in &settled {
        let name = change_ref(id);
        let Some(found) = swept.moves.get(&name) else {
            continue;
        };
        match (found.flag, found.new.as_deref()) {
            (' ' | '*', Some(_)) => updates.push((name, found.old.clone(), found.new.clone())),
            ('+', Some(new)) => {
                let _ = repo.settle_chain(id, new);
            }
            _ => {}
        }
    }
    updates.extend(settle_held(repo, swept, &settled));
    sweep::apply(&repo.git, &updates);
    // A change named here but not local is read from the remote, which must hold it, or, G921,
    // from the record the remote's shard index of its chain keeps: one shard, read only then.
    if let [id] = ids.as_slice()
        && is_named
        && !swept.moves.contains_key(&change_ref(id))
        && chain.head(id).map_err(|error| error.message())?.is_none()
        && crate::compact::remote_kept(repo, id)?.is_none()
    {
        return Err(format!(
            "change {id} is not here or on the remote: the remote holds no {}",
            change_ref(id)
        ));
    }
    Ok(ids)
}

/// G849 (seen 2026-11-21: in a store no runner worked from, each sweep took about
/// 80 s and brought about 148 MB, the same objects each time: the chains of 1315 ended changes
/// that a runner on another machine had cut by retention). A sweep fetches every chain the remote
/// moved, but moved only the chains of live changes, so the cut of an ended one was brought,
/// never kept, and brought again by the next sweep. Each other chain this store holds now moves by
/// [`Repo::settle_chain`]'s rule as well: a fast-forward, and a retention cut of that change (its
/// records read in one batch), in the listing's one transaction; any other forced move as
/// `settle_chain` settles it. A chain this store lacks is left to [`requested_chains`].
fn settle_held(repo: &Repo, swept: &Swept, settled: &[String]) -> Vec<sweep::Update> {
    let working: std::collections::BTreeSet<&str> = settled.iter().map(String::as_str).collect();
    let mut updates = Vec::new();
    let mut forced = Vec::new();
    for (name, found) in swept.under(CHANGES_PREFIX) {
        let Some(id) = name.strip_prefix(CHANGES_PREFIX) else {
            continue;
        };
        if working.contains(id) {
            continue;
        }
        match (found.flag, found.old.as_deref(), found.new.as_deref()) {
            (' ', Some(_), Some(_)) => {
                updates.push((name.to_owned(), found.old.clone(), found.new.clone()));
            }
            ('+', Some(old), Some(new)) => forced.push((id, old, new)),
            _ => {}
        }
    }
    if forced.is_empty() {
        return updates;
    }
    let heads: Vec<&str> = forced.iter().map(|(_, _, new)| *new).collect();
    let records = Chain::new(&repo.git).records_at(&heads).unwrap_or_default();
    for (at, (id, old, new)) in forced.into_iter().enumerate() {
        match records.get(at) {
            // G1427: with a view here, [`Repo::settle_chain`] sets the chain aside: its drafts say
            // what that view changed.
            Some(Some(record))
                if record.retention_cut
                    && record.id == id
                    && crate::view::held(repo, id).is_empty() =>
            {
                updates.push((change_ref(id), Some(old.to_owned()), Some(new.to_owned())));
            }
            _ => {
                let _ = repo.settle_chain(id, new);
            }
        }
    }
    updates
}

/// How many changes, and how many views, a listing describes; the rest are named in
/// `more_changes` and `more_leftovers`.
const LISTED: usize = 20;

/// The changes or views a listing names but does not describe: how many, the first LISTED ids,
/// and how to read one. `null` when none is left out.
fn more_changes(more: &[String]) -> Value {
    if more.is_empty() {
        return Value::Null;
    }
    json!({
        "count": more.len(),
        "ids": more.iter().take(LISTED).collect::<Vec<_>>(),
        "read": "bay status <change>",
    })
}

/// Whether a change in `state` has ended for good.
pub(crate) const fn ended(state: crate::change::ChangeState) -> bool {
    use crate::change::ChangeState;
    matches!(
        state,
        ChangeState::Landed
            | ChangeState::Abandoned
            | ChangeState::Superseded
            | ChangeState::NoEffect
    )
}

/// The changes shown and every other section of a status of `ids` at `trunk`.
fn read_sections(
    repo: &Repo,
    trunk: &str,
    ids: &[String],
    named: bool,
    view: Option<&str>,
    targets_fetched: bool,
    read: &Read,
) -> (Result<Shown, String>, Sections) {
    let me = crate::change::current_actor(&repo.common_dir)
        .ok()
        .map(|actor| actor.name);
    let me = me.as_deref();
    // G616 (seen 2026-10-31: after its one round trip a status spent about 6 s
    // reading this store, each section after the one before): every section only reads this
    // store, so each runs beside the others, and the read costs about its longest section.
    // G748 (seen 2026-11-16: about twenty agents at a time polled `bay status
    // <change>` in loops on a box at load 108, and each read built every section of a listing
    // for its one change, while the line it waited on starved for CPU): a read of one change
    // builds its row, its view's leftovers, main's red, its hold and the reader's talks, and none
    // of the fleet's
    // sections, which a listing alone shows: each reads `null`, not read here, never an empty
    // list that would say there is none.
    let one = named && ids.len() == 1;
    let fleet = move |section: fn() -> Value, build: &dyn Fn() -> Value| {
        if one { section() } else { build() }
    };
    std::thread::scope(|scope| {
        let leftovers =
            scope.spawn(move || timed("leftovers", || leftovers(repo, trunk, view, me)));
        let quarantines = scope.spawn(move || {
            timed("quarantines", || {
                fleet(|| Value::Null, &|| quarantines(repo, trunk))
            })
        });
        let flakes = scope.spawn(move || {
            timed("flakes", || {
                fleet(|| Value::Null, &|| flake_rows(repo, trunk, read))
            })
        });
        let red_now = scope.spawn(move || timed("red", || red_rows(repo, trunk)));
        let targets = scope.spawn(move || {
            timed("targets", || {
                fleet(|| Value::Null, &|| {
                    target_rows(repo, trunk, targets_fetched, read)
                })
            })
        });
        // G309: the flow of work, derived on read from the chains this repository holds.
        let flow = scope.spawn(move || {
            timed("flow", || {
                fleet(|| Value::Null, &|| {
                    crate::flow::flow(repo, trunk).unwrap_or_else(|why| json!({"unread": why}))
                })
            })
        });
        // G1028: how far the hosted remote lags the origin's trunk, as the origin published it.
        let origin = scope.spawn(move || {
            timed("origin", || {
                fleet(|| Value::Null, &|| origin_lag(repo, trunk))
            })
        });
        // The reader's own talks: a read in a view names what it owes as a listing does.
        let talks = scope.spawn(move || timed("talks", || talk_rows(repo)));
        let unattributed = scope.spawn(move || {
            timed("unattributed", || {
                fleet(|| Value::Null, &|| unattributed_rows(repo, trunk))
            })
        });
        // N-8: a held trunk is named, with where the hold comes from, its reason and its end.
        let hold = scope.spawn(move || timed("hold", || crate::hold::held(repo, trunk)));
        // N-20: each outside merge in the red window that pushed bay landings off the line.
        let not_linear = scope.spawn(move || {
            timed("not_linear", || {
                if one {
                    Vec::new()
                } else {
                    not_linear(&repo.git, trunk)
                }
            })
        });
        // R11: delivery that fails is never silent.
        let wake_failing = scope.spawn(move || {
            timed("wake_failing", || {
                if one {
                    None
                } else {
                    crate::log::wake_failing(&repo.git)
                }
            })
        });
        let shown = timed("shown_changes", || {
            shown_changes(repo, ids, named, me, trunk, read)
        });
        let runner = timed("runner_warnings", || {
            shown.as_ref().map_or_else(
                |_| Vec::new(),
                |shown| crate::presence::runner_warnings(repo, shown.queued, trunk),
            )
        });
        let sections = Sections {
            runner,
            leftovers: joined(leftovers),
            quarantines: joined(quarantines),
            flakes: joined(flakes),
            red: joined(red_now),
            targets: joined(targets),
            flow: joined(flow),
            origin: joined(origin),
            talks: joined(talks),
            unattributed: joined(unattributed),
            hold: joined(hold),
            not_linear: joined(not_linear),
            wake_failing: joined(wake_failing),
        };
        (shown, sections)
    })
}

/// In a test build, `BAY_TEST_SECTION_TRACE` names a file that each timed part of a listing
/// appends one line to: its name and its milliseconds.
fn timed<T>(name: &str, part: impl FnOnce() -> T) -> T {
    let began = Instant::now();
    let out = part();
    section_line(name, began);
    out
}

/// One line of `BAY_TEST_SECTION_TRACE`: `name` and the milliseconds since `began`.
fn section_line(name: &str, began: Instant) {
    if let Some(file) = std::env::var_os("BAY_TEST_SECTION_TRACE").filter(|_| TEST_HOOKS) {
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
        {
            // One write a line: two processes append to one file.
            let line = format!("{name} {}\n", began.elapsed().as_millis());
            let _ = file.write_all(line.as_bytes());
        }
    }
}

/// The changes a listing describes and the ids it only names, and how many operations wait.
struct Shown {
    changes: Vec<Value>,
    more: Vec<String>,
    queued: usize,
}

/// What [`run`] reads beside the changes it describes (G616), each section on its own thread.
struct Sections {
    runner: Vec<Value>,
    leftovers: Result<(Vec<Value>, Vec<String>), String>,
    quarantines: Value,
    flakes: Value,
    red: (Value, Value),
    targets: Value,
    flow: Value,
    origin: Value,
    talks: Value,
    unattributed: Value,
    hold: Option<crate::hold::Hold>,
    not_linear: Vec<Value>,
    wake_failing: Option<Value>,
}

/// G1028: `detail.origin`: the trunk's lag (`main`) as the store's origin published it, `trunk`
/// the trunk this read holds; `unread` when the store names an origin but holds no record; null
/// when it names none and holds none.
fn origin_lag(repo: &Repo, trunk: &str) -> Value {
    match crate::origin::published_lag(&repo.git, trunk, crate::live::unix_now()) {
        Some(main) => json!({"main": main}),
        None if repo.config.origin.is_some() => json!({
            "unread": "the store holds no lag record from its origin: the origin does not mirror, or its serve publishes none"
        }),
        None => Value::Null,
    }
}

/// What a section's thread returned; a panic in it is this thread's.
fn joined<T>(section: std::thread::ScopedJoinHandle<'_, T>) -> T {
    section
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// The changes of `ids` a read describes. An agent reads this answer whole, so it has a budget
/// (seen 2026-10-26: a listing of 146 live changes ran to megabytes and minutes). At
/// most LISTED changes are described, the reader's (`me`) own first; the rest are named, and
/// `bay status <change>` reads one. A listing describes the reader's own changes; everyone
/// else's are counted and named, so an agent's answer stays a few hundred tokens however busy
/// the repository is.
fn shown_changes(
    repo: &Repo,
    ids: &[String],
    named: bool,
    me: Option<&str>,
    trunk: &str,
    read: &Read,
) -> Result<Shown, String> {
    let pending = receipts::pending(repo);
    let mut records = held_records(&repo.git, ids, named)?;
    let queued: usize = records.iter().map(crate::presence::waiting).sum();
    records.sort_by_key(|record| me != Some(record.actor.name.as_str()));
    let mine_only = ids.len() > 1 && me.is_some();
    let (mut described, mut more) = (Vec::new(), Vec::new());
    for record in &records {
        let others = mine_only && me != Some(record.actor.name.as_str());
        if described.len() >= LISTED || others {
            more.push(record.id.clone());
            continue;
        }
        described.push(record);
    }
    // A measurement (2026-11-15: the listing's second-longest section, 0.9-1.4 s on a clone of
    // 6,200 changes, described each shown change in turn): the changes are described side by
    // side, each in its place.
    let threads = described.len().clamp(1, LEFTOVER_THREADS);
    let per = described.len().div_ceil(threads).max(1);
    let pending = &pending;
    let shared = &Shared::at(trunk);
    let rows: Vec<Result<Value, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = described
            .chunks(per)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|record| {
                            let unsynced: Vec<&Receipt> = pending
                                .iter()
                                .map(|(_, receipt)| receipt)
                                .filter(|receipt| receipt.change == record.id)
                                .collect();
                            describe(repo, record, trunk, &unsynced, read, shared)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(joined).collect()
    });
    let changes = rows.into_iter().collect::<Result<Vec<_>, _>>()?;
    Ok(Shown {
        changes,
        more,
        queued,
    })
}

/// The records of `ids`, read in one batch of every chain (G200b), never one walk per change (a
/// seen 2026-10-26: 2,408 state reads, a third of a five-minute status). One named
/// change is read alone, G921: from the record its shard index keeps once its chain moved there.
/// A listing (`named` false) leaves out a copy of another change's chain, which is no change
/// (G563); a read of the copy alone names it.
fn held_records(
    git: &crate::git::Git,
    ids: &[String],
    named: bool,
) -> Result<Vec<ChangeRecord>, String> {
    let chain = Chain::new(git);
    let mut held: std::collections::BTreeMap<String, ChangeRecord> = if ids.len() == 1 {
        std::collections::BTreeMap::new()
    } else {
        chain
            .read_all()
            .map_err(|error| error.message())?
            .into_iter()
            .map(|held| (held.id, held.record))
            .collect()
    };
    ids.iter()
        .filter_map(|id| match held.remove(id) {
            Some(record) => Some(Ok(record)),
            None => match chain.read(id) {
                Ok((_, record)) => Some(Ok(record)),
                Err(crate::change::ChainError::Copy { .. }) if !named => None,
                Err(error) => Some(match crate::compact::kept(git, id) {
                    Ok(Some(record)) => Ok(record),
                    Ok(None) => Err(error.message()),
                    Err(why) => Err(why),
                }),
            },
        })
        .collect()
}

/// What a status read brought from the remote before it reads anything.
#[derive(Clone)]
struct Refreshed {
    trunk: String,
    fetched_at: Option<String>,
    /// The Unix time of `fetched_at`, when known.
    fetched_unix: Option<u64>,
    /// The changes the read names, their chains refreshed ([`listed`]).
    ids: Vec<String>,
    /// Whether the remote answered the read of the promotion targets.
    targets: bool,
    /// What accepting this actor's talks did (`detail.talk_accept`), online only.
    talk_accept: Option<Value>,
    /// G619: the `stale_read` warning of a read past its deadline.
    stale: Option<Value>,
    /// G969: the ref reads [`local_read`] kept, kept on through the listing, which reads the
    /// store as that read left it (a measurement, 2026-11-28: the listing began with none kept
    /// and read the trunk, the registry and each chain again).
    kept: Option<std::sync::Arc<crate::git::RefReadsKept>>,
}

/// Fetches what a status read judges: the trunk first, then at once each set of refs that no
/// other of these fetches writes (seen 2026-10-31: nine fetches one after another
/// took 16.5 s of a 42 s status). The receipts' sync and the chains it may push stay in one
/// thread, in that order. Online, this actor's talks are accepted beside them (G612: a talk's
/// three round trips, one after another past the others, took 4 s of a 15 s status). Offline,
/// only the log and the chains are tried, as before.
fn fetch_all(repo: &Repo, named: Option<String>) -> Result<Refreshed, String> {
    let unix = crate::live::unix_now();
    let (trunk, fetched_at) = synchronize(repo)?;
    let online = fetched_at.is_some();
    let (ids, targets, talk_accept) = std::thread::scope(|scope| {
        // A fetching command on the recipient's machine accepts and acks its talks.
        let talks = online
            .then(|| scope.spawn(|| crate::talk::poll::command(repo, crate::live::unix_now())));
        let chains = scope.spawn(move || {
            let _ = receipts::sync(repo);
            listed(repo, &Chain::new(&repo.git), named)
        });
        let targets = scope.spawn(move || online && crate::target::fetch(repo));
        scope.spawn(|| crate::log::fetch(repo));
        if online {
            scope.spawn(|| crate::fleet::fetch(repo));
            // NEW-4: the lane refs an unattributed landing is judged against, as the remote
            // holds them.
            scope.spawn(|| crate::lane::fetch(repo));
            // Red, flakes, post checks and targets judge the evidence notes: fetched once here.
            scope.spawn(|| repo.fetch_evidence_once(&crate::signing::Keys::load(&repo.git)));
            // G1028: the trunk's lag as the store's origin published it: one more round trip,
            // so only for a store whose config names an origin.
            if repo.config.origin.is_some() {
                scope.spawn(|| crate::origin::fetch_lag(repo));
            }
        }
        (
            chains
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            targets
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            talks.and_then(|talks| {
                talks
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            }),
        )
    });
    Ok(Refreshed {
        trunk,
        fetched_unix: fetched_at.is_some().then_some(unix),
        fetched_at,
        ids: ids?,
        targets,
        talk_accept,
        stale: None,
        kept: None,
    })
}

/// What a sweep of this store asks the remote, from the config at the trunk the store holds.
struct Plan {
    tracking: String,
    /// The store's trunk; `None` when it holds none.
    held: Option<String>,
    /// Each promotion target's remote ref and its local copy.
    targets: Vec<(String, String)>,
    refspecs: Vec<String>,
}

impl Plan {
    fn of(repo: &Repo) -> Option<Self> {
        let tracking = repo.trunk_tracking_ref();
        let targets: Vec<(String, String)> = repo
            .config
            .targets
            .iter()
            .map(|target| (target.reference(), crate::target::local_ref(&target.name)))
            .collect();
        let held = repo.git.ref_target(&tracking).ok()?;
        let mut refspecs = vec![format!("+refs/heads/{}:{tracking}", repo.trunk())];
        for prefix in [
            CHANGES_PREFIX,
            crate::names::REQUESTS,
            crate::log::LOG_PREFIX,
        ] {
            refspecs.push(format!("+{prefix}*:{prefix}*"));
        }
        // G850: every other writer's evidence notes, never this store's own. Only this store
        // writes those and no read takes them, and a copy here ahead of the remote's leaves the
        // remote's tip named by no ref of this store: git could then judge it absent and bring
        // the ref's whole history again on every sweep.
        refspecs.extend(Repo::evidence_refspecs(&crate::signing::Keys::load(
            &repo.git,
        )));
        refspecs.extend(crate::fleet::refspecs());
        // G765: the line too, so a store's copy of it is no older than its last sweep.
        refspecs.extend(crate::queue::refspecs());
        // G787: and the holders' leases, which say whether an operation's holder is alive.
        refspecs.push(crate::lease::refspec());
        // G1028: the trunk's lag as the origin published it, asked by its name as a prefix, so a
        // remote that holds none (no origin, or one that does not mirror) fails no sweep.
        refspecs.push(format!("+{0}*:{0}*", crate::names::ORIGIN_LAG));
        // Each target is asked by its name as a prefix, so one the remote no longer holds fails
        // no sweep: it is named as a prune of its copy. A ref that shares the prefix is never
        // taken.
        refspecs.extend(
            targets
                .iter()
                .map(|(reference, local)| format!("+{reference}*:{local}*")),
        );
        Some(Self {
            tracking,
            held,
            targets,
            refspecs,
        })
    }

    /// The time of the sweep whose window is open now ([`sweep::window`]).
    fn window(&self, repo: &Repo) -> Option<String> {
        sweep::window(
            &repo.git,
            &repo.common_dir,
            repo.remote(),
            &self.refspecs,
            crate::live::unix_now(),
        )
    }
}

/// Whether this store holds the chain of the change a read names, or the read names none.
fn holds_named(repo: &Repo, named: Option<&str>) -> bool {
    named.is_none_or(|id| Chain::new(&repo.git).head(id).ok().flatten().is_some())
}

/// G615: [`fetch_all`] in one round trip: the remote is asked once ([`crate::sweep`]) for every
/// namespace a status read judges, with the config at the trunk this store held, and each
/// namespace takes only the moves its own fetch takes:
///
/// - the trunk, forced ([`Repo::fetch_trunk`]); the config is read again at a tip it moved to;
/// - every executor's log, forced, but this executor's own only forward (A10,
///   [`crate::log::fetch`]);
/// - the fleet refs and the locks, forced and pruned ([`crate::fleet::fetch`]);
/// - every other writer's evidence notes, forced and never pruned, this store's own never
///   asked for (G850, [`Repo::fetch_evidence`]);
/// - each target's ref, its copy removed when the remote lacks it ([`crate::target::fetch`]),
///   and fetched as before when the config the trunk moved to names other targets;
/// - the chains of every live change, of the change the read names, and of every other change
///   this store holds ([`settle_listed`], G849),
///   after the receipts' sync, which reads the remote's chains and land requests from the same
///   sweep and writes none.
///
/// This actor's talks are then accepted beside the chains (G612), and the lane refs (NEW-4)
/// fetched as before. `None` when a sweep cannot serve the read, which then fetches as before
/// ([`fetch_all`]): no config at the trunk this store holds, a partial clone (a sweep's mixed
/// fetch carries no filter, `Git::run`), or a sweep that fails (offline, or a git that cannot).
/// Inside the window of a sweep (G617), the read is served by the store as that sweep left it
/// ([`local_read`]).
///
/// G619: the sweep runs as a process of its own ([`crate::sweeper`]), and the read waits for it
/// until `until`. Past it, or while another sweep of the store runs past it, the read is the
/// store as the last sweep left it, and says how old ([`stale_read`]). A read of a change this
/// store lacks waits for the sweep: nothing here can answer it. A read again waits for it as long
/// as it holds its lock (G1246).
fn fetch_swept(
    dir: &Path,
    change: Option<&str>,
    started: Instant,
    until: Instant,
) -> Option<Result<(Repo, Refreshed), Box<BayResult>>> {
    let first = Repo::open_with(dir, crate::repo::Fetch::Never).ok()?;
    if first.git.is_partial() {
        return None;
    }
    let plan = Plan::of(&first)?;
    let named = change.map(str::to_owned).or_else(|| first.view_change(dir));
    if let Some(at) = plan.window(&first)
        && let Some(refreshed) = local_read(
            &first,
            named.clone(),
            None,
            plan.held.clone(),
            Some(at),
            true,
            talk_now,
        )
    {
        return Some(Ok((first, refreshed)));
    }
    // G710 (a measurement, 2026-11-13: on a remote of 59,387 refs a sweep took 18 s, and every
    // read past a sweep's window waited its whole 3 s deadline, then answered from the store
    // anyway): when the store's last sweep took longer than this read may wait, the read waits
    // for none. It answers from the store now, and the sweep it starts runs on.
    // G732 (a measurement, 2026-11-15: agents' status reads took 4.4 s at the median, most of it
    // their own fetch, as reads came more than a window apart): a read whose store a sweep left
    // at most `[status] serve_stale_s` ago answers from it now, and the sweep it starts runs on
    // for the next read.
    let serves_stale = sweep::serves_stale(
        &first.git,
        &first.common_dir,
        first.remote(),
        &plan.refspecs,
        crate::live::unix_now(),
        first.config.serve_stale_s(),
    );
    let until = if serves_stale
        || sweep::last_took(&first.common_dir).is_some_and(|took| {
            Duration::from_secs(took) > until.saturating_duration_since(started)
        }) {
        started
    } else {
        until
    };
    // G1246 (a measurement, 2026-12-18: 26 of 129 reads again saved their listing twice, 1-2 s
    // apart): a read again (G778) serves no one, so it waits for its sweep for as long as it holds
    // its lock, and takes its answer. It builds the listing once, after the sweep, and the sweep
    // builds none.
    let until = if crate::saved::refreshing() {
        Some(started + Duration::from_secs(crate::saved::REFRESH_HELD_S))
    } else {
        holds_named(&first, named.as_deref()).then_some(until)
    };
    let sweep = match crate::sweeper::start(dir, change, until) {
        Answer::Done {
            at,
            ids,
            targets,
            talk_accept,
        } => return swept_read(dir, named, at, Some(ids), targets, move |_| talk_accept),
        Answer::Moved(at) => return swept_read(dir, named, at, None, true, talk_now),
        Answer::Open => {
            let (at, _) = sweep::last(&first.common_dir)?;
            return swept_read(dir, named, at, None, true, talk_now);
        }
        Answer::Busy(running) => {
            let ended = crate::sweeper::wait_ended(&first.common_dir, &running, until);
            if let Some(since) = ended
                && let Some((at, _)) =
                    sweep::last(&first.common_dir).filter(|(_, unix)| *unix >= since)
            {
                return swept_read(dir, named, at, None, true, talk_now);
            }
            json!({"state": "running", "by": running})
        }
        Answer::Late(pid) => json!({"state": "started", "by": {"pid": pid}}),
        Answer::Lost => json!({"state": "ended without an answer"}),
        Answer::Unserved => return None,
        Answer::Failed(message) => return Some(Err(Box::new(BayResult::failed(message)))),
    };
    stale_read(first, &plan, named, started, &sweep)
}

/// A fetching command accepts and acks this actor's talks, once a poll interval.
fn talk_now(repo: &Repo) -> Option<Value> {
    crate::talk::poll::command(repo, crate::live::unix_now())
}

/// The read after a sweep that ended at `at`: the store opened again, since the sweep may have
/// moved its trunk and so its config; a store that cannot be opened at the trunk the sweep
/// brought answers with why (`CONFIG_MISSING` when the config left trunk). It lists `listed`
/// when the sweep names what it settled.
fn swept_read(
    dir: &Path,
    named: Option<String>,
    at: String,
    listed: Option<Vec<String>>,
    targets: bool,
    talk: impl FnOnce(&Repo) -> Option<Value>,
) -> Option<Result<(Repo, Refreshed), Box<BayResult>>> {
    let repo = match Repo::open_with(dir, crate::repo::Fetch::Never) {
        Ok(repo) => repo,
        Err(error) => return Some(Err(Box::new(error.into_result()))),
    };
    let held = repo.git.ref_target(&repo.trunk_tracking_ref()).ok()?;
    let refreshed = local_read(&repo, named, listed, held, Some(at), targets, talk)?;
    Some(Ok((repo, refreshed)))
}

/// G619: the read when the sweep has not ended by the deadline: the store as the last sweep left
/// it, its time as `fetched_at`, how old it is (`stale_s`), and a `stale_read` warning naming
/// the sweep (`sweep`) and how long the read waited (`waited_ms`). The targets read as not
/// fetched; no talk is accepted (the sweep accepts them).
fn stale_read(
    first: Repo,
    plan: &Plan,
    named: Option<String>,
    started: Instant,
    sweep: &Value,
) -> Option<Result<(Repo, Refreshed), Box<BayResult>>> {
    let (at, unix) = sweep::last(&first.common_dir).unzip();
    let stale_s = unix.map(|unix| crate::live::unix_now().saturating_sub(unix));
    let none = |_: &Repo| None;
    let mut refreshed = local_read(
        &first,
        named,
        None,
        plan.held.clone(),
        at.clone(),
        false,
        none,
    )?;
    refreshed.fetched_unix = unix;
    let mut warning = json!({
        "code": "stale_read",
        "fetched_at": at,
        "stale_s": stale_s,
        "waited_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "sweep": sweep,
        "note": STALE_NOTE,
    });
    // G684: a store whose last sweeps could not ask the remote says so, and since when: a sweep
    // that runs on will most likely not reach it either.
    if let Some(unreached) = sweep::last_unreached(&first.common_dir) {
        warning["note"] = json!(UNREACHED_NOTE);
        warning["unreached"] = json!({"since": unreached["since"], "why": unreached["why"]});
    }
    refreshed.stale = Some(warning);
    Some(Ok((first, refreshed)))
}

/// What [`fetch_swept`] refreshes from the store alone: as the sweep at `at` left it, the changes
/// `listed` (by default the live ones, or the one the read names), the trunk `held`, the targets
/// read as `targets` says, and the talks `talk` accepts. `None` when the store cannot serve the
/// read: it holds no trunk, or no chain of the change the read names, which then comes from the
/// remote.
fn local_read(
    repo: &Repo,
    named: Option<String>,
    listed: Option<Vec<String>>,
    held: Option<String>,
    at: Option<String>,
    targets: bool,
    talk: impl FnOnce(&Repo) -> Option<Value>,
) -> Option<Refreshed> {
    // G739: the read keeps its ref reads once its sweep is done, and (G969) its listing after it.
    let kept = crate::git::ref_reads_kept();
    let trunk = held?;
    let chain = Chain::new(&repo.git);
    let ids = match (listed, named) {
        (Some(listed), _) => listed,
        (None, Some(id)) => {
            chain.head(&id).ok()??;
            vec![id]
        }
        (None, None) => live_ids(repo).ok()?,
    };
    // The sweep brought the evidence notes red, flakes, post checks and targets judge.
    repo.swept_evidence();
    let fetched_unix = at
        .as_ref()
        .and_then(|_| sweep::last(&repo.common_dir))
        .map(|(_, unix)| unix);
    Some(Refreshed {
        trunk,
        fetched_at: at,
        fetched_unix,
        ids,
        targets,
        talk_accept: talk(repo),
        stale: None,
        kept: Some(std::sync::Arc::new(kept)),
    })
}

/// G619: `bay sweep [change]`, the sweep a status read starts ([`crate::sweeper`]): under the
/// store's sweep lock, sweeps the remote, settles the store ([`settle_swept`]) and records the
/// sweep, then prints one JSON line of what it did (`done`, `open`, `busy`, `unserved` or
/// `failed`) for the read, which may have answered and left by then.
pub fn sweep_child(dir: &Path, change: Option<&str>) {
    use std::io::Write as _;
    let (answer, then) = swept_answer(dir, change);
    // The sweep fetched trunk: the coordination cache the `tool.before` hook reads is written
    // before the answer, so a read that returns on it never leaves the hook an older cache.
    crate::coord::after_command();
    {
        let mut out = std::io::stdout().lock();
        // The read that started this sweep may have left: then no one reads the answer.
        let _ = writeln!(out, "{answer}").and_then(|()| out.flush());
    }
    if let Some(then) = then
        && !reader_saves()
    {
        then();
    }
}

/// G971: whether the read that started this sweep took its answer and saves the listing itself:
/// one line on stdin, [`crate::sweeper::TAKEN`]. A sweep no read started reads nothing
/// ([`crate::sweeper::READER_ENV`] unset), and a read that left closes stdin.
fn reader_saves() -> bool {
    if std::env::var_os(crate::sweeper::READER_ENV).is_none() {
        return false;
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok() && line == crate::sweeper::TAKEN
}

/// What a sweep did, and the work it leaves for after its answer.
type Then<'a> = Option<Box<dyn FnOnce() + 'a>>;

fn swept_answer<'a>(dir: &'a Path, change: Option<&str>) -> (Value, Then<'a>) {
    let Ok(first) = Repo::open_with(dir, crate::repo::Fetch::Never) else {
        return (json!({"unserved": "the repository cannot be opened"}), None);
    };
    let Some(plan) = Plan::of(&first) else {
        return (
            json!({"unserved": "no config at the trunk this store holds"}),
            None,
        );
    };
    let lock = match sweep::lock(&first.common_dir) {
        Ok(Ok(lock)) => lock,
        Ok(Err(running)) => return (json!({ "busy": running }), None),
        Err(why) => return (json!({ "unserved": why }), None),
    };
    let named = change.map(str::to_owned).or_else(|| first.view_change(dir));
    if plan.window(&first).is_some() && holds_named(&first, named.as_deref()) {
        lock.end();
        return (json!({"open": true}), None);
    }
    test_wait("BAY_TEST_SWEEP_DELAY_MS");
    let swept = match sweep::sweep(&first.git, first.remote(), &plan.refspecs) {
        Ok(swept) => swept,
        Err(error) => {
            sweep::unreached(&first.common_dir, &error.message());
            lock.end();
            return (json!({"unserved": "the remote sweep failed"}), None);
        }
    };
    test_wait("BAY_TEST_SWEEP_HOLD_MS");
    // G762: the sweep's store keeps a bounded number of packs.
    crate::packs::bound(&first.common_dir);
    let Some(trunk) = swept
        .remote_of(&plan.tracking, plan.held.as_deref())
        .map(str::to_owned)
    else {
        lock.end();
        return (json!({"unserved": "the remote holds no trunk"}), None);
    };
    let (common, remote) = (first.common_dir.clone(), first.remote().to_owned());
    let (answer, settled) = match settle_swept(dir, change, first, &swept, &plan.targets, trunk) {
        Ok((repo, refreshed)) => {
            sweep::remember(&common, &remote, &plan.refspecs, &swept);
            crate::queue::fetched_now(&common);
            // G763: with the chains this sweep brought, no check scratch of an operation that
            // ended stays.
            crate::executor::sweep_check_scratch(&repo);
            let done = json!({"done": {
                "at": swept.at,
                "ids": refreshed.ids,
                "targets": refreshed.targets,
                "talk_accept": refreshed.talk_accept,
            }});
            (done, Some((repo, refreshed)))
        }
        Err(Unsettled::Moved) => (json!({ "moved": swept.at }), None),
        Err(Unsettled::Failed(message)) => (json!({ "failed": message }), None),
    };
    lock.end();
    // G714: the listing of the store this sweep settled is saved for the reads after it. The
    // sweep's answer is the read's, which may be waiting: it goes first. G971: a read that took
    // it and saves its own listing says so, and the sweep builds none ([`reader_saves`]).
    if let Some((repo, refreshed)) = settled.filter(|_| change.is_none()) {
        return (
            answer,
            Some(Box::new(move || save_listing(dir, &repo, refreshed))),
        );
    }
    (answer, None)
}

/// G714: builds the listing of the store a sweep settled and saves it, when the store did not
/// move while it was built.
fn save_listing(dir: &Path, repo: &Repo, refreshed: Refreshed) {
    if repo.view_change(dir).is_some() {
        return;
    }
    let Some(before) = crate::saved::Before::of(dir, None, true) else {
        return;
    };
    // G971: the listing keeps its ref reads, as a read's listing does (G969): the store stands as
    // this sweep's settle left it (a measurement, 2026-11-28: the listing of a sweep whose read
    // left at its deadline read the registry's tip 7 times more, of the sweep's 50 Git calls).
    let _kept = crate::git::ref_reads_kept();
    if let Ok(result) = listing(dir, None, repo, refreshed) {
        before.save(&result, false);
    }
}

/// In a test build, the milliseconds the variable `name` sets hold the sweep: before it asks the
/// remote (`BAY_TEST_SWEEP_DELAY_MS`, a sweep slower than a read's deadline), or after it
/// (`BAY_TEST_SWEEP_HOLD_MS`, a sweep that takes that long from its start to its end). A read
/// waits `BAY_TEST_SAVE_DELAY_MS` between its listing and its save, for a test that moves the store.
fn test_wait(name: &str) {
    if let Some(delay) = std::env::var(name)
        .ok()
        .filter(|_| TEST_HOOKS)
        .and_then(|text| text.parse().ok())
    {
        std::thread::sleep(std::time::Duration::from_millis(delay));
    }
}

use crate::version::TEST_HOOKS;

/// Why [`settle_swept`] settled no read.
enum Unsettled {
    /// The sweep moved the trunk to a tip whose config the store cannot open.
    Moved,
    /// A chain the read lists cannot be read.
    Failed(String),
}

/// G830 (seen 2026-11-20: a store read of the line said "Nothing waits" while six
/// changes had waited for a runner up to 64 min): the chain of each change the remote holds a
/// merge request of after `swept` and this store lacks, so a store read of the line lists its
/// arrivals. A chain this store holds moves by the rule of the chains it works on
/// ([`settle_listed`]), so the read that learns a change ended still shows it ended.
fn requested_chains(repo: &Repo, swept: &Swept) -> Vec<sweep::Update> {
    let requests = crate::names::REQUESTS;
    let held = repo
        .git
        .run(&["for-each-ref", "--format=%(refname)", requests])
        .unwrap_or_default();
    let mut requested: std::collections::BTreeSet<&str> = held
        .lines()
        .filter_map(|name| name.strip_prefix(requests))
        .collect();
    for (name, found) in swept.under(requests) {
        let Some(id) = name.strip_prefix(requests) else {
            continue;
        };
        if found.new.is_some() {
            requested.insert(id);
        } else {
            requested.remove(id);
        }
    }
    swept.taken(CHANGES_PREFIX, |name, found| {
        found.flag == '*'
            && name
                .strip_prefix(CHANGES_PREFIX)
                .is_some_and(|id| requested.contains(id))
    })
}

/// The local half of [`fetch_swept`]: the moves `swept` found, each namespace by its rule.
fn settle_swept(
    dir: &Path,
    change: Option<&str>,
    first: Repo,
    swept: &Swept,
    targets: &[(String, String)],
    trunk: String,
) -> Result<(Repo, Refreshed), Unsettled> {
    let tracking = first.trunk_tracking_ref();
    let keys = crate::signing::Keys::load(&first.git);
    let own_log = crate::log::log_ref(&keys.executor_name);
    let mut updates = swept.taken(&tracking, |name, _| name == tracking);
    updates.extend(swept.taken(crate::log::LOG_PREFIX, |name, found| {
        if name == own_log {
            matches!(found.flag, ' ' | '*')
        } else {
            found.flag != '-'
        }
    }));
    for prefix in [
        crate::fleet::FLEET_PREFIX,
        crate::fleet::FLEET_EXECUTOR_PREFIX,
        crate::names::LOCKS,
        // G765: the line, places and releases alike, pruned as the remote prunes them.
        crate::names::QUEUE,
        crate::names::QUEUE_DONE,
        // G787: the leases, which their holders replace in place and delete at release.
        crate::names::LEASE,
        // G830: the merge requests, pruned as the remote prunes them.
        crate::names::REQUESTS,
    ] {
        updates.extend(swept.taken(prefix, |_, _| true));
    }
    updates.extend(requested_chains(&first, swept));
    // The sweep never asks for this store's own notes ([`Plan::of`]), so every move here is
    // another writer's.
    updates.extend(swept.taken(evidence::EVIDENCE_PREFIX, |_, found| found.flag != '-'));
    for (_, local) in targets {
        updates.extend(swept.taken(local, |name, _| name == local));
    }
    // G1028: the origin's lag record, removed here when the origin removed it.
    let lag = crate::names::ORIGIN_LAG;
    updates.extend(swept.taken(lag, |name, _| name == lag));
    sweep::apply(&first.git, &updates);
    // G921: a chain the remote no longer holds, which its shard index records, moved into the
    // shard: it goes from this store too, so a listing reads only live chains. The sweep asks
    // for no shard: only such a chain brings in the shards that record it.
    let moved: Vec<(String, String)> = swept
        .under(CHANGES_PREFIX)
        .filter(|(_, found)| found.flag == '-')
        .filter_map(|(name, found)| Some((name.to_owned(), found.old.clone()?)))
        .collect();
    let _ = crate::compact::forget_moved(&first, &moved);
    let _ = crate::compact::forget_markers(&first);
    crate::coord::fetched(&first.work_root);
    crate::fleet::record(&first, &swept.at);
    let repo = if swept.moves.contains_key(&tracking) {
        Repo::open_with(dir, crate::repo::Fetch::Never).map_err(|_| Unsettled::Moved)?
    } else {
        first
    };
    repo.swept_evidence();
    let read_targets: Vec<(String, String)> = repo
        .config
        .targets
        .iter()
        .map(|target| (target.reference(), crate::target::local_ref(&target.name)))
        .collect();
    let targets_fetched = read_targets == targets || crate::target::fetch(&repo);
    let named = change.map(str::to_owned).or_else(|| repo.view_change(dir));
    let (ids, talk_accept) = std::thread::scope(|scope| {
        // A fetching command on the recipient's machine accepts and acks its talks.
        let talks = scope.spawn(|| crate::talk::poll::command(&repo, crate::live::unix_now()));
        scope.spawn(|| crate::lane::fetch(&repo));
        let _ = receipts::sync_seen(&repo, Some(swept));
        let ids = settle_listed(&repo, &Chain::new(&repo.git), named, swept);
        (
            ids,
            talks
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        )
    });
    let refreshed = Refreshed {
        trunk,
        fetched_at: Some(swept.at.clone()),
        fetched_unix: Some(swept.unix),
        ids: ids.map_err(Unsettled::Failed)?,
        targets: targets_fetched,
        talk_accept,
        stale: None,
        kept: None,
    };
    Ok((repo, refreshed))
}

fn run(dir: &Path, change: Option<&str>, deadline: Duration) -> Result<BayResult, String> {
    let started = Instant::now();
    let swept = timed("fetch_or_local_read", || {
        fetch_swept(dir, change, started, started + deadline)
    });
    let (repo, refreshed) = match swept {
        Some(Ok(swept)) => swept,
        Some(Err(refused)) => return Ok(*refused),
        None => {
            let repo = match Repo::open_fetched(dir) {
                Ok(repo) => repo,
                Err(error) => return Ok(error.into_result()),
            };
            let refreshed = fetch_all(
                &repo,
                change.map(str::to_owned).or_else(|| repo.view_change(dir)),
            )?;
            (repo, refreshed)
        }
    };
    // G714: a listing's answer is saved for the reads after it, stamped with the store before it.
    // Only a listing in a store's own checkout, read with a deadline, is served again while the
    // store stands still (G714), so only it pays for the stamp of the store. G971: stamped after
    // the read's sweep, which records itself: a stamp before it never matched, so the read's save
    // never held, and its sweep built the same listing again to save it.
    // G1246: a read again waits for its sweep ([`fetch_swept`]), so it saves as a read that waits.
    let waits = !deadline.is_zero() || crate::saved::refreshing();
    let own = crate::saved::own_checkout(dir).is_some();
    let saves = timed("saved_stamp", || {
        let stamped = waits && change.is_none() && own;
        crate::saved::Before::of(dir, change, stamped)
    });
    // G778: every read saves its answer for the next `--deadline 0` read of the same thing; only
    // a listing in a store's own checkout is served again by a read that waits (G714).
    let stale = refreshed.stale.is_some() || !waits || change.is_some() || !own;
    // G1246: in a linked worktree the sweep's save of the listing serves no read that this read's
    // save does not, so a read there that took its sweep's answer saves the listing for it too.
    crate::sweeper::listing_saved_here(saves.is_some() && change.is_none() && (!stale || !own));
    // G739: the listing keeps its ref reads too: the store stands as the read above left it.
    let kept = crate::git::ref_reads_kept();
    let result = timed("listing", || listing(dir, change, &repo, refreshed))?;
    drop(kept);
    if let Some(before) = saves {
        test_wait("BAY_TEST_SAVE_DELAY_MS");
        timed("saved_save", || before.save(&result, stale));
    }
    section_line("total", started);
    Ok(result)
}

/// The answer of a read of `change` (or the listing) at `dir`, from what `refreshed` brought.
fn listing(
    dir: &Path,
    change: Option<&str>,
    repo: &Repo,
    refreshed: Refreshed,
) -> Result<BayResult, String> {
    let Refreshed {
        trunk,
        fetched_at,
        fetched_unix,
        ids,
        targets: targets_fetched,
        talk_accept,
        stale,
        kept: _kept,
    } = refreshed;
    // The runtime adapter is asked only for a change this read names: a listing of every
    // change stays bounded however many have landed.
    let named = change.is_some() || repo.view_change(dir).is_some();
    let read = Read::Full {
        registry: crate::registry::Registry::current(&repo.git)?,
        ask_runtime: ids.len() == 1 && named,
        copied: fetched_unix,
    };
    // A read of one change scans its own view only, never every view on the machine (a fleet
    // finding, 2026-10-26: 43 views cost a named status about 26 s).
    let view = change.map(str::to_owned).or_else(|| repo.view_change(dir));
    let (shown, sections) = read_sections(
        repo,
        trunk.as_str(),
        &ids,
        named,
        view.as_deref(),
        targets_fetched,
        &read,
    );
    let Shown {
        mut changes, more, ..
    } = shown?;
    let (leftovers, more_leftovers) = sections.leftovers?;
    let (red_rows_now, red_pending) = sections.red;
    red_on_paths(repo, trunk.as_str(), &mut changes);
    let mut result = BayResult::ok(json!({
        "changes": changes,
        "more_changes": more_changes(&more),
        "flakes": sections.flakes,
        "flow": sections.flow,
        "leftovers": leftovers,
        "more_leftovers": more_changes(&more_leftovers),
        "quarantines": sections.quarantines,
        "red": red_rows_now,
        "red_pending": red_pending,
        "talks_owed": talks_owed(repo, &sections.talks),
        "talks": sections.talks,
        "targets": sections.targets,
        "trunk": trunk,
        "unattributed": sections.unattributed,
        // G305: whether bay's hook judges agents' Git commands in this repository: `on` when
        // the config at trunk declares an agent adapter (`bay doctor` checks this box has its
        // entries). Off, `unattributed` counts what went around bay.
        "guard": {"hook": if repo.config.claude_adapter() { "on" } else { "off" }},
    }));
    if let (Some(detail), Some(accept)) = (result.detail.as_mut(), talk_accept) {
        detail["talk_accept"] = accept;
    }
    name_last_merged(&mut result, &repo.git, trunk.as_str(), named);
    if let (Some(detail), Some(hold)) = (result.detail.as_mut(), sections.hold) {
        detail["hold"] = hold.to_json();
    }
    // G1028: shown only when the store names an origin or holds its record, and never in a read
    // of one change, so other reads keep their size.
    if let Some(detail) = result.detail.as_mut()
        && !sections.origin.is_null()
    {
        detail["origin"] = sections.origin;
    }
    // G619: every read names how old its view of the remote is. G1015: a read
    // whose fetch failed names the store's last sweep, an upper bound on that age (a fetch since
    // that recorded no sweep left the view younger), and says so with `fetched` false.
    if let Some(detail) = result.detail.as_mut() {
        let failed = fetched_unix.is_none();
        let (view_at, view_unix) = if failed {
            sweep::last(&repo.common_dir).unzip()
        } else {
            (fetched_at.clone(), fetched_unix)
        };
        detail["fetched_at"] = json!(view_at);
        detail["stale_s"] =
            json!(view_unix.map(|unix| crate::live::unix_now().saturating_sub(unix)));
        if failed {
            detail["fetched"] = json!(false);
        }
    }
    let stale_read = stale.is_some();
    let mut warnings: Vec<Value> = stale.into_iter().collect();
    warnings.extend(sections.runner);
    warnings.extend(sections.not_linear);
    warnings.extend(sections.wake_failing);
    if let Some(detail) = result.detail.as_mut()
        && !warnings.is_empty()
    {
        detail["warnings"] = Value::from(warnings);
    }
    if let [only] = ids.as_slice() {
        result = result.with_change(only.clone());
    }
    result.freshness = Some(Freshness {
        trunk,
        fetched_at: fetched_at.unwrap_or_else(|| {
            if stale_read {
                CACHED
            } else {
                "not fetched (remote unreachable)"
            }
            .to_owned()
        }),
    });
    Ok(result)
}

/// N-20: a `trunk_not_linear` warning for each merge outside bay among the newest `[red] window`
/// first-parent commits of trunk that put bay landings off the first-parent line: the merge,
/// its parents, how many landings it pushed off (and which), and the recovery hint. Those
/// landings are still found ([`crate::trunkline`]); the warning says the host let the merge in.
/// A config bay cannot read names none: `red` and `unattributed` say why already.
fn not_linear(git: &crate::git::Git, trunk: &str) -> Vec<Value> {
    crate::red::window(git, trunk)
        .and_then(|window| crate::trunkline::walk(git, trunk, window, None, ""))
        .map(|line| {
            line.merges
                .iter()
                .map(crate::trunkline::ForeignMerge::to_json)
                .collect()
        })
        .unwrap_or_default()
}

/// G47: the open talks this actor sent or must answer, each with who owes the reply, its ages
/// and its standing; a lost or stale talk stays listed. Unreadable talks list nothing here.
fn talk_rows(repo: &Repo) -> Value {
    let Ok(me) = crate::change::current_actor(&repo.common_dir) else {
        return json!([]);
    };
    talk_rows_of(repo, &me.name)
}

/// The open talks `actor` sent or must answer, from the copies on this machine.
fn talk_rows_of(repo: &Repo, actor: &str) -> Value {
    let now = crate::talk::standing::reader_now();
    crate::talk::home::each(repo, |place| {
        crate::talk::standing::rows(&place.git, actor, now)
    })
    .into_iter()
    .collect::<Result<Vec<_>, _>>()
    .map_or_else(
        |why| json!({"unread": why}),
        |rows| Value::from(rows.concat()),
    )
}

/// G650: the ids of the open talks in `rows` whose reply this reader owes.
fn talks_owed(repo: &Repo, rows: &Value) -> Value {
    let Ok(me) = crate::change::current_actor(&repo.common_dir) else {
        return json!([]);
    };
    talks_owed_by(&me.name, rows)
}

/// The ids of the open talks in `rows` whose reply `actor` owes.
fn talks_owed_by(actor: &str, rows: &Value) -> Value {
    let owed: Vec<&Value> = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["owes"] == actor)
        .map(|row| &row["talk"])
        .collect();
    json!(owed)
}

/// G85: the trunk commits that did not land through bay, named and counted. An unreadable
/// trunk lists none and says why.
fn unattributed_rows(repo: &Repo, trunk: &str) -> Value {
    crate::unattributed::scan(&repo.git, trunk).unwrap_or_else(|why| json!({"unread": why}))
}

/// NEW-5: one row per promotion target (`crate::target::rows`), read after [`fetch_all`]
/// fetched the remote's target refs and the other producers' evidence (`fetched`: the remote
/// answered). Offline, the rows are read from the copies of the last fetch, and say so. A
/// judgement bay cannot make says why under `unread`, never reads as promotable.
fn target_rows(repo: &Repo, trunk: &str, fetched: bool, read: &Read) -> Value {
    if repo.config.targets.is_empty() {
        return json!([]);
    }
    // An unreadable registry never reads as none: evidence would then count unsigned.
    let current;
    let registry = match read {
        Read::Full { registry, .. } => registry.as_ref(),
        Read::Cached => match crate::registry::Registry::current(&repo.git) {
            Ok(registry) => {
                current = registry;
                current.as_ref()
            }
            Err(why) => return json!({"unread": why}),
        },
    };
    match crate::target::rows(
        &repo.git,
        &repo.config,
        trunk,
        registry,
        crate::live::unix_now(),
    ) {
        Ok(rows) => rows
            .into_iter()
            .map(|mut row| {
                row["fetched"] = json!(fetched);
                row
            })
            .collect(),
        Err(why) => json!({"unread": why}),
    }
}

/// Names in `result` the change main's newest commit was merged from, when bay merged that one:
/// its id, its commit and its time. G1429: an undo needs the id, and a status with nothing left
/// to do names no other. A read that `named` its change names none.
fn name_last_merged(result: &mut BayResult, git: &crate::git::Git, trunk: &str, named: bool) {
    if named {
        return;
    }
    let format = "--format=%(trailers:key=Change-Id,valueonly,separator=%x2c)%x1f%ct";
    let Ok(read) = git.run(&["log", "-1", format, trunk]) else {
        return;
    };
    if let Some((change, at)) = read.trim().split_once('\x1f')
        && crate::ids::is_change_id(change)
        && let Ok(at) = at.parse::<u64>()
        && let Some(detail) = result.detail.as_mut()
    {
        detail["last_merged"] = json!({"change": change, "commit": trunk, "at": at});
    }
}

/// G742 (a request of a status panel, 2026-11-15: it showed "main is red" to every agent, whose
/// change mostly touched none of the red check's paths, and could not tell which without
/// matching globs of its own): each live change row names `red_on_paths`, main's red checks its
/// change touches, by the one rule its merge is judged by ([`crate::red::blocking`]): a check a
/// change touches runs on its candidate first. Empty when main's red is not on its paths. Not
/// named when main's red cannot be read here.
fn red_on_paths(repo: &Repo, trunk: &str, changes: &mut [Value]) {
    let live = |row: &Value| matches!(row["state"].as_str(), Some("open" | "ready"));
    // G1376 (a measurement, 2026-12-28: 1.8 s of a 2.3 s look at an agent with no live change read
    // main's evidence, 1-2 MB a landing, for no row): with no row to name them on, no red is read.
    if !changes.iter().any(live) {
        return;
    }
    let Ok(registry) = crate::registry::Registry::current(&repo.git) else {
        return;
    };
    // G1378: a look at one agent starts from the judgement the last status saved, as a whole status
    // does (G606), and reads only what moved since.
    let Ok(reds) = crate::red::holding_shown(&repo.git, trunk, registry.as_ref()) else {
        return;
    };
    let chain = Chain::new(&repo.git);
    for row in changes.iter_mut().filter(|row| live(row)) {
        let names: Vec<String> = if reds.is_empty() {
            Vec::new()
        } else {
            let Some(id) = row["change"].as_str() else {
                continue;
            };
            let Ok(latest) = chain.newest_draft(id) else {
                continue;
            };
            let Ok((_, record)) = chain.read(id) else {
                continue;
            };
            let Ok(base) = repo.git.run(&["merge-base", trunk, &latest]) else {
                continue;
            };
            let Ok(touched) = crate::check::changed_paths(&repo.git, &base, &latest) else {
                continue;
            };
            crate::red::blocking(&reds, &touched, &record.repair_names())
                .into_iter()
                .map(|red| red.check.clone())
                .collect()
        };
        row["red_on_paths"] = json!(names);
    }
}

/// G244: the post checks trunk is red on, each owned by the landing that broke it and naming
/// its suspect range; and (NEW-6) those no landing in the window answers, `red_pending`, never
/// clear. A judgement bay cannot make (a policy, config or registry it cannot read, G104b)
/// lists none in either and says why: an unread trunk is never read as not red.
fn red_rows(repo: &Repo, trunk: &str) -> (Value, Value) {
    crate::registry::Registry::current(&repo.git)
        .and_then(|registry| crate::red::shown(&repo.git, trunk, registry.as_ref()))
        .map_or_else(
            |why| (json!({"unread": why}), json!({"unread": why})),
            |judgement| {
                let (mut rows, pending) = judgement.to_json();
                // Each red row names its automatic undo.
                if let Some(rows) = rows.as_array_mut() {
                    for (row, red) in rows.iter_mut().zip(&judgement.red) {
                        crate::red_undo::name_in(repo, red, row);
                    }
                }
                (rows, pending)
            },
        )
}

/// The open quarantines of the policy at trunk, so a set-aside check is never
/// silent: each with its `owner`, its age in days from `since`, and whether it is `overdue`.
/// One past its end date stays in force and is shown as `overdue` (an end never
/// changes a judgement by itself; the policy change that removes the entry does). An invalid policy
/// lists none here; `land` names it with `POLICY_INVALID`. A policy bay cannot read (G104b)
/// lists none and says why: an unread policy is never read as no quarantine.
fn quarantines(repo: &Repo, trunk: &str) -> Value {
    open_quarantines(&repo.git, trunk).map_or_else(|why| json!({"unread": why}), Value::from)
}

/// Per required check of the policy at trunk, pre-merge and post (0.6.6: a post check's retry
/// that passes turns no main red, so its flakes are counted here), how many of the newest
/// first-parent landings (the `[red] window`) carry runs of it that combine to `flaky`, read
/// from the evidence already in this clone: a check that flakes is seen before anyone
/// quarantines it. Each row names `landings`, how many were read, and the check's
/// `retry_on_failure` and `allow_flaky`. A policy, config or registry bay cannot read lists
/// none and says why.
fn flake_rows(repo: &Repo, trunk: &str, read: &Read) -> Value {
    // An unreadable registry never reads as none: evidence would then count unsigned.
    let current;
    let registry = match read {
        Read::Full { registry, .. } => registry.as_ref(),
        Read::Cached => match crate::registry::Registry::current(&repo.git) {
            Ok(registry) => {
                current = registry;
                current.as_ref()
            }
            Err(why) => return json!({"unread": why}),
        },
    };
    flakes(&repo.git, trunk, registry).map_or_else(|why| json!({"unread": why}), Value::from)
}

/// The tree of the base each of `landings` (`(commit, tree, Bay-Batch trailer)`, newest first
/// on main's first-parent line) was judged at (`crate::throughput::judged_depth`): the tree of
/// the landing that far down the line, read from git past the window's end; `None` past the
/// root.
fn judged_trees(
    git: &crate::git::Git,
    landings: &[(&str, &str, Option<&str>)],
) -> Vec<Option<String>> {
    landings
        .iter()
        .enumerate()
        .map(|(at, &(commit, _, tag))| {
            let depth = crate::throughput::judged_depth(tag);
            match landings.get(at + depth) {
                Some(&(_, tree, _)) => Some(tree.to_owned()),
                None => git
                    .run(&["rev-parse", &format!("{commit}~{depth}^{{tree}}")])
                    .ok(),
            }
        })
        .collect()
}

/// The rows of [`flake_rows`].
///
/// # Errors
///
/// The policy or the config at `trunk` cannot be read (G104b), a note is unreadable, or a git
/// fault.
fn flakes(
    git: &crate::git::Git,
    trunk: &str,
    registry: Option<&crate::registry::Registry>,
) -> Result<Vec<Value>, String> {
    let policy = match crate::policy::load_at(git, trunk) {
        Ok(Some(policy)) => policy,
        Ok(None) | Err(crate::policy::LoadError::Invalid(_)) => return Ok(Vec::new()),
        Err(crate::policy::LoadError::Git(why)) => return Err(why),
    };
    let required: Vec<&crate::policy::ManifestEntry> =
        policy.manifest.iter().chain(&policy.post).collect();
    if required.is_empty() {
        return Ok(Vec::new());
    }
    let window = crate::red::window(git, trunk)?.to_string();
    let landings = git
        .run(&[
            "log",
            "--first-parent",
            "-n",
            &window,
            &format!(
                "--format=%H %T %(trailers:key={},valueonly)",
                crate::throughput::BATCH_TRAILER
            ),
            trunk,
        ])
        .map_err(|error| error.message())?;
    let landings: Vec<(&str, &str, Option<&str>)> = landings
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, ' ');
            let (commit, tree) = (fields.next()?, fields.next()?);
            let tag = fields.next().map(str::trim).filter(|tag| !tag.is_empty());
            Some((commit, tree, tag))
        })
        .collect();
    let base_trees = judged_trees(git, &landings);
    // G608: one read of the window's records, never one a landing (seen 2026-10-31:
    // the window of 60 landings cost a status about 60 reads of the evidence refs).
    let trees: Vec<&str> = landings.iter().map(|&(_, tree, _)| tree).collect();
    // G1286: only a check that failed there is flaky, so a landing no note of which names a
    // failure is counted without parsing its notes.
    let records_of = evidence::records_where_failed(git, &trees)?;
    let mut counts = vec![0_u64; required.len()];
    let mut read = 0_u64;
    for ((&(commit, _, _), base_tree), records) in landings.iter().zip(&base_trees).zip(records_of)
    {
        read += 1;
        let records = policy.answering(evidence::counted(git, records, registry)?);
        for (entry, count) in required.iter().zip(counts.iter_mut()) {
            let id = evidence::CheckId::new(&entry.id, &entry.environment);
            let key = policy.key(&id, (commit, base_tree.as_deref()));
            // Each landing was judged under the manifest of its own base: any one of them
            // under which its runs combine to flaky counts it once.
            let mut digests: Vec<&str> = records
                .iter()
                .filter(|record| record.check == id)
                .map(|record| record.manifest_digest.as_str())
                .collect();
            digests.sort_unstable();
            digests.dedup();
            if digests.iter().any(|digest| {
                evidence::combine(&records, &id, digest, key) == evidence::Combined::Flaky
            }) {
                *count += 1;
            }
        }
    }
    Ok(required
        .iter()
        .zip(counts)
        .map(|(entry, flaky)| {
            let id = evidence::CheckId::new(&entry.id, &entry.environment);
            let check = policy.check(&id);
            json!({
                "check": entry.id,
                "environment": entry.environment,
                "flaky": flaky,
                "landings": read,
                "retry_on_failure": check.map_or(0, |check| check.retry_on_failure),
                "allow_flaky": check.is_some_and(|check| check.allow_flaky),
            })
        })
        .collect())
}

/// The open quarantines of the policy at `at`, each with whether it is overdue today; none
/// without a policy or with an invalid one. Read by `status` and by `bay doctor`.
///
/// # Errors
///
/// The policy file cannot be read (G104b), or a git fault.
pub(crate) fn open_quarantines(git: &crate::git::Git, at: &str) -> Result<Vec<Value>, String> {
    let policy = match crate::policy::load_at(git, at) {
        Ok(Some(policy)) => policy,
        Ok(None) | Err(crate::policy::LoadError::Invalid(_)) => return Ok(Vec::new()),
        Err(crate::policy::LoadError::Git(why)) => return Err(why),
    };
    let now = now_rfc3339();
    let today = now.get(..10).unwrap_or_default();
    Ok(policy
        .quarantined
        .iter()
        .map(|quarantine| {
            json!({
                "check": quarantine.id,
                "environment": quarantine.environment,
                "reason": quarantine.reason,
                "end": quarantine.end,
                "owner": quarantine.owner,
                "since": quarantine.since,
                "age_days": quarantine.age_days(today),
                "overdue": quarantine.overdue(today),
            })
        })
        .collect())
}

/// The reader's own views on this machine, each with its change state, its age and whether it
/// has uncheckpointed edits (G41), and the ids of the views a listing names without checking
/// them. No pull-request state, no chat activity.
fn leftovers(
    repo: &Repo,
    trunk: &str,
    only: Option<&str>,
    me: Option<&str>,
) -> Result<(Vec<Value>, Vec<String>), String> {
    // W5: every chain in one batch (G200b), never one read per view.
    let chain = Chain::new(&repo.git);
    let mut records: std::collections::BTreeMap<String, ChangeRecord> = chain
        .read_all()
        .map_err(|error| error.message())?
        .into_iter()
        .map(|held| (held.id, held.record))
        .collect();
    let mut checked = Vec::new();
    let mut more = Vec::new();
    for id in view::all(repo)
        .into_iter()
        .filter(|id| only.is_none_or(|only| only == id))
    {
        let Some(record) = records.remove(&id) else {
            continue;
        };
        // A listing checks the reader's own views, at most LISTED of them: checking every view
        // on a shared box cost a status minutes (seen 2026-10-26: 256 views). The
        // views of another actor's ended changes are named, never checked (G609, a fleet
        // finding, 2026-10-31: 20 such views cost each status of 34 agents about 12 s); `bay
        // status <change>` checks one.
        let mine = me.is_none_or(|me| me == record.actor.name);
        if only.is_none() && (!mine || checked.len() >= LISTED) {
            if mine || ended(record.state) {
                more.push(id);
            }
            continue;
        }
        checked.push((id, record));
    }
    // G624: the checked views' landings from one log of trunk, never one log per view.
    let bases: Vec<(&str, &str)> = checked
        .iter()
        .map(|(id, record)| (record.base_first.as_str(), id.as_str()))
        .collect();
    let scans = scan_many(&repo.git, trunk, &bases)?;
    // A measurement (2026-11-15: on a clone of 6,200 changes the listing's longest section was
    // this loop, 2-3.6 s, each checked view's work tree read in turn): the views are read side
    // by side, each row in its place.
    let threads = checked.len().clamp(1, LEFTOVER_THREADS);
    let per = checked.len().div_ceil(threads);
    let rows: Vec<Result<Value, String>> = std::thread::scope(|scope| {
        let chain = &chain;
        let scans = &scans;
        let handles: Vec<_> = checked
            .chunks(per.max(1))
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|(id, record)| leftover_row(repo, chain, scans, id, record))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(joined).collect()
    });
    let mut out = rows.into_iter().collect::<Result<Vec<_>, _>>()?;
    out.extend(stale_inflight(repo, &chain)?);
    Ok((out, more))
}

/// How many views a listing reads at once.
const LEFTOVER_THREADS: usize = 8;

/// G735: the oldest, in seconds, a kept check of an ended change's view is shown.
const VIEW_CHECK_KEPT_S: u64 = 600;

/// The row of a checked view `id` of change `record`: its state, whether it holds work no
/// checkpoint records, and, once landed, whether it holds work newer than what landed.
fn leftover_row(
    repo: &Repo,
    chain: &Chain,
    scans: &std::collections::HashMap<String, crate::publish::Scan>,
    id: &str,
    record: &ChangeRecord,
) -> Result<Value, String> {
    let landed = scans
        .get(id)
        .is_some_and(|scan| !scan.publications.is_empty());
    let state = if landed {
        json!("landed")
    } else {
        json!(record.state)
    };
    let path = repo.view_path(id);
    let latest = chain.newest_draft(id).map_err(|error| error.message())?;
    let published = landed.then(|| last_revision(record, &latest));
    // G735: the view of an ended change is checked again only when what it holds moved, or
    // its last check is older than VIEW_CHECK_KEPT_S; `checked_s` says how old.
    let kept_key = (landed || ended(record.state))
        .then(|| view::stamp(&path))
        .flatten()
        .map(|stamp| {
            let view = path.display().to_string();
            let published = published.clone().unwrap_or_default();
            crate::facts::key(
                "view-check-1",
                "leftover",
                &[&view, &latest, &published, &stamp],
                None,
            )
        });
    let now = crate::live::unix_now();
    let kept = kept_key.as_ref().and_then(|key| {
        let text = String::from_utf8(crate::facts::get(&repo.common_dir, key)?).ok()?;
        let mut words = text.split(' ');
        let at: u64 = words.next()?.parse().ok()?;
        let uncheckpointed = words.next()? == "1";
        let newer_work = words.next()? == "1";
        (now.saturating_sub(at) <= VIEW_CHECK_KEPT_S).then_some((at, uncheckpointed, newer_work))
    });
    let checked_at = kept.map_or(now, |(at, _, _)| at);
    let uncheckpointed = if let Some((_, uncheckpointed, _)) = kept {
        json!(uncheckpointed)
    } else if view::exists(&path) {
        json!(view::uncheckpointed(&path, &latest).map_err(|error| error.message())?)
    } else {
        json!(null)
    };
    // After a landing, the view is releasable only when it holds no newer work than
    // the published revision. Newer work is kept, never cleaned away.
    let mut newer_work = false;
    if let Some(published) = published.as_deref().filter(|_| view::exists(&path)) {
        newer_work = match kept {
            Some((_, _, newer_work)) => newer_work,
            None => view::uncheckpointed(&path, published).map_err(|error| error.message())?,
        };
        let next = if newer_work {
            view::Journal::Published
        } else {
            view::Journal::Releasable
        };
        if view::journal(repo, id) != Some(next) {
            view::set_journal(repo, id, next)?;
        }
    }
    if kept.is_none()
        && let (Some(key), Some(uncheckpointed)) = (&kept_key, uncheckpointed.as_bool())
    {
        let text = format!(
            "{now} {} {}",
            u8::from(uncheckpointed),
            u8::from(newer_work)
        );
        crate::facts::put(&repo.common_dir, key, text.as_bytes());
    }
    Ok(json!({
        "change": id,
        "view": path.display().to_string(),
        "state": state,
        "age_s": view::age_s(repo, id),
        "uncheckpointed": uncheckpointed,
        "newer_work": newer_work,
        "checked_s": now.saturating_sub(checked_at),
        "journal": view::journal(repo, id),
    }))
}

/// The revision a view is measured against once its change ended: the change's last
/// published operation's, else its `latest` draft. `leftovers` and the G97 release
/// (`crate::start`) both read it, so a view `status` calls releasable is one `start` may release.
#[must_use]
pub fn last_revision(record: &ChangeRecord, latest: &str) -> String {
    record
        .operations
        .iter()
        .rev()
        .find(|op| op.state == crate::change::OpState::Published)
        .map_or_else(|| latest.to_owned(), |op| op.revision.clone())
}

/// The in-flight refs this store still holds whose operation ended or is gone (G173): an
/// executor that was killed mid-run left them. Each names its ref, its operation and the
/// object it holds; deleting the ref is the cleanup. A ref of an operation still running is
/// that operation's, and is not listed.
fn stale_inflight(repo: &Repo, chain: &Chain) -> Result<Vec<Value>, String> {
    let listed = repo
        .git
        .run(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            crate::names::INFLIGHT_PREFIX,
        ])
        .map_err(|error| error.message())?;
    let mut out = Vec::new();
    for line in listed.lines() {
        let Some((name, object)) = line.split_once(' ') else {
            continue;
        };
        let op_id = name.trim_start_matches(crate::names::INFLIGHT_PREFIX);
        let change = op_id.split_once('.').map_or(op_id, |(change, _)| change);
        let op = chain
            .read(change)
            .ok()
            .and_then(|(_, record)| record.operations.into_iter().find(|op| op.op_id == op_id));
        if op.as_ref().is_some_and(|op| !op.state.is_terminal()) {
            continue;
        }
        out.push(json!({
            "kind": "inflight",
            "ref": name,
            "change": change,
            "op_id": op_id,
            "object": object,
            "op_state": op.map(|op| op.state),
        }));
    }
    Ok(out)
}

/// The counted records on `tree` whose id begins, after the producer, with `prefix`.
fn records_named(
    repo: &Repo,
    registry: Option<&crate::registry::Registry>,
    tree: &str,
    prefix: &str,
) -> Result<Vec<EvidenceRecord>, String> {
    let all = evidence::counted(&repo.git, evidence::records_for(&repo.git, tree)?, registry)?;
    Ok(all
        .into_iter()
        .filter(|record| {
            record
                .id
                .split_once('/')
                .is_some_and(|(_, rest)| rest.starts_with(prefix))
        })
        .collect())
}

/// Worker time on `records`: the wall time bay measured around each adapter
/// run and the time the adapter reported for its units, each summed. A record that carries no
/// time still counts, as `untimed`.
fn cost(records: &[EvidenceRecord]) -> Value {
    let round = |sum: f64| (sum * 1000.0).round() / 1000.0;
    json!({
        "records": records.len(),
        "untimed": records.iter().filter(|record| record.seconds.is_none()).count(),
        "worker_seconds": round(records.iter().filter_map(|record| record.seconds).sum()),
        "unit_seconds": round(records.iter().map(EvidenceRecord::unit_seconds).sum()),
    })
}

/// How `describe` reads a change. The hook's path reads no evidence (its costs are `null`) and
/// only the input cache; a full read counts evidence under the registry and runs providers,
/// and asks the runtime adapter when `ask_runtime` (one named change). `copied`: when this
/// store's copy of the remote was fetched, in Unix seconds, when the read knows it.
enum Read {
    Cached,
    Full {
        registry: Option<crate::registry::Registry>,
        ask_runtime: bool,
        copied: Option<u64>,
    },
}

/// The cost of the change's last operation, over every record its attempts produced
/// (discarded attempts included), and of its landing, over the records on the landed tree that
/// the publishing operation made (`null` when not landed).
fn costs(
    repo: &Repo,
    record: &ChangeRecord,
    landed: Option<&crate::publish::Found>,
    registry: Option<&crate::registry::Registry>,
) -> Result<(Value, Value), String> {
    let mut op_records = Vec::new();
    for attempt in record.operations.last().map_or(&[][..], |op| &op.attempts) {
        let prefix = format!("{}-", attempt.candidate_id);
        op_records.extend(records_named(repo, registry, &attempt.tree, &prefix)?);
    }
    let publishing = landed.and_then(|found| {
        record
            .operations
            .iter()
            .rev()
            .find(|op| op.revision == found.revision)
            .map(|op| (found, op))
    });
    let landing = match publishing {
        Some((found, op)) => {
            let tree = repo
                .git
                .run(&["rev-parse", &format!("{}^{{tree}}", found.commit)])
                .map_err(|error| error.message())?;
            let prefix = format!("{}.", op.op_id);
            cost(&records_named(repo, registry, &tree, &prefix)?)
        }
        None => json!(null),
    };
    Ok((cost(&op_records), landing))
}

/// Required versions are derived on read at trunk. Only a live change has live inputs: a
/// landed, superseded or abandoned one keeps its state, and no provider runs for it. A ready
/// change is live: a moved input takes back the readiness it claims.
fn live_inputs(
    repo: &Repo,
    record: &ChangeRecord,
    landed: bool,
    trunk: &str,
    probe: Probe,
) -> Result<Vec<crate::inputs::Judgement>, String> {
    let live = record.state.is_live();
    if landed || !live {
        return Ok(Vec::new());
    }
    crate::inputs::judge(repo, record, trunk, probe)
}

/// A one-off status cannot watch a lease; it reports a suspected expiry from the age of the
/// holder's newest sign of life, its chain head or its last beat of its lease (G787), and never
/// claims. The age is judged at the time this store's copy was fetched, since the signs
/// are that copy's (G854, seen 2026-11-22: a read at 07:23:28 from a copy fetched at
/// 07:20:02 said a lease looked expired that its holder had beaten at 07:23:15). A read that knows
/// no time for its copy judges at the start of the store's last sweep, or else now.
fn lease(
    repo: &Repo,
    record: &ChangeRecord,
    op: &crate::change::Operation,
    published: bool,
    read: &Read,
) -> Value {
    if op.owner.is_none()
        || !matches!(
            op.state,
            crate::change::OpState::Running | crate::change::OpState::Checked
        )
        || published
    {
        return json!(null);
    }
    let age = repo
        .git
        .run(&[
            "log",
            "-1",
            "--format=%ct",
            &crate::change::change_ref(&record.id),
        ])
        .ok()
        .and_then(|time| time.trim().parse::<u64>().ok())
        .map(|time| time.max(crate::lease::beat_at(&repo.git, &record.id, op).unwrap_or(0)))
        .map(|time| copied(repo, read).saturating_sub(time));
    json!(
        if age.is_some_and(|age| age >= repo.config.lease().as_secs()) {
            "suspected expired"
        } else {
            "held"
        }
    )
}

/// When the store's copy that `read` reads was fetched, in Unix seconds: the read's own time
/// for it, or the start of the store's last sweep, or else now.
fn copied(repo: &Repo, read: &Read) -> u64 {
    match read {
        Read::Full {
            copied: Some(copied),
            ..
        } => *copied,
        _ => sweep::last(&repo.common_dir).map_or_else(crate::live::unix_now, |(_, unix)| unix),
    }
}

/// The completion dimensions, each from its own evidence, and the verdict of the profile
/// `[policy] profile` selects; never collapsed into "done". The hook's read reads no evidence,
/// so it confirms no runtime dimension and judges no profile (`profile` is `null`).
fn completion(
    repo: &Repo,
    record: &ChangeRecord,
    trunk: &str,
    landed: Option<&crate::publish::Found>,
    read: &Read,
) -> Result<Value, String> {
    let unchecked = landed.and_then(|found| unchecked(&repo.git, record, found));
    let checked = unchecked.is_none()
        && (landed.is_some()
            || record.operations.last().is_some_and(|op| {
                op.attempts
                    .last()
                    .is_some_and(|attempt| attempt.verdict == "pass")
            }));
    let mut out = completion_dimensions(repo, record, trunk, landed, read, checked)?;
    out["unchecked"] = json!(unchecked);
    Ok(out)
}

/// Why landed `found` was never checked, or `None` when it was: judged at its base by
/// [`crate::publish::unchecked_reason`] with the attempt that built it, fail closed.
fn unchecked(
    git: &crate::git::Git,
    record: &ChangeRecord,
    found: &crate::publish::Found,
) -> Option<&'static str> {
    let verdict = record
        .operations
        .iter()
        .flat_map(|op| op.attempts.iter())
        .find(|attempt| attempt.commit == found.commit)
        .map(|attempt| attempt.verdict.as_str());
    crate::publish::unchecked_reason(git, verdict, &found.commit)
}

/// The completion dimensions of [`completion`], with `checked` as judged there.
fn completion_dimensions(
    repo: &Repo,
    record: &ChangeRecord,
    trunk: &str,
    landed: Option<&crate::publish::Found>,
    read: &Read,
    checked: bool,
) -> Result<Value, String> {
    let Read::Full {
        registry,
        ask_runtime,
        ..
    } = read
    else {
        return Ok(json!({
            "merged": landed.is_some(),
            "checked": checked,
            "running": "unconfirmed",
            "effective": "unconfirmed",
            "runtime": null,
            "trust": null,
            "profile": null,
        }));
    };
    let (name, require) = selected_profile(repo, trunk, landed);
    // The adapter is asked only when its answer can change the verdict: the profile requires a
    // runtime dimension and a registry exists, without which nothing it prints could count.
    let needs_runtime = require.as_ref().is_ok_and(|profile| {
        profile.require.contains(&Need::Builtin(Dimension::Running))
            || profile
                .require
                .contains(&Need::Builtin(Dimension::Effective))
    });
    // N-21: under `signing = "approvals"` no producer signs, so nothing it prints counts.
    let signs_all = crate::registry::Registry::signing(registry.as_ref()).is_some();
    let ask = *ask_runtime && needs_runtime && signs_all;
    let (confirmed, runtime) = match landed {
        Some(found) => runtime(repo, record, found, registry.as_ref(), ask)?,
        None => (Confirmed::default(), json!(null)),
    };
    let mut met: Vec<Need> = [
        (Dimension::Published, landed.is_some()),
        (Dimension::Checked, checked),
        (Dimension::Running, !confirmed.running.is_empty()),
        (Dimension::Effective, !confirmed.effective.is_empty()),
    ]
    .into_iter()
    .filter_map(|(dimension, met)| met.then_some(Need::Builtin(dimension)))
    .collect();
    // G160: without a registry, or under `signing = "approvals"` (N-21), `checked` rests on
    // unsigned records alone. A runtime dimension never counts an unsigned record
    // ([`crate::runtime`]), and `published` is trunk's own fact.
    let mut unsigned: Vec<Need> = if !signs_all && checked {
        vec![Need::Builtin(Dimension::Checked)]
    } else {
        Vec::new()
    };
    // G150: the site's own dimensions, each judged for the landing; reported here and required
    // only through a profile, never in the landing verdict.
    let mut sites = serde_json::Map::new();
    for dimension in declared_dimensions(repo, trunk, landed) {
        let (state, records, rests_unsigned) = match landed {
            Some(found) => site_dimension(
                repo,
                &dimension,
                &record.id,
                found,
                trunk,
                registry.as_ref(),
            )?,
            None => ("missing", Vec::new(), false),
        };
        let need = Need::Site(dimension.name.clone());
        if matches!(state, "met" | "answered") {
            met.push(need.clone());
            if rests_unsigned {
                unsigned.push(need);
            }
        }
        sites.insert(
            dimension.name,
            json!({"state": state, "kind": dimension.kind, "producers": dimension.producers, "records": records}),
        );
    }
    let word = |ids: &[String]| {
        if ids.is_empty() {
            "unconfirmed"
        } else {
            "confirmed"
        }
    };
    Ok(json!({
        "merged": landed.is_some(),
        "checked": checked,
        "running": word(&confirmed.running),
        "effective": word(&confirmed.effective),
        "runtime": runtime,
        "trust": evidence::trust(registry.as_ref()),
        "dimensions": sites,
        "profile": completion::verdict(&name, require, &met, &unsigned),
    }))
}

/// G160: the evidence on the landed tree, or else on the last attempt's tree, each record named
/// `verified`, `unverifiable` or `unsigned`, under the result's `trust`. The hook's read reads
/// no evidence (`null`).
fn evidence_read(
    repo: &Repo,
    record: &ChangeRecord,
    landed: Option<&crate::publish::Found>,
    read: &Read,
) -> Result<Value, String> {
    let Read::Full { registry, .. } = read else {
        return Ok(json!(null));
    };
    let tree = match landed {
        Some(found) => Some(
            repo.git
                .run(&["rev-parse", &format!("{}^{{tree}}", found.commit)])
                .map_err(|error| error.message())?,
        ),
        None => record
            .operations
            .last()
            .and_then(|op| op.attempts.last())
            .map(|attempt| attempt.tree.clone()),
    };
    let Some(tree) = tree else {
        return Ok(json!(null));
    };
    let records = evidence::tagged(
        &repo.git,
        evidence::records_for(&repo.git, &tree)?,
        registry.as_ref(),
    )?;
    Ok(json!({
        "tree": tree,
        "trust": evidence::trust(registry.as_ref()),
        "records": records.iter().map(|(record, verified)| {
            let mut row = json!({
                "id": record.id,
                "kind": record.kind,
                "check": record.check.id,
                "verdict": record.verdict,
                "reasons": evidence::reasons(&record.units),
                "verified": verified,
            });
            // G1002: a check refused before it ran has no unit, so its record's `why` is the
            // only reason it gives; a status read names it as the merge's refusal does.
            if let Some(why) = &record.why {
                row["why"] = json!(why);
            }
            row
        }).collect::<Vec<_>>(),
    }))
}

/// The selected profile's name and requirement, both read where the change is judged: at the
/// landing's accepted base once landed, else at trunk. Neither the work tree's config nor the
/// landing itself selects or relaxes the profile it is judged by. A config or policy bay
/// cannot read there makes the requirement unknown.
fn selected_profile(
    repo: &Repo,
    trunk: &str,
    landed: Option<&crate::publish::Found>,
) -> (String, Result<completion::Profile, String>) {
    let at = landed.map_or_else(|| trunk.to_owned(), |found| format!("{}^1", found.commit));
    let config = match crate::config::Config::at(&repo.git, &at) {
        Ok(config) => config,
        Err(why) => return (repo.config.profile().to_owned(), Err(why)),
    };
    let name = config.profile().to_owned();
    let require = match crate::policy::load_at(&repo.git, &at) {
        Ok(policy) => completion::requirement(
            &name,
            &policy.map(|policy| policy.profiles).unwrap_or_default(),
        ),
        Err(error) => Err(String::from(error)),
    };
    (name, require)
}

/// The `[[dimension]]` tables of the policy a change is judged by: at the landing's accepted
/// base once landed, else at trunk, as [`selected_profile`] reads it (G150).
fn declared_dimensions(
    repo: &Repo,
    trunk: &str,
    landed: Option<&crate::publish::Found>,
) -> Vec<completion::SiteDimension> {
    let at = landed.map_or_else(|| trunk.to_owned(), |found| format!("{}^1", found.commit));
    crate::policy::load_at(&repo.git, &at)
        .ok()
        .flatten()
        .map(|policy| policy.dimensions)
        .unwrap_or_default()
}

/// G150: one site dimension of a landing. Records count when they are of the dimension's kind,
/// from one of its producers, about that landing commit (never a tree alone: K11b), and, with a
/// registry, verify against the class file their kind names (K11c). A non-pass record is
/// answered only by a later landing whose `Fixes:`, `Reverts:` or `Supersedes:` names the
/// change, never by a later pass (G29, K11a). Returns the state (`met`, `answered`, `rejected`
/// or `missing`), the counted record ids, and whether they rest on unsigned records alone.
fn site_dimension(
    repo: &Repo,
    dimension: &completion::SiteDimension,
    change: &str,
    found: &crate::publish::Found,
    trunk: &str,
    registry: Option<&crate::registry::Registry>,
) -> Result<(&'static str, Vec<String>, bool), String> {
    let git = &repo.git;
    // The producers' notes refs, which this box may not hold yet; one that has none is no
    // error: its records are missing.
    for producer in &dimension.producers {
        let _ = repo.fetch_refs(&[evidence::notes_ref(producer)]);
    }
    let tree = git
        .run(&["rev-parse", &format!("{}^{{tree}}", found.commit)])
        .map_err(|error| error.message())?;
    let mut counted = Vec::new();
    for record in evidence::records_for(git, &tree)? {
        if record.kind != dimension.kind
            || !dimension.producers.contains(&record.producer.name)
            || record.subject.commit != found.commit
        {
            continue;
        }
        // N-21: under `signing = "approvals"` only an approval must verify.
        if let Some(registry) = registry
            && evidence::signed_kind(registry, &record.kind)
            && !record.verifies_in(git, registry)?
        {
            continue;
        }
        counted.push(record);
    }
    let ids = counted.iter().map(|record| record.id.clone()).collect();
    let unsigned = registry
        .is_none_or(|registry| !evidence::signed_kind(registry, &dimension.kind))
        && !counted.is_empty();
    if counted.is_empty() {
        return Ok(("missing", ids, false));
    }
    if counted
        .iter()
        .all(|record| record.verdict == evidence::Verdict::Pass)
    {
        return Ok(("met", ids, unsigned));
    }
    let answered = crate::lineage::RELATIONS.iter().any(|(_, trailer)| {
        git.run(&[
            "log",
            "--first-parent",
            "--format=%H",
            &format!("--grep=^{trailer}: {change}$"),
            &format!("{}..{trunk}", found.commit),
        ])
        .is_ok_and(|out| !out.trim().is_empty())
    });
    Ok((
        if answered { "answered" } else { "rejected" },
        ids,
        unsigned,
    ))
}

/// The counted runtime records on landed `found`'s tree. When `ask` and they do not confirm
/// both runtime dimensions, the runtime adapter is asked too, and what it printed that counts
/// is counted for this read; nothing is written. An adapter that fails confirms nothing and is
/// named, never read as a pass.
fn runtime(
    repo: &Repo,
    record: &ChangeRecord,
    found: &crate::publish::Found,
    registry: Option<&crate::registry::Registry>,
    ask: bool,
) -> Result<(Confirmed, Value), String> {
    let tree = repo
        .git
        .run(&["rev-parse", &format!("{}^{{tree}}", found.commit)])
        .map_err(|error| error.message())?;
    let mut records = evidence::records_for(&repo.git, &tree)?;
    let count = |records: &[EvidenceRecord]| {
        crate::runtime::confirmed(&repo.git, records.to_vec(), registry, &found.commit)
    };
    let mut confirmed = count(&records)?;
    let (mut adapter, mut error, mut refused, mut skipped) = ("not asked", None, Vec::new(), None);
    if ask && (confirmed.running.is_empty() || confirmed.effective.is_empty()) {
        match crate::runtime::observe(repo, &record.id, &found.commit, &tree, registry) {
            Ok(crate::runtime::Asked::Unconfigured) => adapter = "unconfigured",
            // G1141: the box's choice, never a failure.
            Ok(crate::runtime::Asked::Skipped(why)) => {
                adapter = "skipped";
                skipped = Some(why);
            }
            Ok(crate::runtime::Asked::Ran(observed)) => {
                adapter = "ran";
                refused = observed.refused;
                records.extend(observed.kept);
                confirmed = count(&records)?;
            }
            Err(why) => {
                adapter = "failed";
                error = Some(why);
            }
        }
    }
    Ok((
        confirmed.clone(),
        json!({
            "running": confirmed.running,
            "effective": confirmed.effective,
            "adapter": adapter,
            "error": error,
            "skipped": skipped,
            "refused": refused,
        }),
    ))
}

/// G91: the post-publication checks of landed `landed`, each pending until a record for its
/// tree, or a pass or flaky run of a newer landing on `trunk` that answers it, arrives
/// ([`crate::publish::post_checks_on_trunk`]); `null` when not landed, or on the
/// hook's read, which reads no evidence. A record arrives from a runner elsewhere, so while one
/// is pending the other producers' evidence is fetched first. A fault is named, never hidden.
fn post_checks(
    repo: &Repo,
    landed: Option<&crate::publish::Found>,
    trunk: &str,
    read: &Read,
) -> Value {
    let (Some(found), Read::Full { registry, .. }) = (landed, read) else {
        return json!(null);
    };
    let judge =
        || crate::publish::post_checks_on_trunk(&repo.git, &found.commit, trunk, registry.as_ref());
    let pending = |rows: &[Value]| rows.iter().any(|row| row["state"] == "pending");
    let rows = match judge() {
        Ok(rows) if pending(&rows) => {
            repo.fetch_evidence_once(&crate::signing::Keys::load(&repo.git));
            judge()
        }
        other => other,
    };
    rows.map_or_else(|why| json!({"unread": why}), Value::from)
}

/// G245: the approvals the last operation of `record` waits on, when it is held with
/// `APPROVAL_PENDING` and the read is full: who can approve and the candidate to name, judged
/// like its land. An approver's clone may hold no registry yet: who can approve is then read
/// from the remote's, never reported as nobody.
fn approval_of(repo: &Repo, record: &ChangeRecord, read: &Read) -> Result<Option<Value>, String> {
    let Read::Full { registry, .. } = read else {
        return Ok(None);
    };
    approval_pending(repo, record, registry.as_ref())
}

/// G245: the `operation.approval` of `bay status` for `record`, read with `registry` (the
/// repository's, when it holds one): each approval check still owed, who can give it, the paths
/// it covers, and the candidate to name; `None` when the last operation is not held with
/// `APPROVAL_PENDING`. `bay waiting` and `bay approve` (G280, G281) read it here, so all three
/// name one candidate.
///
/// # Errors
///
/// A git fault reading the registry.
pub fn approval_pending(
    repo: &Repo,
    record: &ChangeRecord,
    registry: Option<&crate::registry::Registry>,
) -> Result<Option<Value>, String> {
    let Some(op) = record.operations.last() else {
        return Ok(None);
    };
    let held = op.outcome.as_deref().and_then(Reason::from_code) == Some(Reason::ApprovalPending);
    let Some(attempt) = op.attempts.last().filter(|_| held) else {
        return Ok(None);
    };
    let fetched = if registry.is_none() {
        repo.fetch_registry();
        crate::registry::Registry::current(&repo.git)?
    } else {
        None
    };
    // G292: an earlier candidate's approval holds while the files it covers are unchanged.
    let mut approval = match crate::publish::pending_approval(
        &repo.git,
        (
            attempt.base.as_str(),
            attempt.commit.as_str(),
            attempt.tree.as_str(),
        ),
        &crate::throughput::candidates_of(record),
        registry.or(fetched.as_ref()),
    ) {
        Ok(Some(approval)) => approval,
        Ok(None) => return Ok(None),
        Err(why) => return Ok(Some(json!({"unread": why}))),
    };
    // G281: the one command an approver runs to answer it.
    approval["approve"] = json!(format!("bay approve {}", record.id));
    Ok(Some(approval))
}

/// What an operation carries beside its state: G658, the work a refused operation would undo;
/// G915, the machines whose check gave no answer and handed it on, when there are any; G1179, the
/// advice of one bay opened again.
fn carried(op: &crate::change::Operation, operation: &mut Value) {
    if let Some(undoes) = &op.undoes {
        operation["undoes"] = json!(undoes);
    }
    if !op.unable.is_empty() {
        operation["unable"] = json!(op.unable);
    }
    // G1179: one bay opened again sends its author to merge it again or give it up.
    crate::result::advise_reopened(operation);
}

/// What an operation under way waits on, besides its place: a worker for the
/// environments no worker answered for, and whether a live runner serves them all together
/// (G817); G177, a conflict with trunk the executor found while
/// the operation waits behind the queue's head, as `MERGE_CONFLICT` with its paths, so its
/// agent can refresh before the head reaches it.
fn waiting(
    repo: &Repo,
    (record, trunk): (&ChangeRecord, &str),
    op: &crate::change::Operation,
    operation: &mut Value,
) {
    if op.unavailable.is_some() {
        operation["waiting_for"] = json!("worker");
        // G973: every environment its candidate needs, as a runner judges it
        // (`crate::publish::needed`), and each check its own policy moves.
        let whole = crate::publish::waits_whole(repo, record, op, Some(trunk));
        // G817 (seen 2026-11-20): a change waited 2.6 hours for a worker that served
        // both its environments while each live runner served one, and status said it was being
        // checked. A runner takes such a change only when its box serves every one of them.
        // G1100: judged on the runners' presences this read fetched (`crate::fleet`), never on
        // the store's own presence refs, which a status read does not fetch; null when that copy
        // is too old to judge (an unknown is never "no live runner").
        let together = crate::fleet::executors(repo)
            .ok()
            .flatten()
            .and_then(|rows| crate::flow::served_together(&rows, &whole.environments));
        operation["environments"] = json!(whole.environments);
        operation["served_together"] = json!(together);
        if together == Some(false) && !whole.moved.is_empty() {
            operation["moved"] = whole.moved_rows();
        }
    }
    if let Some(conflict) = &op.early_conflict {
        let reason = Reason::MergeConflict;
        operation["conflict"] = json!({
            "reason": reason.code(),
            "conflicts": conflict.paths,
            "trunk": conflict.trunk,
            "allowed": reason.allowed(),
            "retry_when": reason.retry_when(),
            "next_step": reason.next(),
        });
        // G766 (seen 2026-11-16: a change waited in line for 30 minutes saying "it
        // waits its turn, nothing to do" while its own row named a conflict with main that would
        // refuse it at the head): a known conflict decides what the change waits for. Its author
        // acts, now, not bay in its turn.
        operation["retry_when"] = json!(reason.retry_when());
        operation["next_step"] = json!(reason.next());
        operation["allowed"] = json!(reason.allowed());
    }
}

/// An operation that ended shows its terminal record's timing.
fn timing_of(terminal: &[Value], op_id: &str) -> Option<Value> {
    terminal
        .iter()
        .rev()
        .filter(|entry| entry["op_id"] == op_id)
        .find_map(crate::timing::from_terminal)
}

/// What the record of `op` is: `published`, the id of its newest receipt (synced or in
/// `unsynced`), an outcome in the chain, or `missing`.
/// The newest receipt of `op`, synced or not.
fn newest_receipt<'a>(
    record: &'a ChangeRecord,
    unsynced: &[&'a Receipt],
    op: &crate::change::Operation,
) -> Option<&'a Receipt> {
    record
        .receipts
        .iter()
        .chain(unsynced.iter().copied())
        .rev()
        .find(|receipt| receipt.op_id.as_deref() == Some(op.op_id.as_str()))
}

/// G603: a fault stops an operation with no outcome, so no reason says why or what to do; its
/// receipt does.
fn fault(
    record: &ChangeRecord,
    unsynced: &[&Receipt],
    op: &crate::change::Operation,
    published: bool,
) -> Option<Value> {
    let stopped = matches!(
        op.state,
        crate::change::OpState::Blocked | crate::change::OpState::Failed
    );
    if published || op.outcome.is_some() || !stopped {
        return None;
    }
    let receipt = newest_receipt(record, unsynced, op)?;
    Some(json!({
        "step": receipt.step,
        "why": receipt.detail.as_str(),
        "recovery": receipt.recovery,
    }))
}

fn receipt_state(
    record: &ChangeRecord,
    unsynced: &[&Receipt],
    op: &crate::change::Operation,
    published: bool,
) -> Value {
    let receipt = newest_receipt(record, unsynced, op).map(|receipt| receipt.id.clone());
    // Never success without proof: an unpublished operation with no outcome and no receipt
    // has a missing record.
    match (&receipt, published, &op.outcome) {
        (_, true, _) => json!("merged"),
        (Some(id), false, _) => json!(id),
        (None, false, Some(_)) => json!("outcome recorded in the chain"),
        (None, false, None) => json!("missing"),
    }
}

/// G755 (seen 2026-11-16: busy people want to know at once when their change is on main):
/// an operation in the line names its place and how many live places are ahead of it, read from
/// this store's queue refs with no call to the remote. When the line reaches it is the change's
/// `eta` (G786), which replaced the pace of main this row once gave: that range held 6% of the
/// outcomes on a busy store.
fn line_of(places: &[crate::queue::Place], op_id: &str) -> Option<Value> {
    let at = places.iter().position(|place| place.entry.op_id == op_id)?;
    Some(json!({
        "place": at + 1,
        "ahead": at,
        "of": places.len(),
    }))
}

/// What one read learns once for every change it describes (G772: a read whose Git calls grow
/// with the live changes is a defect): the line as this store holds it, and what the landings
/// of the estimate's window say (G786). Each is read when a change first needs it.
#[derive(Default)]
struct Shared {
    /// The trunk commit the read judges at.
    trunk: String,
    /// G1369: whether a cached read estimates too; a full one always does.
    estimates: bool,
    places: std::sync::OnceLock<Option<Vec<crate::queue::Place>>>,
    past: std::sync::OnceLock<Option<crate::eta::Past>>,
    runners: std::sync::OnceLock<Option<Vec<Value>>>,
}

impl Shared {
    fn at(trunk: &str) -> Self {
        Self {
            trunk: trunk.to_owned(),
            ..Self::default()
        }
    }

    /// G786d: the runners' presences as this store last fetched them ([`crate::fleet::executors`]).
    fn runners(&self, repo: &Repo) -> Option<&[Value]> {
        self.runners
            .get_or_init(|| crate::fleet::executors(repo).ok().flatten())
            .as_deref()
    }

    fn places(&self, repo: &Repo) -> Option<&[crate::queue::Place]> {
        self.places
            .get_or_init(|| crate::queue::Queue::live_here(repo).ok())
            .as_deref()
    }

    fn past(&self, repo: &Repo, now: u64) -> Option<&crate::eta::Past> {
        self.past
            .get_or_init(|| {
                // The line's cases count the places ahead of each when it joined, so the
                // landings before the window are read too: one window more.
                let since = now.saturating_sub(2 * crate::eta::WINDOW_S);
                let records = crate::log::published_since(&repo.git, since).ok()?;
                Some(crate::eta::Past::of(&records, now))
            })
            .as_ref()
    }
}

/// How long a draft's agent is idle before its estimate says so.
const IDLE_SAID_S: u64 = 5 * 60;

/// G786: the estimate of when live change `record` is on main ([`crate::eta`]), from the stage
/// it is in: a draft counts from its start; a sent operation from its request (`elapsed_s`); one
/// in line by the places ahead of it (`operation.line`); one a runner holds from its claim
/// (`claimed_s`). A draft or a sent change joins the whole line. An operation that stopped, or
/// waits for a person's yes, has no estimate until someone acts. It names `main`, the branch's
/// own name, and `speedups`: what would bring it sooner, each with the seconds it would save
/// (null when no case measures it).
fn eta_of(
    repo: &Repo,
    record: &ChangeRecord,
    operation: &Value,
    activity: Option<&Value>,
    shared: &Shared,
    now: u64,
) -> Value {
    use crate::change::OpState;
    use crate::eta::{Live, Stage};
    let op = record.operations.last();
    if let Some(op) = op.filter(|op| {
        op.state == OpState::Blocked
            && (crate::publish::awaits_approval(op) || !crate::publish::asked_again(op))
    }) {
        let why = if crate::publish::awaits_approval(op) {
            "it waits for a person's yes"
        } else {
            "it stopped: next_step says who acts"
        };
        return json!({"stage": "stopped", "main": repo.trunk(), "on_main_at": null, "why": why});
    }
    let line_length = shared.places(repo).map_or(0, <[_]>::len) as u64;
    let under_way = op.is_some_and(|op| !op.state.is_terminal());
    let live = match op {
        Some(op) if under_way && op.owner.is_some() => Live {
            stage: Stage::AtHead,
            elapsed_s: operation["claimed_s"].as_u64(),
            ahead: 0,
        },
        Some(_) if under_way && operation["line"].is_object() => Live {
            stage: Stage::InLine,
            elapsed_s: Some(0),
            ahead: operation["line"]["ahead"].as_u64().unwrap_or(0),
        },
        Some(_) if under_way => Live {
            stage: Stage::Sent,
            elapsed_s: operation["elapsed_s"].as_u64(),
            ahead: line_length,
        },
        _ => Live {
            stage: Stage::Draft,
            elapsed_s: record.started_at.map(|at| now.saturating_sub(at)),
            ahead: line_length,
        },
    };
    let Some(past) = shared.past(repo, now) else {
        return json!({
            "stage": live.stage.name(),
            "main": repo.trunk(),
            "on_main_at": null,
            "why": "the landings of the last hours could not be read",
        });
    };
    let mut eta = crate::eta::estimate(past, &live, now);
    eta["main"] = json!(repo.trunk());
    // G786d: the check environments it may wait for, and how many live runners serve each.
    let runners = shared.runners(repo);
    let needs: Vec<(String, Option<u64>)> = crate::policy::load_at(&repo.git, &shared.trunk)
        .ok()
        .flatten()
        .map(|policy| crate::eta::environments_of(&policy, record))
        .unwrap_or_default()
        .into_iter()
        .map(|name| {
            let live = runners
                .and_then(|rows| crate::flow::serving(rows, &name))
                .map(|(live, _)| live);
            (name, live)
        })
        .collect();
    eta["environments"] = needs
        .iter()
        .map(|(name, live)| json!({"environment": name, "runners": live}))
        .collect();
    let mut speedups = speedups(&live, &eta, activity);
    speedups.extend(thin_environments(&live, &needs, runners));
    eta["speedups"] = json!(speedups);
    eta
}

/// G786d: a change not yet held that may wait for checks in an environment no live runner
/// serves, or only one while others run elsewhere, is told so: more runners there let it go
/// sooner. No case measures by how much, so `saves_s` is null.
fn thin_environments(
    live: &crate::eta::Live,
    needs: &[(String, Option<u64>)],
    runners: Option<&[Value]>,
) -> Vec<Value> {
    if live.stage == crate::eta::Stage::AtHead {
        return Vec::new();
    }
    let all = runners.map_or(0, |rows| {
        rows.iter()
            .filter(|row| row["readable"] == true && row["stale"] == false)
            .count()
    });
    needs
        .iter()
        .filter_map(|(name, serving)| match serving {
            Some(0) => Some(format!(
                "Your change waits for checks in {name}, which no live runner serves: start a runner that serves it."
            )),
            Some(1) if all > 1 => Some(format!(
                "Your change waits for checks in {name}, which only one runner serves: a second runner for it lets changes there go sooner."
            )),
            _ => None,
        })
        .map(|what| json!({"what": what, "saves_s": null}))
        .collect()
}

/// G786: what would bring a change sooner, said where its agent can act on it. A draft whose
/// agent has been idle, or waits on a person, for [`IDLE_SAID_S`] or more would save what
/// remains of its draft by being sent now.
fn speedups(live: &crate::eta::Live, eta: &Value, activity: Option<&Value>) -> Vec<Value> {
    let mut out = Vec::new();
    if live.stage == crate::eta::Stage::Draft
        && let Some(activity) = activity
        && let Some(age) = activity["age_s"].as_u64().filter(|age| *age >= IDLE_SAID_S)
    {
        let span = crate::eta::plain_span(age);
        let what = match activity["kind"].as_str() {
            Some("waiting") => Some(format!(
                "Your agent has waited on you for {span} with this change not sent: answer it, or send the change with `bay merge`."
            )),
            Some("idle") => Some(format!(
                "Your agent has been idle for {span} with this change not sent: send it with `bay merge`, or tell your agent to go on."
            )),
            Some("ended") => Some(format!(
                "The session that holds this change ended {span} ago with it not sent: send it with `bay merge`, or pick it up with `bay start`."
            )),
            _ => None,
        };
        if let Some(what) = what {
            out.push(json!({
                "what": what,
                "saves_s": eta["stages"][0]["remaining_s"]["likely"],
            }));
        }
    }
    out
}

/// What an operation under way says beyond its state: what it waits on ([`waiting`]), its place
/// in the line (G755, [`line_of`]), and, while a runner holds it, how long since that runner
/// claimed it (G757, `claimed_s`).
fn under_way(
    repo: &Repo,
    shared: &Shared,
    record: &ChangeRecord,
    op: &crate::change::Operation,
    operation: &mut Value,
) {
    let change = record.id.as_str();
    waiting(repo, (record, &shared.trunk), op, operation);
    operation["line"] = shared
        .places(repo)
        .and_then(|places| line_of(places, &op.op_id))
        .unwrap_or(Value::Null);
    if op.owner.is_some() {
        operation["claimed_s"] =
            claimed_s(repo, change, &op.op_id).map_or(Value::Null, |s| json!(s));
    }
}

/// G757 (seen 2026-11-16: a panel draws the head's check against the line's typical check
/// time, and the operation's `elapsed_s` counts from its request, not its claim): seconds since
/// the current runner claimed `op_id`, from that claim's commit in the change's chain as this
/// store holds it.
fn claimed_s(repo: &Repo, change: &str, op_id: &str) -> Option<u64> {
    let grep = format!("--grep=^claim {op_id} ");
    let at: u64 = repo
        .git
        .run(&[
            "log",
            "-1",
            "--first-parent",
            "--format=%ct",
            &grep,
            &crate::change::change_ref(change),
        ])
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(crate::live::unix_now().saturating_sub(at))
}

/// G776 (seen 2026-11-17: a change waited 171 minutes on another, and its status said
/// only that it waits): each change `record` names in `after`, under an operation under way, read
/// from this machine's records with no remote: its state, its latest operation's state and outcome,
/// and its actor.
fn after_here(
    repo: &Repo,
    record: &ChangeRecord,
    published: bool,
    op: &crate::change::Operation,
    operation: &mut Value,
) {
    if record.after.is_empty() || published || op.state.is_terminal() {
        return;
    }
    let chain = Chain::new(&repo.git);
    operation["after"] = record
        .after
        .iter()
        .map(|change| match chain.read(change) {
            Ok((_, record)) => {
                let op = record.operations.last();
                json!({
                    "change": change,
                    "state": record.state,
                    "submitted": op.is_some_and(|op| !op.state.is_terminal()),
                    "operation": op.map(|op| op.state),
                    "outcome": op.and_then(|op| op.outcome.clone()),
                    "actor": record.actor.name,
                })
            }
            Err(_) => json!({"change": change, "state": null}),
        })
        .collect();
}

fn describe(
    repo: &Repo,
    record: &ChangeRecord,
    trunk: &str,
    unsynced: &[&Receipt],
    read: &Read,
    shared: &Shared,
) -> Result<Value, String> {
    let found = scan(&repo.git, &record.base_first, trunk, &record.id)?;
    let landed = found.publications.first();
    let ((op_cost, landing_cost), probe) = match read {
        Read::Full { registry, .. } => {
            (costs(repo, record, landed, registry.as_ref())?, Probe::Run)
        }
        Read::Cached => ((json!(null), json!(null)), Probe::Cached),
    };
    let judged = live_inputs(repo, record, landed.is_some(), trunk, probe)?;
    let state = if landed.is_some() {
        "landed".to_owned()
    } else {
        serde_json::to_value(crate::inputs::derived_state(&judged).unwrap_or(record.state))
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    let terminal = crate::log::records_for(&repo.git, &record.id)?;
    let mut operation = record.operations.last().map(|op| {
        let published = landed.is_some_and(|found| found.revision == op.revision);
        let record_state = receipt_state(record, unsynced, op, published);
        let reason = op.outcome.as_deref().and_then(Reason::from_code);
        let lease = lease(repo, record, op, published, read);
        let mut operation = json!({
            "bisect": bisect_step(repo, record, op, &lease),
            "lease": lease,
            "owner": op.owner,
            "receipt": record_state,
            "allowed": reason.map(Reason::allowed),
            "retry_when": reason.map(Reason::operation_retry_when),
            "next_step": reason.map(Reason::next),
            "op_id": op.op_id,
            "state": if landed.is_some_and(|found| found.revision == op.revision) { json!("published") } else { json!(op.state) },
            "outcome": op.outcome,
            "attempts": op.attempts.len(),
            // G644: whether a runner will ask this blocked operation again by itself.
            "asked_again": crate::publish::asked_again(op),
            "trunk_moved": op.trunk_moved,
            "policy_changed": op.policy_changed,
            "publish_retries": op.publish_retries,
            "candidate": op.attempts.last().map(|attempt| &attempt.candidate_id),
            "published": landed.is_some_and(|found| found.revision == op.revision),
            "cost": op_cost,
        });
        // G80: an operation under way says how long it has been and what comes next.
        if !published && !op.state.is_terminal() {
            let (elapsed, _, next) = crate::publish::progress(&repo.git, op);
            operation["elapsed_s"] = json!(elapsed);
            operation["next"] = json!(next);
        }
        if !published && !op.state.is_terminal() && op.state != crate::change::OpState::Blocked {
            under_way(repo, shared, record, op, &mut operation);
        }
        carried(op, &mut operation);
        // G1169: a blocked operation names why, as the refusal that blocked it did.
        if let Some(why) = &op.blocked_why {
            operation["why"] = json!(why);
        }
        // G776: a change held until others merge (`--after`) names each one and where it stands.
        after_here(repo, record, published, op, &mut operation);
        if let Some(fault) = fault(record, unsynced, op, published) {
            operation["fault"] = fault;
        }
        if let Some(timing) = timing_of(&terminal, &op.op_id) {
            operation["timing"] = timing;
        }
        operation
    });
    // G245: a change held for an approval names who can give it and the candidate to name.
    if let (Some(operation), Some(approval)) =
        (operation.as_mut(), approval_of(repo, record, read)?)
    {
        operation["approval"] = approval;
    }
    let row = json!({
        "change": record.id,
        "intent": record.intent.reference,
        "lane": record.lane,
        "from": record.from,
        "state": state,
        "recorded_state": record.state,
        "landed": landed.map(|found| &found.commit),
        "landing_cost": landing_cost,
        "inputs": crate::inputs::to_json(judged.iter()),
        "invalidations": crate::inputs::to_json(judged.iter().filter(|judgement| judgement.is_stale())),
        "validated_candidate": record.validated_candidate,
        "operation": operation,
        "anomalies": found.anomalies.iter().map(|anomaly| json!({
            "commit": anomaly.commit,
            "why": "carries the Change-Id but is not a verified merge",
        })).collect::<Vec<_>>(),
        "completion": completion(repo, record, trunk, landed, read)?,
        "evidence": evidence_read(repo, record, landed, read)?,
        "post_checks": post_checks(repo, landed, trunk, read),
        "retention_cut": record.retention_cut,
        "terminal": terminal,
        "receipts": receipts_of(record, unsynced),
    });
    Ok(live_fields(repo, record, landed, read, shared, row))
}

/// While a runner holds `op` (its `lease` is not null), the step of a red
/// batch's search that its check is.
fn bisect_step(
    repo: &Repo,
    record: &ChangeRecord,
    op: &crate::change::Operation,
    lease: &Value,
) -> Value {
    if lease.is_null() {
        return Value::Null;
    }
    crate::lease::bisect_of(&repo.git, &record.id, op)
        .and_then(|step| serde_json::to_value(step).ok())
        .unwrap_or(Value::Null)
}

/// The receipts of change `record`: those on the remote, then `unsynced`.
fn receipts_of(record: &ChangeRecord, unsynced: &[&Receipt]) -> Vec<Value> {
    record
        .receipts
        .iter()
        // Synced means on the remote: a receipt whose pending file remains is not, even when the
        // local chain already holds it.
        .filter(|receipt| !unsynced.iter().any(|pending| pending.id == receipt.id))
        .map(|receipt| {
            json!({
                "id": receipt.id, "op_id": receipt.op_id, "step": receipt.step, "reason": receipt.reason,
                "recovery": receipt.recovery, "at": receipt.at, "synced": true,
                "why": crate::result::refusal_why(Some(&receipt.detail)),
            })
        })
        .chain(unsynced.iter().map(|receipt| {
            json!({
                "id": receipt.id, "op_id": receipt.op_id, "step": receipt.step, "reason": receipt.reason,
                "recovery": receipt.recovery, "at": receipt.at, "age_s": receipts::age_s(receipt), "synced": false,
                "why": crate::result::refusal_why(Some(&receipt.detail)),
            })
        }))
        .collect()
}

/// G786: change `record`'s `row` with when it was started and, when it is live and will land
/// (not `landed`, ended or in a sandbox lane), what its agent did last and, on a full read or one
/// that asks for it, when it is on main.
fn live_fields(
    repo: &Repo,
    record: &ChangeRecord,
    landed: Option<&crate::publish::Found>,
    read: &Read,
    shared: &Shared,
    mut row: Value,
) -> Value {
    row["started_at"] = json!(record.started_at);
    row["paused"] = crate::pause::row(record, crate::live::unix_now());
    let lands = landed.is_none() && !ended(record.state) && record.lane.is_none();
    let now = crate::live::unix_now();
    let activity = lands
        .then(|| crate::session::last_activity(repo, record, now))
        .flatten();
    if lands && (shared.estimates || matches!(read, Read::Full { .. })) {
        let operation = row["operation"].clone();
        row["eta"] = eta_of(repo, record, &operation, activity.as_ref(), shared, now);
    } else {
        row["eta"] = Value::Null;
    }
    row["last_activity"] = json!(activity);
    row
}

/// G1366 (measured 2026-12-28 in a repository of some 50 agents: a listing was 25 KB, of it 18 KB
/// the flow of the other agents and of each configuration, and an agent reads it as its own
/// context): `listing` with the `by_actor` rows of `named` alone and no `configurations`.
/// `detail.flow.left_out` counts what is not shown and names the command that shows it. A program
/// passes `--json` and reads every row (`named` is then `None`); a result with no flow is unchanged.
pub fn shorten(listing: &mut BayResult, named: Option<&[String]>) {
    let Some(named) = named else {
        return;
    };
    let Some(flow) = listing
        .detail
        .as_mut()
        .and_then(|detail| detail.get_mut("flow"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let mut actors = 0;
    if let Some(rows) = flow.get_mut("by_actor").and_then(Value::as_array_mut) {
        let all = rows.len();
        rows.retain(|row| named.iter().any(|name| row["actor"] == json!(name)));
        actors = all - rows.len();
    }
    let configurations = flow
        .remove("configurations")
        .and_then(|rows| rows.as_array().map(Vec::len))
        .unwrap_or(0);
    if actors + configurations > 0 {
        flow.insert(
            "left_out".to_owned(),
            json!({
                "actors": actors,
                "configurations": configurations,
                "shown_by": "bay status --json",
            }),
        );
    }
}
