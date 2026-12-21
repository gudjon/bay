//! S7, the reuse measure (G1252; the owner's ruling of 2026-12-21). It decides nothing.
//!
//! S7's next step (G1253) uses the record of a whole-tree check again on a later candidate when
//! no path the check opened changed between the two. First this module measures how often that
//! would serve a candidate, and whether the earlier verdict would have been right. After each
//! run of a check on a view whose read set has no fault (a check the box runs on a view, G1094,
//! or a shadow whose run had the real run's verdict and units, G1065), bay compares the set with
//! the candidates of the check's last [`KEPT`] runs on this clone, keeps the run, and writes one
//! line to stderr (a runner's journal):
//!
//! `bay: check <id> on <commit> reuse measure over <n> earlier: strict <pick>; loose <pick>;
//! newest <commit> unchanged|changed at <kind> <path>; <ms> ms`, then `; <k> not compared: <why>`
//! when the trees of `<k>` earlier runs cannot be compared. `<pick>` is `none`, or the newest
//! earlier run whose candidate leaves every path of the set unchanged under that rule, as
//! `<commit> verdict <then>/<now> same|DIFFERS|DIFFERS (units)`: `DIFFERS (units)` when the
//! verdicts agree and the units do not. `newest` says what stops the newest earlier run, by the
//! strict rule: the first path by name that changed, and how the set holds it: `read`, `absent`,
//! `present`, or `listed` for an entry of a directory the command listed. A run with no earlier
//! run says `reuse measure: no earlier run`, and a run bay does not measure says `reuse measure:
//! not measured: <why>`: one that reads the commit or history (`inputs`), or whose verdict is
//! neither `pass` nor `product_failure`.
//!
//! What changed is read from the trees: `git diff-tree` of the two candidates, and the state of
//! each directory above a changed path. A path the command opened (`read`) changed when its mode
//! or object did; a name it looked up in vain (`absent`) when the earlier tree has it; an entry
//! of a directory it listed when one tree lacks it or its type changed. A name it found
//! (`present`) changed, by the strict rule, when its type, mode or size did, as a lookup shows
//! them. By the loose rule, a found name in a directory the command listed, and did not open,
//! changed only when its type did: a walk that lists a tree gets the attributes of every entry
//! and uses few of them. Each line gives both rules, so G1253 can choose one on the numbers.
//!
//! The set is the later run's. A command that answers one input one way opens the same paths on
//! two trees when what it saw of them is the same on both: when no path of the later set
//! changed, the earlier run's set was the same set. What the set does not hold is not compared:
//! the request, which names the commit; the listing bay gives the check; the time of the view's
//! files, which is the commit's; the clock and the network. A run that depends on one of them
//! shows as `DIFFERS`. The check's adapter, made from the base outside the view, is in the key of
//! the history, with the check's id, environment and fixtures and the policy's manifest digest:
//! a run under another of them is no earlier run.
//!
//! The history is `<common dir>/bay/reuse-measure/<key>`: one line a run, `<commit> <verdict>
//! <units digest>`, the newest last. A run of a candidate it holds replaces that line. Git reads
//! only what the store holds: the measure fetches nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::Candidate;
use super::view_shadow::word;
use crate::evidence::Verdict;
use crate::git::Git;
use crate::policy::{CheckEntry, Policy};

/// The earlier runs of a check its history keeps: the newest.
pub(super) const KEPT: usize = 8;

/// The most bytes of a path the line gives.
const PATH_MAX: usize = 120;

/// Git reads only what the store holds, and a path names itself, never a pattern.
const ENV: [(&str, &str); 2] = [("GIT_NO_LAZY_FETCH", "1"), ("GIT_LITERAL_PATHSPECS", "1")];

/// One run the history holds: its candidate, its verdict, and the digest of its units.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Run {
    commit: String,
    verdict: String,
    units: String,
}

