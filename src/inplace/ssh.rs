//! G1184 (the owner's ask of 2026-12-15: the runner that merges moves main on the origin's
//! machine, so the merge and the ref move stay local there). A landing whose push goes to a bay
//! origin over ssh moves the refs on the origin's machine, as [`super::in_place`] does for an
//! origin on the runner's own disk. The runner sends one request over the ssh Git itself would
//! use: the moves and a pack of the objects the origin may lack, which leaves out what the
//! origin's values of the moved refs reach (G1244). `bay host take <path>` there
//! ingests the pack, judges the moves with the origin's own judge and moves them in one
//! transaction, its reflog saying [`MESSAGE`].
//!
//! It works with any ssh setup a Git push works with, and needs nothing set: the URL forms Git
//! reads (`ssh://[user@]host[:port]/path`, `[user@]host:path`, a path under `~`),
//! `GIT_SSH_COMMAND`, `core.sshCommand`, `GIT_SSH`, `ssh.variant`, and what the ssh client's
//! own config sets (a key, a jump host, a port). A machine turns it off with
//! `git config bay.landInPlace false` ([`KEY`]); `bay.originProgram` names bay on the origin's
//! machine when it is not on that machine's search path ([`PROGRAM_KEY`]). When the origin's
//! machine has no bay that takes a landing, or anything before the transaction does not hold, the
//! push goes as before, and its own words answer it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{BufRead, Read, Write as _};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::git::{Git, GitError};
use crate::repo::Repo;

use super::Resolved;

/// This machine's switch: `git config bay.landInPlace false` sends each landing as a push.
pub const KEY: &str = "bay.landInPlace";

/// The program the origin's machine runs: `bay` on its search path unless this key names another.
pub const PROGRAM_KEY: &str = "bay.originProgram";

/// The reflog message of a ref a landing moved by ssh.
pub const MESSAGE: &str = "bay: landed in place by ssh";

/// The first line of a request and of its answer.
const HELLO: &str = "bay take 1";

/// The start of the answer's last line.
const ANSWER: &str = "bay take: ";

/// The answer of a take that moved the refs.
const MOVED: &str = "moved";

/// The most pack bytes one request carries.
const MOST_PACK: u64 = 256 << 20;

/// The most refs one request moves.
const MOST_MOVES: usize = 4096;

/// The longest line of a request.
const MOST_LINE: u64 = 4096;

/// How long a landing waits for the origin's answer: the judge's and the peer's bounds and the
/// objects.
const BOUND: Duration = Duration::from_secs(120);

/// How long the read of a lost answer waits.
const CHECK_BOUND: Duration = Duration::from_secs(30);

/// How long a process sends its landings as pushes after the origin's machine took none.
const ASK_AGAIN: Duration = Duration::from_secs(600);

/// Each origin whose machine took no landing, by its URL: when, and why.
static NO_TAKE: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

/// Whether this machine moves a landing on the ssh origin `origin` in place: yes, unless [`KEY`]
/// says no or the origin's machine took none in the last [`ASK_AGAIN`].
#[must_use]
pub fn wanted(git: &Git, origin: &str) -> bool {
    let on = git
        .config_get(KEY)
        .ok()
        .flatten()
        .is_none_or(|value| super::yes(&value));
    let asked = NO_TAKE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(origin)
        .is_some_and(|when| when.elapsed() < ASK_AGAIN);
    on && !asked
}

/// An ssh URL as Git reads it.
#[derive(Debug, PartialEq, Eq)]
pub struct Address {
    /// `[user@]host`, as ssh takes it.
    host: String,
    port: Option<String>,
    /// The repository's path on the host: absolute, under a home (`~/...`), or from the login
    /// directory.
    path: String,
}

