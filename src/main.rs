use std::io::Read as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, CommandFactory, Parser, Subcommand};

use bay::result::BayResult;

#[derive(Parser)]
#[command(version = bay::version::BAY, about, disable_help_subcommand = true)]
struct Cli {
    /// Run as if bay was started in <PATH> (like `git -C`)
    #[arg(short = 'C', global = true, value_name = "PATH", default_value = ".")]
    dir: PathBuf,

    /// Print only the `bay.result/1` document, with no human text on stderr
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Open a change: a fresh main, a sparse view of the declared paths, the change record;
    /// or, named by its id, pick up an existing change: checkpoint its draft, bring in newer main
    /// (the way to fix a refused or conflicting change; then `bay merge` keeps its place). A view
    /// is its actor's: another actor's change is taken over with --adopt
    Start {
        /// What this work is, in a few words (or a card id), or an existing change's id to pick
        /// it up
        intent: String,
        /// The paths this change reads and writes (its declared inputs), from the repository's
        /// root (`/src` is `src`); picking up a change, the paths it declares too, kept in its
        /// view, while it keeps its place in line
        #[arg(long, num_args = 1.., value_parser = bay::inputs::declared_path)]
        paths: Vec<String>,
        /// A named input this change depends on, `<kind>:<name>` (repeatable)
        #[arg(long = "input", value_name = "KIND:NAME", value_parser = bay::inputs::InputName::parse)]
        inputs: Vec<bay::inputs::InputName>,
        /// After an abandon, claim the intent's next generation instead of adopting the abandoned
        /// change (after a merge, plain start already does)
        #[arg(long)]
        new: bool,
        /// Say what a change to these paths would meet, the checks and the live changes on them,
        /// and start nothing
        #[arg(long, requires = "paths", conflicts_with_all = ["new", "fixes", "lane", "from", "after", "adopt"])]
        dry_run: bool,
        /// The merged change this one fixes, or the post check of main's policy it fixes (a
        /// red's one name that never moves); its merge carries a Fixes: trailer
        #[arg(long, value_name = "CHANGE|CHECK")]
        fixes: Option<String>,
        /// A sandbox lane of the config: the change's checks run, and it never merges
        #[arg(long, value_name = "LANE")]
        lane: Option<String>,
        /// A branch made outside bay (a branch name or a full ref): its net change is the draft
        #[arg(long, value_name = "REF")]
        from: Option<String>,
        /// A change this one merges only after (repeatable): it merges once that change merged
        #[arg(long, value_name = "CHANGE")]
        after: Vec<String>,
        /// Take the named change and its view over from their actor: you become its actor,
        /// and the result names the one before (a change it still holds: once the takeover
        /// window passes with no work from it)
        #[arg(long, conflicts_with_all = ["paths", "inputs", "new", "fixes", "lane", "from", "after"])]
        adopt: bool,
        /// A part of the work on the intent, one word: a change of its own on a card another live
        /// change works on (both carry the card's trailer)
        #[arg(long, value_name = "WORD", value_parser = bay::start::part_word, conflicts_with_all = ["dry_run", "fixes", "adopt"])]
        part: Option<String>,
    },
    /// Freeze the draft, build the candidate, check it, merge it into main. Submit once: a
    /// runner merges it in its turn, and a new revision of a queued change keeps its place
    Merge {
        /// The change (default: the change of the view bay runs in)
        change: Option<String>,
        /// Take in a branch made outside bay and merge it in one step: `start --from <branch>`
        /// with the branch's name as the intent, then `merge`
        #[arg(long, conflicts_with = "change")]
        from: Option<String>,
        /// What the change did, in your words: bay commits the view's edits with them, and main's
        /// commit says them (the first line is its title), so no `git commit` is needed. They win
        /// over a commit's own words in the view; the next `merge` with none keeps them
        #[arg(long, short = 'm', value_name = "TEXT", conflicts_with = "from",
            value_parser = clap::builder::NonEmptyStringValueParser::new())]
        message: Option<String>,
        #[command(flatten)]
        wait: WaitArgs,
    },
    /// Give a change up: any actor may adopt it
    Abandon {
        /// The change (default: the change of the view bay runs in)
        change: Option<String>,
        /// Why it is given up, kept in its signed abandon request (who gave it up is already)
        #[arg(long)]
        why: Option<String>,
        /// Take the change over from its actor first, as `start <CHANGE> --adopt` does, and
        /// give it up as its new actor, in one step. Names the change and --why. A view of it on
        /// this machine is taken over; none is made
        #[arg(long, requires_all = ["change", "why"])]
        adopt: bool,
    },
    /// Say what a change that is not submitted waits for, so its age tells work from waiting:
    /// `bay status` shows it. It ends at `bay start <CHANGE>`, at `bay merge`, or with --over
    Pause {
        /// The change (default: the change of the view bay runs in)
        change: Option<String>,
        /// What it waits for: a person's answer, another change, a machine, a release
        #[arg(long = "for", value_name = "WHAT", value_parser = bay::pause::KINDS,
            required_unless_present = "over")]
        waits_for: Option<String>,
        /// Whom or what exactly, in a few words
        #[arg(long, requires = "waits_for")]
        why: Option<String>,
        /// The wait is over
        #[arg(long, conflicts_with = "waits_for")]
        over: bool,
    },
    /// Merge the edits made in the main checkout as one change: start, merge --wait, then move
    /// the checkout to the new tip of main. With --paths, only the edits under those paths, from
    /// any checkout (a linked worktree too), and the checkout stays as it was. Never in a view
    /// (use merge there). With --commit, the edits of one commit, read from Git: no checkout is
    /// read or moved, and no view is made
    Save {
        /// What this work is, in a few words (or a card id)
        intent: String,
        /// The first draft's commit message, kept in the change's chain (main keeps bay's own)
        #[arg(long)]
        message: Option<String>,
        /// Save only the edits under these paths (from the repository's root), from the checkout
        /// bay runs in, main or linked: the change declares them, and the checkout's HEAD and
        /// files stay as they were. A path with no edit is refused
        #[arg(long, num_args = 1.., value_parser = bay::inputs::declared_path)]
        paths: Vec<String>,
        /// Save the edits this commit makes on its one parent, which is on main's history: they
        /// merge onto main's tip, and the change declares the files it changes (with --paths,
        /// those must cover them). The intent's open change takes it as its next draft
        #[arg(long, value_name = "COMMIT")]
        commit: Option<String>,
        /// With --commit: answer once the change is in line, with its id, instead of waiting for
        /// it to merge
        #[arg(long, requires = "commit")]
        no_wait: bool,
    },
    /// The changes waiting for an approval this machine's approver (`bay.approverName`) can give,
    /// each with its candidate, paths and diff; with no approver set, every one, with who can
    /// approve it. Also each held candidate's waivable checks that did not pass
    Waiting,
    /// Approve a change that waits for an approval: this machine's approver signs one
    /// `approval` record of its exact candidate for each approval check it waits on, and
    /// pushes it; with --waive, one signed waiver of one waivable check instead
    Approve {
        /// The change that waits for the approval
        change: String,
        /// Waive this one check, marked `waivable = true`, on the pending candidate: a signed
        /// waiver, never a pass; the merge names it as a coverage gap. Needs --why
        #[arg(long, value_name = "CHECK")]
        waive: Option<String>,
        /// Why, in the approver's words: kept in the signed record
        #[arg(long, value_name = "TEXT")]
        why: Option<String>,
    },
    /// Say no to a change that waits for an approval: this machine's approver signs a
    /// `product_failure` record of its exact candidate, and the change is blocked
    Reject {
        /// The change that waits for the approval
        change: String,
        /// Why, in the approver's words: kept in the signed record
        #[arg(long, value_name = "TEXT")]
        why: Option<String>,
    },
    /// A new change that undoes one merge, checked and merged like any other; never a rewrite
    Undo {
        /// The merged change to undo
        change: String,
        /// Why it is undone, in your words, as `bay merge --message` takes them: main's commit
        /// says them (the first line is its title)
        #[arg(long, short = 'm', value_name = "TEXT",
            value_parser = clap::builder::NonEmptyStringValueParser::new())]
        message: Option<String>,
        #[command(flatten)]
        wait: WaitArgs,
    },
    /// Current state, derived on read from main and refs
    Status {
        /// One change, merged or live (default: the view's change, else every live local change)
        change: Option<String>,
        /// Every machine and runner of the repository, from the local cache `bay status` fetches;
        /// fails closed without that fetch
        #[arg(long, conflicts_with = "change")]
        all: bool,
        /// The live changes and open talks of another actor, from this machine's copies: fetches
        /// nothing and takes no talk; with `--deadline 0`, the answer last saved for that name, at
        /// once
        #[arg(long, value_name = "NAME", conflicts_with_all = ["change", "all", "lineage", "branches",
            "since", "green_tip", "checks", "waits", "stuck", "otlp"])]
        actor: Option<String>,
        /// The Reverts:, Supersedes: and Fixes: pairs of a first-parent range (default: main);
        /// local refs only, never a fetch
        #[arg(long, value_name = "RANGE", num_args = 0..=1, default_missing_value = "",
            conflicts_with_all = ["change", "all"])]
        lineage: Option<String>,
        /// Every branch on the remote, classed `main`, `target`, `lane`, `merged` (with its proof),
        /// stale or unique, and the local branches no remote holds and worktrees whose folder
        /// is gone; a fetch of main, one ls-remote and one fetch of the tips, nothing deleted
        #[arg(long, conflicts_with_all = ["change", "all", "lineage"])]
        branches: bool,
        /// With --branches: a branch with commits off main whose tip is older than this is stale
        /// (default 30)
        #[arg(long, value_name = "DAYS", requires = "branches")]
        stale_days: Option<u64>,
        /// What happened after a cursor: merges into main, log events, new invalidations of the
        /// view's change; with no cursor, from the start. Each answer names the next cursor
        /// (`detail.cursor`)
        #[arg(long, value_name = "CURSOR", num_args = 0..=1, default_missing_value = "",
            value_parser = since_cursor,
            conflicts_with_all = ["change", "all", "lineage", "branches"])]
        since: Option<String>,
        /// With --since: only the merges, each with its base, committer time and whether it
        /// merged outside bay, and the count of commits off the first-parent line
        #[arg(long, requires = "since")]
        merged: bool,
        /// Wait at most this long for the remote (default 3); past it, answer from the local
        /// store as the last sweep left it, named by `detail.stale_s` and a `stale_read` warning
        #[arg(long, value_name = "SECONDS",
            conflicts_with_all = ["all", "lineage", "branches", "since"])]
        deadline: Option<u64>,
        /// The newest commit of main at which every post check is green, for a promotion that
        /// must never pick a red tip: none with a red, pending or flaky post check, or a check
        /// it requires unanswered; fetches main and the evidence notes
        #[arg(long, conflicts_with_all = ["change", "all", "lineage", "branches", "since", "deadline"])]
        green_tip: bool,
        /// How often each check of the policy at main's tip refused a change in the last 30
        /// days, its flaky refusals apart, and its newest refusal; reads every runner's log
        #[arg(long, conflicts_with_all = ["change", "all", "lineage", "branches", "since", "deadline", "green_tip"])]
        checks: bool,
        /// What the changes merged in the last 7 days waited for, the longest total first: in
        /// line, checks, work done again, refusals, and until each place ran them, as the
        /// `running` records of a deploy tool say (`bay evidence record --kind running`)
        #[arg(long, conflicts_with_all = ["change", "all", "lineage", "branches", "since", "deadline", "green_tip", "checks"])]
        waits: bool,
        /// Everything that stands still, of every actor and machine: red checks, stopped runners,
        /// and changes nobody acts on, each with the one command that moves it (`detail.stuck`),
        /// what holds the most first; exit code 10 when there is any, 0 when there is none
        #[arg(long, conflicts_with_all = ["change", "all", "lineage", "branches", "since", "deadline", "green_tip", "checks", "waits"])]
        stuck: bool,
        /// The flow of work (`detail.flow`) as one OTLP/JSON metrics document on stdout, in place
        /// of the result, for an OpenTelemetry collector; nothing read beyond the listing. With a
        /// change, its trace instead: one OTLP/JSON traces document of its last operation
        #[arg(long, conflicts_with_all = ["all", "lineage", "branches", "since", "green_tip", "checks", "waits", "stuck"])]
        otlp: bool,
    },
    /// The live line, head first: each place's change, intent, actor, paths, wait, operation
    /// state and runner, as one `bay.queue/1` document in `detail`. Reads the live places and
    /// their changes alone, never the line's history; writes only fetched copies of the
    /// remote's refs
    Queue {
        /// Wait at most this long for the remote; 0 answers at once from this machine's copy of
        /// the line and its changes, named by `detail.from_store`
        #[arg(long, value_name = "SECONDS")]
        deadline: Option<u64>,
    },
    /// Delete the remote's branches merged by ancestor or patch, each under a lease of the tip
    /// judged, after archiving the tip on the remote and logging the push that restores it to
    /// bay/pruned-heads.log in the repository's common directory; then runs the config's
    /// `[plugin.prune]` plugin, when set, once per deleted branch
    Prune {
        /// A branch with commits off main whose tip is older than this is stale, and kept
        /// (default 30)
        #[arg(long, value_name = "DAYS")]
        stale_days: Option<u64>,
    },
    /// Ask another agent one thing: `bay talk <agent> "<what>"` sends a discovery talk, its
    /// reply owed by the policy's default time (`[talk] follow_up_s`, one hour). It is one talk to
    /// one agent: one action, one target; the same ask while it is open is the same talk. `--to`
    /// more than once, or `--to-live`, asks many as one round. Arrival is the recipient's ack,
    /// written when its bay fetches. --show <id> reads a talk and its replies
    ///
    /// The recipient replies with one command per kind: a discovery talk with
    /// `bay talk --answer <id> <value>`; a delivery or reliability talk with
    /// `bay talk --backbrief <id> <status>`, the status ready, blocked, validated or done; or it
    /// hands the talk on with `bay talk --pass <id> <agent>`.
    Talk(Box<TalkArgs>),
    /// Keep this worktree on main: move it now, and at each session's start, to the newest main
    /// this clone has fetched, when that loses nothing: HEAD detached, no Git operation in
    /// progress, tracked files unchanged, main contains HEAD and no other process runs in it.
    /// Otherwise it stays, and says why. Never the main worktree or a bay view
    Follow {
        /// Stop following; the worktree stays where it is
        #[arg(long)]
        stop: bool,
    },
    /// A read-only view of one commit, with no change and no place in the live-change limit: its
    /// tree written once on this machine (files linked from the check tree store, every file and
    /// folder read-only) and shared by everyone who looks at it. Answers its folder, its commit
    /// and its Git tree, so a grade names what it read. With no REV, main's tip, fetched now.
    /// Ends by --end, or a day after the last look of it while no process works in it
    Look {
        /// The commit to look at (a sha, a tag, any name Git takes); main's tip, fetched now,
        /// when absent
        rev: Option<String>,
        /// Only these paths, from the repository's root (a file, or a directory ending in /)
        #[arg(long, num_args = 1.., value_parser = bay::inputs::declared_path)]
        paths: Vec<String>,
        /// End this look now, unless a process outside this session works in it
        #[arg(long, requires = "rev")]
        end: bool,
    },
    /// Admin: add one key to the key registry: append it to its class file, sign the new
    /// registry with this machine's registry key (`bay.registryKey`) and push it. The first
    /// key enrolled is that registry key. With --remove, take a name's keys out instead
    Enrol(EnrolArgs),
    /// Admin: probe this machine (git and Claude Code floors, remote, hook entries, installed skill)
    Doctor {
        /// Judge this machine in this role instead of the one doctor infers
        #[arg(long, value_parser = ["runner"])]
        role: Option<String>,
        /// Wait at most this long for the remote; 0 answers at once with this machine's last
        /// verdict and its age, and probes nothing
        #[arg(long, value_name = "SECONDS")]
        deadline: Option<u64>,
    },
    /// Admin: set a project up: find its test command, run it once as a check, and write bay's
    /// files. Without --yes it only shows what it would do
    Setup(SetupArgs),
    /// Admin: place bay at $HOME/.local/bin/bay, its skill and its project hook entries
    Install(InstallArgs),
    /// Admin: create a bay-hosted main: a bare repository on reftable whose main is append-only
    Host(HostArgs),
    /// Admin: the runner that finishes operations after their agents leave
    Runner {
        #[command(subcommand)]
        action: RunnerAction,
    },
    /// The remote sweep a status read starts, under the store's sweep lock; prints one line
    /// for that read
    #[command(hide = true)]
    Sweep { change: Option<String> },
    /// The compaction of a partial clone's packs, which bay starts by itself in the background;
    /// `-C` names the store
    #[command(hide = true)]
    Tidy,
    /// The tree of a commit, mounted read-only for one command, and the read set of what the
    /// command found, missed, listed and read there (`bay.read-set/1`)
    #[command(hide = true)]
    VirtualTree {
        /// The commit whose tree is served
        rev: String,
        /// Where the tree is mounted: an empty directory
        mount: PathBuf,
        /// Where the read set is written
        #[arg(long)]
        read_set: PathBuf,
        /// Where the command's writes go: a directory that holds the view and the layer over
        /// it. Without it, the view refuses every write
        #[arg(long)]
        layer: Option<PathBuf>,
        /// Serve the view: bay's own call inside the namespaces it made
        #[arg(long, hide = true)]
        inside: bool,
        /// The command and its arguments
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// This machine's live summary ref (started by the agent hook once per heartbeat)
    #[command(hide = true)]
    Live {
        #[command(subcommand)]
        action: LiveAction,
    },
    /// Admin: push a change and its evidence to a remote, or write them to a bundle
    Share {
        change: String,
        /// Write a bundle instead of pushing
        #[arg(long, value_name = "FILE")]
        bundle: Option<PathBuf>,
        /// The remote to push to (default: the configured remote)
        #[arg(long)]
        remote: Option<String>,
    },
    /// Admin: queries over evidence records for an outside producer
    Evidence {
        #[command(subcommand)]
        action: EvidenceAction,
    },
    /// Admin: replace this binary with a verified release (this machine's pin wins)
    Update {
        /// Move to this exact version (X.Y.Z or X.Y.Z-suffix)
        #[arg(long)]
        version: Option<String>,
        /// Report the installed version, the target and whether an update is due; change nothing
        #[arg(long)]
        check: bool,
    },
    /// Admin: ask about a large file's stored bytes; changes nothing
    Assets {
        #[command(subcommand)]
        action: AssetsAction,
    },
    /// Admin: share one object store among the clones of this machine, so each object is on
    /// its disk once
    Objects {
        #[command(subcommand)]
        action: ObjectsAction,
    },
    /// Admin: prove a plugin keeps its contract, run as bay runs it; changes nothing
    Plugin {
        #[command(subcommand)]
        action: PluginAction,
    },
    /// Admin: the agent hook entry point (`bay hook <event>`), which `bay install` writes into the
    /// agent's settings; no one runs it by hand, so `bay --help` does not list it (0.4.0)
    #[command(hide = true)]
    Hook {
        /// The agent product's event, for example `tool.before`
        event: String,
    },
    /// Every command and flag on one page, grouped by who runs it; or the help of one command.
    /// With --json: the same list for programs, every reason code, and the JSON Schema of
    /// bay.result/1; or the part of one command or reason code
    Help {
        /// The command, for example `bay host` (default: bay itself); with --json, also a reason
        /// code, for example `CHECK_FAILED`
        #[arg(value_name = "COMMAND")]
        command: Vec<String>,
    },
}