/// Measures the run of `entry` on `candidate` that just ended on a view whose read set is
/// `set`, judged `verdict` with `units`, against the check's earlier runs on this clone; keeps
/// the run, and writes the line. A fault of the measure is said on the line, and never touches
/// the run.
pub(super) fn after(
    git: &Git,
    (policy, entry): (&Policy, &CheckEntry),
    candidate: &Candidate,
    set: &Value,
    (verdict, units): (Verdict, &BTreeSet<(String, &'static str)>),
) {
    let head = format!(
        "bay: check {} on {} reuse measure",
        entry.id,
        super::short(candidate.commit)
    );
    if !entry.inputs.is_empty() {
        crate::stderr_line!(
            "{head}: not measured: it reads {}",
            entry.inputs.join(" and ")
        );
        return;
    }
    if !matches!(verdict, Verdict::Pass | Verdict::ProductFailure) {
        crate::stderr_line!("{head}: not measured: its verdict is {}", word(verdict));
        return;
    }
    let started = Instant::now();
    let file = match history(git, policy, entry, candidate.base) {
        Ok(file) => file,
        Err(why) => {
            crate::stderr_line!("{head}: not measured: {why}");
            return;
        }
    };
    let now = Run {
        commit: candidate.commit.to_owned(),
        verdict: word(verdict).to_owned(),
        units: digest(units),
    };
    let earlier = read(&file);
    let text = measure(git, &Set::of(set), &earlier, &now);
    keep(&file, earlier, now);
    crate::stderr_line!("{head}{text}; {} ms", started.elapsed().as_millis());
}

/// What the line says after its head (`: no earlier run`, or ` over …`), for `now` against the
/// `earlier` runs, oldest first.
fn measure(git: &Git, set: &Set, earlier: &[Run], now: &Run) -> String {
    let mut compared = Vec::new();
    let (mut considered, mut failed, mut first_why) = (0, 0, None);
    for then in earlier
        .iter()
        .rev()
        .filter(|then| then.commit != now.commit)
    {
        considered += 1;
        match compare(git, set, &then.commit, &now.commit) {
            Ok(changed) => compared.push((then, changed)),
            Err(why) => {
                failed += 1;
                if first_why.is_none() {
                    first_why = Some(why);
                }
            }
        }
    }
    text(now, &compared, considered, failed, first_why.as_deref())
}

/// The line's text: `compared` holds each earlier run that could be compared, newest first.
fn text(
    now: &Run,
    compared: &[(&Run, Changed)],
    considered: usize,
    failed: usize,
    why: Option<&str>,
) -> String {
    if considered == 0 {
        return ": no earlier run".to_owned();
    }
    let pick = |loose: bool| {
        compared
            .iter()
            .find(|(_, changed)| {
                if loose {
                    changed.loose.is_none()
                } else {
                    changed.strict.is_none()
                }
            })
            .map_or_else(|| "none".to_owned(), |(then, _)| verdicts(then, now))
    };
    let mut line = format!(
        " over {considered} earlier: strict {}; loose {}; newest ",
        pick(false),
        pick(true)
    );
    match compared.first() {
        Some((then, changed)) => {
            line.push_str(super::short(&then.commit));
            match &changed.strict {
                None => line.push_str(" unchanged"),
                Some((kind, path)) => {
                    let _ = write!(line, " changed at {} {}", kind.word(), shown(path));
                }
            }
        }
        None => line.push_str("not compared"),
    }
    if failed > 0 {
        let _ = write!(
            line,
            "; {failed} not compared: {}",
            why.map_or_else(|| "?".to_owned(), shown)
        );
    }
    line
}

/// `<commit> verdict <then>/<now> same|DIFFERS|DIFFERS (units)`.
fn verdicts(then: &Run, now: &Run) -> String {
    let outcome = if then.verdict != now.verdict {
        "DIFFERS"
    } else if then.units != now.units {
        "DIFFERS (units)"
    } else {
        "same"
    };
    format!(
        "{} verdict {}/{} {outcome}",
        super::short(&then.commit),
        then.verdict,
        now.verdict
    )
}

/// `path` as the line gives it: each control character a `?`, at most [`PATH_MAX`] bytes.
fn shown(path: &str) -> String {
    let mut shown = String::new();
    for character in path.chars() {
        let character = if character.is_control() {
            '?'
        } else {
            character
        };
        if shown.len() + character.len_utf8() > PATH_MAX {
            break;
        }
        shown.push(character);
    }
    shown
}

/// The digest of a run's units, `<id>\t<verdict>` each: the first 8 bytes of its SHA-256, in hex.
fn digest(units: &BTreeSet<(String, &'static str)>) -> String {
    let mut hasher = Sha256::new();
    for (id, verdict) in units {
        hasher.update(id.as_bytes());
        hasher.update(b"\t");
        hasher.update(verdict.as_bytes());
        hasher.update(b"\n");
    }
    crate::agent_settings::hex(&hasher.finalize().to_vec()[..8])
}

/// The file of the check's history on this clone: its key is the check's id, environment and
/// fixtures, the policy's manifest digest, and the entries of its adapter in `base`.
fn history(git: &Git, policy: &Policy, entry: &CheckEntry, base: &str) -> Result<PathBuf, String> {
    let mut args = vec!["ls-tree", "-z", "--full-tree", base, "--"];
    args.extend(entry.adapter.iter().map(|path| path.trim_end_matches('/')));
    let adapter = git
        .run_bytes(&args, &ENV, None)
        .map_err(|error| format!("its adapter cannot be read: {}", error.message()))?;
    let mut hasher = Sha256::new();
    for part in [
        "bay.reuse-measure/1",
        entry.id.as_str(),
        entry.environment.as_str(),
        policy.manifest_digest.as_str(),
    ]
    .into_iter()
    .chain(entry.fixtures.iter().map(String::as_str))
    {
        hasher.update(part.as_bytes());
        hasher.update(b"\0");
    }
    hasher.update(&adapter);
    let key = crate::agent_settings::hex(&hasher.finalize().to_vec()[..8]);
    let common = git
        .common_dir()
        .map_err(|error| format!("its clone has no common dir: {}", error.message()))?;
    Ok(Path::new(&common)
        .join("bay")
        .join("reuse-measure")
        .join(key))
}

/// The runs `file` holds, oldest first: none when it is absent or unreadable, and a line that
/// is not a run is left out.
fn read(file: &Path) -> Vec<Run> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let (Some(commit), Some(verdict), Some(units), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return None;
            };
            crate::compact::is_object_id(commit).then(|| Run {
                commit: commit.to_owned(),
                verdict: verdict.to_owned(),
                units: units.to_owned(),
            })
        })
        .collect()
}