impl Address {
    /// The ssh address of `url`: `ssh://`, `git+ssh://` and `ssh+git://` URLs, and Git's
    /// scp-like `[user@]host:path`. `None` for any other URL, a local path, or a host or port
    /// that would read as an ssh option, which Git refuses too.
    #[must_use]
    pub fn parse(url: &str) -> Option<Self> {
        let (place, path) = if let Some(rest) = ["ssh://", "git+ssh://", "ssh+git://"]
            .iter()
            .find_map(|scheme| url.strip_prefix(scheme))
        {
            let (place, path) = rest.split_at(rest.find('/')?);
            // Git: `ssh://host/~user/path` names a path under a home.
            let path = path
                .strip_prefix('/')
                .filter(|path| path.starts_with('~'))
                .unwrap_or(path);
            (place, path)
        } else if url.contains("://") {
            return None;
        } else {
            scp(url)?
        };
        let (host, port) = host_and_port(place);
        let option = |word: &str| word.is_empty() || word.starts_with('-');
        if option(&host) || port.as_deref().is_some_and(option) || path.is_empty() {
            return None;
        }
        Some(Self {
            host,
            port,
            path: path.to_owned(),
        })
    }
}

/// Git's scp-like URL `[user@]host:path`: a `:` before any `/`, past a host in brackets.
fn scp(url: &str) -> Option<(&str, &str)> {
    let colon = url.find(':')?;
    if url.find('/').is_some_and(|slash| slash < colon) {
        return None;
    }
    let start = url.find("@[").map_or(0, |at| at + 1);
    let after = if url[start..].starts_with('[') {
        start + url[start..].find(']')?
    } else {
        0
    };
    let colon = after + url[after..].find(':')?;
    Some((&url[..colon], &url[colon + 1..]))
}

/// Git's `get_host_and_port`: `[user@]host[:port]`, the host perhaps in brackets (`[::1]`,
/// `user@[::1]:22`, `[host:22]`).
fn host_and_port(place: &str) -> (String, Option<String>) {
    let start = place.find("@[").map_or(0, |at| at + 1);
    if let Some(inner) = place[start..].strip_prefix('[')
        && let Some(close) = inner.find(']')
    {
        let host = format!("{}{}", &place[..start], &inner[..close]);
        if let Some((_, port)) = port_split(&inner[close + 1..]) {
            return (host, Some(port.to_owned()));
        }
        return match port_split(&host) {
            Some((host, port)) => (host.to_owned(), Some(port.to_owned())),
            None => (host, None),
        };
    }
    match port_split(place) {
        Some((host, port)) => (host.to_owned(), Some(port.to_owned())),
        None => (place.strip_suffix(':').unwrap_or(place).to_owned(), None),
    }
}

/// `text` split at its first `:` when a port number follows it to the end.
fn port_split(text: &str) -> Option<(&str, &str)> {
    let (host, port) = text.split_once(':')?;
    (!port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u32>().is_ok_and(|port| port < 65536))
    .then_some((host, port))
}

/// The kind of ssh client, as Git names it (`ssh.variant`): which words set a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Variant {
    /// OpenSSH, and any client Git does not name.
    Ssh,
    /// Only a host and a command: no port.
    Simple,
    Plink,
    Putty,
    Tortoise,
}

impl Variant {
    /// The variant `GIT_SSH_VARIANT` or `ssh.variant` names.
    fn named(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "simple" => Self::Simple,
            "plink" => Self::Plink,
            "putty" => Self::Putty,
            "tortoiseplink" => Self::Tortoise,
            _ => Self::Ssh,
        }
    }

    /// The variant of the program a command starts with, by its file name, as Git reads it.
    fn of(command: &str) -> Self {
        let program = command.split_whitespace().next().unwrap_or_default();
        let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
        let name = name.to_ascii_lowercase();
        match name.strip_suffix(".exe").unwrap_or(&name) {
            "plink" => Self::Plink,
            "tortoiseplink" => Self::Tortoise,
            _ => Self::Ssh,
        }
    }
}

/// The words after the ssh program: Git's for the variant, then the host and the remote command.
fn ssh_args(variant: Variant, address: &Address, remote: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    if variant == Variant::Tortoise {
        args.push("-batch".to_owned());
    }
    if let Some(port) = &address.port {
        let flag = match variant {
            Variant::Ssh => "-p",
            Variant::Plink | Variant::Putty | Variant::Tortoise => "-P",
            Variant::Simple => return Err("the ssh variant 'simple' sets no port".to_owned()),
        };
        args.push(flag.to_owned());
        args.push(port.clone());
    }
    args.push(address.host.clone());
    args.push(remote.to_owned());
    Ok(args)
}

