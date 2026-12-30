//! The agent-product payload adapters behind `bay hook <event>`.
//!
//! One entry, [`dispatch`], maps a hook's stdin to bay's events and runs what bay does there:
//! the session work record of every probed event in a repository but pre-tool
//! (`session::record`), the compact state at `session.start`, at `tool.before` the claims of other
//! sessions in the same tree (`crate::claims`, G101), an edit or a `git commit` in another
//! actor's view (`crate::view::actor_at`, G520), the shell deny list (G39) and the
//! stale-write judgement of an edit tool against the coordination cache (`crate::coord`, G8,
//! G23), the stop refusal at `stop`, and at `step.end` and
//! `turn.start` the notices of the session's change (`crate::notice`, R6). Each product
//! has its own small payload module, which reads only the shapes recorded for it: `claude`
//! (`tests/fixtures/claude-code-2.1.302`) and `codex` (`tests/fixtures/codex-0.153.2`, G308).
//! An event with no recorded payload has no behaviour, and a field the recordings
//! do not show is never read. The product is the `[agent] product` of the config at trunk
//! ([`Product::configured`]), never a `bay hook` argument. A hook never blocks the session
//! except by the deny exit, a held path's deny, another actor's view, the stale-write refusal,
//! the one stop refusal and a `tool.before` payload it cannot read (`HOOK_INPUT_INVALID`, G59), so every other outcome exits 0: the events that only record allow an unreadable
//! one.
//! Both products deny by exit 2 with the reason on stderr; Codex also runs the tool when its
//! hook crashes, hangs or exits otherwise (probed on 0.153.2), so there the deny is advisory and
//! the guard is `land` and the trunk hook.

mod claude;
mod codex;
mod guest;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use crate::result::Reason;
use crate::session::SessionId;

/// The agent product whose payloads `bay hook` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Product {
    /// Claude Code: `[agent] product = "claude"`, and the reading when no config names Codex.
    Claude,
    /// Codex: `[agent] product = "codex"` (G308).
    Codex,
}

impl Product {
    /// The product the config at trunk of the repository that holds the payload's `cwd` (else
    /// `dir`) names: Codex for `[agent] product = "codex"`, else Claude Code, the one adapter
    /// bay had before G308, so an unreadable payload or config reads as before.
    #[must_use]
    pub fn configured(input: &str, dir: &Path) -> Self {
        let value: Value = serde_json::from_str(input).unwrap_or(Value::Null);
        let cwd = crate::session::hook_cwd(&value, dir);
        match crate::repo::Repo::open_quick(&cwd) {
            Ok(repo) if repo.config.codex_adapter() => Self::Codex,
            _ => Self::Claude,
        }
    }

    /// The product's name, as `[agent] product` names it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Claude => crate::config::CLAUDE_PRODUCT,
            Self::Codex => crate::config::CODEX_PRODUCT,
        }
    }

    /// The bay event of the payload's `hook_event_name`.
    fn event(self, name: &str) -> Event {
        match self {
            Self::Claude => Event::from_name(name),
            Self::Codex => codex::event(name),
        }
    }

    /// The product events bay installs, with the `bay hook` name each one calls.
    fn entries(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Claude => crate::agent_settings::CLAUDE_EVENTS,
            Self::Codex => crate::agent_settings::CODEX_EVENTS,
        }
    }

    /// The event that ends a step, whose writes bay records and whose notices it gives: Claude
    /// Code's `PostToolBatch`; Codex has none, so its `PostToolUse`.
    #[must_use]
    pub fn step_event(self) -> Event {
        match self {
            Self::Claude => Event::PostToolBatch,
            Self::Codex => Event::PostToolUse,
        }
    }

    /// The edit targets a post-tool payload names.
    fn edited(self, event: Event, value: &Value) -> Vec<PathBuf> {
        match self {
            Self::Claude => claude::edited(event, value),
            Self::Codex => codex::edited(event, value),
        }
    }

    /// What a `tool.before` payload (a JSON object) calls, or why bay cannot judge it (G59): a call
    /// with no string `tool_name`, or a shell call with no string `tool_input.command`, the shell's
    /// shape in both products' recordings.
    fn call(self, value: &Value) -> Result<Call, &'static str> {
        let Some(tool) = value["tool_name"].as_str() else {
            return Err("has no string tool_name");
        };
        if tool == "Bash" {
            return value["tool_input"]["command"]
                .as_str()
                .map(|command| Call::Shell(command.to_owned()))
                .ok_or("is a Bash call with no string tool_input.command");
        }
        let targets = match self {
            Self::Claude => claude::edit_targets(tool, value),
            Self::Codex => codex::edit_targets(tool, value)?,
        };
        Ok(targets.map_or(Call::Other, Call::Edit))
    }

    /// `outcome` in the product's output form. Claude Code reads it as made. Codex adds a
    /// `SessionStart` hook's plain stdout to the session's context (probed on Codex 0.164.0,
    /// G1233); no recording shows it reading another event's stdout (R16), and output it cannot
    /// parse fails the hook, so at exit 0 Codex gets bay's lines on stderr only; `session.start`'s
    /// context stays plain text on stdout, and a deny keeps its `bay.result/1`.
    fn deliver(self, event: &str, outcome: Outcome) -> Outcome {
        if self == Self::Codex && outcome.exit == 0 && event != "session.start" {
            return Outcome {
                stdout: String::new(),
                ..outcome
            };
        }
        outcome
    }
}

/// A `tool.before` call, as bay judges it.
#[derive(Debug)]
enum Call {
    /// The shell, with its command.
    Shell(String),
    /// An edit tool, with the targets its payload names; none when it names none bay reads.
    Edit(Vec<PathBuf>),
    /// Any other tool: not judged.
    Other,
}

/// A hook event, by the payload's `hook_event_name` in Claude Code's names; each product's
/// module maps its own names to these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    PostToolBatch,
    Notification,
    Stop,
    SubagentStart,
    SubagentStop,
    TeammateIdle,
    FileChanged,
    PreCompact,
    SessionEnd,
    /// An event with no recorded payload (`CwdChanged`, `WorktreeCreate`, `WorktreeRemove`,
    /// `StopFailure`, or a name bay does not know): no behaviour until it is probed (R16).
    Unprobed,
}

impl Event {
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match name {
            "SessionStart" => Self::SessionStart,
            "UserPromptSubmit" => Self::UserPromptSubmit,
            "PreToolUse" => Self::PreToolUse,
            "PostToolUse" => Self::PostToolUse,
            "PostToolBatch" => Self::PostToolBatch,
            "Notification" => Self::Notification,
            "Stop" => Self::Stop,
            "SubagentStart" => Self::SubagentStart,
            "SubagentStop" => Self::SubagentStop,
            "TeammateIdle" => Self::TeammateIdle,
            "FileChanged" => Self::FileChanged,
            "PreCompact" => Self::PreCompact,
            "SessionEnd" => Self::SessionEnd,
            _ => Self::Unprobed,
        }
    }

    /// The event's name in the work record: `PostToolBatch` →
    /// `post_tool_batch`.
    #[must_use]
    pub fn record_name(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::UserPromptSubmit => "user_prompt_submit",
            Self::PreToolUse => "pre_tool_use",
            Self::PostToolUse => "post_tool_use",
            Self::PostToolBatch => "post_tool_batch",
            Self::Notification => "notification",
            Self::Stop => "stop",
            Self::SubagentStart => "subagent_start",
            Self::SubagentStop => "subagent_stop",
            Self::TeammateIdle => "teammate_idle",
            Self::FileChanged => "file_changed",
            Self::PreCompact => "pre_compact",
            Self::SessionEnd => "session_end",
            Self::Unprobed => "unprobed",
        }
    }

    /// The session's state after this event, where the wiring names one. A teammate's
    /// `TeammateIdle` is recorded as idle; it is not a mailbox.
    #[must_use]
    pub fn state_after(self) -> Option<&'static str> {
        match self {
            Self::UserPromptSubmit | Self::PostToolBatch => Some("working"),
            Self::Notification => Some("waiting"),
            Self::Stop | Self::TeammateIdle => Some("idle"),
            Self::SessionEnd => Some("ended"),
            _ => None,
        }
    }

    /// What the event does with the view's Git status for the write record: an agent's
    /// start (the session's, a subagent's) keeps the baseline its first step diffs against, so
    /// what the view held before is not its write; the product's post-tool and stop events list
    /// the step's writes.
    #[must_use]
    pub fn writes(self) -> Option<crate::writes::Step> {
        use crate::writes::Step;
        match self {
            Self::SessionStart | Self::SubagentStart => Some(Step::Baseline),
            Self::PostToolBatch | Self::Stop => Some(Step::Diff),
            Self::SubagentStop => Some(Step::DiffAndForget),
            _ => None,
        }
    }
}

