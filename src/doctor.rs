//! `bay doctor`: the capability probe, and the `bay`
//! row of `bay update` (installed version, newest recorded release, pin).
//!
//! Doctor reads. It writes no settings file and no Git config. In a work repository whose
//! remote answers, it publishes its verdict on this machine's live summary (G314,
//! `crate::live::publish_doctor`), so `bay status --all` shows every machine's readiness.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::agent_settings;
use crate::commit_graph::State as GraphState;
use crate::config::Config;
use crate::git::{self, Git, GitError, RepoInfo};
use crate::host;
use crate::repo::{Bootstrap, Fetch, OpenError, Repo};
use crate::result::{BayResult, Decision, Reason};
use crate::skill;
use crate::version::{
    CLAUDE_HOOK_MINIMUM, CODEX_HOOK_MINIMUM, GIT_FLOOR_AGENT_VIEW, GIT_FLOOR_ANY,
    GIT_FLOOR_EXECUTOR, GIT_FLOOR_HOSTED_TRUNK, GIT_RECOMMENDED, GIT_SHARED_CACHE, Version,
};

/// Where `bay install` records the digest of the hook entries that are not bay's.
pub const UNRELATED_HOOKS_KEY: &str = "bay.unrelated-hooks-digest";

const CLAUDE_RECOVERY: &str =
    "upgrade Claude Code, or remove [agent] product = \"claude\" from the config";

const CLAUDE_ABSENT: &str =
    "install Claude Code, or remove [agent] product = \"claude\" from the config";

const CODEX_ABSENT: &str = "install Codex, or remove [agent] product = \"codex\" from the config";

const CODEX_RECOVERY: &str = "upgrade Codex or run without the Codex plugin";

/// An agent product's program on this box, where its adapter is configured.
enum Program {
    NotConfigured,
    Absent,
    Found(Version),
}

#[derive(Default)]
struct Report {
    rows: Vec<Value>,
    first_red: Option<Reason>,
    /// The tool the first red reason names, for `TOOL_BELOW_FLOOR` and `TOOL_ABSENT`.
    first_tool: Option<&'static str>,
    /// The first red row that is not a version, as the doctor field names it.
    doctor_note: Option<&'static str>,
    /// G305: whether bay guards this repository's Git here (`detail.guard`).
    guard: Option<Value>,
}

impl Report {
    fn red(&mut self, reason: Reason, note: Option<&'static str>) {
        self.first_red.get_or_insert(reason);
        if let Some(note) = note {
            self.doctor_note.get_or_insert(note);
        }
    }

    /// [`Report::red`] for a tool below its floor or absent: `detail.tool` names it when this is
    /// the first red reason.
    fn red_tool(&mut self, reason: Reason, tool: &'static str, note: Option<&'static str>) {
        if self.first_red.is_none() {
            self.first_tool = Some(tool);
        }
        self.red(reason, note);
    }
}

#[must_use]
pub fn doctor(dir: &Path) -> BayResult {
    doctor_as(dir, false)
}

/// `bay doctor`, or with `executor` `bay doctor --role runner`: the box is judged as an
/// executor box whatever role doctor would infer (G63). The role is the operator's statement;
/// an unsigned executor box holds no key doctor could infer it from.
#[must_use]
pub fn doctor_as(dir: &Path, executor: bool) -> BayResult {
    match probe(dir, executor) {
        Ok(result) => {
            publish(dir, &result);
            result
        }
        Err(message) => BayResult::failed(message),
    }
}

/// G314: this machine's verdict as its live summary carries it, derived from doctor's result
/// alone: when, which bay, the decision and reason, the names of the red rows, whether bay's
/// hooks are `on`, `off` or `missing`, the state of the `sandbox` row, and the role. No path
/// and no secret.
fn verdict(result: &BayResult) -> Value {
    let detail = result.detail.as_ref().unwrap_or(&Value::Null);
    let rows: &[Value] = detail["rows"].as_array().map_or(&[][..], Vec::as_slice);
    let named = |name: &str| rows.iter().find(|row| row["name"] == name);
    let red: Vec<&Value> = rows
        .iter()
        .filter(|row| row["state"] == "red")
        .map(|row| &row["name"])
        .collect();
    let hooks = if detail["guard"]["hook"] == "off" {
        "off"
    } else if named("hooks").is_some_and(|row| row["state"] == "green") {
        "on"
    } else {
        "missing"
    };
    json!({
        "at": crate::clock::now_rfc3339(),
        "bay_version": crate::version::BAY,
        "decision": result.decision.word(),
        "reason": result.reason.map(Reason::code),
        "red": red,
        "hooks": hooks,
        "sandbox": named("sandbox").map(|row| row["state"].clone()),
        "role": detail["role"],
    })
}

/// G314: publishes [`verdict`] on this machine's live summary, when doctor ran in a work
/// repository whose remote answered. Best effort ([`crate::live::publish_doctor`]): nothing
/// here changes `result`.
fn publish(dir: &Path, result: &BayResult) {
    let Some(detail) = &result.detail else {
        return;
    };
    let answered = detail["rows"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["name"] == "remote" && row["state"] == "green")
    });
    if !answered {
        return;
    }
    let Ok(repo) = Repo::open(dir) else {
        return;
    };
    crate::live::publish_doctor(&repo, &verdict(result));
}

/// The role of this box, which names its Git floor.
#[derive(Clone, Copy)]
enum Role {
    /// A repository that is not a bay-hosted trunk.
    AgentView,
    /// The bare repository `bay host` creates.
    HostedTrunk,
    /// A box that runs `bay runner run`, as `--role runner` states (G63).
    Runner,
    /// Doctor runs outside every repository: only the machine rows apply, at the floor of any
    /// machine running bay.
    NoRepository,
}

impl Role {
    /// The role name. Outside a repository there is no role: `null`.
    const fn name(self) -> Option<&'static str> {
        match self {
            Self::AgentView => Some("agent-view"),
            Self::HostedTrunk => Some("bay-hosted-trunk"),
            Self::Runner => Some("runner"),
            Self::NoRepository => None,
        }
    }

    const fn floor(self) -> &'static str {
        match self {
            Self::AgentView => GIT_FLOOR_AGENT_VIEW,
            Self::HostedTrunk => GIT_FLOOR_HOSTED_TRUNK,
            Self::Runner => GIT_FLOOR_EXECUTOR,
            Self::NoRepository => GIT_FLOOR_ANY,
        }
    }
}

/// The old Git config key names bay no longer reads, still set where this
/// machine's Git reads its config.
fn renamed_keys_row(git: &Git) -> Option<Value> {
    let renamed = crate::signing::renamed_keys_set(git);
    (!renamed.is_empty()).then(|| {
        json!({
            "name": "renamed-keys",
            "required": false,
            "state": "renamed",
            "keys": renamed
                .iter()
                .map(|(old, new)| json!({"from": old, "to": new}))
                .collect::<Vec<_>>(),
            "note": "bay reads only the new names; run bay install in this clone, and bay install --machine for global keys",
        })
    })
}

/// The repository doctor runs in; `None` outside one, where the machine rows still answer and
/// the repository rows do not apply.
fn repo_here(git: &Git) -> Result<Option<RepoInfo>, String> {
    if git.outside_repository().map_err(|error| error.message())? {
        Ok(None)
    } else {
        git.repo_info().map(Some).map_err(|error| error.message())
    }
}

/// The red answer for `reason`. G1429: `outside` a project, a red that is not the machine's own
/// says to run it again inside one.
fn red_for(reason: Reason, outside: bool) -> BayResult {
    let mut result = BayResult::blocked(reason);
    if outside && reason == Reason::RemoteUnreachable {
        result.next = Some("Run `bay doctor` again inside a Git project.".to_owned());
    }
    result
}

fn probe(dir: &Path, executor: bool) -> Result<BayResult, String> {
    let git = Git::new(dir);
    let git_line = git.version().map_err(|error| error.message())?;
    let git_version = Version::parse(&git_line);
    let info = repo_here(&git)?;
    // The config every command runs under: the one committed at the trunk tracking ref
    // Read without a fetch, since doctor only reads.
    let (config, config_row) = match &info {
        Some(info) if !info.bare => repository_config(dir)?,
        _ => (Config::default(), None),
    };

    let mut report = Report::default();
    report.rows.push(crate::update::doctor_row());
    report.rows.extend(renamed_keys_row(&git));

    let role = match &info {
        _ if executor => Role::Runner,
        None => Role::NoRepository,
        Some(info) if info.bare => Role::HostedTrunk,
        Some(_) => Role::AgentView,
    };
    let floor = role.floor();
    let git_green = git_rows(&git_version, role, &mut report);
    let role = role.name();
    // Whether the role was stated with `--role` or inferred from the repository and keys: an
    // unsigned executor box is inferred as an agent view, and says so (G63).
    let role_source = role.map(|_| if executor { "stated" } else { "inferred" });
    let keys = crate::signing::Keys::load(&git);

    let minimum = Version::parse(CLAUDE_HOOK_MINIMUM);
    let claude = program_rows(&config, &minimum, &mut report)?;

    if let Some(info) = &info {
        report.rows.extend(config_row);
        remote_row(&git, &config, info.bare, &mut report)?;
        hooks_row(&git, &config, info, &mut report)?;
        if info.bare {
            report.rows.push(ref_format_row(&info.ref_format));
        }
        report.rows.push(store_row(&git, &config, info));
        report.rows.push(crate::storage::row(&git, dir));
        report.rows.push(crate::cache::row(dir));
        report.rows.extend(crate::objects::row(&git));
        gc_log_row(&git, &mut report);
        stuck_store_row(&git, &mut report);
        quarantine_row(&git, &config, info.bare, &mut report);
        signing_row(&git, &mut report);
        if !info.bare {
            repository_row(&git, &config, &mut report);
            live_row(&git, &mut report);
            environments_row(&git, &config, executor, &mut report);
            report.rows.extend(runner_caps_row(&git, &config));
            report.rows.extend(cpu_cgroup_row(&git));
            report.rows.extend(pre_merge_row(&git, &config));
        }
        if executor && !info.bare {
            check_env_row(&git, &config, &mut report);
            executor_keys_row(&git, &keys, &mut report);
            presence_row(&git, &config, &keys, &mut report);
        }
    } else {
        let note = "not in a git repository";
        report
            .rows
            .push(json!({"name": "remote", "remote": config.remote(),
            "state": "not configured", "note": note}));
        report
            .rows
            .push(json!({"name": "hooks", "state": "not applicable", "note": note}));
    }

    skill_row(&git, &config, &mut report)?;
    custody_row(&git, &config, info.as_ref(), &mut report);
    if info.is_none() {
        // With no configured remote the box is not ready, and outside a repository no
        // remote is configured. A red machine row names the reason first, since those rows are
        // what doctor outside a repository is run for.
        report.red(Reason::RemoteUnreachable, Some("not in a git repository"));
    }
    // The check rows come after the outside-repository red, so that reason still comes first.
    check_rows(&git, dir, (info.as_ref(), &keys), executor, &mut report);

    let ready = report.first_red.is_none();
    let line = status_line(
        &git_version,
        floor,
        git_green,
        &claude,
        &minimum,
        ready,
        report.doctor_note,
    );
    let mut detail = json!({
        "bay": crate::version::BAY,
        "git": git_line,
        "repository": info.as_ref().map(|info| &info.toplevel),
        "object format": info.as_ref().map(|info| &info.object_format),
        "ref format": info.as_ref().map(|info| &info.ref_format),
        "branch": info.as_ref().and_then(|info| info.branch.as_ref()),
        "role": role,
        "role_source": role_source,
        "rows": report.rows,
        "guard": report.guard,
    });
    if let Some(tool) = report.first_tool {
        detail["tool"] = json!(tool);
    }
    let mut result = match report.first_red {
        None => BayResult::new(Decision::Ok),
        Some(reason) => red_for(reason, info.is_none()),
    }
    .with_detail(detail);
    result.human = Some(line);
    Ok(result)
}

/// The check sandbox row, whose choice is the box's, in or out of
/// a repository. G1002: what a check here never reads, as the runner hides it; nothing outside a
/// work repository, where no check runs.
fn check_rows(
    git: &Git,
    dir: &Path,
    (info, keys): (Option<&RepoInfo>, &crate::signing::Keys),
    executor: bool,
    report: &mut Report,
) {
    let runs_checks = executor || keys.executor.is_some() || keys.producer.is_some();
    let sandbox = crate::check::Sandbox::here();
    sandbox_row(&sandbox, runs_checks, report);
    if let Some(row) = repo_programs_row(crate::run::box_runs_no_repo_programs()) {
        report.rows.push(row);
    }
    let repo = info
        .filter(|info| !info.bare)
        .and_then(|_| Repo::open_with(dir, Fetch::Never).ok());
    report.rows.extend(repo.as_ref().and_then(actor_row));
    let hidden = repo.map(|repo| crate::check::hidden_for(&repo, keys));
    box_check_rows(git, (sandbox.kind, hidden.as_deref()), runs_checks, report);
}