/// The ssh command a Git push of the store `git` runs for `address`, with `remote` as the
/// command on the other side: `GIT_SSH_COMMAND` or `core.sshCommand` through the shell, else
/// `GIT_SSH`, else `ssh`.
fn ssh(git: &Git, address: &Address, remote: &str) -> Result<Command, String> {
    let env = |key: &str| {
        std::env::var(key)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    let set = |key: &str| {
        git.config_get(key)
            .ok()
            .flatten()
            .filter(|value| !value.trim().is_empty())
    };
    let (program, shell) = match env("GIT_SSH_COMMAND").or_else(|| set("core.sshCommand")) {
        Some(command) => (command, true),
        None => (env("GIT_SSH").unwrap_or_else(|| "ssh".to_owned()), false),
    };
    let variant = env("GIT_SSH_VARIANT")
        .or_else(|| set("ssh.variant"))
        .map_or_else(|| Variant::of(&program), |name| Variant::named(&name));
    let args = ssh_args(variant, address, remote)?;
    let mut command = if shell {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(format!("{program} \"$@\""))
            .arg(&program);
        command
    } else {
        Command::new(&program)
    };
    command.args(args);
    Ok(command)
}

/// `word` in single quotes for the remote shell, any quote in it closed and escaped.
fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// [`super::land`] on the ssh origin `origin` at `address`: `Ok(None)` moved,
/// `Ok(Some(refusal))` refused, `Err(why)` the push goes.
pub(super) fn land(
    repo: &Repo,
    origin: &str,
    address: &Address,
    args: &[&str],
) -> Result<Option<String>, String> {
    let words = super::words(args).ok_or("a word of the push that bay does not move in place")?;
    if words.remote != repo.remote() {
        return Err(format!("the push goes to {}", words.remote));
    }
    let fetches = super::fetch_specs(&repo.git, words.remote)?;
    let moves = super::resolve(&repo.git, &words)?;
    // G1244: a ref that rides with no lease and that no fetch tracks, as a runner's evidence
    // notes, has no other base, and its whole history would go in each pack. A read that fails
    // leaves the pack larger, never short: the origin checks that it holds every object.
    let held = values(repo, origin, &moves).unwrap_or_default();
    let (pack, count) = pack(
        &repo.git,
        &fetches,
        &moves,
        &held,
        &repo.trunk_tracking_ref(),
    )?;
    let program = repo
        .git
        .config_get(PROGRAM_KEY)
        .ok()
        .flatten()
        .filter(|program| !program.trim().is_empty())
        .unwrap_or_else(|| "bay".to_owned());
    let remote = format!("{program} host take {}", quote(&address.path));
    let command = ssh(&repo.git, address, &remote)?;
    let request = request(&moves, &pack, count);
    let started = Instant::now();
    let ran = crate::git::run_bounded_for(command, "ssh bay host take", Some(&request), BOUND);
    crate::git::record_call("take", started.elapsed());
    let output = match ran {
        Ok(output) => output,
        Err(GitError::Spawn(error)) => return Err(format!("ssh cannot start: {error}")),
        Err(error) => return confirm(repo, origin, &fetches, &moves, &error.message()),
    };
    let said = String::from_utf8_lossy(&output.stdout);
    let mut lines = said.lines();
    if lines.next() != Some(HELLO) {
        NO_TAKE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(origin.to_owned(), Instant::now());
        let stderr = String::from_utf8_lossy(&output.stderr);
        let words = stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("no words");
        let code = output
            .status
            .code()
            .map_or_else(|| "a signal".to_owned(), |code| format!("exit {code}"));
        return Err(format!(
            "the origin's machine takes no landing over ssh ({code}: {})",
            one_line(words)
        ));
    }
    match lines
        .filter_map(|line| line.strip_prefix(ANSWER))
        .next_back()
    {
        Some(MOVED) => {
            super::track(&repo.git, &fetches, &tracked(&moves));
            Ok(None)
        }
        Some(answer) => match answer.split_once(' ') {
            Some(("refused", refusal)) => Ok(Some(refusal.to_owned())),
            Some(("push", why)) => Err(format!("the origin's machine: {why}")),
            _ => confirm(repo, origin, &fetches, &moves, answer),
        },
        None => confirm(
            repo,
            origin,
            &fetches,
            &moves,
            "the origin's machine did not answer",
        ),
    }
}

/// The moves as the tracking refs take them: each ref's new value.
fn tracked(moves: &[Resolved]) -> Vec<super::Update> {
    moves
        .iter()
        .map(|one| (one.name.clone(), None, one.new.clone()))
        .collect()
}

/// The origin's answer was lost (`lost` says how): the landing moved when each ref it moves holds
/// the landing's value on the origin now.
fn confirm(
    repo: &Repo,
    origin: &str,
    fetches: &[String],
    moves: &[Resolved],
    lost: &str,
) -> Result<Option<String>, String> {
    let held = values(repo, origin, moves).map_err(|error| {
        format!(
            "{lost}, and the origin's refs cannot be read: {}",
            error.message()
        )
    })?;
    if moves
        .iter()
        .all(|one| held.get(&one.name).map(String::as_str) == one.new.as_deref())
    {
        super::track(&repo.git, fetches, &tracked(moves));
        Ok(None)
    } else {
        Err(format!("{lost}, and the origin does not hold the landing"))
    }
}

/// The origin's value of each ref `moves` moves, by name; a ref the origin lacks is absent.
fn values(
    repo: &Repo,
    origin: &str,
    moves: &[Resolved],
) -> Result<BTreeMap<String, String>, GitError> {
    if moves.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut args = vec!["ls-remote", origin];
    args.extend(moves.iter().map(|one| one.name.as_str()));
    let listed = repo.git.run_bytes_for(&args, &[], None, CHECK_BOUND)?;
    Ok(String::from_utf8_lossy(&listed)
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(_, name)| moves.iter().any(|one| one.name == *name))
        .map(|(oid, name)| (name.to_owned(), oid.to_owned()))
        .collect())
}

