//! bay's entries in the project agent settings.
//!
//! For Claude Code the project settings file is `.claude/settings.json`; for Codex it is
//! `.codex/hooks.json` (G308), the project file the Codex probe configured, in the same shape:
//! `{"hooks": {<event>: [{"hooks": [{"type": "command", "command", "timeout"}]}]}}`. bay owns
//! only the matcher groups whose every hook command is `bay hook <event>`, behind bay's
//! presence test ([`hook_command`]) or bare as an earlier bay wrote it (and as bay writes it
//! for Codex); every other entry is another tool's and is never removed, reordered or
//! de-duplicated.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Claude Code events bay hooks, with the `bay hook` event name each one calls. Only
/// probed events: an installed hook can itself be behaviour (a `WorktreeCreate`
/// hook replaces the product's own worktree creation), so `CwdChanged`, `WorktreeCreate`,
/// `WorktreeRemove` and `StopFailure` wait for their probe.
pub const CLAUDE_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session.start"),
    ("UserPromptSubmit", "turn.start"),
    ("PreToolUse", "tool.before"),
    // The question tools, recorded (claude-code-2.1.310).
    ("PreToolUse", "tool.ask"),
    ("PostToolBatch", "step.end"),
    ("FileChanged", "file.change"),
    ("Notification", "session.wait"),
    ("Stop", "turn.end"),
    ("SubagentStart", "subagent.start"),
    ("SubagentStop", "subagent.end"),
    // I1 (0.6.0): at each stop an idle seat waits for talk in the background (`asyncRewake`),
    // and a talk that arrives wakes it. Inert while talk is off on main.
    ("Stop", "talk-wait"),
    // A teammate session's idle (probed, round 2): recorded as idle.
    ("TeammateIdle", "session.wait"),
    ("SessionEnd", "session.end"),
    ("PreCompact", "compact.before"),
];

/// Codex events bay hooks (G308), with the `bay hook` event name each one calls: the events
/// `tests/fixtures/codex-0.153.2` recorded, and only those. Codex has no
/// `PostToolBatch`, so its `PostToolUse` ends a step; it ignores an unknown event name without
/// a word, so no Claude-only event is written for it.
pub const CODEX_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session.start"),
    ("UserPromptSubmit", "turn.start"),
    ("PreToolUse", "tool.before"),
    ("PostToolUse", "step.end"),
    ("Stop", "turn.end"),
    ("SubagentStart", "subagent.start"),
    ("SubagentStop", "subagent.end"),
    ("SessionEnd", "session.end"),
];

const BAY_COMMAND_PREFIX: &str = "bay hook ";

/// What bay's hook command runs before `bay hook <event>` (G169): on a box where `bay` does not
/// resolve on `PATH` the entry exits 0, so a settings file tracked in the repository never
/// turns an entry that cannot start into a deny of every tool on a box that runs no bay session.
/// Where bay resolves, `exec` hands the entry to it, so its exit code and its deadline stay
/// bay's (G158: it answers allow when it fails or hangs). POSIX sh: the product runs the command
/// through its shell.
pub const PRESENCE_GUARD: &str = "command -v bay >/dev/null 2>&1 || exit 0; exec ";

/// What the `SessionStart` entry says, on stdout, on a box without bay (G1231): the product
/// adds it to the session's context, so the agent knows that no bay hook guards the session.
macro_rules! without_bay_says {
    () => {
        "bay is not on PATH. No bay hook runs in this session, so nothing refuses a push of \
         the main branch, a force push or git reset --hard."
    };
}

/// The presence test of the `session.start` entry (G1231): as [`PRESENCE_GUARD`], and on a box
/// without bay it prints the line above before it exits 0. A tracked settings file still never
/// denies (G169); the session is told that bay's guards are off.
pub const SESSION_PRESENCE_GUARD: &str = concat!(
    "command -v bay >/dev/null 2>&1 || { echo '",
    without_bay_says!(),
    "'; exit 0; }; exec "
);