/// `status --since [<CURSOR>]`: empty (from the start), or a cursor bay returned.
fn since_cursor(text: &str) -> Result<String, String> {
    if !text.is_empty() {
        bay::watch::Cursor::parse(text)?;
    }
    Ok(text.to_owned())
}

/// `bay enrol <class> <name> <public-key-file>`.
#[derive(Args)]
struct EnrolArgs {
    /// The key's class
    #[arg(value_parser = ["agent", "runner", "producer", "reviewer", "approver", "registry"])]
    class: String,
    /// The name the key is enrolled under
    name: String,
    /// The public key file (`<key>.pub`)
    #[arg(value_name = "PUBLIC_KEY_FILE", required_unless_present = "remove")]
    public_key: Option<PathBuf>,
    /// Remove the name's keys from its class instead, each recorded with --reason
    #[arg(long, requires = "reason", conflicts_with = "public_key")]
    remove: bool,
    /// With --remove: `rotated` keeps the key's past records verified; `revoked` (compromised)
    /// makes every record it signed unverified
    #[arg(long, value_name = "REASON", value_parser = ["rotated", "revoked"], requires = "remove")]
    reason: Option<String>,
}

/// `--wait[=SECONDS]`, the one flag `bay merge` and `bay undo` share. `Option<Option<_>>` is
/// clap's flag with an optional value: absent, present alone, or present with SECONDS.
#[derive(Args)]
#[allow(clippy::option_option)]
struct WaitArgs {
    /// Return the merge's outcome, instead of returning at once. The merge runs here when this
    /// checkout serves every environment its checks need; else a live runner that serves them all
    /// takes it, and the wait reads its outcome. A change behind another in line returns `queued`
    /// with its place at once. With SECONDS: watch it that long, in line too, then return while
    /// the run goes on
    #[arg(long, value_name = "SECONDS", num_args = 0..=1, require_equals = true)]
    wait: Option<Option<u64>>,
    /// Run next, alone, right behind the change merging now. bay decides at submit: granted, WHY
    /// is kept in the signed request and bay's log; with no other change in line, nothing is
    /// kept. Within the repository's `[expedite] per_day`, one at a time; refused at submit
    /// (`EXPEDITE_REFUSED`), the change waits its turn in line
    #[arg(long, value_name = "WHY", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    expedite: Option<String>,
}

