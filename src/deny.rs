//! The shell deny list (`DESIGN` § 11, G39): a fixed list, not a plugin and not a verb.
//!
//! The host hook sees a push; it does not see a local shell command. `bay hook tool.before` judges
//! a shell command an agent is about to run and denies only the shapes on this list. A normal
//! push of `refs/bay/*` stays allowed: offline submission and the change ref need it.
//!
//! A shape is found behind the words that run another command (`env [VAR=x …]`, `xargs`,
//! `sudo`, `command`, `exec`): Git is judged wherever it is a word of a simple command. It is
//! also found in the script of a shell's `-c` (`bash -c '…'`, `sh -lc "…"`), read with the same
//! tokenizer, and in a shell wrapper inside that one. bay never evaluates a shell: no
//! expansion, no aliases, no `eval`. A script nested deeper than [`MAX_DEPTH`] is not read, and
//! is denied when it mentions Git (fail closed). G810: the tokenizer reads quotes, escapes and
//! heredocs as a shell does, so Git named in a quoted argument or a heredoc's body is data, and
//! a command substitution's script (`$(…)`, `` `…` ``) is judged as the commands it runs.
//!
//! NEW-4: in the view of a change of no lane, the shapes that copy a sandbox lane's work into
//! the view are denied too ([`denied_lane`]): `git merge` and `git cherry-pick` of a lane ref,
//! `git checkout <lane ref> -- <paths>` and `git restore --source <lane ref>`. The list is
//! conservative: it names the lane ref in a word of the command, as a full ref name or as Git
//! would complete a short one. Other ways to copy bytes (`git show <ref>:<path>`, a patch, an
//! editor) are not judged here; a merge or cherry-pick that made it into the view's history is
//! refused at land (`LANE_LEAK`), and content copied by hand cannot be detected.
//!
//! G520: [`commit_dirs`] reads, with the same tokenizer, the directories a shell command makes a
//! Git commit in, so the agent hook refuses one in another actor's view (`VIEW_NOT_YOURS`). For
//! that one judgement a literal `cd <dir>` earlier in the line is followed.
//!
//! G1040: a push is judged in the repository it runs in. The trunk, the targets and the branch
//! checked out are read where the push runs: the agent's cwd, moved by a literal `cd <dir>`
//! earlier in the line and by each `git -C <dir>`, joined in order as Git joins them. A
//! directory only a shell could name (`$dir`, `` `…` ``, `~`) is not followed: the push is
//! judged where the line stood. A command that pushes nothing opens no repository.

use std::path::{Path, PathBuf};

/// One denial: the deny-list shape the command matched, the shell wrapper it was found in, and
/// the line the agent is told. `shape` and `wrapped` come from fixed lists, never from the
/// command, so a record of them never holds the command text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Denial {
    pub shape: &'static str,
    pub wrapped: Option<&'static str>,
    pub reason: String,
}

/// How many shell `-c` scripts deep bay reads: a wrapper and one wrapper inside it
/// (`bash -c "sh -c '…'"`).
pub const MAX_DEPTH: usize = 2;

/// The shells whose `-c` script bay reads, each with the wrapper's name in a record.
const SHELLS: [(&str, &str); 5] = [
    ("bash", "bash -c"),
    ("sh", "sh -c"),
    ("zsh", "zsh -c"),
    ("dash", "dash -c"),
    ("ksh", "ksh -c"),
];

/// Why a shell command is denied, or `None` when it may run. `trunk` is the trunk branch
/// name; `current` is the branch checked out where the command runs, if any.
#[must_use]
pub fn denied(command: &str, trunk: &str, current: Option<&str>) -> Option<Denial> {
    denied_targets(command, trunk, &[], current)
}

/// [`denied`] where `targets` are the refs of the config's `[[target]]`s (NEW-5): a push to one
/// is denied too, as a push of trunk is. A target moves only by bay's promotion rules.
#[must_use]
pub fn denied_targets(
    command: &str,
    trunk: &str,
    targets: &[String],
    current: Option<&str>,
) -> Option<Denial> {
    let ground = Ground {
        trunk: Some(trunk.to_owned()),
        targets: targets.to_vec(),
        current: current.map(str::to_owned),
    };
    denied_in(command, Path::new(""), &|_: &Path| ground.clone(), 0)
}

/// What a push is judged against, read in the repository it runs in (G1040): the trunk, the
/// refs of the config's `[[target]]`s (NEW-5) and the branch checked out there.
#[derive(Clone)]
struct Ground {
    /// `None`: the repository names no trunk bay can read ([`Trunk::Unknown`]).
    trunk: Option<String>,
    targets: Vec<String>,
    current: Option<String>,
}

impl Ground {
    fn trunk(&self) -> Trunk<'_> {
        self.trunk.as_deref().map_or(Trunk::Unknown, Trunk::Named)
    }
}

/// The trunk a push is judged against.
#[derive(Clone, Copy)]
enum Trunk<'a> {
    Named(&'a str),
    /// The repository names no trunk bay can read (`CONFIG_MISSING`): every push that is not
    /// only of `refs/bay/*` could be of trunk, and is denied (fail closed).
    Unknown,
}

/// The commands of `command`, `depth` shell scripts deep, each judged where it runs: `here`,
/// moved by a literal `cd` earlier in the line (G1040). `ground` reads what a push in a
/// directory is judged against.
fn denied_in(
    command: &str,
    here: &Path,
    ground: &dyn Fn(&Path) -> Ground,
    depth: usize,
) -> Option<Denial> {
    let mut here = here.to_path_buf();
    for words in simple_commands(command) {
        if let Some(dir) = moved_to(&words, &here) {
            here = dir;
            continue;
        }
        if let Some(denial) = denied_simple(&words, &here, ground, depth) {
            return Some(denial);
        }
    }
    None
}

/// One simple command: its Git, then each shell `-c` script among its words. A denial found in
/// a script names the outermost wrapper.
fn denied_simple(
    words: &[String],
    here: &Path,
    ground: &dyn Fn(&Path) -> Ground,
    depth: usize,
) -> Option<Denial> {
    if let Some(denial) = denied_git(words, here, ground) {
        return Some(denial);
    }
    shell_scripts(words).into_iter().find_map(|(wrapper, script)| {
        let denial = if depth < MAX_DEPTH {
            denied_in(script, here, ground, depth + 1)?
        } else if script.to_ascii_lowercase().contains("git") {
            Denial {
                shape: "nested too deep",
                wrapped: None,
                reason: format!(
                    "bay denies Git inside shell wrappers nested more than {MAX_DEPTH} deep in an agent shell; run it with fewer"
                ),
            }
        } else {
            return None;
        };
        Some(Denial {
            wrapped: Some(wrapper),
            ..denial
        })
    })
}