/// The `bay hook` event whose entry says that bay's guards are off on a box without bay
/// (G1231): `SessionStart`, whose stdout the product adds to the session's context.
const SESSION_START: &str = "session.start";

/// What a bay entry does on a box without bay (G169): [`PRESENCE_GUARD`] exits 0, so the
/// product goes on.
pub const WITHOUT_BAY: &str = "allow";

/// The command bay installs for its `bay hook <event>` entry (G169): behind
/// [`SESSION_PRESENCE_GUARD`] for `session.start` (G1231), else behind [`PRESENCE_GUARD`].
#[must_use]
pub fn hook_command(bay_event: &str) -> String {
    let guard = if bay_event == SESSION_START {
        SESSION_PRESENCE_GUARD
    } else {
        PRESENCE_GUARD
    };
    format!("{guard}{BAY_COMMAND_PREFIX}{bay_event}")
}

/// The `bay hook` event a hook command runs when it is bay's: the command bay installs (for
/// Codex's `SessionStart`, with [`CODEX_SESSION_FALLBACK`] after it), or the bare
/// `bay hook <event>` an earlier bay wrote, which a re-install replaces.
fn bay_event_of(command: &str) -> Option<&str> {
    let command = command
        .strip_prefix(SESSION_PRESENCE_GUARD)
        .or_else(|| command.strip_prefix(PRESENCE_GUARD))
        .unwrap_or(command);
    command
        .strip_suffix(CODEX_SESSION_FALLBACK)
        .unwrap_or(command)
        .strip_prefix(BAY_COMMAND_PREFIX)
        .filter(|event| !event.is_empty() && !event.contains(char::is_whitespace))
}

fn hook_runs(hook: &Value, bay_event: &str) -> bool {
    hook["command"]
        .as_str()
        .and_then(bay_event_of)
        .is_some_and(|event| event == bay_event)
}

/// G716 (a fleet's doctor, 2026-11-14: every box read "not guarded" because the project ran
/// `talk-wait` only for some sessions). The `bay hook` event of a project's own narrowing of bay's
/// entry: bay's presence test, the project's conditions, then `exec bay hook <event>`. A project
/// may narrow only an entry that never stops the agent ([`narrows`]).
fn narrowed_event_of(command: &str) -> Option<&str> {
    let presence = PRESENCE_GUARD.strip_suffix("exec ")?;
    let rest = command.strip_prefix(presence)?;
    let (conditions, event) = rest.rsplit_once(&format!("; exec {BAY_COMMAND_PREFIX}"))?;
    (!conditions.trim().is_empty() && !event.is_empty() && !event.contains(char::is_whitespace))
        .then_some(event)
}

/// G716: whether `hook`, under the Claude event `event`, is a project's narrowing of bay's entry
/// for `bay_event`, an entry that never stops the agent. A narrowed guard (`tool.before`, the stop
/// refusal) is not bay's: its conditions could skip the guard.
fn narrows(event: &str, hook: &Value, bay_event: &str) -> bool {
    !entry_shape(event, bay_event).blocks
        && hook["command"]
            .as_str()
            .and_then(narrowed_event_of)
            .is_some_and(|narrowed| narrowed == bay_event)
}

/// The `timeout` (seconds) on bay's `PreToolUse` entry (G158): bay's hook takes about half a
/// second, so a hook still running at 30 s is hung, and the product lets the call go on
/// (`onFailure: "continue"`): main's guard judges every change.
pub const PRE_TOOL_TIMEOUT_S: u64 = 30;

/// The `timeout` (seconds) on bay's question entry (`tool.ask`): the longest wait for an answer
/// (`[agent] question_wait_s`, at most [`crate::policy::MAX_QUESTION_WAIT_S`]) and 30 s more.
pub const QUESTION_TIMEOUT_S: u64 = crate::policy::MAX_QUESTION_WAIT_S + 30;

/// Claude Code's project settings file, relative to the work tree's top level.
pub const CLAUDE_SETTINGS_FILE: &str = ".claude/settings.json";