/// Writes `earlier` and then `now` to `file`, whole, the newest [`KEPT`] runs: a run of `now`'s
/// candidate is replaced. Best effort: a history that cannot be written loses this run.
fn keep(file: &Path, mut earlier: Vec<Run>, now: Run) {
    earlier.retain(|then| then.commit != now.commit);
    earlier.push(now);
    let from = earlier.len().saturating_sub(KEPT);
    let mut text = String::new();
    for run in &earlier[from..] {
        let _ = writeln!(text, "{} {} {}", run.commit, run.verdict, run.units);
    }
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    let kept = std::fs::write(&tmp, text).is_ok() && crate::durable::rename(&tmp, file).is_ok();
    if !kept {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// What a read set holds ([`super::virtual_tree`]), each path from the tree's root, `""` the root.
#[derive(Debug, Default)]
struct Set {
    read: BTreeSet<String>,
    present: BTreeSet<String>,
    absent: BTreeSet<String>,
    listed: BTreeSet<String>,
}

impl Set {
    fn of(value: &Value) -> Self {
        let names = |key: &str| -> BTreeSet<String> {
            value[key]
                .as_array()
                .map(|names| {
                    names
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            read: names("read"),
            present: names("present"),
            absent: names("absent"),
            listed: names("listed"),
        }
    }

    /// How the set holds `name`, the first that applies: opened, looked up in vain, found, or an
    /// entry of a listed directory. `None`: the command never saw it.
    fn holds(&self, name: &str) -> Option<Kind> {
        if self.read.contains(name) {
            Some(Kind::Read)
        } else if self.absent.contains(name) {
            Some(Kind::Absent)
        } else if self.present.contains(name) {
            Some(Kind::Present)
        } else if self.listed.contains(parent(name)) {
            Some(Kind::Listed)
        } else {
            None
        }
    }
}

/// How a read set holds a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Read,
    Absent,
    Present,
    Listed,
}

impl Kind {
    const fn word(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Absent => "absent",
            Self::Present => "present",
            Self::Listed => "listed",
        }
    }
}

/// The directory that holds `name`: `""`, the root, for a name at the top.
fn parent(name: &str) -> &str {
    name.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// A name's state in one tree.
#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Absent,
    Dir,
    /// An entry that is no directory: its mode and object.
    Entry {
        mode: String,
        id: String,
    },
    /// A state Git could not give: it is the same as none.
    Unknown,
}

impl State {
    fn of(mode: &str, id: &str) -> Self {
        match mode {
            "000000" => Self::Absent,
            "040000" => Self::Dir,
            _ => Self::Entry {
                mode: mode.to_owned(),
                id: id.to_owned(),
            },
        }
    }

    /// The type a lookup shows.
    fn class(&self) -> Option<&'static str> {
        match self {
            Self::Absent => Some("absent"),
            Self::Dir => Some("dir"),
            Self::Entry { mode, .. } => Some(match mode.as_str() {
                "120000" => "link",
                "160000" => "module",
                _ => "file",
            }),
            Self::Unknown => None,
        }
    }
}

/// Whether `then` and `now` are known and the same.
fn same(then: &State, now: &State) -> bool {
    then == now && *now != State::Unknown
}

/// Whether `then` and `now` are known and of one type.
fn same_class(then: &State, now: &State) -> bool {
    matches!((then.class(), now.class()), (Some(a), Some(b)) if a == b)
}

/// The first name, by name, that changed for the set, with how the set holds it: by the strict
/// rule and by the loose one. `None`: nothing the set holds changed.
#[derive(Debug, Default, PartialEq, Eq)]
struct Changed {
    strict: Option<(Kind, String)>,
    loose: Option<(Kind, String)>,
}

/// What changed for `set` between the trees of the commits `then` and `now`.
fn compare(git: &Git, set: &Set, then: &str, now: &str) -> Result<Changed, String> {
    if !crate::compact::is_object_id(then) || !crate::compact::is_object_id(now) {
        return Err("a commit is no object id".to_owned());
    }
    let raw = git
        .run_bytes(
            &["diff-tree", "-r", "-z", "--no-renames", then, now],
            &ENV,
            None,
        )
        .map_err(|error| error.message())?;
    let diff = changes(&raw)?;
    // Each changed path, and each directory above one, that the set holds.
    let mut touched: BTreeMap<String, Kind> = BTreeMap::new();
    for path in diff.keys() {
        let mut name = path.as_str();
        while !name.is_empty() {
            if let Some(kind) = set.holds(name) {
                touched.insert(name.to_owned(), kind);
            }
            name = parent(name);
        }
    }
    let states = states(git, (then, now), &diff, &touched)?;
    let sizes = sizes(git, &touched, &states)?;
    let mut changed = Changed::default();
    for (name, kind) in &touched {
        let (old, new) = &states[name];
        let strict = match kind {
            Kind::Read => !same(old, new),
            Kind::Absent => *old != State::Absent || *new != State::Absent,
            Kind::Present => found_changed(old, new, &sizes),
            Kind::Listed => !same_class(old, new),
        };
        let loose = if *kind == Kind::Present && set.listed.contains(parent(name)) {
            !same_class(old, new) || *new == State::Absent
        } else {
            strict
        };
        if strict && changed.strict.is_none() {
            changed.strict = Some((*kind, name.clone()));
        }
        if loose {
            changed.loose = Some((*kind, name.clone()));
            // A name the loose rule finds changed the strict rule finds changed too.
            break;
        }
    }
    Ok(changed)
}

/// Whether a name the command found changed, by the strict rule: its type, mode or size, as a
/// lookup shows them. A found name the later tree lacks, or a state Git could not give, changed.
fn found_changed(old: &State, new: &State, sizes: &BTreeMap<String, u64>) -> bool {
    if !same_class(old, new) || *new == State::Absent {
        return true;
    }
    match (old, new) {
        (
            State::Entry {
                mode: old_mode,
                id: old_id,
            },
            State::Entry {
                mode: new_mode,
                id: new_id,
            },
        ) => {
            if old_mode != new_mode {
                return true;
            }
            if old_id == new_id || old_mode == "160000" {
                return false;
            }
            !matches!(
                (sizes.get(old_id), sizes.get(new_id)),
                (Some(old_size), Some(new_size)) if old_size == new_size
            )
        }
        (State::Dir, State::Dir) => false,
        _ => true,
    }
}

/// The paths `git diff-tree -r -z` names in `raw`, each with its state in the earlier tree and in
/// the later one.
fn changes(raw: &[u8]) -> Result<BTreeMap<String, (State, State)>, String> {
    let mut fields = raw.split(|byte| *byte == 0);
    let mut changes = BTreeMap::new();
    while let Some(meta) = fields.next() {
        if meta.is_empty() {
            continue;
        }
        let meta = std::str::from_utf8(meta).map_err(|_| "diff-tree said no text".to_owned())?;
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, old_id, new_id, _] = parts[..] else {
            return Err(format!("diff-tree said {}", shown(meta)));
        };
        let path = fields.next().ok_or("diff-tree named no path")?;
        let path = String::from_utf8(path.to_vec()).map_err(|_| "a changed path is not UTF-8")?;
        changes.insert(
            path,
            (State::of(old_mode, old_id), State::of(new_mode, new_id)),
        );
    }
    Ok(changes)
}