/// A pack of the objects the moves' new values reach that the store of `git` holds and that
/// neither each lease, nor each moved ref's tracking value, nor its value on the origin
/// (`held`, G1244), nor `tracking` reaches; and its count.
/// An object this store lacks is left out: the origin's check finds whether it holds it.
fn pack(
    git: &Git,
    fetches: &[String],
    moves: &[Resolved],
    held: &BTreeMap<String, String>,
    tracking: &str,
) -> Result<(Vec<u8>, usize), String> {
    let tips: Vec<&str> = moves.iter().filter_map(|one| one.new.as_deref()).collect();
    let mapped: Vec<String> = moves
        .iter()
        .filter_map(|one| {
            fetches
                .iter()
                .find_map(|spec| super::tracked(spec, &one.name))
        })
        .collect();
    let mapped: Vec<&str> = mapped.iter().map(String::as_str).collect();
    let known = git.ref_targets(&mapped).map_err(|error| error.message())?;
    let bases: Vec<&str> = moves
        .iter()
        .filter_map(|one| one.lease.as_ref().and_then(Option::as_deref))
        .chain(known.values().map(String::as_str))
        .chain(held.values().map(String::as_str))
        .collect();
    let objects = super::objects(git, &tips, &bases, tracking)?;
    let here: Vec<&str> = objects
        .iter()
        .filter(|(_, here)| **here)
        .map(|(oid, _)| oid.as_str())
        .collect();
    if here.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let list = here.iter().fold(String::new(), |mut text, oid| {
        let _ = writeln!(text, "{oid}");
        text
    });
    let pack = git
        .run_bytes(
            &["pack-objects", "--stdout", "-q"],
            &[("GIT_NO_LAZY_FETCH", "1")],
            Some(list.as_bytes()),
        )
        .map_err(|error| {
            format!(
                "the landing's objects cannot be packed: {}",
                error.message()
            )
        })?;
    Ok((pack, here.len()))
}

/// The request: [`HELLO`], one `move <ref> <new|-> <+|=> <*|-|lease>` line per ref, then
/// `pack <bytes> <objects>` and the pack.
fn request(moves: &[Resolved], pack: &[u8], count: usize) -> Vec<u8> {
    let mut text = format!("{HELLO}\n");
    for one in moves {
        let lease = match &one.lease {
            None => "*",
            Some(None) => "-",
            Some(Some(oid)) => oid,
        };
        let _ = writeln!(
            text,
            "move {} {} {} {lease}",
            one.name,
            one.new.as_deref().unwrap_or("-"),
            if one.forced { '+' } else { '=' },
        );
    }
    let _ = writeln!(text, "pack {} {count}", pack.len());
    let mut bytes = text.into_bytes();
    bytes.extend_from_slice(pack);
    bytes
}

