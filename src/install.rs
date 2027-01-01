//! `install`: the release's admin command.
//!
//! Writes `$HOME/.local/bin/bay`, the skill at `$HOME/.claude/skills/bay/` (or
//! `$CLAUDE_CONFIG_DIR/skills/bay/` when that is set) and in every other Claude config directory
//! on the machine (`skill::config_dirs`, G319), also where Codex reads it (G1432), and, when the
//! Claude adapter is configured, bay's hook entries in the project agent settings (for the
//! Codex adapter, in `.codex/hooks.json`, G308). User-global Claude settings, `user.name`,
//! `user.email` and other tools' hook entries stay unchanged. So does global Git config, except
//! that `--machine` renames an old bay key there (`carry_over`, named in `detail.renamed_keys`).
//!
//! With a key registry, it also writes the repository-local signing identity:
//! `gpg.format=ssh` and `gpg.ssh.allowedSignersFile` set to the class file of the key this box
//! uses. Keys and the registry themselves are enrolment, never install's job. In a repository it
//! writes `bay.machine` when it is unset: the folded host name (`live.rs`), and the bootstrap
//! of the config: `bay.main` and `bay.remote`, from `--trunk` and
//! `--remote`, else what they already hold, else the remote's default branch
//! (`refs/remotes/<remote>/HEAD`) and `origin`. It also sets the clone to keep a commit-graph
//! with changed-path Bloom filters on fetch, and writes the first one (G193, `commit_graph`).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::agent_settings;
use crate::doctor::UNRELATED_HOOKS_KEY;
use crate::git::{Git, GitError};
use crate::registry::{KeyClass, Registry};
use crate::repo::{Bootstrap, DEFAULT_REMOTE, Fetch, OpenError, REMOTE_KEY, Repo, TRUNK_KEY};
use crate::result::BayResult;
use crate::signing::Keys;
use crate::skill;

/// With `machine`, only what belongs to the box (the binary and the skill): no repository's agent
/// settings or Git config, whatever directory it runs in. `bay update` installs this way.
#[must_use]
pub fn install(dir: &Path, machine: bool) -> BayResult {
    install_with(dir, machine, &Trunk::default())
}

/// Writes `adapter`'s hook entries into its file under `root`, records the digest of the other
/// tools' entries, and says in `detail` what it wrote and what is left to land.
fn write_hooks(git: &Git, root: &Path, adapter: Adapter, detail: &mut Value) -> Result<(), String> {
    let path = match adapter {
        Adapter::Claude => agent_settings::claude_settings_path(root),
        // G308: the project hooks file Codex reads.
        Adapter::Codex => agent_settings::codex_hooks_path(root),
    };
    let mut settings = agent_settings::read(&path)?;
    let before = agent_settings::unrelated_digest(&settings);
    let blocked = blocks_on_failure(&settings);
    match adapter {
        Adapter::Claude => agent_settings::add_claude_entries(&mut settings),
        Adapter::Codex => agent_settings::add_codex_entries(&mut settings),
    }
    let after = agent_settings::unrelated_digest(&settings);
    agent_settings::write(&path, &settings)?;
    git.run(&["config", "--local", UNRELATED_HOOKS_KEY, &after])
        .map_err(|error: GitError| error.message())?;
    detail["hooks"] = json!(path.display().to_string());
    detail["unrelated_hooks_unchanged"] = json!(before == after);
    // G1354: an entry that refused a call when bay's hook failed lets it go on now (G158), which a
    // project may have wanted; it was changed without a word.
    if blocked && !blocks_on_failure(&settings) {
        detail["on_failure_changed"] = json!(
            "bay's PreToolUse entry said onFailure block and now says continue: a call goes on when \
             the hook itself fails. bay still refuses on purpose, and main's guard judges every change"
        );
    }
    // G1233: Codex skips a project's hook, and says nothing in `codex exec`, until its
    // user trusts the entry in `/hooks`; the result says so.
    if matches!(adapter, Adapter::Codex) {
        detail["trust_note"] = json!(agent_settings::CODEX_TRUST_NOTE);
    }
    // G320: entries that differ from the committed file reach no other clone until the
    // change that commits them lands; the result says so.
    let shown = path.display().to_string();
    let read = ["--no-optional-locks", "status", "--porcelain", "--", &shown];
    let unlanded = git.run(&read).is_ok_and(|out| !out.trim().is_empty());
    if unlanded {
        detail["hooks_to_land"] = json!(true);
        detail["next"] = json!(format!(
            "commit {} and merge it: every clone gets bay's hook entries from main",
            path.display()
        ));
    }
    Ok(())
}