/// One hook payload, as far as the recorded shapes show it.
#[derive(Debug)]
pub struct Payload {
    /// The product whose payload this is.
    pub product: Product,
    pub event: Event,
    /// `session_id`, when it names a file and nothing else. A subagent keeps its parent's.
    pub session: Option<SessionId>,
    /// A subagent's `agent_id`.
    pub agent: Option<String>,
    /// The payload's `cwd`, else the directory bay runs in.
    pub cwd: PathBuf,
    /// A `Stop` payload's `stop_hook_active`: the product already continued the session once
    /// for a stop hook.
    pub stop_hook_active: Option<bool>,
    /// The targets of the step's edit-tool calls, as the product's module reads them
    /// (`claude::edited`, `codex::edited`). As the payload gives them: absolute, or relative to
    /// `cwd`.
    pub edited: Vec<PathBuf>,
    /// The product's `permission_mode` (fixtures 02-15, e.g. `bypassPermissions`), when it is
    /// one plain word: the value reaches the fleet map, so any other text is dropped (G153).
    pub permission_mode: Option<String>,
    /// G707: the step's tool calls were all of tools that write no file ([`READ_ONLY_TOOLS`]).
    pub reads_only: bool,
    /// G808: the step ran code ([`CODE_TOOL`] among its tool calls): Claude Code's Code Mode.
    pub from_code: bool,
    /// G786b: the shell commands the step's calls ran ([`shell_commands`]), only to say what the
    /// step did; never recorded.
    pub shell: Vec<String>,
}

/// G786b: the most shell commands of one step that are read, and the most bytes of each.
const SHELL_KEPT: usize = 8;
const SHELL_BYTES: usize = 1024;

/// G786b: the `tool_input.command` of each shell call (`tool_name: "Bash"`, the shell's shape in
/// both products' recordings) of a post-tool payload: a batch's `tool_calls`, or one call. At
/// most [`SHELL_KEPT`], each cut to [`SHELL_BYTES`] at a character's edge.
fn shell_commands(event: Event, value: &Value) -> Vec<String> {
    let calls: Vec<&Value> = match event {
        Event::PostToolBatch => value["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .collect(),
        Event::PostToolUse => vec![value],
        _ => Vec::new(),
    };
    calls
        .into_iter()
        .filter(|call| call["tool_name"] == "Bash")
        .filter_map(|call| call["tool_input"]["command"].as_str())
        .take(SHELL_KEPT)
        .map(|command| {
            let mut end = command.len().min(SHELL_BYTES);
            while !command.is_char_boundary(end) {
                end -= 1;
            }
            command[..end].to_owned()
        })
        .collect()
}

/// G707 (a measurement, 2026-11-12: the view's status took 1.4 s on a large tree at every tool
/// batch): tools that write no file, so a batch of only these leaves the view as it was. A
/// batch's writes are then not read; the next step's read finds whatever came before it.
const READ_ONLY_TOOLS: [&str; 7] = [
    "Read",
    "Grep",
    "Glob",
    "LS",
    "WebFetch",
    "WebSearch",
    "TodoWrite",
];

/// G808: the tool that runs an agent's code in Claude Code's Code Mode (2.1.329, probed
/// 2026-11-20): a step that ran code ends with one `PostToolBatch` whose `tool_calls` hold this
/// call alone; the calls the code makes reach their own pre-tool hooks.
const CODE_TOOL: &str = "REPL";

/// G808: whether `value`'s tool calls (a batch's `tool_calls`) ran code ([`CODE_TOOL`]).
fn from_code(value: &Value) -> bool {
    value["tool_calls"].as_array().is_some_and(|calls| {
        calls
            .iter()
            .any(|call| call["tool_name"].as_str() == Some(CODE_TOOL))
    })
}

/// Whether `value`'s tool calls (a batch's `tool_calls`) are all of [`READ_ONLY_TOOLS`]; false
/// when it names none.
fn reads_only(value: &Value) -> bool {
    value["tool_calls"].as_array().is_some_and(|calls| {
        !calls.is_empty()
            && calls.iter().all(|call| {
                call["tool_name"]
                    .as_str()
                    .is_some_and(|tool| READ_ONLY_TOOLS.contains(&tool))
            })
    })
}

impl Payload {
    /// Reads `input` (the hook's stdin) from `product` for `bay hook <bay_event>`. The
    /// payload's `hook_event_name` names the event; without one, the installed entry's
    /// `bay hook` name does. `None` when the input is not a JSON object.
    #[must_use]
    pub fn parse(product: Product, bay_event: &str, input: &str, dir: &Path) -> Option<Self> {
        let value: Value = serde_json::from_str(input).ok()?;
        if !value.is_object() {
            return None;
        }
        let event = value["hook_event_name"].as_str().map_or_else(
            || {
                product
                    .entries()
                    .iter()
                    .find(|(_, name)| *name == bay_event)
                    .map_or(Event::Unprobed, |(name, _)| product.event(name))
            },
            |name| product.event(name),
        );
        Some(Self {
            product,
            event,
            session: value["session_id"].as_str().and_then(SessionId::parse),
            agent: value["agent_id"].as_str().map(str::to_owned),
            cwd: crate::session::hook_cwd(&value, dir),
            stop_hook_active: value["stop_hook_active"].as_bool(),
            edited: product.edited(event, &value),
            reads_only: reads_only(&value),
            from_code: from_code(&value),
            shell: shell_commands(event, &value),
            permission_mode: value["permission_mode"]
                .as_str()
                .filter(|mode| {
                    (1..=32).contains(&mode.len()) && mode.bytes().all(|b| b.is_ascii_alphabetic())
                })
                .map(str::to_owned),
        })
    }

    /// Whether this event ends a step of its product ([`Product::step_event`]).
    #[must_use]
    pub fn ends_step(&self) -> bool {
        self.event == self.product.step_event()
    }

    /// The session's state after this event ([`Event::state_after`]): `working` after a step.
    #[must_use]
    pub fn state_after(&self) -> Option<&'static str> {
        if self.ends_step() {
            Some("working")
        } else {
            self.event.state_after()
        }
    }

    /// What the event does with the view's Git status ([`Event::writes`]): a step's end lists
    /// the step's writes.
    #[must_use]
    pub fn writes(&self) -> Option<crate::writes::Step> {
        if self.ends_step() {
            (!self.reads_only).then_some(crate::writes::Step::Diff)
        } else {
            self.event.writes()
        }
    }
}

/// What `bay hook` returns to the product: its exit code and what it prints.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub exit: u8,
    pub stdout: String,
    pub stderr: String,
}

/// How long `bay hook` may wait for the remote, from its start
/// ([`crate::deadline`]). A product ends a hook at its entry's timeout and drops what the hook
/// says (Claude Code ended `UserPromptSubmit` at 30 s). The hook's poll runs in a child
/// ([`crate::hook_poll`]); the budget bounds what stays in the hook, as the locks a write takes
/// (G336), and what bay does after it reads and writes only this machine.
pub const BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// G158 (decided 2026-11-20, Code Mode): how long past its [`budget`] `bay hook` may take
/// before it answers allow: well within the entry's timeout ([`PRE_TOOL_TIMEOUT_S`]), so a hook
/// that hangs never reaches the product's timeout. With bay's entry the call would wait out the
/// timeout and then go on; under a site's `onFailure: "block"`, Code Mode would refuse it.
///
/// [`PRE_TOOL_TIMEOUT_S`]: crate::agent_settings::PRE_TOOL_TIMEOUT_S
pub const ANSWER_MARGIN: std::time::Duration = std::time::Duration::from_secs(5);

/// G158: in a test build, `BAY_TEST_HOOK_HANG` makes `bay hook` hang and `BAY_TEST_HOOK_PANIC`
/// makes it panic, before it judges anything: a fault of bay's own.
///
/// # Panics
///
/// With `BAY_TEST_HOOK_PANIC` set, in a test build.
pub fn test_fault() {
    if !TEST_HOOKS {
        return;
    }
    assert!(
        std::env::var_os("BAY_TEST_HOOK_PANIC").is_none(),
        "a test fault of bay hook"
    );
    if std::env::var_os("BAY_TEST_HOOK_HANG").is_some() {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    }
}

/// The budget of `bay hook <event>`: [`BUDGET`], or in a test build `BAY_TEST_HOOK_BUDGET_S`.
/// `None` for the two moments that wait for the remote on purpose, under an entry timeout of their
/// own: `talk-wait` and `tool.ask`.
#[must_use]
pub fn budget(event: &str) -> Option<std::time::Duration> {
    if matches!(event, "talk-wait" | "tool.ask") {
        return None;
    }
    Some(
        std::env::var("BAY_TEST_HOOK_BUDGET_S")
            .ok()
            .filter(|_| TEST_HOOKS)
            .and_then(|text| text.parse().ok())
            .map_or(BUDGET, std::time::Duration::from_secs),
    )
}

use crate::version::TEST_HOOKS;