/// The state of each `touched` name in the trees of `commits`. The diff gives an entry's; where
/// it names none (a directory above a changed path, or a side it names absent, where a directory
/// may be), `git cat-file` says whether the tree holds a directory there. No blob is read: a
/// name is a blob in a tree only where the diff names it.
fn states(
    git: &Git,
    commits: (&str, &str),
    diff: &BTreeMap<String, (State, State)>,
    touched: &BTreeMap<String, Kind>,
) -> Result<BTreeMap<String, (State, State)>, String> {
    let mut states: BTreeMap<String, (State, State)> = BTreeMap::new();
    let mut asked: Vec<(String, bool)> = Vec::new();
    let mut input = String::new();
    for name in touched.keys() {
        let known = diff
            .get(name)
            .cloned()
            .unwrap_or((State::Absent, State::Absent));
        for (later, state) in [(false, &known.0), (true, &known.1)] {
            if *state != State::Absent {
                continue;
            }
            if name.contains('\n') {
                continue;
            }
            let commit = if later { commits.1 } else { commits.0 };
            let _ = writeln!(input, "{commit}:{name}");
            asked.push((name.clone(), later));
        }
        let unknown = |state: &State| {
            if *state == State::Absent && name.contains('\n') {
                State::Unknown
            } else {
                state.clone()
            }
        };
        states.insert(name.clone(), (unknown(&known.0), unknown(&known.1)));
    }
    if asked.is_empty() {
        return Ok(states);
    }
    let answer = git
        .run_with(
            &["cat-file", "--batch-check=%(objecttype)"],
            &ENV,
            Some(input.as_bytes()),
        )
        .map_err(|error| error.message())?;
    let lines: Vec<&str> = answer.lines().collect();
    if lines.len() != asked.len() {
        return Err("cat-file gave too few answers".to_owned());
    }
    for ((name, later), line) in asked.iter().zip(lines) {
        let state = if line.ends_with(" missing") {
            State::Absent
        } else if line == "tree" {
            State::Dir
        } else {
            State::Unknown
        };
        if let Some(pair) = states.get_mut(name) {
            if *later {
                pair.1 = state;
            } else {
                pair.0 = state;
            }
        }
    }
    Ok(states)
}