/// Whether bay's `PreToolUse` entry refuses the call when the hook itself fails.
fn blocks_on_failure(settings: &serde_json::Map<String, Value>) -> bool {
    agent_settings::claude_pre_tool_on_failure(settings)
        .flatten()
        .as_deref()
        == Some("block")
}

/// Writes bay's hook entries for the agent `bay setup` chose, before main holds a config, and
/// returns the settings file's path in the project.
pub(crate) fn hooks_for(git: &Git, root: &Path, codex: bool) -> Result<&'static str, String> {
    let adapter = if codex {
        Adapter::Codex
    } else {
        Adapter::Claude
    };
    write_hooks(git, root, adapter, &mut json!({}))?;
    Ok(hooks_path(codex))
}

/// The project's file that holds the hook entries [`hooks_for`] writes.
pub(crate) const fn hooks_path(codex: bool) -> &'static str {
    if codex {
        ".codex/hooks.json"
    } else {
        ".claude/settings.json"
    }
}

/// The agent adapter whose hook entries install writes.
#[derive(Clone, Copy)]
enum Adapter {
    /// `.claude/settings.json`.
    Claude,
    /// `.codex/hooks.json` (G308).
    Codex,
}

/// The trunk and remote `bay install --main --remote` names for this repository.
#[derive(Default)]
pub struct Trunk {
    pub trunk: Option<String>,
    pub remote: Option<String>,
}

/// [`install`], writing the repository's bootstrap from `trunk`.
#[must_use]
pub fn install_with(dir: &Path, machine: bool, trunk: &Trunk) -> BayResult {
    match run(dir, machine, trunk) {
        Ok(result) => result,
        Err(message) => BayResult::failed(message),
    }
}

fn run(dir: &Path, machine: bool, trunk: &Trunk) -> Result<BayResult, String> {
    let home = PathBuf::from(
        crate::platform::home().ok_or("HOME is not set; install cannot name its path")?,
    );
    let bin_dir = home.join(".local").join("bin");
    if !on_path(&bin_dir) {
        return Err(format!(
            "{} is not on PATH. Put that directory on PATH and run install again",
            bin_dir.display()
        ));
    }
    // `bay.exe` on Windows (plan W2).
    let target = bin_dir.join(format!("bay{}", std::env::consts::EXE_SUFFIX));
    if let Some(refusal) = pinned_elsewhere(&target)? {
        return Ok(refusal);
    }
    place_binary(&bin_dir, &target)?;

    // The skill this binary carries, at the caller's path and (G319) in every
    // other Claude config directory on the machine, the paths doctor checks.
    let git = Git::new(dir);
    let skill_dir = skill::installed_path(&home, skill::config_dir().as_deref());
    let written = skill::install_all(&skill::config_dirs(&home, &git))?;
    let written: Vec<String> = written
        .iter()
        .map(|path| path.display().to_string())
        .collect();

    let mut detail = json!({"binary": target.display().to_string(),
        "skill": skill_dir.display().to_string(), "skills": written});
    let moved = carry_over(&git, if machine { "--global" } else { "--local" })?;
    if !moved.is_empty() {
        detail["renamed_keys"] = json!(moved);
    }
    codex_guide(&home, false, &mut detail);
    if machine {
        // G320: what this install writes, and what it never does, said on its result.
        detail["scope"] = json!("machine");
        detail["never"] = json!([
            "hook entries",
            "a repository's agent settings",
            "a repository's Git config"
        ]);
        return Ok(BayResult::ok(detail));
    }

    if let Ok(info) = git.repo_info()
        && !info.bare
    {
        let root = Path::new(&info.toplevel);
        detail["bootstrap"] = write_bootstrap(&git, trunk)?;
        // The adapter is the config's at the trunk tip, never the work tree's file.
        let adapter = match Repo::open_with(dir, Fetch::Never) {
            Ok(repo) if repo.config.claude_adapter() => Some(Adapter::Claude),
            Ok(repo) if repo.config.codex_adapter() => Some(Adapter::Codex),
            Ok(_) => None,
            Err(OpenError::ConfigMissing(_, missing)) => {
                detail["config"] = missing;
                None
            }
            Err(error) => return Err(error.message()),
        };
        if let Some(adapter) = adapter {
            if matches!(adapter, Adapter::Codex) {
                codex_guide(&home, true, &mut detail);
            }
            write_hooks(&git, root, adapter, &mut detail)?;
        }
        // A clone gets the files its main keeps outside Git.
        if let Ok(repo) = Repo::open_with(dir, Fetch::Never) {
            match crate::assets::fill_tree(&repo, root, "HEAD", &|_| true) {
                Ok(filled) => {
                    if !filled.written.is_empty() {
                        detail["assets"] = json!(filled.written);
                    }
                    if !filled.purged.is_empty() {
                        detail["assets_purged"] = json!(filled.purged);
                    }
                }
                Err(why) => detail["assets"] = json!({"missing": why}),
            }
        }
        // The name this machine's live summary ref carries.
        detail["machine"] = json!(crate::live::ensure_machine(&git)?);
        // G193: this clone (an executor's, or the store its views share) keeps a commit-graph
        // with changed-path filters on every fetch.
        detail["commit_graph"] = crate::commit_graph::configure_clone(&git)?;
        // G1388: this clone's refs and objects outlive a power loss.
        if crate::mend::sync_writes(git.dir())? {
            detail["fsync"] = json!("committed");
        }
        if let Some(allowed) = signing_identity(&git)? {
            detail["allowed_signers"] = json!(allowed);
        }
    }
    Ok(BayResult::ok(detail))
}