impl WaitArgs {
    /// Whether to wait, and for how long at most: `None` waits for the outcome.
    fn wait(&self) -> (bool, Option<std::time::Duration>) {
        (
            self.wait.is_some(),
            self.wait.flatten().map(std::time::Duration::from_secs),
        )
    }
}

#[derive(Args)]
struct SetupArgs {
    /// The command that runs the tests (default: the one the project's own files name). Join two
    /// steps with &&
    #[arg(long, value_name = "COMMAND")]
    check: Option<String>,
    /// Let the check use the network (set by itself when a lockfile names packages)
    #[arg(long)]
    network: bool,
    /// The agent whose hooks to turn on (default: the one the project or this computer has, else claude)
    #[arg(long, value_parser = ["claude", "codex"])]
    agent: Option<String>,
    /// Run the check once, then write the files if it passed
    #[arg(long)]
    yes: bool,
}

#[derive(Args)]
struct InstallArgs {
    /// Only the machine's part: the binary and the skill. It never writes hook entries, a
    /// repository's agent settings or its Git config: hooks reach a clone with the project's
    /// tracked settings file. In global Git config it only renames an old bay key
    #[arg(long)]
    machine: bool,
    /// The repository's main branch, written to git config bay.main (default: what it holds,
    /// else the remote's default branch)
    #[arg(long = "main", value_name = "BRANCH", conflicts_with = "machine")]
    trunk: Option<String>,
    /// Main's remote, written to git config bay.remote (default: what it holds, else
    /// origin)
    #[arg(long, conflicts_with = "machine")]
    remote: Option<String>,
    /// Set this person up to approve changes, in one run on their own machine and in the
    /// project's clone: their keys are made if absent (never overwritten), enrolled, pushed and
    /// read back from the remote
    #[arg(long, value_name = "NAME", conflicts_with_all = ["machine", "trunk", "remote"])]
    approver: Option<String>,
}

#[derive(Args)]
// G1130: each bool is its own flag of the command; an enum would not read as one.
#[allow(clippy::struct_excessive_bools)]
struct TalkArgs {
    /// The agent who owes the reply (a person's name works too): lower-case letters, digits
    /// and -, never the name of an option that takes an id (show, round, answer, backbrief).
    /// Under [policy] signing = "approvals" any such name (a name no record names is sent with a
    /// warning); under "all" an agent the registry enrols, or a person it enrols as an approver
    #[arg(value_name = "AGENT")]
    actor: Option<String>,
    /// Send to the agent that merged this change (a change id or its commit on main), read from
    /// bay's merge record; then the one argument is the action
    #[arg(long, value_name = "CHANGE")]
    to_change: Option<String>,
    /// The action: the decision, the question or the change asked for
    what: Option<String>,
    /// Ask each of these as one round, one talk each (give it more than once); then the one
    /// argument is the action
    #[arg(long = "to", value_name = "AGENT", conflicts_with_all = ["to_change", "answer"])]
    to: Vec<String>,
    /// Ask every agent with a live session in this repository but you, as one round; then the
    /// one argument is the action
    #[arg(long, conflicts_with_all = ["to_change", "answer"])]
    to_live: bool,
    /// Show a round: one row per recipient, with its talk, its standing and its answer
    #[arg(long, value_name = "ID", conflicts_with_all = ["actor", "what", "to", "to_live",
        "to_change", "kind", "change", "artifact", "decision", "check", "follow_up", "decides",
        "context", "evidence", "supersedes", "expires", "target", "forecast", "commitment",
        "owns", "promises", "needs", "promise_evidence", "urgent", "no_reply", "first_time", "dry_run", "option",
        "multi_select", "answer", "show"])]
    round: Option<String>,
    /// delivery (one change or artifact), discovery (one decision) or reliability (one check);
    /// with none, the kind of the target given, else discovery
    #[arg(long, value_name = "KIND")]
    kind: Option<String>,
    /// Delivery: the change asked for
    #[arg(long, value_name = "CHANGE")]
    change: Vec<String>,
    /// Delivery: the artifact asked for
    #[arg(long, value_name = "PATH")]
    artifact: Vec<String>,
    /// Discovery: the decision asked for (with none, the action names it)
    #[arg(long, value_name = "DECISION")]
    decision: Vec<String>,
    /// Reliability: the check asked for
    #[arg(long, value_name = "CHECK")]
    check: Vec<String>,
    /// A question (`--decision question:<name>:<n>`): one choice a person answers from, `<label>`
    /// or `<label>=<description>` (give it once per choice, at most four)
    #[arg(long = "option", value_name = "LABEL[=DESCRIPTION]")]
    option: Vec<String>,
    /// With --option: the person may take more than one choice
    #[arg(long, requires = "option")]
    multi_select: bool,
    /// When the reply is owed, a UTC time after now (2026-10-19T12:00:00Z); with none, the
    /// policy's default time after sending (`[talk] follow_up_s`, one hour); with --backbrief,
    /// when the next one is
    #[arg(long, value_name = "TIME")]
    follow_up: Option<String>,
    /// The agent who decides if the two disagree (a person's name works too): a name as AGENT
    /// takes it (under "all" an enrolled agent or approver)
    #[arg(long, value_name = "AGENT")]
    decides: Option<String>,
    /// The sender's reading of the fact
    #[arg(long)]
    context: Option<String>,
    /// A pointer to evidence already in Git: a commit, a path or a change id (with --backbrief:
    /// what shows the status)
    #[arg(long)]
    evidence: Option<String>,
    /// The talk this one replaces (with --answer: the standing answer's commit)
    #[arg(long, value_name = "ID")]
    supersedes: Option<String>,
    /// After this UTC time the ask is void
    #[arg(long, value_name = "TIME")]
    expires: Option<String>,
    /// The result the sender intends (at most one of --target, --forecast, --commitment)
    #[arg(long)]
    target: Option<String>,
    /// The result the sender expects from evidence already in Git
    #[arg(long)]
    forecast: Option<String>,
    /// The result the recipient promises
    #[arg(long)]
    commitment: Option<String>,
    /// What the sender owns in this ask
    #[arg(long)]
    owns: Option<String>,
    /// What the sender promises in return
    #[arg(long)]
    promises: Option<String>,
    /// What the sender needs to go on
    #[arg(long)]
    needs: Option<String>,
    /// The evidence that will show the promise kept
    #[arg(long)]
    promise_evidence: Option<String>,
    /// Wait up to 90 s until the talk reached the recipient; exit 10 (`TALK_UNREAD`) when it did
    /// not. An agent in a long tool call sees it when that call ends. The talk stays sent either way
    #[arg(long)]
    urgent: bool,
    /// With --urgent: send and return at once, with no wait for the read; `bay talk --show <id>`
    /// says later whether it was read
    #[arg(long, requires = "urgent")]
    no_wait: bool,
    /// Tell the recipient something that owes no reply: it is told at its next turn, and the talk
    /// closes once it was read. An idle agent is not woken for it, unless `--urgent` is given too
    #[arg(long, conflicts_with_all = ["follow_up", "decides", "option"])]
    no_reply: bool,
    /// Send to a name that no talk, change or live session names yet; without it bay refuses such
    /// a name and gives the nearest ones
    #[arg(long)]
    first_time: bool,
    /// Run every refusal and commit nothing
    #[arg(long)]
    dry_run: bool,
    /// Answer the discovery talk with this id: `bay talk --answer <id> <value>`
    #[arg(long, value_name = "ID", conflicts_with_all = ["what", "to_change", "kind", "change",
        "artifact", "decision", "check", "follow_up", "decides", "context", "evidence",
        "expires", "target", "forecast", "commitment", "owns", "promises", "needs",
        "promise_evidence", "urgent", "no_reply", "first_time", "dry_run", "option", "multi_select", "backbrief"])]
    answer: Option<String>,
    /// With --answer: the decision value, in place of the argument
    #[arg(long, requires = "answer")]
    value: Option<String>,
    /// Read the talk with this id and every reply to it, in order; it writes no reply, and its
    /// fetch acks your new talks as status does
    #[arg(long, value_name = "ID", conflicts_with_all = ["actor", "what", "to_change", "kind",
        "change", "artifact", "decision", "check", "follow_up", "decides", "context", "evidence",
        "supersedes", "expires", "target", "forecast", "commitment", "owns", "promises", "needs",
        "promise_evidence", "urgent", "no_reply", "first_time", "dry_run", "option", "multi_select", "answer", "value", "to",
        "to_live", "backbrief"])]
    show: Option<String>,
    /// List the open talks that wait for this agent, oldest first (give it more than once for
    /// more agents): each one it owes a reply to or has not read. It marks none as read, and
    /// fails when the remote does not answer
    #[arg(long, value_name = "AGENT", conflicts_with_all = ["actor", "what", "to_change", "kind",
        "change", "artifact", "decision", "check", "follow_up", "decides", "context", "evidence",
        "supersedes", "expires", "target", "forecast", "commitment", "owns", "promises", "needs",
        "promise_evidence", "urgent", "no_reply", "first_time", "dry_run", "option", "multi_select", "answer", "value", "to",
        "to_live", "backbrief", "pass", "show", "round"])]
    waiting: Vec<String>,
    /// Reply to the delivery or reliability talk with this id: `bay talk --backbrief <id>
    /// <status>`, the status one of ready, blocked, validated or done
    #[arg(long, value_name = "ID", conflicts_with_all = ["what", "to_change", "kind", "change",
        "artifact", "decision", "check", "decides", "context", "supersedes", "expires",
        "target", "forecast", "commitment", "owns", "promises", "needs", "promise_evidence",
        "urgent", "no_reply", "first_time", "dry_run", "option", "multi_select", "answer", "to", "to_live", "round"])]
    backbrief: Option<String>,
    /// Hand the talk with this id on to another agent: `bay talk --pass <id> <agent> ["<note>"]`.
    /// That agent owes the reply, and the agent who asked hears it; you owe nothing more
    #[arg(long, value_name = "ID", conflicts_with_all = ["to", "to_live", "to_change", "kind",
        "change", "artifact", "decision", "check", "decides", "context", "evidence", "supersedes",
        "expires", "target", "forecast", "commitment", "owns", "promises", "needs",
        "promise_evidence", "urgent", "no_reply", "option", "multi_select", "answer", "value",
        "show", "round", "backbrief"])]
    pass: Option<String>,
    /// With --backbrief: the outcome as you read the ask (default: the status)
    #[arg(long, requires = "backbrief")]
    outcome: Option<String>,
    /// With --backbrief: your first step (default: the status)
    #[arg(long, requires = "backbrief")]
    first_step: Option<String>,
    /// With --backbrief: what is still unclear (default: nothing)
    #[arg(long, requires = "backbrief")]
    unclear: Option<String>,
    /// With --backbrief blocked: the reason code it waits on (`CHECK_FAILED`); blocked also
    /// needs a new --follow-up
    #[arg(long, value_name = "CODE", requires = "backbrief")]
    reason: Option<String>,
}