#[must_use]
pub fn claude_settings_path(root: &Path) -> PathBuf {
    root.join(".claude").join("settings.json")
}

/// The settings files Claude Code reads beside the project's that can switch bay's hooks off
/// (G154): the repository's `.claude/settings.local.json`, and the user settings file in the
/// product's config directory (`CLAUDE_CONFIG_DIR`, else `$HOME/.claude`, the rule the skill
/// follows).
#[must_use]
pub fn claude_override_paths(root: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let user = crate::skill::config_dir()
        .map(PathBuf::from)
        .or_else(|| home.map(|home| home.join(".claude")))
        .map(|dir| dir.join("settings.json"));
    std::iter::once(root.join(".claude").join("settings.local.json"))
        .chain(user)
        .collect()
}

/// The configured agent product's hook-settings file, relative to the top level: the one file a
/// sparse view holds beside its declared paths, so a session started in the view runs bay's
/// hooks (H7, G72). None without an agent adapter.
#[must_use]
pub fn hook_settings_file(config: &crate::config::Config) -> Option<&'static str> {
    if config.claude_adapter() {
        Some(CLAUDE_SETTINGS_FILE)
    } else {
        config.codex_adapter().then_some(CODEX_HOOKS_FILE)
    }
}

/// Codex's project hooks file, relative to the work tree's top level (G308).
pub const CODEX_HOOKS_FILE: &str = ".codex/hooks.json";

#[must_use]
pub fn codex_hooks_path(root: &Path) -> PathBuf {
    root.join(".codex").join("hooks.json")
}

/// Reads the settings file. A missing file is an empty object.
///
/// # Errors
///
/// The file exists but is not a JSON object.
pub fn read(path: &Path) -> Result<Map<String, Value>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    match serde_json::from_str(&text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(format!("{}: not a JSON object", path.display())),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn is_bay_group(group: &Value) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|hooks| {
            !hooks.is_empty()
                && hooks.iter().all(|hook| {
                    hook.get("command")
                        .and_then(Value::as_str)
                        .and_then(bay_event_of)
                        .is_some()
                })
        })
}

/// The tools bay's `PreToolUse` entry runs for.
pub const PRE_TOOL_MATCHER: &str = "Edit|Write|NotebookEdit|Bash";

/// The tools that ask a person (`tests/fixtures/claude-code-2.1.310`): bay's
/// `tool.ask` entry runs for these and only these.
pub const QUESTION_TOOLS: [&str; 2] = ["AskUserQuestion", "ExitPlanMode"];

/// [`QUESTION_TOOLS`] as the `tool.ask` group's `matcher`.
pub const QUESTION_MATCHER: &str = "AskUserQuestion|ExitPlanMode";

/// What Claude Code does when a hook without `onFailure` fails: a non-blocking error, so the
/// session goes on.
pub const DEFAULT_ON_FAILURE: &str = "allow";

/// How bay's entry for one Claude event behaves: what [`add_claude_entries`] writes on it and
/// what `bay help --json` declares of it (G306), from this one table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryShape {
    /// The entry can stop the agent: a deny at `tool.before`, the one stop refusal at `stop` (R7).
    pub blocks: bool,
    /// The entry's `onFailure`; `None` writes none, so the product's [`DEFAULT_ON_FAILURE`]
    /// holds.
    pub on_failure: Option<&'static str>,
    /// The entry's `timeout` in seconds; `None` keeps the product's default.
    pub timeout_s: Option<u64>,
    /// The group's `matcher`; `None` runs the entry for every call of the event.
    pub matcher: Option<&'static str>,
    /// `asyncRewake`: the entry runs in the background, and its exit 2 wakes the agent with its
    /// stderr, idle or not.
    pub rewakes: bool,
}

/// An entry that only records: it never stops the agent and sets nothing of its own.
const RECORDS: EntryShape = EntryShape {
    blocks: false,
    on_failure: None,
    timeout_s: None,
    matcher: None,
    rewakes: false,
};