/// G1432: writes the guide where Codex reads it ([`skill::codex_dir`]) and adds it to
/// `detail.skills`. A folder that cannot be written is said in `detail.codex_guide` and stops
/// nothing: it may be no folder this user's agent reads.
pub(crate) fn codex_guide(home: &Path, project: bool, detail: &mut serde_json::Value) {
    let Some(dir) = skill::codex_dir(home, project) else {
        return;
    };
    match skill::install_all(&[dir]) {
        Ok(written) => {
            let mut skills = detail["skills"].as_array().cloned().unwrap_or_default();
            skills.extend(written.iter().map(|path| json!(path.display().to_string())));
            skills.dedup();
            detail["skills"] = json!(skills);
        }
        Err(why) => detail["codex_guide"] = json!({"missing": why}),
    }
}

/// Moves each renamed Git config key (`crate::signing::RENAMED_KEYS`) set in `scope`
/// (`--global` or `--local`) to its new name there, unless the new name is already set, and
/// unsets the old one. Returns each move as `{from, to}`.
pub(crate) fn carry_over(git: &Git, scope: &str) -> Result<Vec<serde_json::Value>, String> {
    if scope == "--local" && git.repo_info().is_err() {
        return Ok(Vec::new());
    }
    let get = |key: &str| {
        git.run(&["config", scope, "--get", key])
            .ok()
            .filter(|value| !value.is_empty())
    };
    let mut moved = Vec::new();
    for (old, new) in crate::signing::RENAMED_KEYS {
        let Some(value) = get(old) else {
            continue;
        };
        if get(new).is_none() {
            git.run(&["config", scope, new, &value])
                .map_err(|error| error.message())?;
        }
        git.run(&["config", scope, "--unset-all", old])
            .map_err(|error| error.message())?;
        moved.push(json!({"from": old, "to": new}));
    }
    Ok(moved)
}

/// The main that `remote` itself names: its default branch, else its only branch. Git records a
/// remote's default branch only in a clone of a repository that had commits, so a project made
/// here with `git init`, or cloned while it was empty, has no record of it to read.
fn remote_main(git: &Git, remote: &str) -> Option<String> {
    let listed = git
        .run(&["ls-remote", "--symref", remote, "HEAD", "refs/heads/*"])
        .ok()?;
    let branch = |name: &str| name.strip_prefix("refs/heads/").map(str::to_owned);
    let mut branches = Vec::new();
    for (value, name) in listed.lines().filter_map(|line| line.split_once('\t')) {
        if name == "HEAD"
            && let Some(target) = value.strip_prefix("ref: ")
        {
            return branch(target);
        }
        branches.extend(branch(name));
    }
    match branches.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    }
}

/// Writes `bay.main` and `bay.remote` (repository-local): the names given, else what they
/// hold, else the remote's default branch ([`remote_main`] asks it) and `origin`. With no trunk to
/// write, writes nothing and says so: bay's commands are `CONFIG_MISSING` until one is set.
fn write_bootstrap(git: &Git, trunk: &Trunk) -> Result<serde_json::Value, String> {
    let get = |key: &str| {
        git.run(&["config", "--local", "--get", key])
            .ok()
            .filter(|value| !value.is_empty())
    };
    let remote = trunk
        .remote
        .clone()
        .or_else(|| get(REMOTE_KEY))
        .unwrap_or_else(|| DEFAULT_REMOTE.to_owned());
    let name = trunk.trunk.clone().or_else(|| get(TRUNK_KEY)).or_else(|| {
        let head = git
            .run(&["symbolic-ref", "-q", &format!("refs/remotes/{remote}/HEAD")])
            .ok()?;
        head.strip_prefix(&format!("refs/remotes/{remote}/"))
            .map(str::to_owned)
    });
    let Some(name) = name.or_else(|| remote_main(git, &remote)) else {
        return Ok(json!({
            "trunk": null,
            "remote": remote,
            "note": "no main named: run bay install --main <name>",
        }));
    };
    for (key, value) in [(REMOTE_KEY, remote.as_str()), (TRUNK_KEY, name.as_str())] {
        git.run(&["config", "--local", key, value])
            .map_err(|error| error.message())?;
    }
    let read = Bootstrap::of(git.dir()).and_then(Result::ok);
    Ok(json!({
        "trunk": read.as_ref().map(|bootstrap| bootstrap.trunk.clone()),
        "remote": read.map(|bootstrap| bootstrap.remote),
    }))
}