/// Every word of a shell `command`, read with the deny list's tokenizer: the words of each simple
/// command and of each shell `-c` script among them, [`MAX_DEPTH`] scripts deep (plan H2). The
/// claims judgement (`crate::claims`, G101) looks for a path among them.
#[must_use]
pub fn words(command: &str) -> Vec<String> {
    let mut all = Vec::new();
    words_in(command, 0, &mut all);
    all
}

fn words_in(command: &str, depth: usize, all: &mut Vec<String>) {
    for words in simple_commands(command) {
        if depth < MAX_DEPTH {
            for (_, script) in shell_scripts(&words) {
                words_in(script, depth + 1, all);
            }
        }
        all.extend(words);
    }
}

/// G520: the directories a shell `command` run in `cwd` makes a Git commit in, for the agent
/// hook's judgement of the view's actor: each `git commit` of a simple command (also behind
/// `env`, `sudo` and the like, and in a shell's `-c` script), in the directory a literal
/// `cd <dir>` earlier in the same line moved to, then through each of its `-C <dir>`. Nothing is
/// expanded, so `cd "$dir"` or `cd ~` is not followed.
#[must_use]
pub fn commit_dirs(command: &str, cwd: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    commit_dirs_in(command, cwd, 0, &mut dirs);
    dirs
}

fn commit_dirs_in(
    command: &str,
    cwd: &std::path::Path,
    depth: usize,
    out: &mut Vec<std::path::PathBuf>,
) {
    let mut here = cwd.to_path_buf();
    for words in simple_commands(command) {
        if let Some(dir) = moved_to(&words, &here) {
            here = dir;
            continue;
        }
        out.extend(commit_dir(&words, &here));
        if depth < MAX_DEPTH {
            for (_, script) in shell_scripts(&words) {
                commit_dirs_in(script, &here, depth + 1, out);
            }
        }
    }
}

/// The directory a literal `cd <dir>` (`words`) moves to from `here`, or `None` for any other
/// command and for a `cd` bay does not follow (an option, or a directory only a shell names).
fn moved_to(words: &[String], here: &Path) -> Option<PathBuf> {
    match words {
        [cd, dir] if cd == "cd" && !dir.starts_with('-') => literal_dir(here, dir),
        _ => None,
    }
}

/// `here` joined with the directory `word` names, or `None` when only a shell could name it
/// (`$dir`, `` `pwd` ``, `~`): bay never expands a word.
fn literal_dir(here: &Path, word: &str) -> Option<PathBuf> {
    (!word.starts_with('~') && !word.contains(['$', '`'])).then(|| here.join(word))
}

/// The directory the `git commit` among `words` runs in, from `here` and its `-C` options.
fn commit_dir(words: &[String], here: &std::path::Path) -> Option<std::path::PathBuf> {
    let git = words.iter().position(|word| is_git(word))?;
    let mut dir = here.to_path_buf();
    let mut rest = words[git + 1..].iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "-C" => dir = dir.join(rest.next()?),
            "-c" => {
                rest.next();
            }
            "commit" => return Some(dir),
            option if option.starts_with('-') => {}
            _ => return None,
        }
    }
    None
}

/// The `-c` scripts of the shells among `words`, each with its wrapper's name: `bash -c '…'`,
/// `sh -lc "…"`, `bash --norc -c '…'`, also after `env`, `xargs` or `sudo`. The script is the
/// first word after the shell's options when one of them holds `c`.
fn shell_scripts(words: &[String]) -> Vec<(&'static str, &str)> {
    let mut scripts = Vec::new();
    for (at, word) in words.iter().enumerate() {
        let stem = command_stem(word);
        let Some((_, wrapper)) = SHELLS
            .iter()
            .find(|(shell, _)| stem.eq_ignore_ascii_case(shell))
        else {
            continue;
        };
        let mut script_follows = false;
        for next in &words[at + 1..] {
            if next.starts_with("--") {
                continue;
            }
            if let Some(flags) = next.strip_prefix('-') {
                script_follows |= flags.contains('c');
                continue;
            }
            if script_follows {
                scripts.push((*wrapper, next.as_str()));
            }
            break;
        }
    }
    scripts
}

/// Splits a command line at `&&`, `||`, `;`, `|` and newlines into words, as a shell reads them
/// (G810): single quotes hold everything; double quotes hold everything but a backslash before
/// `$`, `` ` ``, `"`, `\\` or a newline; outside quotes a backslash makes a shell's syntax
/// character literal (the shell's `'it'\\''s'` for an apostrophe in a quoted text,
/// [`escapes`]), and before a newline continues the line. A heredoc's body is the command's data, never commands. Each command
/// substitution (`$(…)` or `` `…` ``, unquoted, in double quotes or in an unquoted heredoc's
/// body) stays in its word as data, and its script's simple commands follow the line's: a
/// shell runs them. A substitution nested deeper than [`MAX_SUBSTITUTIONS`] is read word by
/// word, so a shape in it is still found (fail closed).
fn simple_commands(command: &str) -> Vec<Vec<String>> {
    simple_commands_at(command, 0)
}

/// How many command substitutions deep [`simple_commands`] reads a script as a shell would.
const MAX_SUBSTITUTIONS: usize = 4;

fn simple_commands_at(command: &str, depth: usize) -> Vec<Vec<String>> {
    if depth > MAX_SUBSTITUTIONS {
        return vec![command.split_whitespace().map(str::to_owned).collect()];
    }
    let (mut commands, scripts) = tokenize(command);
    for script in scripts {
        commands.extend(simple_commands_at(&script, depth + 1));
    }
    commands
}

/// Whether a backslash outside quotes makes `next` literal: a character a shell would otherwise
/// read as syntax. Before any other, as in a Windows path, the backslash stays.
fn escapes(next: char) -> bool {
    next.is_whitespace()
        || matches!(
            next,
            '\'' | '"'
                | '\\'
                | '$'
                | '`'
                | ';'
                | '|'
                | '&'
                | '<'
                | '>'
                | '('
                | ')'
                | '#'
                | '*'
                | '?'
        )
}

/// A heredoc whose body follows the line that names it: its delimiter, whether that was quoted
/// (the body is then never expanded), and whether leading tabs are stripped (`<<-`).
struct Heredoc {
    delimiter: String,
    quoted: bool,
    tabs: bool,
}