/// `bay hook <event>` with `input` on stdin, run in `dir`, for the configured product. The
/// exit protocol of both products: exit 2 denies, with the reason on stderr.
#[must_use]
pub fn dispatch(event: &str, input: &str, dir: &Path) -> Outcome {
    crate::git::keep_ref_reads();
    // A guest's payload in a shape bay reads (Grok's) is judged as Claude Code's.
    let translated = guest::as_claude(input);
    // G54: the idle wait an asynchronous hook runs: exit 2 (the wake) at the first accepted talk.
    // G689: a guest runs the entry in the foreground (it drops `asyncRewake`), so there the wait
    // would hold every turn end: it ends at once.
    // G705 (a measurement, 2026-11-12: headless runs on one box were held 525 to 3,649 s each,
    // some 36 hours in six days): Claude Code's headless entry runs the entry in the foreground
    // too, and no one waits there to be woken, so the wait ends at once.
    if event == "talk-wait" {
        if translated.is_some() || headless() {
            return Outcome::default();
        }
        return talk_wait(dir, input);
    }
    let input = translated.as_deref().unwrap_or(input);
    let product = Product::configured(input, dir);
    // A: the product that called, a guest named as itself, reaches the session's row.
    let caller = translated.as_ref().map_or(product.name(), |_| guest::GROK);
    let outcome = dispatch_as(product, caller, event, input, dir);
    product.deliver(event, outcome)
}

/// Whether Claude Code runs headless (`claude -p`, `CLAUDE_CODE_ENTRYPOINT=sdk-cli`), where an
/// asynchronous hook is waited for like any other.
fn headless() -> bool {
    std::env::var("CLAUDE_CODE_ENTRYPOINT").is_ok_and(|entry| entry == "sdk-cli")
}

/// [`dispatch`] of a payload from `product`, which `caller` (the product, or a guest running its
/// hooks) sent: one event handling for every product.
fn dispatch_as(product: Product, caller: &str, event: &str, input: &str, dir: &Path) -> Outcome {
    // G323: the command line names the moment, and a tool call never slips past `tool.before` under
    // another name (a typo, or a settings file and a bay from different versions).
    if let Some(why) = misnamed_tool_call(event, input) {
        return invalid_payload(product, input, dir, &why, true);
    }
    // `PreToolUse` is the blocking path (its deny exit): it gives only the refusal,
    // and the same step's end (`PostToolBatch`, Codex's `PostToolUse`) records it.
    let mut recorded = crate::session::Recorded::default();
    let mut product_event = Event::Unprobed;
    let parsed = Payload::parse(product, event, input, dir);
    if let Some(session) = parsed.as_ref().and_then(|payload| payload.session.as_ref()) {
        crate::session::act_as_kept(session);
    }
    // Every hook names its session against the agent's process, so the agent's
    // own bay commands find it with no `BAY_SESSION` (`crate::agent_pid`).
    // G810: the common directory as the files say it, with no Git process where they do.
    if let Some(session) = parsed.as_ref().and_then(|payload| payload.session.as_ref()) {
        let here = crate::git::Git::new(dir);
        if let Some(common) = here
            .common_dir_on_disk()
            .or_else(|| here.common_dir().ok().map(PathBuf::from))
        {
            crate::agent_pid::remember(&common, session.as_str());
        }
    }
    if event == "tool.ask" {
        return ask(parsed.as_ref(), caller, input);
    }
    // G54, G427: what the hook asks of the remote (its talks, the
    // fleet's presence, the end of its question talks) runs in a child it waits for a short
    // while, so a slow remote holds no hook past the product's timeout.
    let questions = parsed
        .as_ref()
        .filter(|payload| payload.agent.is_none())
        .map(take_questions)
        .unwrap_or_default();
    let cwd = parsed.as_ref().map_or(dir, |payload| payload.cwd.as_path());
    let session = parsed
        .as_ref()
        .and_then(|payload| payload.session.as_ref())
        .map(SessionId::as_str);
    crate::hook_poll::start(cwd, event, session, &questions);
    if let Some(payload) = parsed
        && !matches!(payload.event, Event::Unprobed | Event::PreToolUse)
    {
        product_event = payload.event;
        let mut extra = serde_json::Map::new();
        extra.insert("product".to_owned(), Value::from(caller));
        // Why the session waits, as Claude Code 2.1.310 records it. The
        // kind reaches the live row; the message stays in the session's own record.
        if payload.event == Event::Notification
            && let Ok(value) = serde_json::from_str::<Value>(input)
        {
            if let Some(kind) = value["notification_type"].as_str() {
                extra.insert("waiting_for".to_owned(), serde_json::json!({"kind": kind}));
            }
            if let Some(message) = value["message"].as_str() {
                let mut message = message.to_owned();
                if message.len() > MAX_QUESTION_BYTES {
                    let mut end = MAX_QUESTION_BYTES;
                    while !message.is_char_boundary(end) {
                        end -= 1;
                    }
                    message.truncate(end);
                }
                extra.insert("message".to_owned(), Value::from(message));
            }
        }
        recorded = crate::session::record_with(&payload, &extra);
    }
    // A stop over uncheckpointed edits is refused once; exit 2 keeps the session
    // going, with the reason as its next instruction.
    if let Some(reason) = recorded.stop_refused {
        return Outcome {
            exit: 2,
            stdout: String::new(),
            stderr: reason,
        };
    }
    // `SessionStart`'s stdout is the session's context: the compact state, then the notice
    // its line recorded (G155).
    if event == "session.start" {
        let mut stdout = crate::session::session_start(dir, input);
        stdout.push_str(&recorded.notice);
        return Outcome {
            stdout,
            ..Outcome::default()
        };
    }
    if !recorded.notice.is_empty() {
        return notice(product_event, recorded.notice);
    }
    if event != "tool.before" {
        return shell_deny(product, event, input, dir);
    }
    pre_tool(product, input, dir)
}

/// The most of a question tool's input, or a notification's message, the session's record keeps.
const MAX_QUESTION_BYTES: usize = 8192;

/// `tool.ask`: the session asks a person with a question
/// tool (`AskUserQuestion`, `ExitPlanMode`). It is recorded, waiting for a question, with the
/// tool's input kept in the session's own record and never in the live row, and the hook says
/// nothing, so the product's dialog opens as it would without bay.
fn ask(payload: Option<&Payload>, caller: &str, input: &str) -> Outcome {
    let Some(payload) = payload else {
        return Outcome::default();
    };
    let value: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let mut extra = serde_json::Map::new();
    extra.insert("product".to_owned(), Value::from(caller));
    extra.insert("event".to_owned(), Value::from("question"));
    extra.insert("state".to_owned(), Value::from("waiting"));
    let mut waiting = serde_json::json!({"kind": "question", "tool": value["tool_name"]});
    // With a registry, each question is a talk this session opens; the
    // live row names the talks, never their text.
    let talks = question_talks(payload, &value);
    if !talks.is_empty() {
        waiting["talks"] = serde_json::json!(talks);
        remember_questions(payload, QUESTIONS_FILE, &talks);
    }
    extra.insert("waiting_for".to_owned(), waiting);
    // A plan can be long: the session's record keeps at most [`MAX_QUESTION_BYTES`] of it.
    let question = &value["tool_input"];
    let kept = if question.to_string().len() <= MAX_QUESTION_BYTES {
        question.clone()
    } else {
        serde_json::json!({"cut": true})
    };
    extra.insert("question".to_owned(), kept);
    let _ = crate::session::record_with(payload, &extra);
    // With a wait set, a person's signed answer on every question of the
    // call answers the tool; none, or only some, by the deadline, and the dialog opens.
    if talks.is_empty() {
        return Outcome::default();
    }
    match answered(payload, &value, &talks) {
        Some(output) => {
            // G1131: the tool takes these answers, so the talks' closes say it took them.
            remember_questions(payload, TAKEN_FILE, &talks);
            Outcome {
                stdout: output.to_string(),
                ..Outcome::default()
            }
        }
        None => Outcome::default(),
    }
}