/// Sets this repository's local signing identity when it has a key registry: the class file
/// of the first key this box holds (agent, then executor, then producer).
fn signing_identity(git: &Git) -> Result<Option<String>, String> {
    let Some(registry) = Registry::current(git)? else {
        return Ok(None);
    };
    let keys = Keys::load(git);
    let class = if keys.agent.is_some() {
        KeyClass::Agent
    } else if keys.executor.is_some() {
        KeyClass::Runner
    } else if keys.producer.is_some() {
        KeyClass::Producer
    } else {
        return Ok(None);
    };
    let allowed = registry.class_file(git, class)?.display().to_string();
    for (key, value) in [
        ("gpg.format", "ssh"),
        ("gpg.ssh.allowedSignersFile", allowed.as_str()),
    ] {
        git.run(&["config", "--local", key, value])
            .map_err(|error| error.message())?;
    }
    Ok(Some(allowed))
}

fn on_path(dir: &Path) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|entry| entry == dir))
}

/// A box pin names one version (decided 2026-10-25, a fleet rollout's finding: a test loop's
/// install replaced a shared runner's binary 38 times in 30 minutes). An install by a bay of
/// another version never replaces the box's binary: it is refused `UPDATE_PINNED` before it
/// writes anything, naming the pin, and only the pin moves the box. The binary already being
/// this one is no replacement. A process's own `BAY_UPDATE_VERSION` is its pin.
fn pinned_elsewhere(target: &Path) -> Result<Option<BayResult>, String> {
    let settings = crate::update::BoxSettings::load()?;
    let Some(pin) = settings.version.clone() else {
        return Ok(None);
    };
    let running = std::env::current_exe()
        .ok()
        .and_then(|path| path.canonicalize().ok());
    if crate::update::pin_allows(&pin, crate::version::BAY)
        || running.is_some() && running == target.canonicalize().ok()
    {
        return Ok(None);
    }
    let why = format!(
        "this box is pinned to bay {pin} ({}); this is bay {}, so install leaves {} as it is: the box runs its pin or a newer release",
        settings.pin_name(),
        crate::version::BAY,
        target.display()
    );
    Ok(Some(
        BayResult::blocked(crate::result::Reason::UpdatePinned).with_detail(json!({
            "binary": target.display().to_string(),
            "pinned": pin,
            "running": crate::version::BAY,
            "why": why,
        })),
    ))
}

/// G664 (2026-11-06: a scratch test ran a development build's install, and every session on the
/// machine then ran that build): a development build never replaces another bay. Only a release
/// moves a machine's binary. The binary already being this one is no replacement.
fn development_over_installed(target: &Path) -> Option<String> {
    if !crate::version::TEST_HOOKS {
        return None;
    }
    let installed = std::fs::read(target).ok()?;
    let running = std::fs::read(std::env::current_exe().ok()?).ok()?;
    (installed != running).then(|| {
        format!(
            "this is a development build of bay, so install leaves {0} as it is: run `{0} install`, \
             or remove that file first",
            target.display()
        )
    })
}

fn place_binary(bin_dir: &Path, target: &Path) -> Result<(), String> {
    if let Some(why) = development_over_installed(target) {
        return Err(why);
    }
    let source =
        std::env::current_exe().map_err(|error| format!("cannot find the running bay: {error}"))?;
    std::fs::create_dir_all(bin_dir)
        .map_err(|error| format!("cannot create {}: {error}", bin_dir.display()))?;
    if source.canonicalize().ok() == target.canonicalize().ok() {
        return Ok(());
    }
    let tmp = bin_dir.join(".bay.install-tmp");
    std::fs::copy(&source, &tmp)
        .map_err(|error| format!("cannot write {}: {error}", tmp.display()))?;
    // Another bay may be running from `target`: on Windows it moves aside (plan W3).
    crate::durable::replace_program(&tmp, target)
        .map_err(|error| format!("cannot place {}: {error}", target.display()))
}