/// The simple commands of `command`, and the scripts of the command substitutions in it.
fn tokenize(command: &str) -> (Vec<Vec<String>>, Vec<String>) {
    let chars: Vec<char> = command.chars().collect();
    let mut commands = Vec::new();
    let mut scripts = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut heredocs: Vec<Heredoc> = Vec::new();
    let flush_word = |word: &mut String, words: &mut Vec<String>| {
        if !word.is_empty() {
            words.push(std::mem::take(word));
        }
    };
    let flush_command = |words: &mut Vec<String>, commands: &mut Vec<Vec<String>>| {
        if !words.is_empty() {
            commands.push(std::mem::take(words));
        }
    };
    let mut at = 0;
    while at < chars.len() {
        let ch = chars[at];
        match ch {
            '\\' => {
                match chars.get(at + 1) {
                    Some('\n') => {}
                    Some(&next) if escapes(next) => word.push(next),
                    // A Windows path's separator (`C:\\Git\\cmd\\git`), as a Windows shell reads
                    // it: a shape there is still found.
                    Some(&next) => {
                        word.push(ch);
                        word.push(next);
                    }
                    None => word.push(ch),
                }
                at += 2;
            }
            '\'' => {
                let close = chars[at + 1..]
                    .iter()
                    .position(|&c| c == '\'')
                    .map_or(chars.len(), |end| at + 1 + end);
                word.extend(&chars[at + 1..close]);
                at = close + 1;
            }
            '"' => {
                at = double_quoted(&chars, at + 1, &mut word, &mut scripts);
            }
            '$' if chars.get(at + 1) == Some(&'(') => {
                let (script, end) = substitution(&chars, at + 2);
                word.extend(&chars[at..end.min(chars.len())]);
                scripts.push(script);
                at = end;
            }
            '`' => {
                let (script, end) = backticks(&chars, at + 1);
                word.extend(&chars[at..end.min(chars.len())]);
                scripts.push(script);
                at = end;
            }
            '<' if chars.get(at + 1) == Some(&'<') && chars.get(at + 2) != Some(&'<') => {
                flush_word(&mut word, &mut words);
                let (heredoc, end) = heredoc_operator(&chars, at + 2);
                words.push("<<".to_owned());
                words.push(heredoc.delimiter.clone());
                heredocs.push(heredoc);
                at = end;
            }
            ';' | '\n' | '|' | '&' => {
                if matches!(ch, '|' | '&') && chars.get(at + 1) == Some(&ch) {
                    at += 1;
                }
                flush_word(&mut word, &mut words);
                flush_command(&mut words, &mut commands);
                at += 1;
                if ch == '\n' {
                    for heredoc in heredocs.drain(..) {
                        at = heredoc_body(&chars, at, &heredoc, &mut scripts);
                    }
                }
            }
            space if space.is_whitespace() => {
                flush_word(&mut word, &mut words);
                at += 1;
            }
            other => {
                word.push(other);
                at += 1;
            }
        }
    }
    flush_word(&mut word, &mut words);
    flush_command(&mut words, &mut commands);
    (commands, scripts)
}

/// Reads a double-quoted text from `at`, just past its opening quote, into `word`; its command
/// substitutions go to `scripts`. Returns where reading goes on, past the closing quote.
fn double_quoted(
    chars: &[char],
    mut at: usize,
    word: &mut String,
    scripts: &mut Vec<String>,
) -> usize {
    while at < chars.len() {
        match chars[at] {
            '"' => return at + 1,
            '\\' => {
                match chars.get(at + 1) {
                    Some('\n') => {}
                    Some(&next @ ('$' | '`' | '"' | '\\')) => word.push(next),
                    Some(&next) => {
                        word.push('\\');
                        word.push(next);
                    }
                    None => word.push('\\'),
                }
                at += 2;
            }
            '$' if chars.get(at + 1) == Some(&'(') => {
                let (script, end) = substitution(chars, at + 2);
                word.extend(&chars[at..end.min(chars.len())]);
                scripts.push(script);
                at = end;
            }
            '`' => {
                let (script, end) = backticks(chars, at + 1);
                word.extend(&chars[at..end.min(chars.len())]);
                scripts.push(script);
                at = end;
            }
            other => {
                word.push(other);
                at += 1;
            }
        }
    }
    at
}

/// The script of a `$(…)` whose text starts at `at`, just past `$(`, and where reading goes on,
/// past its closing `)`: parentheses nest, and quotes and escapes inside it hold theirs.
fn substitution(chars: &[char], mut at: usize) -> (String, usize) {
    let start = at;
    let mut depth = 1;
    while at < chars.len() {
        match chars[at] {
            '\\' => at += 1,
            '\'' => {
                at += chars[at + 1..]
                    .iter()
                    .position(|&c| c == '\'')
                    .map_or(chars.len(), |end| end + 1);
            }
            '"' => {
                let mut inner = String::new();
                let mut ignored = Vec::new();
                at = double_quoted(chars, at + 1, &mut inner, &mut ignored) - 1;
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return (chars[start..at].iter().collect(), at + 1);
                }
            }
            _ => {}
        }
        at += 1;
    }
    (
        chars[start.min(chars.len())..].iter().collect(),
        chars.len(),
    )
}

/// The script of a `` `…` `` whose text starts at `at`, just past its opening backtick, and
/// where reading goes on, past the closing one.
fn backticks(chars: &[char], mut at: usize) -> (String, usize) {
    let mut script = String::new();
    while at < chars.len() {
        match chars[at] {
            '`' => return (script, at + 1),
            '\\' => {
                if let Some(&next) = chars.get(at + 1) {
                    script.push(next);
                }
                at += 2;
            }
            other => {
                script.push(other);
                at += 1;
            }
        }
    }
    (script, at)
}

/// The heredoc a `<<` names, its text starting at `at`, just past `<<`, and where reading goes
/// on, past its delimiter word.
fn heredoc_operator(chars: &[char], mut at: usize) -> (Heredoc, usize) {
    let tabs = chars.get(at) == Some(&'-');
    if tabs {
        at += 1;
    }
    while chars.get(at).is_some_and(|c| *c == ' ' || *c == '\t') {
        at += 1;
    }
    let mut delimiter = String::new();
    let mut quoted = false;
    while let Some(&c) = chars.get(at) {
        match c {
            '\'' | '"' => {
                quoted = true;
                let close = chars[at + 1..]
                    .iter()
                    .position(|&end| end == c)
                    .map_or(chars.len(), |end| at + 1 + end);
                delimiter.extend(&chars[at + 1..close.min(chars.len())]);
                at = close + 1;
            }
            '\\' => {
                quoted = true;
                if let Some(&next) = chars.get(at + 1) {
                    delimiter.push(next);
                }
                at += 2;
            }
            c if c.is_whitespace() || matches!(c, ';' | '|' | '&' | '<' | '>' | ')') => break,
            c => {
                delimiter.push(c);
                at += 1;
            }
        }
    }
    (
        Heredoc {
            delimiter,
            quoted,
            tabs,
        },
        at,
    )
}

/// Skips `heredoc`'s body, from `at`, the start of the line after the one that named it, to
/// past its delimiter's line; an unquoted body's command substitutions go to `scripts`.
fn heredoc_body(
    chars: &[char],
    mut at: usize,
    heredoc: &Heredoc,
    scripts: &mut Vec<String>,
) -> usize {
    while at < chars.len() {
        let end = chars[at..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(chars.len(), |end| at + end);
        let line: String = chars[at..end].iter().collect();
        let text = if heredoc.tabs {
            line.trim_start_matches('\t')
        } else {
            line.as_str()
        };
        if text == heredoc.delimiter {
            return (end + 1).min(chars.len());
        }
        if !heredoc.quoted {
            // `$` and `` ` `` expand in the body as in a double-quoted text that never closes.
            let text: Vec<char> = line.chars().filter(|&c| c != '"').collect();
            double_quoted(&text, 0, &mut String::new(), scripts);
        }
        at = end + 1;
    }
    chars.len()
}

/// The command a word runs: its base name, after the last `/` or `\`, without an extension a
/// Windows shell runs (`.exe`, `.cmd`, `.bat`, `.com`, in any case).
fn command_stem(word: &str) -> &str {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    match base.rsplit_once('.') {
        Some((stem, extension))
            if ["exe", "cmd", "bat", "com"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known)) =>
        {
            stem
        }
        _ => base,
    }
}