/// The `timeout` of the `talk-wait` entry: a day above the longest wait of `bay hook talk-wait`
/// ([`crate::agent_hook::MAX_WAIT_S`]), so bay ends the wait itself. The product kills the entry
/// at its timeout and wakes no one, so a shorter one is the session's real limit (G1315).
const TALK_WAIT_TIMEOUT_S: u64 = crate::agent_hook::MAX_WAIT_S + 86_400;

/// The shape of bay's entry for the Claude event `event`.
#[must_use]
pub fn entry_shape(event: &str, bay_event: &str) -> EntryShape {
    if bay_event == "talk-wait" {
        return EntryShape {
            timeout_s: Some(TALK_WAIT_TIMEOUT_S),
            rewakes: true,
            ..RECORDS
        };
    }
    if bay_event == "tool.ask" {
        // It records the question and never stops the agent; with no answer the
        // product's own dialog opens.
        // The owner's 0.4.2 check: a timeout of its own above the longest wait the policy
        // allows, so a hung bay never holds the agent for the product's default (600 s) and an
        // allowed wait is never cut; a timeout here only lets the product's dialog open.
        return EntryShape {
            matcher: Some(QUESTION_MATCHER),
            timeout_s: Some(QUESTION_TIMEOUT_S),
            ..RECORDS
        };
    }
    match event {
        // Exec form, probed on the installed version. G158 (decision
        // 2026-11-20, Code Mode): `onFailure: "continue"`, so a hook that fails or does not
        // finish lets the call go on (in Code Mode a refusal stops the program partway); bay
        // denies only on purpose, by exit 2, and main's guard (land and the host hook) judges
        // every change. The timeout keeps a hung bay from holding the agent for the product's
        // default (600 s on 2.1.303, probe P2b); bay answers within its own deadline first.
        "PreToolUse" => EntryShape {
            blocks: true,
            on_failure: Some("continue"),
            timeout_s: Some(PRE_TOOL_TIMEOUT_S),
            matcher: Some(PRE_TOOL_MATCHER),
            rewakes: false,
        },
        // A stop over uncheckpointed edits is refused once (exit 2).
        "Stop" => EntryShape {
            blocks: true,
            ..RECORDS
        },
        _ => RECORDS,
    }
}

fn bay_group(event: &str, bay_event: &str) -> Value {
    let shape = entry_shape(event, bay_event);
    let mut hook = json!({"type": "command", "command": hook_command(bay_event)});
    if let Some(on_failure) = shape.on_failure {
        hook["onFailure"] = json!(on_failure);
    }
    if let Some(timeout_s) = shape.timeout_s {
        hook["timeout"] = json!(timeout_s);
    }
    if shape.rewakes {
        hook["asyncRewake"] = json!(true);
    }
    let mut group = Map::new();
    if let Some(matcher) = shape.matcher {
        group.insert("matcher".to_owned(), json!(matcher));
    }
    group.insert("hooks".to_owned(), json!([hook]));
    Value::Object(group)
}

/// bay's group for a Codex event (G308): `bay hook <event>`, with no presence test. Codex runs
/// the command through the user's shell, `$SHELL -lc` on Unix and `%COMSPEC% /C` on Windows
/// (G1233: `codex-rs/hooks/src/engine/command_runner.rs` `build_command`, rust-v0.164.0), and a
/// POSIX test does not run in `cmd.exe`. Codex lets a tool run when its hook cannot start or
/// fails, so on a box without bay the entry never denies (G169's reason). The `SessionStart`
/// entry adds [`CODEX_SESSION_FALLBACK`]. The `PreToolUse` entry's `timeout` (seconds, the
/// field the probe set) bounds a hung bay; Codex runs the tool when it fires. No `matcher`: the
/// recorded configuration shows none.
fn codex_group(event: &str, bay_event: &str) -> Value {
    let fallback = if bay_event == SESSION_START {
        CODEX_SESSION_FALLBACK
    } else {
        ""
    };
    let mut hook = json!({
        "type": "command",
        "command": format!("{BAY_COMMAND_PREFIX}{bay_event}{fallback}"),
    });
    if let Some(timeout_s) = codex_entry_shape(event, bay_event).timeout_s {
        hook["timeout"] = json!(timeout_s);
    }
    json!({"hooks": [hook]})
}