/// How often a waiting question tool looks for its answers.
const ANSWER_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// The hook's answer to the question tool call `value` once each of its `talks` has an answer a
/// person's key signed ([`crate::talk::answer_verdict`]; G1343: the reply stands for the person at
/// the terminal, so an agent's answer, by its key or its name, is none) within the policy's `[agent] question_wait_s`:
/// `AskUserQuestion` allowed with `updatedInput.answers` keyed by question text, a plan allowed
/// on "yes" and denied otherwise, the person's words its reason (tests/fixtures/
/// claude-code-2.1.310, 01-11 and 18-23). `None` with no wait set, or when the deadline passes
/// with any question unanswered.
fn answered(payload: &Payload, value: &Value, talks: &[String]) -> Option<Value> {
    let repo = crate::repo::Repo::open(&payload.cwd).ok()?;
    let wait = crate::policy::question_wait_at(&repo.git, &repo.trunk_tracking_ref()).ok()?;
    if wait == 0 {
        return None;
    }
    // One talk per question, in order, or the answers would land on the wrong questions.
    let asked = match value["tool_name"].as_str() {
        Some("ExitPlanMode") => 1,
        _ => value["tool_input"]["questions"]
            .as_array()
            .map_or(0, Vec::len),
    };
    if talks.len() != asked {
        return None;
    }
    let actor = crate::change::talk_actor(&repo.common_dir).ok()?;
    // G1318: the questions went to the talk home, when there is one.
    let repo = crate::talk::home::held(&repo).unwrap_or(repo);
    let prefix = format!("{}{}/", crate::talk::TALK_PREFIX, actor.name);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait);
    loop {
        // A fetch ends by the wait's own deadline, inside the entry's timeout.
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let _ = repo.git.run_bytes_for(
            &[
                "fetch",
                "-q",
                "--no-tags",
                repo.remote(),
                &format!("+{prefix}*:{prefix}*"),
            ],
            &[],
            None,
            left.clamp(ANSWER_POLL, crate::result::GIT_NETWORK_TIMEOUT),
        );
        let trust = crate::talk::Trust::current(&repo.git).ok()??;
        let values: Option<Vec<String>> = talks
            .iter()
            .map(|id| {
                let name = crate::talk::talk_ref(&actor.name, id);
                let tip = repo.git.ref_target(&name).ok()??;
                let talk = crate::talk::Talk::read(&repo.git, &name, &tip).ok()?;
                crate::talk::answer_verdict(&repo.git, Some(&trust), &talk)
                    .filter(|answer| answer.signer == Some(crate::talk::SignedBy::Person))
                    .and_then(|answer| answer.value.as_str().map(str::to_owned))
            })
            .collect();
        if let Some(values) = values {
            return Some(reply(value, &values));
        }
        if std::time::Instant::now() + ANSWER_POLL > deadline {
            return None;
        }
        std::thread::sleep(ANSWER_POLL);
    }
}

/// The `PreToolUse` reply that gives the question tool call `value` the answers `values`, one per
/// question in the tool's order.
fn reply(value: &Value, values: &[String]) -> Value {
    let input = &value["tool_input"];
    if value["tool_name"] == "ExitPlanMode" {
        let words = values.first().map(String::as_str).unwrap_or_default();
        if words.trim().eq_ignore_ascii_case("yes") {
            return serde_json::json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                "permissionDecision": "allow", "updatedInput": input}});
        }
        return serde_json::json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
            "permissionDecision": "deny", "permissionDecisionReason": words}});
    }
    let mut answers = serde_json::Map::new();
    for (question, answer) in input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(values)
    {
        if let Some(text) = question["question"].as_str() {
            answers.insert(text.to_owned(), Value::from(answer.as_str()));
        }
    }
    let mut updated = input.clone();
    updated["answers"] = Value::Object(answers);
    serde_json::json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
        "permissionDecision": "allow", "updatedInput": updated}})
}

/// How long a question talk is owed a reply: past it, the question is old news.
const QUESTION_FOLLOW_UP_S: u64 = 3600;
/// The most of a plan a question talk carries, leaving the rest of the talk its room.
const MAX_PLAN_BYTES: usize = 6144;

/// The question talks a question tool call opens: one discovery talk per
/// question (`decision: question:<tool_use_id>:<n>`, in the tool's order), from the session's
/// actor to itself, its options and `multi_select` as data; for a plan, one yes-or-no talk
/// with the plan as its context. Returns the ids sent. Without a registry that signs all, or
/// with no agent key here, `bay talk` refuses, and none is sent: the question is only recorded.
fn question_talks(payload: &Payload, value: &Value) -> Vec<String> {
    let Some(tool_use) = value["tool_use_id"].as_str() else {
        return Vec::new();
    };
    let Ok(repo) = crate::repo::Repo::open(&payload.cwd) else {
        return Vec::new();
    };
    // The dialog does not wait for the first clone of the talk home: this question is recorded only.
    if crate::talk::home::awaited(&repo) {
        return Vec::new();
    }
    let Ok(actor) = crate::change::talk_actor(&repo.common_dir) else {
        return Vec::new();
    };
    let follow_up = crate::clock::rfc3339_of(crate::live::unix_now() + QUESTION_FOLLOW_UP_S);
    let base = crate::talk::Ask {
        who: Some(actor.name.clone()),
        kind: Some("discovery".to_owned()),
        follow_up: Some(follow_up),
        ..crate::talk::Ask::default()
    };
    let mut asks = Vec::new();
    match value["tool_name"].as_str() {
        Some("AskUserQuestion") => {
            for (n, question) in value["tool_input"]["questions"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                let Some(text) = question["question"].as_str() else {
                    continue;
                };
                let options: Vec<Value> = question["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|option| {
                        let label = option["label"].as_str()?;
                        let mut kept = serde_json::json!({"label": label});
                        if let Some(description) = option["description"].as_str() {
                            kept["description"] = Value::from(description);
                        }
                        Some(kept)
                    })
                    .collect();
                asks.push(crate::talk::Ask {
                    what: Some(text.to_owned()),
                    decision: vec![format!("{}{tool_use}:{n}", crate::talk::QUESTION)],
                    follow_up: base.follow_up.clone(),
                    context: question["header"].as_str().map(str::to_owned),
                    options: (!options.is_empty()).then(|| Value::from(options)),
                    multi_select: question["multiSelect"].as_bool(),
                    ..base.clone()
                });
            }
        }
        Some("ExitPlanMode") => {
            let plan = value["tool_input"]["plan"].as_str().unwrap_or_default();
            let mut kept = plan.to_owned();
            let cut = kept.len() > MAX_PLAN_BYTES;
            if cut {
                let mut end = MAX_PLAN_BYTES;
                while !kept.is_char_boundary(end) {
                    end -= 1;
                }
                kept.truncate(end);
            }
            asks.push(crate::talk::Ask {
                what: Some("Approve this plan?".to_owned()),
                decision: vec![format!("{}{tool_use}:0", crate::talk::PLAN)],
                context: Some(kept),
                context_truncated: cut,
                options: Some(serde_json::json!([
                    {"label": "yes", "description": "approve the plan"},
                    {"label": "no", "description": "revise it: no, then why"},
                ])),
                multi_select: Some(false),
                ..base.clone()
            });
        }
        _ => {}
    }
    asks.iter()
        .map(|ask| crate::talk::talk(&payload.cwd, ask))
        .filter(|sent| sent.reason.is_none())
        .filter_map(|sent| {
            sent.detail
                .as_ref()
                .and_then(|detail| detail["talk"].as_str())
                .map(str::to_owned)
        })
        .collect()
}

/// The file in a session's state that names its open question talks.
const QUESTIONS_FILE: &str = "questions.json";
/// G1131: the file in a session's state that names the open question talks whose answers its
/// question tool took.
const TAKEN_FILE: &str = "questions-taken.json";

/// Adds `talks` to the question talks the session's state file `file` names.
fn remember_questions(payload: &Payload, file: &str, talks: &[String]) {
    let (Some(session), Ok(repo)) = (&payload.session, crate::repo::Repo::open(&payload.cwd))
    else {
        return;
    };
    let dir = crate::session::state_dir(&repo, session);
    let mut open = open_questions(&dir, file);
    open.extend(talks.iter().cloned());
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join(file), Value::from(open).to_string());
    }
}

/// The question talks the session state file `file` at `dir` names.
fn open_questions(dir: &Path, file: &str) -> Vec<String> {
    std::fs::read_to_string(dir.join(file))
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default()
}

/// Any later event of the session means its question tool ended (answered at the
/// terminal, or the session went on), so its open question talks close as `ended`. Takes them
/// from the session's state, each with whether the tool took its answer (G1131), for the hook's
/// poll to close ([`crate::hook_poll`]).
fn take_questions(payload: &Payload) -> Vec<(String, bool)> {
    let (Some(session), Ok(repo)) = (
        &payload.session,
        crate::repo::Repo::open_quick(&payload.cwd),
    ) else {
        return Vec::new();
    };
    let dir = crate::session::state_dir(&repo, session);
    let open = open_questions(&dir, QUESTIONS_FILE);
    if open.is_empty() {
        return Vec::new();
    }
    let taken = open_questions(&dir, TAKEN_FILE);
    let _ = std::fs::remove_file(dir.join(QUESTIONS_FILE));
    let _ = std::fs::remove_file(dir.join(TAKEN_FILE));
    open.into_iter()
        .map(|talk| {
            let took = taken.contains(&talk);
            (talk, took)
        })
        .collect()
}