/// Whether `word` runs Git: its command stem is `git`, in any case. A case-insensitive file
/// system runs `GIT` as `git`; denying more is the fail-closed side.
fn is_git(word: &str) -> bool {
    command_stem(word).eq_ignore_ascii_case("git")
}

fn denied_git(words: &[String], here: &Path, ground: &dyn Fn(&Path) -> Ground) -> Option<Denial> {
    let git = words.iter().position(|word| is_git(word))?;
    // Skip git's own options (`-C <dir>`, `-c key=value`, `--git-dir=…`) to the subcommand.
    // G1040: each `-C` moves where the command runs, joined in order as Git joins them.
    let mut dir = here.to_path_buf();
    let mut rest = words[git + 1..].iter().peekable();
    let mut subcommand = None;
    while let Some(word) = rest.next() {
        if word == "-C" {
            if let Some(next) = rest.next() {
                dir = literal_dir(&dir, next).unwrap_or(dir);
            }
        } else if word == "-c" {
            rest.next();
        } else if !word.starts_with('-') {
            subcommand = Some(word.as_str());
            break;
        }
    }
    let args: Vec<&str> = rest.map(String::as_str).collect();
    let has = |flag: &str| args.contains(&flag);
    let deny = |shape: &'static str| {
        Some(Denial {
            shape,
            wrapped: None,
            reason: format!(
                "bay denies `{shape}` in an agent shell: it can lose work or move main around bay"
            ),
        })
    };
    match subcommand? {
        "reset" if has("--hard") => deny("git reset --hard"),
        "clean"
            if args
                .iter()
                .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains('f'))
                || has("--force") =>
        {
            deny("git clean -f")
        }
        "branch" if has("-D") => deny("git branch -D"),
        "checkout" if has(".") => deny("git checkout ."),
        "restore" if has(".") => deny("git restore ."),
        "push" => {
            let ground = ground(&dir);
            denied_push(
                &args,
                ground.trunk(),
                &ground.targets,
                ground.current.as_deref(),
            )
        }
        "fetch" => denied_fetch(&args),
        _ => None,
    }
}

/// G899: why a fetch that writes copies of bay's refs outside `refs/bay/` is denied
/// (`git fetch origin 'refs/bay/*:refs/remotes/x/*'`, or a glob of every ref into one
/// namespace), or `None`. Every agent on a machine may share one clone, and each ref in it slows
/// every Git command there (a measurement, 2026-11-25: one clone held 136,093 refs, 78,971 of
/// them such copies). A fetch of one ref, one with no destination and one into `refs/bay/`
/// itself write no copy and run. Refspecs a fetch reads from `--stdin` or from config are not
/// judged.
fn denied_fetch(args: &[&str]) -> Option<Denial> {
    let copies = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with('-'))
        .find_map(bay_copies_into)?;
    Some(Denial {
        shape: "git fetch of every bay ref",
        wrapped: None,
        reason: format!(
            "bay denies a fetch that copies every bay ref into {copies} from an agent shell: each ref it writes slows every Git command in this clone. Read one change with `bay status <change> --json`"
        ),
    })
}

/// Where the glob `refspec` writes copies of refs under `refs/bay/` outside it, or `None`:
/// one ref the source matches is mapped through the refspec as Git maps it.
fn bay_copies_into(refspec: &str) -> Option<&str> {
    use crate::names::BAY;
    let refspec = refspec.strip_prefix('+').unwrap_or(refspec);
    let (source, destination) = refspec.split_once(':')?;
    let (source_head, source_tail) = source.split_once('*')?;
    let (destination_head, destination_tail) = destination.split_once('*')?;
    let sample = if source_head.starts_with(BAY) {
        format!("{source_head}x{source_tail}")
    } else if BAY.starts_with(source_head) {
        format!("{BAY}changes/x{source_tail}")
    } else {
        return None;
    };
    let matched = &sample[source_head.len()..sample.len() - source_tail.len()];
    let copy = format!("{destination_head}{matched}{destination_tail}");
    (!copy.starts_with(BAY)).then_some(destination)
}

fn denied_push(
    args: &[&str],
    trunk: Trunk<'_>,
    targets: &[String],
    current: Option<&str>,
) -> Option<Denial> {
    let denial = |shape: &'static str, reason: String| {
        Some(Denial {
            shape,
            wrapped: None,
            reason,
        })
    };
    let positional: Vec<&str> = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    let refspecs = positional.get(1..).unwrap_or_default();
    // NEW-5: a target is judged before the force flags, so a force-push or a delete of one
    // (`--delete staging`, `:staging`) names the target it would move.
    let is_branch =
        |branch: &str, reference: &str| reference.strip_prefix("refs/heads/") == Some(branch);
    let pushes_target = |reference: &str| {
        if refspecs.is_empty() {
            return current.is_some_and(|branch| is_branch(branch, reference));
        }
        refspecs.iter().copied().any(|refspec| {
            let destination = refspec.rsplit(':').next().unwrap_or(refspec);
            let destination = destination.strip_prefix('+').unwrap_or(destination);
            destination == reference
                || is_branch(destination, reference)
                || (destination == "HEAD"
                    && current.is_some_and(|branch| is_branch(branch, reference)))
        })
    };
    if let Some(target) = targets
        .iter()
        .find(|reference| pushes_target(reference.as_str()))
    {
        return denial(
            "git push of a target",
            format!(
                "bay denies a push of the promotion target {target} from an agent shell; a target moves only by bay's promotion rules"
            ),
        );
    }
    let force = args.iter().any(|arg| {
        // G322: a short-flag cluster such as `-fu` or `-vf` forces as `-f` does. A cluster
        // that only holds an `f` inside an option's value (`-ofoo`) is refused too: the safe way.
        is_short_cluster_with(arg, 'f')
            || *arg == "--force"
            || arg.starts_with("--force-with-lease")
            || arg.starts_with("--force-if-includes")
    }) || args
        .iter()
        .any(|arg| !arg.starts_with('-') && arg.starts_with('+'));
    if force {
        return denial(
            "git push --force",
            "bay denies a force push from an agent shell: it rewrites what others built on"
                .to_owned(),
        );
    }
    if args.iter().any(|arg| *arg == "--all" || *arg == "--mirror") {
        return denial(
            "git push --all",
            "bay denies pushing every branch, main with them, from an agent shell".to_owned(),
        );
    }
    let trunk = match trunk {
        Trunk::Named(trunk) => trunk,
        Trunk::Unknown => {
            let only_bay = !refspecs.is_empty()
                && refspecs.iter().all(|refspec| {
                    refspec
                        .rsplit(':')
                        .next()
                        .is_some_and(|destination| destination.starts_with(crate::names::BAY))
                });
            if only_bay {
                return None;
            }
            return denial(
                "git push, main unknown",
                "bay cannot tell which branch is this repository's main (CONFIG_MISSING: no git config bay.main and no remote default branch), so it denies a push that could be of main from an agent shell".to_owned(),
            );
        }
    };
    let pushes_trunk = |refspec: &str| {
        let destination = refspec.rsplit(':').next().unwrap_or(refspec);
        destination == trunk
            || destination == format!("refs/heads/{trunk}")
            || (destination == "HEAD" && current == Some(trunk))
    };
    let trunk_push = if refspecs.is_empty() {
        current == Some(trunk)
    } else {
        refspecs.iter().any(|refspec| pushes_trunk(refspec))
    };
    if !trunk_push {
        return None;
    }
    denial(
        "git push of main",
        format!("bay denies a push of main ({trunk}) from an agent shell; bay merges into main"),
    )
}

