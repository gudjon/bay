//! The acceptance policy, `.bay/policy.toml` at the accepted base.
//!
//! Publication is judged by the policy at the candidate's base, never the candidate's own.
//! The frozen manifest is the list of (`id`, `environment`, `definition_digest`); the
//! definition digest covers the canonical `[[check]]` entry and the Git object id, at the
//! base, of every path in its `adapter` list.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::canonical::digest;
use crate::git::Git;
use crate::inputs::InputEntry;

pub const POLICY_PATH: &str = ".bay/policy.toml";

/// The file at the root that says how each path collides: `lockable`, `bay-offload`.
pub const GITATTRIBUTES: &str = ".gitattributes";
const DEFAULT_TIMEOUT_S: u64 = 1800;

/// The `inputs` value of a check that reads commit metadata: its evidence is keyed by subject
/// commit.
pub const INPUT_COMMIT: &str = "commit";
/// The `inputs` value of a check that reads history: keyed by subject commit like
/// [`INPUT_COMMIT`], and its request carries `git`, read-only access to the repository's objects.
///
pub const INPUT_HISTORY: &str = "history";

/// Every table of the policy refuses a key it does not know (G167): a typo, or a key a newer bay
/// reads, would otherwise be a criterion nobody applies. `[[input]]` and `[profile.<name>]`
/// refuse theirs in their own types.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyFile {
    revision: u64,
    /// The repository declares that a change lands with no check:
    /// valid only with no `[[check]]`, and judged at the base like every other field.
    #[serde(default)]
    unchecked: bool,
    #[serde(default)]
    check: Vec<CheckEntry>,
    #[serde(default)]
    quarantine: Vec<Quarantine>,
    /// The named inputs' providers.
    #[serde(default)]
    input: Vec<InputEntry>,
    /// The completion profiles: `[profile.<name>] require = [...]`.
    #[serde(default)]
    profile: BTreeMap<String, crate::completion::ProfileEntry>,
    /// The site's own completion dimensions (G150): `[[dimension]] name, kind, producers`.
    #[serde(default)]
    dimension: Vec<crate::completion::SiteDimension>,
    /// What the policy asks of the acting agent (G152).
    #[serde(default)]
    agent: AgentPolicy,
    /// The `[policy]` table (N-21): what a key registry signs.
    #[serde(default)]
    policy: PolicyTable,
    /// The `[limits]` table: how big one change may be.
    #[serde(default)]
    limits: crate::limits::Limits,
    /// The `[locks]` table 0.5.0 removed: read only to name its new home.
    #[serde(default)]
    locks: Option<toml::Value>,
    /// The `[assets]` table: how long the store keeps generated files.
    #[serde(default)]
    assets: crate::assets::AssetsPolicy,
    /// The `[talk]` table (decided 2026-10-25, the talk uplift).
    #[serde(default)]
    talk: TalkPolicy,
    /// S9 part B: the `[[access]]` rules, who may change which paths.
    #[serde(default)]
    access: Vec<AccessRule>,
}

/// The `[talk]` table: talk is off unless the policy on main says
/// `enabled = true`. Off, `bay talk` refuses, an accept writes nothing and a bay host refuses
/// talk refs. The other keys narrow it, each only when it names something: `kinds` (talk kinds;
/// any other value is `POLICY_INVALID`), `senders` and `recipients` (actor names), `max_round`
/// (the most recipients of one fan-out) and `wake = false` (talks arrive, nothing is woken).
/// `follow_up_s` is how long a talk sent with no `--follow-up` is owed a reply,
/// [`crate::talk::BAY_TALK_FOLLOW_UP_S`] when unnamed; 0, a reply owed at once, is
/// `POLICY_INVALID`. `home` is the repository the talks live in, when it is another one (G1318).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TalkPolicy {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub senders: Vec<String>,
    #[serde(default)]
    pub recipients: Vec<String>,
    #[serde(default)]
    pub max_round: Option<u32>,
    #[serde(default)]
    pub wake: Option<bool>,
    #[serde(default)]
    pub follow_up_s: Option<u64>,
    /// G1318: the repository the talks live in, a URL ([`crate::talk::home`]).
    #[serde(default)]
    pub home: Option<String>,
    /// G564: why main's policy is `POLICY_INVALID`, when no earlier valid policy judges talk.
    #[serde(skip)]
    pub invalid: Option<String>,
}

impl TalkPolicy {
    /// How long a talk sent with no `--follow-up` is owed a reply, in seconds.
    #[must_use]
    pub fn follow_up_s(&self) -> u64 {
        self.follow_up_s
            .unwrap_or(crate::talk::BAY_TALK_FOLLOW_UP_S)
    }

    /// How `bay status --all` names it: whether talk is on, the kinds it allows (every kind when
    /// the policy names none), and whether the policy states `enabled` at all.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let kinds: Vec<&str> = if self.kinds.is_empty() {
            crate::talk::KIND_NAMES.to_vec()
        } else {
            self.kinds.iter().map(String::as_str).collect()
        };
        serde_json::json!({
            "enabled": self.on(),
            "stated": self.enabled.is_some(),
            "kinds": kinds,
            "policy_invalid": self.invalid,
        })
    }

    /// Whether git can take `home` as a URL, when it is given.
    fn home_is_a_url(&self) -> Result<(), String> {
        let bad = |home: &String| {
            home.trim().is_empty() || home.starts_with('-') || home.chars().any(char::is_control)
        };
        if self.home.as_ref().is_some_and(bad) {
            return Err("[talk] home is not a URL: name the repository the talks live in, or leave the key out".to_owned());
        }
        Ok(())
    }

    /// Whether talk is on: only `enabled = true` turns it on.
    #[must_use]
    pub fn on(&self) -> bool {
        self.enabled == Some(true)
    }

    /// Why this table refuses a talk with `body`, if it does: talk is off, or the table names
    /// kinds, senders or recipients and not the body's.
    #[must_use]
    pub fn refusal(&self, body: &Value) -> Option<String> {
        if !self.on() {
            return Some(self.invalid.as_ref().map_or_else(
                || format!(
                    "talk is off in this repository: the policy on main ({POLICY_PATH}) does not say `[talk] enabled = true`"
                ),
                |why| format!(
                    "talk is off in this repository: the policy on main ({POLICY_PATH}) is POLICY_INVALID, and no earlier policy on main is valid: {why}"
                ),
            ));
        }
        [
            ("kinds", &self.kinds, &body["kind"]),
            ("senders", &self.senders, &body["from"]["name"]),
            ("recipients", &self.recipients, &body["who"]),
        ]
        .into_iter()
        .find(|(_, names, value)| {
            !names.is_empty() && !names.iter().any(|name| value.as_str() == Some(name))
        })
        .map(|(key, names, value)| {
            format!("the policy on main allows only `[talk] {key} = {names:?}`, not {value}")
        })
    }

    /// Whether a talk that arrives may wake its recipient: not under `wake = false`.
    #[must_use]
    pub fn wakes(&self) -> bool {
        self.wake != Some(false)
    }
}

/// The `[talk]` table of the policy at `commit`. No policy, or one that does not parse, is
/// talk off: unknown never turns talk on.
///
/// # Errors
///
/// A git fault.
pub fn talk_at(git: &Git, commit: &str) -> Result<TalkPolicy, String> {
    match load_at(git, commit) {
        Ok(policy) => Ok(policy.map(|policy| policy.talk).unwrap_or_default()),
        Err(LoadError::Git(why)) => Err(why),
        // G564 (seen 2026-10-29: a policy that broke a rule turned talk
        // off, and the refusal said only that it did not say `enabled = true`): a broken policy
        // judges talk as it judges a merge, by the last valid policy on main (B2); with none,
        // talk is off and its refusal names the fault.
        Err(LoadError::Invalid(why)) => Ok(last_valid_at(git, commit).map_or_else(
            || TalkPolicy {
                invalid: Some(why),
                ..TalkPolicy::default()
            },
            |(_, policy)| policy.talk,
        )),
    }
}

/// B2: the newest commit on `commit`'s first-parent line that changes `.bay/` and whose policy
/// loads, and that policy; `None` when none of the last 50 such commits has a valid one.
#[must_use]
pub fn last_valid_at(git: &Git, commit: &str) -> Option<(String, Policy)> {
    let listed = git
        .run(&[
            "rev-list",
            "--first-parent",
            "-n",
            "50",
            commit,
            "--",
            ".bay/",
        ])
        .ok()?;
    listed
        .lines()
        .find_map(|commit| match load_at(git, commit) {
            Ok(Some(policy)) => Some((commit.to_owned(), policy)),
            _ => None,
        })
}

/// The `[policy]` table: `signing = "all"` (the default) or `"approvals"` (N-21). Any other value
/// does not parse, so the policy is `POLICY_INVALID`. `reuse_unsigned = true` (G318) lets
/// evidence reuse and batching run on evidence that counts unsigned; off by default.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyTable {
    #[serde(default)]
    signing: Signing,
    #[serde(default)]
    reuse_unsigned: bool,
}

/// What a key registry signs (N-21, `[policy] signing`), judged at the accepted base like every
/// policy key, so a candidate never switches the mode of its own landing. It applies only where
/// a registry exists: without one nothing is signed and no approval counts, whatever it says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Signing {
    /// Every landing, request, chain and evidence record is signed by an enrolled key.
    #[default]
    All,
    /// Only `approval` records are signed, by a key of the registry's approver file (G245).
    /// Landings, requests, chains and every other record run as with no registry: unsigned, and
    /// they count unsigned. For a small team with no executor host.
    Approvals,
}

/// S9 part B: one `[[access]]` rule. Only a name in `writers` changes a path `paths` covers
/// (globs read as `when_paths` reads them, a `!` excluding). A path no rule covers is open, and
/// a path several rules cover takes a writer of each. Valid only with `[policy] signing = "all"`:
/// with a key registry an Agent key signs each change's chain, so the host hook knows who wrote
/// it. With no registry the runner and `bay start` judge the actor the change names, which stops
/// a mistake but not a lie. Like a profile, it is in no digest: it says who may write, not what a
/// check computes.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRule {
    pub paths: Vec<String>,
    pub writers: Vec<String>,
}

/// S9 part B: a path an actor may not change, and the first rule that covers it without naming
/// that actor: what the `PATH_NOT_WRITABLE` refusal names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unwritable {
    pub path: String,
    /// The rule's place in the policy's `[[access]]` list, from 1.
    pub rule: usize,
    pub globs: Vec<String>,
    pub writers: Vec<String>,
}

impl Unwritable {
    fn new(path: &str, (rule, entry): (usize, &AccessRule)) -> Self {
        Self {
            path: path.to_owned(),
            rule,
            globs: entry.paths.clone(),
            writers: entry.writers.clone(),
        }
    }

    /// The refusal's detail: the path, the rule (its place and its globs), its writers and the
    /// actor it refused.
    #[must_use]
    pub fn detail(&self, actor: &str) -> Value {
        json!({
            "path": self.path,
            "rule": {"index": self.rule, "paths": self.globs},
            "writers": self.writers,
            "actor": actor,
            "policy": POLICY_PATH,
        })
    }
}

impl Signing {
    /// The value as the policy and results name it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Approvals => "approvals",
        }
    }
}

/// The `[policy] signing` mode of the policy at `commit` (N-21), judged at the base like every
/// other policy key: [`load_at`]'s, read once per process with the rest of the policy. No
/// policy is [`Signing::All`]. An invalid policy keeps the mode its text states
/// ([`signing_stated_at`]): it lands nothing, and its refusal is `POLICY_INVALID`, never a
/// missing key.
///
/// # Errors
///
/// A git fault, or a policy file the tree names whose blob cannot be read (G104b).
pub fn signing_at(git: &Git, commit: &str) -> Result<Signing, String> {
    match load_at(git, commit) {
        Ok(policy) => Ok(policy.map_or(Signing::All, |policy| policy.signing)),
        Err(LoadError::Git(why)) => Err(why),
        Err(LoadError::Invalid(_)) => signing_stated_at(git, commit),
    }
}

/// The `[policy] signing` mode the policy text at `commit` states, with no other part of the
/// policy judged: for a reader of many commits, such as each landing's parent (N-21). Only
/// `signing = "approvals"` is [`Signing::Approvals`]: no policy, no key, another value or a text
/// that does not parse is [`Signing::All`], so unknown never weakens signing.
///
/// # Errors
///
/// A git fault, or a policy file the tree names whose blob cannot be read (G104b).
pub fn signing_stated_at(git: &Git, commit: &str) -> Result<Signing, String> {
    crate::memo::at(SIGNING, git, commit, signing_kept, || {
        match git.file_at(commit, POLICY_PATH) {
            Ok(Some(text)) => (Ok(signing_in(&text)), true),
            Ok(None) => (Ok(Signing::All), false),
            Err(error) => (Err(error.message()), false),
        }
    })
    .0
}

/// The memo kind of [`signing_stated_at`].
const SIGNING: &str = "signing";

/// Whether a signing read is kept for the process: only when the file was there, as no policy
/// may be a commit not fetched yet.
fn signing_kept((read, present): &(Result<Signing, String>, bool)) -> bool {
    read.is_ok() && *present
}

/// [`signing_stated_at`] of each of `commits`, in their order. One `cat-file --batch-check`
/// names each commit's policy file and one `cat-file --batch` reads each distinct file once, so
/// a text many commits hold is parsed once (seen 2026-10-31: a status read the 58 KB
/// policy at each of 49 landings' parents apart, about 2 s). A commit with no policy file, or
/// one the batch cannot read, is read alone. G1247: a batched answer is not kept per commit: a
/// batch of hundreds would fill the process's memo ([`crate::memo`]), which then starts over
/// and drops the registry, policy and config loads it kept.
#[must_use]
pub fn signing_stated_many(git: &Git, commits: &[String]) -> Vec<Result<Signing, String>> {
    let one_by_one = || {
        commits
            .iter()
            .map(|commit| signing_stated_at(git, commit))
            .collect()
    };
    if commits.len() < 2 {
        return one_by_one();
    }
    let files: Vec<String> = commits
        .iter()
        .map(|commit| format!("{commit}:{POLICY_PATH}"))
        .collect();
    let Ok(blobs) = git.object_ids(&files) else {
        return one_by_one();
    };
    let distinct: Vec<String> = blobs
        .iter()
        .flatten()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let Ok(texts) = git.objects(&distinct) else {
        return one_by_one();
    };
    let stated: HashMap<&str, Signing> = distinct
        .iter()
        .zip(texts)
        .filter_map(|(blob, text)| {
            let text = String::from_utf8(text?).ok()?;
            Some((blob.as_str(), signing_in(&text)))
        })
        .collect();
    commits
        .iter()
        .zip(&blobs)
        .map(
            |(commit, blob)| match blob.as_deref().and_then(|blob| stated.get(blob)) {
                Some(&signing) => Ok(signing),
                None => signing_stated_at(git, commit),
            },
        )
        .collect()
}

/// The mode policy text `text` states: [`Signing::Approvals`] only for `[policy] signing =
/// "approvals"`.
fn signing_in(text: &str) -> Signing {
    let approvals = toml::from_str::<toml::Table>(text).is_ok_and(|table| {
        table
            .get("policy")
            .and_then(|policy| policy.get("signing"))
            .and_then(toml::Value::as_str)
            == Some(Signing::Approvals.name())
    });
    if approvals {
        Signing::Approvals
    } else {
        Signing::All
    }
}

/// The `[agent]` table: `require_actor = true` makes `bay start` refuse `ACTOR_UNNAMED` while
/// the actor's name comes from a default (G152). `require_actor_proof = true` makes `bay merge`
/// refuse `ACTOR_UNPROVEN` while the agent key cannot prove which actor signs: several actors
/// run sessions under this OS account, which can read a file-based agent key (G243b).
/// `max_live_changes = N` makes `bay start` refuse `WIP_LIMIT` while the actor already holds N
/// live changes, a lane change among them (G264). `question_wait_s = N` has a
/// question tool's hook wait up to N seconds, at most [`MAX_QUESTION_WAIT_S`], for a person's
/// signed answer on the question's talk. None refuses or waits by default.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPolicy {
    #[serde(default)]
    pub require_actor: bool,
    #[serde(default)]
    pub require_actor_proof: bool,
    #[serde(default)]
    pub max_live_changes: Option<u64>,
    #[serde(default)]
    pub question_wait_s: Option<u64>,
}

/// The longest a question tool's hook waits for an answer (decided 2026-10-25, ~90 s):
/// while it waits, the person at the terminal sees only that a hook runs.
pub const MAX_QUESTION_WAIT_S: u64 = 90;

/// One check set aside for a stated time: while the entry is in the
/// policy at the base, the check is not in the frozen manifest and is reported as a coverage
/// gap. An end never changes a judgement by itself: the fixing change removes the entry.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Quarantine {
    pub id: String,
    pub environment: String,
    pub reason: String,
    /// A date (`YYYY-MM-DD`), or the `Change-Id` whose landing ends it.
    pub end: String,
    /// Who answers for the quarantine until it ends: shown by `bay status` and `bay doctor`, so
    /// a set-aside check has a name beside it. Absent on entries written before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// The date (`YYYY-MM-DD`) the check was set aside, from which `bay status` counts its age.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
}

impl Quarantine {
    /// Whether the quarantine is past its end date on `today` (`YYYY-MM-DD`): it stays in
    /// force and is shown as overdue. An end that names a change is never overdue by date.
    #[must_use]
    pub fn overdue(&self, today: &str) -> bool {
        is_date(&self.end) && self.end.as_str() < today
    }

    /// Whole days from `since` to `today` (both `YYYY-MM-DD`); `None` without a `since`.
    #[must_use]
    pub fn age_days(&self, today: &str) -> Option<i64> {
        days_between(self.since.as_deref()?, today)
    }

    fn sets_aside(&self, entry: &CheckEntry) -> bool {
        self.id == entry.id && self.environment == entry.environment
    }
}

/// Whole days from date `from` to date `to` (`YYYY-MM-DD`), negative when `to` is earlier.
fn days_between(from: &str, to: &str) -> Option<i64> {
    let day = |date: &str| {
        let secs = crate::clock::unix_of(&format!("{date}T00:00:00Z"))?;
        i64::try_from(secs / 86_400).ok()
    };
    Some(day(to)? - day(from)?)
}