/// What Codex does with bay's entry when the hook fails, crashes or times out: it runs the tool
/// (probed on Codex 0.153.2; in 0.164.0's `events/pre_tool_use.rs` an exit other than 0 or 2 is
/// a failed run), and no setting changes it.
pub const CODEX_ON_FAILURE: &str = "allow";

/// What a Codex entry does on a machine without bay: `bay hook` does not start, so the hook
/// fails and Codex runs the tool; the `SessionStart` entry prints the line of
/// [`CODEX_SESSION_FALLBACK`].
pub const CODEX_WITHOUT_BAY: &str = "the hook fails, and the tool runs";

/// What bay's Codex `SessionStart` entry runs after `bay hook session.start` (G1233): where bay
/// does not start, or fails, it prints the line below and exits 0. Codex adds a `SessionStart`
/// hook's plain stdout to the session's context (probed on Codex 0.164.0), so the agent knows
/// that no bay hook guards the session. `||` and `echo` mean the same in a POSIX shell and in
/// `cmd.exe`, so the line holds no character either shell reads, and no `bay hook ` (the text
/// by which a reader finds the event an entry runs).
pub const CODEX_SESSION_FALLBACK: &str = " || echo bay did not start: it is not on PATH, or it \
    failed. In this session, nothing refuses a push of the main branch, a force push or git \
    reset --hard.";

/// What doctor and install say of Codex's hook trust (G1233): Codex 0.153.0 and later run a
/// project's hook only in a trusted project, once its user trusts the hook's exact definition in
/// `/hooks`. Codex skips a new or changed hook until then, and `codex exec` says nothing of it
/// (probed on 0.164.0).
pub const CODEX_TRUST_NOTE: &str = "Codex runs these entries only in a trusted project, once you trust them in /hooks; until then it skips a new or changed entry";

/// G306: the shape of bay's Codex entry for `event`, the one table [`codex_group`] writes and
/// `bay help --json` declares. A pre-tool exit 2 denies, but every entry fails open, and no
/// entry has a matcher: Codex runs it for every tool.
#[must_use]
pub fn codex_entry_shape(event: &str, _bay_event: &str) -> EntryShape {
    EntryShape {
        blocks: event == "PreToolUse",
        on_failure: Some(CODEX_ON_FAILURE),
        timeout_s: (event == "PreToolUse").then_some(PRE_TOOL_TIMEOUT_S),
        matcher: None,
        rewakes: false,
    }
}

/// bay's hooks under `event` that run `bay hook <bay_event>`, in groups bay owns.
fn bay_hooks<'a>(
    settings: &'a Map<String, Value>,
    event: &'a str,
    bay_event: &'a str,
) -> impl Iterator<Item = &'a Value> + 'a {
    settings
        .get("hooks")
        .and_then(|hooks| hooks.get(event))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(move |group| {
            let ours = is_bay_group(group);
            group["hooks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(move |hook| {
                    (ours && hook_runs(hook, bay_event)) || narrows(event, hook, bay_event)
                })
        })
}

/// The Claude events that have no bay entry.
#[must_use]
pub fn missing_claude_events(settings: &Map<String, Value>) -> Vec<&'static str> {
    missing_events(settings, CLAUDE_EVENTS)
}

/// The Codex events that have no bay entry (G308).
#[must_use]
pub fn missing_codex_events(settings: &Map<String, Value>) -> Vec<&'static str> {
    missing_events(settings, CODEX_EVENTS)
}