/// G1335: the actor name of this environment when no talk can reach it. Advice, never red: all
/// else works under that name. No row for a name a talk reaches, or where talk is off.
fn actor_row(repo: &Repo) -> Option<Value> {
    let note = crate::talk::known::no_talks(repo, &crate::change::actor_name())?;
    Some(json!({"name": "actor", "required": false, "state": "no talks", "note": note}))
}

/// Whether Git's scheduled maintenance keeps this store. G1352: every work tree shares the store,
/// and it is registered under one of them, so a read from another compares the store itself.
fn scheduled(git: &Git, info: &crate::git::RepoInfo) -> bool {
    // Compared by real path: `git maintenance register` writes the path it was given, which on
    // macOS may run through a link (`/var` to `/private/var`).
    let real = |path: &str| std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let here = real(&info.toplevel);
    let common = git
        .run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .map_or_else(|_| here.clone(), |dir| real(dir.trim()));
    git.run(&["config", "--get-all", "maintenance.repo"])
        .is_ok_and(|out| {
            out.lines().any(|repo| {
                let at = real(repo);
                at == here || at == common || real(&format!("{repo}/.git")) == common
            })
        })
}

/// G172: the object store and its maintenance, as the site set them up. bay creates no store
/// and runs no maintenance, so every finding is advisory and names the site's own choice.
/// G192: it also reports the commit-graph (missing, without Bloom filters Git reads, or ok),
/// advisory too: a graph only speeds walks up.
fn store_row(git: &Git, config: &Config, info: &crate::git::RepoInfo) -> Value {
    let get = |key: &str| git.run(&["config", "--get", key]).ok();
    let remote = config.remote();
    let promisor = get(&format!("remote.{remote}.promisor")).is_some_and(|value| value == "true");
    let filter = get(&format!("remote.{remote}.partialclonefilter"));
    let views = git
        .run(&["worktree", "list", "--porcelain"])
        .map_or(0, |out| {
            out.lines()
                .filter(|line| line.starts_with("worktree ") && line.contains("/bay/views/"))
                .count()
        });
    let populated = !info.bare
        && git
            .run(&["ls-files", "-t"])
            .is_ok_and(|out| out.lines().any(|line| !line.starts_with('S')));
    let auto = get("maintenance.auto").is_none_or(|value| value != "false")
        && get("gc.auto").is_none_or(|value| value != "0");
    let registered = scheduled(git, info);
    let mut notes = Vec::new();
    if !info.bare && !promisor {
        notes.push("a full clone: the site may share a blob-less store (git clone --filter=blob:none --no-checkout)");
    }
    if promisor && populated {
        notes.push("a blob-less store with a populated work tree holds the blobs it checked out");
    }
    // G686: bay's fetches start no auto maintenance (G685), so a store bay reads is kept by
    // scheduled maintenance; auto maintenance off is then the site's sound choice.
    if promisor && !registered {
        // G1357 (seen 2026-12-27: a partial clone registered on this advice grew from 3.6 to
        // 14.5 GB in 6 minutes, as the commit-graph task fetched what the clone lacks).
        notes.push(
            "a partial clone with no scheduled maintenance: its commit-graph task may fetch what the clone lacks, so watch the size of one run before you schedule it",
        );
    } else if !auto && !registered {
        notes.push(
            "auto maintenance is off and none is scheduled: nothing repacks or prunes this store (git maintenance start)",
        );
    } else if !registered {
        notes.push(
            "not registered for scheduled maintenance, and bay's fetches start none (git maintenance start)",
        );
    }
    // G192: the commit-graph bay's path-limited walks read, from its files and config alone.
    let graph = crate::commit_graph::read(git);
    match graph.state {
        GraphState::Disabled => {
            notes.push("core.commitGraph is false: Git walks history without a commit-graph");
        }
        GraphState::Missing => notes.push(
            "no commit-graph: walks parse every commit (git commit-graph write --reachable --changed-paths)",
        ),
        GraphState::NoBloomFilters => notes.push(
            "no changed-path Bloom filters Git reads here: path-limited walks diff every tree \
             (git commit-graph write --reachable --changed-paths)",
        ),
        GraphState::Ok => {}
    }
    let fetch_key =
        (!info.bare).then(|| crate::commit_graph::config_bool(git, "fetch.writeCommitGraph"));
    let fetch_writes = fetch_key.map(|key| key == Some(true));
    // G718 (a fleet's doctor, 2026-11-14: a store many sessions fetch into keeps one writer of
    // its commit-graph, and doctor advised every fetch to write it): a site that set the key to
    // false chose so, and doctor gives no advice against it.
    if fetch_key == Some(None) {
        notes.push(
            "a fetch does not refresh the commit-graph (bay install sets fetch.writeCommitGraph)",
        );
    }
    let left_behind = crate::view::left_behind();
    let left_note = left_behind_note(&left_behind);
    notes.extend(left_note.as_deref());
    let (packs, pack_note) = packs_row(git);
    let (refs, crowded, refs_note) = refs_row(git);
    let (shallow, shallow_note) = shallow_row(git);
    notes.extend(
        [&pack_note, &refs_note, &shallow_note]
            .into_iter()
            .flatten()
            .map(String::as_str),
    );
    let marks = promisor.then(|| marks_row(git, registered));
    notes.extend(marks.iter().flatten().map(String::as_str));
    json!({"name": "store",
        "packs": packs,
        "refs": refs,
        "refs_crowded": crowded,
        "shallow": shallow,
        "state": if notes.is_empty() { "green" } else { "advisory" },
        "promisor_remote": promisor.then_some(remote),
        "filter": filter,
        "ref_format": info.ref_format,
        "views": views,
        "views_left_behind": left_behind,
        "work_tree": if info.bare { "none" } else if populated { "populated" } else { "empty" },
        "maintenance_strategy": get("maintenance.strategy"),
        "auto_maintenance": auto,
        "scheduled": registered,
        "commit_graph": graph.detail(),
        "fetch_writes_commit_graph": fetch_writes,
        "notes": notes})
}

/// G1303 (a measurement, 2026-12-24: a runner's blob-less store grew from 5 to 14 GB): Git's
/// scheduled incremental repack writes a partial clone's packs again without their promisor
/// mark, and Git then copies each object a later fetch links to into a new pack, every hour
/// anew. The note for a store that task runs in, read from its config alone.
fn unmarking(git: &Git) -> Option<String> {
    let get = |key: &str| git.run(&["config", "--get", key]).ok();
    let runs = match get("maintenance.incremental-repack.enabled") {
        Some(enabled) => !matches!(enabled.as_str(), "false" | "no" | "off" | "0"),
        None => get("maintenance.strategy").is_some_and(|strategy| strategy == "incremental"),
    };
    runs.then_some(
        "Git's scheduled incremental repack drops this partial clone's promisor marks, so fetches \
         store objects again (git config maintenance.incremental-repack.enabled false)"
            .to_owned(),
    )
}

/// The note that names the views whose repository is gone, when there are any.
fn left_behind_note(views: &[PathBuf]) -> Option<String> {
    let views: Vec<String> = views.iter().map(|dir| dir.display().to_string()).collect();
    (!views.is_empty()).then(|| {
        format!(
            "views of a repository that is gone, not removed since they may hold unsaved work: {}",
            views.join(", ")
        )
    })
}

/// G1303: what a partial clone's store says of its promisor marks, the task that drops them
/// first (only where maintenance is scheduled).
fn marks_row(git: &Git, registered: bool) -> Vec<String> {
    let task = registered.then(|| unmarking(git)).flatten();
    task.into_iter().chain(unmarked_row(git)).collect()
}

/// G877 (a measurement, 2026-11-23: a machine's shared store kept a shallow boundary of 17 commits
/// whose history it held in full, and each push from it packed against the boundary for about 4 s
/// of a 5 to 13 s push): the commits in a shallow store's boundary and the note that names it,
/// `None` when the store is not shallow. Advisory: a shallow clone can be the site's choice.
fn shallow_row(git: &Git) -> (Option<usize>, Option<String>) {
    let entries = shallow_entries(git);
    let note = entries.map(|entries| {
        format!(
            "a shallow store ({entries} in its boundary): each push packs against the boundary, \
             seconds when the remote advertises many refs (git fetch --unshallow)"
        )
    });
    (entries, note)
}

/// The commits in the boundary of a shallow store, `None` when it is not shallow.
fn shallow_entries(git: &Git) -> Option<usize> {
    let out = git
        .run(&[
            "rev-parse",
            "--is-shallow-repository",
            "--path-format=absolute",
            "--git-common-dir",
        ])
        .ok()?;
    let mut lines = out.lines();
    if lines.next()? != "true" {
        return None;
    }
    let common = std::path::Path::new(lines.next()?);
    Some(
        std::fs::read_to_string(common.join("shallow")).map_or(0, |text| {
            text.lines().filter(|line| !line.is_empty()).count()
        }),
    )
}

/// G265 (N-13): a `gc.log` in the repository's common dir, present only when it is there. Git
/// leaves it when a background `git gc --auto` failed, and refuses every further auto gc while
/// it is newer than `gc.logExpiry`, so loose objects pile up on the box's disk unseen. Advisory:
/// no reason code names it.
fn gc_log_row(git: &Git, report: &mut Report) {
    let Ok(common) = git.run(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) else {
        return;
    };
    let file = Path::new(common.trim()).join("gc.log");
    if !file.is_file() {
        return;
    }
    report.rows.push(json!({
        "name": "gc-log",
        "state": "degraded",
        "file": file.display().to_string(),
        "note": "a background git gc --auto failed, and git runs no auto gc while this file stays",
        "recovery": "read the file, fix what it names, then remove it",
    }));
}

/// G762: how many packs the store holds, and past [`crate::packs::PACK_LIMIT`] a note: bay's
/// runner pass or status sweep compacts it, at most every half hour.
fn packs_row(git: &Git) -> (Option<usize>, Option<String>) {
    let packs = git
        .run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()
        .map(|common| crate::packs::count(std::path::Path::new(common.trim())));
    let note = packs
        .filter(|packs| *packs > crate::packs::PACK_LIMIT)
        .map(|packs| {
            format!(
                "{packs} packs: past {}, bay compacts the store in the background (git repack --geometric)",
                crate::packs::PACK_LIMIT
            )
        });
    (packs, note)
}

/// G1303 (seen 2026-12-24: a store went on copying 1.5 GB after the task that drops
/// the marks was off): the note for a partial clone with large packs that lack their mark.
fn unmarked_row(git: &Git) -> Option<String> {
    let common = git
        .run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()?;
    let marks = crate::packs::unmarked(Path::new(common.trim()));
    (!marks.is_empty()).then(|| {
        let marks: Vec<String> = marks
            .iter()
            .map(|mark| format!("'{}'", mark.display()))
            .collect();
        format!(
            "large packs of this partial clone lack their promisor mark, so fetches store their \
             objects again and again (touch {})",
            marks.join(" ")
        )
    })
}