// Each bool is its own policy key, read from TOML; an enum would not read as one.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckEntry {
    pub id: String,
    pub environment: String,
    /// What answers the check (G245): `check`, the default, a run of `command` whose record bay
    /// writes; `approval`, a person's signed `approval` record for the exact candidate tree,
    /// never run. Judged at the base; `approval` enters the definition digest, and the default
    /// is left out of the canonical entry (the G26 vector).
    #[serde(default, skip_serializing_if = "CheckKind::is_check")]
    pub kind: CheckKind,
    /// Required of a `check`, refused on an `approval`. Left out of the canonical entry when
    /// empty, which only an approval's is, so a run check keeps its digest.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// Required of a `check` (its command is in it), refused on an `approval`; left out of the
    /// canonical entry when empty, like `command`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adapter: Vec<String>,
    /// Required of a `check`, no default: the minimum number of tests the check must collect.
    /// Refused on an `approval`, which collects none. Read through [`CheckEntry::minimum`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_minimum: Option<u64>,
    #[serde(default = "default_timeout")]
    pub timeout_s: u64,
    /// Declared inputs beyond the tree. `commit` keys the check's evidence by subject commit
    /// it reads commit metadata, so a result for one commit never stands for another
    /// with the same tree. `history` keys it the same way and also gives the check read-only
    /// access to the repository's objects through the request's `git`: a
    /// verdict that judges history is no function of the tree alone. A check whose verdict
    /// reads the request's `base`, `change` or `messages` declares one of the two. Omitted from
    /// the definition digest when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    /// The content-addressed fixtures the check reads, each `<name>@sha256:<64 hex>`:
    /// their own key, so a changed fixture digest is a changed definition and
    /// evidence made with the old one is never reused (G7). Omitted from the definition digest
    /// when empty, like `inputs`, so a policy without it keeps its digest (the G26 vector).
    /// The digest is the policy's claim: bay passes it to the adapter as `requires.fixtures`
    /// and copies it into the record's `inputs`, but never reads the fixture, so the adapter
    /// must read only that content.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixtures: Vec<String>,
    /// Absolute directories: the check's `PATH`. Absent, it takes its stated
    /// default, [`DEFAULT_PATH`], so the search path is always one the policy names, but for one
    /// box fact: on macOS the developer tools' `bin` goes just ahead of `/usr/bin`, whose shims
    /// cannot start them in the sandbox ([`crate::check::Sandbox::tools`]). Always present in the
    /// definition digest.
    #[serde(default = "default_path")]
    pub path: Vec<String>,
    /// The only variables passed from the executor's environment, by name. The names enter
    /// the definition digest; their values never do, so the digest never pins a secret.
    #[serde(default)]
    pub env: Vec<String>,
    /// The only paths of the candidate's tree the check sees, each a file or a directory
    /// ending in `/`, matched as an `adapter` entry is: the rest of the tree is absent from
    /// its materialization. Absent, the check gets the whole tree. With `materialize =
    /// "changed"`, the check sees these paths and the candidate's changed paths. A field of the
    /// entry, so it is judged at the base and enters the definition digest; left out of the
    /// canonical entry when absent, so a policy without it keeps its digest (the G26 vector).
    /// An empty list makes the policy invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    /// N-18: what of the candidate's tree is materialized for the check. Absent, the whole
    /// tree (or its `paths`). `"changed"`: only the paths the candidate's diff against its base
    /// changes (the request's `changed_paths`; a deleted path is simply absent), together with
    /// the entry's `paths` when it lists them, and the request says `"materialized":
    /// "changed"`. What such a check sees depends on the base as well as the tree, so its
    /// evidence is keyed by the base's tree as well ([`CheckEntry::key`]): the two trees fix
    /// the diff, so a record never answers another changed set. Refused with `footprint =
    /// true`, which carries a record onto another changed set, and on an approval. Judged at the base; `"changed"` enters the
    /// definition digest, and absent is left out of the canonical entry (the G26 vector).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialize: Option<Materialize>,
    /// The bound on materializing the candidate and the adapter for this check, in seconds,
    /// apart from the bound on one Git call: exceeding it is `infra_failure` that names it,
    /// never a pass. Left out of the canonical entry at its default, so a policy without it
    /// keeps its digest; any other value enters the definition digest.
    #[serde(default, skip_serializing_if = "MaterializeTimeout::is_default")]
    pub materialize_timeout_s: MaterializeTimeout,
    /// Whether the check may use the network (G62): all that its machine reaches, the local
    /// network too (G1360). Denied by default: the check runs in a
    /// network namespace of its own. A field of the entry, so it is judged at the base and a
    /// candidate cannot grant itself the network; `true` enters the definition digest, and the
    /// default is left out of the canonical entry, so a policy without it keeps its digest.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network: bool,
    /// When the check runs (G91): `pre`, the default, before publication and required for it;
    /// `post`, after publication, never blocking it and shown pending for the landed commit
    /// until a record for its tree arrives. Judged at the base; `post` enters the definition
    /// digest, and the default is left out of the canonical entry (the G26 vector).
    #[serde(default, skip_serializing_if = "Stage::is_pre")]
    pub stage: Stage,
    /// Globs over the candidate's changed paths (G146): the check is required only when the
    /// candidate's own diff against its base changes a path one of them matches, never by the
    /// paths the change declared. G500: a glob that starts with `!` excludes the paths it
    /// matches, read in order as `.gitignore` reads it: the last glob that matches a path
    /// decides ([`globs_match`]), so `["**/AGENTS.md", "!notes/**"]` is every `AGENTS.md`
    /// outside `notes/`, and a later include takes a path back. Judged at the base and in the
    /// definition digest, so a candidate cannot narrow it for itself; left out of the canonical
    /// entry when absent. An empty list, or one that starts with an exclusion, makes the policy
    /// invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_paths: Option<Vec<String>>,
    /// G566: the `when_paths` a post run or a bisect step set aside to run the check on any
    /// landing (`crate::bisect` `alone`), whose history the check still reads
    /// ([`CheckEntry::history_globs`]). Never read from a policy, never in the definition digest.
    #[serde(skip)]
    pub history_paths: Option<Vec<String>>,
    /// The producers whose records answer this check (G163): a record from any
    /// other producer is reported `unlisted_producer` and does not count for it. Absent, any
    /// producer answers. Judged at the base and in the definition digest, so a candidate that
    /// edits the list is a policy change checked twice and never widens it for itself (G26);
    /// left out of the canonical entry when absent. An empty list makes the policy invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producers: Option<Vec<String>>,
    /// NEW-10 (`crate::throughput`): the check's verdict depends on nothing but the content of
    /// its read set ([`CheckEntry::read_set`]) in the candidate's tree and in its base's, so a
    /// record of it holds for a later candidate whose read set is the same, byte for byte, and
    /// is carried onto it. An opt-in: a check that reads outside its `when_paths` would be
    /// carried onto a tree it never judged. Judged at the base; `true` enters the definition
    /// digest, and the default is left out of the canonical entry (the G26 vector). It needs
    /// `paths` or `when_paths`.
    ///
    /// `footprint = "observed"` (items 1 and 2): bay records what the
    /// check read and listed in its tree ([`crate::check::observe`]), and that observed read
    /// set is the record's footprint. No `paths` is needed. A lookup that found nothing is not
    /// seen, so a name added beside a read file, or in a directory above one, breaks the record
    /// too (G1207).
    #[serde(default, skip_serializing_if = "FootprintMode::is_off")]
    pub footprint: FootprintMode,
    /// G292: whether an approval check's record also answers a later candidate of the same
    /// change whose `when_paths` content, in its tree and in its base's, is byte for byte the
    /// approved candidate's ([`CheckEntry::carries`], `crate::throughput::carried_approvals`).
    /// A person approves the change to the gated files, so an unrelated landing does not ask
    /// them again. Absent, an approval check carries; `carry = false` asks an approval of every
    /// candidate. Only an approval check names it. Judged at the base; it enters the definition
    /// digest only when set, and absent is left out of the canonical entry (the G26 vector).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carry: Option<bool>,
    /// S9: whether an approval check skips a changed path whose change touches only comments
    /// and spaces ([`crate::comments::same_logic`]): such a path does not wake it
    /// ([`Policy::judging`]), and such a change does not set its approval aside (G292,
    /// `crate::throughput::carried_approvals`). Every other change wakes it. Only an approval
    /// check names it: a check bay runs can read comments (a linter, a doc test). Judged at the
    /// base; it enters the definition digest only when set, and absent is left out of the
    /// canonical entry (the G26 vector).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logic_only: Option<bool>,
    /// How many times the executor runs the check again on the identical tree after a
    /// `product_failure`, at most [`MAX_RETRY_ON_FAILURE`]; 0, the default, runs it once. Only a
    /// `product_failure` is run again: an `unknown` or `infra_failure` is no answer and never
    /// cancels a pass, so a rerun could not tell a flake from it. Every run is a
    /// record on the tree, so a failure and a later pass combine to `flaky`, never `pass`.
    /// Judged at the base and in the definition digest; left out of the canonical entry at 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retry_on_failure: u32,
    /// Fail fast (seen 2026-10-25: half the night's refusals failed a seconds-long
    /// check but paid for every slow one): a check with `first = true` runs before every other
    /// check of the run, and a failure there ends the run, so no slow check starts. It orders
    /// the run and changes nothing a check computes, so it is in no digest.
    #[serde(default, skip_serializing)]
    pub first: bool,
    /// G1133 (seen 2026-12-11: a promotion waited about 2 h on a post check that one
    /// box runs once per 2 h, as `bay status --green-tip` waited for its answer on each landing):
    /// a post check with `every_s` runs on main's tip at most once per `every_s` seconds,
    /// counted from the landing time of the landing it last answered on (`crate::bisect`), and
    /// a landing that landed less than `every_s` after that landing is judged by that answer
    /// ([`crate::red::green_tip`]). A red check runs on each new tip as before, so a fix clears
    /// it. Only a post check names it, above 0. It times the runs and changes nothing a check
    /// computes, so it is in no digest.
    #[serde(default, skip_serializing)]
    pub every_s: Option<u64>,
    /// G1145 (a fleet ask, 2026-12-11: a check of the wording of records is its owner's to fix,
    /// and no reason to hold the other changes on its paths): with `holds = false`, a red of this
    /// post check is told to its owner and shown by `bay status`, as every red is, and holds no
    /// change: no change on its paths runs it before the merge ([`crate::red::holding`]), and
    /// no runner undoes its culprit (`crate::red_undo`). Absent, or `true`, its red holds them.
    /// Only a post check names it. It decides what a red does and changes nothing a check
    /// computes, so it is in no digest.
    #[serde(default, skip_serializing)]
    pub holds: Option<bool>,
    /// Whether a `flaky` verdict of this check (a pass and a `product_failure` on one tree) lets
    /// the landing proceed. False, the default, refuses it `CHECK_FLAKY`. A flaky landing is
    /// named in the land result's `coverage_gaps` with every run, never as a plain pass. Judged
    /// at the base and in the definition digest; left out of the canonical entry when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_flaky: bool,
    /// N-3: what a failing unit is judged against. Absent, the check passes only when every unit
    /// of its result passes (whole-green). `"base"`: a unit that fails on the candidate fails the
    /// check only when the same unit (by `id`) passed on the base, or the base has no such unit;
    /// a unit that fails on both is pre-existing, and the landing names it under `coverage_gaps`
    /// as a `baseline_failures` entry, never as a pass. The base's result comes from its own
    /// record of this check under the same manifest, or from one run of the check on the base,
    /// recorded as the base's. A base run that is `unknown` or `infra_failure` makes the
    /// candidate's run `unknown`. bay cannot know before a run whether a result reports units;
    /// a result without units has nothing to compare, so every failure in it is new. Judged at
    /// the base; `"base"` enters the definition digest, and absent is left out of the canonical
    /// entry (the G26 vector). Its one value is `"base"`; any other is `POLICY_INVALID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Baseline>,
    /// N-9: whether a person may waive this check on one candidate. With `waivable = true`, an
    /// enrolled approver's signed `waiver` record (`bay approve <change> --waive <check> --why
    /// <text>`) about the exact candidate commit, with a reason, lets the check through when
    /// its own records do not pass ([`Policy::waiver`]). A waiver is never a pass: the landing
    /// names it under `coverage_gaps` with the check's real verdict. Refused on an approval
    /// check, where a person's approval is the answer. Judged at the base; `true` enters the
    /// definition digest, and the default is left out of the canonical entry (the G26 vector).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waivable: bool,
    /// S5: whether a run may reuse groups of units that passed on an earlier tree.
    /// `"units"`: the adapter sends a key for each group of units (`unit_keys`), and bay offers
    /// the next run each group whose every unit passed in the newest record of this check on the
    /// base, with its key. A group the adapter reports in `reused` is not run: its units are
    /// copied from that record. The adapter vouches that a key covers everything its units read.
    /// Judged at the base; `"units"` enters the definition digest, and absent is left out of the
    /// canonical entry (the G26 vector). Its one value is `"units"`; any other is `POLICY_INVALID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reuse: Option<Reuse>,
}

/// A check's `reuse` (S5): what a run may take from an earlier record of the check.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Reuse {
    /// Groups of units whose key the adapter gave, passed in the base's record.
    Units,
}

/// A check's `baseline` (N-3): what a failing unit is compared with.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Baseline {
    /// The same check's result on the trunk commit the candidate was merged onto.
    Base,
}

/// A check's `materialize` (N-18): what of the candidate's tree its run gets.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Materialize {
    /// Only the paths the candidate changes against its base, and the entry's `paths`.
    Changed,
}

/// The most reruns a `[[check]]` may ask for with `retry_on_failure`: a check that fails every
/// run is run this many times more, so the bound keeps a typo from holding the executor.
pub const MAX_RETRY_ON_FAILURE: u32 = 5;

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// A check's `kind` (G245).
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CheckKind {
    /// Bay runs the check's command and writes its record.
    #[default]
    Check,
    /// A person answers: an enrolled approver's signed `approval` record for the candidate tree.
    Approval,
}

impl CheckKind {
    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn is_check(&self) -> bool {
        *self == Self::Check
    }

    /// The evidence record kind that answers a check of this kind.
    #[must_use]
    pub const fn record_kind(self) -> &'static str {
        match self {
            Self::Check => crate::evidence::KIND_CHECK,
            Self::Approval => crate::evidence::KIND_APPROVAL,
        }
    }
}

/// A check's `stage` (G91).
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    #[default]
    Pre,
    Post,
}

impl Stage {
    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn is_pre(&self) -> bool {
        *self == Self::Pre
    }
}

impl CheckEntry {
    /// G1145: whether a red of this post check holds the changes on its paths: false only when
    /// it says `holds = false`.
    #[must_use]
    pub fn holds_changes(&self) -> bool {
        self.holds != Some(false)
    }

    /// The minimum number of tests the check must collect: its `expected_minimum`, which a valid
    /// run check always states; zero for an approval, which runs nothing.
    #[must_use]
    pub fn minimum(&self) -> u64 {
        self.expected_minimum.unwrap_or(0)
    }

    /// Whether the check's evidence is keyed by subject commit: it declares the input `commit`
    /// or `history`, so its verdict reads more than the tree, and a result for one commit never
    /// stands for another with the same tree.
    #[must_use]
    pub fn commit_keyed(&self) -> bool {
        self.inputs
            .iter()
            .any(|input| input == INPUT_COMMIT || input == INPUT_HISTORY)
    }

    /// Whether a record of the check answers every candidate with its tree: it is keyed by
    /// neither its commit ([`CheckEntry::commit_keyed`]) nor its base (a changed-only check).
    #[must_use]
    pub fn tree_keyed(&self) -> bool {
        !self.commit_keyed() && !self.changed_only()
    }

    /// What a record of the check must be about besides its tree to answer a candidate
    /// `commit` judged against a base whose tree is `base_tree`: the commit, for a check keyed
    /// by its commit; the base's tree, for a pre-merge changed-only check (N-18), since the two
    /// trees fix the diff it sees, and a batch tip, judged at the batch's base over the batch's
    /// whole diff, has the tree and base tree its batch run had; else the tree alone. A post
    /// check runs on main's own commit, so a changed-only one is keyed by that commit, as one
    /// is where its base's tree is not known (`None`).
    #[must_use]
    pub fn key<'a>(
        &self,
        (commit, base_tree): (&'a str, Option<&'a str>),
    ) -> crate::evidence::Key<'a> {
        use crate::evidence::Key;
        if self.commit_keyed() {
            return Key::Commit(commit);
        }
        if !self.changed_only() {
            return Key::Tree;
        }
        match base_tree {
            Some(base_tree) if self.stage != Stage::Post => Key::Base(base_tree),
            _ => Key::Commit(commit),
        }
    }

    /// Whether the check sees only the candidate's changed paths and its `paths`
    /// (`materialize = "changed"`, N-18).
    #[must_use]
    pub fn changed_only(&self) -> bool {
        self.materialize == Some(Materialize::Changed)
    }

    /// What of the candidate's tree a run of the check gets, for a candidate whose diff
    /// against its base changes `changed`: `None` for the whole tree, else the paths its
    /// materialization keeps. A changed-only check (N-18) keeps `changed` and its `paths`,
    /// sorted and once each; any other keeps its `paths`, or the whole tree without them.
    #[must_use]
    pub fn materialized(&self, changed: &[String]) -> Option<Vec<String>> {
        if !self.changed_only() {
            return self.paths.clone();
        }
        let mut kept: Vec<String> = changed
            .iter()
            .chain(self.paths.iter().flatten())
            .cloned()
            .collect();
        kept.sort();
        kept.dedup();
        Some(kept)
    }

    /// Whether the check reads history: it declares the input `history`, so its request
    /// carries `git`, read-only access to the repository's objects.
    #[must_use]
    pub fn reads_history(&self) -> bool {
        self.inputs.iter().any(|input| input == INPUT_HISTORY)
    }

    /// G566: the globs whose history a check that reads history fetches into a partial clone
    /// before it runs: its `when_paths`, or those a post run set aside.
    #[must_use]
    pub fn history_globs(&self) -> Option<&[String]> {
        self.when_paths.as_deref().or(self.history_paths.as_deref())
    }

    /// Whether a person answers the check rather than a run (G245).
    #[must_use]
    pub fn is_approval(&self) -> bool {
        self.kind == CheckKind::Approval
    }

    /// Whether `changed`, the paths the candidate's diff against its base changes, wakes this
    /// check (G146): always without `when_paths`, else when the list matches one of them
    /// ([`globs_match`], G500: a path it excludes wakes nothing).
    #[must_use]
    pub fn wakes(&self, changed: &[String]) -> bool {
        self.when_paths
            .as_ref()
            .is_none_or(|globs| changed.iter().any(|path| globs_match(globs, path)))
    }

    /// G641: a file at or under `declared` that wakes this check, or `None` when no file there
    /// can. It reads the globs, never the tree. It tries an example of each glob, so an exclusion
    /// is read as the check reads it; an exclusion aimed at exactly the example's name could
    /// hide a file, which then waits for the check though the start said it would not.
    #[must_use]
    pub fn can_wake(&self, declared: &DeclaredPath) -> Option<String> {
        let Some(globs) = &self.when_paths else {
            return Some(declared.shown());
        };
        if declared.is_file {
            return globs_match(globs, &declared.path).then(|| declared.path.clone());
        }
        let top = declared.path.trim_end_matches('/');
        let parts: Vec<&str> = top.split('/').filter(|part| !part.is_empty()).collect();
        globs
            .iter()
            .filter(|glob| !glob.starts_with('!'))
            .flat_map(|glob| glob_examples(glob, &parts))
            .find(|example| {
                globs_match(globs, example)
                    && (!declared.path.ends_with('/') || example.len() > top.len())
            })
    }

    /// The paths of `changed` this check's `when_paths` match, in their order; every one of
    /// them without `when_paths`. What a person approves (G280).
    #[must_use]
    pub fn woken_paths(&self, changed: &[String]) -> Vec<String> {
        changed
            .iter()
            .filter(|path| {
                self.when_paths
                    .as_ref()
                    .is_none_or(|globs| globs_match(globs, path))
            })
            .cloned()
            .collect()
    }

    /// G292: whether this is an approval check whose record carries onto a later candidate of
    /// the same change with the same `when_paths` content: every approval check but one that
    /// says `carry = false`.
    #[must_use]
    pub fn carries(&self) -> bool {
        self.is_approval() && self.carry != Some(false)
    }

    /// S9: whether this is an approval check that a comment-only change does not wake: one that
    /// says `logic_only = true`.
    #[must_use]
    pub fn is_logic_only(&self) -> bool {
        self.is_approval() && self.logic_only == Some(true)
    }

    /// NEW-10: what a check with `footprint = true` reads, its verdict's whole input besides
    /// its definition: its `paths` (the only part of the tree its materialization holds) when it
    /// has them, else its `when_paths`. `None` for a check without `footprint = true`. G292: an
    /// approval check that carries reads its `when_paths`; one with `carry = false` reads none.
    #[must_use]
    pub fn read_set(&self) -> Option<&[String]> {
        // G292: an approval check that carries reads its `when_paths`: what a person approves.
        if self.is_approval() {
            return if self.carries() {
                self.when_paths.as_deref()
            } else {
                None
            };
        }
        if self.footprint != FootprintMode::Declared {
            return None;
        }
        self.paths.as_deref().or(self.when_paths.as_deref())
    }
}

/// A required check that a candidate's diff did not wake (G146): recorded, never silently
/// skipped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NotRequired {
    pub check: String,
    pub environment: String,
    pub reason: String,
    /// S9: the paths a `logic_only` approval check covers that changed only comments, so a
    /// person can see what did not ask them; left out when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub comments_only: Vec<String>,
}

/// The `materialize_timeout_s` of a `[[check]]` entry that states none.
pub const DEFAULT_MATERIALIZE_TIMEOUT_S: u64 = 600;

/// A check's `materialize_timeout_s`: whole seconds, [`DEFAULT_MATERIALIZE_TIMEOUT_S`] when the
/// entry states none.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct MaterializeTimeout(pub u64);

impl Default for MaterializeTimeout {
    fn default() -> Self {
        Self(DEFAULT_MATERIALIZE_TIMEOUT_S)
    }
}

impl MaterializeTimeout {
    fn is_default(&self) -> bool {
        self.0 == DEFAULT_MATERIALIZE_TIMEOUT_S
    }
}