#[derive(Subcommand)]
enum HostAction {
    /// The host hook Git runs on a push (configured by `bay host`)
    #[command(hide = true)]
    Hook { event: String, args: Vec<String> },
    /// Keep an origin (`bay host --upstream`) and its hosted remote current, until stopped
    Serve {
        /// The origin's bare repository
        path: PathBuf,
        /// Make one whole pass and report it
        #[arg(long)]
        once: bool,
    },
    /// Take one landing sent by ssh into this origin (`bay merge` on another machine runs it)
    #[command(hide = true)]
    Take {
        /// The origin's bare repository
        path: String,
    },
    /// Make this origin the one that holds main, in place of its peer (`bay.peer`)
    Takeover {
        /// The origin's bare repository
        path: PathBuf,
        /// Take over even when this origin's copy of its peer is old: what the copy lacks is lost
        #[arg(long)]
        accept_loss: bool,
    },
    /// Hand main to this origin's peer while both answer: it takes no new push, sends the peer all
    /// it holds, and the peer's `bay host takeover` takes main
    Handover {
        /// The origin's bare repository
        path: PathBuf,
    },
}

/// `bay host <path>` (0.4.0: one word for one step), and the hidden host hook
/// that a host's own hook files call.
#[derive(Args)]
#[command(
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true,
    override_usage = "bay host <PATH> [--main <BRANCH>] [--object-format <FORMAT>] [--upstream <URL>]\n       bay host serve <PATH> [--once]\n       bay host takeover <PATH> [--accept-loss]\n       bay host handover <PATH>"
)]
struct HostArgs {
    #[command(subcommand)]
    action: Option<HostAction>,
    /// The bare repository to create
    #[arg(required = true)]
    path: Option<PathBuf>,
    /// The name of main
    #[arg(long = "main", value_name = "BRANCH", default_value = "main")]
    trunk: String,
    /// By default the object format of the repository bay runs in, else Git's default
    #[arg(long, value_parser = ["sha1", "sha256"])]
    object_format: Option<String>,
    /// Make the host a bay origin of this hosted remote: it sends the remote every push it
    /// takes (`bay host serve` keeps them current)
    #[arg(long, value_name = "URL")]
    upstream: Option<String>,
}

#[derive(Subcommand)]
enum LiveAction {
    /// Write this machine's summary of its sessions and push refs/bay/live/<machine>
    Push {
        /// Push only when the summary out no longer says what a reader decides on, or at its
        /// keep-alive (the agent hook starts it so)
        #[arg(long)]
        paced: bool,
    },
    /// Checkpoint a change's view and push its chain (started by the agent hook at a session's
    /// end and on its idle timer)
    Checkpoint { change: String },
    /// Poll the remote for a session (started by the agent hook, which waits for it a short
    /// while): accept this actor's talks, fetch the fleet's presence, close question talks
    Poll {
        /// Accept this actor's talks
        #[arg(long)]
        talks: bool,
        /// Fetch the fleet's presence
        #[arg(long)]
        fleet: bool,
        /// A question talk to close as ended (repeatable)
        #[arg(long = "end-question", value_name = "TALK")]
        end_question: Vec<String>,
        /// A question talk to close whose answer the question tool took (repeatable)
        #[arg(long = "answer-taken", value_name = "TALK")]
        answer_taken: Vec<String>,
    },
}

#[derive(Subcommand)]
enum EvidenceAction {
    /// Main's first-parent commits with no record of the kind from the producer about that
    /// commit (by commit, or by base tree and tree; never by tree alone)
    Missing {
        /// The record kind, for example `check` or `review`
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        kind: String,
        /// The producer whose records count
        #[arg(long, value_parser = bay::coverage::producer_name)]
        producer: String,
        /// List only the commits after this rev
        #[arg(long, value_name = "REV")]
        since: Option<String>,
    },
    /// Write a signed record about merges into main, as an outside producer or reviewer, or about
    /// a candidate, as an approver: one record per --commit, pushed once (a rerun with the same
    /// content writes nothing)
    Record {
        /// The record kind, for example `review` or `approval`; a `review` is signed by
        /// bay.reviewerKey, an `approval` or a `waiver` by bay.approverKey
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        kind: String,
        /// `pass`, `product_failure`, `infra_failure` or `unknown`; there is no default
        #[arg(long)]
        verdict: String,
        /// A merge the record is about (for an approval, the candidate commit the merge names);
        /// repeat for a range review
        #[arg(long = "commit", value_name = "COMMIT", required = true)]
        commits: Vec<String>,
        /// The check id the record answers; the kind when not named
        #[arg(long)]
        check: Option<String>,
        /// The environment of that check, as the policy names it (for a post check's record);
        /// an approval takes its approval check's, and any other record `any`, when not named
        #[arg(long)]
        environment: Option<String>,
        /// A `key=value` the record keeps as its inputs; repeatable
        #[arg(long = "input", value_name = "KEY=VALUE")]
        inputs: Vec<String>,
        /// A JSON object whose fields each record keeps inside its signed bytes (for example
        /// findings)
        #[arg(long, value_name = "FILE")]
        body: Option<std::path::PathBuf>,
        /// The writer's own version, part of the record's id; bay's version when not named
        #[arg(long)]
        version: Option<String>,
        /// Why, in the writer's words: kept in the signed record; a `waiver` needs one
        #[arg(long, value_name = "TEXT")]
        why: Option<String>,
    },
}

#[derive(Subcommand)]
enum AssetsAction {
    /// The remote's own store (66 E), as bay runs it when `[plugin.assets]` names no command:
    /// the assets plugin protocol, so no one types it
    #[command(hide = true)]
    Store {
        /// The remote's URL or path
        remote: String,
        /// `put`, `get`, `exists`, `purge` or `get-range`
        verb: String,
        /// The verb's arguments, as the plugin protocol gives them
        #[arg(allow_hyphen_values = true, trailing_var_arg = true)]
        args: Vec<String>,
    },
    /// Whether a store may purge an object: held when main's `[assets] hold` covers any path
    /// main's history ever saved it under. A store asks before every purge
    Held {
        /// The object's identity, `sha256:<64 hex>`
        id: String,
    },
}

#[derive(Subcommand)]
enum ObjectsAction {
    /// Borrow from this machine's object store: the store takes a copy of every object this
    /// clone reaches, and the clone deletes its own copies
    Join,
    /// Stop borrowing: copy back every object this clone needs, then leave the store. For a
    /// clone that is gone, only take it off the store
    Leave {
        /// The clone, when it is not this one
        path: Option<PathBuf>,
    },
    /// In each store of this machine, delete the objects no clone needs that are older than
    /// two weeks; when a clone cannot be read, delete nothing
    Prune,
}

#[derive(Subcommand)]
enum PluginAction {
    /// Run the contract cases of one plugin kind against a command; exits 0 only when every
    /// case passes
    Test(AdapterTestArgs),
}

#[derive(Args)]
struct AdapterTestArgs {
    /// The plugin kind: `check` (a policy's `[[check]]`), `wake` (`[plugin.wake] command`),
    /// `notify` (`[plugin.notify] command`) or `assets` (`[plugin.assets] command`)
    #[arg(value_parser = bay::adapter::KINDS)]
    kind: String,
    /// Check or assets: the entry's `timeout_s` (default: the policy's, or the plugin's)
    #[arg(long, value_name = "SECONDS")]
    timeout_s: Option<u64>,
    /// Check: the entry's `expected_minimum`
    #[arg(long, value_name = "N", default_value = "1")]
    expected_minimum: u64,
    /// Check: a directory of the entry's `path` (repeatable; default: the policy's default)
    #[arg(long = "path", value_name = "DIR")]
    path: Vec<String>,
    /// Check: a variable name of the entry's `env`, passed from this environment (repeatable)
    #[arg(long = "env", value_name = "NAME")]
    env: Vec<String>,
    /// Check: another plugin path the command reads, relative to the repository (repeatable)
    #[arg(long = "with", value_name = "PATH")]
    with: Vec<String>,
    /// The plugin's command, as the config or policy names it: a program path relative to
    /// the repository, then its arguments
    #[arg(last = true, required = true, value_name = "COMMAND")]
    command: Vec<String>,
}

#[derive(Subcommand)]
enum RunnerAction {
    /// Drive queued operations to an outcome on this machine
    ///
    /// Post checks. Each post check of the policy runs on main's tip on one live runner: of the
    /// runners that serve its environment (and that its `producers` lists, when it lists any),
    /// the one with the highest weight, the first 8 bytes of sha256 of
    /// "<check>\0<environment>\0<runner>" read as a number. A runner that runs a post check in
    /// that environment stands aside, so the check goes to the heaviest free runner; a runner
    /// that runs the check keeps it. Another runner runs it once the owner's presence reads
    /// stale past its lease, or the owner gave no answer within the check's timeout. A tip one
    /// producer answered is left to it. --once --check runs one post check, once, outside this.
    Run {
        /// Make one pass and exit
        #[arg(long)]
        once: bool,
        /// Seconds between passes, at most: the next starts at once when the line's head moves
        #[arg(long, default_value = "10")]
        interval_s: u64,
        /// With --once: run this post check alone, as this runner's producer, whichever runner
        /// the election names; it writes one record and changes no runner's claims
        #[arg(long, requires = "once", value_name = "CHECK")]
        check: Option<String>,
        /// With --check: the commit of main's first-parent line it runs on (main's tip by default)
        #[arg(long, requires = "check", value_name = "REV")]
        tip: Option<String>,
    },
    /// Write a service that keeps `bay runner run` running for this repository (a launchd
    /// agent on macOS, a systemd user unit on Linux), and print the one command that starts it
    Install {
        /// Show the service file and write nothing
        #[arg(long)]
        print: bool,
        /// Replace a service file that is already there
        #[arg(long)]
        force: bool,
    },
    /// Ask this clone's runner to stop between operations, once its post work ends, so its
    /// service starts it again with the service's settings
    Drain {
        /// Take back a stop or a hold asked before: a held runner goes on
        #[arg(long, conflicts_with = "hold")]
        cancel: bool,
        /// Keep the runner stopped, across restarts too, until --cancel
        #[arg(long)]
        hold: bool,
    },
}