/// NEW-4: why a shell command that copies from a lane ref is denied, or `None`. `lane_refs` are
/// the lane ref patterns as this clone holds them (`crate::lane::local_patterns`).
#[must_use]
pub fn denied_lane(command: &str, lane_refs: &[String]) -> Option<Denial> {
    if lane_refs.is_empty() {
        return None;
    }
    let mut commands = Vec::new();
    lane_commands(command, 0, &mut commands);
    commands.iter().find_map(|(words, wrapped)| {
        denied_lane_git(words, lane_refs).map(|denial| Denial {
            wrapped: *wrapped,
            ..denial
        })
    })
}

/// The simple commands of `command` and of the shell `-c` scripts among them, [`MAX_DEPTH`]
/// scripts deep, each with its outermost wrapper.
fn lane_commands(command: &str, depth: usize, out: &mut Vec<(Vec<String>, Option<&'static str>)>) {
    for words in simple_commands(command) {
        if depth < MAX_DEPTH {
            for (wrapper, script) in shell_scripts(&words) {
                let mut inner = Vec::new();
                lane_commands(script, depth + 1, &mut inner);
                out.extend(inner.into_iter().map(|(words, _)| (words, Some(wrapper))));
            }
        }
        out.push((words, None));
    }
}

/// Whether `word`, a revision a Git command was given, names a ref of `lane_refs`: as a full
/// ref name, or as Git completes a short one (`refs/<word>`, `refs/tags/<word>`,
/// `refs/heads/<word>`, `refs/remotes/<word>`). A range names both its ends; a suffix
/// (`~1`, `^2`, `@{…}`) is not part of the name.
fn names_lane(word: &str, lane_refs: &[String]) -> bool {
    word.split("..")
        .map(|end| end.trim_start_matches('.').trim_start_matches('^'))
        .filter(|end| !end.is_empty())
        .any(|end| {
            let name = end.split(['~', '^', ':']).next().unwrap_or(end);
            let name = name.split("@{").next().unwrap_or(name);
            let candidates = [
                name.to_owned(),
                format!("refs/{name}"),
                format!("refs/tags/{name}"),
                format!("refs/heads/{name}"),
                format!("refs/remotes/{name}"),
            ];
            candidates.iter().any(|candidate| {
                lane_refs
                    .iter()
                    .any(|pattern| crate::lane::matches(pattern, candidate))
            })
        })
}

/// The positional words of `args` before `--`, past the options in `valued`, which take a value
/// of their own.
fn positional<'a>(args: &[&'a str], valued: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut words = args.iter().copied();
    while let Some(word) = words.next() {
        if word == "--" {
            break;
        }
        if valued.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            out.push(word);
        }
    }
    out
}

fn denied_lane_git(words: &[String], lane_refs: &[String]) -> Option<Denial> {
    let git = words.iter().position(|word| is_git(word))?;
    let mut rest = words[git + 1..].iter();
    let mut subcommand = None;
    while let Some(word) = rest.next() {
        if word == "-C" || word == "-c" {
            rest.next();
        } else if !word.starts_with('-') {
            subcommand = Some(word.as_str());
            break;
        }
    }
    let args: Vec<&str> = rest.map(String::as_str).collect();
    let deny = |shape: &'static str| {
        Some(Denial {
            shape,
            wrapped: None,
            reason: format!(
                "bay denies `{shape}` in the view of a change of no lane: a sandbox lane's work never reaches main (start the work with bay start --lane <lane>)"
            ),
        })
    };
    let lane = |word: &str| names_lane(word, lane_refs);
    let shape = match subcommand? {
        "merge" => positional(
            &args,
            &[
                "-m",
                "-F",
                "-s",
                "-X",
                "--file",
                "--strategy",
                "--strategy-option",
            ],
        )
        .into_iter()
        .any(lane)
        .then_some("git merge of a lane ref"),
        "cherry-pick" => positional(
            &args,
            &[
                "-m",
                "-s",
                "-X",
                "--mainline",
                "--strategy",
                "--strategy-option",
            ],
        )
        .into_iter()
        .any(lane)
        .then_some("git cherry-pick of a lane ref"),
        "checkout" => {
            // `git checkout <lane ref> -- <paths>` (or `<lane ref> <paths>`): files of the lane.
            // A plain switch to a lane branch moves the view's `HEAD`, which land refuses.
            let named = positional(&args, &["-b", "-B", "--orphan", "--conflict"]);
            let paths_follow = args.contains(&"--") || named.len() > 1;
            (paths_follow && named.first().is_some_and(|first| lane(first)))
                .then_some("git checkout <lane ref> --")
        }
        "restore" => {
            let mut words = args.iter().copied();
            let mut source = None;
            while let Some(word) = words.next() {
                if word == "--" {
                    break;
                }
                if word == "--source" || word == "-s" {
                    source = words.next();
                } else if let Some(value) = word.strip_prefix("--source=") {
                    source = Some(value);
                } else if let Some(value) = word
                    .strip_prefix("-s")
                    .filter(|value| !value.is_empty() && !word.starts_with("--"))
                {
                    source = Some(value);
                }
            }
            source
                .is_some_and(lane)
                .then_some("git restore --source <lane ref>")
        }
        _ => None,
    }?;
    deny(shape)
}