impl Policy {
    /// The adapter paths of every `[[check]]` and `[[input]]` entry: a provider is policy, so a
    /// change to it is a policy change.
    pub fn adapter_paths(&self) -> impl Iterator<Item = String> + '_ {
        self.checks
            .iter()
            .flat_map(|check| check.adapter.iter())
            .chain(self.inputs.iter().flat_map(|input| input.adapter.iter()))
            .cloned()
    }

    /// Whether check `entry` is set aside by a `[[quarantine]]` entry.
    #[must_use]
    pub fn is_quarantined(&self, entry: &CheckEntry) -> bool {
        self.quarantined.iter().any(|q| q.sets_aside(entry))
    }

    /// Whether a `flaky` verdict of check `id` lets a landing proceed (`allow_flaky`).
    #[must_use]
    pub fn allows_flaky(&self, id: &crate::evidence::CheckId) -> bool {
        self.check(id).is_some_and(|check| check.allow_flaky)
    }

    /// The checks of `required` that `records` do not pass for `commit` judged against a base
    /// whose tree is `base_tree` (G30, each under its [`Policy::key`]), with their combined
    /// verdicts, less each `flaky` one whose entry says `allow_flaky`, and less each waivable
    /// one that a valid waiver answers on `commit` (N-9, [`Policy::waiver`]), or that a waiver
    /// of an earlier candidate among `carried` answers (G638). The executor and the host hook
    /// judge a landing by this one rule.
    #[must_use]
    pub fn gaps(
        &self,
        records: &[crate::evidence::EvidenceRecord],
        carried: &[crate::evidence::EvidenceRecord],
        required: &[ManifestEntry],
        (commit, base_tree): (&str, &str),
    ) -> Vec<(crate::evidence::CheckId, crate::evidence::Combined)> {
        crate::evidence::aggregate(records, required, &self.manifest_digest, &|id| {
            self.key(id, (commit, Some(base_tree)))
        })
        .into_iter()
        .filter(|(id, combined)| {
            *combined != crate::evidence::Combined::Flaky || !self.allows_flaky(id)
        })
        // N-9: a waived check is no gap here; the landing names it under `coverage_gaps`.
        .filter(|(id, _)| self.waiver(records, carried, id, commit).is_none())
        .collect()
    }

    /// G677 (decided 2026-11-07, "merge unless worse"): this policy with each post check
    /// `red` names run before the merge, judged against the base (`baseline = "base"`), so a
    /// change on a red check's paths is refused only for a failure main does not have. The
    /// manifest digest covers pre and post checks alike, so it is unchanged.
    #[must_use]
    pub fn judging_red(&self, red: &[String]) -> Self {
        let mut policy = self.clone();
        if red.is_empty() {
            return policy;
        }
        let (moved, kept): (Vec<ManifestEntry>, Vec<ManifestEntry>) =
            std::mem::take(&mut policy.post)
                .into_iter()
                .partition(|entry| red.contains(&entry.id));
        policy.post = kept;
        policy.manifest.extend(moved);
        sort_manifest(&mut policy.manifest);
        for entry in &mut policy.checks {
            if entry.stage == Stage::Post && red.contains(&entry.id) {
                entry.stage = Stage::Pre;
                entry.baseline = Some(Baseline::Base);
            }
        }
        policy
    }

    /// G635 (seen 2026-11-02: a policy fix that copied a file every TypeScript check
    /// needed was judged by the policy it fixed too, whose checks could not install without
    /// that file, so they answered unknown on each of its candidates, and no signature or
    /// approval check could let it through): this policy with every run check waivable, as it
    /// judges a candidate that repairs it ([`repairs`]). An enrolled approver may then waive one
    /// of its checks on that exact candidate, as N-9 waives a check marked `waivable = true`.
    /// The candidate's own new policy is never so marked: every one of its checks still runs
    /// and must pass, and the waiver is never a pass (`coverage_gaps`). Digests are the loaded
    /// policy's, so a waiver names this policy's manifest.
    #[must_use]
    pub fn with_repair_waivers(mut self) -> Self {
        for entry in &mut self.checks {
            entry.waivable |= !entry.is_approval();
        }
        self
    }

    /// N-9: the waiver among `records` that lets check `id` through on candidate `commit`, if
    /// any: the check's entry says `waivable = true` (and is no approval check); the record is
    /// a `waiver` of that check and environment, under this policy's manifest, about exactly
    /// `commit` (never another candidate, even one with the same tree), with a non-empty `why`.
    /// `records` are counted records ([`crate::evidence::counted`]), so only an enrolled
    /// approver's signed waiver is among them, and none without a registry.
    ///
    /// G638: else the waiver among `carried` that holds every rule but the last commit: each is
    /// a waiver of an earlier candidate of the change, about that candidate, that
    /// [`crate::throughput::carried_waivers`] found to carry onto `commit` (the same patch
    /// rebuilt on a newer main, failing as it failed). N-9 named one candidate because an
    /// approver weighs what they see; a rebuild that shows them nothing new keeps their word.
    #[must_use]
    pub fn waiver<'r>(
        &self,
        records: &'r [crate::evidence::EvidenceRecord],
        carried: &'r [crate::evidence::EvidenceRecord],
        id: &crate::evidence::CheckId,
        commit: &str,
    ) -> Option<&'r crate::evidence::EvidenceRecord> {
        if !self
            .check(id)
            .is_some_and(|entry| entry.waivable && !entry.is_approval())
        {
            return None;
        }
        let holds = |record: &crate::evidence::EvidenceRecord| {
            record.kind == crate::evidence::KIND_WAIVER
                && record.check == *id
                && record.manifest_digest == self.manifest_digest
                && record
                    .why
                    .as_deref()
                    .is_some_and(|why| !why.trim().is_empty())
        };
        records
            .iter()
            .find(|record| holds(record) && record.subject.commit == commit)
            .or_else(|| carried.iter().find(|record| holds(record)))
    }

    /// The key of check `id`'s records for `commit` judged against a base whose tree is
    /// `base_tree` ([`CheckEntry::key`]); the tree alone for a check this policy lacks.
    #[must_use]
    pub fn key<'a>(
        &self,
        id: &crate::evidence::CheckId,
        subject: (&'a str, Option<&'a str>),
    ) -> crate::evidence::Key<'a> {
        self.check(id)
            .map_or(crate::evidence::Key::Tree, |entry| entry.key(subject))
    }

    /// Whether check `entry` is required of a candidate whose diff against its base changes
    /// `changed`: it is in the manifest (pre-publication, not quarantined) and the diff wakes
    /// it ([`Policy::unwoken`]).
    #[must_use]
    pub fn requires(&self, entry: &CheckEntry, changed: &[String]) -> bool {
        self.manifest
            .iter()
            .any(|m| m.id == entry.id && m.environment == entry.environment)
            && self.unwoken(entry, changed).is_none()
    }

    /// Whether bay runs check `entry` for a candidate whose diff against its base changes
    /// `changed`: it is required ([`Policy::requires`]) and no approval, which a person's
    /// record answers and nothing runs (G245).
    #[must_use]
    pub fn runs(&self, entry: &CheckEntry, changed: &[String]) -> bool {
        !entry.is_approval() && self.requires(entry, changed)
    }

    /// The manifest entries required of a candidate whose diff against its base changes
    /// `changed` (G146), and the ones its diff did not wake, each with the reason.
    #[must_use]
    pub fn required(&self, changed: &[String]) -> (Vec<ManifestEntry>, Vec<NotRequired>) {
        let mut required = Vec::new();
        let mut not_required = Vec::new();
        for entry in &self.manifest {
            let id = crate::evidence::CheckId::new(&entry.id, &entry.environment);
            match self
                .check(&id)
                .and_then(|check| self.unwoken(check, changed))
            {
                Some(skipped) => not_required.push(skipped),
                None => required.push(entry.clone()),
            }
        }
        (required, not_required)
    }

    /// Why check `entry` is not required of a candidate whose diff against its base changes
    /// `changed` (G146), or `None` when the diff wakes it: it has `when_paths`, and the list
    /// matches no changed path. A change to the policy file or an adapter path wakes every check: a
    /// policy change is checked twice, and a check that never ran would check nothing.
    #[must_use]
    pub fn unwoken(&self, entry: &CheckEntry, changed: &[String]) -> Option<NotRequired> {
        self.unwoken_by(entry, changed, self.policy_change(changed))
    }

    /// [`Policy::unwoken`] of what already landed: `changed` between `from` and `to`, two commits of
    /// main. G1409 (a fleet measurement, 2026-12-30: 70 of 605 landings changed the adapter or the
    /// entry of some check, and each one ran every post check again): a landed policy change wakes
    /// a post check only when it changed that check, its entry or the object of one of its own
    /// adapter paths. `.gitattributes` and an input provider still wake each check, as does a policy
    /// bay cannot read at either end.
    #[must_use]
    pub fn unwoken_since(
        &self,
        git: &Git,
        entry: &CheckEntry,
        changed: &[String],
        (from, to): (&str, &str),
    ) -> Option<NotRequired> {
        let woken = self.policy_change(changed)
            && (entry.stage != Stage::Post
                || self.shared_change(changed)
                || !same_post(git, entry, (from, to)));
        self.unwoken_by(entry, changed, woken)
    }

    /// G1409: whether post check `entry` waits for a run on main's tip. `line` is main's
    /// first-parent landings, newest first, from the tip to the one the check was last answered on.
    ///
    /// A landing after that answer wakes it as [`Policy::unwoken_since`] says, each by its own
    /// diff: a path or an entry one landing changed and a later one put back leaves both landings
    /// owing the check, and the range as a whole shows no change.
    ///
    /// The answered landing counts by its definition of the check alone. A post check runs as the
    /// first parent of its landing defines it, so a landing that changes a check is answered by the
    /// check as it was before; the next landing runs it as it is now, once.
    #[must_use]
    pub fn waits(&self, git: &Git, entry: &CheckEntry, line: &[Landed]) -> bool {
        let Some((answered, after)) = line.split_last() else {
            return true;
        };
        let changed: Vec<String> = after
            .iter()
            .flat_map(|landed| landed.changed.iter().cloned())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if self
            .unwoken_by(entry, &changed, self.shared_change(&changed))
            .is_none()
        {
            return true;
        }
        let own = self.paths();
        let was = answered.parent.as_deref().unwrap_or(&answered.commit);
        line.iter()
            .filter(|landed| any_covers(&own, &landed.changed))
            .any(|landed| !same_post(git, entry, (was, &landed.commit)))
    }

    /// G1421: whether landing `landed` changed the definition of post check `entry`, so that its run
    /// there was of the check as it was before ([`Policy::waits`]).
    #[must_use]
    pub fn redefines(&self, git: &Git, entry: &CheckEntry, landed: &Landed) -> bool {
        any_covers(&self.paths(), &landed.changed)
            && landed
                .parent
                .as_deref()
                .is_some_and(|parent| !same_post(git, entry, (parent, &landed.commit)))
    }

    /// Whether `changed` holds a path this policy is made of ([`Policy::paths`]).
    pub(crate) fn policy_change(&self, changed: &[String]) -> bool {
        any_covers(&self.paths(), changed)
    }

    /// Whether `changed` holds a policy path that belongs to no one check: `.gitattributes` or an
    /// adapter path of an input provider.
    fn shared_change(&self, changed: &[String]) -> bool {
        let mut shared = vec![GITATTRIBUTES.to_owned()];
        shared.extend(self.inputs.iter().flat_map(|input| input.adapter.clone()));
        any_covers(&shared, changed)
    }

    fn unwoken_by(
        &self,
        entry: &CheckEntry,
        changed: &[String],
        policy_change: bool,
    ) -> Option<NotRequired> {
        // S9: a path whose change touches only comments does not wake a `logic_only` check.
        let logic = self.logic_changes(entry, changed);
        (!policy_change && !entry.wakes(&logic)).then(|| {
            let comments_only = self.comments_only_of(entry, changed);
            let mut reason =
                unwoken_reason(entry.when_paths.as_deref().unwrap_or_default(), &logic);
            if !comments_only.is_empty() {
                reason.push_str("; logic_only: the paths it covers change only comments");
            }
            NotRequired {
                check: entry.id.clone(),
                environment: entry.environment.clone(),
                reason,
                comments_only,
            }
        })
    }

    /// S9: this policy as it judges candidate `commit` on `base`, whose diff against it changes
    /// `changed`. Its `comments_only` holds each changed path that a `logic_only` approval check
    /// covers and whose change touches only comments ([`crate::comments::comment_only`]), so
    /// that path does not wake that check. Borrowed, and nothing read, when no such check covers
    /// a changed path.
    ///
    /// # Errors
    ///
    /// A git fault.
    pub fn judging(
        &self,
        git: &Git,
        (base, commit): (&str, &str),
        changed: &[String],
    ) -> Result<Cow<'_, Self>, String> {
        let lists: Vec<&[String]> = self
            .checks
            .iter()
            .filter(|entry| entry.is_logic_only())
            .filter_map(|entry| entry.when_paths.as_deref())
            .collect();
        let covered: BTreeSet<&str> = changed
            .iter()
            .map(String::as_str)
            .filter(|path| lists.iter().any(|globs| globs_match(globs, path)))
            .collect();
        if covered.is_empty() {
            return Ok(Cow::Borrowed(self));
        }
        let (comments_only, _) =
            crate::comments::comment_only(git, (base, commit), &|path| covered.contains(path))?;
        if comments_only.is_empty() {
            return Ok(Cow::Borrowed(self));
        }
        let mut judged = self.clone();
        judged.comments_only = comments_only;
        Ok(Cow::Owned(judged))
    }

    /// S9: the paths of `changed` that can wake check `entry`: all of them, but for a
    /// `logic_only` approval check only those whose change is more than comments.
    fn logic_changes<'a>(&self, entry: &CheckEntry, changed: &'a [String]) -> Cow<'a, [String]> {
        if !entry.is_logic_only() || self.comments_only.is_empty() {
            return Cow::Borrowed(changed);
        }
        Cow::Owned(
            changed
                .iter()
                .filter(|path| !self.comments_only.contains(*path))
                .cloned()
                .collect(),
        )
    }

    /// S9: the paths of `changed` that `logic_only` approval check `entry` covers and whose
    /// change touches only comments: what did not ask a person. Empty for any other check.
    #[must_use]
    pub fn comments_only_of(&self, entry: &CheckEntry, changed: &[String]) -> Vec<String> {
        if !entry.is_logic_only() {
            return Vec::new();
        }
        entry
            .woken_paths(changed)
            .into_iter()
            .filter(|path| self.comments_only.contains(path))
            .collect()
    }

    /// The paths of `changed` that check `entry` covers and that wake it: what a person approves
    /// (G280). S9: a path whose change touches only comments is not one for a `logic_only`
    /// check.
    #[must_use]
    pub fn woken_paths(&self, entry: &CheckEntry, changed: &[String]) -> Vec<String> {
        entry.woken_paths(&self.logic_changes(entry, changed))
    }

    /// G641: for a change declaring `declared`, each pre-merge check a file there can wake, as
    /// (check, the declared path, an example file), reading the same rule as
    /// `crate::publish::needs_no_check` from the globs alone, so it holds for a file not yet
    /// written. `declared` is empty for a change to the whole tree. A declared path holding the
    /// policy or an adapter wakes every check.
    #[must_use]
    pub fn pre_merge(&self, declared: &[DeclaredPath]) -> Vec<(ManifestEntry, String, String)> {
        self.woken_by(&self.manifest, declared)
    }

    /// G1172: for a change declaring `declared`, each post-merge check a file there can wake, read
    /// as [`Policy::pre_merge`] reads the pre-merge ones: what main runs once the change merged. A
    /// post check never holds the merge, so it is never in `pre_merge`.
    #[must_use]
    pub fn post_merge(&self, declared: &[DeclaredPath]) -> Vec<(ManifestEntry, String, String)> {
        self.woken_by(&self.post, declared)
    }

    /// G641: each of `entries` a file under `declared` can wake, with that path and an example.
    fn woken_by(
        &self,
        entries: &[ManifestEntry],
        declared: &[DeclaredPath],
    ) -> Vec<(ManifestEntry, String, String)> {
        let whole = [DeclaredPath {
            path: String::new(),
            is_file: false,
        }];
        let declared = if declared.is_empty() {
            &whole[..]
        } else {
            declared
        };
        entries
            .iter()
            .filter_map(|entry| {
                let id = crate::evidence::CheckId::new(&entry.id, &entry.environment);
                let check = self.check(&id)?;
                declared.iter().find_map(|path| {
                    let example = if self.holds_policy(path) {
                        Some(path.shown())
                    } else {
                        check.can_wake(path)
                    }?;
                    Some((entry.clone(), path.path.clone(), example))
                })
            })
            .collect()
    }

    /// G641: whether `declared` can hold the policy or an adapter: a change to those is never
    /// a change no check covers.
    #[must_use]
    pub fn holds_policy(&self, declared: &DeclaredPath) -> bool {
        let mut policy = self.paths();
        policy.push(".bay/".to_owned());
        policy.iter().any(|path| {
            let path = path.trim_end_matches('/');
            let top = declared.path.trim_end_matches('/');
            top.is_empty()
                || top == path
                || top.starts_with(&format!("{path}/"))
                || (!declared.is_file && path.starts_with(&format!("{top}/")))
        })
    }

    /// G560: the first pre-merge check keyed by its commit that `changed` wakes. Its record
    /// answers one commit only, so a member whose diff wakes one never lands in a batch, whose
    /// candidate commit that check never saw; a member that wakes none batches. A changed-only
    /// check is keyed by its base's tree instead ([`CheckEntry::key`]), which a batch tip shares
    /// with its batch run, so it keeps no member out.
    #[must_use]
    pub fn commit_keyed_woken(&self, changed: &[String]) -> Option<&CheckEntry> {
        self.checks.iter().find(|entry| {
            entry.stage != Stage::Post
                && entry.commit_keyed()
                && self.unwoken(entry, changed).is_none()
        })
    }

    /// S9 part B: the first path of `changed` that `actor` may not change under the `[[access]]`
    /// rules, with the first rule that covers it and does not name `actor`. `None` with no rule.
    #[must_use]
    pub fn unwritable(&self, actor: &str, changed: &[String]) -> Option<Unwritable> {
        unwritable_by(&self.access, actor, changed)
    }

    /// S9 part B: [`Policy::unwritable`] for the paths a start declares, before any file is
    /// written: a declared file a rule covers, or a declared path a rule covers whole, as a file
    /// and as every path under it, no exclusion of the rule reaching under it. A path a rule
    /// covers in part is not refused here: the runner judges the files the change holds. The
    /// whole tree (no declared path) is never refused here either.
    #[must_use]
    pub fn unwritable_declared(
        &self,
        actor: &str,
        declared: &[DeclaredPath],
    ) -> Option<Unwritable> {
        declared_unwritable_by(&self.access, actor, declared)
    }

    /// S9 part B: whether an `[[access]]` rule covers a path of `changed`, whoever changed it.
    #[must_use]
    pub fn access_covers(&self, changed: &[String]) -> bool {
        changed.iter().any(|path| {
            self.access
                .iter()
                .any(|rule| globs_match(&rule.paths, path))
        })
    }

    /// Whether `changed` holds this policy's file or one of its adapter paths: a change that
    /// is judged twice, and that every check after it is judged by another policy than this
    /// one (`crate::throughput` predicts nothing past it).
    #[must_use]
    pub fn touches_policy(&self, changed: &[String]) -> bool {
        let paths = self.paths();
        changed
            .iter()
            .any(|file| paths.iter().any(|path| covers(path, file)))
    }

    /// The `[[check]]` entry for `id`.
    #[must_use]
    pub fn check(&self, id: &crate::evidence::CheckId) -> Option<&CheckEntry> {
        self.checks
            .iter()
            .find(|check| check.id == id.id && check.environment == id.environment)
    }

    /// Whether `record`'s producer may answer the check it names (G163): the check has no
    /// `producers` list, or the list names it. Applied to a check's records before they
    /// combine, under each policy that judges, so the base's list binds a candidate. G245: a
    /// record answers only a check of its own kind, so a producer's `check` pass never answers an
    /// approval check, and an approval never answers a check bay runs.
    #[must_use]
    pub fn listed(&self, record: &crate::evidence::EvidenceRecord) -> bool {
        // N-9: a waiver stands beside a waivable check's records, never in place of them; an
        // enrolled approver signs it, so the check's `producers` list does not name its writer.
        if record.kind == crate::evidence::KIND_WAIVER {
            return self
                .check(&record.check)
                .is_some_and(|check| check.waivable && !check.is_approval());
        }
        self.check(&record.check).is_none_or(|check| {
            check.kind.record_kind() == record.kind
                && check
                    .producers
                    .as_ref()
                    .is_none_or(|names| names.contains(&record.producer.name))
        })
    }

    /// G1239: whether `record` may answer its check on a base a candidate is judged against: one
    /// that answers the check ([`Policy::listed`]), or a run on the base asked the failed units
    /// alone ([`crate::evidence::KIND_BASE`]) by a producer the check's list names.
    #[must_use]
    pub fn answers_base(&self, record: &crate::evidence::EvidenceRecord) -> bool {
        if record.kind != crate::evidence::KIND_BASE {
            return self.listed(record);
        }
        self.check(&record.check).is_some_and(|check| {
            !check.is_approval()
                && check
                    .producers
                    .as_ref()
                    .is_none_or(|names| names.contains(&record.producer.name))
        })
    }

    /// `records` without those whose producer the check's `producers` list leaves out.
    #[must_use]
    pub fn answering(
        &self,
        records: Vec<crate::evidence::EvidenceRecord>,
    ) -> Vec<crate::evidence::EvidenceRecord> {
        records
            .into_iter()
            .filter(|record| self.listed(record))
            .collect()
    }
}

impl Policy {
    /// Every path this policy is made of: the policy file, `.gitattributes` (how each
    /// path collides, lockable or offloaded, is said there), and each adapter path of its checks
    /// and its input providers, sorted.
    #[must_use]
    pub fn paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = [POLICY_PATH.to_owned(), GITATTRIBUTES.to_owned()]
            .into_iter()
            .chain(self.adapter_paths())
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }
}

/// How the policy at a base reached trunk: `bay` when through a bay
/// publication, `outside_bay` any other way. A `pass` under an `outside_bay` policy is never
/// read as a pass under a policy bay checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provenance {
    Bay,
    OutsideBay,
}

impl Provenance {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bay => "bay",
            Self::OutsideBay => "outside_bay",
        }
    }
}

/// A trunk commit that is no bay publication and changed policy or adapter paths:
/// the edit a `policy_changed_outside_bay` event records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutsideEdit {
    pub commit: String,
    /// The policy and adapter paths it changed, sorted.
    pub paths: Vec<String>,
    /// Whether the same commit also changed paths that are neither the policy nor an
    /// adapter: a forge landing that mixes the two is named as such.
    pub other_paths: bool,
}

/// The edits outside bay that the policy at `base` still stands on: for each of its paths,
/// the last commit on trunk's first-parent line that changed it, when `is_publication` says
/// that commit is no bay publication. Empty means the policy reached trunk through bay.
///
/// # Errors
///
/// A git fault, or `is_publication` fails.
pub fn outside_edits(
    git: &Git,
    base: &str,
    policy: &Policy,
    is_publication: &dyn Fn(&str) -> Result<bool, String>,
) -> Result<Vec<OutsideEdit>, String> {
    edits_outside(git, base, &policy.paths(), is_publication)
}

/// [`outside_edits`] of `paths`.
fn edits_outside(
    git: &Git,
    base: &str,
    paths: &[String],
    is_publication: &dyn Fn(&str) -> Result<bool, String>,
) -> Result<Vec<OutsideEdit>, String> {
    // The bootstrap: the first commit on trunk's first-parent line that added the policy
    // file. Before it there was no policy for an edit to weaken and no bay judgement to go
    // around, so it and everything it stands on reached trunk the only way a first policy can,
    // on a forge or a bay-hosted trunk alike. A later re-add, after a removal, is no bootstrap.
    let adds = git
        .run(&[
            "log",
            "--first-parent",
            "--diff-filter=A",
            "--format=%H",
            base,
            "--",
            POLICY_PATH,
        ])
        .map_err(|error| error.message())?;
    let bootstrap = adds.lines().last();
    let last = last_changes(git, base, bootstrap, paths)?;
    // The commits to name, each once, in the order of the paths they last changed.
    let mut named: Vec<(&str, Option<&str>)> = Vec::new();
    let mut publications: Vec<&str> = Vec::new();
    for path in paths {
        let Some((commit, parent)) = last.get(path.as_str()) else {
            continue;
        };
        let commit = commit.as_str();
        if named.iter().any(|(seen, _)| *seen == commit) || publications.contains(&commit) {
            continue;
        }
        if is_publication(commit)? {
            publications.push(commit);
            continue;
        }
        named.push((commit, parent.as_deref()));
    }
    // One `git diff-tree` reads what every named commit with a parent changed.
    let pairs: Vec<(&str, &str)> = named
        .iter()
        .filter_map(|(commit, parent)| parent.map(|parent| (*commit, parent)))
        .collect();
    let mut changed_many = crate::check::changed_paths_many(git, &pairs)?.into_iter();
    let mut edits: Vec<OutsideEdit> = Vec::new();
    for (commit, parent) in named {
        let changed = if parent.is_some() {
            changed_many
                .next()
                .ok_or_else(|| format!("git diff-tree named no paths for {commit}"))?
        } else {
            changed_paths(git, commit)?
        };
        let mut touched: Vec<String> = paths
            .iter()
            .filter(|path| changed.iter().any(|file| covers(path, file)))
            .cloned()
            .collect();
        touched.sort();
        let other_paths = changed
            .iter()
            .any(|file| !paths.iter().any(|path| covers(path, file)));
        edits.push(OutsideEdit {
            commit: commit.to_owned(),
            paths: touched,
            other_paths,
        });
    }
    Ok(edits)
}

/// For each of `paths` that changed after `bootstrap`, the last commit on the first-parent line
/// of `base` that changed it, with that commit's first parent (none for a root commit), from one
/// `git log` of every path: never one walk a path. The first-parent line is one line, so the
/// walk ends at the bootstrap: a commit after it is never its ancestor, and one before it is.
/// A commit changed a path when its diff against its first parent, merge or not, names the
/// path or a file under it: what `git log --first-parent -- <path>` selects.
fn last_changes<'p>(
    git: &Git,
    base: &str,
    bootstrap: Option<&str>,
    paths: &'p [String],
) -> Result<std::collections::HashMap<&'p str, (String, Option<String>)>, String> {
    let not_bootstrap = bootstrap.map(|bootstrap| format!("^{bootstrap}"));
    let mut args: Vec<&str> = vec![
        "-c",
        "log.showRoot=true",
        "log",
        "-z",
        "--first-parent",
        "--diff-merges=first-parent",
        "--no-renames",
        "--no-relative",
        "--no-show-signature",
        "--no-color",
        "--name-only",
        // A path Git lists never ends in `/`, so this line is never read as one.
        "--format=%H %P/",
        base,
    ];
    if let Some(not_bootstrap) = &not_bootstrap {
        args.push(not_bootstrap);
    }
    args.push("--");
    args.extend(paths.iter().map(String::as_str));
    // An adapter path names one file or directory, never a pattern.
    let out = git
        .run_bytes(&args, &[("GIT_LITERAL_PATHSPECS", "1")], None)
        .map_err(|error| error.message())?;
    let out =
        String::from_utf8(out).map_err(|_| "git log gave a path that is not utf-8".to_owned())?;
    let mut last = std::collections::HashMap::new();
    let mut commit: Option<(&str, Option<&str>)> = None;
    let mut first = false;
    for token in out.split('\0') {
        // Git starts the paths of each commit on a new line.
        let token = if first {
            token.strip_prefix('\n').unwrap_or(token)
        } else {
            token
        };
        first = false;
        if let Some(line) = token.strip_suffix('/') {
            let mut ids = line.split(' ');
            let id = ids.next().unwrap_or_default();
            let parent = ids.next().filter(|parent| !parent.is_empty());
            if !crate::compact::is_object_id(id)
                || parent.is_some_and(|parent| !crate::compact::is_object_id(parent))
            {
                return Err(format!("git log gave {line:?} for a commit"));
            }
            commit = Some((id, parent));
            first = true;
            continue;
        }
        if token.is_empty() {
            continue;
        }
        let Some((id, parent)) = commit else {
            return Err(format!("git log named {token} before any commit"));
        };
        for path in paths {
            if pathspec_names(path, token) {
                last.entry(path.as_str())
                    .or_insert_with(|| (id.to_owned(), parent.map(str::to_owned)));
            }
        }
    }
    Ok(last)
}