/// The `CONFIG_MISSING` refusal of a command that needs the trunk or policy, so needs the
/// `.bay/config.toml` committed at trunk, before anything else the
/// command does.
/// The host, doctor's box rows, install, update and the agent hook do not.
/// G714: a listing whose store stands as its saved answer was built from is that answer, read
/// with no Git: the config it was built under is still the one at trunk.
fn saved_listing(cli: &Cli) -> Option<BayResult> {
    let Command::Status {
        change,
        all: false,
        // G1350: another actor's changes are never the reader's own saved listing.
        actor: None,
        lineage: None,
        branches: false,
        since: None,
        deadline,
        green_tip: false,
        checks: false,
        waits: false,
        stuck: false,
        ..
    } = &cli.command
    else {
        return None;
    };
    // G778: a read that waits for nothing is answered before the config is read.
    if *deadline == Some(0) {
        return bay::status::from_store(&cli.dir, change.as_deref());
    }
    if change.is_some() {
        return None;
    }
    bay::status::saved_listing(
        &cli.dir,
        deadline.map_or_else(bay::status::default_deadline, Duration::from_secs),
    )
}

fn config_refusal(cli: &Cli) -> Option<BayResult> {
    // `status --all` never fetches (G49): it reads the config without a fetch itself, and so
    // does `status --actor` (G1350).
    let needs_config = !matches!(
        cli.command,
        Command::Status { all: true, .. }
            | Command::Status { actor: Some(_), .. }
            | Command::Host(_)
            | Command::Doctor { .. }
            | Command::Install(_)
            | Command::Setup(_)
            | Command::Update { .. }
            | Command::Hook { .. }
            | Command::Sweep { .. }
            | Command::Tidy
            | Command::VirtualTree { .. }
            | Command::Plugin { .. }
            | Command::Objects { .. }
            | Command::Assets {
                action: AssetsAction::Store { .. }
            }
            | Command::Help { .. }
    );
    needs_config
        .then(|| bay::repo::Repo::config_missing(&cli.dir))
        .flatten()
        .map(|mut refusal| {
            bay::agent_sandbox::explain(&mut refusal);
            refusal
        })
}

/// `bay host`: the result of a host's creation or of an origin's service, or the exit code of
/// the host hook.
fn host(dir: &std::path::Path, args: HostArgs) -> Result<BayResult, ExitCode> {
    match args.action {
        Some(HostAction::Hook { event, args }) => {
            Err(ExitCode::from(bay::host::hook(&event, &args)))
        }
        Some(HostAction::Serve { path, once }) => {
            bay::logline::for_a_log();
            Ok(bay::origin::serve(&path, once))
        }
        Some(HostAction::Takeover { path, accept_loss }) => {
            Ok(bay::origin::peer::takeover(&path, accept_loss))
        }
        Some(HostAction::Handover { path }) => Ok(bay::origin::peer::handover(&path)),
        Some(HostAction::Take { path }) => Err(ExitCode::from(bay::inplace::ssh::serve(&path))),
        None => {
            let path = args
                .path
                .expect("clap requires the path without a subcommand");
            Ok(bay::host::init(
                dir,
                &path,
                &args.trunk,
                args.object_format.as_deref(),
                args.upstream.as_deref(),
            ))
        }
    }
}

fn install(dir: &std::path::Path, args: InstallArgs) -> BayResult {
    if let Some(name) = &args.approver {
        return bay::setup::approver(dir, name);
    }
    let trunk = bay::install::Trunk {
        trunk: args.trunk,
        remote: args.remote,
    };
    bay::install::install_with(dir, args.machine, &trunk)
}

/// The command line. The file every child `bay` starts from is resolved now, before an update
/// can replace the running one; the executor pins its own first (`bay::update::pin_own_binary`).
/// G738: when this command began, taken as its arguments are read.
static BEGAN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn parse() -> Cli {
    BEGAN.get_or_init(std::time::Instant::now);
    // R6 (2026-10-22): `bay --help` is the page `bay help` prints (G303), grouped for
    // people, agents and admins; `bay <command> --help` stays clap's help of that command.
    match page_asked(std::env::args_os().skip(1)) {
        Some(Page::Whole) => {
            print!("{}", bay::guide::guide(Cli::command()));
            std::process::exit(0);
        }
        // Still a usage error, on stderr: a script that lost its command must not read success.
        Some(Page::First) => {
            eprint!("{}", bay::guide::first_page());
            std::process::exit(2);
        }
        None => {}
    }
    let cli = Cli::try_parse().unwrap_or_else(|error| {
        let now = retired(&error);
        if error.use_stderr() && json_asked(std::env::args_os().skip(1)) {
            let text = now.clone().unwrap_or_else(|| error.render().to_string());
            print!("{}", shown(&misused(&text), true, false).out);
        }
        if let Some(now) = now {
            eprintln!("{now}");
            std::process::exit(2);
        }
        error.exit()
    });
    if !matches!(cli.command, Command::Runner { .. }) {
        let _ = bay::update::own_binary();
    }
    cli
}

/// Whether `words`, a command line clap refused, asks for the document: `--json` before any `--`.
fn json_asked(words: impl Iterator<Item = std::ffi::OsString>) -> bool {
    words
        .take_while(|word| word != "--")
        .any(|word| word == "--json")
}

/// G1371: the document of a command line bay cannot read, from what clap says of it, `text`. An
/// agent reads stdout alone, and a mistyped flag left it empty. The exit code stays 2.
fn misused(text: &str) -> BayResult {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    let mut why = first.strip_prefix("error: ").unwrap_or(first).to_owned();
    // The arguments that are missing are on the lines below, one each.
    let mut listed = why.ends_with(':');
    let mut detail = serde_json::json!({});
    for line in lines {
        if let Some(tip) = line.strip_prefix("tip: ") {
            detail["tip"] = tip.into();
        } else if let Some(usage) = line.strip_prefix("Usage: ") {
            detail["usage"] = usage.into();
            listed = false;
        } else if listed {
            why.push(' ');
            why.push_str(line);
        }
    }
    detail["why"] = why.into();
    BayResult::blocked(bay::result::Reason::CommandInvalid).with_detail(detail)
}

/// G1365: what a command renamed in 0.3.0 is called now. Clap suggests the nearest spelling, and
/// for `land` that is `abandon`, the opposite of what its caller wants.
fn retired(error: &clap::Error) -> Option<String> {
    use clap::error::{ContextKind, ContextValue};
    let Some(ContextValue::String(name)) = error.get(ContextKind::InvalidSubcommand) else {
        return None;
    };
    let now = match name.as_str() {
        "land" => "bay merge",
        "watch" => "bay status --since",
        "executor" => "bay runner",
        "adapter" => "bay plugin",
        _ => return None,
    };
    Some(format!(
        "error: `bay {name}` is now `{now}`

Run `{now}`. Nothing was changed."
    ))
}

/// A page bay prints for a command line that names no command.
enum Page {
    /// `bay --help` (or `-h`): every command.
    Whole,
    /// `bay` alone: the few commands to begin with.
    First,
}

/// The page `words`, a command line with no command, asks for: only bay's global options
/// (`-C <PATH>`, `--json`) may be beside it. `bay --json` alone is a program's mistake, which
/// clap answers.
fn page_asked(mut words: impl Iterator<Item = std::ffi::OsString>) -> Option<Page> {
    let (mut help, mut json) = (false, false);
    while let Some(word) = words.next() {
        if word == "--help" || word == "-h" {
            help = true;
        } else if word == "--json" {
            json = true;
        } else if word == "-C" {
            let _ = words.next();
        } else if !word.to_string_lossy().starts_with("-C") {
            return None;
        }
    }
    match (help, json) {
        (true, _) => Some(Page::Whole),
        (false, false) => Some(Page::First),
        (false, true) => None,
    }
}

/// Whether stdout is a terminal a person reads. A debug build's tests say so with
/// `BAY_TEST_STDOUT_TERMINAL`, since a test holds no terminal; a release build never reads it.
fn stdout_is_terminal() -> bool {
    use std::io::IsTerminal;
    std::io::stdout().is_terminal()
        || (bay::version::TEST_HOOKS && std::env::var_os("BAY_TEST_STDOUT_TERMINAL").is_some())
}

/// Whether a person may read stderr live (G961): a terminal, or the test hook.
fn stderr_is_terminal() -> bool {
    use std::io::IsTerminal;
    std::io::stderr().is_terminal()
        || (bay::version::TEST_HOOKS && std::env::var_os("BAY_TEST_STDERR_TERMINAL").is_some())
}

/// `bay runner run`: its result, then, between operations, the new version in its place.
fn executor_run(dir: &std::path::Path, json: bool, once: bool, interval_s: u64) -> ExitCode {
    bay::logline::for_a_log();
    let result = bay::executor::run(dir, once, std::time::Duration::from_secs(interval_s));
    bay::coord::after_command();
    let code = render(&result, json);
    // G1065: a view shadow ends before the executor moves to a new binary or returns.
    bay::check::view_shadow::wait();
    // Returns only when the executor does not move, or cannot.
    bay::executor::reexec(&result);
    code
}

/// `bay approve` or `bay reject`: the approval its arguments ask for.
/// A command whose answer is its own exit code, never a bay result: the sweep's child, the packs' compaction, and a
/// virtual tree's command (125 when the view failed).
fn own_exit(dir: &std::path::Path, command: Command) -> ExitCode {
    match command {
        Command::Sweep { change } => {
            bay::status::sweep_child(dir, change.as_deref());
            ExitCode::SUCCESS
        }
        Command::Tidy => {
            bay::packs::tidy::run(dir);
            ExitCode::SUCCESS
        }
        Command::VirtualTree {
            rev,
            mount,
            read_set,
            layer,
            inside,
            command,
        } => {
            let at = (mount.as_path(), layer.as_deref());
            let code = if inside {
                bay::check::virtual_tree::serve(dir, &rev, at, &read_set, &command)
            } else {
                bay::check::virtual_tree::run(dir, &rev, at, &read_set, &command)
            };
            ExitCode::from(code)
        }
        _ => unreachable!("own_exit takes a sweep or a virtual tree command"),
    }
}

fn approve_change(dir: &std::path::Path, command: Command) -> BayResult {
    let (change, reject, waive, why) = match command {
        Command::Approve { change, waive, why } => (change, false, waive, why),
        Command::Reject { change, why } => (change, true, None, why),
        _ => unreachable!("approve_change takes an approve or reject command"),
    };
    bay::approve::approve(
        dir,
        &bay::approve::Approve {
            change,
            reject,
            waive,
            why,
        },
    )
}

/// `bay abandon [CHANGE]` (G301): the abandon request; with no change, the change of the view
/// bay runs in.
fn abandon(
    dir: &std::path::Path,
    change: Option<&str>,
    why: Option<&str>,
    adopt: bool,
) -> BayResult {
    // G1142: clap holds `--adopt` to a named change and a reason.
    if adopt && let (Some(change), Some(why)) = (change, why) {
        return bay::start::give_up(dir, change, why);
    }
    bay::publish::land(dir, change, false, None, Some(why), None)
}