/// `bay hook <event>` for the shell deny list: a `tool.before` event on Claude Code's `Bash` tool.
/// Returns the denial, or `None` to allow. The payload was read by the caller (G59): one this
/// cannot read is never judged here.
#[must_use]
pub fn judge_hook(event: &str, input: &str, dir: &std::path::Path) -> Option<Denial> {
    if event != "tool.before" {
        return None;
    }
    let payload: serde_json::Value = serde_json::from_str(input).ok()?;
    if payload["tool_name"] != "Bash" {
        return None;
    }
    let command = payload["tool_input"]["command"].as_str()?;
    let cwd = payload["cwd"]
        .as_str()
        .map_or_else(|| dir.to_path_buf(), PathBuf::from);
    // G1040: a push is judged where it runs; what it is judged against is read only for a push,
    // and once for the cwd.
    let at_cwd = std::cell::OnceCell::new();
    let ground = |at: &Path| {
        if at == cwd.as_path() {
            at_cwd.get_or_init(|| ground_at(&cwd)).clone()
        } else {
            ground_at(at)
        }
    };
    denied_in(command, &cwd, &ground, 0)
        .or_else(|| denied_lane(command, &view_lane_refs(command, &cwd)))
}

/// G1040: what a push in `dir` is judged against. The trunk is the one every bay command uses
/// (ruling: config location): the bootstrap of the repository's own git config or its remote's
/// default branch, never a file in the agent's work tree. Outside a repository a push fails
/// anyway; `main` keeps the shape. G810: as the last open of the repository read it, while
/// nothing it rests on moved. The branch checked out matters to a bare `git push` from trunk.
fn ground_at(dir: &Path) -> Ground {
    // A directory the line makes before its push (`mkdir x && cd x && git push`) is not there
    // yet: Git finds the repository from its nearest ancestor, so bay reads it there.
    let dir = dir.ancestors().find(|at| at.is_dir()).unwrap_or(dir);
    let current = crate::git::Git::new(dir)
        .run(&["symbolic-ref", "--short", "-q", "HEAD"])
        .ok();
    let (trunk, targets) = match crate::repo::Repo::open_quick(dir) {
        Ok(repo) => (
            Some(repo.bootstrap.trunk.clone()),
            repo.config
                .targets
                .iter()
                .map(crate::config::Target::reference)
                .collect(),
        ),
        Err(_) => match crate::repo::Bootstrap::of(dir) {
            None => (Some("main".to_owned()), Vec::new()),
            Some(Ok(bootstrap)) => (Some(bootstrap.trunk), Vec::new()),
            Some(Err(_)) => (None, Vec::new()),
        },
    };
    Ground {
        trunk,
        targets,
        current,
    }
}

/// NEW-4: the lane ref patterns to judge `command` by in `cwd`: none unless it names one of the
/// Git commands [`denied_lane`] judges, `cwd` is the view of a change of no lane, and the
/// config at trunk declares lanes. Only such a command pays for the reads.
fn view_lane_refs(command: &str, cwd: &std::path::Path) -> Vec<String> {
    if !["merge", "cherry-pick", "checkout", "restore"]
        .iter()
        .any(|word| command.contains(word))
    {
        return Vec::new();
    }
    let Ok(repo) = crate::repo::Repo::open_quick(cwd) else {
        return Vec::new();
    };
    if repo.config.lanes.is_empty() {
        return Vec::new();
    }
    let Some(id) = repo.view_change(cwd) else {
        return Vec::new();
    };
    let in_lane = crate::change::Chain::new(&repo.git)
        .read(&id)
        .is_ok_and(|(_, record)| record.lane.is_some());
    if in_lane {
        return Vec::new();
    }
    repo.config
        .lanes
        .iter()
        .flat_map(|lane| lane.refs.iter())
        .flat_map(|pattern| crate::lane::local_patterns(pattern, repo.remote()))
        .collect()
}

/// Whether `arg` is a cluster of short flags (`-fu`: one dash, then letters) that holds `flag`.
fn is_short_cluster_with(arg: &str, flag: char) -> bool {
    arg.strip_prefix('-').is_some_and(|cluster| {
        !cluster.starts_with('-')
            && !cluster.is_empty()
            && cluster.chars().all(|c| c.is_ascii_alphabetic())
            && cluster.contains(flag)
    })
}

#[cfg(test)]
mod tests {
    use super::{denied, denied_targets};

    /// G520: where a shell command commits: after a literal `cd`, through `-C`, inside `bash
    /// -c`; an expansion is never followed, and a command that does not commit names nothing.
    #[test]
    fn a_commit_is_found_where_it_runs() {
        let cwd = std::path::Path::new("/w");
        let dirs = |command: &str| super::commit_dirs(command, cwd);
        let at = |path: &str| vec![std::path::PathBuf::from(path)];
        assert_eq!(dirs("git commit -m x"), at("/w"));
        assert_eq!(dirs("cd v && git add -A && git commit -m x"), at("/w/v"));
        assert_eq!(dirs("cd /v; git -C src commit"), at("/v/src"));
        assert_eq!(dirs("git -c a=b -C /v commit"), at("/v"));
        assert_eq!(dirs("sudo env A=1 git commit"), at("/w"));
        assert_eq!(dirs("bash -c 'cd /v; git commit'"), at("/v"));
        assert_eq!(dirs("cd \"$V\" && git commit"), at("/w"));
        let none: Vec<std::path::PathBuf> = Vec::new();
        assert_eq!(dirs("git status && git log"), none);
        assert_eq!(dirs("git show commit"), none);
    }

    /// G1040: a push is judged in the repository it runs in: `-C` (each joined in order) and a
    /// literal `cd` move it, inside `bash -c` too; a directory only a shell could name does not.
    #[test]
    fn a_push_is_judged_where_it_runs() {
        use std::path::Path;
        let ground = |dir: &Path| super::Ground {
            trunk: Some(
                if dir.starts_with("/bay") {
                    "main"
                } else {
                    "dev"
                }
                .to_owned(),
            ),
            targets: Vec::new(),
            current: Some("topic".to_owned()),
        };
        let judged = |command: &str| super::denied_in(command, Path::new("/w"), &ground, 0);
        assert!(judged("git -C /bay push origin x:main").is_some());
        assert!(judged("git push origin x:main").is_none());
        assert!(judged("git -C /bay push origin x:dev").is_none());
        assert!(judged("git -C / -C bay push origin x:main").is_some());
        assert!(judged("cd /bay && git push origin x:main").is_some());
        assert!(judged("cd /bay; cd /w && git push origin x:main").is_none());
        assert!(judged("bash -c 'cd /bay && git push origin x:main'").is_some());
        assert!(judged("cd /bay && bash -c 'git push origin x:main'").is_some());
        assert!(judged("git -C \"$B\" push origin x:dev").is_some());
        assert!(judged("git -C ~/bay push origin x:dev").is_some());
    }