/// The size of each object a found name's strict rule compares: of a file or link the command
/// found whose object changed and whose mode did not. An object the store lacks has none.
fn sizes(
    git: &Git,
    touched: &BTreeMap<String, Kind>,
    states: &BTreeMap<String, (State, State)>,
) -> Result<BTreeMap<String, u64>, String> {
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for (name, kind) in touched {
        if *kind != Kind::Present {
            continue;
        }
        if let Some((
            State::Entry {
                mode: old_mode,
                id: old_id,
            },
            State::Entry {
                mode: new_mode,
                id: new_id,
            },
        )) = states.get(name)
            && old_mode == new_mode
            && old_id != new_id
            && old_mode != "160000"
        {
            ids.insert(old_id);
            ids.insert(new_id);
        }
    }
    let mut sizes = BTreeMap::new();
    if ids.is_empty() {
        return Ok(sizes);
    }
    let mut input = String::new();
    for id in &ids {
        input.push_str(id);
        input.push('\n');
    }
    let answer = git
        .run_with(
            &["cat-file", "--batch-check=%(objectname) %(objectsize)"],
            &ENV,
            Some(input.as_bytes()),
        )
        .map_err(|error| error.message())?;
    for line in answer.lines() {
        if let Some((id, size)) = line.split_once(' ')
            && let Ok(size) = size.parse()
        {
            sizes.insert(id.to_owned(), size);
        }
    }
    Ok(sizes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Changed, KEPT, Kind, Run, Set, compare, keep, read, text};
    use crate::git::Git;
    use serde_json::json;
    use std::path::Path;
    use std::process::Command;

    /// A repository whose each commit holds exactly the files a test gives it.
    struct Repo {
        dir: tempfile::TempDir,
    }

    impl Repo {
        fn new() -> Self {
            let repo = Self {
                dir: tempfile::TempDir::new().unwrap(),
            };
            repo.git(&["init", "-q"]);
            repo
        }

        fn git(&self, args: &[&str]) -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(self.dir.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        }

        /// Commits a tree of exactly `files`: a content `x:<text>` is an executable file, and
        /// `-><target>` a link. Returns the commit.
        fn commit(&self, files: &[(&str, &str)]) -> String {
            use std::os::unix::fs::PermissionsExt as _;
            for entry in std::fs::read_dir(self.dir.path()).unwrap() {
                let path = entry.unwrap().path();
                if path.file_name().is_some_and(|name| name == ".git") {
                    continue;
                }
                if path.is_dir() && !path.is_symlink() {
                    std::fs::remove_dir_all(&path).unwrap();
                } else {
                    std::fs::remove_file(&path).unwrap();
                }
            }
            for (name, content) in files {
                let path = self.dir.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                if let Some(target) = content.strip_prefix("->") {
                    std::os::unix::fs::symlink(target, &path).unwrap();
                } else if let Some(text) = content.strip_prefix("x:") {
                    std::fs::write(&path, text).unwrap();
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                        .unwrap();
                } else {
                    std::fs::write(&path, content).unwrap();
                }
            }
            self.git(&["add", "."]);
            self.git(&["commit", "-q", "--allow-empty", "-m", "c"]);
            self.git(&["rev-parse", "HEAD"])
        }

        fn handle(&self) -> Git {
            Git::new(self.dir.path())
        }
    }

    fn set(read: &[&str], present: &[&str], absent: &[&str], listed: &[&str]) -> Set {
        Set::of(&json!({"read": read, "present": present, "absent": absent, "listed": listed}))
    }

    fn at(kind: Kind, path: &str) -> (Kind, String) {
        (kind, path.to_owned())
    }

    #[test]
    fn a_change_the_command_never_saw_leaves_the_run_unchanged() {
        // GIVEN a command that opened src/a.rs and listed src, and a later tree that changes
        // only a file in another directory
        let repo = Repo::new();
        let then = repo.commit(&[("src/a.rs", "a"), ("docs/g.md", "g")]);
        let now = repo.commit(&[("src/a.rs", "a"), ("docs/g.md", "g, longer")]);
        let seen = set(&["src/a.rs"], &["src", "src/a.rs"], &[], &["src"]);
        // WHEN the two trees are compared for the set
        let changed = compare(&repo.handle(), &seen, &then, &now).unwrap();
        // THEN nothing the set holds changed, by either rule
        assert_eq!(changed, Changed::default());
    }

    #[test]
    fn a_file_the_command_opened_stops_it_when_its_content_or_mode_changed() {
        // GIVEN a command that opened src/a.rs, and trees that change its bytes, its mode
        let repo = Repo::new();
        let first = repo.commit(&[("src/a.rs", "a"), ("src/b.rs", "b")]);
        let bytes = repo.commit(&[("src/a.rs", "z"), ("src/b.rs", "b")]);
        let mode = repo.commit(&[("src/a.rs", "x:z"), ("src/b.rs", "b")]);
        let seen = set(&["src/a.rs"], &["src", "src/a.rs"], &[], &[]);
        // WHEN each later tree is compared with the one before it
        // THEN each stops it, by both rules, at the opened file
        for (then, now) in [(&first, &bytes), (&bytes, &mode)] {
            let changed = compare(&repo.handle(), &seen, then, now).unwrap();
            assert_eq!(changed.strict, Some(at(Kind::Read, "src/a.rs")));
            assert_eq!(changed.loose, Some(at(Kind::Read, "src/a.rs")));
        }
    }

    #[test]
    fn a_name_looked_up_in_vain_stops_it_when_the_earlier_tree_has_it() {
        // GIVEN a command that looked up src/b.rs in vain, and an earlier tree that had it
        let repo = Repo::new();
        let then = repo.commit(&[("src/a.rs", "a"), ("src/b.rs", "b")]);
        let now = repo.commit(&[("src/a.rs", "a")]);
        let seen = set(&[], &["src"], &["src/b.rs"], &[]);
        // WHEN the trees are compared
        let changed = compare(&repo.handle(), &seen, &then, &now).unwrap();
        // THEN the absence changed
        assert_eq!(changed.strict, Some(at(Kind::Absent, "src/b.rs")));
        assert_eq!(changed.loose, Some(at(Kind::Absent, "src/b.rs")));
    }

    #[test]
    fn a_listed_directory_that_lost_an_entry_stops_it() {
        // GIVEN a command that listed src, and an earlier tree with one more entry there
        let repo = Repo::new();
        let then = repo.commit(&[("src/a.rs", "a"), ("src/c.rs", "c")]);
        let now = repo.commit(&[("src/a.rs", "a")]);
        let seen = set(&[], &["src", "src/a.rs"], &[], &["src"]);
        // WHEN the trees are compared
        let changed = compare(&repo.handle(), &seen, &then, &now).unwrap();
        // THEN the listing changed
        assert_eq!(changed.strict, Some(at(Kind::Listed, "src/c.rs")));
        assert_eq!(changed.loose, Some(at(Kind::Listed, "src/c.rs")));
    }

    #[test]
    fn a_found_file_whose_size_changed_stops_it_loosely_only_when_it_was_not_only_listed() {
        // GIVEN a file src/b.rs the command found and never opened, whose size changed, and
        // one whose bytes changed and whose size did not
        let repo = Repo::new();
        let first = repo.commit(&[("src/a.rs", "a"), ("src/b.rs", "b")]);
        let longer = repo.commit(&[("src/a.rs", "a"), ("src/b.rs", "bb")]);
        let same_size = repo.commit(&[("src/a.rs", "a"), ("src/b.rs", "cc")]);
        let walked = set(
            &["src/a.rs"],
            &["src", "src/a.rs", "src/b.rs"],
            &[],
            &["src"],
        );
        let looked_up = set(&[], &["src", "src/b.rs"], &[], &[]);
        // WHEN the trees are compared for a command that listed src and one that looked it up
        let handle = repo.handle();
        let listed = compare(&handle, &walked, &first, &longer).unwrap();
        let asked = compare(&handle, &looked_up, &first, &longer).unwrap();
        let same = compare(&handle, &looked_up, &longer, &same_size).unwrap();
        // THEN the strict rule stops both at the size; the loose one only the lookup
        assert_eq!(listed.strict, Some(at(Kind::Present, "src/b.rs")));
        assert_eq!(listed.loose, None);
        assert_eq!(asked.strict, Some(at(Kind::Present, "src/b.rs")));
        assert_eq!(asked.loose, Some(at(Kind::Present, "src/b.rs")));
        // AND bytes of the same size and mode do not stop a file the command never opened
        assert_eq!(same, Changed::default());
    }

    #[test]
    fn a_found_name_whose_type_changed_stops_it_by_both_rules() {
        // GIVEN a name lib, a file in the earlier tree and a directory in the later one, and a
        // name tool, a file in the earlier tree and a link in the later one
        let repo = Repo::new();
        let then = repo.commit(&[("lib", "x"), ("tool", "t")]);
        let now = repo.commit(&[("lib/m.rs", "m"), ("tool", "->lib/m.rs")]);
        let walked = set(&[], &["lib", "tool"], &[], &[""]);
        // WHEN the trees are compared for a command that listed the root
        let changed = compare(&repo.handle(), &walked, &then, &now).unwrap();
        // THEN the first name by name stops it, by both rules
        assert_eq!(changed.strict, Some(at(Kind::Present, "lib")));
        assert_eq!(changed.loose, Some(at(Kind::Present, "lib")));
    }

    #[test]
    fn a_commit_the_store_lacks_is_not_compared() {
        // GIVEN a commit and an object id the store does not hold
        let repo = Repo::new();
        let now = repo.commit(&[("a", "a")]);
        let gone = "0123456789012345678901234567890123456789";
        // WHEN they are compared
        // THEN the comparison fails, and says so
        assert!(compare(&repo.handle(), &Set::default(), gone, &now).is_err());
        assert!(compare(&repo.handle(), &Set::default(), "HEAD", &now).is_err());
    }

    fn run(commit: char, verdict: &str, units: &str) -> Run {
        Run {
            commit: std::iter::repeat_n(commit, 40).collect(),
            verdict: verdict.to_owned(),
            units: units.to_owned(),
        }
    }

    #[test]
    fn the_history_keeps_the_newest_runs_one_line_a_candidate() {
        // GIVEN a history written run by run, more runs than it keeps, one candidate twice
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("bay/reuse-measure/k");
        let commits: Vec<char> = "0123456789a".chars().collect();
        for commit in &commits {
            keep(&file, read(&file), run(*commit, "pass", "u"));
        }
        keep(&file, read(&file), run('5', "product_failure", "v"));
        // WHEN it is read
        let kept = read(&file);
        // THEN it holds the newest runs, the oldest first, and the candidate run again once, last
        assert_eq!(kept.len(), KEPT);
        assert_eq!(kept.first(), Some(&run('3', "pass", "u")));
        assert_eq!(kept.last(), Some(&run('5', "product_failure", "v")));
        assert_eq!(
            kept.iter()
                .filter(|then| then.commit.starts_with('5'))
                .count(),
            1
        );
        // AND a line that is not a run is left out
        std::fs::write(&file, "nonsense\nfeed pass u\n").unwrap();
        assert_eq!(read(&file), Vec::<Run>::new());
        assert_eq!(read(Path::new("/nonexistent/k")), Vec::<Run>::new());
    }

    #[test]
    fn the_line_names_each_pick_and_what_stops_the_newest() {
        // GIVEN a run, the run before it that a read file stops, and one before that which
        // nothing stops, whose verdict was another
        let now = run('c', "pass", "u1");
        let newer = run('b', "pass", "u1");
        let older = run('a', "product_failure", "u0");
        let compared = [
            (
                &newer,
                Changed {
                    strict: Some((Kind::Read, "src/a.rs".to_owned())),
                    loose: None,
                },
            ),
            (&older, Changed::default()),
        ];
        // WHEN the line is written
        let line = text(&now, &compared, 3, 1, Some("bad object"));
        // THEN it names each rule's pick with both verdicts, what stopped the newest, and the
        // run it could not compare
        assert_eq!(
            line,
            " over 3 earlier: strict aaaaaaaaaa verdict product_failure/pass DIFFERS; loose \
             bbbbbbbbbb verdict pass/pass same; newest bbbbbbbbbb changed at read src/a.rs; 1 \
             not compared: bad object"
        );
        // AND a pick whose units differ says so, and a run with no earlier one says that
        let units = [(&run('b', "pass", "u2"), Changed::default())];
        assert!(
            text(&now, &units, 1, 0, None).starts_with(
                " over 1 earlier: strict bbbbbbbbbb verdict pass/pass DIFFERS (units);"
            )
        );
        assert_eq!(text(&now, &[], 0, 0, None), ": no earlier run");
    }
}