/// The bay events (`tool.ask`, …) of [`CLAUDE_EVENTS`] that have no bay entry, and whether
/// any of bay's entries is there at all: some there and some missing means an older bay wrote
/// the settings (a fleet rollout's finding, 2026-10-25).
#[must_use]
pub fn claude_events_behind(settings: &Map<String, Value>) -> (Vec<&'static str>, bool) {
    let missing: Vec<&'static str> = CLAUDE_EVENTS
        .iter()
        .filter(|(event, bay_event)| bay_hooks(settings, event, bay_event).next().is_none())
        .map(|(_, bay_event)| *bay_event)
        .collect();
    let some_there = missing.len() < CLAUDE_EVENTS.len();
    (missing, some_there)
}

fn missing_events(
    settings: &Map<String, Value>,
    events: &'static [(&'static str, &'static str)],
) -> Vec<&'static str> {
    events
        .iter()
        .filter(|(event, bay_event)| bay_hooks(settings, event, bay_event).next().is_none())
        .map(|(event, _)| *event)
        .fold(Vec::new(), once)
}

/// The Claude events whose bay entry calls `bay hook` under another name than the one bay hooks
/// it with (G324): a name an older bay wrote, such as `pre-tool`, which 0.3.0 no longer knows
/// (hook contract H1, no aliases). A re-install rewrites it.
#[must_use]
pub fn renamed_claude_events(settings: &Map<String, Value>) -> Vec<&'static str> {
    let Some(hooks) = settings.get("hooks").and_then(Value::as_object) else {
        return Vec::new();
    };
    CLAUDE_EVENTS
        .iter()
        .filter(|(event, bay_event)| {
            hooks
                .get(*event)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|group| group.get("hooks").and_then(Value::as_array))
                .flatten()
                .filter_map(|hook| hook.get("command").and_then(Value::as_str))
                .filter_map(bay_event_of)
                // One product event may carry several of bay's (`tool.before`, `tool.ask`).
                .any(|named| {
                    named != *bay_event
                        && !CLAUDE_EVENTS
                            .iter()
                            .any(|(hooked, ours)| hooked == event && *ours == named)
                })
        })
        .map(|(event, _)| *event)
        .collect::<Vec<_>>()
        .into_iter()
        .fold(Vec::new(), once)
}

/// `events` with each event once, in order: one product event may carry several of bay's
/// entries, and a report names the product's event.
fn once(mut events: Vec<&'static str>, event: &'static str) -> Vec<&'static str> {
    if !events.contains(&event) {
        events.push(event);
    }
    events
}

/// The Claude events whose bay entry is not the one this bay writes: the bare `bay hook <event>`
/// an earlier bay wrote, without the presence test (G169), which on a box without bay denies
/// every tool, or a `session.start` entry that does not say bay's guards are off (G1231). A
/// re-install replaces it.
#[must_use]
pub fn outdated_claude_events(settings: &Map<String, Value>) -> Vec<&'static str> {
    CLAUDE_EVENTS
        .iter()
        .filter(|(event, bay_event)| {
            let current = hook_command(bay_event);
            let mut entries = bay_hooks(settings, event, bay_event).peekable();
            entries.peek().is_some()
                && !entries.any(|hook| {
                    hook["command"] == current.as_str() || narrows(event, hook, bay_event)
                })
        })
        .map(|(event, _)| *event)
        .fold(Vec::new(), once)
}

/// The Claude events bay hooks that `settings` gives hook entries of its own, none of them
/// bay's command (G154): in a settings file read beside the project's, such entries stand where
/// bay's should.
#[must_use]
pub fn claude_events_without_bay(settings: &Map<String, Value>) -> Vec<&'static str> {
    let Some(hooks) = settings.get("hooks").and_then(Value::as_object) else {
        return Vec::new();
    };
    CLAUDE_EVENTS
        .iter()
        .filter(|(event, bay_event)| {
            hooks.get(*event).is_some_and(|groups| {
                !groups.as_array().is_some_and(|groups| {
                    groups
                        .iter()
                        .filter_map(|group| group["hooks"].as_array())
                        .flatten()
                        .any(|hook| hook_runs(hook, bay_event) || narrows(event, hook, bay_event))
                })
            })
        })
        .map(|(event, _)| *event)
        .fold(Vec::new(), once)
}