/// `bay save`: the request its arguments make.
fn save_change(dir: &std::path::Path, command: Command) -> BayResult {
    let Command::Save {
        intent,
        message,
        paths,
        commit,
        no_wait,
    } = command
    else {
        unreachable!("save takes a save command")
    };
    bay::save::save(
        dir,
        &bay::save::SaveRequest {
            intent,
            message,
            paths,
            commit,
            wait: !no_wait,
        },
    )
}

/// `bay enrol`: the key its arguments name.
fn enrol(dir: &std::path::Path, args: EnrolArgs) -> BayResult {
    bay::enrol::enrol(
        dir,
        &bay::enrol::Enrol {
            class: args.class,
            name: args.name,
            public_key: args.public_key,
            remove: args
                .reason
                .as_deref()
                .and_then(bay::registry::Removed::named),
        },
    )
}

/// `bay merge`: a branch's commits (`--from`), else the change, said in `--message` when given.
fn merge(
    dir: &std::path::Path,
    change: Option<&str>,
    from: Option<&str>,
    message: Option<&str>,
    how: &WaitArgs,
) -> BayResult {
    let (wait, observe) = how.wait();
    let expedite = how.expedite.as_deref();
    match from {
        Some(branch) => merge_from(dir, branch, wait, observe, expedite),
        None => bay::publish::land_with(
            dir,
            change,
            wait,
            observe,
            None,
            expedite,
            message.map_or(bay::publish::Draft::View, bay::publish::Draft::Said),
        ),
    }
}

/// `bay merge --from <branch>`: a branch made outside bay (a dependency bot's, a scheduled
/// job's) taken in and merged in one step. It is `bay start <branch> --from <branch>`, whose
/// paths are the branch's own (G268), then `bay merge` of that change: a start that does not
/// end in a view is its own answer.
fn merge_from(
    dir: &std::path::Path,
    branch: &str,
    wait: bool,
    observe: Option<std::time::Duration>,
    expedite: Option<&str>,
) -> BayResult {
    let intent = branch
        .trim_start_matches("refs/heads/")
        .trim_start_matches("refs/remotes/")
        .to_owned();
    let started = bay::start::start(
        dir,
        &bay::start::StartRequest {
            intent: Some(intent),
            new: false,
            intent_revision: "1".to_owned(),
            part: None,
            paths: Vec::new(),
            inputs: Vec::new(),
            resume: None,
            reverts: None,
            fixes: None,
            lane: None,
            from: Some(branch.to_owned()),
            after: Vec::new(),
            saved: None,
            adopt: false,
            give_up: false,
        },
    );
    let Some(view) = started
        .detail
        .as_ref()
        .and_then(|detail| detail["view"].as_str())
        .map(std::path::PathBuf::from)
    else {
        return started;
    };
    bay::publish::land(&view, None, wait, observe, None, expedite)
}

/// `bay start`: the request its arguments make.
fn start_change(dir: &std::path::Path, command: Command) -> BayResult {
    let Command::Start {
        intent,
        paths,
        inputs,
        dry_run,
        new,
        fixes,
        lane,
        from,
        after,
        adopt,
        part,
    } = command
    else {
        unreachable!("start_change takes a start command");
    };
    if dry_run {
        return bay::start::preview(dir, &bay::start::declared_paths(paths), &inputs);
    }
    bay::start::start(
        dir,
        &bay::start::StartRequest {
            intent: Some(intent),
            new,
            intent_revision: "1".to_owned(),
            part,
            paths: bay::start::declared_paths(paths),
            inputs,
            resume: None,
            reverts: None,
            fixes,
            lane,
            from,
            after,
            saved: None,
            adopt,
            give_up: false,
        },
    )
}

/// `bay hook <event>`: the agent product's hook, which follows its exit protocol.
fn hook(dir: &std::path::Path, event: String) -> ExitCode {
    // The hook ends its wait for the remote in time for the product to read
    // what it says.
    let budget = bay::agent_hook::budget(&event);
    if let Some(budget) = budget {
        bay::deadline::set(std::time::Instant::now() + budget);
    }
    // The agent hook follows the agent product's exit protocol: for
    // Claude Code, exit 2 denies. The payload adapter decides (agent_hook.rs).
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    // G158 (decided 2026-11-20, Code Mode): bay denies only on purpose. A fault of
    // its own (a panic) or a hook that runs past its deadline answers allow, never the
    // product's failure: a wait to the entry's timeout, or under a site's
    // `onFailure: "block"` a refusal; main's guard judges every change.
    let Some(budget) = budget else {
        let outcome = bay::agent_hook::dispatch(&event, &input, dir);
        bay::live::after_event(dir, &input);
        print!("{}", outcome.stdout);
        eprint!("{}", outcome.stderr);
        return ExitCode::from(outcome.exit);
    };
    std::panic::set_hook(Box::new(|_| {}));
    let (send, answer) = std::sync::mpsc::channel();
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(|| {
            bay::agent_hook::test_fault();
            let outcome = bay::agent_hook::dispatch(&event, &input, &dir);
            bay::live::after_event(&dir, &input);
            outcome
        });
        let _ = send.send(outcome);
    });
    if let Ok(Ok(outcome)) = answer.recv_timeout(budget + bay::agent_hook::ANSWER_MARGIN) {
        print!("{}", outcome.stdout);
        eprint!("{}", outcome.stderr);
        return ExitCode::from(outcome.exit);
    }
    // Past the deadline the judging thread may still run: the process ends with the answer.
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(0)
}

fn objects(dir: &std::path::Path, action: ObjectsAction) -> BayResult {
    match action {
        ObjectsAction::Join => bay::objects::join(dir),
        ObjectsAction::Leave { path } => bay::objects::leave(dir, path.as_deref()),
        ObjectsAction::Prune => bay::objects::prune(),
    }
}

fn undo(dir: &std::path::Path, change: &str, message: Option<&str>, how: &WaitArgs) -> BayResult {
    let (wait, observe) = how.wait();
    let words = message.map_or(bay::publish::Draft::View, bay::publish::Draft::Said);
    bay::undo::undo(dir, change, wait, observe, how.expedite.as_deref(), words)
}

/// `bay abandon` and `bay pause`: the change is given up, or waits with a reason.
fn set_aside(dir: &std::path::Path, command: Command) -> BayResult {
    match command {
        Command::Abandon { change, why, adopt } => {
            abandon(dir, change.as_deref(), why.as_deref(), adopt)
        }
        Command::Pause {
            change,
            waits_for,
            why,
            over: _,
        } => bay::pause::pause(dir, change.as_deref(), waits_for.as_deref(), why.as_deref()),
        _ => unreachable!("set_aside takes an abandon or a pause command"),
    }
}

/// `bay setup` (G1347).
fn set_up(dir: &std::path::Path, args: SetupArgs) -> BayResult {
    bay::first_setup::setup(
        dir,
        &bay::first_setup::Ask {
            check: args.check,
            network: args.network,
            yes: args.yes,
            agent: args.agent,
        },
    )
}

/// G1411: the answer of a command run where bay may push branches only ([`bay::cloud`]); `None`
/// anywhere else, and for a command that reads, or tends this machine alone.
fn in_cloud(cli: &Cli) -> Option<BayResult> {
    use bay::cloud::refused;
    if !bay::cloud::on() {
        return None;
    }
    Some(match &cli.command {
        Command::Merge {
            change: Some(_), ..
        } => refused("merge <change>"),
        Command::Merge { from: Some(_), .. } => refused("merge --from"),
        Command::Merge { wait, .. } if wait.expedite.is_some() => refused("merge --expedite"),
        Command::Merge { message, wait, .. } => bay::cloud::merge(
            &cli.dir,
            message.as_deref(),
            wait.wait.map(bay::cloud::wait),
        ),
        Command::Status {
            change: None,
            all: false,
            actor: None,
            lineage: None,
            branches: false,
            since: None,
            green_tip: false,
            checks: false,
            waits: false,
            stuck: false,
            otlp: false,
            ..
        } => bay::cloud::status(&cli.dir),
        Command::Start { .. } => refused("start"),
        Command::Save { .. } => refused("save"),
        Command::Undo { .. } => refused("undo"),
        Command::Share { .. } => refused("share"),
        Command::Abandon { .. } => refused("abandon"),
        Command::Pause { .. } => refused("pause"),
        Command::Approve { .. } => refused("approve"),
        Command::Reject { .. } => refused("reject"),
        Command::Talk(args) => cloud_talk(&cli.dir, args),
        Command::Runner { .. } => refused("runner"),
        Command::Prune { .. } => refused("prune"),
        Command::Enrol(_) => refused("enrol"),
        Command::Evidence {
            action: EvidenceAction::Record { .. },
        } => refused("evidence record"),
        Command::Live { .. } => refused("live"),
        Command::Sweep { .. } => refused("sweep"),
        // Named one by one, so a new command is judged here before it compiles.
        Command::Waiting
        | Command::Status { .. }
        | Command::Queue { .. }
        | Command::Follow { .. }
        | Command::Look { .. }
        | Command::Doctor { .. }
        | Command::Setup(_)
        | Command::Install(_)
        | Command::Host(_)
        | Command::Tidy
        | Command::VirtualTree { .. }
        | Command::Evidence { .. }
        | Command::Update { .. }
        | Command::Assets { .. }
        | Command::Objects { .. }
        | Command::Plugin { .. }
        | Command::Hook { .. }
        | Command::Help { .. } => return None,
    })
}

/// G1419: `bay talk` where bay may push branches only: a plain talk, a reply, or a read of one.
fn cloud_talk(dir: &std::path::Path, args: &TalkArgs) -> BayResult {
    use bay::cloud_talk::{Words, show, talk};
    if let Some(id) = &args.show {
        return show(dir, id);
    }
    let more = args.kind.is_some()
        || args.follow_up.is_some()
        || args.decides.is_some()
        || args.context.is_some()
        || args.evidence.is_some()
        || args.supersedes.is_some()
        || args.expires.is_some()
        || args.target.is_some()
        || args.forecast.is_some()
        || args.commitment.is_some()
        || args.owns.is_some()
        || args.promises.is_some()
        || args.needs.is_some()
        || args.promise_evidence.is_some()
        || args.outcome.is_some()
        || args.first_step.is_some()
        || args.unclear.is_some()
        || args.reason.is_some()
        || args.to_change.is_some()
        || args.round.is_some()
        || args.pass.is_some()
        || args.to_live
        || args.urgent
        || args.first_time
        || args.dry_run;
    let lists = [
        &args.to,
        &args.change,
        &args.artifact,
        &args.decision,
        &args.check,
        &args.option,
        &args.waiting,
    ];
    let words = match (&args.answer, &args.backbrief, &args.actor, &args.what) {
        (Some(id), None, value, None) => {
            args.value
                .as_ref()
                .or(value.as_ref())
                .map(|value| Words::Answer {
                    talk: id.clone(),
                    value: value.clone(),
                })
        }
        (None, Some(id), Some(status), None) => Some(Words::Backbrief {
            talk: id.clone(),
            status: status.clone(),
        }),
        (None, None, Some(to), Some(what)) => Some(Words::Talk {
            to: to.clone(),
            what: what.clone(),
            no_reply: args.no_reply,
        }),
        _ => None,
    };
    match words {
        Some(words) if !more && lists.iter().all(|list| list.is_empty()) => talk(dir, &words),
        _ => bay::cloud_talk::unknown(),
    }
}