/// G781 (a measurement, 2026-11-18: 119,575 local refs made each fetch of one store walk them
/// for about 20 s before it asked the remote): how many refs the store holds, the namespaces
/// past [`REFS_NAMED`], bay's own and others', and past [`REFS_SLOW`] a note that says what
/// they cost, so an owner sees what slows each fetch.
fn refs_row(git: &Git) -> (Option<usize>, Vec<Value>, Option<String>) {
    let Some((total, by)) = crate::scratch::census(git) else {
        return (None, Vec::new(), None);
    };
    let mut big: Vec<(&String, &usize)> = by.iter().filter(|(_, n)| **n >= REFS_NAMED).collect();
    big.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
    let note = (total >= REFS_SLOW).then(|| {
        format!(
            "{total} local refs, and every fetch reads them all first; the most: {}",
            big.iter()
                .map(|(name, n)| format!("{name} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    let crowded = big
        .iter()
        .map(|(name, n)| json!({"namespace": name, "refs": n}))
        .collect();
    (Some(total), crowded, note)
}

/// G781: a namespace with this many local refs is named in the store row.
const REFS_NAMED: usize = 5_000;
/// G781: past this many local refs, the store row says every fetch reads them all first.
const REFS_SLOW: usize = 50_000;

/// The most packs a store holds before doctor says its maintenance is not keeping up.
const PACKS_MOST: usize = 300;

/// How long a maintenance lock stays before doctor calls it left behind: Git's runs take
/// minutes, so one held an hour was left by a run that was killed.
const LOCK_LEFT_S: u64 = 3600;

/// G687 (seen 2026-11-09: a runner's store was not repacked for 10 days, as a run
/// killed on day one left `maintenance.lock` behind and every later run found it taken; 2,340
/// packs and 240,000 loose objects followed, and an empty ref file left by a killed write stopped
/// `git gc` itself): a store whose maintenance cannot run says why. Present only when one is so.
/// Item 325: so does a store with a ref whose object it does not hold. G1312: so does one with a
/// ref lock a killed write left.
fn stuck_store_row(git: &Git, report: &mut Report) {
    let Ok(common) = git.run(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) else {
        return;
    };
    let common = Path::new(common.trim());
    let mut findings = Vec::new();
    let mut recoveries = Vec::new();
    let lock = common.join("objects").join("maintenance.lock");
    let held_s = std::fs::metadata(&lock)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .map(|age| age.as_secs());
    if let Some(held_s) = held_s.filter(|held| *held >= LOCK_LEFT_S) {
        findings.push(json!({
            "lock": lock.display().to_string(),
            "held_s": held_s,
            "note": "a maintenance lock left by a run that ended: every later run finds it taken and does nothing",
        }));
        recoveries.push(format!(
            "when no git maintenance runs, remove {}",
            lock.display()
        ));
    }
    for (lock, held_s) in crate::origin::left_ref_locks(common) {
        findings.push(json!({
            "lock": lock.display().to_string(),
            "held_s": held_s,
            "note": "a ref lock left by a write that was killed: git takes no ref write it covers",
        }));
        recoveries.push(format!(
            "when no git process writes this store, remove {}",
            lock.display()
        ));
    }
    let packs = std::fs::read_dir(common.join("objects").join("pack"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "pack"))
        .count();
    if packs > PACKS_MOST {
        findings.push(json!({
            "packs": packs,
            "note": "maintenance is not keeping up: every read of the store searches each pack",
        }));
        // Seen (2026-11-09): one git gc on a partial clone dropped 34 trees, which
        // bay never fetches on demand, so a runner's every read of them failed. A geometric
        // repack keeps every object, and a partial clone's promisor marks (G1303).
        recoveries.push(
            "run git maintenance start, or once git repack -d --geometric=2 --write-midx"
                .to_owned(),
        );
    }
    let empty = empty_refs(&common.join("refs"));
    if !empty.is_empty() {
        findings.push(json!({
            "empty_refs": empty,
            "note": "a ref file a killed write left empty: git gc and repack stop on it",
        }));
        recoveries.push(format!(
            "remove each empty ref file, then fetch it again from the remote ({})",
            empty.join(", ")
        ));
    }
    let lost = refs_without_objects(git);
    if !lost.is_empty() {
        findings.push(json!({
            "refs_without_objects": lost,
            "note": "a ref names an object the store does not hold: each fetch and walk that reads it fails",
        }));
        recoveries.push(
            "fetch each named object from a remote that holds it (git fetch <remote> <object>), \
             or else delete its ref (git update-ref -d <ref>)"
                .to_owned(),
        );
    }
    if findings.is_empty() {
        return;
    }
    report.rows.push(json!({
        "name": "store-stuck",
        "state": "degraded",
        "findings": findings,
        "recovery": recoveries.join("; "),
    }));
}

/// Item 325 (seen 2026-11-25: 18 refs a process wrote while its environment named
/// another object directory, which was then removed): each ref whose object the store does not
/// hold, as `<ref> <object>`; at most 20. One listing and one `cat-file --batch-check`, which
/// fetches nothing (G104b).
fn refs_without_objects(git: &Git) -> Vec<String> {
    let Ok(listed) = git.run(&["for-each-ref", "--format=%(objectname) %(refname)"]) else {
        return Vec::new();
    };
    let mut ids = String::new();
    for (id, _) in listed.lines().filter_map(|line| line.split_once(' ')) {
        ids.push_str(id);
        ids.push('\n');
    }
    let Ok(checked) = git.run_with(
        &["cat-file", "--batch-check=%(objectname)"],
        &[],
        Some(ids.as_bytes()),
    ) else {
        return Vec::new();
    };
    listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .zip(checked.lines())
        .filter(|(_, answer)| answer.ends_with(" missing"))
        .take(20)
        .map(|((id, name), _)| format!("{name} {id}"))
        .collect()
}

/// The refs under `dir` (a `files` store's loose refs) whose file is empty, by name; at most 20.
fn empty_refs(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(next) = dirs.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file()
                && entry.metadata().is_ok_and(|meta| meta.len() == 0)
                && let Ok(name) = entry.path().strip_prefix(dir.parent().unwrap_or(dir))
            {
                found.push(name.display().to_string());
                if found.len() >= 20 {
                    return found;
                }
            }
        }
    }
    found
}

/// G174: the ref backend of a bay-hosted trunk. On `files` a multi-ref update is not one
/// atomic write, so a reader can see half of it; publication still works, through trunk as the
/// commit point, so the row is advisory. Only the host is judged: a forge's backend is its own.
fn ref_format_row(ref_format: &str) -> Value {
    if ref_format == "files" {
        json!({"name": "ref-format", "ref_format": ref_format, "state": "degraded",
            "note": "on files, readers can see half of a multi-ref update",
            "recovery": "git refs migrate --ref-format=reftable"})
    } else {
        json!({"name": "ref-format", "ref_format": ref_format, "state": "green"})
    }
}

/// The `claude` row: Claude Code against the hook minimum, where the adapter is configured.
fn claude_row(claude: &Program, minimum: &Version, report: &mut Report) {
    let row = match claude {
        Program::NotConfigured => {
            json!({"name": "claude", "state": "green", "note": "Claude Code is not the configured agent product"})
        }
        Program::Absent => {
            report.red_tool(Reason::ToolAbsent, "claude", None);
            json!({"name": "claude", "state": "red", "floor": CLAUDE_HOOK_MINIMUM,
                "note": "claude is absent", "recovery": CLAUDE_ABSENT})
        }
        Program::Found(version) if version < minimum => {
            report.red_tool(Reason::ToolBelowFloor, "claude", None);
            json!({"name": "claude", "version": version.to_string(), "floor": CLAUDE_HOOK_MINIMUM,
                "state": "red", "recovery": CLAUDE_RECOVERY})
        }
        Program::Found(version) => json!({"name": "claude", "version": version.to_string(),
            "floor": CLAUDE_HOOK_MINIMUM, "state": "green"}),
    };
    report.rows.push(row);
}

/// The rows of the agent products' programs: `claude` on every box, and `codex` where the Codex
/// adapter is configured (G308). Claude Code's program, which the status line names.
fn program_rows(
    config: &Config,
    minimum: &Version,
    report: &mut Report,
) -> Result<Program, String> {
    let claude = if config.claude_adapter() {
        probe_claude()?
    } else {
        Program::NotConfigured
    };
    claude_row(&claude, minimum, report);
    if config.codex_adapter() {
        codex_row(&probe_program("codex")?, report);
    }
    Ok(claude)
}

/// The `codex` row (G308): Codex against the version its payloads were recorded on, where the
/// Codex adapter is configured, as the `claude` row judges Claude Code.
fn codex_row(codex: &Program, report: &mut Report) {
    let minimum = Version::parse(CODEX_HOOK_MINIMUM);
    let row = match codex {
        Program::NotConfigured => return,
        Program::Absent => {
            report.red_tool(Reason::ToolAbsent, "codex", Some("codex is absent"));
            json!({"name": "codex", "state": "red", "floor": CODEX_HOOK_MINIMUM,
                "note": "codex is absent", "recovery": CODEX_ABSENT})
        }
        Program::Found(version) if *version < minimum => {
            report.red_tool(
                Reason::ToolBelowFloor,
                "codex",
                Some("codex below its floor"),
            );
            json!({"name": "codex", "version": version.to_string(), "floor": CODEX_HOOK_MINIMUM,
                "state": "red", "recovery": CODEX_RECOVERY})
        }
        Program::Found(version) => json!({"name": "codex", "version": version.to_string(),
            "floor": CODEX_HOOK_MINIMUM, "state": "green"}),
    };
    report.rows.push(row);
}

/// The config of the work repository at `dir`, and a `config` row when it has none or carries
/// retired keys ([`loaded_row`]). With none, the other rows name the bootstrap's remote and
/// main where there is one, and otherwise the defaults. A missing config's row is not red: the
/// machine is ready, and the repository's commands refuse `CONFIG_MISSING` until main has a
/// config.
fn repository_config(dir: &Path) -> Result<(Config, Option<Value>), String> {
    let bootstrapped = || {
        let mut config = Config::default();
        if let Some(Ok(bootstrap)) = Bootstrap::of(dir) {
            config.trunk = Some(bootstrap.trunk);
            config.remote = Some(bootstrap.remote);
        }
        config
    };
    match Repo::open_with(dir, Fetch::Never) {
        Ok(repo) => {
            let row = loaded_row(&repo.config);
            Ok((repo.config, row))
        }
        Err(OpenError::ConfigMissing(_, detail)) => {
            let row = json!({"name": "config", "required": false, "state": "missing",
                "reason": Reason::ConfigMissing.code(), "detail": detail});
            Ok((bootstrapped(), Some(row)))
        }
        Err(error) => Err(error.message()),
    }
}

/// A green `config` row, when the config carries retired keys, which bay accepts and never
/// reads. Green: the config loads, and the policy is the one source of every check
/// command (G141).
fn loaded_row(config: &Config) -> Option<Value> {
    let ignored = config.ignored();
    if ignored.is_empty() {
        return None;
    }
    let note = "ignored: checks and their commands are declared in .bay/policy.toml, and the \
                update settings are this machine's global Git config";
    Some(json!({"name": "config", "state": "green", "ignored": ignored, "note": note}))
}

/// The Git rows: the floor for `role`, the shared cache and the recommended features. Returns
/// whether the floor row is green.
fn git_rows(git_version: &Version, role: Role, report: &mut Report) -> bool {
    let floor = role.floor();
    let git_green = *git_version >= Version::parse(floor);
    let mut git_row = json!({"name": "git", "role": role.name(),
        "version": git_version.to_string(), "floor": floor, "state": state(git_green)});
    if !git_green {
        git_row["recovery"] = json!("upgrade git");
        report.red_tool(Reason::ToolBelowFloor, "git", None);
    }
    report.rows.push(git_row);

    // Below 2.48 the shared cache is refused and bay uses a full clone per cache.
    let cache_ok = *git_version >= Version::parse(GIT_SHARED_CACHE);
    report.rows.push(if cache_ok {
        json!({"name": "shared-cache", "required": false, "floor": GIT_SHARED_CACHE, "state": "green"})
    } else {
        json!({"name": "shared-cache", "required": false, "floor": GIT_SHARED_CACHE,
            "state": "refused", "fallback": "full clone per cache"})
    });
    let features_ok = *git_version >= Version::parse(GIT_RECOMMENDED);
    report
        .rows
        .push(json!({"name": "features", "required": false,
        "recommended": GIT_RECOMMENDED, "state": if features_ok { "green" } else { "degraded" }}));
    git_green
}

const fn state(green: bool) -> &'static str {
    if green { "green" } else { "red" }
}

fn remote_row(git: &Git, config: &Config, bare: bool, report: &mut Report) -> Result<(), String> {
    if bare {
        report.rows.push(
            json!({"name": "remote", "state": "not applicable", "note": "this box is the host"}),
        );
        return Ok(());
    }
    let remote = config.remote();
    let row = match git.remote_url(remote).map_err(|error| error.message())? {
        None => {
            report.red(Reason::RemoteUnreachable, Some("remote not configured"));
            json!({"name": "remote", "remote": remote, "state": "not configured"})
        }
        Some(_) if !git.remote_answers(remote) => {
            report.red(Reason::RemoteUnreachable, Some("remote not reachable"));
            json!({"name": "remote", "remote": remote, "state": "not reachable"})
        }
        Some(_) => json!({"name": "remote", "remote": remote, "state": "green"}),
    };
    report.rows.push(row);
    Ok(())
}

/// G305 (decided 2026-10-21, red only on evidence): with no agent adapter declared, bay's
/// hook never judges an agent's Git command here, so an agent can push the trunk around bay.
/// That is a choice, and `off` alone is advisory; trunk landings that went around bay, on a
/// trunk bay also lands on, are the evidence that it costs something, and turn it red. The landings
/// are the trunk's newest window as the last fetch left it (`crate::unattributed`), the count
/// `bay status` names.
fn unguarded(git: &Git, config: &Config, report: &mut Report) {
    let mut row = json!({
        "name": "hooks",
        "state": "off",
        "note": "no agent product is declared, so bay does not judge an agent's Git commands here: an agent can push main around bay",
        "recovery": "add [agent] product = \"claude\" (or \"codex\") to .bay/config.toml on main, run bay install in one clone, and merge the settings file it writes",
    });
    let mut guard = json!({"hook": "off"});
    if let Some((count, through)) = around_bay(git, config)
        && count > 0
        && through > 0
    {
        let around = json!({"count": count, "of": count + through});
        row["state"] = json!("red");
        row["around_bay"] = around.clone();
        guard["around_bay"] = around;
        report.red(
            Reason::HooksMissing,
            Some("bay does not guard this repository, and merges into main went around it"),
        );
    }
    report.guard = Some(guard);
    report.rows.push(row);
}

/// G305: of the trunk's newest window of landings, as the last fetch left the trunk, how many
/// went around bay and how many came through it: `(around, through)`. Only a trunk bay lands
/// on can be gone around: one with no bay landing in the window has not taken bay up yet.
/// `None` when the trunk cannot be read here.
fn around_bay(git: &Git, config: &Config) -> Option<(u64, u64)> {
    let tracking = format!("refs/remotes/{}/{}", config.remote(), config.trunk());
    let trunk = git.run(&["rev-parse", "--verify", "-q", &tracking]).ok()?;
    let scan = crate::unattributed::scan(git, trunk.trim()).ok()?;
    Some((scan["count"].as_u64()?, scan["through_bay"].as_u64()?))
}

/// G320 (learned in a fleet rollout): the step that puts bay's hook entries in place. When the
/// repository tracks the agent settings `file`, the entries reach every clone only with the
/// change that commits them, so the step is to land that change: `bay install` here would
/// only leave an uncommitted edit. Otherwise `bay install` writes them in this clone.
fn hooks_recovery(git: &Git, file: &str) -> String {
    let tracked = git
        .run(&["ls-files", "--error-unmatch", "--", file])
        .is_ok();
    if tracked {
        format!(
            "{file} is tracked: run bay install in one clone, then merge the change that commits its entries; each clone gets them when it takes that change"
        )
    } else {
        "run install again".to_owned()
    }
}

/// G652: the state of a checkout whose missing hook entries are on main.
const BEHIND_MAIN: &str = "behind_main";

/// G1269: the state of a checkout whose sparse set leaves out the settings file main holds whole.
const LEFT_OUT: &str = "left_out";

/// G1269: whether this checkout's sparse set leaves out the tracked settings file at `path`, as a
/// runner's clone does: it is not on disk, and the index marks it skip-worktree. A file deleted by
/// hand has no such mark.
fn left_out(git: &Git, path: &Path) -> bool {
    !path.exists()
        && git
            .run(&[
                "ls-files",
                "-v",
                "--",
                &format!(":/{}", agent_settings::CLAUDE_SETTINGS_FILE),
            ])
            .is_ok_and(|line| line.starts_with('S'))
}

/// G652: whether the settings on main's tracking ref, as of the last fetch, hold every entry of
/// `missing`, so this checkout gets them by taking main and no one need land anything.
fn arrives_with_main(git: &Git, config: &Config, missing: &[&str]) -> bool {
    let main = format!("refs/remotes/{}/{}", config.remote(), config.trunk());
    let Ok(Some(text)) = git.file_at(&main, agent_settings::CLAUDE_SETTINGS_FILE) else {
        return false;
    };
    let Ok(Value::Object(settings)) = serde_json::from_str(&text) else {
        return false;
    };
    let on_main = agent_settings::missing_claude_events(&settings);
    missing.iter().all(|event| !on_main.contains(event))
}

/// G1192: the `main_only` field of the origin row `row`, when the origin's config says `main` or
/// it works in it ([`crate::origin::trunk`]). A machine that wrote bay's records on the hosted
/// remote in the quiet time keeps the origin mirroring: the row is degraded and names it.
fn trunk_only(git: &Git, dir: &Path, upstream: &crate::origin::Upstream, row: &mut Value) {
    let Some(trunk) = crate::origin::trunk::doctor(git, dir, upstream) else {
        return;
    };
    if trunk.named && row["state"] == "green" {
        row["state"] = json!("degraded");
        row["recovery"] = json!(
            "give each machine main_only.writers names a route to the origin (bay doctor there), or set bay.upstreamMode to mirror; the origin keeps only main on the hosted remote once it sees no writer there for main_only.quiet_s"
        );
    }
    row["main_only"] = trunk.row;
}

/// 0.7.0: an origin's hosted remote, the mode it works in and the mode its config names, and
/// whether its hook sends what it takes. A host with no upstream gets no row.
fn origin_row(git: &Git, dir: &Path, report: &mut Report) -> Result<(), String> {
    let Some(upstream) = crate::origin::upstream(git, dir)? else {
        return Ok(());
    };
    let hook = format!("hook.{}.command", crate::origin::ORIGIN_HOOK);
    let hooked = git
        .config_get(&hook)
        .map_err(|error| error.message())?
        .is_some();
    let mut row = json!({"name": "origin", "state": state(hooked),
        "upstream": crate::origin::shown(&upstream.url),
        "mode": upstream.mode.name(), "configured": upstream.configured.name()});
    if !hooked {
        report.red(
            Reason::HooksMissing,
            Some("origin has no hook that sends what it takes"),
        );
        row["recovery"] = json!("run bay host <path> --upstream <url> again");
    }
    // G1166: an origin with a peer says its role. A follower sends nothing to the hosted remote,
    // so how far that lags is its holder's to say.
    let peer = crate::origin::peer::doctor(git, dir);
    let follows = peer.as_ref().is_some_and(|peer| peer.follows);
    if let Some(peer) = peer {
        if let Some(why) = peer.stale {
            report.red(Reason::PeerCopyStale, Some(why));
            row["state"] = json!("red");
            row["recovery"] = json!(
                "check that bay host serve runs on both origins and each reaches bay.peer; peer.copied_s_ago says how old the copy is, peer.alone that the holder took landings alone"
            );
        } else if peer.degraded && row["state"] == "green" {
            row["state"] = json!("degraded");
        }
        row["peer"] = peer.row;
    }
    // G1003: an origin that mirrors is the only copy of its trunk until the tail sends it.
    if !follows && upstream.mode.mirrors() {
        let (trunk, lagging) = crate::origin::trunk_lag(git, dir);
        row["trunk"] = trunk;
        match lagging {
            crate::origin::Lagging::No => {}
            crate::origin::Lagging::Degraded => {
                if row["state"] == "green" {
                    row["state"] = json!("degraded");
                }
            }
            crate::origin::Lagging::Red(note) => {
                report.red(Reason::UpstreamBehind, Some(note));
                row["state"] = json!("red");
                row["recovery"] = json!(if row["trunk"]["stray"].is_string() {
                    "the origin cannot take the commit main.stray names (it conflicts with main, or the hosted remote's main no longer holds what the origin sent): take it into main through bay, or off the hosted remote's main; the tail then sends main"
                } else {
                    "check that bay host serve runs here and that the hosted remote takes its pushes (main.refusal names why it did not)"
                });
            }
        }
    }
    if !follows {
        trunk_only(git, dir, &upstream, &mut row);
    }
    // G1073: a value another writer put over a bay ref on the hosted remote,
    // which the origin keeps, waits for a person.
    let listed = git
        .run(&[
            "for-each-ref",
            "--format=%(refname)",
            crate::names::ORIGIN_STRAY,
        ])
        .map_err(|error| error.message())?;
    let kept = listed.lines().filter(|line| !line.is_empty()).count();
    if kept > 0 {
        report.red(
            Reason::UpstreamBehind,
            Some("the origin keeps a value another writer put over a bay ref on the hosted remote"),
        );
        row["state"] = json!("red");
        row["quarantined"] = json!(kept);
        if row["recovery"].is_null() {
            row["recovery"] = json!(format!(
                "read each commit under {} in the origin, bring what is still wanted in through bay, then remove its ref (git update-ref -d <ref>)",
                crate::names::ORIGIN_STRAY
            ));
        }
    }
    report.rows.push(row);
    Ok(())
}

fn hooks_row(
    git: &Git,
    config: &Config,
    info: &RepoInfo,
    report: &mut Report,
) -> Result<(), String> {
    if info.bare {
        // G15: a host without the trunk hook is refused.
        if host::has_trunk_hook(git) {
            report
                .rows
                .push(json!({"name": "trunk-hook", "state": "green"}));
        } else {
            report.red(Reason::HooksMissing, Some("host has no hook on main"));
            report
                .rows
                .push(json!({"name": "trunk-hook", "state": "red",
                "recovery": "create the host with bay host"}));
        }
        return origin_row(git, Path::new(&info.toplevel), report);
    }
    if config.codex_adapter() {
        return codex_hooks_rows(git, info, report);
    }
    if !config.claude_adapter() {
        unguarded(git, config, report);
        return Ok(());
    }
    report.guard = Some(json!({"hook": "on"}));
    let path = agent_settings::claude_settings_path(Path::new(&info.toplevel));
    let settings = agent_settings::read(&path)?;
    let missing = agent_settings::missing_claude_events(&settings);
    let mut row = json!({"name": "hooks", "state": state(missing.is_empty())});
    let (behind, some_there) = agent_settings::claude_events_behind(&settings);
    let left_out = !some_there && left_out(git, &path);
    let elsewhere = (!missing.is_empty()
        && (some_there || left_out)
        && arrives_with_main(git, config, &missing))
    .then_some(if left_out { LEFT_OUT } else { BEHIND_MAIN });
    if elsewhere == Some(LEFT_OUT) {
        row["state"] = json!(LEFT_OUT);
        row["missing"] = json!(missing);
        row["note"] = json!(format!(
            "{} on main holds these entries; this checkout's sparse set leaves the file out, so bay's hook runs for no session here. To work in this checkout, run git sparse-checkout add /{}",
            agent_settings::CLAUDE_SETTINGS_FILE,
            agent_settings::CLAUDE_SETTINGS_FILE
        ));
    } else if elsewhere.is_some() {
        row["state"] = json!(BEHIND_MAIN);
        row["missing"] = json!(missing);
        row["behind"] = json!(behind);
        row["note"] = json!(format!(
            "{} on main holds these entries; this checkout gets them when it takes main",
            agent_settings::CLAUDE_SETTINGS_FILE
        ));
    } else if !missing.is_empty() {
        row["missing"] = json!(missing);
        row["recovery"] = json!(hooks_recovery(git, agent_settings::CLAUDE_SETTINGS_FILE));
        if some_there {
            // The project's settings carry bay, written by an older one: this bay hooks more.
            row["behind"] = json!(behind);
            row["note"] = json!(format!(
                "this bay ({}) also hooks {}, which {} does not carry yet: the project's settings were written by an older bay",
                crate::version::BAY,
                behind.join(", "),
                agent_settings::CLAUDE_SETTINGS_FILE
            ));
            report.red(
                Reason::HooksMissing,
                Some("hooks missing: the project's settings are older than this bay"),
            );
        } else {
            report.red(Reason::HooksMissing, Some("hooks missing"));
        }
    }
    drift_notes(&settings, &mut row);
    if let Some(recorded) = recorded_unrelated_digest(git)? {
        row["unrelated_hooks_unchanged"] =
            json!(recorded == agent_settings::unrelated_digest(&settings));
    }
    report.rows.push(row);
    let mut posture = claude_hooks_posture(&settings, missing.is_empty());
    if let Some(state) = elsewhere {
        posture["state"] = json!(state);
    }
    report.rows.push(posture);
    let home = crate::platform::home().map(std::path::PathBuf::from);
    hook_overrides_row(
        &agent_settings::claude_override_paths(Path::new(&info.toplevel), home.as_deref()),
        report,
    );
    Ok(())
}

/// The notes of `hooks_row` on bay's Claude entries an earlier bay wrote, each a reason to run
/// install again: none is red.
fn drift_notes(settings: &serde_json::Map<String, Value>, row: &mut Value) {
    // G158: the entry's timeout bounds a hung hook; without it the product's default holds the
    // agent first. Not red: bay answers within its own deadline first.
    if let Some(timeout) = agent_settings::pre_tool_timeout(settings) {
        row["pre_tool_timeout_s"] = json!(timeout);
        if timeout.is_none_or(|timeout| timeout > agent_settings::PRE_TOOL_TIMEOUT_S) {
            row["timeout_note"] = json!(format!(
                "bay's PreToolUse entry has no timeout of at most {} s, so a hung hook holds \
                 the agent for the product's default; run install again",
                agent_settings::PRE_TOOL_TIMEOUT_S
            ));
        }
    }
    // G158 (decided 2026-11-20, Code Mode): an entry an earlier bay wrote with
    // `onFailure: "block"` refuses the call when the hook fails or does not finish, which in Code
    // Mode stops the program partway. Not red: bay still denies only on purpose.
    if agent_settings::claude_pre_tool_on_failure(settings)
        .flatten()
        .is_some_and(|on_failure| on_failure == "block")
    {
        row["on_failure_note"] = json!(
            "bay's PreToolUse entry says onFailure block, so a hook that fails or does not \
             finish refuses the call, and in Code Mode stops the program; run install again"
        );
    }
    // G169: an entry an earlier bay wrote has no presence test, so on a box of the fleet without
    // bay it denies every tool. G1231: an earlier `session.start` entry says nothing there, so the
    // session does not know bay's guards are off. Not red: this box has bay.
    let outdated = agent_settings::outdated_claude_events(settings);
    if !outdated.is_empty() {
        row["outdated"] = json!(outdated);
        row["outdated_note"] = json!(
            "these entries are not the ones this bay writes: on a box without bay they deny every \
             tool, or do not say that bay's guards are off; run install again"
        );
    }
    // G324: an entry an older bay wrote under a name 0.3.0 no longer knows (H1, no aliases).
    let renamed = agent_settings::renamed_claude_events(settings);
    if !renamed.is_empty() {
        row["old_names"] = json!(renamed);
        row["old_names_note"] = json!(
            "these entries call bay hook under a name an older bay wrote, which this bay \
             refuses; run install again"
        );
    }
}

/// The `hooks` and `agent-hooks` rows of the Codex adapter (G308): bay's entries in
/// `.codex/hooks.json`, red with `HOOKS_MISSING` when one is missing, and the posture. Codex
/// runs a tool whose hook crashes, hangs or exits other than 2 (probed on 0.153.2) and has no
/// setting that changes it, so bay's deny there is advisory: the `agent-hooks` row, where
/// doctor states every product's early refusal, says `fail_open`, and land and the trunk hook
/// stay the guard.
fn codex_hooks_rows(git: &Git, info: &RepoInfo, report: &mut Report) -> Result<(), String> {
    let path = agent_settings::codex_hooks_path(Path::new(&info.toplevel));
    let settings = agent_settings::read(&path)?;
    let missing = agent_settings::missing_codex_events(&settings);
    let present = missing.is_empty();
    let mut row = json!({
        "name": "hooks",
        "product": "codex",
        "file": agent_settings::CODEX_HOOKS_FILE,
        "state": state(present),
        "trust_note": agent_settings::CODEX_TRUST_NOTE,
    });
    if !present {
        row["missing"] = json!(missing);
        row["recovery"] = json!(hooks_recovery(git, agent_settings::CODEX_HOOKS_FILE));
        report.red(Reason::HooksMissing, Some("hooks missing"));
    }
    if let Some(timeout) = agent_settings::pre_tool_timeout(&settings) {
        row["pre_tool_timeout_s"] = json!(timeout);
    }
    if let Some(recorded) = recorded_unrelated_digest(git)? {
        row["unrelated_hooks_unchanged"] =
            json!(recorded == agent_settings::unrelated_digest(&settings));
    }
    report.rows.push(row);
    report.rows.push(json!({
        "name": "agent-hooks",
        "product": "codex",
        "state": state(present),
        "early_refusal": if present { "fail_open" } else { "none" },
        "early_refusal_note": "Codex runs the tool when bay's hook crashes, hangs or fails, so bay's deny there is advisory; merge and the main hook are the guard",
        "pre_tool": {"event": "PreToolUse", "fails_closed": false,
            "why": "exit 2 denies; a crash, a timeout or another exit lets the tool run (probed on Codex 0.153.2)"},
        "stop": {"event": "Stop", "fails_closed": false,
            "why": "no recording shows Codex keeping a session going for a stop hook"},
        "guarantee": "merge and main hook",
        "note": "the guarantee does not rest on this hook: merge and the host hook re-judge every change",
    }));
    Ok(())
}

/// The `hook-overrides` row (G154, R22): the settings files the agent product reads beside the
/// project's that switch bay's hooks off, by `disableAllHooks: true` or
/// `allowManagedHooksOnly: true`. Red with `HOOKS_MISSING`, naming each file; a file that cannot
/// be read is named too, since what it does is unknown. Another tool's hooks for bay's events
/// are listed under `added`: they run beside bay's. Doctor only reads them.
fn hook_overrides_row(paths: &[std::path::PathBuf], report: &mut Report) {
    let mut overrides = Vec::new();
    let mut added = Vec::new();
    for path in paths {
        let file = path.display().to_string();
        let settings = match agent_settings::read(path) {
            Ok(settings) => settings,
            Err(why) => {
                overrides.push(json!({"file": file, "unreadable": why}));
                continue;
            }
        };
        let disabled = settings.get("disableAllHooks") == Some(&Value::Bool(true));
        let managed_only = settings.get("allowManagedHooksOnly") == Some(&Value::Bool(true));
        // Claude Code runs the hooks of every settings scope together, so another tool's entry
        // for one of bay's events adds to bay's, never replaces it (R22). It is listed, and
        // only a setting that switches hooks off weakens bay's.
        let events = agent_settings::claude_events_without_bay(&settings);
        if !events.is_empty() {
            added.push(json!({"file": file, "events": events}));
        }
        if disabled || managed_only {
            overrides.push(json!({"file": file, "disable_all_hooks": disabled,
                "allow_managed_hooks_only": managed_only}));
        }
    }
    if overrides.is_empty() {
        report
            .rows
            .push(json!({"name": "hook-overrides", "state": "green",
            "read": paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
            "overrides": [], "added": added}));
        return;
    }
    let files: Vec<&str> = overrides
        .iter()
        .filter_map(|found| found["file"].as_str())
        .collect();
    report.red(
        Reason::HooksMissing,
        Some("local settings weaken bay's hooks"),
    );
    report.rows.push(json!({
        "name": "hook-overrides",
        "state": "red",
        "overrides": overrides,
        "added": added,
        "recovery": format!(
            "edit {}: remove disableAllHooks and allowManagedHooksOnly, which switch bay's hooks off",
            files.join(", ")
        ),
    }));
}

/// The `agent-hooks` row of one agent product (H4): whether its early refusal fails closed,
/// read from the `onFailure` of bay's installed `PreToolUse` entry, and that `Stop` cannot
/// (Claude Code ignores `onFailure` there, so the Stop refusal is a once-only nudge),
/// and that the deny holds under `bypassPermissions` (G153, the G61 probes). Informational: red
/// only when bay's entries are missing, and the `hooks` row already gives that reason. The
/// guarantee never rests on this hook: land and the host hook re-judge.
fn claude_hooks_posture(settings: &serde_json::Map<String, Value>, entries_present: bool) -> Value {
    let on_failure = agent_settings::claude_pre_tool_on_failure(settings);
    let early_refusal = match &on_failure {
        None => "none",
        Some(Some(value)) if value == "block" => "fail_closed",
        Some(_) => "fail_open",
    };
    json!({
        "name": "agent-hooks",
        "product": "claude",
        "state": state(entries_present),
        "early_refusal": early_refusal,
        "pre_tool": {"event": "PreToolUse", "on_failure": on_failure.flatten()},
        "stop": {"event": "Stop", "fails_closed": false,
            "why": "the product ignores onFailure on Stop; the Stop refusal is asked once"},
        // G153: the G61 probes P5a and P5b ran the installed entry under both bypass flags.
        "bypass_permissions": {"deny_holds": entries_present,
            "why": "PreToolUse hooks run in bypassPermissions and exit 2 still denies (probed on Claude Code 2.1.303); session rows name each session's permission_mode"},
        "guarantee": "merge and main hook",
        "note": "the guarantee does not rest on this hook: merge and the host hook re-judge every change",
    })
}

/// The open quarantines of the policy at trunk as this box last read it (an
/// overdue quarantine is shown by `bay doctor`). Present only when a quarantine is open, or as
/// `not judged` when the policy cannot be read (G104b). It is never red: the contract has
/// no reason code for it, and an overdue quarantine stays in force until the fixing change
/// removes it.
fn quarantine_row(git: &Git, config: &Config, bare: bool, report: &mut Report) {
    let trunk = if bare {
        let name = git
            .run(&["config", "--get", host::TRUNK_KEY])
            .unwrap_or_else(|_| config.trunk().to_owned());
        format!("refs/heads/{name}")
    } else {
        format!("refs/remotes/{}/{}", config.remote(), config.trunk())
    };
    let open = match crate::status::open_quarantines(git, &trunk) {
        Ok(open) => open,
        // G104b: a policy this box cannot read is no judgement of its quarantines.
        Err(why) => {
            report
                .rows
                .push(json!({"name": "quarantine", "required": false,
                "state": "not judged", "note": why}));
            return;
        }
    };
    if open.is_empty() {
        return;
    }
    let overdue = open.iter().any(|quarantine| quarantine["overdue"] == true);
    report.rows.push(json!({
        "name": "quarantine",
        "required": false,
        "state": if overdue { "overdue" } else { "green" },
        "quarantines": open,
    }));
}

/// The `repository` row (G157): HEAD's distance from the trunk tracking ref, ahead and behind,
/// from local refs only (doctor never fetches, so behind is as of the last fetch), and the
/// count of tracked files that differ from HEAD, so a checkout that runs code no commit
/// describes is named. Informational: green, with a note when HEAD is behind or files are
/// modified. `git status` runs without optional locks, so the read writes no index.
fn repository_row(git: &Git, config: &Config, report: &mut Report) {
    let trunk = format!("refs/remotes/{}/{}", config.remote(), config.trunk());
    let distance = git
        .run(&[
            "rev-list",
            "--left-right",
            "--count",
            &format!("HEAD...{trunk}"),
        ])
        .ok()
        .and_then(|counts| {
            let (ahead, behind) = counts.split_once(char::is_whitespace)?;
            Some((
                ahead.trim().parse::<u64>().ok()?,
                behind.trim().parse::<u64>().ok()?,
            ))
        });
    let modified = git
        .run(&[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=no",
        ])
        .ok()
        .map(|status| status.lines().count());
    let mut notes = Vec::new();
    match distance {
        None => notes.push(format!(
            "no distance from {trunk}: HEAD or the main tracking ref is missing"
        )),
        Some((_, behind)) if behind > 0 => notes.push(format!(
            "HEAD is {behind} commits behind {trunk} as of the last fetch"
        )),
        Some(_) => {}
    }
    match modified {
        None => notes.push("the modified tracked files could not be read".to_owned()),
        Some(count) if count > 0 => notes.push(format!(
            "{count} tracked files differ from HEAD: this checkout runs code no commit describes"
        )),
        Some(_) => {}
    }
    let mut row = json!({
        "name": "repository",
        "required": false,
        "state": "green",
        "trunk": trunk,
        "ahead": distance.map(|(ahead, _)| ahead),
        "behind": distance.map(|(_, behind)| behind),
        "modified": modified,
        "fetched": false,
    });
    if !notes.is_empty() {
        row["note"] = json!(notes.join("; "));
    }
    report.rows.push(row);
}

/// The last live summary push of this repository, present only when it failed: the
/// pusher runs detached from the agent hook, so its refusal (a live ref bound to another key,
/// for one) is shown here instead of being lost. Never red: no reason code names it.
fn live_row(git: &Git, report: &mut Report) {
    let Ok(common) = git.run(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) else {
        return;
    };
    let Some(last) = crate::live::last_push(Path::new(&common)) else {
        return;
    };
    if last["ok"] == false {
        report.rows.push(json!({
            "name": "live",
            "required": false,
            "state": "failed",
            "at": last["at"],
            "why": last["why"],
        }));
    }
}

/// The `key-custody` row (G145, `crate::custody`), on every box. In a work repository its
/// session records are this machine's evidence of which account runs agent sessions, and the
/// row names whether the policy at trunk requires actor proof (G243b): `true`, `false`, or the
/// reason it could not be read.
fn custody_row(git: &Git, config: &Config, info: Option<&RepoInfo>, report: &mut Report) {
    let sessions = info.filter(|info| !info.bare).and_then(|_| {
        git.run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .ok()
            .map(|common| Path::new(&common).join("bay").join("sessions"))
    });
    let mut custody = crate::custody::row(git, sessions.as_deref());
    if let Some(info) = info {
        let trunk = if info.bare {
            let name = git
                .run(&["config", "--get", host::TRUNK_KEY])
                .unwrap_or_else(|_| config.trunk().to_owned());
            format!("refs/heads/{name}")
        } else {
            format!("refs/remotes/{}/{}", config.remote(), config.trunk())
        };
        let required = match crate::policy::requires_actor_proof_at(git, &trunk) {
            Ok(required) => json!(required),
            Err(why) => json!({"unread": why}),
        };
        // The judgement land makes (`crate::custody::actor_proof`), so the two never disagree.
        let refused = required == json!(true)
            && crate::custody::actor_proof(git, sessions.as_deref()).unproven();
        custody.row["require_actor_proof"] = required;
        if refused {
            custody.row["actor_refusal"] = json!(
                "the policy on main sets [agent] require_actor_proof: merge is refused ACTOR_UNPROVEN on this machine"
            );
        }
    }
    if custody.exposed {
        report.red(
            Reason::KeyExposed,
            Some("a signing key is readable by the session account"),
        );
    }
    report.rows.push(custody.row);
}

/// The `environments` row: the policy environments this box's executor
/// serves (`bay.checkEnvironment`), and whether the box declared them or takes the
/// default, every environment, as before the declaration existed. Under the default, `serves`
/// lists the environments of the policy at trunk as this box last read it. For a stated
/// executor (G63) a declaration that names none is red with `CHECK_UNAVAILABLE`: it would run no
/// check. An agent view only reports it.
fn environments_row(git: &Git, config: &Config, executor: bool, report: &mut Report) {
    let trunk = format!("refs/remotes/{}/{}", config.remote(), config.trunk());
    let policy = crate::policy::load_at(git, &trunk).ok().flatten();
    let served = crate::check::Served::read(git);
    let mut needed: Vec<String> = policy
        .as_ref()
        .map(|policy| {
            policy
                .checks
                .iter()
                .filter(|entry| !policy.is_quarantined(entry) && !entry.is_approval())
                .map(|entry| entry.environment.clone())
                .collect()
        })
        .unwrap_or_default();
    needed.sort();
    needed.dedup();
    let listed: Vec<String> = match &served {
        crate::check::Served::Every => needed.clone(),
        crate::check::Served::Declared(declared) => declared.clone(),
    };
    let none = matches!(&served, crate::check::Served::Declared(declared) if declared.is_empty());
    let mut row = json!({"name": "environments", "declared": served.declared(),
        "source": served.source(), "serves": listed, "required": executor,
        "state": if !executor { "informational" } else if none { "red" } else { "green" }});
    if served == crate::check::Served::Every {
        row["note"] = json!(format!(
            "{} is not set: this box serves every environment; declare one value per environment to serve only those",
            crate::check::ENVIRONMENT_KEY
        ));
    }
    // G1139: the checks this box does not run, as their variables are not set here.
    let lacking = policy
        .as_ref()
        .map(|policy| served.lacking(policy))
        .unwrap_or_default();
    if !lacking.is_empty() {
        let checks: Vec<&str> = lacking
            .iter()
            .filter_map(|row| row["check"].as_str())
            .collect();
        row["note"] = json!(format!(
            "{} is not set: this box serves every environment, and runs no check that names in env a variable this process does not set ({}); declare one value per environment to serve only those",
            crate::check::ENVIRONMENT_KEY,
            checks.join(", ")
        ));
        row["lacking"] = json!(lacking);
    }
    // G974: the environments this box says no other machine can serve.
    let single = crate::check::single_machine(git);
    if !single.is_empty() {
        row["single_machine"] = json!(single);
    }
    let unserved: Vec<&String> = needed
        .iter()
        .filter(|environment| !served.serves(environment))
        .collect();
    if !unserved.is_empty() {
        row["unserved"] = json!(unserved);
    }
    if none {
        row["recovery"] = json!(format!(
            "git config --global --add {} <environment>",
            crate::check::ENVIRONMENT_KEY
        ));
        if executor {
            report.red(
                Reason::CheckUnavailable,
                Some("this box serves no check environment"),
            );
        }
    }
    report.rows.push(row);
}

/// G898: the caps this box sets on its runner's share of the work ([`crate::load::Cap`]), each
/// with the repository's value and the one in force. Present only when the box sets one. A cap
/// bay cannot take is `refused` and leaves the repository's value; the runner runs on, so the
/// row is never red.
fn runner_caps_row(git: &Git, config: &Config) -> Option<Value> {
    let caps: Vec<crate::load::Cap> = [
        crate::load::parallel_checks_cap(git, config),
        crate::load::ahead_cap(git, config),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!caps.is_empty()).then(|| {
        let refused = caps.iter().any(|cap| cap.set.is_err());
        json!({
            "name": "runner-caps",
            "required": false,
            "state": if refused { "refused" } else { "capped" },
            "caps": caps.iter().map(crate::load::Cap::row).collect::<Vec<_>>(),
        })
    })
}

/// G946: the cgroups whose CPU pressure this box's check-start limit is judged against
/// ([`crate::load::CPU_CGROUP_KEY`]), with each that exists now and its pressure. Present only
/// when the box names one. Names that match no cgroup are `unmatched`: nothing the box protects
/// runs, so its runner does not wait. Advice, never red.
fn cpu_cgroup_row(git: &Git) -> Option<Value> {
    let row =
        |state: &str| json!({"name": "check-start-cgroups", "required": false, "state": state});
    let named = match crate::load::cgroups(git) {
        Ok(named) if named.is_empty() => return None,
        Ok(named) => named,
        Err(error) => {
            let mut refused = row("refused");
            refused["error"] = json!(error);
            return Some(refused);
        }
    };
    Some(match crate::load::cgroup_pressures(git) {
        Ok(found) => {
            let mut read = row(if found.is_empty() {
                "unmatched"
            } else {
                "matched"
            });
            read["named"] = json!(named);
            read["cgroups"] = found
                .iter()
                .map(|(cgroup, some)| json!({"cgroup": cgroup, "cpu_some_avg10": some}))
                .collect();
            read
        }
        Err(error) => {
            let mut refused = row("refused");
            refused["named"] = json!(named);
            refused["error"] = json!(error);
            refused["recovery"] = json!(crate::load::RECOVERY);
            refused
        }
    })
}

/// G642: the pre-merge checks every change waits for, whatever its files, so no change can merge
/// at once (G403). A repository may mean that, so it is advice and never red. Present only when
/// there is one.
fn pre_merge_row(git: &Git, config: &Config) -> Option<Value> {
    let trunk = format!("refs/remotes/{}/{}", config.remote(), config.trunk());
    let policy = crate::policy::load_at(git, &trunk).ok().flatten()?;
    // No glob a repository writes for its own files names this path; one that matches it matches all.
    let any_path = ["bay-any-directory/bay-any-file".to_owned()];
    let mut every: Vec<&str> = policy
        .checks
        .iter()
        .filter(|check| check.stage != crate::policy::Stage::Post && check.wakes(&any_path))
        .map(|check| check.id.as_str())
        .collect();
    every.sort_unstable();
    every.dedup();
    (!every.is_empty()).then(|| {
        json!({"name": "pre_merge", "required": false, "state": "informational",
            "every_change_waits_for": every,
            "note": "every change waits for these checks, a document too: if one need not read every path, give it when_paths or stage = \"post\", and what it does not read merges at once"})
    })
}

/// For a stated executor (G63): each `env` name of a required check in the policy at trunk, as
/// this box last read it, is set in this environment. An executor that lacks one records that
/// check as `infra_failure`, so the box is red with `CHECK_ENV_UNSET` before the
/// first landing instead. A missing or invalid policy is the landing's refusal, not this row's.
fn check_env_row(git: &Git, config: &Config, report: &mut Report) {
    let trunk = format!("refs/remotes/{}/{}", config.remote(), config.trunk());
    let policy = match crate::policy::load_at(git, &trunk) {
        Ok(Some(policy)) => policy,
        Ok(None) => {
            report.rows.push(
                json!({"name": "check-env", "required": true, "state": "green",
                "note": "no policy on main"}),
            );
            return;
        }
        Err(error) => {
            report
                .rows
                .push(json!({"name": "check-env", "required": true,
                "state": "not judged", "note": String::from(error)}));
            return;
        }
    };
    // A check of an environment this box does not serve never runs here, so its variables are
    // not this box's concern (seen 2026-10-25: a runner serving two of three
    // environments read red for the third's).
    let served = crate::check::Served::read(git);
    path_links_row(git, &policy, &served, report);
    let unset: Vec<Value> = policy
        .checks
        .iter()
        .filter(|entry| !policy.is_quarantined(entry) && served.serves(&entry.environment))
        .flat_map(|entry| {
            entry
                .env
                .iter()
                .filter(|name| std::env::var_os(name).is_none())
                .map(|name| {
                    json!({"check": entry.id, "environment": entry.environment, "env": name})
                })
        })
        .collect();
    if unset.is_empty() {
        report
            .rows
            .push(json!({"name": "check-env", "required": true, "state": "green"}));
        return;
    }
    report.red(Reason::CheckEnvUnset, Some("a check's env name is unset"));
    report.rows.push(
        json!({"name": "check-env", "required": true, "state": "red",
        "unset": unset, "recovery": "set each named variable in the runner's environment"}),
    );
}

/// G979 (seen 2026-11-29: one box's package manager was a link to a file
/// outside every read path, and each check of its environment collected 0 units for a week): the
/// `check-path-links` row names each place a served check looks a program up in (its `path`, and
/// each absolute path an `env` value of this process names) that the check sandbox does not
/// show, and each link there whose file it does not show ([`crate::check::sandbox::unseen_links`]).
/// Degraded, never red: a check that never starts the program still passes. No row when there is
/// none.
fn path_links_row(
    git: &Git,
    policy: &crate::policy::Policy,
    served: &crate::check::Served,
    report: &mut Report,
) {
    let sandbox = crate::check::Sandbox::here().of_box(git);
    let mut found: std::collections::BTreeMap<(String, String), Vec<String>> =
        std::collections::BTreeMap::new();
    for entry in policy
        .checks
        .iter()
        .filter(|entry| !policy.is_quarantined(entry) && served.serves(&entry.environment))
    {
        let mut places = entry.path.clone();
        for value in entry.env.iter().filter_map(std::env::var_os) {
            places.extend(
                std::env::split_paths(&value)
                    .filter(|place| place.is_absolute())
                    .map(|place| place.display().to_string()),
            );
        }
        let unseen = crate::check::sandbox::unseen_links(
            sandbox.kind,
            &places,
            (&sandbox.read, &[]),
            entry.network,
        );
        for (link, file) in unseen {
            found
                .entry((link.display().to_string(), file.display().to_string()))
                .or_default()
                .push(entry.id.clone());
        }
    }
    if found.is_empty() {
        return;
    }
    let links: Vec<Value> = found
        .into_iter()
        .map(|((link, file), checks)| json!({"link": link, "file": file, "checks": checks}))
        .collect();
    let key = crate::check::READ_PATH_KEY;
    report.rows.push(json!({"name": "check-path-links", "state": "degraded", "links": links,
        "note": "the check sandbox does not show each file named, so a program there does not start in a check",
        "recovery": format!("let checks read each file's directory: git config --global --add {key} <dir>")}));
}

/// The `signing` row (N-21), never red: whether this repository has a key registry, and what it
/// signs under the policy at trunk, `all` or `approvals` (`[policy] signing`). Without a
/// registry nothing is signed, and no approval can count.
fn signing_row(git: &Git, report: &mut Report) {
    let row = match crate::registry::Registry::current(git) {
        Ok(None) => json!({"name": "signing", "required": false, "state": "green",
            "registry": null, "mode": "unsigned",
            "note": "no key registry: nothing is signed, and no approval can count"}),
        Ok(Some(registry)) if registry.signs_all() => json!({"name": "signing",
            "required": false, "state": "green", "registry": registry.commit,
            "mode": registry.mode().name(),
            "note": "merges, requests, chains and evidence are signed by enrolled keys"}),
        Ok(Some(registry)) => json!({"name": "signing", "required": false, "state": "green",
            "registry": registry.commit, "mode": registry.mode().name(),
            "note": "only approvals are signed, by keys of the registry's approver file; landings, requests, chains and other evidence run unsigned"}),
        // 0.3.3: a registry no version rule allows breaks every signed judgement: red, named.
        Err(why) => {
            report.red(
                Reason::RegistryUnreadable,
                Some("the key registry cannot be read"),
            );
            json!({"name": "signing", "required": false, "state": "red", "note": why,
                "recovery": "a registry key signs a version that fixes the named line; for a removed key enrolled again, bay enrol --remove <class> <name> --reason revoked"})
        }
    };
    report.rows.push(row);
}

/// For a stated executor under a registry (G63): the executor key that signs its
/// publications and the producer key that signs its evidence are set, and each one's name is
/// enrolled in its class file. Without a registry the executor publishes unsigned: green. Under
/// `[policy] signing = "approvals"` (N-21) neither key is needed: green.
///
/// G807: the row names a live runner whose presence names this runner's producer under its own
/// runner name (`shared_with`), red: the two collide on one notes ref.
fn executor_keys_row(git: &Git, keys: &crate::signing::Keys, report: &mut Report) {
    keys_row(git, keys, report);
    let Some(producer) = crate::presence::named_producer(keys) else {
        return;
    };
    let shared: Vec<Value> = crate::presence::sharing(git, &keys.executor_name, producer)
        .into_iter()
        .map(|(runner, machine)| json!({"runner": runner, "machine": machine}))
        .collect();
    let Some(row) = report
        .rows
        .iter_mut()
        .rev()
        .find(|row| row["name"] == "runner-keys")
    else {
        return;
    };
    if shared.is_empty() {
        return;
    }
    row["state"] = json!("red");
    row["producer_name"] = json!(producer);
    row["shared_with"] = json!(shared);
    row["recovery"] = json!("give each runner its own bay.producerName");
    report.red(
        Reason::ProducerShared,
        Some("a live runner writes as this runner's producer"),
    );
}

fn keys_row(git: &Git, keys: &crate::signing::Keys, report: &mut Report) {
    use crate::registry::{KeyClass, Registry};
    let registry = match Registry::current(git) {
        Ok(None) => {
            report
                .rows
                .push(json!({"name": "runner-keys", "required": false,
                "state": "green", "note": "no registry: the runner merges unsigned"}));
            return;
        }
        // N-21: under `[policy] signing = "approvals"` no executor or producer key signs.
        Ok(Some(registry)) if !registry.signs_all() => {
            report.rows.push(json!({"name": "runner-keys", "required": false,
                "state": "green", "signing": registry.mode().name(),
                "note": "the policy on main says [policy] signing = \"approvals\": the runner merges unsigned, and only approvals are signed"}));
            return;
        }
        Ok(Some(registry)) => registry,
        Err(why) => {
            report.red(Reason::ExecutorKeyMissing, Some("registry unreadable"));
            report
                .rows
                .push(json!({"name": "runner-keys", "required": true,
                "state": "red", "note": why}));
            return;
        }
    };
    let judge = |set: bool, class: KeyClass, name: &str| match (set, registry.enrols(class, name)) {
        (false, _) => "not set",
        (true, true) => "enrolled",
        (true, false) => "not enrolled",
    };
    let executor = judge(
        keys.executor.is_some(),
        KeyClass::Runner,
        &keys.executor_name,
    );
    let producer = judge(
        keys.producer.is_some(),
        KeyClass::Producer,
        &keys.producer_name,
    );
    let green = executor == "enrolled" && producer == "enrolled";
    let mut row = json!({"name": "runner-keys", "required": true, "state": state(green),
        "executor": executor, "executor_name": keys.executor_name,
        "producer": producer, "producer_name": keys.producer_name});
    if !green {
        report.red(Reason::ExecutorKeyMissing, Some("runner keys not enrolled"));
        row["recovery"] = json!(
            "set bay.runnerKey and bay.producerKey, under the names bay.runnerName and bay.producerName that the registry enrols"
        );
    }
    report.rows.push(row);
}

/// G67, for a stated executor: its own presence as its last pass wrote it (the local
/// `refs/bay/executor/<executor>`, `crate::presence`), with its age on this box's clock, whether
/// it is stale, and how its last push went. Never red: an executor that has not run yet has
/// published none, and its first pass publishes it.
fn presence_row(git: &Git, config: &Config, keys: &crate::signing::Keys, report: &mut Report) {
    let name = crate::presence::presence_ref(&keys.executor_name);
    let record = git
        .ref_target(&name)
        .ok()
        .flatten()
        .and_then(|tip| crate::presence::record_at(git, &tip).ok().flatten());
    let mut row = json!({"name": "presence", "required": false,
        "executor": keys.executor_name, "ref": name});
    match record {
        None => {
            row["state"] = json!("none");
            row["note"] = json!(
                "this runner has written no presence here yet; each pass of bay runner run writes it"
            );
        }
        Some(record) => {
            // One box's own record: its time and this clock are the same machine's.
            let at = crate::live::unix_at(&record).unwrap_or(0);
            let judged = crate::presence::age(
                &record,
                at,
                crate::presence::reader_now(),
                config.takeover().as_secs(),
                config.progress_deadline().as_secs(),
            );
            row["state"] = json!(if judged.stale { "stale" } else { "green" });
            row["at"] = record["at"].clone();
            row["age_s"] = json!(judged.age_s);
            row["stale_after_s"] = json!(judged.stale_after_s);
            row["bay"] = record["bay"].clone();
            row["environments"] = record["environments"].clone();
            row["holding"] = record["holding"].clone();
            row["queue_depth"] = record["queue_depth"].clone();
        }
    }
    let common = git
        .run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok();
    if let Some(last) = common
        .as_deref()
        .and_then(|common| crate::presence::last_push(Path::new(common)))
    {
        row["last_push"] = last;
    }
    report.rows.push(row);
}

/// The check sandbox: red with `SANDBOX_ABSENT` on a box in the executor or
/// producer role (it has `bay.runnerKey` or `bay.producerKey`) where no check would run for
/// want of a sandbox. A box in the agent-view role runs no checks, so it is not red there.
fn sandbox_row(sandbox: &crate::check::Sandbox, runs_checks: bool, report: &mut Report) {
    let row = match (&sandbox.refusal, runs_checks) {
        (None, _) if sandbox.kind == "none" => json!({"name": "sandbox", "kind": "none",
            "required": runs_checks, "state": "green",
            "note": "no check sandbox; this box chose to run checks without one (bay.runnerSandbox = none)"}),
        (None, _) => json!({"name": "sandbox", "kind": sandbox.kind, "required": runs_checks,
            "state": "green"}),
        (Some(_), false) => json!({"name": "sandbox", "kind": sandbox.kind, "required": false,
            "state": "green", "note": "no check sandbox; this box runs no checks (agent-view role)"}),
        (Some(why), true) => {
            report.red(Reason::SandboxAbsent, Some("no check sandbox"));
            let confined = crate::agent_sandbox::here()
                .then_some("run this command again outside Codex's sandbox, if the user approves");
            let recovery = confined.map(str::to_owned).or_else(crate::check::apparmor_remedy_here).unwrap_or_else(|| {
                "install the check sandbox, or choose to run checks without one: git config --global bay.runnerSandbox none".to_owned()
            });
            json!({"name": "sandbox", "kind": sandbox.kind, "required": true, "state": "red",
                "note": why, "recovery": recovery})
        }
    };
    report.rows.push(row);
}

/// G1141: the box's choice to start no program a repository names (`bay.repoPrograms`), read by
/// [`crate::run::box_runs_no_repo_programs`]. No row when it is unset. With `none` the row names
/// what bay does not start. A value bay does not know, or a Git that does not answer, starts none
/// of them either: the row is degraded and names the fault.
fn repo_programs_row(chose: Result<bool, String>) -> Option<Value> {
    const SKIPPED: &str = "the hold plugin holds main; the notify, wake, prune and runtime plugins, a named assets command, the executor's command and bay plugin test of wake, notify and assets start nothing";
    match chose {
        Ok(false) => None,
        Ok(true) => Some(json!({"name": "repo_programs", "state": "green",
            "note": format!("this machine starts no program a repository names ({} = none): {SKIPPED}",
                crate::run::REPO_PROGRAMS_KEY)})),
        Err(why) => Some(json!({"name": "repo_programs", "state": "degraded",
            "note": format!("{why}, so {SKIPPED}"),
            "recovery": format!("git config --global {} none, or git config --global --unset {}",
                crate::run::REPO_PROGRAMS_KEY, crate::run::REPO_PROGRAMS_KEY)})),
    }
}

/// G285, G955: the rows of what the box sets for its checks: its read paths and its CPU list.
/// `sandbox` is the check sandbox's kind, and `hidden` what a check here never reads (G1002).
fn box_check_rows(
    git: &Git,
    (sandbox, hidden): (&str, Option<&[PathBuf]>),
    runs_checks: bool,
    report: &mut Report,
) {
    read_paths_row(git, (sandbox, hidden), runs_checks, report);
    check_cpus_row(git, report);
    check_nice_row(git, report);
}

/// G1271: the `check-nice` row: the box's niceness for checks (`bay.checkNice`). Degraded for a value
/// that is not one: every check is then refused, naming it. No row when the box sets none.
fn check_nice_row(git: &Git, report: &mut Report) {
    let key = crate::check::NICE_KEY;
    let row = match crate::check::check_nice(git) {
        Ok(None) => return,
        Ok(Some(nice)) => json!({"name": "check-nice", "key": key, "state": "green", "nice": nice}),
        Err(why) => json!({"name": "check-nice", "key": key, "state": "degraded", "note": why,
            "recovery": format!("set 0 to 19: git config {key} <n>; or unset it: git config --unset {key}")}),
    };
    report.rows.push(row);
}

/// G285: the `check-read-paths` row: the box's read-only paths for checks
/// (`bay.checkReadPath`), each with whether it exists. A path that does not exist is degraded.
/// G1002: a value that is not absolute, or a path that holds or lies in one a check never reads
/// ([`crate::check::read_path_refusal`]), refuses every check, naming it: the row is red
/// (`CHECK_READ_PATH_REFUSED`) on a box that runs checks, and degraded on one that runs none.
/// No row when the box sets none.
fn read_paths_row(
    git: &Git,
    (sandbox, hidden): (&str, Option<&[PathBuf]>),
    runs_checks: bool,
    report: &mut Report,
) {
    let key = crate::check::READ_PATH_KEY;
    let refused = if runs_checks { "red" } else { "degraded" };
    let row = match crate::check::read_paths(git) {
        Ok(paths) if paths.is_empty() => return,
        Ok(paths) => {
            let missing: Vec<String> = paths
                .iter()
                .filter(|path| !path.exists())
                .map(|path| path.display().to_string())
                .collect();
            let listed: Vec<Value> = paths
                .iter()
                .map(|path| json!({"path": path.display().to_string(), "exists": path.exists()}))
                .collect();
            let overlap =
                hidden.and_then(|hidden| crate::check::read_path_refusal(sandbox, &paths, hidden));
            let state = match (&overlap, missing.is_empty()) {
                (Some(_), _) => refused,
                (None, true) => "green",
                (None, false) => "degraded",
            };
            let mut row = json!({"name": "check-read-paths", "key": key, "paths": listed,
                "state": state});
            if !missing.is_empty() {
                row["missing"] = json!(missing);
                row["note"] =
                    json!("a read path that does not exist is not bound: a check cannot read it");
                row["recovery"] = json!(format!(
                    "create the path, or remove it: git config --global --unset {key} <path>"
                ));
            }
            if let Some(why) = overlap {
                row["note"] = json!(why);
                row["recovery"] = json!(format!(
                    "remove that path, and add one that neither holds nor lies in what a check never reads: git config --global --unset {key} <path>; git config --global --add {key} <narrower path>"
                ));
            }
            row
        }
        Err(why) => json!({"name": "check-read-paths", "key": key, "state": refused,
            "note": why,
            "recovery": format!("set each value to an absolute path or one starting with ~/: git config --global --replace-all {key} <path>")}),
    };
    if row["state"] == "red" {
        report.red(
            Reason::CheckReadPathRefused,
            Some("a check read path refuses every check"),
        );
    }
    report.rows.push(row);
}

/// G955: the `check-cpus` row: the box's CPU list for checks (`bay.checkCpus`) and `count`, how
/// many of its CPUs this process may run on (a runner under a supervisor may have other CPUs;
/// its checks get the list's CPUs among its own). Degraded when this machine cannot pin a check
/// to the list (every check is then refused, naming it), or none of its CPUs is one this
/// process may run on (a check then cannot start). No row when the box sets none. G1025: and,
/// for each live runner of this box, how many CPUs of the list its checks get, and which not
/// ([`Cpus::row`]).
fn check_cpus_row(git: &Git, report: &mut Report) {
    let key = crate::check::CPUS_KEY;
    let recovery = format!(
        "set a CPU list, as 0-5,12-17: git config --global {key} <list>; or unset it: git config \
         --global --unset {key}"
    );
    let row = match crate::check::check_cpus(git)
        .and_then(|cpus| cpus.map(crate::check::pinnable).transpose())
    {
        Ok(None) => return,
        Ok(Some(cpus)) => {
            let listed = crate::check::cpu_list(&cpus).unwrap_or_default();
            // G1025: each live runner of this box pins its checks to the list's CPUs among its
            // own, which its service manager may have narrowed.
            let runners: Vec<(u32, Option<Vec<u32>>)> = crate::executor::live_pids()
                .into_iter()
                .map(|pid| (pid, crate::check::cpus_of(pid)))
                .collect();
            let shown = Cpus {
                key,
                list: &cpus,
                listed: &listed,
                recovery: &recovery,
            };
            shown.row(crate::check::own_cpus().as_deref(), &runners)
        }
        Err(why) => json!({"name": "check-cpus", "key": key, "state": "degraded", "note": why,
            "recovery": recovery}),
    };
    report.rows.push(row);
}

/// G955, G1025: what the `check-cpus` row shows of the box's CPU list: its key, the list as
/// set, its CPUs, and the row's recovery.
struct Cpus<'a> {
    key: &'a str,
    list: &'a str,
    listed: &'a [u32],
    recovery: &'a str,
}

impl Cpus<'_> {
    /// The CPUs of the list outside `own`: a check pinned by a process that may run on `own`
    /// runs on the list's other CPUs, with no word.
    fn outside(&self, own: &[u32]) -> Vec<u32> {
        self.listed
            .iter()
            .filter(|cpu| !own.contains(cpu))
            .copied()
            .collect()
    }

    /// The row, with `own` the CPUs this process may run on (`None` unread) and `runners` each
    /// live runner of this box with its own (`None` unread). It counts, for this process and for
    /// each runner, the CPUs of the list a check gets there and names those `outside` (G1025: on
    /// one box a runner's unit had 4 of the 8 listed CPUs). Degraded where a check gets none, as
    /// a check cannot start there; CPUs outside a runner's own are a note, never degraded, as
    /// runners with different CPUs may share one list.
    fn row(&self, own: Option<&[u32]>, runners: &[(u32, Option<Vec<u32>>)]) -> Value {
        let Some(own) = own else {
            return json!({"name": "check-cpus", "key": self.key, "cpus": self.list,
                "state": "degraded",
                "note": "the CPUs this process may run on could not be read in /proc/self/status"});
        };
        let text = |cpus: &[u32]| {
            cpus.iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        let outside = self.outside(own);
        let count = self.listed.len() - outside.len();
        let mut notes = Vec::new();
        // G1353: the runners run the checks. A session kept off the list's CPUs judged a machine
        // degraded whose runners were all on it.
        let mut degraded = count == 0 && runners.iter().all(|(_, set)| set.is_none());
        if degraded {
            notes.push(
                "no CPU of the list is one this process may run on: a check cannot start"
                    .to_owned(),
            );
        }
        let mut shown = Vec::new();
        for (pid, set) in runners {
            let Some(set) = set else {
                shown.push(json!({"pid": pid, "count": null, "outside": null}));
                continue;
            };
            let out = self.outside(set);
            let got = self.listed.len() - out.len();
            if got == 0 {
                degraded = true;
                notes.push(format!(
                    "runner {pid} may run on CPUs {} and none of the list: its checks cannot start",
                    text(set)
                ));
            } else if !out.is_empty() {
                notes.push(format!(
                    "runner {pid} may run on CPUs {}: its checks run on {got} of the {} listed, \
                     not on {}",
                    text(set),
                    self.listed.len(),
                    text(&out)
                ));
            }
            shown.push(json!({"pid": pid, "count": got, "outside": out}));
        }
        let mut row = json!({"name": "check-cpus", "key": self.key, "cpus": self.list,
            "count": count, "outside": outside,
            "state": if degraded { "degraded" } else { "green" }});
        if !shown.is_empty() {
            row["runners"] = json!(shown);
        }
        if !notes.is_empty() {
            row["note"] = json!(notes.join("; "));
        }
        if degraded {
            row["recovery"] = json!(self.recovery);
        }
        row
    }
}

/// The installed skill at `$HOME/.claude/skills/bay/` (or `$CLAUDE_CONFIG_DIR/skills/bay/`
/// when that is set, the path install writes, G65) against the skill this bay version
/// installs (G49), and (G319) the copy in every other Claude config directory on the
/// machine (`skill::config_dirs`), each listed in `dirs`. A consumer repository's skills are
/// never this copy. A mismatch is red on every box; a missing copy is red only where the Claude
/// adapter is configured, and the one Codex reads only where the Codex adapter is (G1432).
/// `mismatched` names each config directory that makes the row red.
fn skill_row(git: &Git, config: &Config, report: &mut Report) -> Result<(), String> {
    let home =
        crate::platform::home().ok_or("HOME is not set; doctor cannot name the skill path")?;
    let path = skill::installed_path(Path::new(&home), skill::config_dir().as_deref());
    let required = config.claude_adapter();
    let mut dirs = Vec::new();
    let mut mismatched = Vec::new();
    let (mut missing, mut differs) = (false, false);
    let mut differing: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut unreadable = false;
    // G1432: a project of Claude Code does not need the copy Codex reads, nor Codex's the others.
    let copies = skill::config_dirs(Path::new(&home), git)
        .into_iter()
        .map(|dir| (dir, false, required));
    let codex = skill::codex_dir(Path::new(&home), config.codex_adapter())
        .map(|dir| (dir, true, config.codex_adapter()));
    for (dir, for_codex, needed) in copies.chain(codex) {
        let compared = skill::compare(&dir.join("skills").join("bay"));
        if for_codex && let Err(why) = &compared {
            if needed {
                unreadable = true;
                mismatched.push(dir.display().to_string());
            }
            dirs.push(
                json!({"dir": dir.display().to_string(), "state": "unreadable",
                "why": why}),
            );
            continue;
        }
        let state = match compared? {
            skill::Installed::Matches => "green",
            skill::Installed::Missing => {
                missing |= !for_codex;
                if needed {
                    mismatched.push(dir.display().to_string());
                }
                "missing"
            }
            skill::Installed::Differs(files) => {
                differs = true;
                differing.extend(files.iter().cloned());
                mismatched.push(dir.display().to_string());
                // G777: which files of the copy differ, so a stale reference file is named.
                dirs.push(json!({"dir": dir.display().to_string(), "state": "differs",
                    "files": files}));
                continue;
            }
        };
        dirs.push(json!({"dir": dir.display().to_string(), "state": state}));
    }
    let mut row = json!({"name": "skill", "path": path.display().to_string(),
        "required": required || config.codex_adapter(), "dirs": dirs});
    if mismatched.is_empty() {
        // G1434: with the copy its own agent reads in place, a project of Codex lacks nothing.
        let lacks = missing && !config.codex_adapter();
        row["state"] = json!(if lacks { "missing" } else { "green" });
    } else {
        let note = if !differs {
            "skill not installed".to_owned()
        } else if differing.is_empty() {
            "skill does not match this bay".to_owned()
        } else {
            let names: Vec<String> = differing.into_iter().collect();
            format!("skill does not match this bay: {}", names.join(", "))
        };
        row["state"] = json!("red");
        row["note"] = json!(note);
        row["mismatched"] = json!(mismatched);
        row["recovery"] = json!(if unreadable {
            "make the named directory one you can read and write, then run install again"
        } else {
            "run install again"
        });
        report.red(
            Reason::SkillMismatch,
            Some(if differs {
                "skill does not match this bay"
            } else {
                "skill not installed"
            }),
        );
    }
    report.rows.push(row);
    Ok(())
}

fn probe_claude() -> Result<Program, String> {
    probe_program("claude")
}

/// `<name> --version` on this box: the version it prints (Codex prints `codex-cli 0.153.2`),
/// or absent when no such program is on `PATH`.
fn probe_program(name: &str) -> Result<Program, String> {
    let mut cmd = Command::new(crate::platform::program(name));
    cmd.arg("--version");
    let display = format!("{name} --version");
    match git::run_bounded(cmd, &display) {
        Err(GitError::Spawn(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(Program::Absent)
        }
        Err(error) => Err(error.message()),
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            Version::find(&text)
                .map(Program::Found)
                .ok_or_else(|| format!("{display} printed no version: {}", text.trim()))
        }
    }
}

fn recorded_unrelated_digest(git: &Git) -> Result<Option<String>, String> {
    match git.run(&["config", "--local", "--get", UNRELATED_HOOKS_KEY]) {
        Ok(value) => Ok(Some(value)),
        Err(GitError::Failed { .. }) => Ok(None),
        Err(error) => Err(error.message()),
    }
}

fn status_line(
    git_version: &Version,
    floor: &str,
    git_green: bool,
    claude: &Program,
    minimum: &Version,
    ready: bool,
    doctor_note: Option<&str>,
) -> String {
    let git_field = match (ready, git_green) {
        (true, _) => format!("git {git_version}"),
        (false, true) => format!("git {git_version} (floor {floor})"),
        (false, false) => format!("git {git_version} (floor {floor}, upgrade git)"),
    };
    let claude_field = match claude {
        Program::NotConfigured => "Claude Code is not the configured agent product".to_owned(),
        Program::Absent => format!("claude absent ({CLAUDE_ABSENT})"),
        Program::Found(version) if version < minimum => {
            format!("claude {version} (floor {CLAUDE_HOOK_MINIMUM}, {CLAUDE_RECOVERY})")
        }
        Program::Found(version) => format!("claude {version}"),
    };
    let doctor_field = match (ready, doctor_note) {
        (true, _) => "doctor ready".to_owned(),
        (false, None) => "doctor not ready".to_owned(),
        (false, Some(note)) => format!("doctor not ready ({note})"),
    };
    format!(
        "bay {} | {git_field} | {claude_field} | {doctor_field}",
        crate::version::BAY
    )
}

/// G756 (seen 2026-11-16: a panel waited 15 s on `bay doctor` for a verdict that rarely
/// changes): `bay doctor --deadline 0` probes nothing and answers at once with this machine's
/// last published verdict (`crate::live::publish_doctor`) and its age, or says none is held.
#[must_use]
pub fn saved(dir: &Path) -> BayResult {
    let repo = match crate::repo::Repo::open(dir) {
        Ok(repo) => repo,
        Err(error) => return BayResult::failed(error),
    };
    let held = crate::live::saved_doctor(&repo);
    let now = crate::live::unix_now();
    let detail = match held {
        Some((verdict, at)) => json!({
            "from_store": true,
            "verdict": verdict,
            "age_s": now.saturating_sub(at),
            "bay": crate::version::BAY,
        }),
        None => {
            json!({"from_store": true, "verdict": null, "age_s": null, "bay": crate::version::BAY})
        }
    };
    BayResult::ok(detail)
}

#[cfg(test)]
mod tests {
    use super::{Cpus, Report, sandbox_row};
    use crate::check::Sandbox;
    use crate::result::Reason;

    fn row(sandbox: &Sandbox, runs_checks: bool) -> (serde_json::Value, Option<Reason>) {
        let mut report = Report::default();
        sandbox_row(sandbox, runs_checks, &mut report);
        (report.rows.remove(0), report.first_red)
    }

    /// With no sandbox and no choice by the box, the row is red only on a box in
    /// the executor or producer role; an agent-view box runs no checks.
    #[test]
    fn the_sandbox_row_is_red_only_for_a_box_that_runs_checks() {
        let none = Sandbox::judge("none", Ok(false));
        let (red, reason) = row(&none, true);
        assert_eq!(red["state"], "red");
        assert!(matches!(reason, Some(Reason::SandboxAbsent)));
        let (agent_view, reason) = row(&none, false);
        assert_eq!(agent_view["state"], "green");
        assert!(reason.is_none());
        let (chose_none, reason) = row(&Sandbox::judge("none", Ok(true)), true);
        assert_eq!(chose_none["state"], "green");
        assert_eq!(chose_none["kind"], "none");
        assert!(reason.is_none());
    }

    /// G1025: a runner whose own CPUs hold part of the list is named with the CPUs of the list
    /// its checks do not get, and the row stays green; one that holds none of it degrades the
    /// row; one whose CPUs could not be read is shown unread.
    #[test]
    fn the_cpu_row_names_the_listed_cpus_outside_each_runner() {
        let listed = [2, 3, 4, 5, 14, 15, 16, 17];
        let shown = Cpus {
            key: "bay.checkCpus",
            list: "2-5,14-17",
            listed: &listed,
            recovery: "set a CPU list",
        };
        let all: Vec<u32> = (0..24).collect();
        let half = vec![2, 3, 4, 5];
        let row = shown.row(Some(&all), &[(11, Some(half.clone()))]);
        assert_eq!(row["state"], "green", "{row}");
        assert_eq!(row["count"], 8, "{row}");
        assert_eq!(row["outside"], serde_json::json!([]), "{row}");
        assert_eq!(
            row["runners"],
            serde_json::json!([{"pid": 11, "count": 4, "outside": [14, 15, 16, 17]}]),
            "{row}"
        );
        assert_eq!(
            row["note"],
            "runner 11 may run on CPUs 2,3,4,5: its checks run on 4 of the 8 listed, not on \
             14,15,16,17",
            "{row}"
        );
        assert!(row.get("recovery").is_none(), "{row}");

        let row = shown.row(
            Some(&all),
            &[(11, Some(half)), (12, Some(vec![30])), (13, None)],
        );
        assert_eq!(row["state"], "degraded", "{row}");
        assert_eq!(row["runners"][1]["count"], 0, "{row}");
        assert_eq!(row["runners"][2]["count"], serde_json::Value::Null, "{row}");
        assert!(
            row["note"].as_str().is_some_and(
                |note| note.contains("runner 12 may run on CPUs 30 and none of the list")
            ),
            "{row}"
        );
        assert_eq!(row["recovery"], "set a CPU list", "{row}");

        // G1353: a caller kept off the list is no fault while a runner is on it (mutate: judge
        // `degraded` by `count == 0` alone); with no runner read, it is.
        let off = [30];
        let row = shown.row(Some(&off), &[(11, Some(vec![2, 3]))]);
        assert_eq!(row["state"], "green", "{row}");
        assert_eq!(row["count"], 0, "{row}");
        let row = shown.row(Some(&off), &[(13, None)]);
        assert_eq!(row["state"], "degraded", "{row}");

        // With no live runner the row is G955's: no `runners`.
        let row = shown.row(Some(&all), &[]);
        assert_eq!(row["state"], "green", "{row}");
        assert!(
            row.get("runners").is_none() && row.get("note").is_none(),
            "{row}"
        );
    }
    /// G1141: no row while the box leaves `bay.repoPrograms` unset; with `none` a green row
    /// naming what bay does not start; for a value bay does not know, a degraded row naming the
    /// fault and the way out.
    #[test]
    fn the_repo_programs_row_names_the_boxs_choice() {
        assert_eq!(super::repo_programs_row(Ok(false)), None);
        let chosen = super::repo_programs_row(Ok(true)).unwrap();
        assert_eq!(chosen["state"], "green");
        let note = chosen["note"].as_str().unwrap();
        assert!(note.contains("bay.repoPrograms = none"), "{chosen}");
        assert!(note.contains("the hold plugin holds main"), "{chosen}");
        let bad = super::repo_programs_row(Err(
            "bay.repoPrograms = \"some\" is not a choice bay knows".to_owned(),
        ))
        .unwrap();
        assert_eq!(bad["state"], "degraded");
        assert!(
            bad["recovery"]
                .as_str()
                .unwrap()
                .contains("git config --global bay.repoPrograms none"),
            "{bad}"
        );
    }
}