/// `tool.before`: a payload bay cannot read is denied (G59); else a write in another actor's view
/// (G520), the claims of other sessions (G101), the locks of an edit tool's lockable paths
/// (G336), then the stale-write judgement of an edit tool or the shell deny list (G39).
fn pre_tool(product: Product, input: &str, dir: &Path) -> Outcome {
    let (value, call) = match pre_tool_call(product, input) {
        Ok(read) => read,
        Err(why) => return invalid_payload(product, input, dir, why, false),
    };
    if let Err(denied) = pre_tool_view(product, input, dir, &value, &call) {
        return denied;
    }
    let unknown = match pre_tool_claim(product, input, dir, &value, &call) {
        Ok(unknown) => unknown,
        Err(denied) => return denied,
    };
    if let Call::Edit(targets) = &call
        && let Err(denied) = pre_tool_lock(product, input, dir, &value, targets)
    {
        return denied;
    }
    let outcome = match &call {
        Call::Edit(targets) => pre_tool_write(product, input, dir, &value, targets),
        Call::Shell(_) | Call::Other => shell_deny(product, "tool.before", input, dir),
    };
    if let Call::Shell(command) = &call
        && unknown.is_none()
        && outcome.exit == 0
        && outcome.stdout.is_empty()
        && let Some(told) = poll_notice(product, input, dir, command)
    {
        return told;
    }
    match unknown {
        Some(unreadable) if outcome.exit == 0 => {
            claims_unknown(product, input, dir, &unreadable, &outcome)
        }
        _ => outcome,
    }
}

/// G776, G871: the line a session gets when it reads `bay status` in a loop, or again soon after.
const POLL_LINE: &str = "bay: each `bay status` read costs a turn. To hear when a change merges or needs you, run `bay merge <change> --wait=3600` once as a background task: you are woken when it returns.\n";

/// G776, G871: whether `command` reads `bay status` outside quoted text and here-documents (a
/// message, a commit text or a note that names it reads nothing), and if so whether it reads it in
/// a loop: beside a loop or a wait (`until`, `while`, `for`, `sleep`, `watch`).
fn reads_status(command: &str) -> Option<bool> {
    let bare = unquoted(&without_heredocs(command));
    let words: Vec<&str> = bare
        .split(|c: char| c.is_whitespace() || ";&|()`$".contains(c))
        .filter(|word| !word.is_empty())
        .collect();
    let reads = words
        .windows(2)
        .any(|pair| pair[0].rsplit('/').next() == Some("bay") && pair[1] == "status");
    reads.then(|| {
        words
            .iter()
            .any(|word| matches!(*word, "until" | "while" | "for" | "sleep" | "watch"))
    })
}

/// `command` without the bodies of its here-documents (`<<EOF` to the line `EOF`).
fn without_heredocs(command: &str) -> String {
    let mut kept = String::with_capacity(command.len());
    let mut ends: Vec<String> = Vec::new();
    for line in command.split_inclusive('\n') {
        if let Some(end) = ends.first() {
            if line.trim() == end {
                ends.remove(0);
            }
            continue;
        }
        kept.push_str(line);
        ends.extend(heredoc_ends(line));
    }
    kept
}

/// The delimiters of the here-documents `line` opens, in order; a here-string (`<<<`) opens none.
fn heredoc_ends(line: &str) -> Vec<String> {
    let mut ends = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("<<") {
        let after = &rest[at + 2..];
        if let Some(string) = after.strip_prefix('<') {
            rest = string;
            continue;
        }
        let after = after.trim_start_matches('-').trim_start();
        let word: String = after
            .chars()
            .take_while(|c| !c.is_whitespace() && !";&|()<>".contains(*c))
            .collect();
        let end: String = word
            .chars()
            .filter(|c| !matches!(c, '\'' | '"' | '\\'))
            .collect();
        if !end.is_empty() {
            ends.push(end);
        }
        rest = &after[word.len()..];
    }
    ends
}

/// `command` with each quoted span (`'…'` or `"…"`) put out as one space.
fn unquoted(command: &str) -> String {
    let mut bare = String::with_capacity(command.len());
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                bare.push(' ');
            }
            None => bare.push(c),
        }
    }
    bare
}

/// G776, G871: a shell call that reads `bay status` in a loop, or within
/// [`crate::notice::POLL_GAP_S`] of the session's last read, is allowed, with one line saying
/// that a wait in one call is cheaper, at most once an hour and within the session's notice budget.
fn poll_notice(product: Product, input: &str, dir: &Path, command: &str) -> Option<Outcome> {
    let looped = reads_status(command)?;
    let payload = Payload::parse(product, "tool.before", input, dir)?;
    let session = payload.session.as_ref()?;
    let repo = crate::repo::Repo::open_quick(&payload.cwd).ok()?;
    let state = crate::session::state_dir(&repo, session);
    if !crate::notice::poll_once(&state, POLL_LINE, repo.config.notice_budget(), looped) {
        return None;
    }
    let output = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "additionalContext": POLL_LINE,
        },
    });
    Some(Outcome {
        exit: 0,
        stdout: format!("{output}\n"),
        stderr: POLL_LINE.to_owned(),
    })
}

/// The longest one idle wait goes on. A product's timer counts milliseconds in 32 bits (about 24
/// days), so a wait has an end; at that end it wakes the session once, whose next stop starts the
/// next wait (G1315).
pub(crate) const MAX_WAIT_S: u64 = 7 * 86_400;

/// The longest wait of one that cannot see its agent's process: it would outlive the agent.
const UNSEEN_WAIT_S: u64 = 3600;

/// G1315: how long the wait went on before it moved to a new bay in place, in seconds.
const WAITED: &str = "BAY_WAITED_S";