/// `text` on one line, at most 600 characters.
fn one_line(text: &str) -> String {
    let line = text
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    line.chars().take(600).collect()
}

/// `bay host take <path>` (hidden): takes one landing from the standard input into the origin at
/// `path` and answers on the standard output, [`HELLO`] first and the answer last. It exits 0
/// whatever the answer.
#[must_use]
pub fn serve(path: &str) -> u8 {
    let hello = {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{HELLO}").and_then(|()| out.flush())
    };
    if hello.is_err() {
        return 1;
    }
    let answer = match taken(path) {
        Ok(None) => MOVED.to_owned(),
        Ok(Some(refusal)) => format!("refused {}", one_line(&refusal)),
        Err(why) => format!("push {}", one_line(&why)),
    };
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{ANSWER}{answer}").and_then(|()| out.flush());
    0
}

/// [`serve`]: reads the request, then takes it as [`super::in_place`] takes a landing.
fn taken(path: &str) -> Result<Option<String>, String> {
    let mut input = std::io::BufReader::new(std::io::stdin().lock());
    let request = Request::read(&mut input)?;
    let at = located(path)?;
    let origin = Git::new(&at);
    // G1166: an origin whose peer holds main takes no landing.
    crate::origin::peer::judge(&origin, &at)?;
    let names: Vec<&str> = request.moves.iter().map(|one| one.name.as_str()).collect();
    let taking = super::Taking::read(&origin, &at, &names)?;
    if let Some(most) = origin
        .config_get("receive.maxInputSize")
        .ok()
        .flatten()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|most| *most > 0)
        && request.pack.len() > most
    {
        return Err("the origin sets receive.maxInputSize below the landing's pack".to_owned());
    }
    ingest(&origin, &request.pack, request.count)?;
    connected(&origin, &request.moves)?;
    let updates = super::judged(&origin, &origin, &request.moves)?;
    super::take(&origin, &at, &taking, &updates, MESSAGE)
}

/// One request as [`request`] writes it.
struct Request {
    moves: Vec<Resolved>,
    pack: Vec<u8>,
    /// The pack's object count.
    count: usize,
}

impl Request {
    fn read(input: &mut impl BufRead) -> Result<Self, String> {
        let mut line = String::new();
        next_line(input, &mut line)?;
        if line != HELLO {
            return Err(format!("the request does not start with {HELLO}"));
        }
        let mut moves: Vec<Resolved> = Vec::new();
        loop {
            next_line(input, &mut line)?;
            let words: Vec<&str> = line.split(' ').collect();
            match words.as_slice() {
                ["move", name, new, forced, lease] => {
                    let oid = |word: &str| {
                        crate::compact::is_object_id(word)
                            .then(|| word.to_owned())
                            .ok_or_else(|| "a move names no object id".to_owned())
                    };
                    if moves.len() >= MOST_MOVES {
                        return Err(format!("the request moves more than {MOST_MOVES} refs"));
                    }
                    if !name.starts_with("refs/") || moves.iter().any(|seen| seen.name == *name) {
                        return Err("a move names no ref, or one twice".to_owned());
                    }
                    let new = match *new {
                        "-" => None,
                        word => Some(oid(word)?),
                    };
                    let forced = match *forced {
                        "+" => true,
                        "=" => false,
                        _ => return Err("a move is neither forced nor plain".to_owned()),
                    };
                    let lease = match *lease {
                        "*" => None,
                        "-" => Some(None),
                        word => Some(Some(oid(word)?)),
                    };
                    moves.push(Resolved {
                        name: (*name).to_owned(),
                        new,
                        forced,
                        lease,
                    });
                }
                ["pack", length, count] => {
                    let length: u64 = length
                        .parse()
                        .map_err(|_| "the pack's length is no number".to_owned())?;
                    let count: usize = count
                        .parse()
                        .map_err(|_| "the pack's count is no number".to_owned())?;
                    if length > MOST_PACK {
                        return Err(format!(
                            "the landing's pack is larger than {} MiB",
                            MOST_PACK >> 20
                        ));
                    }
                    if moves.is_empty() {
                        return Err("the request moves no ref".to_owned());
                    }
                    let mut pack = Vec::new();
                    input
                        .take(length)
                        .read_to_end(&mut pack)
                        .map_err(|error| format!("the pack cannot be read: {error}"))?;
                    if pack.len() as u64 != length {
                        return Err("the request ends inside its pack".to_owned());
                    }
                    return Ok(Self { moves, pack, count });
                }
                _ => return Err("the request has a line bay does not read".to_owned()),
            }
        }
    }
}