/// G1386: a looping runner's clone is mended before anything here reads its config.
fn mend_first(cli: &Cli) {
    if let Command::Runner {
        action:
            RunnerAction::Run {
                once: false,
                check: None,
                ..
            },
    } = &cli.command
    {
        bay::logline::for_a_log();
        bay::executor::mend(&cli.dir);
    }
}

fn main() -> ExitCode {
    bay::git::resolve_routes_with(bay::repo::resolve_route);
    let cli = parse();
    let (otlp, short) = (otlp_of(&cli.command), shortened(&cli));
    mend_first(&cli);
    if let Some(mut answer) = in_cloud(&cli).or_else(|| saved_listing(&cli)) {
        bay::update::auto();
        bay::status::shorten(&mut answer, short.as_deref());
        return finish_as(&cli.dir, &answer, cli.json, otlp.as_ref());
    }
    if let Some(refusal) = config_refusal(&cli) {
        return render(&refusal, cli.json);
    }
    let mut result = match cli.command {
        start @ Command::Start { .. } => start_change(&cli.dir, start),
        save @ Command::Save { .. } => save_change(&cli.dir, save),
        Command::Waiting => bay::approve::waiting(&cli.dir),
        approve @ (Command::Approve { .. } | Command::Reject { .. }) => {
            approve_change(&cli.dir, approve)
        }
        Command::Undo {
            change,
            message,
            wait: how,
        } => undo(&cli.dir, &change, message.as_deref(), &how),
        Command::Share {
            change,
            bundle,
            remote,
        } => bay::share::share(&cli.dir, &change, bundle.as_deref(), remote.as_deref()),
        Command::Merge {
            change,
            from,
            message,
            wait: how,
        } => merge(
            &cli.dir,
            change.as_deref(),
            from.as_deref(),
            message.as_deref(),
            &how,
        ),
        command @ (Command::Abandon { .. } | Command::Pause { .. }) => set_aside(&cli.dir, command),
        Command::Host(args) => match host(&cli.dir, args) {
            Ok(result) => result,
            Err(code) => return code,
        },
        Command::Runner {
            action:
                RunnerAction::Run {
                    check: Some(check),
                    tip,
                    ..
                },
        } => bay::executor::run_check(&cli.dir, &check, tip.as_deref()),
        Command::Runner {
            action: RunnerAction::Run {
                once, interval_s, ..
            },
        } => return executor_run(&cli.dir, cli.json, once, interval_s),
        Command::Runner {
            action: RunnerAction::Install { print, force },
        } => bay::service::install(&cli.dir, &bay::service::Request { print, force }),
        Command::Runner {
            action: RunnerAction::Drain { cancel, hold },
        } => bay::executor::drain(&cli.dir, cancel, hold),
        Command::Live { action } => live(&cli.dir, action),
        command @ (Command::Sweep { .. } | Command::Tidy | Command::VirtualTree { .. }) => {
            return own_exit(&cli.dir, command);
        }
        command @ Command::Status { .. } => status(&cli.dir, command),
        Command::Queue { deadline } => queue(&cli.dir, deadline),
        // The one prune: the request `status --branches` makes, deleting (G302).
        Command::Prune { stale_days } => heads(&cli.dir, true, stale_days),
        Command::Talk(args) => talk(&cli.dir, *args),
        Command::Follow { stop } => bay::follow::verb(&cli.dir, stop),
        Command::Look { rev, paths, end } => bay::look::verb(&cli.dir, rev.as_deref(), &paths, end),
        Command::Evidence { action } => evidence(&cli.dir, action),
        Command::Enrol(args) => enrol(&cli.dir, args),
        Command::Doctor { role, deadline } => doctor_by(&cli.dir, role.as_deref(), deadline),
        Command::Install(args) => install(&cli.dir, args),
        Command::Setup(args) => set_up(&cli.dir, args),
        Command::Update { version, check } => {
            bay::update::update(&bay::update::Request { version, check })
        }
        Command::Assets {
            action: AssetsAction::Held { id },
        } => bay::assets::held_answer(&cli.dir, &id),
        Command::Assets {
            action: AssetsAction::Store { remote, verb, args },
        } => {
            // The plugin protocol, not a bay result: its exit code and its stdout.
            let code = bay::assets::store::run(&remote, &verb, &args);
            return ExitCode::from(u8::try_from(code).unwrap_or(1));
        }
        Command::Objects { action } => objects(&cli.dir, action),
        Command::Plugin { action } => plugin(&cli.dir, action),
        Command::Help { command } => return help(&command, cli.json),
        Command::Hook { event } => return hook(&cli.dir, event),
    };
    after_command(&mut result, short.as_deref());
    finish_as(&cli.dir, &result, cli.json, otlp.as_ref())
}

/// What follows each command before its result is shown.
fn after_command(result: &mut BayResult, short: Option<&[String]>) {
    // A command that fetched trunk leaves the coordination cache the `tool.before` hook reads;
    // a hook never writes it.
    bay::coord::after_command();
    bay::status::shorten(result, short);
    bay::agent_sandbox::explain(result);
}

/// G1366: whose rows a plain `bay status` keeps, the reader's own and those of `--actor`, when
/// its listing is the short one: read through a pipe, with neither `--json` nor `--all`.
fn shortened(cli: &Cli) -> Option<Vec<String>> {
    let Command::Status {
        all: false,
        otlp: false,
        actor,
        ..
    } = &cli.command
    else {
        return None;
    };
    (!cli.json).then(|| {
        std::iter::once(bay::change::actor_name())
            .chain(actor.clone())
            .collect()
    })
}

/// What `bay status --otlp` writes in place of the result under `command`; `None` under
/// any other command.
fn otlp_of(command: &Command) -> Option<Otlp> {
    match command {
        Command::Status {
            otlp: true, change, ..
        } => Some(change.clone().map_or(Otlp::Flow, Otlp::Trace)),
        _ => None,
    }
}

/// What `bay status --otlp` writes in place of the result.
enum Otlp {
    /// The flow of work, as one metrics document (G1218).
    Flow,
    /// The trace of this change, as one traces document (G1223).
    Trace(String),
}

/// G1218: under `bay status --otlp`, a listing's flow of work as one OTLP/JSON metrics document
/// on stdout ([`bay::otlp`]), in place of the result; G1223: with a change, its trace
/// ([`bay::trace::document`]). A listing that holds neither fails, and says why. Any other
/// result is rendered by [`finish`].
fn finish_as(
    dir: &std::path::Path,
    result: &BayResult,
    json: bool,
    otlp: Option<&Otlp>,
) -> ExitCode {
    let Some(otlp) = otlp.filter(|_| result.decision == bay::result::Decision::Ok) else {
        return finish(dir, result, json);
    };
    let repo = bay::repo::Repo::open_quick(dir).ok();
    // The hosted remote's URL names the repository (`vcs.repository.url.full`), and the
    // machine's name its own figures (G1222).
    let url = repo
        .as_ref()
        .and_then(|repo| repo.git.remote_url(repo.remote()).ok().flatten());
    let document = match otlp {
        Otlp::Flow => {
            let now = bay::live::unix_now();
            let machine = repo
                .as_ref()
                .and_then(|repo| bay::live::machine(&repo.git).ok())
                .and_then(|name| bay::otlp::machine(dir, &name, now));
            bay::otlp::document(result, url.as_deref(), machine, now)
                .ok_or_else(|| bay::otlp::unread(result))
        }
        Otlp::Trace(change) => bay::trace::document(result, change, url.as_deref()),
    };
    match document {
        Ok(document) => {
            let shown = Shown {
                how: "otlp",
                out: format!("{document}\n"),
                err: String::new(),
                code: ExitCode::SUCCESS,
            };
            finish_shown(dir, result, shown)
        }
        Err(why) => finish(dir, &BayResult::failed(why), json),
    }
}

/// G738: records where the command's time went, then renders its result.
fn finish(dir: &std::path::Path, result: &BayResult, json: bool) -> ExitCode {
    finish_shown(dir, result, shown(result, json, stderr_is_terminal()))
}

/// [`finish`] of a result already shown as `shown`.
fn finish_shown(dir: &std::path::Path, result: &BayResult, shown: Shown) -> ExitCode {
    spent(
        dir,
        result,
        *BEGAN.get_or_init(std::time::Instant::now),
        &shown,
    );
    // G873: an agent's session that left an operation queued hears its outcome at its idle wait.
    bay::awaiting::note(dir, result);
    let code = shown.write();
    // S7 step 2 (G1065): a view shadow still running writes its line before the process ends.
    bay::check::view_shadow::wait();
    code
}

/// `bay help [COMMAND]`: with no command, every command, subcommand and flag on one page
/// (`bay::guide`, G303); with one, the help `bay COMMAND --help` prints; with `--json`, the
/// contract (`bay::contract`), or its part for one command or reason code (G1365). All are read
/// from this command line.
fn help(command: &[String], json: bool) -> ExitCode {
    if json && command.is_empty() {
        return render(&bay::contract::contract(Cli::command()), true);
    }
    if json && let Some(part) = bay::contract::part(Cli::command(), command) {
        return render(&part, true);
    }
    if command.is_empty() {
        print!("{}", bay::guide::guide(Cli::command()));
        return ExitCode::SUCCESS;
    }
    let args = std::iter::once("bay".to_owned())
        .chain(command.iter().cloned())
        .chain(std::iter::once("--help".to_owned()));
    // Prints the help and exits 0, as `--help` does; an unknown command is a usage error.
    let _ = Cli::command().get_matches_from(args);
    ExitCode::SUCCESS
}

/// `bay doctor`, then the daily update check.
/// G756: `bay queue`, from this machine's copy at `--deadline 0`.
fn queue(dir: &std::path::Path, deadline: Option<u64>) -> BayResult {
    bound(deadline);
    bay::line::queue(dir, deadline == Some(0))
}

/// G756: `bay doctor`; at `--deadline 0`, this machine's last verdict, probing nothing.
fn doctor_by(dir: &std::path::Path, role: Option<&str>, deadline: Option<u64>) -> BayResult {
    if deadline == Some(0) {
        return bay::doctor::saved(dir);
    }
    bound(deadline);
    doctor(dir, role)
}