/// `bay hook talk-wait` (G54): poll this actor's talks on the poll schedule while its agent
/// lives; exit 2 with one line per accepted talk when one arrives. G873: and one line per
/// operation the session left queued that ended (`crate::awaiting`). G1321: and one per reply to
/// a talk this actor sent, which only its next prompt told it before.
///
/// G1315: it waited an hour at most, so a session idle for longer was woken by no talk. It now
/// waits up to [`MAX_WAIT_S`], and between polls moves to a bay installed meanwhile, as a runner
/// does, so no session listens with an old bay.
fn talk_wait(dir: &Path, input: &str) -> Outcome {
    let Ok(repo) = crate::repo::Repo::open(dir) else {
        return Outcome::default();
    };
    // G873: the session this wait wakes, the payload's or else the environment's.
    let session = serde_json::from_str::<serde_json::Value>(input)
        .ok()
        .and_then(|payload| payload["session_id"].as_str().map(str::to_owned))
        .or_else(|| std::env::var("BAY_SESSION").ok())
        .and_then(|session| crate::session::SessionId::parse(&session));
    // G1330: before anything reads the actor. A session resumed with no `BAY_ACTOR` had a wait
    // that listened as the account's user, so no talk to the session's name woke it.
    if let Some(session) = &session {
        crate::session::act_as_kept(session);
    }
    let session = session.map(|session| session.as_str().to_owned());
    // I1: the product starts this entry at every stop and runs each start apart, with no
    // de-duplication. One wait per actor and clone polls; a second start ends at once.
    let Some(_held) = one_wait(&repo) else {
        return Outcome::default();
    };
    // G873: a wait whose agent ended wakes no one, and leaves its markers to the next.
    let actor = crate::change::current_actor(&repo.common_dir)
        .ok()
        .map(|me| me.name);
    let agent = crate::agent_pid::agent();
    let waited = std::env::var(WAITED)
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(0);
    let longest = if agent.is_some() {
        test_limit().unwrap_or(MAX_WAIT_S)
    } else {
        UNSEEN_WAIT_S
    };
    let began = std::time::Instant::now();
    let mut binary = crate::executor::OwnBinary::now("talk-wait");
    let (mut reds, mut first) = (crate::notice::Reds::default(), true);
    let mut heard = |read: bool| {
        // The payload on stdin is read once, so the new bay takes the session from its environment.
        let mut carried = vec![(WAITED, (waited + began.elapsed().as_secs()).to_string())];
        if let Some(session) = &session {
            carried.push(("BAY_SESSION", session.clone()));
        }
        binary.move_quietly(&carried);
        if agent
            .as_ref()
            .is_some_and(|(pid, start)| !crate::agent_pid::alive(*pid, start))
        {
            return crate::awaiting::Heard {
                ended: true,
                ..crate::awaiting::Heard::default()
            };
        }
        let Some(actor) = actor.as_deref() else {
            return crate::awaiting::Heard::default();
        };
        let mut heard = crate::awaiting::hear(&repo, actor, session.as_deref());
        // G1321: and the replies to the talks this actor sent, which only a full read brings (G1408).
        let now = crate::live::unix_now();
        if read {
            heard
                .lines
                .push_str(&crate::talk::replies::wake(&repo, actor, now));
        }
        // G1315: and the reds of main its changes own, found on any machine.
        if let Some(session) = &session
            && (crate::talk::poll::logs(&repo, now) | std::mem::take(&mut first))
        {
            heard.lines.push_str(&reds.hear(&repo, actor, session));
        }
        heard
    };
    let (exit, outcome) =
        crate::talk::poll::wait_for(&repo, longest.saturating_sub(waited), &mut heard);
    if agent.is_some() && outcome["limit"] == true {
        return Outcome {
            exit: 2,
            stdout: outcome.to_string(),
            stderr: "bay: no talk came in this whole wait; nothing to do, the next wait goes on\n"
                .to_owned(),
        };
    }
    let stderr = if exit == 2 {
        let talks: Vec<String> = outcome["accepted"]["acked"]
            .as_array()
            .map(|acked| {
                acked
                    .iter()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        // H3: the same line a prompt's notice gives for each talk it accepted.
        let mut text = actor
            .as_deref()
            .map(|me| crate::notice::talk_lines(&repo, me, &talks))
            .unwrap_or_default();
        text.push_str(outcome["outcomes"].as_str().unwrap_or_default());
        if let Some(session) = &session {
            crate::session::record_wake(&repo, session, &talks, &outcome["told"]);
        }
        text
    } else {
        String::new()
    };
    Outcome {
        exit,
        stdout: outcome.to_string(),
        stderr,
    }
}

/// The longest wait a test build is told, in seconds of the poll schedule.
fn test_limit() -> Option<u64> {
    std::env::var("BAY_TEST_TALK_WAIT_S")
        .ok()
        .filter(|_| crate::version::TEST_HOOKS)
        .and_then(|text| text.parse().ok())
}

/// The lock that makes this process the one `talk-wait` of its actor in this clone
/// (`<common dir>/bay/talk-wait-<actor>.lock`), held while it lives; `None` while another holds
/// it, or when the actor or the lock cannot be read.
fn one_wait(repo: &crate::repo::Repo) -> Option<std::fs::File> {
    let me = crate::change::talk_actor(&repo.common_dir).ok()?;
    crate::names::operator_name(&me.name).ok()?;
    let dir = repo.common_dir.join("bay");
    std::fs::create_dir_all(&dir).ok()?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("talk-wait-{}.lock", me.name)))
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// The shell deny list's judgement of `event` (G39): exit 2 with the reason, recorded by the
/// command's shape; else the default outcome.
fn shell_deny(product: Product, event: &str, input: &str, dir: &Path) -> Outcome {
    let Some(denial) = crate::deny::judge_hook(event, input, dir) else {
        return Outcome::default();
    };
    // The row names the deny-list shape and its wrapper, never the command (R-H2, H3): a
    // command line can carry a secret, and the record is payload-free.
    let reason = Reason::ShellDenied;
    let mut refused = serde_json::json!({ "reason": reason.code(), "shape": denial.shape });
    if let Some(wrapped) = denial.wrapped {
        refused["wrapped"] = Value::from(wrapped);
    }
    record_pre_tool(
        product,
        input,
        dir,
        serde_json::json!({
            "state": format!("blocked({})", reason.code()),
            "refused": refused,
            "verdict": deny_verdict(reason),
        }),
    );
    // H2 (0.3.1, G331): a deny names its reason code and the next step on stderr, which the
    // agent reads. stdout stays empty (G60): a product may read JSON there as its own answer.
    Outcome {
        exit: 2,
        stdout: String::new(),
        stderr: format!(
            "bay: refused {}: {}. {}\n",
            reason.code(),
            denial.reason,
            reason.next()
        ),
    }
}

/// An AGENT-HOOKS-0.1 `deny` verdict for a judging `tool.before` row of the work record
/// (G60). `reason` is a bay reason code, never a `host_error:*` one; the verdict
/// fields bay has no facts for (`transform`, `approval`, `evidence`, `result_labels`) are left
/// out. `bay.result/1` keeps its own words.
fn deny_verdict(reason: Reason) -> Value {
    serde_json::json!({ "decision": "deny", "reason": reason.code() })
}

/// An AGENT-HOOKS-0.1 `allow` verdict with a warning, AH's words for bay's notice (there
/// is no `warn` decision): the write is allowed, and `reason` says why it was not judged.
fn allow_verdict_with_warning(reason: Reason) -> Value {
    serde_json::json!({
        "decision": "allow",
        "reason": reason.code(),
        "warnings": [{ "reason": reason.code() }],
    })
}

/// Appends a `tool.before` row with `extra` to the session's work record, when the payload names a
/// session (`session::record_with`). A pre-tool line is never a stop, so it carries no stop
/// refusal.
fn record_pre_tool(product: Product, input: &str, dir: &Path, extra: Value) {
    if let (Some(payload), Value::Object(extra)) =
        (Payload::parse(product, "tool.before", input, dir), extra)
    {
        let _ = crate::session::record_with(&payload, &extra);
    }
}

/// The `tool.before` payload and what it calls, when bay can judge it (G59): a JSON
/// object whose call the product's module reads ([`Product::call`]). Else why not. An empty
/// stdin and one that is not UTF-8 (read as empty) are not JSON.
fn pre_tool_call(product: Product, input: &str) -> Result<(Value, Call), &'static str> {
    let Ok(value) = serde_json::from_str::<Value>(input) else {
        return Err(if input.trim().is_empty() {
            "is missing"
        } else {
            "is not JSON"
        });
    };
    if !value.is_object() {
        return Err("is not a JSON object");
    }
    let call = product.call(&value)?;
    Ok((value, call))
}

/// A `tool.before` payload bay cannot read is denied (AGENT-HOOKS-0.1), never
/// allowed: a product release that renames a field would otherwise turn the deny list and the
/// stale-write refusal off without a word. Exit 2 with one line on stderr, the deny exit of the
/// product's protocol; stdout holds the `bay.result/1` of the refusal, for a caller that reads
/// one (Claude Code reads stderr at exit 2). A JSON object that names a session is recorded as
/// a deny in its work record, with `why` and none of the payload.
/// G323: why a payload that carries a tool call reached `bay hook <event>` under a name that is
/// not `tool.before` and must be refused: the name is one bay does not know, or the payload says it
/// is the product's pre-tool event. `None` for every payload bay may take under that name. Fail
/// closed: an unknown name with a tool call is never allowed, so a misnamed entry stops writes
/// instead of passing them without a word.
fn misnamed_tool_call(event: &str, input: &str) -> Option<String> {
    if event == "tool.before" {
        return None;
    }
    let payload: Value = serde_json::from_str(input).ok()?;
    let tool = payload.get("tool_name")?;
    // `tool.ask` takes the question tools and nothing else, so no other call is
    // ever let through unjudged under it.
    if event == "tool.ask" {
        return (!crate::agent_settings::QUESTION_TOOLS
            .iter()
            .any(|question| tool == *question))
        .then(|| {
            format!(
                "arrived as `bay hook tool.ask`, which takes only {}; its entry must call `bay hook tool.before`",
                crate::agent_settings::QUESTION_MATCHER
            )
        });
    }
    let known = crate::agent_settings::CLAUDE_EVENTS
        .iter()
        .chain(crate::agent_settings::CODEX_EVENTS)
        .any(|(_, bay_event)| *bay_event == event);
    if !known {
        return Some(format!(
            "arrived as `bay hook {event}`, a name bay does not know (check the hook entry)"
        ));
    }
    (payload["hook_event_name"] == "PreToolUse").then(|| {
        format!("arrived as `bay hook {event}`, and its entry must call `bay hook tool.before`")
    })
}

/// `misnamed`: the payload arrived under the wrong `bay hook` name, so the step is the hook entry
/// (`bay install`), not a newer bay.
fn invalid_payload(
    product: Product,
    input: &str,
    dir: &Path,
    why: &str,
    misnamed: bool,
) -> Outcome {
    let reason = Reason::HookInputInvalid;
    record_pre_tool(
        product,
        input,
        dir,
        serde_json::json!({
            "state": format!("blocked({})", reason.code()),
            "refused": { "reason": reason.code(), "why": why },
            "verdict": deny_verdict(reason),
        }),
    );
    let result = crate::result::BayResult::blocked(reason).with_detail(
        serde_json::json!({ "event": "tool.before", "why": why, "misnamed": misnamed }),
    );
    Outcome {
        exit: 2,
        stdout: result.to_json().unwrap_or_default(),
        stderr: format!(
            "bay: refused {}: the tool.before payload {why}, so bay denies the tool call; {}\n",
            reason.code(),
            if misnamed {
                "`bay install` rewrites the hook entries, and `bay doctor` names the old ones"
            } else {
                "`bay doctor` checks the hook entries and `bay update` installs a newer bay"
            }
        ),
    }
}