/// Whether Git's literal pathspec `path` names `file`: the file itself, or a file under it, read
/// as Git reads it, with no empty or `.` component and each `..` taking off the one before it. One
/// ending in `/` names only what is under it.
fn pathspec_names(path: &str, file: &str) -> bool {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return false;
                }
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return true;
    }
    let spec = parts.join("/");
    let under = file
        .strip_prefix(spec.as_str())
        .is_some_and(|rest| rest.starts_with('/'));
    under || (!path.ends_with('/') && file == spec)
}

/// The files `commit` changed against its first parent (every file, for a root commit), read
/// as [`crate::check::changed_paths`] reads them: NUL-separated, so Git never quotes a name.
fn changed_paths(git: &Git, commit: &str) -> Result<Vec<String>, String> {
    let parent = format!("{commit}^1");
    let has_parent = git.run(&["rev-parse", "--verify", "-q", &parent]).is_ok();
    if has_parent {
        return crate::check::changed_paths(git, &parent, commit);
    }
    let out = git
        .run(&["ls-tree", "-r", "-z", "--name-only", commit])
        .map_err(|error| error.message())?;
    Ok(out
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

const fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_S
}

/// The `path` of a `[[check]]` entry that states none: the POSIX shell's own fallback search
/// path, now stated, so evidence names every directory a check could run a program from.
pub const DEFAULT_PATH: [&str; 2] = ["/usr/bin", "/bin"];

fn default_path() -> Vec<String> {
    DEFAULT_PATH.iter().map(|dir| (*dir).to_owned()).collect()
}

/// The variables of the fixed baseline, and `TRACEPARENT` (G1223,
/// [`crate::trace`]). An `env` entry that names one would override the baseline from the
/// executor's environment, so it makes the policy invalid.
pub const BASELINE_VARIABLES: [&str; 6] = [
    "PATH",
    "HOME",
    "TMPDIR",
    "LANG",
    "BAY_ADAPTER_DIR",
    "TRACEPARENT",
];

/// Whether `end` is a quarantine end: a date (`YYYY-MM-DD`) or a `Change-Id`.
fn is_quarantine_end(end: &str) -> bool {
    is_date(end) || crate::ids::is_change_id(end)
}

fn is_date(text: &str) -> bool {
    text.len() == 10
        && text.char_indices().all(|(at, c)| {
            if at == 4 || at == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// The `revision` of the policy file at `commit`, read even when the policy is invalid, so a
/// repair of an invalid policy still raises it. `None` when there is no
/// policy file or no integer `revision` in it.
///
/// # Errors
///
/// The tree names the policy file and its blob cannot be read (G104b), or a git fault.
pub fn revision_at(git: &Git, commit: &str) -> Result<Option<u64>, String> {
    let Some(text) = git
        .file_at(commit, POLICY_PATH)
        .map_err(|error| error.message())?
    else {
        return Ok(None);
    };
    Ok(toml::from_str::<toml::Table>(&text)
        .ok()
        .and_then(|table| table.get("revision")?.as_integer())
        .and_then(|revision| u64::try_from(revision).ok()))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ManifestEntry {
    pub id: String,
    pub environment: String,
    pub definition_digest: String,
}

#[derive(Clone, Debug)]
pub struct Policy {
    pub revision: u64,
    /// `unchecked = true`: the policy declares that a change lands with no check. It has no
    /// `[[check]]` and an empty manifest, and its landing says "unchecked by policy".
    pub unchecked: bool,
    /// Every `[[check]]` entry, quarantined or not: each one's adapter paths stay policy paths.
    pub checks: Vec<CheckEntry>,
    /// The `[[quarantine]]` entries: their checks are not required.
    pub quarantined: Vec<Quarantine>,
    /// The `[[input]]` entries: each named input's provider.
    pub inputs: Vec<InputEntry>,
    /// The required checks only: pre-publication and not quarantined.
    pub manifest: Vec<ManifestEntry>,
    /// The post-publication checks that are not quarantined (G91): never required for a
    /// landing, shown pending for the landed commit until a record for its tree arrives.
    pub post: Vec<ManifestEntry>,
    /// The `[profile.<name>]` tables: the completion dimensions each profile requires, and
    /// whether it counts only signed evidence.
    pub profiles: BTreeMap<String, crate::completion::Profile>,
    /// The `[[dimension]]` tables (G150): completion dimensions the site defines, reported by
    /// `bay status` and required only through a profile.
    pub dimensions: Vec<crate::completion::SiteDimension>,
    /// The digest of the sorted manifest, its post-publication entries with
    /// it: a record of a post check is judged under the same digest. A profile is not in it: a profile
    /// says what a change needs, not what a check computes, so editing one leaves every check's
    /// evidence current. It is a policy change all the same (`revision`).
    pub manifest_digest: String,
    /// The `[agent]` table (G152).
    pub agent: AgentPolicy,
    /// `[policy] signing` (N-21): what a key registry signs.
    pub signing: Signing,
    /// `[policy] reuse_unsigned = true` (G318): evidence reuse,
    /// pre-checks, footprint carry and batching run where evidence counts unsigned (no
    /// registry, or `signing = "approvals"`). There the team already takes an unsigned record
    /// as the check's own pass, so taking it for an equal tree assumes no new trust; results
    /// still name `trust: unsigned` or `approvals`. With a registry that signs everything it
    /// changes nothing. Judged at the accepted base like every policy key, so a candidate never
    /// turns it on for its own landing. Like `signing` and a profile, it is in no digest: it
    /// says which records may stand for a run, not what a check computes, and a policy that
    /// sets it is a policy change all the same (`revision`).
    pub reuse_unsigned: bool,
    /// `[limits]`: how big one change may be.
    pub limits: crate::limits::Limits,
    /// `[talk]`: read and named, with no effect before 0.6.0.
    pub talk: TalkPolicy,
    /// S9: the changed paths of the candidate this policy judges whose change touches only
    /// comments, set by [`Policy::judging`]; empty as loaded, so every change is logic. Only a
    /// `logic_only` approval check reads it.
    pub comments_only: BTreeSet<String>,
    /// S9 part B: the `[[access]]` rules, in their order.
    pub access: Vec<AccessRule>,
}

/// Why a policy could not be loaded.
#[derive(Clone, Debug)]
pub enum LoadError {
    /// The policy breaks a validity rule: at the accepted base, `POLICY_INVALID`.
    Invalid(String),
    /// A git fault, not a property of the policy.
    Git(String),
}

impl From<LoadError> for String {
    fn from(error: LoadError) -> Self {
        match error {
            LoadError::Invalid(why) | LoadError::Git(why) => why,
        }
    }
}

/// The policy at `commit`, or `None` when that tree has no policy file. No policy is unknown
/// criteria, never "no required checks": land refuses it with `POLICY_MISSING`. A repository
/// that wants no checks says `unchecked = true`.
///
/// # Errors
///
/// [`LoadError::Invalid`] when the policy file is invalid: it does not parse, lacks
/// `expected_minimum`, repeats an (`id`, `environment`) or an `[[input]]` name, names an
/// executable outside its `adapter` list, names an adapter path absent at `commit`, has a
/// relative `path` entry, names a baseline variable in `env`, declares an input other than
/// `commit` or a fixture that is not `<name>@sha256:<hex>`, has a `[[quarantine]]` that names
/// no check or whose `end` is neither a date nor a `Change-Id`, has a `[profile.<name>]` that
/// requires nothing, an unknown dimension or one twice, declares `unchecked = true` beside a
/// `[[check]]`, puts one check id in both stages, has a bad `when_paths` or `producers` list,
/// has a run check without its `command` or `expected_minimum`, or an approval check that names
/// what only a run uses, is `post`, or has no `when_paths` (G245), or, not unchecked, has no
/// required pre-publication check whose `expected_minimum` is above zero.
/// [`LoadError::Git`] on a git fault, or a policy file the tree names whose blob cannot be read
/// (G104b): unreadable is never "no policy".
pub fn load_at(git: &Git, commit: &str) -> Result<Option<Policy>, LoadError> {
    remembered(git, commit, || {
        let mut ran_git = false;
        let loaded = read_at(git, commit, &mut ran_git);
        (loaded, ran_git)
    })
    .0
}

/// Whether candidate `commit` changes `.bay/policy.toml` or any adapter path of `base`, the
/// policy at `trunk`: a check's or an input provider's.
///
/// # Errors
///
/// A git fault.
pub fn policy_changed(
    git: &Git,
    trunk: &str,
    commit: &str,
    base: Option<&Policy>,
) -> Result<bool, String> {
    let mut paths = vec![POLICY_PATH.to_owned()];
    if let Some(base) = base {
        paths.extend(base.adapter_paths());
    }
    let mut args = vec!["diff", "--name-only", "--no-renames", trunk, commit, "--"];
    args.extend(paths.iter().map(String::as_str));
    Ok(!git.run(&args).map_err(|error| error.message())?.is_empty())
}

/// Whether every path candidate `commit` changes from `trunk` is the policy file or an adapter
/// path (of `base` or of `own`): the only change a repair may make.
///
/// # Errors
///
/// A git fault.
pub fn only_policy_paths(
    git: &Git,
    trunk: &str,
    commit: &str,
    base: Option<&Policy>,
    own: &Policy,
) -> Result<bool, String> {
    let adapters: Vec<String> = base
        .into_iter()
        .chain(std::iter::once(own))
        .flat_map(Policy::adapter_paths)
        .collect();
    let changed = git
        .run(&["diff", "--name-only", "--no-renames", trunk, commit])
        .map_err(|error| error.message())?;
    Ok(changed.lines().all(|path| {
        path == POLICY_PATH
            || adapters.iter().any(|adapter| {
                if adapter.ends_with('/') {
                    path.starts_with(adapter.as_str())
                } else {
                    path == adapter
                }
            })
    }))
}

/// G635: whether candidate `commit` repairs `base`, the policy at `trunk`: `base` says
/// `signing = "approvals"`, and the candidate changes the policy file or an adapter path, and
/// nothing else ([`only_policy_paths`]), with a valid policy of its own. Under that signing no
/// request is signed (N-21), so no registry signature can mark a repair; a person's waiver of
/// a check `base` runs is how one lands that `base` cannot judge
/// ([`Policy::with_repair_waivers`]).
///
/// # Errors
///
/// A git fault.
pub fn repairs(git: &Git, trunk: &str, commit: &str, base: &Policy) -> Result<bool, String> {
    if base.signing != Signing::Approvals || !policy_changed(git, trunk, commit, Some(base))? {
        return Ok(false);
    }
    match load_at(git, commit) {
        Ok(Some(own)) => only_policy_paths(git, trunk, commit, Some(base), &own),
        Ok(None) | Err(LoadError::Invalid(_)) => Ok(false),
        Err(LoadError::Git(why)) => Err(why),
    }
}

/// The policy at `base` as it judges candidate `commit`: [`load_at`], with every run check
/// waivable when the candidate repairs it ([`repairs`], G635). What each waiver reads: the
/// judgment, `bay waiting`, `bay approve --waive` and the record that writes the waiver.
///
/// # Errors
///
/// As [`load_at`].
pub fn load_base_of(git: &Git, base: &str, commit: &str) -> Result<Option<Policy>, LoadError> {
    match load_at(git, base)? {
        Some(policy) if repairs(git, base, commit, &policy).map_err(LoadError::Git)? => {
            Ok(Some(policy.with_repair_waivers()))
        }
        loaded => Ok(loaded),
    }
}

/// [`load_at`] of each of `commits`, in their order. Commits whose policy file and adapter
/// paths hold the same objects hold the same policy, so it loads once for all of them: one
/// `cat-file --batch-check` names each commit's policy file, one more each adapter path its
/// text names (seen 2026-10-29: a red window of 99 landings loaded each base's
/// policy apart, two git processes a landing). A commit with no policy file, or one whose text
/// does not parse, loads alone, as [`load_at`] does.
#[must_use]
pub fn load_many(git: &Git, commits: &[String]) -> Vec<Result<Option<Policy>, LoadError>> {
    let one_by_one = || commits.iter().map(|commit| load_at(git, commit)).collect();
    if commits.len() < 2 {
        return one_by_one();
    }
    let files: Vec<String> = commits
        .iter()
        .map(|commit| format!("{commit}:{POLICY_PATH}"))
        .collect();
    let Ok(blobs) = git.object_ids(&files) else {
        return one_by_one();
    };
    let distinct: Vec<String> = blobs
        .iter()
        .flatten()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let Ok(texts) = git.objects(&distinct) else {
        return one_by_one();
    };
    // Every adapter path each policy file names, checks' and inputs' alike: what else
    // [`read_at`] reads at the commit.
    let mut paths_of: HashMap<&str, Vec<String>> = HashMap::new();
    for (blob, text) in distinct.iter().zip(texts) {
        let file = text
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| toml::from_str::<PolicyFile>(&text).ok());
        if let Some(file) = file {
            let checks = file.check.iter().flat_map(|entry| &entry.adapter);
            let inputs = file.input.iter().flat_map(|entry| &entry.adapter);
            let paths = checks
                .chain(inputs)
                .map(|path| path.trim_end_matches('/').to_owned())
                .collect();
            paths_of.insert(blob, paths);
        }
    }
    let paths = |blob: &Option<String>| blob.as_deref().and_then(|blob| paths_of.get(blob));
    let names: Vec<String> = commits
        .iter()
        .zip(&blobs)
        .flat_map(|(commit, blob)| {
            paths(blob)
                .into_iter()
                .flatten()
                .map(move |path| format!("{commit}:{path}"))
        })
        .collect();
    let Ok(ids) = git.object_ids(&names) else {
        return one_by_one();
    };
    let mut ids = ids.into_iter();
    let mut loaded: HashMap<(String, Vec<Option<String>>), Loaded> = HashMap::new();
    commits
        .iter()
        .zip(&blobs)
        .map(|(commit, blob)| {
            let (Some(blob), Some(paths)) = (blob, paths(blob)) else {
                return load_at(git, commit);
            };
            let key = (blob.clone(), ids.by_ref().take(paths.len()).collect());
            if let Some(held) = loaded.get(&key) {
                return remembered(git, commit, || held.clone()).0;
            }
            let held = remembered(git, commit, || {
                let mut ran_git = false;
                let loaded = read_at(git, commit, &mut ran_git);
                (loaded, ran_git)
            });
            loaded.insert(key, held.clone());
            held.0
        })
        .collect()
}

/// A policy as [`read_at`] read it, and whether that ran git past the policy text.
type Loaded = (Result<Option<Policy>, LoadError>, bool);

/// The policy at `commit`, as `load` reads it, once per process (plan B2). Kept only when it
/// loads, or is invalid by its text alone: a git fault may pass on a retry, no policy may be a
/// commit not fetched yet, and an invalid judgement that ran git (an adapter path, an input)
/// may rest on a failed or timed-out call.
fn remembered(git: &Git, commit: &str, load: impl FnOnce() -> Loaded) -> Loaded {
    crate::memo::at(
        "policy",
        git,
        commit,
        |(loaded, ran_git): &Loaded| match loaded {
            Ok(policy) => policy.is_some(),
            Err(LoadError::Invalid(_)) => !ran_git,
            Err(LoadError::Git(_)) => false,
        },
        load,
    )
}

/// The blob or tree id of every adapter path of every check in `checks` at `commit`, in their
/// order, `None` for a path absent there: one `cat-file --batch-check` for the whole policy,
/// never one process per path or per check (seen in use: 2026-10-26, 25 paths across 50
/// landings were 1,250 git calls in one status; 2026-10-29, one call per check was 924).
fn adapter_objects(
    git: &Git,
    commit: &str,
    checks: &[CheckEntry],
) -> Result<Vec<Vec<Option<String>>>, LoadError> {
    let names: Vec<String> = checks
        .iter()
        .flat_map(|entry| &entry.adapter)
        .map(|path| format!("{commit}:{}", path.trim_end_matches('/')))
        .collect();
    let mut ids = git
        .object_ids(&names)
        .map_err(|error| LoadError::Git(error.message()))?
        .into_iter();
    Ok(checks
        .iter()
        .map(|entry| entry.adapter.iter().map(|_| ids.next().flatten()).collect())
        .collect())
}

/// The adapter ids of `entry`, from its row of [`adapter_objects`]. An absent path makes the
/// policy invalid.
fn adapter_ids(
    objects: &[Option<String>],
    entry: &CheckEntry,
    invalid: &dyn Fn(String) -> LoadError,
) -> Result<BTreeMap<String, Value>, LoadError> {
    let mut ids = BTreeMap::new();
    for (index, path) in entry.adapter.iter().enumerate() {
        let oid = objects
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| invalid(format!("adapter path {path} is absent")))?;
        ids.insert(path.clone(), Value::String(oid.clone()));
    }
    Ok(ids)
}

/// [`load_at`], read from Git every time. `ran_git` is set once the judgement runs any git
/// call past the policy text itself.
fn read_at(git: &Git, commit: &str, ran_git: &mut bool) -> Result<Option<Policy>, LoadError> {
    // G104b: the tree says whether the file is there; a file it names that cannot be read is a
    // fault naming it, never "no policy".
    let text = match git.file_at(commit, POLICY_PATH) {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(None),
        Err(error) => return Err(LoadError::Git(error.message())),
    };
    let invalid = |why: String| LoadError::Invalid(format!("{POLICY_PATH} is invalid: {why}"));
    let file: PolicyFile =
        toml::from_str(&text).map_err(|error| invalid(parse_error(&text, &error)))?;
    validate_shape(&file).map_err(invalid)?;
    let quarantined = |entry: &CheckEntry| file.quarantine.iter().any(|q| q.sets_aside(entry));

    let mut seen = std::collections::HashSet::new();
    let mut manifest = Vec::new();
    let mut post = Vec::new();
    let mut objects: Option<Vec<Vec<Option<String>>>> = None;
    for (index, entry) in file.check.iter().enumerate() {
        if !seen.insert((entry.id.clone(), entry.environment.clone())) {
            return Err(invalid(format!(
                "two [[check]] entries for ({}, {})",
                entry.id, entry.environment
            )));
        }
        let executable = entry.command.split_whitespace().next().unwrap_or_default();
        validate_environment(entry)
            .and_then(|()| validate_declared_inputs(entry))
            .and_then(|()| validate_materialization(entry))
            .and_then(|()| validate_when_paths(entry))
            .and_then(|()| validate_producers(entry))
            .and_then(|()| validate_kind(entry))
            .and_then(|()| validate_footprint(entry))
            .and_then(|()| validate_retry(entry))
            .and_then(|()| validate_every(entry))
            .and_then(|()| validate_holds(entry))
            .map_err(invalid)?;
        // G245: an approval runs nothing, so it names no executable and no adapter.
        if !entry.is_approval() && !entry.adapter.iter().any(|path| covers(path, executable)) {
            return Err(invalid(format!(
                "check {} runs {executable}, which is not in its adapter list",
                entry.id
            )));
        }
        *ran_git = true;
        if objects.is_none() {
            objects = Some(adapter_objects(git, commit, &file.check)?);
        }
        let row = objects.as_ref().and_then(|rows| rows.get(index));
        let adapter_ids = adapter_ids(row.map_or(&[][..], Vec::as_slice), entry, &invalid)?;
        // An open quarantine takes its check out of the frozen manifest. G91: a
        // post-publication check is never in it, so it never blocks a landing.
        if !quarantined(entry) {
            let made = manifest_entry(entry, &adapter_ids).map_err(LoadError::Git)?;
            if entry.stage == Stage::Pre {
                manifest.push(made);
            } else {
                post.push(made);
            }
        }
    }
    *ran_git = true;
    if let Some(kind) = file
        .talk
        .kinds
        .iter()
        .find(|kind| !crate::talk::KIND_NAMES.contains(&kind.as_str()))
    {
        return Err(invalid(format!(
            "[talk] kinds names {kind:?}; a talk kind is one of {}",
            crate::talk::KIND_NAMES.join(", ")
        )));
    }
    if file.talk.follow_up_s == Some(0) {
        return Err(invalid(
            "[talk] follow_up_s is 0: a reply owed at once is owed before any talk arrives; name the seconds after sending it is owed".to_owned(),
        ));
    }
    file.talk.home_is_a_url().map_err(invalid)?;
    validate_inputs(git, commit, &file.input).map_err(invalid)?;
    let dimensions = crate::completion::site_dimensions(file.dimension).map_err(invalid)?;
    let profiles = crate::completion::requirements(file.profile, &dimensions).map_err(invalid)?;
    let mut frozen: Vec<ManifestEntry> = manifest.iter().chain(&post).cloned().collect();
    let manifest_digest = manifest_digest(&mut frozen).map_err(LoadError::Git)?;
    sort_manifest(&mut manifest);
    sort_manifest(&mut post);
    Ok(Some(Policy {
        revision: file.revision,
        unchecked: file.unchecked,
        checks: file.check,
        quarantined: file.quarantine,
        inputs: file.input,
        manifest,
        post,
        profiles,
        dimensions,
        manifest_digest,
        agent: file.agent,
        signing: file.policy.signing,
        reuse_unsigned: file.policy.reuse_unsigned,
        limits: file.limits,
        talk: file.talk,
        comments_only: BTreeSet::new(),
        access: file.access,
    }))
}

/// Whether the policy at `commit` requires a named actor (`[agent] require_actor`, G152),
/// judged at the base like every other policy key. No policy requires none. An invalid policy
/// still requires one when its text says so: a typo elsewhere never lifts the requirement.
///
/// # Errors
///
/// A git fault.
pub fn requires_actor_at(git: &Git, commit: &str) -> Result<bool, String> {
    agent_flag_at(git, commit, "require_actor", |agent| agent.require_actor)
}

/// Whether the policy at `commit` requires actor proof (`[agent] require_actor_proof`, G243b),
/// judged at the base as [`requires_actor_at`] is: a change never lifts it for its own landing.
///
/// # Errors
///
/// A git fault.
pub fn requires_actor_proof_at(git: &Git, commit: &str) -> Result<bool, String> {
    agent_flag_at(git, commit, "require_actor_proof", |agent| {
        agent.require_actor_proof
    })
}

/// The most live changes one actor may hold under the policy at `commit`
/// (`[agent] max_live_changes`, G264), judged at the base as [`requires_actor_at`] is. No policy, or no
/// key, sets no limit. An invalid policy still sets it when its text says so: a typo elsewhere
/// never lifts the limit.
///
/// # Errors
///
/// A git fault.
pub fn max_live_changes_at(git: &Git, commit: &str) -> Result<Option<u64>, String> {
    match load_at(git, commit) {
        Ok(policy) => Ok(policy.and_then(|policy| policy.agent.max_live_changes)),
        Err(LoadError::Git(why)) => Err(why),
        Err(LoadError::Invalid(_)) => Ok(git
            .file_at(commit, POLICY_PATH)
            .map_err(|error| error.message())?
            .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
            .and_then(|table| table.get("agent")?.get("max_live_changes")?.as_integer())
            .and_then(|limit| u64::try_from(limit).ok())),
    }
}

/// How long a question tool's hook waits for an answer under the policy at `commit`
/// (`[agent] question_wait_s`): 0, record only, with no policy, no key, or a
/// policy bay cannot read, so a broken policy never holds an agent.
///
/// # Errors
///
/// A git fault.
pub fn question_wait_at(git: &Git, commit: &str) -> Result<u64, String> {
    match load_at(git, commit) {
        Ok(policy) => Ok(policy
            .and_then(|policy| policy.agent.question_wait_s)
            .unwrap_or(0)
            .min(MAX_QUESTION_WAIT_S)),
        Err(LoadError::Git(why)) => Err(why),
        Err(LoadError::Invalid(_)) => Ok(0),
    }
}

/// The size limits of the policy at `commit` (`[limits]`), judged at
/// the base like every other policy key. No policy, or no key, sets no limit. An invalid policy
/// sets none here: it lands nothing, and its refusal is `POLICY_INVALID`.
///
/// # Errors
///
/// A git fault.
pub fn limits_at(git: &Git, commit: &str) -> Result<crate::limits::Limits, String> {
    match load_at(git, commit) {
        Ok(Some(policy)) => Ok(policy.limits),
        Ok(None) | Err(LoadError::Invalid(_)) => Ok(crate::limits::Limits::default()),
        Err(LoadError::Git(why)) => Err(why),
    }
}

/// The `[assets]` table of the policy at `commit`. No policy, or no table,
/// keeps and holds nothing. An invalid policy still holds what its text names: a typo elsewhere
/// never lifts a hold.
///
/// # Errors
///
/// A git fault.
pub fn assets_at(git: &Git, commit: &str) -> Result<crate::assets::AssetsPolicy, String> {
    // Read from the text, valid or not: the table is validated with the policy (G104b) and kept
    // nowhere else.
    let Some(table) = git
        .file_at(commit, POLICY_PATH)
        .map_err(|error| error.message())?
        .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
        .and_then(|table| table.get("assets").cloned())
    else {
        return Ok(crate::assets::AssetsPolicy::default());
    };
    if let Ok(assets) = table.clone().try_into() {
        return Ok(assets);
    }
    // A bad line beside it never lifts a hold: its globs are read on their own.
    let hold = table
        .get("hold")
        .and_then(toml::Value::as_array)
        .map(|globs| {
            globs
                .iter()
                .filter_map(toml::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(crate::assets::AssetsPolicy {
        hold,
        ..crate::assets::AssetsPolicy::default()
    })
}

/// The `[agent]` flag `key` of the policy at `commit`, read by `flag`. No policy sets none. An
/// invalid policy still sets it when its text says so: a typo elsewhere never lifts it.
fn agent_flag_at(
    git: &Git,
    commit: &str,
    key: &str,
    flag: fn(&AgentPolicy) -> bool,
) -> Result<bool, String> {
    match load_at(git, commit) {
        Ok(policy) => Ok(policy.is_some_and(|policy| flag(&policy.agent))),
        Err(LoadError::Git(why)) => Err(why),
        Err(LoadError::Invalid(_)) => Ok(git
            .file_at(commit, POLICY_PATH)
            .map_err(|error| error.message())?
            .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
            .and_then(|table| table.get("agent")?.get(key)?.as_bool())
            .unwrap_or(false)),
    }
}

/// Why the policy text does not parse. An unknown key (G167) is named with its table and line,
/// in one line: a typo, or a key a newer bay reads, is never read as nothing.
fn parse_error(text: &str, error: &toml::de::Error) -> String {
    let key = error
        .message()
        .strip_prefix("unknown field `")
        .and_then(|rest| rest.split_once('`'));
    let (Some((key, rest)), Some(span)) = (key, error.span()) else {
        return error.to_string();
    };
    let line = text.get(..span.start).unwrap_or(text).matches('\n').count();
    let lines: Vec<&str> = text.lines().collect();
    let header = |at: usize| {
        let line = lines.get(at)?.split('#').next()?.trim();
        line.starts_with('[').then(|| line.to_owned())
    };
    // On a header line the unknown key is the header's last name, in the table above it;
    // elsewhere it is in the nearest header above, or at the top level.
    let table = match header(line) {
        Some(own) => {
            let path = own.trim_matches(|c| c == '[' || c == ']').trim();
            path.rsplit_once('.').map_or_else(
                || "the top level".to_owned(),
                |(parent, _)| match parent.trim() {
                    table @ ("check" | "quarantine" | "input") => format!("[[{table}]]"),
                    table => format!("[{table}]"),
                },
            )
        }
        None => (0..line)
            .rev()
            .find_map(header)
            .unwrap_or_else(|| "the top level".to_owned()),
    };
    format!(
        "{table} has the unknown key `{key}` (line {}); this bay does not read it, so it is a typo or a key of a newer bay, and unknown is never pass; {}",
        line + 1,
        rest.trim_start_matches(", ")
    )
}

/// The rules on the file's shape: its quarantines, `unchecked` and the minimum of its checks.
fn validate_shape(file: &PolicyFile) -> Result<(), String> {
    // Decided 2026-10-21: each `[limits]` key is a positive integer.
    file.limits.validate()?;
    // The class of a path has one home, `.gitattributes`
    // on main. No alias, so a policy that still says `[locks]` names where it went.
    if file.locks.is_some() {
        return Err(
            "[locks] was removed in 0.5.0: mark the paths `lockable` in .gitattributes on main (`art/** lockable`, Git LFS's attribute)"
                .to_owned(),
        );
    }
    file.assets.validate()?;
    validate_access(file)?;
    // Decided 2026-10-25: only a person lifts a hold. A change to the policy
    // is judged by the policy at its base, so with an approval check over the policy file, a
    // change that removes or narrows a hold merges only with an approver's signed yes.
    if !file.assets.hold.is_empty()
        && !file.check.iter().any(|entry| {
            entry.is_approval()
                && entry
                    .when_paths
                    .as_ref()
                    .is_some_and(|globs| globs_match(globs, POLICY_PATH))
        })
    {
        return Err(format!(
            "[assets] hold needs an approval [[check]] whose when_paths covers {POLICY_PATH}: only a person's signed yes lifts a hold"
        ));
    }
    // A wait past the cap would hide the question from the person at the terminal.
    if let Some(wait) = file.agent.question_wait_s
        && wait > MAX_QUESTION_WAIT_S
    {
        return Err(format!(
            "[agent] question_wait_s = {wait}: a question tool waits at most {MAX_QUESTION_WAIT_S} seconds for an answer"
        ));
    }
    // A quarantine that names no check, or whose end is neither a date nor a
    // Change-Id, would set nothing aside or never show as overdue: a typo is never silent.
    for quarantine in &file.quarantine {
        if !file.check.iter().any(|entry| quarantine.sets_aside(entry)) {
            return Err(format!(
                "[[quarantine]] ({}, {}) names no [[check]] entry",
                quarantine.id, quarantine.environment
            ));
        }
        if !is_quarantine_end(&quarantine.end) {
            return Err(format!(
                "[[quarantine]] ({}, {}) ends at {:?}, which is neither a date (YYYY-MM-DD) nor a Change-Id",
                quarantine.id, quarantine.environment, quarantine.end
            ));
        }
        if let Some(since) = quarantine.since.as_deref().filter(|since| !is_date(since)) {
            return Err(format!(
                "[[quarantine]] ({}, {}) has since = {since:?}, which is not a date (YYYY-MM-DD)",
                quarantine.id, quarantine.environment
            ));
        }
        if quarantine
            .owner
            .as_deref()
            .is_some_and(|owner| owner.trim().is_empty())
        {
            return Err(format!(
                "[[quarantine]] ({}, {}) has an empty owner; name who answers for it, or leave owner out",
                quarantine.id, quarantine.environment
            ));
        }
    }
    let quarantined = |entry: &CheckEntry| file.quarantine.iter().any(|q| q.sets_aside(entry));
    // `unchecked = true` says no check runs, so a check beside it
    // would make the policy say two things.
    if file.unchecked && !file.check.is_empty() {
        return Err(
            "unchecked = true declares that no check runs, and this policy has [[check]] entries; remove one or the other".to_owned(),
        );
    }
    // A policy whose every required check may collect nothing could pass any candidate
    // untested. An unchecked policy says so instead of passing.
    // G91: one check id runs before publication or after it, never both, so a record of it
    // never answers for the other stage.
    if let Some(entry) = file.check.iter().find(|entry| {
        file.check
            .iter()
            .any(|other| other.id == entry.id && other.stage != entry.stage)
    }) {
        return Err(format!(
            "check {} is in both stages, pre and post; give the post-merge check its own id",
            entry.id
        ));
    }
    // A post-publication check never judges a landing, so it never counts here.
    // G245: an approval collects no test, so it never counts here either.
    if !file.unchecked
        && !file
            .check
            .iter()
            .any(|entry| entry.minimum() > 0 && !quarantined(entry) && entry.stage == Stage::Pre)
    {
        return Err("no required check has an expected_minimum above zero".to_owned());
    }
    Ok(())
}

/// The `inputs` values are `commit` and `history`: any
/// other is an input bay cannot identify, and an unknown input is never a pass, so it makes the
/// policy invalid rather than keying the check's evidence by tree. Each `fixtures` entry is
/// `<name>@sha256:<64 hex>`, each name once: a fixture without a digest is an input
/// bay cannot identify.
fn validate_declared_inputs(entry: &CheckEntry) -> Result<(), String> {
    if let Some(other) = entry
        .inputs
        .iter()
        .find(|input| *input != INPUT_COMMIT && *input != INPUT_HISTORY)
    {
        return Err(format!(
            "check {} declares the input {other:?}; the inputs bay can identify are \
             \"{INPUT_COMMIT}\" and \"{INPUT_HISTORY}\"",
            entry.id
        ));
    }
    let mut names = std::collections::HashSet::new();
    for fixture in &entry.fixtures {
        let Some(name) = fixture_name(fixture) else {
            return Err(format!(
                "check {} names the fixture {fixture:?}; a fixture is <name>@sha256:<64 lowercase hex>",
                entry.id
            ));
        };
        if !names.insert(name) {
            return Err(format!("check {} names the fixture {name} twice", entry.id));
        }
    }
    Ok(())
}

/// Whether `dir` may stand in a check's `path`: an absolute directory that the platform's
/// separator does not split. A `/` path is absolute on every platform, so a policy written for
/// one machine is valid on all of them (Windows calls `/usr/bin` relative to a drive). Windows
/// also takes a path of its own, whose drive letter is the one place it may hold a `:`.
fn is_search_dir(dir: &str) -> bool {
    if dir.starts_with('/') {
        return !dir.contains(':') && (cfg!(unix) || !dir.contains(';'));
    }
    cfg!(windows)
        && Path::new(dir).is_absolute()
        && !dir.contains(';')
        && !dir.chars().skip(2).any(|c| c == ':')
}

/// The environment rules of one `[[check]]`: `path` lists absolute directories,
/// and `env` names variables outside the fixed baseline.
fn validate_environment(entry: &CheckEntry) -> Result<(), String> {
    // An empty `PATH`, or an empty element, means the current directory to a POSIX
    // shell: the candidate's tree. A `:` would split one entry into two.
    if entry.path.is_empty() {
        return Err(format!(
            "check {} has an empty path; leave path out for its default ({})",
            entry.id,
            DEFAULT_PATH.join(", ")
        ));
    }
    if let Some(relative) = entry.path.iter().find(|dir| !is_search_dir(dir)) {
        return Err(format!(
            "check {} has the path entry {relative}; path takes absolute directories, each without ':'",
            entry.id
        ));
    }
    if let Some(name) = entry.env.iter().find(|name| {
        name.is_empty() || name.contains(['=', '\0']) || BASELINE_VARIABLES.contains(&name.as_str())
    }) {
        return Err(format!(
            "check {} names {name:?} in env; env names other variables than the fixed baseline ({})",
            entry.id,
            BASELINE_VARIABLES.join(", ")
        ));
    }
    Ok(())
}

/// The materialization rules of one `[[check]]`: `paths`, when present, lists at least one
/// path, each a plain relative file or directory (ending in `/`) that the tree could hold, once;
/// `materialize_timeout_s` is at least one second. A check that could see nothing, or whose
/// bound is always exceeded, is a typo, never silent.
fn validate_materialization(entry: &CheckEntry) -> Result<(), String> {
    if entry.materialize_timeout_s.0 == 0 {
        return Err(format!(
            "check {} has materialize_timeout_s = 0; leave it out for its default ({DEFAULT_MATERIALIZE_TIMEOUT_S})",
            entry.id
        ));
    }
    let Some(paths) = &entry.paths else {
        return Ok(());
    };
    validate_read_paths(&format!("check {}", entry.id), paths)
}

/// The rules of a read set, a `[[check]]`'s or (G1227) an `[[input]]`'s `paths`, for the entry
/// `what` names: not empty, each a relative file or a directory ending in `/`, with no `!`, no
/// glob and no path twice.
///
/// # Errors
///
/// The rule a path breaks, naming `what`.
pub(crate) fn validate_read_paths(what: &str, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Err(format!(
            "{what} has an empty paths list; leave paths out for the whole tree"
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for path in paths {
        let name = path.strip_suffix('/').unwrap_or(path);
        if !covers(name, name) || path.contains('\\') {
            return Err(format!(
                "{what} names the path {path:?}; paths takes relative files and directories ending in '/', without '.', '..' or empty parts"
            ));
        }
        // G500: a read set is matched as `when_paths` is, so a `!` here would drop from the
        // footprint stamp a path the check still sees.
        if path.starts_with('!') {
            return Err(format!(
                "{what} names the path {path:?}; paths takes no '!' exclusions (when_paths does)"
            ));
        }
        // G1101: a path is kept by its name ([`crate::materialize`] `Keep`), so a glob would keep
        // nothing and the check would run, without a word, on a tree that lacks what it reads.
        if path.contains(['*', '?']) {
            return Err(format!(
                "{what} names the glob {path:?} in paths; paths takes names, not globs: name the directory, ending in '/', or each file (when_paths takes globs)"
            ));
        }
        if !seen.insert(path.as_str()) {
            return Err(format!("{what} names the path {path} twice"));
        }
    }
    Ok(())
}

/// A `[[check]]`'s `footprint` (NEW-10; items 1 and 2): none, declared by its `paths` or
/// `when_paths` (`true`), or observed by bay as the check runs (`"observed"`). `true`
/// serializes as `true`, so a declared footprint keeps its definition digest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FootprintMode {
    #[default]
    Off,
    Declared,
    Observed,
}

impl FootprintMode {
    #[must_use]
    pub fn is_off(&self) -> bool {
        *self == Self::Off
    }
}

impl Serialize for FootprintMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Off => serializer.serialize_bool(false),
            Self::Declared => serializer.serialize_bool(true),
            Self::Observed => serializer.serialize_str("observed"),
        }
    }
}

impl<'de> Deserialize<'de> for FootprintMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Flag(bool),
            Word(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Flag(false) => Ok(Self::Off),
            Raw::Flag(true) => Ok(Self::Declared),
            Raw::Word(word) if word == "observed" => Ok(Self::Observed),
            Raw::Word(other) => Err(serde::de::Error::custom(format!(
                "footprint is true or \"observed\", not {other:?}"
            ))),
        }
    }
}

/// NEW-10: a check with `footprint = true` names what it reads, in `paths` or `when_paths`; a
/// footprint of the whole tree would carry nothing, and an empty one everything.
fn validate_footprint(entry: &CheckEntry) -> Result<(), String> {
    if entry.footprint == FootprintMode::Declared
        && entry.paths.is_none()
        && entry.when_paths.is_none()
    {
        return Err(format!(
            "check {} declares footprint = true with neither paths nor when_paths; a footprint names what the check reads",
            entry.id
        ));
    }
    // N-18: a footprint carries a record onto a candidate with another changed set, and a
    // changed-only check sees exactly its own changed set.
    if !entry.footprint.is_off() && entry.changed_only() {
        return Err(format!(
            "check {} declares a footprint and materialize = \"changed\"; a footprint carries a record onto another changed set, and this check sees only its own",
            entry.id
        ));
    }
    // An observed footprint holds only for a verdict that reads nothing but its tree.
    if entry.footprint == FootprintMode::Observed && entry.network {
        return Err(format!(
            "check {} declares footprint = \"observed\" and network = true; what it reads over the network is never observed, so its record could be carried onto a tree it never judged",
            entry.id
        ));
    }
    Ok(())
}

/// The `when_paths` rules of one `[[check]]` (G146): when present, at least one glob, each a
/// relative path pattern without `.`, `..` or empty parts (a trailing `/` names a directory),
/// once, after its `!` when it is an exclusion (G500). A list that could match nothing is a
/// typo, never silent, and so is one that starts with an exclusion: an exclusion drops only
/// what a glob before it takes, so a list of exclusions alone matches no path.
/// Whether `glob` is a relative path glob, without `.`, `..` or empty parts, a leading `!` and a
/// trailing `/` aside: the shape `when_paths` and `[[access]] paths` take.
fn is_path_glob(glob: &str) -> bool {
    let pattern = glob.strip_prefix('!').unwrap_or(glob);
    let name = pattern.strip_suffix('/').unwrap_or(pattern);
    covers(name, name) && !glob.contains('\\')
}

/// S9 part B: the `[[access]]` rules. Each names path globs, read as `when_paths` reads them
/// (an include first, each once), and at least one writer, each once. They bind only with
/// `[policy] signing = "all"`: under `"approvals"` a writer is a name the change states, which no
/// key proves, so the policy is invalid and names the form a key proves, an approval check. And a
/// policy with a rule covers its own file by a rule or an approval check, as `[assets] hold`
/// does: otherwise any change could remove the rules.
fn validate_access(file: &PolicyFile) -> Result<(), String> {
    if file.access.is_empty() {
        return Ok(());
    }
    if file.policy.signing == Signing::Approvals {
        return Err(
            "[[access]] needs [policy] signing = \"all\": under \"approvals\" a writer is a name the change states, which no key proves. For a person's signed yes on those paths, add an approval [[check]] with when_paths = the paths and producers = the names".to_owned(),
        );
    }
    for (index, rule) in file.access.iter().enumerate() {
        let which = index + 1;
        if rule.paths.first().is_none_or(|glob| glob.starts_with('!')) {
            return Err(format!(
                "[[access]] {which} names no path glob first; name the paths it covers, then any '!' exclusion"
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for glob in &rule.paths {
            if !is_path_glob(glob) {
                return Err(format!(
                    "[[access]] {which} names the glob {glob:?}; paths takes relative path globs, without '.', '..' or empty parts"
                ));
            }
            if !seen.insert(glob.as_str()) {
                return Err(format!("[[access]] {which} names {glob} twice in paths"));
            }
        }
        if rule.writers.is_empty() {
            return Err(format!(
                "[[access]] {which} names no writer, so nobody could change its paths again; name at least one"
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for writer in &rule.writers {
            if writer.is_empty() || writer.trim() != writer {
                return Err(format!(
                    "[[access]] {which} names the writer {writer:?}; a writer is an actor's name, without spaces around it"
                ));
            }
            if !seen.insert(writer.as_str()) {
                return Err(format!(
                    "[[access]] {which} names {writer} twice in writers"
                ));
            }
        }
    }
    let held = file
        .access
        .iter()
        .any(|rule| globs_match(&rule.paths, POLICY_PATH))
        || file.check.iter().any(|entry| {
            entry.is_approval()
                && entry
                    .when_paths
                    .as_ref()
                    .is_some_and(|globs| globs_match(globs, POLICY_PATH))
        });
    if !held {
        return Err(format!(
            "[[access]] needs {POLICY_PATH} covered by an [[access]] rule or an approval [[check]]'s when_paths: otherwise any change could remove the rules"
        ));
    }
    Ok(())
}

fn validate_when_paths(entry: &CheckEntry) -> Result<(), String> {
    let Some(globs) = &entry.when_paths else {
        return Ok(());
    };
    if globs.is_empty() {
        return Err(format!(
            "check {} has an empty when_paths list; leave when_paths out to require it for every change",
            entry.id
        ));
    }
    if let Some(first) = globs.first().filter(|glob| glob.starts_with('!')) {
        return Err(format!(
            "check {} starts when_paths with the exclusion {first:?}; an exclusion drops only paths a glob before it includes, so name an include first",
            entry.id
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for glob in globs {
        if !is_path_glob(glob) {
            return Err(format!(
                "check {} names the glob {glob:?} in when_paths; when_paths takes relative path globs, without '.', '..' or empty parts",
                entry.id
            ));
        }
        if !seen.insert(glob.as_str()) {
            return Err(format!(
                "check {} names {glob} twice in when_paths",
                entry.id
            ));
        }
    }
    Ok(())
}

/// The `kind` rules of one `[[check]]` (G245). A run check states its `command`, its `adapter`
/// list and its `expected_minimum`. An approval check is answered by a person's signed record,
/// never run, so it states none of them, nor anything that shapes a run (`env`, `inputs`,
/// `fixtures`, `paths`, `materialize`, `network`); it judges a landing, so it is never `post`; and
/// it names the paths that need the approval in `when_paths`, which it requires: an approval on
/// every change is stated as `when_paths = ["**"]`, never by leaving the list out.
fn validate_kind(entry: &CheckEntry) -> Result<(), String> {
    if !entry.is_approval() {
        // G292: `carry` is an approval's; a run check carries its record only by `footprint`.
        if entry.carry.is_some() {
            return Err(format!(
                "check {} names carry, which only an approval check names; a check bay runs carries its record with footprint = true",
                entry.id
            ));
        }
        // S9: a check bay runs can read comments (a linter, a doc test), so a comment-only
        // change skips only a person's approval.
        if entry.logic_only.is_some() {
            return Err(format!(
                "check {} names logic_only, which only an approval check names; a check bay runs can read comments (a linter, a doc test)",
                entry.id
            ));
        }
        if entry.command.trim().is_empty() {
            return Err(format!(
                "check {} has no command; a check bay runs names its command (or is kind = \"approval\")",
                entry.id
            ));
        }
        if entry.expected_minimum.is_none() {
            return Err(format!(
                "check {} has no expected_minimum; a check bay runs states the minimum number of tests it must collect",
                entry.id
            ));
        }
        return Ok(());
    }
    // N-9: an approval is a person's answer; a waiver of it would stand for that answer.
    if entry.waivable {
        return Err(format!(
            "check {} is kind = \"approval\" and waivable = true; an approval is answered by an approver's yes, never waived",
            entry.id
        ));
    }
    let stated = [
        ("command", !entry.command.is_empty()),
        ("adapter", !entry.adapter.is_empty()),
        ("expected_minimum", entry.expected_minimum.is_some()),
        ("env", !entry.env.is_empty()),
        ("inputs", !entry.inputs.is_empty()),
        ("fixtures", !entry.fixtures.is_empty()),
        ("paths", entry.paths.is_some()),
        ("materialize", entry.materialize.is_some()),
        ("network", entry.network),
        ("retry_on_failure", entry.retry_on_failure > 0),
        ("allow_flaky", entry.allow_flaky),
        ("baseline", entry.baseline.is_some()),
        ("reuse", entry.reuse.is_some()),
    ];
    if let Some((key, _)) = stated.iter().find(|(_, set)| *set) {
        return Err(format!(
            "check {} is kind = \"approval\" and names {key}; an approval is answered by an approver's signed record, never run, so it names no {key}",
            entry.id
        ));
    }
    if entry.stage == Stage::Post {
        return Err(format!(
            "check {} is kind = \"approval\" and stage = \"post\"; an approval is given before a merge, never after it",
            entry.id
        ));
    }
    if entry.when_paths.is_none() {
        return Err(format!(
            "check {} is kind = \"approval\" and has no when_paths; name the paths that need an approval (when_paths = [\"**\"] for every change)",
            entry.id
        ));
    }
    Ok(())
}

/// The `producers` list of one `[[check]]` (G163): when present, at least one producer name,
/// each a valid operator name, once. An empty list would let no record answer the check, which
/// is a typo, never silent.
fn validate_producers(entry: &CheckEntry) -> Result<(), String> {
    let Some(producers) = &entry.producers else {
        return Ok(());
    };
    if producers.is_empty() {
        return Err(format!(
            "check {} has an empty producers list; leave producers out to let any producer answer it",
            entry.id
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for name in producers {
        crate::names::operator_name(name)
            .map_err(|why| format!("check {} names a bad producer: {why}", entry.id))?;
        if !seen.insert(name.as_str()) {
            return Err(format!(
                "check {} names producer {name} twice in producers",
                entry.id
            ));
        }
    }
    Ok(())
}

/// The flake keys of one `[[check]]`: `retry_on_failure` at most [`MAX_RETRY_ON_FAILURE`], and
/// no `allow_flaky` on a post-publication check, which bay never judges for a landing: the key
/// there would change nothing, and a typo is never silent. A post check may retry (0.6.6): a
/// post run on main's tip that fails runs its failed units again, and a pass then is `flaky`,
/// which turns no main red.
fn validate_retry(entry: &CheckEntry) -> Result<(), String> {
    if entry.retry_on_failure > MAX_RETRY_ON_FAILURE {
        return Err(format!(
            "check {} asks retry_on_failure = {}; at most {MAX_RETRY_ON_FAILURE} reruns are allowed",
            entry.id, entry.retry_on_failure
        ));
    }
    if entry.stage == Stage::Post && entry.allow_flaky {
        return Err(format!(
            "check {} runs after the merge; allow_flaky applies only to a pre-merge check",
            entry.id
        ));
    }
    // N-3: a post-publication check never judges a landing, so a baseline there would change
    // nothing, and a typo is never silent.
    if entry.stage == Stage::Post && entry.baseline.is_some() {
        return Err(format!(
            "check {} runs after the merge; baseline applies only to a pre-merge check",
            entry.id
        ));
    }
    Ok(())
}

/// G1133: `every_s` of one `[[check]]`: only on a post check, which runs on main's tip, and
/// above 0. A check before the merge runs on each candidate, so an interval there would change
/// nothing, and a typo is never silent.
fn validate_every(entry: &CheckEntry) -> Result<(), String> {
    match entry.every_s {
        Some(_) if entry.stage != Stage::Post => Err(format!(
            "check {} names every_s, which only a post check names; a check before the merge runs on each candidate",
            entry.id
        )),
        Some(0) => Err(format!(
            "check {} asks every_s = 0; leave every_s out to run it on each new tip",
            entry.id
        )),
        _ => Ok(()),
    }
}

/// G1145: `holds` of one `[[check]]`: only on a post check, whose red holds the changes on its
/// paths. A check before the merge decides its own candidate, so the key there would change
/// nothing, and a typo is never silent.
fn validate_holds(entry: &CheckEntry) -> Result<(), String> {
    if entry.holds.is_some() && entry.stage != Stage::Post {
        return Err(format!(
            "check {} names holds, which only a post check names; a check before the merge decides its own candidate",
            entry.id
        ));
    }
    Ok(())
}

/// G641: a path a change declares. `is_file` when it is a file on main, so nothing can sit under
/// it. A path main does not hold yet may become a file or a directory, and is read as both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredPath {
    pub path: String,
    pub is_file: bool,
}

impl DeclaredPath {
    /// The path as an example file: the whole tree has no name of its own.
    fn shown(&self) -> String {
        if self.path.is_empty() {
            "any file".to_owned()
        } else {
            self.path.clone()
        }
    }
}

/// G641: the name an example file takes where a glob leaves the name open.
const EXAMPLE_NAME: &str = "example";

/// S9 part B: [`Policy::unwritable`] under the rules `access`.
fn unwritable_by(access: &[AccessRule], actor: &str, changed: &[String]) -> Option<Unwritable> {
    changed.iter().find_map(|path| {
        refusing(access, actor, |globs| globs_match(globs, path))
            .map(|rule| Unwritable::new(path, rule))
    })
}

/// S9 part B: [`Policy::unwritable_declared`] under the rules `access`.
fn declared_unwritable_by(
    access: &[AccessRule],
    actor: &str,
    declared: &[DeclaredPath],
) -> Option<Unwritable> {
    declared.iter().find_map(|declared| {
        let top = declared.path.trim_end_matches('/');
        if top.is_empty() {
            return None;
        }
        refusing(access, actor, |globs| covers_whole(globs, declared))
            .map(|rule| Unwritable::new(top, rule))
    })
}

/// The first rule of `access`, with its place from 1, that `covers` and that does not name
/// `actor` among its writers.
fn refusing<'a>(
    access: &'a [AccessRule],
    actor: &str,
    covers: impl Fn(&[String]) -> bool,
) -> Option<(usize, &'a AccessRule)> {
    access
        .iter()
        .enumerate()
        .find(|(_, rule)| covers(&rule.paths) && !rule.writers.iter().any(|name| name == actor))
        .map(|(index, rule)| (index + 1, rule))
}

/// S9 part B: whether the glob list `globs` covers `declared` whole. A file on main: the list
/// matches it. Any other path: the list matches a path under it, and no `!` exclusion of the
/// list can drop a path at or under it; a path not ending in `/` may also become a file, so the
/// list matches it as a file too.
fn covers_whole(globs: &[String], declared: &DeclaredPath) -> bool {
    let top = declared.path.trim_end_matches('/');
    if declared.is_file {
        return globs_match(globs, top);
    }
    let parts: Vec<&str> = top.split('/').collect();
    let excluded_under = globs
        .iter()
        .filter_map(|glob| glob.strip_prefix('!'))
        .any(|excluded| !glob_examples(excluded, &parts).is_empty());
    (declared.path.ends_with('/') || globs_match(globs, top))
        && globs_match(globs, &format!("{top}/{EXAMPLE_NAME}"))
        && !excluded_under
}

/// G641: example paths `glob` matches at or under the path parts `top`.
fn glob_examples(glob: &str, top: &[&str]) -> Vec<String> {
    let parts: Vec<&str> = match glob.strip_suffix('/') {
        Some(dir) => dir.split('/').chain(["*", "**"]).collect(),
        None => glob.split('/').collect(),
    };
    let mut found = Vec::new();
    collect_examples(&parts, top, &mut Vec::new(), &mut found);
    found
}

fn collect_examples(glob: &[&str], top: &[&str], path: &mut Vec<String>, found: &mut Vec<String>) {
    let Some((part, rest)) = glob.split_first() else {
        if top.is_empty() && !path.is_empty() {
            found.push(path.join("/"));
        }
        return;
    };
    // The next part of the path, and what is left to match after it.
    let (name, next_glob, next_top) = match (*part, top.split_first()) {
        ("**", Some((name, tail))) => {
            collect_examples(rest, top, path, found);
            ((*name).to_owned(), glob, tail)
        }
        ("**", None) => {
            collect_examples(rest, top, path, found);
            (EXAMPLE_NAME.to_owned(), rest, top)
        }
        (part, Some((name, tail))) => {
            if !part_matches(part.as_bytes(), name.as_bytes()) {
                return;
            }
            ((*name).to_owned(), rest, tail)
        }
        (part, None) => (part.replace('*', EXAMPLE_NAME).replace('?', "x"), rest, top),
    };
    path.push(name);
    collect_examples(next_glob, next_top, path, found);
    path.pop();
}

/// Whether the `when_paths` list `globs` matches changed path `path` (G500), read in order, each
/// glob from the top of the repository (unlike `.gitignore`): the last glob that matches the
/// path decides, an include taking it and a `!` exclusion dropping it, and a path no glob
/// matches is not matched. Each glob is matched by [`glob_matches`], an exclusion without its `!`.
#[must_use]
pub fn globs_match(globs: &[String], path: &str) -> bool {
    globs
        .iter()
        .fold(false, |matched, glob| match glob.strip_prefix('!') {
            Some(excluded) => matched && !glob_matches(excluded, path),
            None => matched || glob_matches(glob, path),
        })
}

/// Whether one of `paths` covers a file of `changed` ([`covers`]).
pub(crate) fn any_covers(paths: &[String], changed: &[String]) -> bool {
    changed
        .iter()
        .any(|file| paths.iter().any(|path| covers(path, file)))
}

/// A landing of main: its commit, its first parent (none for main's first commit) and the paths
/// its diff against that parent changes.
#[derive(Clone, Debug)]
pub struct Landed {
    pub commit: String,
    pub parent: Option<String>,
    pub changed: Vec<String>,
}

/// G1409: whether the policies at `from` and `to` hold post check `entry` as one definition (its
/// entry and the object of each of its adapter paths, [`manifest_entry`]) and the same input
/// providers. `false` when either end has no such check or no policy bay can read.
fn same_post(git: &Git, entry: &CheckEntry, (from, to): (&str, &str)) -> bool {
    let at = |commit: &str| {
        let policy = load_at(git, commit).ok().flatten()?;
        let post = policy
            .post
            .iter()
            .find(|post| post.id == entry.id && post.environment == entry.environment)?;
        let inputs = serde_json::to_value(&policy.inputs).ok()?;
        Some((post.definition_digest.clone(), inputs))
    };
    at(from).is_some_and(|before| at(to) == Some(before))
}

/// G891: why a check whose `when_paths` list `globs` matches no path of `changed` is not
/// required. It names the list and never quotes it: the policy at the candidate holds it, and
/// the quoted lists were most of a landed change's status row. When an exclusion dropped a path
/// an include took (G500), it names the first such exclusion and path, and how many more paths
/// an exclusion dropped.
fn unwoken_reason(globs: &[String], changed: &[String]) -> String {
    const NONE: &str = "no path the candidate changes against its base matches when_paths";
    let mut dropped = changed
        .iter()
        .filter_map(|path| dropping_exclusion(globs, path).map(|glob| (glob, path)));
    match dropped.next() {
        None => NONE.to_owned(),
        Some((glob, path)) => match dropped.count() {
            0 => format!("{NONE}; {glob} drops {path}"),
            more => format!("{NONE}; {glob} drops {path} and {more} more"),
        },
    }
}

/// G500: the `!` exclusion of `globs` that drops changed path `path`: an include before it
/// took the path, and no later include takes it back. `None` when the list matches the path,
/// or no include takes it. Read in order like [`globs_match`].
fn dropping_exclusion<'a>(globs: &'a [String], path: &str) -> Option<&'a str> {
    #[derive(Clone, Copy)]
    enum Read<'a> {
        Untaken,
        Taken,
        Dropped(&'a str),
    }
    let read = globs.iter().fold(Read::Untaken, |read, glob| {
        match (glob.strip_prefix('!'), read) {
            (Some(excluded), Read::Taken) if glob_matches(excluded, path) => Read::Dropped(glob),
            (None, _) if glob_matches(glob, path) => Read::Taken,
            (_, read) => read,
        }
    });
    match read {
        Read::Dropped(glob) => Some(glob),
        Read::Untaken | Read::Taken => None,
    }
}

/// Whether one glob of a `when_paths` list matches changed path `path`: `*` matches within
/// one path part, `?` one character other than `/`, a part `**` any number of parts, and a
/// glob ending in `/` every path under that directory.
#[must_use]
pub fn glob_matches(glob: &str, path: &str) -> bool {
    let glob: Vec<&str> = match glob.strip_suffix('/') {
        // A directory holds at least one part below it: `studio/` never matches a file `studio`.
        Some(dir) => dir.split('/').chain(["*", "**"]).collect(),
        None => glob.split('/').collect(),
    };
    let path: Vec<&str> = path.split('/').collect();
    parts_match(&glob, &path)
}

fn parts_match(glob: &[&str], path: &[&str]) -> bool {
    match glob.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| parts_match(rest, &path[skip..])),
        Some((part, rest)) => path.split_first().is_some_and(|(name, tail)| {
            part_matches(part.as_bytes(), name.as_bytes()) && parts_match(rest, tail)
        }),
    }
}

fn part_matches(glob: &[u8], name: &[u8]) -> bool {
    match glob.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|skip| part_matches(rest, &name[skip..])),
        Some((b'?', rest)) => !name.is_empty() && part_matches(rest, &name[1..]),
        Some((byte, rest)) => name.first() == Some(byte) && part_matches(rest, &name[1..]),
    }
}

/// The name of fixture `text` when it is `<name>@sha256:<64 lowercase hex>` with a non-empty
/// name, `None` otherwise.
fn fixture_name(text: &str) -> Option<&str> {
    let (name, digest) = text.split_once('@')?;
    let hex = digest.strip_prefix("sha256:")?;
    let plain = !name.is_empty() && !name.contains(char::is_whitespace);
    let hex_ok = hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (plain && hex_ok).then_some(name)
}

/// The validity rules of the `[[input]]` entries at `commit`: one entry per name, each valid.
fn validate_inputs(git: &Git, commit: &str, inputs: &[InputEntry]) -> Result<(), String> {
    let mut names = std::collections::HashSet::new();
    for entry in inputs {
        if !names.insert(entry.name.clone()) {
            return Err(format!("two [[input]] entries for {}", entry.name));
        }
        entry.validate(git, commit)?;
    }
    Ok(())
}

/// One manifest entry: the definition digest is the sha256 of the RFC 8785 canonical JSON of
/// `{"check": <the [[check]] entry, every field present>, "adapter_ids": {<path>: <object id at
/// the base>}}`.
///
/// # Errors
///
/// The entry does not serialize.
pub fn manifest_entry(
    entry: &CheckEntry,
    adapter_ids: &BTreeMap<String, Value>,
) -> Result<ManifestEntry, String> {
    let entry_json = serde_json::to_value(entry).map_err(|error| error.to_string())?;
    Ok(ManifestEntry {
        id: entry.id.clone(),
        environment: entry.environment.clone(),
        definition_digest: digest(&json!({"check": entry_json, "adapter_ids": adapter_ids}))?,
    })
}

/// Sorts the manifest by (`id`, `environment`) and returns its digest: the sha256 of the
/// canonical JSON of the sorted list.
///
/// # Errors
///
/// The manifest does not serialize.
pub fn manifest_digest(manifest: &mut [ManifestEntry]) -> Result<String, String> {
    sort_manifest(manifest);
    digest(&serde_json::to_value(&*manifest).map_err(|error| error.to_string())?)
}

fn sort_manifest(manifest: &mut [ManifestEntry]) {
    manifest.sort_by(|a, b| (&a.id, &a.environment).cmp(&(&b.id, &b.environment)));
}

/// Whether adapter entry `path` (a file, or a directory ending in `/`) covers `file`. A file
/// named by an absolute path or with a `.`, `..` or empty component is covered by no entry: a
/// command `scripts/../../bin/sh` lies outside `scripts/` whatever its prefix says.
pub(crate) fn covers(path: &str, file: &str) -> bool {
    let plain = !file.is_empty()
        && file
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if !plain {
        return false;
    }
    if path.ends_with('/') {
        file.starts_with(path)
    } else {
        path == file
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::Value;

    use super::{
        CheckEntry, PolicyFile, Quarantine, Signing, covers, manifest_digest, manifest_entry,
        signing_in,
    };

    /// N-21: `[policy] signing` is `all` by default or `approvals`; any other value, or another
    /// key in `[policy]`, does not parse (`POLICY_INVALID`). The mode read from the text is
    /// `approvals` only for that exact value, so unknown never weakens signing.
    #[test]
    fn signing_is_all_or_approvals_and_unknown_is_all() {
        let file = |extra: &str| {
            toml::from_str::<PolicyFile>(&format!("revision = 1\nunchecked = true\n{extra}"))
        };
        assert_eq!(file("").unwrap().policy.signing, Signing::All);
        assert_eq!(
            file("[policy]\nsigning = \"all\"\n")
                .unwrap()
                .policy
                .signing,
            Signing::All
        );
        assert_eq!(
            file("[policy]\nsigning = \"approvals\"\n")
                .unwrap()
                .policy
                .signing,
            Signing::Approvals
        );
        for bad in [
            "[policy]\nsigning = \"none\"\n",
            "[policy]\nsigning = \"Approvals\"\n",
            "[policy]\nsigning = true\n",
            "[policy]\nsign = \"approvals\"\n",
        ] {
            assert!(file(bad).is_err(), "{bad}");
        }
        assert_eq!(
            signing_in("revision = 1\n[policy]\nsigning = \"approvals\"\n"),
            Signing::Approvals
        );
        for text in [
            "revision = 1\n",
            "revision = 1\n[policy]\nsigning = \"none\"\n",
            "revision = 1\nsigning = \"approvals\"\n",
            "[policy\nsigning = \"approvals\"\n",
        ] {
            assert_eq!(signing_in(text), Signing::All, "{text}");
        }
    }

    /// G318: `[policy] reuse_unsigned` is off by default and a boolean; any other value does
    /// not parse (`POLICY_INVALID`), so a typo never turns reuse on.
    #[test]
    fn reuse_unsigned_is_off_by_default_and_a_boolean() {
        let file = |extra: &str| {
            toml::from_str::<PolicyFile>(&format!("revision = 1\nunchecked = true\n{extra}"))
        };
        assert!(!file("").unwrap().policy.reuse_unsigned);
        assert!(
            !file("[policy]\nsigning = \"approvals\"\n")
                .unwrap()
                .policy
                .reuse_unsigned
        );
        assert!(
            file("[policy]\nreuse_unsigned = true\n")
                .unwrap()
                .policy
                .reuse_unsigned
        );
        for bad in [
            "[policy]\nreuse_unsigned = \"yes\"\n",
            "[policy]\nreuse_unsigned = 1\n",
        ] {
            assert!(file(bad).is_err(), "{bad}");
        }
    }

    /// A quarantine's age counts whole days from `since`; without `since` it has none.
    #[test]
    fn a_quarantine_counts_its_age_from_since() {
        let mut quarantine: Quarantine = toml::from_str(
            "id = \"lint\"\nenvironment = \"local\"\nreason = \"red\"\nend = \"2026-03-01\"\nowner = \"platform\"\nsince = \"2026-02-27\"\n",
        )
        .unwrap();
        assert_eq!(quarantine.age_days("2026-03-02"), Some(3));
        assert!(quarantine.overdue("2026-03-02"));
        assert!(!quarantine.overdue("2026-03-01"));
        quarantine.since = None;
        assert_eq!(quarantine.age_days("2026-03-02"), None);
    }

    /// The flake keys stay out of the canonical entry at their defaults, so a policy without
    /// them keeps its definition digest (the G26 vector), and enter it when set.
    #[test]
    fn the_flake_keys_enter_the_digest_only_when_set() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let plain: CheckEntry = toml::from_str(text).unwrap();
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("retry_on_failure").is_none(), "{json}");
        assert!(json.get("allow_flaky").is_none(), "{json}");
        let set: CheckEntry =
            toml::from_str(&format!("{text}retry_on_failure = 2\nallow_flaky = true\n")).unwrap();
        let ids = BTreeMap::new();
        assert_ne!(
            manifest_entry(&plain, &ids).unwrap().definition_digest,
            manifest_entry(&set, &ids).unwrap().definition_digest
        );
    }

    /// 0.6.6: a post check may retry its failed units; `allow_flaky` stays a pre-merge key, and
    /// the cap holds on both stages.
    #[test]
    fn a_post_check_may_retry_but_never_allows_a_flake() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\nstage = \"post\"\n";
        let retry: CheckEntry = toml::from_str(&format!("{text}retry_on_failure = 1\n")).unwrap();
        assert!(super::validate_retry(&retry).is_ok());
        let flaky: CheckEntry = toml::from_str(&format!("{text}allow_flaky = true\n")).unwrap();
        let why = super::validate_retry(&flaky).unwrap_err();
        assert!(
            why.contains("allow_flaky applies only to a pre-merge check"),
            "{why}"
        );
        let over: CheckEntry = toml::from_str(&format!(
            "{text}retry_on_failure = {}\n",
            super::MAX_RETRY_ON_FAILURE + 1
        ))
        .unwrap();
        assert!(super::validate_retry(&over).is_err());
    }

    /// N-9: `waivable = true` enters the definition digest; absent, it is left out of the
    /// canonical entry, so a policy without it keeps its digest (the G26 vector). On an approval
    /// check it is invalid: an approval is a person's answer, never waived.
    #[test]
    fn waivable_enters_the_digest_only_when_set_and_never_on_an_approval() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let plain: CheckEntry = toml::from_str(text).unwrap();
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("waivable").is_none(), "{json}");
        let set: CheckEntry = toml::from_str(&format!("{text}waivable = true\n")).unwrap();
        assert_eq!(serde_json::to_value(&set).unwrap()["waivable"], true);
        let ids = BTreeMap::new();
        assert_ne!(
            manifest_entry(&plain, &ids).unwrap().definition_digest,
            manifest_entry(&set, &ids).unwrap().definition_digest
        );
        assert!(super::validate_kind(&set).is_ok());
        let approval: CheckEntry = toml::from_str(
            "id = \"a\"\nenvironment = \"people\"\nkind = \"approval\"\nwhen_paths = [\"**\"]\nwaivable = true\n",
        )
        .unwrap();
        assert!(super::validate_kind(&approval).is_err());
    }

    /// S5: `reuse = "units"` enters the definition digest; absent, it is left out of the
    /// canonical entry, so a policy without it keeps its digest (the G26 vector). Its one value
    /// is `"units"`; on an approval check it is invalid.
    #[test]
    fn reuse_enters_the_digest_only_when_set() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let plain: CheckEntry = toml::from_str(text).unwrap();
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("reuse").is_none(), "{json}");
        let set: CheckEntry = toml::from_str(&format!("{text}reuse = \"units\"\n")).unwrap();
        assert_eq!(serde_json::to_value(&set).unwrap()["reuse"], "units");
        let ids = BTreeMap::new();
        assert_ne!(
            manifest_entry(&plain, &ids).unwrap().definition_digest,
            manifest_entry(&set, &ids).unwrap().definition_digest
        );
        assert!(toml::from_str::<CheckEntry>(&format!("{text}reuse = \"all\"\n")).is_err());
        let approval: CheckEntry = toml::from_str(
            "id = \"a\"\nenvironment = \"people\"\nkind = \"approval\"\nwhen_paths = [\"**\"]\nreuse = \"units\"\n",
        )
        .unwrap();
        assert!(super::validate_kind(&approval).is_err());
    }

    /// N-3: `baseline = "base"` enters the definition digest; absent, it is left out of the
    /// canonical entry, so a policy without it keeps its digest (the G26 vector). Its one value
    /// is `"base"`; on an approval or a post-publication check it is invalid.
    #[test]
    fn a_baseline_enters_the_digest_only_when_set() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let plain: CheckEntry = toml::from_str(text).unwrap();
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("baseline").is_none(), "{json}");
        let set: CheckEntry = toml::from_str(&format!("{text}baseline = \"base\"\n")).unwrap();
        assert_eq!(serde_json::to_value(&set).unwrap()["baseline"], "base");
        let ids = BTreeMap::new();
        assert_ne!(
            manifest_entry(&plain, &ids).unwrap().definition_digest,
            manifest_entry(&set, &ids).unwrap().definition_digest
        );
        assert!(toml::from_str::<CheckEntry>(&format!("{text}baseline = \"trunk\"\n")).is_err());
        let post: CheckEntry =
            toml::from_str(&format!("{text}baseline = \"base\"\nstage = \"post\"\n")).unwrap();
        assert!(super::validate_retry(&post).is_err());
        let approval: CheckEntry = toml::from_str(
            "id = \"a\"\nenvironment = \"people\"\nkind = \"approval\"\nwhen_paths = [\"**\"]\nbaseline = \"base\"\n",
        )
        .unwrap();
        assert!(super::validate_kind(&approval).is_err());
    }

    /// N-18: `materialize = "changed"` enters the definition digest; absent, it is left out of
    /// the canonical entry (the G26 vector). It keys a pre-merge check's evidence by the base's
    /// tree and a post check's by commit, keeps the changed paths and the entry's `paths`, and
    /// is invalid with `footprint = true` or on an approval. Its one value is `"changed"`.
    #[test]
    fn a_changed_only_check_enters_the_digest_and_keeps_its_changed_paths() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let entry =
            |extra: &str| -> CheckEntry { toml::from_str(&format!("{text}{extra}")).unwrap() };
        let plain = entry("");
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("materialize").is_none(), "{json}");
        let set = entry("materialize = \"changed\"\n");
        assert_eq!(
            serde_json::to_value(&set).unwrap()["materialize"],
            "changed"
        );
        let ids = BTreeMap::new();
        assert_ne!(
            manifest_entry(&plain, &ids).unwrap().definition_digest,
            manifest_entry(&set, &ids).unwrap().definition_digest
        );
        assert!(toml::from_str::<CheckEntry>(&format!("{text}materialize = \"all\"\n")).is_err());
        assert!(!plain.commit_keyed() && !set.commit_keyed());
        assert!(plain.tree_keyed() && !set.tree_keyed());
        let subject = ("c", Some("b"));
        assert_eq!(plain.key(subject), crate::evidence::Key::Tree);
        assert_eq!(set.key(subject), crate::evidence::Key::Base("b"));
        assert_eq!(set.key(("c", None)), crate::evidence::Key::Commit("c"));
        let post = entry("materialize = \"changed\"\nstage = \"post\"\n");
        assert_eq!(post.key(subject), crate::evidence::Key::Commit("c"));
        let changed = ["src/b.rs", "src/a.rs"].map(str::to_owned);
        assert_eq!(plain.materialized(&changed), None);
        assert_eq!(
            set.materialized(&changed),
            Some(["src/a.rs", "src/b.rs"].map(str::to_owned).to_vec())
        );
        let extras = entry("materialize = \"changed\"\npaths = [\".bay/\", \"src/a.rs\"]\n");
        assert_eq!(
            extras.materialized(&changed),
            Some(
                [".bay/", "src/a.rs", "src/b.rs"]
                    .map(str::to_owned)
                    .to_vec()
            )
        );
        assert_eq!(
            extras.materialized(&[]),
            Some([".bay/", "src/a.rs"].map(str::to_owned).to_vec())
        );
        assert_eq!(set.materialized(&[]), Some(Vec::new()));
        assert!(
            super::validate_footprint(&entry(
                "materialize = \"changed\"\nwhen_paths = [\"src/**\"]\n"
            ))
            .is_ok()
        );
        assert!(
            super::validate_footprint(&entry(
                "materialize = \"changed\"\nwhen_paths = [\"src/**\"]\nfootprint = true\n"
            ))
            .is_err()
        );
        let approval: CheckEntry = toml::from_str(
            "id = \"a\"\nenvironment = \"people\"\nkind = \"approval\"\nwhen_paths = [\"**\"]\nmaterialize = \"changed\"\n",
        )
        .unwrap();
        assert!(super::validate_kind(&approval).is_err());
    }

    /// An executable that climbs out of its adapter directory is not in it.
    #[test]
    fn a_path_that_climbs_out_is_covered_by_no_adapter_entry() {
        assert!(covers("scripts/", "scripts/bay-check"));
        assert!(covers("scripts/bay-check", "scripts/bay-check"));
        for file in [
            "scripts/../../bin/sh",
            "scripts/./bay-check",
            "scripts//bay-check",
            "/scripts/bay-check",
            "",
        ] {
            assert!(!covers("scripts/", file), "{file}");
        }
    }

    /// The check's `path` and the names in its `env` are fields of the entry, so
    /// changing either changes its definition digest.
    #[test]
    fn path_and_env_enter_the_definition_digest() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let ids = BTreeMap::new();
        let digest_of = |extra: &str| {
            let entry: CheckEntry = toml::from_str(&format!("{text}{extra}")).unwrap();
            manifest_entry(&entry, &ids).unwrap().definition_digest
        };
        let plain = digest_of("");
        let with_path = digest_of("path = [\"/usr/bin\"]\n");
        let with_env = digest_of("env = [\"DATABASE_URL\"]\n");
        assert_ne!(plain, with_path);
        assert_ne!(plain, with_env);
        assert_ne!(with_path, digest_of("path = [\"/bin\"]\n"));
        assert_ne!(with_env, digest_of("env = [\"OTHER\"]\n"));
    }

    /// `fixtures` is its own key inside the definition digest, so another fixture
    /// digest is another definition (G7); an absent or empty list leaves the digest as it was.
    #[test]
    fn fixtures_enter_the_definition_digest() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let ids = BTreeMap::new();
        let digest_of = |extra: &str| {
            let entry: CheckEntry = toml::from_str(&format!("{text}{extra}")).unwrap();
            manifest_entry(&entry, &ids).unwrap().definition_digest
        };
        let one = format!("fixtures = [\"data@sha256:{}\"]\n", "a".repeat(64));
        let two = format!("fixtures = [\"data@sha256:{}\"]\n", "b".repeat(64));
        assert_eq!(digest_of(""), digest_of("fixtures = []\n"));
        assert_ne!(digest_of(""), digest_of(&one));
        assert_ne!(digest_of(&one), digest_of(&two));
    }

    /// A check's `paths` and `materialize_timeout_s` are fields of the entry, so changing
    /// either changes its definition digest (judged at the base like the rest of policy); an
    /// absent `paths` and the default bound leave the digest as it was (the G26 vector).
    #[test]
    fn paths_and_the_materialize_bound_enter_the_definition_digest() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let ids = BTreeMap::new();
        let digest_of = |extra: &str| {
            let entry: CheckEntry = toml::from_str(&format!("{text}{extra}")).unwrap();
            manifest_entry(&entry, &ids).unwrap().definition_digest
        };
        let plain = digest_of("");
        let board = digest_of("paths = [\"board/\", \".bay/\"]\n");
        assert_ne!(plain, board);
        assert_ne!(board, digest_of("paths = [\"board/\"]\n"));
        assert_eq!(plain, digest_of("materialize_timeout_s = 600\n"));
        assert_ne!(plain, digest_of("materialize_timeout_s = 60\n"));
    }

    /// G163: `producers` is a field of the entry, so listing or changing a check's producers
    /// changes its definition digest; an absent list leaves the digest as it was. An empty list,
    /// a bad name and a name twice are invalid.
    #[test]
    fn producers_enter_the_definition_digest() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let ids = BTreeMap::new();
        let entry =
            |extra: &str| -> CheckEntry { toml::from_str(&format!("{text}{extra}")).unwrap() };
        let digest_of = |extra: &str| {
            manifest_entry(&entry(extra), &ids)
                .unwrap()
                .definition_digest
        };
        let plain = digest_of("");
        let one = digest_of("producers = [\"gate-1\"]\n");
        assert_ne!(plain, one);
        assert_ne!(one, digest_of("producers = [\"gate-1\", \"gate-2\"]\n"));
        assert!(super::validate_producers(&entry("")).is_ok());
        assert!(super::validate_producers(&entry("producers = [\"gate-1\"]\n")).is_ok());
        for bad in ["[]", "[\"Gate/1\"]", "[\"gate-1\", \"gate-1\"]"] {
            assert!(
                super::validate_producers(&entry(&format!("producers = {bad}\n"))).is_err(),
                "{bad}"
            );
        }
    }

    /// G62: `network = true` is a field of the entry, so granting a check the network changes
    /// its definition digest; `network = false` is the default and leaves the digest as it was.
    #[test]
    fn network_enters_the_definition_digest() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let ids = BTreeMap::new();
        let digest_of = |extra: &str| {
            let entry: CheckEntry = toml::from_str(&format!("{text}{extra}")).unwrap();
            manifest_entry(&entry, &ids).unwrap().definition_digest
        };
        let plain = digest_of("");
        assert_eq!(plain, digest_of("network = false\n"));
        assert_ne!(plain, digest_of("network = true\n"));
    }

    /// G91, G146: `stage = "post"` and `when_paths` are fields of the entry, so either changes
    /// its definition digest; the default stage and an absent `when_paths` leave the digest as
    /// it was (the G26 vector).
    #[test]
    fn stage_and_when_paths_enter_the_definition_digest() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let ids = BTreeMap::new();
        let digest_of = |extra: &str| {
            let entry: CheckEntry = toml::from_str(&format!("{text}{extra}")).unwrap();
            manifest_entry(&entry, &ids).unwrap().definition_digest
        };
        let plain = digest_of("");
        assert_eq!(plain, digest_of("stage = \"pre\"\n"));
        assert_ne!(plain, digest_of("stage = \"post\"\n"));
        let studio = digest_of("when_paths = [\"studio/\"]\n");
        assert_ne!(plain, studio);
        assert_ne!(
            studio,
            digest_of("when_paths = [\"studio/\", \"shared/\"]\n")
        );
    }

    /// G245: an approval check is answered by records, so it names nothing a run uses, is
    /// never `post`, and names its paths; a run check states its command and minimum. `kind =
    /// "approval"` is in the canonical entry, and what an approval lacks is left out of it.
    #[test]
    fn an_approval_check_names_its_paths_and_nothing_a_run_uses() {
        let approval = "id = \"billing-approval\"\nenvironment = \"people\"\nkind = \"approval\"\nwhen_paths = [\"billing/\"]\n";
        let entry =
            |extra: &str| -> CheckEntry { toml::from_str(&format!("{approval}{extra}")).unwrap() };
        assert!(super::validate_kind(&entry("")).is_ok());
        for bad in [
            "command = \"scripts/bay-check\"\n",
            "adapter = [\"scripts/bay-check\"]\n",
            "expected_minimum = 0\n",
            "stage = \"post\"\n",
            "env = [\"TOKEN\"]\n",
            "inputs = [\"commit\"]\n",
            "paths = [\"billing/\"]\n",
            "network = true\n",
        ] {
            assert!(super::validate_kind(&entry(bad)).is_err(), "{bad}");
        }
        let unscoped: CheckEntry =
            toml::from_str("id = \"a\"\nenvironment = \"people\"\nkind = \"approval\"\n").unwrap();
        assert!(super::validate_kind(&unscoped).is_err());
        for run in [
            "id = \"tests\"\nenvironment = \"local\"\nadapter = [\"x\"]\nexpected_minimum = 1\n",
            "id = \"tests\"\nenvironment = \"local\"\ncommand = \"x\"\nadapter = [\"x\"]\n",
        ] {
            let entry: CheckEntry = toml::from_str(run).unwrap();
            assert!(super::validate_kind(&entry).is_err(), "{run}");
        }
        let canonical = serde_json::to_value(entry("")).unwrap();
        assert_eq!(canonical["kind"], "approval");
        for absent in ["command", "adapter", "expected_minimum"] {
            assert!(canonical.get(absent).is_none(), "{absent}");
        }
        let ids = BTreeMap::new();
        let unchanged: CheckEntry = toml::from_str(
            "id = \"tests\"\nenvironment = \"local\"\ncommand = \"x\"\nadapter = [\"x\"]\nexpected_minimum = 1\n",
        )
        .unwrap();
        let stated: CheckEntry = toml::from_str(
            "id = \"tests\"\nenvironment = \"local\"\nkind = \"check\"\ncommand = \"x\"\nadapter = [\"x\"]\nexpected_minimum = 1\n",
        )
        .unwrap();
        assert_eq!(
            manifest_entry(&unchanged, &ids).unwrap().definition_digest,
            manifest_entry(&stated, &ids).unwrap().definition_digest,
            "the default kind leaves the digest as it was"
        );
    }

    /// NEW-10: `footprint = true` is a field of the entry, in its definition digest, so no
    /// record made before it was declared is carried; the default leaves the digest as it was
    /// (the G26 vector). Its read set is `paths` when present, else `when_paths`, and a check
    /// without `footprint = true` has none.
    #[test]
    fn a_footprint_enters_the_definition_digest_and_names_its_read_set() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\nwhen_paths = [\"api/\"]\n";
        let ids = BTreeMap::new();
        let entry =
            |extra: &str| -> CheckEntry { toml::from_str(&format!("{text}{extra}")).unwrap() };
        let digest_of = |extra: &str| {
            manifest_entry(&entry(extra), &ids)
                .unwrap()
                .definition_digest
        };
        assert_eq!(digest_of(""), digest_of("footprint = false\n"));
        assert_ne!(digest_of(""), digest_of("footprint = true\n"));
        assert_eq!(entry("").read_set(), None);
        let when = ["api/".to_owned()];
        assert_eq!(entry("footprint = true\n").read_set(), Some(&when[..]));
        let paths = ["api/".to_owned(), "lib/".to_owned()];
        assert_eq!(
            entry("footprint = true\npaths = [\"api/\", \"lib/\"]\n").read_set(),
            Some(&paths[..])
        );
        let mut bare = entry("footprint = true\n");
        bare.when_paths = None;
        assert!(super::validate_footprint(&bare).is_err());
        assert!(super::validate_footprint(&entry("footprint = true\n")).is_ok());
    }

    /// G292: `carry` enters the definition digest only when set; absent, an approval check
    /// carries and reads its `when_paths`; `carry = false` reads nothing, and a run check that
    /// names `carry` is invalid.
    #[test]
    fn a_carry_enters_the_digest_only_when_set() {
        let approval = "id = \"billing-approval\"\nenvironment = \"people\"\nkind = \"approval\"\nwhen_paths = [\"billing/\"]\n";
        let ids = BTreeMap::new();
        let entry =
            |extra: &str| -> CheckEntry { toml::from_str(&format!("{approval}{extra}")).unwrap() };
        let digest_of = |extra: &str| {
            manifest_entry(&entry(extra), &ids)
                .unwrap()
                .definition_digest
        };
        assert!(
            serde_json::to_value(entry(""))
                .unwrap()
                .get("carry")
                .is_none()
        );
        assert_ne!(digest_of(""), digest_of("carry = false\n"));
        assert_ne!(digest_of(""), digest_of("carry = true\n"));
        let when = ["billing/".to_owned()];
        assert!(entry("").carries());
        assert_eq!(entry("").read_set(), Some(&when[..]));
        assert!(!entry("carry = false\n").carries());
        assert_eq!(entry("carry = false\n").read_set(), None);
        assert!(super::validate_kind(&entry("carry = false\n")).is_ok());
        let run: CheckEntry = toml::from_str(
            "id = \"tests\"\nenvironment = \"local\"\ncommand = \"x\"\nadapter = [\"x\"]\nexpected_minimum = 1\ncarry = true\n",
        )
        .unwrap();
        assert!(super::validate_kind(&run).is_err());
    }

    /// G1133: `every_s` is in no digest; only a post check names it, above 0.
    #[test]
    fn an_interval_is_in_no_digest_and_only_a_post_check_names_it() {
        let post = "id = \"sweep\"\nenvironment = \"local\"\ncommand = \"x\"\nadapter = [\"x\"]\nexpected_minimum = 1\nstage = \"post\"\n";
        let ids = BTreeMap::new();
        let entry = |base: &str, extra: &str| -> CheckEntry {
            toml::from_str(&format!("{base}{extra}")).unwrap()
        };
        let digest_of = |extra: &str| {
            manifest_entry(&entry(post, extra), &ids)
                .unwrap()
                .definition_digest
        };
        assert_eq!(digest_of(""), digest_of("every_s = 7200\n"));
        assert_eq!(entry(post, "every_s = 7200\n").every_s, Some(7200));
        assert!(super::validate_every(&entry(post, "")).is_ok());
        assert!(super::validate_every(&entry(post, "every_s = 7200\n")).is_ok());
        let zero = super::validate_every(&entry(post, "every_s = 0\n")).unwrap_err();
        assert!(zero.contains("every_s = 0"), "{zero}");
        let pre = post.replace("stage = \"post\"\n", "");
        let before = super::validate_every(&entry(&pre, "every_s = 7200\n")).unwrap_err();
        assert!(before.contains("only a post check"), "{before}");
    }

    /// G1145: `holds` is in no digest; only a post check names it, and only `false` lets its red
    /// hold no change.
    #[test]
    fn holds_is_in_no_digest_and_only_a_post_check_names_it() {
        let post = "id = \"terms\"\nenvironment = \"local\"\ncommand = \"x\"\nadapter = [\"x\"]\nexpected_minimum = 1\nstage = \"post\"\n";
        let ids = BTreeMap::new();
        let entry = |base: &str, extra: &str| -> CheckEntry {
            toml::from_str(&format!("{base}{extra}")).unwrap()
        };
        let digest_of = |extra: &str| {
            manifest_entry(&entry(post, extra), &ids)
                .unwrap()
                .definition_digest
        };
        assert_eq!(digest_of(""), digest_of("holds = false\n"));
        assert!(entry(post, "").holds_changes());
        assert!(entry(post, "holds = true\n").holds_changes());
        assert!(!entry(post, "holds = false\n").holds_changes());
        assert!(super::validate_holds(&entry(post, "holds = false\n")).is_ok());
        let pre = post.replace("stage = \"post\"\n", "");
        let before = super::validate_holds(&entry(&pre, "holds = false\n")).unwrap_err();
        assert!(before.contains("only a post check"), "{before}");
        assert!(toml::from_str::<CheckEntry>(&format!("{post}holds = \"no\"\n")).is_err());
    }

    /// S9: `logic_only` enters the definition digest only when set and only an approval check
    /// names it; a run check that names it is invalid.
    #[test]
    fn a_logic_only_enters_the_digest_only_when_set() {
        let approval = "id = \"billing-approval\"\nenvironment = \"people\"\nkind = \"approval\"\nwhen_paths = [\"billing/\"]\n";
        let ids = BTreeMap::new();
        let entry =
            |extra: &str| -> CheckEntry { toml::from_str(&format!("{approval}{extra}")).unwrap() };
        let digest_of = |extra: &str| {
            manifest_entry(&entry(extra), &ids)
                .unwrap()
                .definition_digest
        };
        assert!(
            serde_json::to_value(entry(""))
                .unwrap()
                .get("logic_only")
                .is_none()
        );
        assert_ne!(digest_of(""), digest_of("logic_only = true\n"));
        assert_ne!(digest_of(""), digest_of("logic_only = false\n"));
        assert!(!entry("").is_logic_only());
        assert!(!entry("logic_only = false\n").is_logic_only());
        assert!(entry("logic_only = true\n").is_logic_only());
        assert!(super::validate_kind(&entry("logic_only = true\n")).is_ok());
        let run: CheckEntry = toml::from_str(
            "id = \"tests\"\nenvironment = \"local\"\ncommand = \"x\"\nadapter = [\"x\"]\nexpected_minimum = 1\nlogic_only = true\n",
        )
        .unwrap();
        assert!(!run.is_logic_only());
        assert!(super::validate_kind(&run).is_err());
    }

    /// G146: the `when_paths` globs.
    #[test]
    fn when_paths_globs_match_whole_paths() {
        use super::glob_matches;
        assert!(glob_matches("studio/", "studio/a.txt"));
        assert!(glob_matches("studio/", "studio/deep/a.txt"));
        assert!(!glob_matches("studio/", "studio"));
        assert!(!glob_matches("studio/", "studios/a.txt"));
        assert!(glob_matches("studio/**", "studio/deep/a.txt"));
        assert!(glob_matches("**/*.rs", "a.rs"));
        assert!(glob_matches("**/*.rs", "src/deep/a.rs"));
        assert!(!glob_matches("**/*.rs", "src/a.rsx"));
        assert!(glob_matches("shared/*.txt", "shared/lib.txt"));
        assert!(!glob_matches("shared/*.txt", "shared/deep/lib.txt"));
        assert!(glob_matches("Cargo.toml", "Cargo.toml"));
        assert!(!glob_matches("Cargo.toml", "sub/Cargo.toml"));
        // A folder is the one at the top; `.gitignore` would take it at any depth.
        assert!(!glob_matches("scripts/", "tools/scripts/a.sh"));
        assert!(glob_matches("**/scripts/**", "tools/scripts/a.sh"));
        assert!(glob_matches("**/scripts/**", "scripts/a.sh"));
        assert!(glob_matches("src/?.rs", "src/a.rs"));
        assert!(!glob_matches("src/?.rs", "src/ab.rs"));
    }

    /// G500: a `when_paths` list is read in order, the last glob that matches a path deciding:
    /// an exclusion drops what the globs before it take, and a later include takes it back.
    #[test]
    fn when_paths_exclusions_are_read_in_order() {
        use super::globs_match;
        let list =
            |globs: &[&str]| -> Vec<String> { globs.iter().map(|g| (*g).to_owned()).collect() };
        let agents = list(&["**/AGENTS.md", "!notes/**"]);
        assert!(globs_match(&agents, "AGENTS.md"));
        assert!(globs_match(&agents, "apps/AGENTS.md"));
        assert!(globs_match(&agents, "new/deep/AGENTS.md"));
        assert!(!globs_match(&agents, "notes/AGENTS.md"));
        assert!(!globs_match(&agents, "notes/team/AGENTS.md"));
        assert!(!globs_match(&agents, "apps/README.md"));
        let back = list(&["**/AGENTS.md", "!notes/**", "notes/AGENTS.md"]);
        assert!(globs_match(&back, "notes/AGENTS.md"));
        assert!(!globs_match(&back, "notes/team/AGENTS.md"));
        // An exclusion acts only on what a glob before it took.
        let late = list(&["src/", "!src/gen/", "src/gen/keep.rs", "!src/gen/keep.rs"]);
        assert!(!globs_match(&late, "src/gen/keep.rs"));
        assert!(globs_match(&late, "src/a.rs"));
        assert!(!globs_match(&list(&["src/", "!docs/"]), "docs/a.md"));
    }

    /// G891: a not-required reason names the `when_paths` list without quoting it, and the
    /// exclusion that dropped a path an include took.
    #[test]
    fn an_unwoken_reason_names_the_exclusion_not_the_list() {
        use super::{dropping_exclusion, unwoken_reason};
        let list =
            |globs: &[&str]| -> Vec<String> { globs.iter().map(|g| (*g).to_owned()).collect() };
        let none = "no path the candidate changes against its base matches when_paths";
        let agents = list(&["**/AGENTS.md", "!notes/**"]);
        assert_eq!(unwoken_reason(&agents, &list(&["apps/a.rs"])), none);
        assert_eq!(
            unwoken_reason(&agents, &list(&["apps/a.rs", "notes/AGENTS.md"])),
            format!("{none}; !notes/** drops notes/AGENTS.md")
        );
        assert_eq!(
            unwoken_reason(
                &agents,
                &list(&["notes/AGENTS.md", "notes/a/AGENTS.md", "notes/b/AGENTS.md"])
            ),
            format!("{none}; !notes/** drops notes/AGENTS.md and 2 more")
        );
        // A later include takes a path back, so no exclusion drops it.
        let back = list(&["**/AGENTS.md", "!notes/**", "notes/AGENTS.md"]);
        assert_eq!(dropping_exclusion(&back, "notes/AGENTS.md"), None);
        assert_eq!(
            dropping_exclusion(&back, "notes/team/AGENTS.md"),
            Some("!notes/**")
        );
        // An exclusion drops only what an include before it took.
        assert_eq!(
            dropping_exclusion(&list(&["src/", "!docs/"]), "docs/a.md"),
            None
        );
    }

    /// A check that could see nothing, a path bay could never find in a tree (G1101: a glob
    /// among them), and a bound that is always exceeded make the policy invalid.
    #[test]
    fn a_bad_paths_list_or_bound_is_invalid() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let check = |extra: &str| {
            let entry: CheckEntry = toml::from_str(&format!("{text}{extra}")).unwrap();
            super::validate_materialization(&entry)
        };
        assert!(check("").is_ok());
        assert!(check("paths = [\"board/\", \".bay/\", \"README.md\"]\n").is_ok());
        assert!(check("materialize_timeout_s = 1\n").is_ok());
        for bad in [
            "paths = []\n",
            "paths = [\"/etc/\"]\n",
            "paths = [\"../up/\"]\n",
            "paths = [\"a//b\"]\n",
            "paths = [\"./a\"]\n",
            "paths = [\"\"]\n",
            "paths = [\"/\"]\n",
            "paths = [\"a\\\\b\"]\n",
            "paths = [\"board/\", \"board/\"]\n",
            "materialize_timeout_s = 0\n",
            "paths = [\"board/**\"]\n",
            "paths = [\"board/\", \"apps/**/*.py\"]\n",
            "paths = [\"board/?.md\"]\n",
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
        // G1101: a glob is refused with the way to say it, never kept as nothing.
        let glob = check("paths = [\"board/\", \"notes/cards/**\"]\n").unwrap_err();
        assert!(
            glob.contains("\"notes/cards/**\"") && glob.contains("ending in '/'"),
            "{glob}"
        );
    }

    /// `commit` and `history` are the inputs bay identifies, and both key evidence
    /// by subject commit; R18: a fixture names its digest.
    #[test]
    fn an_input_or_fixture_bay_cannot_identify_is_invalid() {
        let text = "id = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\n";
        let parse =
            |extra: &str| -> CheckEntry { toml::from_str(&format!("{text}{extra}")).unwrap() };
        let check = |extra: &str| super::validate_declared_inputs(&parse(extra));
        let hex = "0123456789abcdef".repeat(4);
        assert!(check("inputs = [\"commit\"]\n").is_ok());
        assert!(check("inputs = [\"history\"]\n").is_ok());
        assert!(check("inputs = [\"commit\", \"history\"]\n").is_ok());
        let history = parse("inputs = [\"history\"]\n");
        assert!(history.commit_keyed() && history.reads_history());
        let commit = parse("inputs = [\"commit\"]\n");
        assert!(commit.commit_keyed() && !commit.reads_history());
        assert!(!parse("").commit_keyed());
        assert!(
            check(&format!(
                "fixtures = [\"data@sha256:{hex}\", \"more@sha256:{hex}\"]\n"
            ))
            .is_ok()
        );
        for bad in [
            "inputs = [\"commits\"]\n".to_owned(),
            "inputs = [\"commit\", \"network\"]\n".to_owned(),
            "inputs = [\"histories\"]\n".to_owned(),
            "fixtures = [\"data\"]\n".to_owned(),
            format!("fixtures = [\"@sha256:{hex}\"]\n"),
            format!("fixtures = [\"data@sha1:{hex}\"]\n"),
            format!("fixtures = [\"data@sha256:{}\"]\n", hex.to_uppercase()),
            format!("fixtures = [\"data@sha256:{}\"]\n", &hex[1..]),
            format!("fixtures = [\"data@sha256:{hex}\", \"data@sha256:{hex}\"]\n"),
        ] {
            assert!(check(&bad).is_err(), "{bad}");
        }
    }

    /// One policy serves every platform: a `/` directory is absolute on each, Windows takes its
    /// own as well, and nothing relative, or that a separator splits, is taken anywhere.
    #[test]
    fn a_check_path_is_absolute_on_every_platform() {
        for dir in super::DEFAULT_PATH {
            assert!(super::is_search_dir(dir), "{dir}");
        }
        for dir in ["", "bin", "./bin", "/usr/bin:/bin", r"\tools", "C:tools"] {
            assert!(!super::is_search_dir(dir), "{dir}");
        }
        for dir in [r"C:\tools", "C:/tools"] {
            assert_eq!(super::is_search_dir(dir), cfg!(windows), "{dir}");
        }
        assert!(!super::is_search_dir(r"C:\tools;D:\other"));
        assert!(!super::is_search_dir(r"C:\tools:x"));
    }

    /// The fixed test vector of G26: this policy and these adapter object ids give this
    /// manifest digest in every implementation.
    #[test]
    fn the_manifest_digest_test_vector() {
        let entry: CheckEntry = toml::from_str(
            "id = \"tests\"\nenvironment = \"linux-x86_64\"\ncommand = \"scripts/bay-check tests\"\nadapter = [\"scripts/bay-check\", \"pytest.ini\"]\nexpected_minimum = 400\n",
        )
        .unwrap();
        assert_eq!(
            entry.timeout_s, 1800,
            "an absent optional field takes its default before hashing"
        );
        // An absent `path` is hashed as its stated default, an absent `env` as an
        // empty list.
        assert_eq!(entry.path, super::DEFAULT_PATH);
        assert_eq!(entry.env, Vec::<String>::new());
        let mut ids = BTreeMap::new();
        ids.insert(
            "pytest.ini".to_owned(),
            Value::String("5716ca5987cbf97d6bb54920bea6adde242d87e6".to_owned()),
        );
        ids.insert(
            "scripts/bay-check".to_owned(),
            Value::String("257cc5642cb1a054f08cc83f2d943e56fd3ebe99".to_owned()),
        );
        let mut manifest = vec![manifest_entry(&entry, &ids).unwrap()];
        let digest = manifest_digest(&mut manifest).unwrap();
        assert_eq!(
            manifest[0].definition_digest,
            "sha256:70842f39709ecf6dfb51ab97c81cc020ca764df865f221a57f744a5a507b5e83"
        );
        assert_eq!(
            digest,
            "sha256:648dc0a34161fcd3d98d99ba9a6344ff8bb74db55fed4177ccd0debf0eb2387e"
        );
    }

    /// A changed path is read as Git stores it, never quoted: a name with a space and a
    /// non-ASCII character comes back whole, from a root commit and from a child alike.
    #[test]
    fn a_changed_path_with_a_space_and_a_non_ascii_character_round_trips() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = crate::git::Git::new(dir.path());
        git.run(&["init", "-q"]).unwrap();
        let commit = |path: &str| {
            let file = dir.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "x\n").unwrap();
            git.run(&["add", "--", path]).unwrap();
            git.run(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-q",
                "-m",
                path,
            ])
            .unwrap();
            git.run(&["rev-parse", "HEAD"]).unwrap()
        };
        let root_path = "r\u{e9}sum\u{e9} one.txt";
        let child_path = "d\u{f6}cs/a b.txt";
        let root = commit(root_path);
        let child = commit(child_path);
        assert_eq!(super::changed_paths(&git, &root).unwrap(), [root_path]);
        assert_eq!(super::changed_paths(&git, &child).unwrap(), [child_path]);
    }

    /// The edits outside bay of one walk of every path, the way an operation that lands reads
    /// them, against one walk a path: the way it read them before.
    fn one_walk_a_path(
        git: &crate::git::Git,
        base: &str,
        paths: &[String],
        is_publication: &dyn Fn(&str) -> Result<bool, String>,
    ) -> Vec<super::OutsideEdit> {
        let adds = git
            .run(&[
                "log",
                "--first-parent",
                "--diff-filter=A",
                "--format=%H",
                base,
                "--",
                super::POLICY_PATH,
            ])
            .unwrap();
        let bootstrap = adds.lines().last().map(str::to_owned);
        let mut edits: Vec<super::OutsideEdit> = Vec::new();
        for path in paths {
            let last = git
                .run(&[
                    "log",
                    "-1",
                    "--first-parent",
                    "--format=%H",
                    base,
                    "--",
                    path,
                ])
                .unwrap();
            let last = last.trim();
            if last.is_empty() || edits.iter().any(|edit| edit.commit == last) {
                continue;
            }
            if let Some(bootstrap) = &bootstrap
                && git.is_ancestor(last, bootstrap).unwrap()
            {
                continue;
            }
            if is_publication(last).unwrap() {
                continue;
            }
            let changed = super::changed_paths(git, last).unwrap();
            let mut touched: Vec<String> = paths
                .iter()
                .filter(|path| changed.iter().any(|file| covers(path, file)))
                .cloned()
                .collect();
            touched.sort();
            let other_paths = changed
                .iter()
                .any(|file| !paths.iter().any(|path| covers(path, file)));
            edits.push(super::OutsideEdit {
                commit: last.to_owned(),
                paths: touched,
                other_paths,
            });
        }
        edits
    }

    /// One walk of every path names the edits outside bay that one walk a path named: across a
    /// merge whose side branch changed an adapter, a rename, a directory entry, a directory
    /// named without its slash, a path written with `./`, a path last changed before the
    /// bootstrap and one never changed, from every base, with and without publications. A path
    /// is read as itself, never as a pattern.
    #[test]
    fn one_walk_of_every_path_names_the_edits_one_walk_a_path_named() {
        let dir = tempfile::TempDir::new().unwrap();
        let git = crate::git::Git::new(dir.path());
        let run = |args: &[&str]| {
            let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
            all.extend(args);
            git.run(&all).unwrap().trim().to_owned()
        };
        run(&["init", "-q", "-b", "main"]);
        let commit = |files: &[(&str, &str)], message: &str| {
            for (path, text) in files {
                let file = dir.path().join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, text).unwrap();
                run(&["add", "--", path]);
            }
            run(&["commit", "-q", "-m", message]);
            run(&["rev-parse", "HEAD"])
        };
        let root = commit(
            &[
                ("README", "r\n"),
                ("tools/a.sh", "a\n"),
                ("lib/x", "x\n"),
                ("old/thing", "o\n"),
                ("scripts/check", "1\n"),
            ],
            "root",
        );
        let early = commit(&[("scripts/check", "2\n")], "early");
        let bootstrap = commit(&[(".bay/policy.toml", "revision = 1\n")], "bootstrap");
        let lib = commit(&[("lib/x", "x2\n"), ("other.txt", "o\n")], "lib");
        run(&["checkout", "-q", "-b", "side"]);
        commit(&[("scripts/check", "3\n")], "side");
        run(&["checkout", "-q", "main"]);
        commit(&[("README", "r2\n")], "readme");
        run(&["merge", "-q", "--no-ff", "-m", "merge", "side"]);
        let merge = run(&["rev-parse", "HEAD"]);
        run(&["mv", "tools/a.sh", "tools/b.sh"]);
        run(&["commit", "-q", "-m", "rename"]);
        let rename = run(&["rev-parse", "HEAD"]);
        let attributes = commit(
            &[(".gitattributes", "* -text\n"), ("lib/y", "y\n")],
            "attrs",
        );
        let tip = commit(
            &[
                (".bay/policy.toml", "revision = 2\n"),
                ("other.txt", "o2\n"),
            ],
            "tip",
        );
        let paths: Vec<String> = [
            "./tools",
            ".bay/policy.toml",
            ".gitattributes",
            "lib/",
            "never/touched",
            "old/thing",
            "scripts/check",
            "tools",
        ]
        .map(str::to_owned)
        .to_vec();
        let publications: [&[&String]; 4] = [&[], &[&tip], &[&merge, &attributes], &[&lib]];
        for base in [&root, &early, &bootstrap, &lib, &merge, &rename, &tip] {
            for published in publications {
                let is_publication = |commit: &str| -> Result<bool, String> {
                    Ok(published.iter().any(|known| known.as_str() == commit))
                };
                assert_eq!(
                    super::edits_outside(&git, base, &paths, &is_publication).unwrap(),
                    one_walk_a_path(&git, base, &paths, &is_publication),
                    "base {base}, publications {published:?}"
                );
            }
        }
        let named = |paths: &[String]| -> Vec<String> {
            let none = |_: &str| -> Result<bool, String> { Ok(false) };
            let edits = super::edits_outside(&git, &tip, paths, &none).unwrap();
            edits.into_iter().map(|edit| edit.commit).collect()
        };
        let order = [&rename, &tip, &attributes, &merge];
        assert_eq!(named(&paths), order.map(String::as_str));
        // Adapter paths are literal: a glob names nothing, and magic excludes no other path.
        assert_eq!(named(&["scripts/che*".to_owned()]), Vec::<String>::new());
        let magic = ["lib/".to_owned(), ":(exclude)lib/".to_owned()];
        assert_eq!(named(&magic), [attributes.as_str()]);
    }

    /// S9 part B: `[[access]]` is valid only under `signing = "all"`, each rule naming a path
    /// glob first and at least one writer, and with `.bay/policy.toml` covered by a rule or an
    /// approval check; any other shape is `POLICY_INVALID`.
    #[test]
    fn access_rules_need_signing_all_writers_and_the_policy_covered() {
        let file = |text: &str| -> PolicyFile {
            toml::from_str(&format!("revision = 1\nunchecked = true\n{text}")).unwrap()
        };
        let valid = |text: &str| super::validate_access(&file(text));
        let held = "[[access]]\npaths = [\".bay/\"]\nwriters = [\"lead\"]\n";
        let billing = "[[access]]\npaths = [\"billing/\", \"!billing/notes/\"]\nwriters = [\"ana\", \"bo\"]\n";
        let approval = "[[check]]\nid = \"policy-approval\"\nenvironment = \"people\"\nkind = \"approval\"\nwhen_paths = [\".bay/policy.toml\"]\n";
        assert!(valid("").is_ok());
        assert!(valid(held).is_ok());
        assert!(valid(&format!("{held}{billing}")).is_ok());
        assert!(valid(&format!("{billing}{approval}")).is_ok());
        let uncovered = valid(billing).unwrap_err();
        assert!(uncovered.contains(".bay/policy.toml"), "{uncovered}");
        let approvals = valid(&format!("[policy]\nsigning = \"approvals\"\n{held}")).unwrap_err();
        assert!(approvals.contains("approval [[check]]"), "{approvals}");
        for bad in [
            "[[access]]\npaths = []\nwriters = [\"lead\"]\n",
            "[[access]]\npaths = [\"!.bay/\", \".bay/\"]\nwriters = [\"lead\"]\n",
            "[[access]]\npaths = [\".bay/\", \"../up/\"]\nwriters = [\"lead\"]\n",
            "[[access]]\npaths = [\".bay/\", \"a//b\"]\nwriters = [\"lead\"]\n",
            "[[access]]\npaths = [\".bay/\", \"a\\\\b\"]\nwriters = [\"lead\"]\n",
            "[[access]]\npaths = [\".bay/\", \".bay/\"]\nwriters = [\"lead\"]\n",
            "[[access]]\npaths = [\".bay/\"]\nwriters = []\n",
            "[[access]]\npaths = [\".bay/\"]\nwriters = [\"\"]\n",
            "[[access]]\npaths = [\".bay/\"]\nwriters = [\" lead\"]\n",
            "[[access]]\npaths = [\".bay/\"]\nwriters = [\"lead\", \"lead\"]\n",
        ] {
            assert!(valid(bad).is_err(), "{bad}");
        }
        let unknown = format!("revision = 1\nunchecked = true\n{held}readers = [\"all\"]\n");
        assert!(toml::from_str::<PolicyFile>(&unknown).is_err());
    }

    /// S9 part B: a changed path a rule covers is unwritable for an actor the rule does not name;
    /// the first such rule decides, its place counted from 1. At start a declared path is
    /// refused only when one rule covers all of it.
    #[test]
    fn a_covered_path_is_unwritable_for_an_actor_the_rule_does_not_name() {
        use super::{AccessRule, DeclaredPath, declared_unwritable_by, unwritable_by};
        let list = |items: &[&str]| -> Vec<String> {
            items.iter().map(|item| (*item).to_owned()).collect()
        };
        let access = vec![
            AccessRule {
                paths: list(&[".bay/"]),
                writers: list(&["lead"]),
            },
            AccessRule {
                paths: list(&["billing/", "!billing/notes/"]),
                writers: list(&["ana", "bo"]),
            },
        ];
        let changed = list(&["README.md", "billing/rates.toml"]);
        assert_eq!(unwritable_by(&access, "ana", &changed), None);
        let found = unwritable_by(&access, "lead", &changed).unwrap();
        assert_eq!(found.path, "billing/rates.toml");
        assert_eq!(found.rule, 2);
        assert_eq!(found.writers, list(&["ana", "bo"]));
        let detail = found.detail("lead");
        assert_eq!(detail["rule"]["index"], 2);
        assert_eq!(detail["rule"]["paths"][1], "!billing/notes/");
        assert_eq!(detail["actor"], "lead");
        assert_eq!(detail["policy"], ".bay/policy.toml");
        let notes = list(&["billing/notes/a.md"]);
        assert_eq!(unwritable_by(&access, "lead", &notes), None);
        let rules = list(&[".bay/policy.toml"]);
        assert_eq!(
            unwritable_by(&access, "ana", &rules).map(|found| found.rule),
            Some(1)
        );
        let declared = |path: &str, is_file: bool| DeclaredPath {
            path: path.to_owned(),
            is_file,
        };
        let refused = |actor: &str, paths: &[DeclaredPath]| {
            declared_unwritable_by(&access, actor, paths).map(|found| found.path)
        };
        assert_eq!(
            refused("lead", &[declared("billing/", false)]),
            None,
            "notes/ stays open"
        );
        assert_eq!(
            refused("lead", &[declared("billing/rates.toml", true)]).as_deref(),
            Some("billing/rates.toml")
        );
        assert_eq!(
            refused("lead", &[declared("billing/rates", false)]).as_deref(),
            Some("billing/rates")
        );
        assert_eq!(refused("lead", &[declared("billing", false)]), None);
        assert_eq!(
            refused("lead", &[declared("", false), declared("docs/", false)]),
            None
        );
        assert_eq!(
            refused("ana", &[declared(".bay/", false)]).as_deref(),
            Some(".bay")
        );
        assert_eq!(refused("lead", &[declared(".bay/", false)]), None);
    }
}