/// The `onFailure` of bay's `PreToolUse` entry: `None` when bay has no such entry, `Some(None)`
/// when the entry sets none. Claude Code reads `"block"` as: a hook that cannot start, exits
/// with a code other than 0 or 2, times out or prints invalid JSON stops the tool (H4).
#[must_use]
pub fn claude_pre_tool_on_failure(settings: &Map<String, Value>) -> Option<Option<String>> {
    claude_pre_tool_hook(settings).map(|hook| {
        hook.get("onFailure")
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
}

/// The `timeout` (seconds) of bay's `PreToolUse` entry, in either product's file: `None` when
/// bay has no such entry, `Some(None)` when the entry sets none (G158).
#[must_use]
pub fn pre_tool_timeout(settings: &Map<String, Value>) -> Option<Option<u64>> {
    claude_pre_tool_hook(settings).map(|hook| hook.get("timeout").and_then(Value::as_u64))
}

/// bay's `bay hook tool.before` hook, in a `PreToolUse` group bay owns.
fn claude_pre_tool_hook(settings: &Map<String, Value>) -> Option<&Value> {
    bay_hooks(settings, "PreToolUse", "tool.before").next()
}

/// A digest over every hook entry that is not bay's, in file order.
#[must_use]
pub fn unrelated_digest(settings: &Map<String, Value>) -> String {
    let mut unrelated = Map::new();
    if let Some(hooks) = settings.get("hooks").and_then(Value::as_object) {
        for (event, groups) in hooks {
            let kept: Vec<&Value> = groups
                .as_array()
                .map(|groups| groups.iter().filter(|group| !is_bay_group(group)).collect())
                .unwrap_or_default();
            if !kept.is_empty() {
                unrelated.insert(event.clone(), json!(kept));
            }
        }
    }
    let bytes = serde_json::to_vec(&unrelated).unwrap_or_default();
    hex(&Sha256::digest(&bytes))
}

/// Replaces bay's groups for every Claude event and leaves every other entry where it was. A
/// bay group under an event bay no longer hooks is taken out, and the event with it when
/// nothing else is left there.
pub fn add_claude_entries(settings: &mut Map<String, Value>) {
    add_entries(settings, CLAUDE_EVENTS, bay_group);
}

/// [`add_claude_entries`] for Codex's hooks file (G308).
pub fn add_codex_entries(settings: &mut Map<String, Value>) {
    add_entries(settings, CODEX_EVENTS, codex_group);
}

fn add_entries(
    settings: &mut Map<String, Value>,
    events: &[(&str, &str)],
    group_for: fn(&str, &str) -> Value,
) {
    let hooks = settings
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()));
    if !hooks.is_object() {
        *hooks = Value::Object(Map::new());
    }
    let Some(hooks) = hooks.as_object_mut() else {
        return;
    };
    hooks.retain(|event, groups| {
        if events.iter().any(|(hooked, _)| hooked == event) {
            return true;
        }
        let Some(list) = groups.as_array_mut() else {
            return true;
        };
        let before = list.len();
        list.retain(|group| !is_bay_group(group));
        !(list.is_empty() && before > 0)
    });
    // G717 (a fleet's install, 2026-11-14: every re-install moved bay's stop entry behind the
    // project's and so changed the tracked file): each of bay's groups is rewritten where it
    // stands, and only a missing one is added, at the end. One event may hold several of bay's
    // groups (`PreToolUse`: `tool.before` and `tool.ask`).
    let mut seen: Vec<&str> = Vec::new();
    for (event, _) in events {
        if seen.contains(event) {
            continue;
        }
        seen.push(event);
        let ours: Vec<&str> = events
            .iter()
            .filter(|(hooked, _)| hooked == event)
            .map(|(_, bay_event)| *bay_event)
            .collect();
        let groups = hooks
            .entry(*event)
            .or_insert_with(|| Value::Array(Vec::new()));
        if !groups.is_array() {
            *groups = Value::Array(Vec::new());
        }
        let Some(groups) = groups.as_array_mut() else {
            continue;
        };
        // G716: a project's narrowing of an entry stands in for it, as the project wrote it.
        let narrowed: Vec<&str> = ours
            .iter()
            .copied()
            .filter(|bay_event| {
                groups
                    .iter()
                    .filter_map(|group| group["hooks"].as_array())
                    .flatten()
                    .any(|hook| narrows(event, hook, bay_event))
            })
            .collect();
        let mut placed: Vec<&str> = Vec::new();
        let old = std::mem::take(groups);
        for group in old {
            if !is_bay_group(&group) {
                groups.push(group);
                continue;
            }
            let runs = group["hooks"][0]["command"]
                .as_str()
                .and_then(bay_event_of)
                .and_then(|named| ours.iter().copied().find(|ours| *ours == named));
            if let Some(bay_event) = runs
                && !placed.contains(&bay_event)
                && !narrowed.contains(&bay_event)
            {
                placed.push(bay_event);
                groups.push(group_for(event, bay_event));
            }
        }
        for bay_event in ours {
            if !placed.contains(&bay_event) && !narrowed.contains(&bay_event) {
                groups.push(group_for(event, bay_event));
            }
        }
    }
}