    /// G322 (owed by the hooks research, claim 12): every spelling of a force push is refused,
    /// on any branch, not only `-f` alone.
    #[test]
    fn every_force_push_spelling_is_denied() {
        for command in [
            "git push -f origin topic",
            "git push -fu origin topic",
            "git push -uf origin topic",
            "git push -vf origin topic",
            "git push -qf origin topic",
            "git push --force origin topic",
            "git push --force-with-lease origin topic",
            "git push --force-with-lease=topic origin topic",
            "git push --force-if-includes origin topic",
            "git push origin +topic",
            "git push origin +topic:topic",
            "git push origin +HEAD:refs/heads/topic",
            "git -C . push -f origin topic",
            "env GIT_TRACE=1 git push -fu origin topic",
            "bash -c 'git push -uf origin topic'",
            "git push origin :main",
            "git push --delete origin main",
            "git push -d origin main",
        ] {
            assert!(
                denied(command, "main", Some("topic")).is_some(),
                "{command} is a force push or a delete of main, and was let through"
            );
        }
        // A cluster without `f` is not a force push.
        assert!(denied("git push -u origin topic", "main", Some("topic")).is_none());
        assert!(denied("git push -uv origin topic", "main", Some("topic")).is_none());
    }

    #[test]
    fn every_shape_on_the_list_is_denied() {
        for command in [
            "git reset --hard",
            "git reset --hard HEAD~1",
            "git clean -f",
            "git clean -fd",
            "git branch -D old",
            "git checkout .",
            "git restore .",
            "git push --force origin topic",
            "git push --force-with-lease origin topic",
            "git push -f",
            "git push origin +topic",
            "git push origin main",
            "git push origin HEAD:main",
            "git push origin x:refs/heads/main",
            "git push --all origin",
            "cd sub && git -C .. reset --hard",
        ] {
            assert!(
                denied(command, "main", Some("topic")).is_some(),
                "{command}"
            );
        }
    }

    /// G899: a fetch that writes a copy of every bay ref outside `refs/bay/` is denied, also
    /// forced, quoted, wrapped or as a glob of every ref; a fetch that writes no copy runs.
    #[test]
    fn a_fetch_that_copies_every_bay_ref_is_denied_and_one_that_copies_none_runs() {
        for command in [
            "git fetch -q origin 'refs/bay/*:refs/remotes/origin-bay/*'",
            "git fetch -q origin +refs/bay/*:refs/remotes/origin-bay/* main",
            "git fetch origin \"refs/bay/changes/*:refs/peek/changes/*\"",
            "git fetch origin 'refs/*:refs/remotes/all/*'",
            "git -C /w fetch --prune origin 'refs/bay*:refs/x*'",
            "bash -c \"git fetch origin 'refs/bay/*:refs/tmp-audit/*'\"",
        ] {
            let denial = denied(command, "main", Some("topic"));
            assert_eq!(
                denial.as_ref().map(|denial| denial.shape),
                Some("git fetch of every bay ref"),
                "{command}"
            );
        }
        for command in [
            "git fetch origin",
            "git fetch -q origin main",
            "git fetch origin refs/bay/changes/abcd2345",
            "git fetch origin refs/bay/changes/abcd2345:refs/remotes/x/abcd2345",
            "git fetch origin 'refs/bay/*'",
            "git fetch origin 'refs/bay/*:'",
            "git fetch origin '+refs/bay/*:refs/bay/*'",
            "git fetch origin '+refs/*:refs/*'",
            "git fetch origin 'refs/heads/*:refs/remotes/origin/*'",
            "git fetch -q --stdin origin",
        ] {
            assert!(
                denied(command, "main", Some("topic")).is_none(),
                "{command}"
            );
        }
    }

    #[test]
    fn ordinary_commands_and_bay_ref_pushes_run() {
        for command in [
            "git status",
            "git checkout -b topic",
            "git restore src/a.rs",
            "git clean -n",
            "git branch -d merged",
            "git push origin refs/bay/changes/abcd2345",
            "git push origin refs/bay/changes/abcd2345:refs/bay/changes/abcd2345",
            "git push origin topic",
            "echo 'git reset --hard' > notes.txt",
            // G279: `bay save` is bay's own way to land the main checkout's edits.
            "bay save CARD-1",
            "bay save CARD-1 --message 'git push origin main'",
            "bash -c 'bay save CARD-1'",
        ] {
            assert!(
                denied(command, "main", Some("topic")).is_none(),
                "{command}"
            );
        }
    }

    #[test]
    fn a_bare_push_from_trunk_is_a_push_of_trunk() {
        assert!(denied("git push", "main", Some("main")).is_some());
        assert!(denied("git push", "main", Some("topic")).is_none());
    }

    /// NEW-5: a push to a target's ref is denied in every refspec form and names the target; a
    /// push of another branch still runs.
    #[test]
    fn a_push_of_a_target_is_denied() {
        let targets = [
            "refs/heads/staging".to_owned(),
            "refs/deploy/live".to_owned(),
        ];
        for (command, current) in [
            ("git push origin x:refs/heads/staging", "topic"),
            ("git push origin x:staging", "topic"),
            ("git push origin staging", "topic"),
            ("git push origin HEAD:staging", "topic"),
            ("git push origin +x:staging", "topic"),
            ("git push --force origin staging", "topic"),
            ("git push origin --delete staging", "topic"),
            ("git push origin :staging", "topic"),
            ("git push origin HEAD", "staging"),
            ("git push", "staging"),
            ("bash -c 'git push origin x:staging'", "topic"),
        ] {
            let denial = denied_targets(command, "main", &targets, Some(current))
                .unwrap_or_else(|| panic!("{command}"));
            assert_eq!(denial.shape, "git push of a target", "{command}");
            assert!(denial.reason.contains("refs/heads/staging"), "{command}");
        }
        let denial =
            denied_targets("git push origin x:refs/deploy/live", "main", &targets, None).unwrap();
        assert!(denial.reason.contains("refs/deploy/live"));
        for command in ["git push origin topic", "git push origin x:staging-notes"] {
            assert!(
                denied_targets(command, "main", &targets, Some("topic")).is_none(),
                "{command}"
            );
        }
    }

    /// Plan H2: each wrapper of a shape is the same shape, named with the outermost shell
    /// wrapper; the words that run another command are not wrappers in the record.
    #[test]
    fn a_wrapped_shape_is_the_same_shape() {
        for (command, shape, wrapped) in [
            (
                "bash -c 'git reset --hard'",
                "git reset --hard",
                Some("bash -c"),
            ),
            ("sh -c \"git push -f\"", "git push --force", Some("sh -c")),
            (
                "/usr/bin/bash -lc 'git clean -f'",
                "git clean -f",
                Some("bash -c"),
            ),
            (
                "BASH.EXE -c 'git branch -D x'",
                "git branch -D",
                Some("bash -c"),
            ),
            (
                "zsh --no-rcs -c 'git restore .'",
                "git restore .",
                Some("zsh -c"),
            ),
            ("env A=1 B=2 git push origin main", "git push of main", None),
            ("xargs -0 git checkout .", "git checkout .", None),
            ("sudo -E git reset --hard", "git reset --hard", None),
            ("command git push --all", "git push --all", None),
            ("exec git push --mirror", "git push --all", None),
            (
                "bash -c \"env git push origin main\"",
                "git push of main",
                Some("bash -c"),
            ),
            (
                "sudo sh -c 'xargs git clean -fd'",
                "git clean -f",
                Some("sh -c"),
            ),
            (
                "bash -c \"sh -c 'git reset --hard'\"",
                "git reset --hard",
                Some("bash -c"),
            ),
            (
                "ls; bash -c 'cd x || git push -f'",
                "git push --force",
                Some("bash -c"),
            ),
        ] {
            let denial = denied(command, "main", Some("topic"))
                .unwrap_or_else(|| panic!("{command} was allowed"));
            assert_eq!(denial.shape, shape, "{command}");
            assert_eq!(denial.wrapped, wrapped, "{command}");
        }
    }