/// G756: a command's `--deadline`: no call to the remote starts after it.
fn bound(deadline: Option<u64>) {
    if let Some(seconds) = deadline {
        bay::deadline::set(std::time::Instant::now() + std::time::Duration::from_secs(seconds));
    }
}

fn doctor(dir: &std::path::Path, role: Option<&str>) -> BayResult {
    let result = bay::doctor::doctor_as(dir, role == Some("runner"));
    bay::update::auto();
    result
}

/// `bay plugin test <kind> -- <command...>`: the conformance kit, which changes nothing.
fn plugin(dir: &std::path::Path, action: PluginAction) -> BayResult {
    let PluginAction::Test(args) = action;
    bay::adapter::test(
        dir,
        &bay::adapter::Test {
            kind: args.kind,
            command: args.command,
            timeout_s: args.timeout_s,
            expected_minimum: args.expected_minimum,
            path: args.path,
            env: args.env,
            with: args.with,
        },
    )
}

/// `bay evidence <action>`.
/// The hidden `bay live` commands a hook starts: push the live summary, or checkpoint a draft.
fn live(dir: &std::path::Path, action: LiveAction) -> BayResult {
    match action {
        LiveAction::Push { paced } => bay::live::push(dir, paced),
        LiveAction::Checkpoint { change } => bay::start::checkpoint(dir, &change),
        LiveAction::Poll {
            talks,
            fleet,
            end_question,
            answer_taken,
        } => bay::hook_poll::run(dir, talks, fleet, &end_question, &answer_taken),
    }
}

/// The census of the remote's branches, and with `prune` the prune of the landed ones: the one
/// path of `bay status --branches` and `bay prune` (G302).
fn heads(dir: &std::path::Path, prune: bool, stale_days: Option<u64>) -> BayResult {
    bay::heads::heads(dir, &bay::heads::Request { prune, stale_days })
}

/// `bay status` and its read-only views: the fleet map, stranded work, lineage pairs, every
/// head, or one change's state (which alone may start the daily update check).
fn status(dir: &std::path::Path, command: Command) -> BayResult {
    let Command::Status {
        change,
        all,
        actor,
        lineage,
        branches: every_branch,
        stale_days,
        since,
        merged,
        deadline,
        green_tip,
        checks,
        waits,
        stuck,
        otlp: _,
    } = command
    else {
        unreachable!("status takes a status command");
    };
    if green_tip {
        return bay::green_tip::green_tip(dir);
    }
    if checks {
        return bay::check_refusals::checks(dir);
    }
    if waits {
        return bay::waits::waits(dir);
    }
    if stuck {
        return bay::stuck::stuck(dir);
    }
    if every_branch {
        return heads(dir, false, stale_days);
    }
    if all {
        return bay::fleet::fleet(dir);
    }
    if let Some(actor) = actor {
        return bay::status::of_actor(dir, &actor, deadline == Some(0));
    }
    // 0.3.0: what `bay status --since` was; an empty cursor reads from the start.
    if let Some(since) = since {
        // `since_cursor` parsed it already: a bad cursor is a usage error.
        let cursor = Some(since.as_str())
            .filter(|text| !text.is_empty())
            .and_then(|text| bay::watch::Cursor::parse(text).ok());
        return if merged {
            bay::watch::landed(dir, cursor.as_ref())
        } else {
            bay::watch::watch(dir, cursor.as_ref())
        };
    }
    if let Some(range) = lineage {
        return bay::lineage::lineage(dir, Some(range.as_str()));
    }
    let deadline = deadline.map_or_else(bay::status::default_deadline, Duration::from_secs);
    let result = bay::status::status(dir, change.as_deref(), deadline);
    bay::update::auto();
    result
}

fn evidence(dir: &std::path::Path, action: EvidenceAction) -> BayResult {
    match action {
        EvidenceAction::Missing {
            kind,
            producer,
            since,
        } => bay::coverage::missing(
            dir,
            &bay::coverage::Missing {
                kind,
                producer,
                since,
            },
        ),
        EvidenceAction::Record {
            kind,
            verdict,
            commits,
            check,
            environment,
            inputs,
            body,
            version,
            why,
        } => bay::outside::record(
            dir,
            &bay::outside::Record {
                kind,
                verdict,
                commits,
                check,
                environment,
                inputs,
                body,
                version,
                why,
            },
        ),
    }
}

/// `bay talk`: an answer with `--answer`, a backbrief with `--backbrief`, a hand-on with `--pass`,
/// a round's table with
/// `--round`, one talk and its replies with `--show`, the talks that wait for an agent with
/// `--waiting`, else one ask. The argument after a reply's
/// id is its value or its status.
fn talk(dir: &std::path::Path, args: TalkArgs) -> BayResult {
    if let Some(round) = &args.round {
        return bay::talk::round(dir, round);
    }
    if let Some(talk) = args.show {
        return bay::talk::show(dir, &talk);
    }
    if !args.waiting.is_empty() {
        return bay::talk::waiting(dir, &args.waiting);
    }
    if let Some(talk) = args.pass {
        return bay::talk::pass(
            dir,
            &bay::talk::Pass {
                talk,
                who: args.actor,
                note: args.what,
                follow_up: args.follow_up,
                first_time: args.first_time,
                dry_run: args.dry_run,
            },
        );
    }
    if let Some(talk) = args.answer {
        return bay::talk::answer(
            dir,
            &bay::talk::Answer {
                talk,
                argument: args.actor,
                value: args.value,
                supersedes: args.supersedes,
            },
        );
    }
    if let Some(talk) = args.backbrief {
        return bay::talk::backbrief(
            dir,
            &bay::talk::Backbrief {
                talk,
                status: args.actor,
                outcome: args.outcome,
                first_step: args.first_step,
                unclear: args.unclear,
                evidence: args.evidence,
                follow_up: args.follow_up,
                reason: args.reason,
            },
        );
    }
    // With --to-change, --to or --to-live the recipients are named, so a single argument is
    // the action.
    let named = args.to_change.is_some() || !args.to.is_empty() || args.to_live;
    let (who, what) = match (named, args.what) {
        (true, None) => (None, args.actor),
        (_, what) => (args.actor, what),
    };
    // G1130: a question's choices from the command, as the question tool's hook sends them.
    let options: Vec<serde_json::Value> = args
        .option
        .iter()
        .map(String::as_str)
        .map(talk_option)
        .collect();
    let multi_select = (!options.is_empty()).then_some(args.multi_select);
    bay::talk::talk(
        dir,
        &bay::talk::Ask {
            who,
            what,
            kind: args.kind,
            change: args.change,
            artifact: args.artifact,
            decision: args.decision,
            check: args.check,
            follow_up: args.follow_up,
            decides: args.decides,
            context: args.context,
            evidence: args.evidence,
            supersedes: args.supersedes,
            expires: args.expires,
            target: args.target,
            forecast: args.forecast,
            commitment: args.commitment,
            owns: args.owns,
            promises: args.promises,
            needs: args.needs,
            promise_evidence: args.promise_evidence,
            urgent: args.urgent,
            no_wait: args.no_wait,
            no_reply: args.no_reply,
            first_time: args.first_time,
            dry_run: args.dry_run,
            to_change: args.to_change,
            to: args.to,
            to_live: args.to_live,
            options: (!options.is_empty()).then(|| serde_json::Value::from(options)),
            multi_select,
            ..bay::talk::Ask::default()
        },
    )
}

/// G1130: one `--option` of `bay talk`, `<label>` or `<label>=<description>`, as a question talk's
/// option.
fn talk_option(option: &str) -> serde_json::Value {
    match option.split_once('=') {
        Some((label, description)) => {
            serde_json::json!({"label": label, "description": description})
        }
        None => serde_json::json!({"label": option}),
    }
}

/// B2 for the config: a result judged by an older config than main's says so, as
/// `detail.config_used` (`bay::config::fallback`).
fn with_config_used(text: String) -> String {
    let Some(used) = bay::config::fallback() else {
        return text;
    };
    let Ok(mut document) = serde_json::from_str::<serde_json::Value>(&text) else {
        return text;
    };
    if document["detail"].is_null() {
        document["detail"] = serde_json::json!({});
    }
    let Some(detail) = document["detail"].as_object_mut() else {
        return text;
    };
    detail.insert("config_used".to_owned(), used);
    serde_json::to_string(&document).map_or(text, |line| line + "\n")
}

/// G738: one line of where this command's time went, in the store it ran in.
fn spent(dir: &std::path::Path, result: &BayResult, began: std::time::Instant, shown: &Shown) {
    // The command's own word: the first argument that is no option and no option's value.
    let mut words = std::env::args().skip(1);
    let mut command = String::from("bay");
    while let Some(word) = words.next() {
        if word == "-C" {
            words.next();
        } else if !word.starts_with('-') {
            command = word;
            break;
        }
    }
    let decision = serde_json::to_value(result.decision)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let output = bay::spent::Output {
        how: shown.how,
        stdout: shown.out.len(),
        stderr: shown.err.len(),
        stderr_terminal: std::io::IsTerminal::is_terminal(&std::io::stderr()),
        stale_s: result.detail.as_ref().and_then(bay::spent::stale_of),
    };
    bay::spent::record(dir, &command, &decision, began, &output);
}

/// What a command writes when it ends: its stdout and stderr text, how it chose them, and its
/// exit code. Built before anything is written, so its sizes are recorded (G893) even when a
/// reader closes the pipe early.
struct Shown {
    how: &'static str,
    out: String,
    err: String,
    code: ExitCode,
}

impl Shown {
    fn write(self) -> ExitCode {
        print!("{}", self.out);
        bay::logline::write(&self.err);
        self.code
    }
}

fn render(result: &BayResult, json: bool) -> ExitCode {
    shown(result, json, stderr_is_terminal()).write()
}

fn shown(result: &BayResult, json: bool, stderr_terminal: bool) -> Shown {
    // G313 (2026-10-22): a person at a terminal reads the plain sentence
    // first, with no document; a program reads stdout through a pipe, or passes `--json`, and
    // always gets the result document, with human text on stderr.
    let code = ExitCode::from(u8::try_from(result.decision.exit_code()).unwrap_or(20));
    if !json && stdout_is_terminal() {
        return Shown {
            how: "terminal",
            out: result.to_terminal(),
            err: String::new(),
            code,
        };
    }
    match result.to_json() {
        Ok(text) => Shown {
            how: if json { "json" } else { "pipe" },
            out: with_config_used(text),
            // G961 (2026-11-28): the human copy is for a person who reads stderr
            // live. When stderr is not a terminal either, a program captures both streams and
            // has the document, so a copy only doubles what it reads.
            err: if json || !stderr_terminal {
                String::new()
            } else {
                result.to_human()
            },
            code,
        },
        Err(error) => Shown {
            how: "error",
            out: String::new(),
            err: format!("result serialization failed: {error}\n"),
            code: ExitCode::from(20),
        },
    }
}