/// Reads the next line of `input` into `line`, without its newline.
fn next_line(input: &mut impl BufRead, line: &mut String) -> Result<(), String> {
    line.clear();
    input
        .take(MOST_LINE)
        .read_line(line)
        .map_err(|error| format!("the request cannot be read: {error}"))?;
    if line.pop() != Some('\n') {
        return Err("the request ends early, or has a line too long".to_owned());
    }
    Ok(())
}

/// The bare repository `path` names, as Git's own transport finds it: under the home for `~/`,
/// from the login directory when relative, and with `.git` after it when that is the one.
fn located(path: &str) -> Result<PathBuf, String> {
    let named = if path == "~" || path.starts_with("~/") {
        let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
        PathBuf::from(home).join(path.trim_start_matches('~').trim_start_matches('/'))
    } else if path.starts_with('~') {
        return Err("bay takes no landing under another user's home".to_owned());
    } else {
        PathBuf::from(path)
    };
    let named = std::path::absolute(&named).unwrap_or(named);
    let suffixed = PathBuf::from(format!("{}.git", named.display()));
    [named.clone(), suffixed]
        .into_iter()
        .find(|dir| crate::git::is_bare_dir(dir))
        .ok_or_else(|| format!("{} is no bare repository", named.display()))
}

/// Writes the pack's objects into the origin as a push writes them: loose below the unpack limit,
/// else as a pack.
fn ingest(origin: &Git, pack: &[u8], count: usize) -> Result<(), String> {
    if pack.is_empty() {
        return Ok(());
    }
    let limit = ["receive.unpackLimit", "transfer.unpackLimit"]
        .iter()
        .find_map(|key| {
            origin
                .config_get(key)
                .ok()
                .flatten()
                .and_then(|value| value.trim().parse::<usize>().ok())
        })
        .unwrap_or(100);
    let args: &[&str] = if count < limit {
        &["unpack-objects", "-q"]
    } else {
        &["index-pack", "--stdin"]
    };
    origin
        .run_bytes_for(args, &[], Some(pack), BOUND)
        .map(|_| ())
        .map_err(|error| {
            format!(
                "the origin cannot take the landing's objects: {}",
                error.message()
            )
        })
}