    #[test]
    fn a_wrapped_ordinary_command_runs() {
        for command in [
            "bash -c 'git status'",
            "sh -c 'echo done > notes.txt' && true",
            "bash -c \"git push origin refs/bay/changes/abcd2345\"",
            "env GIT_TRACE=1 git log",
            "xargs git add",
            "bash script.sh -c",
            "bash -c",
            "sh -c 'sh -c \"ls\"'",
        ] {
            assert!(
                denied(command, "main", Some("topic")).is_none(),
                "{command}"
            );
        }
    }

    /// Past [`super::MAX_DEPTH`] scripts bay does not read on: a mention of Git is denied.
    #[test]
    fn a_wrapper_nested_too_deep_is_denied_when_it_mentions_git() {
        let deep = "bash -c \"sh -c 'bash -c git-status'\"";
        let denial = denied(deep, "main", Some("topic")).unwrap();
        assert_eq!(denial.shape, "nested too deep");
        assert_eq!(denial.wrapped, Some("bash -c"));
        assert!(denied("bash -c \"sh -c 'bash -c ls'\"", "main", Some("topic")).is_none());
    }

    /// NEW-4: in a view of no lane, the shapes that copy from a lane ref are denied; the same
    /// commands of other refs run.
    #[test]
    fn copying_from_a_lane_ref_is_denied() {
        let lanes: Vec<String> = crate::lane::local_patterns("refs/heads/research/*", "origin");
        for (command, shape, wrapped) in [
            ("git merge research/x", "git merge of a lane ref", None),
            (
                "git merge --no-ff -m 'take it' origin/research/x",
                "git merge of a lane ref",
                None,
            ),
            (
                "git merge refs/remotes/origin/research/x~1",
                "git merge of a lane ref",
                None,
            ),
            (
                "git cherry-pick research/x",
                "git cherry-pick of a lane ref",
                None,
            ),
            (
                "git cherry-pick main..research/x",
                "git cherry-pick of a lane ref",
                None,
            ),
            (
                "git cherry-pick -m 1 research/x^2",
                "git cherry-pick of a lane ref",
                None,
            ),
            (
                "git checkout research/x -- src/a.rs",
                "git checkout <lane ref> --",
                None,
            ),
            (
                "git checkout origin/research/x src/a.rs",
                "git checkout <lane ref> --",
                None,
            ),
            (
                "git restore --source research/x src/a.rs",
                "git restore --source <lane ref>",
                None,
            ),
            (
                "git restore --source=origin/research/x .",
                "git restore --source <lane ref>",
                None,
            ),
            (
                "git restore -sresearch/x src/a.rs",
                "git restore --source <lane ref>",
                None,
            ),
            (
                "bash -c 'git merge research/x'",
                "git merge of a lane ref",
                Some("bash -c"),
            ),
        ] {
            let denial = super::denied_lane(command, &lanes)
                .unwrap_or_else(|| panic!("{command} was allowed"));
            assert_eq!(denial.shape, shape, "{command}");
            assert_eq!(denial.wrapped, wrapped, "{command}");
        }
        for command in [
            "git merge topic",
            "git merge -m research/x topic",
            "git cherry-pick abc123",
            "git checkout research/x",
            "git checkout -b research/new",
            "git checkout main -- src/a.rs",
            "git restore --source main src/a.rs",
            "git restore src/a.rs",
            "git log research/x",
            "git diff research/x",
            "echo 'git merge research/x' > notes.txt",
            "git merge researchers/x",
        ] {
            assert!(super::denied_lane(command, &lanes).is_none(), "{command}");
        }
        assert!(super::denied_lane("git merge research/x", &[]).is_none());
    }

    /// Plan W1: a Windows shell runs Git as `git`, `git.exe` or `git.cmd`, by any case and by a
    /// path with either separator. Each is the same Git, so each shape is denied as `git` is.
    /// G810 (a fleet finding, 2026-11-20: a message's text, quoted as a shell quotes an
    /// apostrophe, was read as a command and the call refused; in Code Mode a refusal stops the
    /// program partway): the guard reads a line as a shell does. Git named in a quoted argument or
    /// a heredoc's body is data; Git a command substitution runs is a command.
    #[test]
    fn a_quoted_mention_runs_and_a_substitution_is_judged() {
        for command in [
            "hc send t31 'it'\\''s fine: never git reset --hard here'",
            "hc send t31 \"never run \\\"git reset --hard\\\" here\"",
            "hc send t31 \"$(cat <<'EOF'\nsay \"hi\"\ngit reset --hard is denied\nEOF\n)\"",
            "cat <<EOF > notes.md\ngit push --force origin main\nEOF\ngit status",
            "cat <<-'X'\n\tgit clean -fd\n\tX\nls",
        ] {
            assert!(
                denied(command, "main", Some("topic")).is_none(),
                "{command}"
            );
        }
        for command in [
            "echo $(git reset --hard)",
            "echo \"$(git reset --hard)\"",
            "echo `git clean -fd`",
            "x=$(echo $(git push -f))",
            "cat <<EOF\n$(git reset --hard)\nEOF",
            "hc send t31 'it'\\''s done' && git reset --hard",
            "cd x && git reset --hard",
            "git reset \\\n  --hard",
        ] {
            assert!(
                denied(command, "main", Some("topic")).is_some(),
                "{command}"
            );
        }
    }

    #[test]
    fn git_exe_is_git() {
        for command in [
            "git.exe reset --hard",
            "GIT.EXE push --force origin topic",
            "\"C:\\Program Files\\Git\\cmd\\git.exe\" clean -f",
            "C:/tools/Git.exe push origin main",
            "/c/tools/git.exe -C .. branch -D old",
            "C:\\Git\\cmd\\git reset --hard",
            "GIT reset --hard",
            "Git.Cmd push --force origin topic",
            "C:\\Git\\cmd\\git.bat clean -f",
        ] {
            assert!(
                denied(command, "main", Some("topic")).is_some(),
                "{command}"
            );
        }
        for command in [
            "git.exe status",
            "notgit.exe reset --hard",
            "git.exe.bak reset --hard",
            "gitk reset --hard",
        ] {
            assert!(
                denied(command, "main", Some("topic")).is_none(),
                "{command}"
            );
        }
    }
}