/// The notices `step.end` or `turn.start` gives the agent (`crate::notice`).
/// The hook contract names `additionalContext`, but the recorded payloads show only the hooks' input, so no
/// probe has shown this event delivering that field on 2.1.302 (R16): the same text also goes
/// on stderr at exit 0, the probed exit-0 path, and the session's row names
/// each notice.
fn notice(event: Event, text: String) -> Outcome {
    let name = match event {
        Event::UserPromptSubmit => "UserPromptSubmit",
        _ => "PostToolBatch",
    };
    let output = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": name,
            "additionalContext": text,
        },
    });
    Outcome {
        exit: 0,
        stdout: format!("{output}\n"),
        stderr: text,
    }
}

/// `tool.before` on an edit tool, or on Bash when the command names a path: denied when another
/// live session of the target's tree holds that path (`crate::claims`).
/// The deny exits 2 with one line naming the reason code, the holder and the path, and its row
/// in the denied session's work record is a G60 verdict. A payload with no session id is not
/// the holder's. `Ok(None)` passes it to the next judgement; `Ok(Some(_))` does too, but a
/// claims file could not be read, so the write was not judged here ([`claims_unknown`]).
fn pre_tool_claim(
    product: Product,
    input: &str,
    dir: &Path,
    value: &Value,
    call: &Call,
) -> Result<Option<crate::claims::Unreadable>, Outcome> {
    let cwd = crate::session::hook_cwd(value, dir);
    let session = value["session_id"].as_str().and_then(SessionId::parse);
    let session = session.as_ref().map(SessionId::as_str);
    let now = crate::live::unix_now();
    let judged = match call {
        Call::Edit(targets) => held_target(&cwd, targets, session, now),
        Call::Shell(command) => crate::claims::held_by_command(&cwd, command, session, now),
        Call::Other => Ok(None),
    };
    let held = match judged {
        Ok(Some(held)) => held,
        Ok(None) => return Ok(None),
        Err(unreadable) => return Ok(Some(unreadable)),
    };
    let reason = Reason::PathHeld;
    let until = crate::clock::rfc3339_of(held.deadline_s);
    record_pre_tool(
        product,
        input,
        dir,
        serde_json::json!({
            "state": format!("blocked({})", reason.code()),
            "refused": {
                "reason": reason.code(),
                "holder": held.holder,
                "path": held.path,
                "deadline": until,
            },
            "verdict": deny_verdict(reason),
        }),
    );
    Err(Outcome {
        exit: 2,
        stdout: String::new(),
        stderr: format!(
            "bay: refused {}: {} is held by session {} in this tree until {until}; write \
             another path, or wait until that session stops\n",
            reason.code(),
            held.path,
            held.holder,
        ),
    })
}

/// G520: `tool.before` on an edit tool, or on a shell command that makes a Git commit
/// (`crate::deny::commit_dirs`): denied when a target (the commit's directory) is in a view that
/// records another actor than this session's (`crate::view::actor_at`, no Git), so a second
/// writer never puts work under the view's change. The deny exits 2 with one line naming the
/// view's actor and the take-over; its row in the session's work record is a G60 verdict. A view
/// an older bay made records no actor, and refuses no one.
fn pre_tool_view(
    product: Product,
    input: &str,
    dir: &Path,
    value: &Value,
    call: &Call,
) -> Result<(), Outcome> {
    let cwd = crate::session::hook_cwd(value, dir);
    let targets: Vec<PathBuf> = match call {
        Call::Edit(targets) => targets.iter().map(|target| cwd.join(target)).collect(),
        Call::Shell(command) => crate::deny::commit_dirs(command, &cwd),
        Call::Other => Vec::new(),
    };
    let me = crate::change::actor_name();
    let Some((path, change, owner)) = targets.iter().find_map(|target| {
        let path = crate::coord::resolve(target)?;
        let (change, owner) = crate::view::actor_at(&path)?;
        (owner != me).then_some((path, change, owner))
    }) else {
        return Ok(());
    };
    let reason = Reason::ViewNotYours;
    record_pre_tool(
        product,
        input,
        dir,
        serde_json::json!({
            "state": format!("blocked({})", reason.code()),
            "refused": {
                "reason": reason.code(),
                "change": change,
                "view_actor": owner,
                "actor": me,
            },
            "verdict": deny_verdict(reason),
        }),
    );
    Err(Outcome {
        exit: 2,
        stdout: String::new(),
        stderr: format!(
            "bay: refused {}: {} is in the view of change {change}, which is {owner}'s, and \
             this session's actor is {me}; work in a view of your own, or take this one over \
             with `bay start {change} --adopt`\n",
            reason.code(),
            path.display(),
        ),
    })
}

/// `tool.before` on an edit tool: takes the lock of each lockable target (`crate::locks`, G336).
/// Denied, exit 2 with one line, when another session holds one (`PATH_HELD`, naming the
/// holder and the lock's age) or the remote does not answer (`REMOTE_UNREACHABLE`: unknown is
/// never free); the row in the session's work record is a G60 verdict.
fn pre_tool_lock(
    product: Product,
    input: &str,
    dir: &Path,
    value: &Value,
    targets: &[PathBuf],
) -> Result<(), Outcome> {
    let cwd = crate::session::hook_cwd(value, dir);
    let session = value["session_id"].as_str().and_then(SessionId::parse);
    let session = session.as_ref().map(SessionId::as_str);
    let refused = match crate::locks::take(&cwd, targets, session, crate::live::unix_now()) {
        Ok(()) => return Ok(()),
        Err(refused) => refused,
    };
    let (reason, detail, line) = lock_refused(refused);
    record_pre_tool(
        product,
        input,
        dir,
        serde_json::json!({
            "state": format!("blocked({})", reason.code()),
            "refused": detail,
            "verdict": deny_verdict(reason),
        }),
    );
    Err(Outcome {
        exit: 2,
        stdout: String::new(),
        stderr: format!("bay: refused {}: {line}\n", reason.code()),
    })
}

/// A lock refusal of `tool.before` as its reason, its detail and the one line the agent reads.
fn lock_refused(refused: crate::locks::Refused) -> (Reason, Value, String) {
    match refused {
        crate::locks::Refused::Held { lock, age_s } => (
            Reason::PathHeld,
            serde_json::json!({
                "reason": Reason::PathHeld.code(),
                "path": lock.path,
                "holder": lock.session,
                "actor": lock.actor,
                "held_s": age_s,
            }),
            format!(
                "{} is locked by {} (session {}) for {age_s} s; edit another path, or wait until \
                 that session's turn ends",
                lock.path,
                lock.actor,
                lock.session.as_deref().unwrap_or("unknown"),
            ),
        ),
        crate::locks::Refused::Unreachable { path, why } => {
            // One line: Git's message can run over several.
            let first = why.lines().map(str::trim).find(|line| !line.is_empty());
            let line = format!(
                "{path} is lockable and the remote did not answer ({}), so whether another \
                 session holds it is unknown; edit another path, or try again once the remote \
                 answers",
                first.unwrap_or("no answer")
            );
            (
                Reason::RemoteUnreachable,
                serde_json::json!({
                    "reason": Reason::RemoteUnreachable.code(),
                    "path": path,
                    "why": why,
                }),
                line,
            )
        }
        // The successor rule: an edit from an older base would drop main's change.
        crate::locks::Refused::Stale { path, last, base } => (
            Reason::InputChanged,
            serde_json::json!({
                "reason": Reason::InputChanged.code(),
                "path": path,
                "main_commit": last,
                "base": base,
            }),
            format!(
                "{path} is lockable and main changed it ({last}) after this work began (at \
                 {base}); bring in the newest main first (bay start <change> in a view), then \
                 edit it"
            ),
        ),
        // G1119: Git failed while bay read the successor rule; its error is told, never read
        // as stale or as current.
        crate::locks::Refused::Unread { path, why } => {
            let first = why.lines().map(str::trim).find(|line| !line.is_empty());
            let line = format!(
                "{path} is lockable and Git could not tell whether this work holds main's last \
                 change to it ({}); try the edit again, or bring in the newest main first (bay \
                 start <change> in a view)",
                first.unwrap_or("no answer")
            );
            (
                Reason::InputChanged,
                serde_json::json!({
                    "reason": Reason::InputChanged.code(),
                    "path": path,
                    "why": why,
                }),
                line,
            )
        }
    }
}

/// The first of an edit's `targets` another live session holds ([`crate::claims::held`]); else
/// the first claims file that could not be read; else none. An edit that names no target is
/// not judged here.
fn held_target(
    cwd: &Path,
    targets: &[PathBuf],
    session: Option<&str>,
    now: u64,
) -> Result<Option<crate::claims::Held>, crate::claims::Unreadable> {
    let mut unreadable = None;
    for target in targets {
        match crate::claims::held(cwd, target, session, now) {
            Ok(Some(held)) => return Ok(Some(held)),
            Ok(None) => {}
            Err(why) => {
                unreadable.get_or_insert(why);
            }
        }
    }
    unreadable.map_or(Ok(None), Err)
}