/// The origin holds every object the moves' new values reach, as a push's check finds.
fn connected(origin: &Git, moves: &[Resolved]) -> Result<(), String> {
    let tips =
        moves
            .iter()
            .filter_map(|one| one.new.as_deref())
            .fold(String::new(), |mut text, oid| {
                let _ = writeln!(text, "{oid}");
                text
            });
    if tips.is_empty() {
        return Ok(());
    }
    origin
        .run_with(
            &[
                "rev-list",
                "--objects",
                "--stdin",
                "--not",
                "--all",
                "--quiet",
            ],
            &[],
            Some(tips.as_bytes()),
        )
        .map(|_| ())
        .map_err(|_| "the origin lacks an object the landing reaches".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{Address, Request, Resolved, Variant, quote, request, ssh_args};

    fn address(host: &str, port: Option<&str>, path: &str) -> Address {
        Address {
            host: host.to_owned(),
            port: port.map(str::to_owned),
            path: path.to_owned(),
        }
    }

    #[test]
    fn the_url_forms_git_reads_name_the_same_host_port_and_path() {
        for (url, expected) in [
            (
                "ssh://box/srv/repo.git",
                Some(address("box", None, "/srv/repo.git")),
            ),
            (
                "ssh://git@box:2222/srv/repo.git",
                Some(address("git@box", Some("2222"), "/srv/repo.git")),
            ),
            (
                "git+ssh://box/srv/repo.git",
                Some(address("box", None, "/srv/repo.git")),
            ),
            (
                "ssh+git://box/srv/repo.git",
                Some(address("box", None, "/srv/repo.git")),
            ),
            (
                "ssh://box/~/repo.git",
                Some(address("box", None, "~/repo.git")),
            ),
            (
                "ssh://[::1]:22/srv/repo.git",
                Some(address("::1", Some("22"), "/srv/repo.git")),
            ),
            (
                "ssh://user@[fe80::1]/r",
                Some(address("user@fe80::1", None, "/r")),
            ),
            ("box:repo.git", Some(address("box", None, "repo.git"))),
            (
                "git@box:team/repo.git",
                Some(address("git@box", None, "team/repo.git")),
            ),
            (
                "box:/srv/repo.git",
                Some(address("box", None, "/srv/repo.git")),
            ),
            ("box:~/repo.git", Some(address("box", None, "~/repo.git"))),
            (
                "[box:2222]:repo.git",
                Some(address("box", Some("2222"), "repo.git")),
            ),
            ("[::1]:repo.git", Some(address("::1", None, "repo.git"))),
            ("/srv/repo.git", None),
            ("./a:b", None),
            ("file:///srv/repo.git", None),
            ("https://forge/team/repo.git", None),
            ("-oProxyCommand=touch:repo", None),
            ("ssh://-oProxyCommand=x/repo", None),
            ("ssh://box", None),
            ("box:", None),
        ] {
            assert_eq!(Address::parse(url), expected, "{url}");
        }
    }

    #[test]
    fn each_ssh_variant_gets_the_port_in_its_own_words() {
        let at = Address::parse("ssh://git@box:2222/srv/r").unwrap();
        let words = |variant| ssh_args(variant, &at, "bay host take '/srv/r'");
        assert_eq!(
            words(Variant::Ssh).unwrap(),
            ["-p", "2222", "git@box", "bay host take '/srv/r'"]
        );
        assert_eq!(
            words(Variant::Plink).unwrap(),
            ["-P", "2222", "git@box", "bay host take '/srv/r'"]
        );
        assert_eq!(
            words(Variant::Tortoise).unwrap(),
            ["-batch", "-P", "2222", "git@box", "bay host take '/srv/r'"]
        );
        assert!(words(Variant::Simple).is_err());
        let plain = Address::parse("box:r").unwrap();
        assert_eq!(
            ssh_args(Variant::Simple, &plain, "c").unwrap(),
            ["box", "c"]
        );
        assert_eq!(Variant::of("/usr/bin/ssh -i key"), Variant::Ssh);
        assert_eq!(Variant::of("C:\\tools\\PLINK.EXE"), Variant::Plink);
        assert_eq!(Variant::of("tortoiseplink"), Variant::Tortoise);
        assert_eq!(Variant::named("Simple"), Variant::Simple);
        assert_eq!(Variant::named("auto"), Variant::Ssh);
    }

    #[test]
    fn a_path_is_quoted_for_the_remote_shell() {
        assert_eq!(quote("/srv/it's.git"), "'/srv/it'\\''s.git'");
    }

    #[test]
    fn a_request_reads_back_as_written() {
        let oid = "a".repeat(40);
        let lease = "b".repeat(40);
        let moves = vec![
            Resolved {
                name: "refs/heads/main".to_owned(),
                new: Some(oid.clone()),
                forced: false,
                lease: Some(Some(lease)),
            },
            Resolved {
                name: "refs/bay/x".to_owned(),
                new: None,
                forced: true,
                lease: Some(None),
            },
            Resolved {
                name: "refs/bay/y".to_owned(),
                new: Some(oid),
                forced: true,
                lease: None,
            },
        ];
        let bytes = request(&moves, b"PACK-bytes", 3);
        let read = Request::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(read.moves, moves);
        assert_eq!(read.pack, b"PACK-bytes");
        assert_eq!(read.count, 3);
        // A request cut inside its pack is refused.
        let cut = &bytes[..bytes.len() - 2];
        assert!(Request::read(&mut &cut[..]).is_err());
    }
}