/// Writes the settings as two-space JSON with a trailing newline.
///
/// # Errors
///
/// The directory or file cannot be written.
pub fn write(path: &Path, settings: &Map<String, Value>) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    let mut text = serde_json::to_string_pretty(settings).map_err(|error| error.to_string())?;
    text.push('\n');
    let tmp = path.with_extension("json.bay-tmp");
    std::fs::write(&tmp, text).map_err(|error| format!("{}: {error}", tmp.display()))?;
    crate::durable::rename(&tmp, path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Lower-case hex of `bytes`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, json};

    use super::{CODEX_SESSION_FALLBACK, add_claude_entries, bay_event_of};

    #[test]
    fn the_codex_session_line_reads_alike_in_a_posix_shell_and_in_cmd() {
        // G1233: Codex runs a hook through `$SHELL -lc` or `%COMSPEC% /C`. The line after `||`
        // is a bare `echo`, so no character in it may mean something to either shell, and it
        // must not read as a `bay hook` command.
        let line = CODEX_SESSION_FALLBACK.strip_prefix(" || echo ").unwrap();
        let special = "&|<>^%()'\"`$;*?[]{}!#~\\";
        assert!(!line.contains(|c: char| special.contains(c)), "{line}");
        assert!(!line.contains("bay hook "), "{line}");
        let command = format!("bay hook session.start{CODEX_SESSION_FALLBACK}");
        assert_eq!(bay_event_of(&command), Some("session.start"));
    }

    #[test]
    fn an_unprobed_event_loses_bays_entry_and_keeps_every_other() {
        // An installed `WorktreeCreate` hook is behaviour (it replaces the product's
        // own worktree creation), so bay installs none until it is probed, and `install` takes
        // back an entry an earlier bay wrote. Another tool's entry stays byte for byte.
        let other = json!({"hooks": [{"type": "command", "command": "other-tool make-worktree"}]});
        let mut settings: Map<String, Value> = serde_json::from_value(json!({"hooks": {
            "WorktreeCreate": [
                {"hooks": [{"type": "command", "command": "bay hook worktree-create"}]},
                other.clone(),
            ],
            "CwdChanged": [{"hooks": [{"type": "command", "command": "bay hook cwd-changed"}]}],
        }}))
        .unwrap();
        add_claude_entries(&mut settings);
        let hooks = &settings["hooks"];
        assert_eq!(hooks["WorktreeCreate"], json!([other]));
        assert!(hooks.get("CwdChanged").is_none(), "{hooks}");
        assert!(hooks.get("WorktreeRemove").is_none(), "{hooks}");
        assert!(hooks.get("StopFailure").is_none(), "{hooks}");
        assert!(hooks.get("TeammateIdle").is_some(), "{hooks}");
    }
}