/// A `tool.before` call the later judgements allowed (`outcome`, exit 0) whose claims file could
/// not be read: allowed with a `COVERAGE_UNKNOWN` notice (G101), never silently. The
/// notice goes in `additionalContext`, beside any notice the write already had, and on stderr;
/// the session's row records it with its G60 verdict.
fn claims_unknown(
    product: Product,
    input: &str,
    dir: &Path,
    unreadable: &crate::claims::Unreadable,
    outcome: &Outcome,
) -> Outcome {
    let reason = Reason::CoverageUnknown;
    let file = unreadable.file.display().to_string();
    record_pre_tool(
        product,
        input,
        dir,
        serde_json::json!({
            "notice": {
                "reason": reason.code(),
                "path": unreadable.path,
                "claims_file": file,
                "why": unreadable.why,
            },
            "verdict": allow_verdict_with_warning(reason),
        }),
    );
    let what = unreadable
        .path
        .as_deref()
        .map_or_else(|| "this command".to_owned(), str::to_owned);
    let line = format!(
        "bay: {} for {what}: the claims file {file} {}, so bay cannot tell whether another \
         session in this tree holds what it writes; the write is allowed unchecked, and the \
         next claim replaces that file\n",
        reason.code(),
        unreadable.why,
    );
    let earlier: Value = serde_json::from_str(&outcome.stdout).unwrap_or(Value::Null);
    let context = earlier["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .map_or_else(|| line.clone(), |text| format!("{line}{text}"));
    let output = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "additionalContext": context,
        },
    });
    Outcome {
        exit: 0,
        stdout: format!("{output}\n"),
        stderr: format!("{line}{}", outcome.stderr),
    }
}

/// What `tool.before` does not judge (G306), as `bay help --json` declares it: a shell command is
/// judged only by the deny list (G39); an edit whose payload names no target is an edit to an
/// unknown path; a write against a coordination cache older than `[hooks] cache_max_age_s` is
/// allowed with `COVERAGE_UNKNOWN`.
pub const CANNOT_SEE: &[&str] = &[
    "shell writes, judged only by the deny list",
    "an edit whose payload names no target (no file_path, or a patch with no file header)",
    "writes while the coordination cache is older than [hooks] cache_max_age_s, allowed with COVERAGE_UNKNOWN",
];

/// `tool.before` on an edit tool: the write of each of its `targets` judged against the
/// coordination cache ([`judge_targets`]). An edit that names no target (a `NotebookEdit`, an
/// `apply_patch` with no file header) is an edit to an unknown path. A refusal exits 2, the
/// deny exit of the shell deny list (G39); a `COVERAGE_UNKNOWN` notice allows the write with
/// `additionalContext` and the same line on stderr, since no probe has yet shown
/// `PreToolUse` delivering that field. Both are recorded in the session's row.
fn pre_tool_write(
    product: Product,
    input: &str,
    dir: &Path,
    value: &Value,
    targets: &[PathBuf],
) -> Outcome {
    let cwd = crate::session::hook_cwd(value, dir);
    let verdict = judge_targets(&cwd, targets, SystemTime::now());
    let record = |extra: Value| record_pre_tool(product, input, dir, extra);
    match verdict {
        crate::coord::Verdict::Allow => Outcome::default(),
        crate::coord::Verdict::Refuse {
            reason,
            line,
            detail,
        } => {
            record(serde_json::json!({
                "state": format!("blocked({})", reason.code()),
                "refused": detail,
                "verdict": deny_verdict(reason),
            }));
            Outcome {
                exit: 2,
                stdout: String::new(),
                stderr: format!("{line}\n"),
            }
        }
        crate::coord::Verdict::Notice { text, detail } => {
            record(serde_json::json!({
                "notice": detail,
                "verdict": allow_verdict_with_warning(Reason::CoverageUnknown),
            }));
            let output = serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "additionalContext": text,
                },
            });
            Outcome {
                exit: 0,
                stdout: format!("{output}\n"),
                stderr: format!("{text}\n"),
            }
        }
    }
}

/// The coordination cache's verdict on writing `targets` at `now` ([`crate::coord::judge`]):
/// the first refusal of a target; else its first notice; else allowed. No target is an edit to
/// an unknown path.
fn judge_targets(cwd: &Path, targets: &[PathBuf], now: SystemTime) -> crate::coord::Verdict {
    use crate::coord::{Verdict, judge};
    if targets.is_empty() {
        return judge(cwd, None, now);
    }
    let mut notice = None;
    for target in targets {
        match judge(cwd, Some(target.as_path()), now) {
            Verdict::Allow => {}
            refused @ Verdict::Refuse { .. } => return refused,
            noticed @ Verdict::Notice { .. } => {
                notice.get_or_insert(noticed);
            }
        }
    }
    notice.unwrap_or(Verdict::Allow)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Event, Payload, Product, reads_status};

    /// G871: a read counts where the shell runs it; a loop or a wait beside it makes it a loop.
    #[test]
    fn a_status_read_is_counted_where_the_shell_runs_it_and_not_where_text_names_it() {
        // GIVEN commands that run `bay status`
        assert_eq!(reads_status("bay status --json"), Some(false));
        assert_eq!(
            reads_status("cd /r && timeout 60 bay status c1 --json | jq ."),
            Some(false)
        );
        assert_eq!(reads_status("/usr/local/bin/bay status"), Some(false));
        assert_eq!(
            reads_status("while true; do bay status c1; sleep 30; done"),
            Some(true)
        );
        assert_eq!(
            reads_status("cat <<EOF > note.md\nlater\nEOF\nbay status c1"),
            Some(false)
        );
        // WHEN the words are in quoted text or a here-document THEN nothing is read
        assert_eq!(
            reads_status(r#"git commit -m "read bay status first""#),
            None
        );
        assert_eq!(
            reads_status("echo 'until bay status says merged, sleep'"),
            None
        );
        assert_eq!(
            reads_status("cat >> state.md <<'EOF'\n- bay status c1: queued\nEOF\nsleep 5"),
            None
        );
        assert_eq!(
            reads_status("cat <<-END\n\tbay status\n\tEND\nwhile :; do :; done"),
            None
        );
        // AND a here-string opens no document
        assert_eq!(
            reads_status("grep -q x <<< \"$v\"\nbay status"),
            Some(false)
        );
        // AND a command that names no status read reads none
        assert_eq!(reads_status("bay merge c1 --wait"), None);
    }

    #[test]
    fn the_payload_names_the_event_and_the_entry_name_is_the_fallback() {
        let dir = Path::new("/nonexistent");
        let parse = |event, input| Payload::parse(Product::Claude, event, input, dir);
        let named = parse("step.end", r#"{"hook_event_name": "Stop"}"#).unwrap();
        assert_eq!(named.event, Event::Stop);
        // `session.wait` is one moment for two product events; a payload with no event name is
        // read as the first, and the payload's own name says which wait it is.
        let bare = parse("session.wait", "{}").unwrap();
        assert_eq!(bare.event, Event::Notification);
        let unprobed = parse("worktree-create", "{}").unwrap();
        assert_eq!(unprobed.event, Event::Unprobed);
        assert!(parse("turn.end", "[]").is_none());
    }

    #[test]
    fn a_session_id_that_is_not_a_file_name_is_dropped() {
        let dir = Path::new("/nonexistent");
        let payload = Payload::parse(
            Product::Claude,
            "turn.end",
            r#"{"session_id": "../x"}"#,
            dir,
        )
        .unwrap();
        assert!(payload.session.is_none());
    }

    #[test]
    fn codex_reads_only_its_recorded_events_and_its_post_tool_ends_a_step() {
        // G308, R16: Codex has no `PostToolBatch`, so its `PostToolUse` is the step's end; a
        // Claude-only event name has no behaviour.
        let dir = Path::new("/nonexistent");
        let parse = |event, input| Payload::parse(Product::Codex, event, input, dir);
        let step = parse("step.end", r#"{"hook_event_name": "PostToolUse"}"#).unwrap();
        assert!(step.ends_step());
        assert_eq!(step.state_after(), Some("working"));
        let bare = parse("step.end", "{}").unwrap();
        assert_eq!(bare.event, Event::PostToolUse);
        let claude_only = parse("step.end", r#"{"hook_event_name": "PostToolBatch"}"#).unwrap();
        assert_eq!(claude_only.event, Event::Unprobed);
        let patch = r#"{"hook_event_name": "PostToolUse", "tool_name": "apply_patch",
            "tool_input": {"command": "*** Begin Patch\n*** Add File: a.txt\n+a\n*** End Patch"}}"#;
        assert_eq!(
            parse("step.end", patch).unwrap().edited,
            vec![PathBuf::from("a.txt")]
        );
        // Claude Code's `PostToolUse` does not end a step: its `PostToolBatch` does.
        let claude = Payload::parse(
            Product::Claude,
            "step.end",
            r#"{"hook_event_name": "PostToolUse"}"#,
            dir,
        )
        .unwrap();
        assert!(!claude.ends_step());
    }
}
