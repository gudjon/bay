//! G1073 (BACKLOG 505): the machine's half of the relay. While a store's origin does not answer
//! and serves the relay ([`names::RELAY_SERVED`]), a push the origin would have taken goes to the
//! hosted remote as a request ([`Request`]), and the push waits there for the origin's answer.
//! The caller reads Git's own shape of an answer: exit 0 when the origin took the writes, exit 1
//! with each refused ref and the origin's words when it refused them.
//!
//! A request whose answer did not come in time, or whose push failed with no refusal of it, stays
//! pending on this disk: the same push, made again, waits on that request and never makes a
//! second one.

use std::path::Path;
use std::process::{ExitStatus, Output};
use std::time::{Duration, Instant, SystemTime};

use super::{Answer, Request, Write, rev_parse};
use crate::git::{Git, GitError, Route};
use crate::names;

/// How long a pending request is kept for the same push to wait on: a day.
pub(crate) const PENDING_FOR: Duration = Duration::from_hours(24);
/// The first wait between two reads of the answer; each wait doubles, up to [`LONGEST_WAIT`].
const FIRST_WAIT: Duration = Duration::from_millis(250);
/// The longest wait between two reads of the answer.
const LONGEST_WAIT: Duration = Duration::from_secs(2);

/// One ref a push writes, as its words say.
#[derive(Debug, PartialEq, Eq)]
struct Wanted<'a> {
    name: String,
    /// What it writes, `None` to delete the ref.
    from: Option<&'a str>,
    /// Its lease, empty for no ref: `None` when the push names none.
    old: Option<String>,
    force: bool,
}

/// Pushes `git <args>` by the relay of the store's origin on `route`, within `asked` and what is
/// left of this process's deadline.
///
/// # Errors
///
/// The push says what the relay does not carry, writes what the origin does not serve or names
/// no commit, the request could not be made, or its answer did not come in time: then the
/// request stays pending.
pub fn push(git: &Git, args: &[&str], route: &Route, asked: Duration) -> Result<Output, GitError> {
    let shown_args = args.join(" ");
    let failed = |why: String| GitError::Failed {
        args: shown_args.clone(),
        stderr: format!("bay relay: {why}"),
    };
    let Some(within) = crate::deadline::bounded(asked) else {
        return Err(GitError::Deadline { args: shown_args });
    };
    let until = Instant::now() + within;
    let (remote, wanted) = read_push(args).map_err(failed)?;
    let trunk = format!("refs/heads/{}", route.trunk);
    let served = |name: &str| {
        name.starts_with(names::BAY) || name.starts_with(names::NOTES) || name == trunk
    };
    if let Some(stray) = wanted.iter().find(|want| !served(&want.name)) {
        let why = format!("{} is no ref the origin serves", stray.name);
        return Err(failed(why));
    }
    let records = wanted
        .iter()
        .all(|want| want.name.starts_with(names::BAY) || want.name.starts_with(names::NOTES));
    let news = resolve(git, &wanted).map_err(failed)?;
    let writes: Vec<Write> = wanted
        .into_iter()
        .zip(news)
        .map(|(want, new)| Write {
            name: want.name,
            old: want.old,
            new,
            force: want.force,
        })
        .collect();
    let machine = crate::live::machine(git).map_err(failed)?;
    let pending = git
        .store_dir()
        .map(|common| common.join("bay").join("relay-pending"));
    let id = request_id(git, writes, &machine, pending.as_deref()).map_err(failed)?;
    let origin = crate::origin::shown(&route.origin);
    let name = format!("{}{machine}/{id}", names::RELAY);
    let lease = format!("--force-with-lease={name}:");
    let spec = format!("{id}:{name}");
    // The request goes past the client's hook only where the push itself would: bay's records,
    // or a push that said so.
    let mut sent = vec!["push", "--porcelain"];
    if records || args.contains(&"--no-verify") {
        sent.push("--no-verify");
    }
    sent.extend([lease.as_str(), remote, spec.as_str()]);
    let left = until.saturating_duration_since(Instant::now());
    let (code, out, err) = git.run_status_for(&sent, left)?;
    // A request that stands already was made by this push before: its answer is waited on.
    if code != 0 && !out.contains("stale info") {
        // Only the remote's refusal of the request says it is not there. Any other failure (the
        // network's) may have left it standing: git's own outcome goes back for the caller to
        // handle as it would the push's, and the request stays pending for the same push.
        if !refused(&out, &name) {
            let unknown = format!(
                "bay relay: UNKNOWN {id}: {remote} did not say whether it took the request {name}; it may stand, and the same push waits on it again"
            );
            crate::stderr_line!("{unknown}");
            let mut stderr = err.into_bytes();
            stderr.extend_from_slice(format!("{unknown}\n").as_bytes());
            return Ok(Output {
                status: exited(u8::try_from(code).unwrap_or(1)),
                stdout: out.into_bytes(),
                stderr,
            });
        }
        let said = if err.is_empty() { out } else { err };
        let lines = vec![
            format!("bay relay: {remote} took no request {name}: {said}"),
            format!("error: failed to push some refs to '{remote}'"),
        ];
        return Ok(answered(1, &lines));
    }
    let answer_name = format!("{}{machine}/{id}", names::RELAY_DONE);
    let Some(at) = await_answer(git, remote, &answer_name, until)? else {
        crate::stderr_line!(
            "bay relay: UNKNOWN {id}: {origin} did not answer the request {name} in {} s; it stands, and the same push waits on it again",
            within.as_secs()
        );
        return Err(GitError::Timeout {
            args: shown_args,
            secs: within.as_secs(),
        });
    };
    let answer = read_answer(git, remote, &answer_name, &at, &id, until).map_err(|why| {
        failed(format!(
            "UNKNOWN {id}: the answer {answer_name} could not be read: {why}"
        ))
    })?;
    if let Some(dir) = &pending {
        let _ = std::fs::remove_file(dir.join(&id));
    }
    Ok(rendered(&answer, remote, &origin, &id))
}

/// The id of the request for `writes` from `machine`: the one pending in `pending` for the same
/// writes, else a new one, kept there until its answer comes.
fn request_id(
    git: &Git,
    writes: Vec<Write>,
    machine: &str,
    pending: Option<&Path>,
) -> Result<String, String> {
    if let Some(id) = pending.and_then(|dir| waiting(dir, &writes)) {
        return Ok(id);
    }
    let made = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let request = Request {
        writes,
        made: format!("{machine} {made}"),
    };
    let message = request.message();
    let id = commit(git, &request, &message)?;
    if let Some(dir) = pending {
        keep(dir, &id, &message);
    }
    Ok(id)
}

/// Git's shape of the origin's `answer` to the request `id`, pushed to `remote`.
fn rendered(answer: &Answer, remote: &str, origin: &str, id: &str) -> Output {
    if answer.taken {
        crate::stderr_line!("bay relay: {origin} took the push by the relay (request {id})");
        return answered(0, &[]);
    }
    let mut lines: Vec<String> = answer
        .said
        .iter()
        .map(|said| format!("remote: {said}"))
        .collect();
    lines.push(format!("To {remote}"));
    lines.extend(
        answer
            .rejected
            .iter()
            .map(|(name, why)| format!(" ! {name} {why}")),
    );
    lines.push(format!("error: failed to push some refs to '{remote}'"));
    answered(1, &lines)
}

/// Reads the remote and the writes of `git push <words>`.
///
/// # Errors
///
/// The words are no push, say what the relay does not carry, or write one ref twice.
fn read_push<'a>(args: &[&'a str]) -> Result<(&'a str, Vec<Wanted<'a>>), String> {
    let Some((&"push", words)) = args.split_first() else {
        return Err("the call is no push".to_owned());
    };
    let (mut force, mut delete) = (false, false);
    let mut leases: Vec<(String, String)> = Vec::new();
    let mut named = Vec::new();
    for &word in words {
        if let Some(lease) = word.strip_prefix("--force-with-lease=") {
            let Some((name, old)) = lease.split_once(':') else {
                return Err(format!("{word} names no value the ref must hold"));
            };
            if !old.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(format!("{word} names no object id"));
            }
            leases.push((full(name), old.to_owned()));
            continue;
        }
        match word {
            "-q" | "--quiet" | "--atomic" | "--no-verify" => {}
            "-f" | "--force" => force = true,
            "-d" | "--delete" => delete = true,
            _ if word.starts_with('-') => return Err(format!("the relay does not carry {word}")),
            _ => named.push(word),
        }
    }
    let Some((&remote, specs)) = named.split_first() else {
        return Err("the push names no remote".to_owned());
    };
    if specs.is_empty() {
        return Err("the push names no ref".to_owned());
    }
    let mut wanted: Vec<Wanted<'a>> = Vec::with_capacity(specs.len());
    for &spec in specs {
        let (plus, spec) = spec
            .strip_prefix('+')
            .map_or((false, spec), |spec| (true, spec));
        let (from, to) = match spec.split_once(':') {
            _ if delete => (None, spec),
            Some(("", to)) => (None, to),
            Some((from, to)) => (Some(from), to),
            None => (Some(spec), spec),
        };
        let name = full(to);
        if to.is_empty() || wanted.iter().any(|want| want.name == name) {
            return Err(format!("the push writes {spec} twice or names no ref"));
        }
        let old = leases
            .iter()
            .find(|(leased, _)| *leased == name)
            .map(|(_, old)| old.clone());
        wanted.push(Wanted {
            name,
            from,
            old,
            force: force || plus,
        });
    }
    if let Some((leased, _)) = leases
        .iter()
        .find(|(leased, _)| !wanted.iter().any(|want| want.name == *leased))
    {
        return Err(format!("the push leases {leased}, which it does not write"));
    }
    Ok((remote, wanted))
}

/// A ref's full name: a branch's when `name` is not under `refs/`.
fn full(name: &str) -> String {
    if name.starts_with("refs/") {
        name.to_owned()
    } else {
        format!("refs/heads/{name}")
    }
}

/// The commit each of `wanted` writes, in order: empty for a delete.
///
/// # Errors
///
/// Git could not read them, or one names no commit.
fn resolve(git: &Git, wanted: &[Wanted<'_>]) -> Result<Vec<String>, String> {
    let named: Vec<&str> = wanted.iter().filter_map(|want| want.from).collect();
    let mut found = Vec::with_capacity(named.len());
    if !named.is_empty() {
        let mut input = String::new();
        for from in &named {
            input.push_str(from);
            input.push('\n');
        }
        let out = git
            .run_with(
                &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
                &[],
                Some(input.as_bytes()),
            )
            .map_err(|error| error.message())?;
        let mut lines = out.lines();
        for from in &named {
            match lines.next().and_then(|line| line.split_once(' ')) {
                Some((oid, "commit")) if oid.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
                    found.push(oid.to_owned());
                }
                _ => return Err(format!("{from} names no commit")),
            }
        }
    }
    let mut found = found.into_iter();
    Ok(wanted
        .iter()
        .map(|want| want.from.and_then(|_| found.next()).unwrap_or_default())
        .collect())
}

/// Writes the request's commit: the empty tree, each commit it writes a parent, so a push of it
/// carries their objects.
fn commit(git: &Git, request: &Request, message: &str) -> Result<String, String> {
    let mut parents: Vec<&str> = Vec::new();
    for write in &request.writes {
        if !write.new.is_empty() && !parents.contains(&write.new.as_str()) {
            parents.push(&write.new);
        }
    }
    crate::origin::empty_commit(git, &parents, message, ("bay relay", "relay@bay.invalid"))
}

/// The id of the pending request in `dir` that asks for `writes`, kept less than
/// [`PENDING_FOR`] ago; an older one is removed.
fn waiting(dir: &Path, writes: &[Write]) -> Option<String> {
    let mut found = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_none_or(|age| age > PENDING_FOR);
        if stale {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        let asks = std::fs::read_to_string(&path)
            .ok()
            .and_then(|message| Request::read(&message).ok())
            .is_some_and(|request| request.writes == writes);
        if asks && found.is_none() {
            found = entry.file_name().to_str().map(str::to_owned);
        }
    }
    found
}

/// Keeps the request `id` with `message` in `dir` until its answer comes. A request kept
/// nowhere is waited on by this push alone.
fn keep(dir: &Path, id: &str, message: &str) {
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(dir.join(id), message);
    }
}

/// The value of the answer `answer` on `remote` once it stands, read until `until`: `None`
/// when it did not come by then.
///
/// # Errors
///
/// Git could not be run.
fn await_answer(
    git: &Git,
    remote: &str,
    answer: &str,
    until: Instant,
) -> Result<Option<String>, GitError> {
    let mut wait = FIRST_WAIT;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        match git.run_status_for(&["ls-remote", "--refs", remote, answer], left) {
            Ok((0, out, _)) => {
                if let Some(at) = out
                    .lines()
                    .find_map(|line| line.split_once('\t'))
                    .filter(|(_, name)| *name == answer)
                    .map(|(at, _)| at.to_owned())
                {
                    return Ok(Some(at));
                }
            }
            // A remote that did not answer this time is asked again while time is left.
            Ok(_) => {}
            Err(GitError::Timeout { .. } | GitError::Deadline { .. }) => return Ok(None),
            Err(error) => return Err(error),
        }
        std::thread::sleep(wait.min(until.saturating_duration_since(Instant::now())));
        wait = (wait * 2).min(LONGEST_WAIT);
    }
}

/// Reads the answer `answer`, at `at` on `remote`, to the request `id`.
fn read_answer(
    git: &Git,
    remote: &str,
    answer: &str,
    at: &str,
    id: &str,
    until: Instant,
) -> Result<Answer, String> {
    let left = until.saturating_duration_since(Instant::now());
    let fetch = [
        "fetch",
        "--no-write-fetch-head",
        "--no-tags",
        "--quiet",
        remote,
        answer,
    ];
    let (code, _, err) = git
        .run_status_for(&fetch, left)
        .map_err(|error| error.message())?;
    if code != 0 {
        return Err(err);
    }
    if rev_parse(git, &format!("{at}^1"))?.as_deref() != Some(id) {
        return Err(format!("{answer} answers another request"));
    }
    let commit = git
        .run(&["cat-file", "commit", at])
        .map_err(|error| error.message())?;
    let message = commit.split_once("\n\n").map_or("", |(_, message)| message);
    Answer::read(message)
}

/// Whether git's porcelain `out` of a push says the remote refused the ref `name`.
fn refused(out: &str, name: &str) -> bool {
    let ours = format!(":{name}\t");
    out.lines()
        .any(|line| line.starts_with("!\t") && line.contains(&ours))
}

/// Git's shape of a push's answer: `code`, and `lines` on stderr.
fn answered(code: u8, lines: &[String]) -> Output {
    let mut stderr = lines.join("\n");
    if !stderr.is_empty() {
        stderr.push('\n');
    }
    Output {
        status: exited(code),
        stdout: Vec::new(),
        stderr: stderr.into_bytes(),
    }
}

#[cfg(unix)]
fn exited(code: u8) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    ExitStatus::from_raw(i32::from(code) << 8)
}

#[cfg(windows)]
fn exited(code: u8) -> ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    ExitStatus::from_raw(u32::from(code))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::{PENDING_FOR, Request, Wanted, Write, answered, keep, read_push, refused, waiting};

    #[test]
    fn a_push_reads_as_the_writes_it_asks_for() {
        let args = [
            "push",
            "-q",
            "--atomic",
            "--force-with-lease=refs/bay/queue/07:",
            "--force-with-lease=main:0123abcd",
            "origin",
            "4567cdef:refs/bay/queue/07",
            "0123beef:main",
            "+refs/bay/log/a:refs/bay/log/a",
            ":refs/bay/lease/x",
            "refs/notes/bay/evidence/linux-2",
        ];
        let (remote, wanted) = read_push(&args).unwrap();
        assert_eq!(remote, "origin");
        let want = |name: &str, from: Option<&'static str>, old: Option<&str>, force| Wanted {
            name: name.to_owned(),
            from,
            old: old.map(str::to_owned),
            force,
        };
        assert_eq!(
            wanted,
            vec![
                want("refs/bay/queue/07", Some("4567cdef"), Some(""), false),
                want("refs/heads/main", Some("0123beef"), Some("0123abcd"), false),
                want("refs/bay/log/a", Some("refs/bay/log/a"), None, true),
                want("refs/bay/lease/x", None, None, false),
                want(
                    "refs/notes/bay/evidence/linux-2",
                    Some("refs/notes/bay/evidence/linux-2"),
                    None,
                    false
                ),
            ]
        );
        let (_, deleted) = read_push(&["push", "-d", "-f", "origin", "refs/bay/x"]).unwrap();
        assert_eq!(deleted, vec![want("refs/bay/x", None, None, true)]);
    }

    #[test]
    fn a_push_the_relay_does_not_carry_is_refused() {
        for args in [
            &["fetch", "origin", "main"][..],
            &["push", "--porcelain", "origin", "a:refs/bay/x"],
            &["push", "-o", "ci.skip", "origin", "a:refs/bay/x"],
            &["push", "--force-with-lease", "origin", "a:refs/bay/x"],
            &[
                "push",
                "--force-with-lease=refs/bay/x:HEAD~1",
                "origin",
                "a:refs/bay/x",
            ],
            &[
                "push",
                "--force-with-lease=refs/bay/y:",
                "origin",
                "a:refs/bay/x",
            ],
            &["push", "origin", "a:refs/bay/x", "b:refs/bay/x"],
            &["push", "origin"],
            &["push"],
        ] {
            assert!(read_push(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn a_request_kept_for_the_same_writes_is_waited_on_again() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str| Write {
            name: name.to_owned(),
            old: Some(String::new()),
            new: "0123abcd".to_owned(),
            force: false,
        };
        let request = Request {
            writes: vec![write("refs/bay/x")],
            made: "laptop-a 1".to_owned(),
        };
        keep(dir.path(), "4567cdef", &request.message());
        let again = waiting(dir.path(), &[write("refs/bay/x")]);
        assert_eq!(again.as_deref(), Some("4567cdef"));
        assert_eq!(waiting(dir.path(), &[write("refs/bay/y")]), None);
        // A request kept longer than a day is waited on no more, and is removed.
        let kept = dir.path().join("4567cdef");
        let old = SystemTime::now() - PENDING_FOR - Duration::from_secs(60);
        let file = std::fs::File::options().write(true).open(&kept).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        assert_eq!(waiting(dir.path(), &[write("refs/bay/x")]), None);
        assert!(!kept.exists());
    }

    #[test]
    fn only_the_remotes_refusal_of_the_request_says_it_is_not_there() {
        let name = "refs/bay-relay/m/abc";
        let declined = format!(
            "To hosted\n!\tabc:{name}\t[remote rejected] (pre-receive hook declined)\nDone\n"
        );
        let other = "To hosted\n!\tabc:refs/bay-relay/m/abcd\t[rejected] (fetch first)\nDone\n";
        assert!(refused(&declined, name));
        assert!(!refused(other, name));
        assert!(!refused("", name));
    }

    #[test]
    fn an_answer_reads_as_git_would_say_it() {
        let taken = answered(0, &[]);
        assert!(taken.status.success());
        assert_eq!(taken.stderr, [] as [u8; 0]);
        let refused = answered(1, &["error: failed".to_owned()]);
        assert_eq!(refused.status.code(), Some(1));
        assert_eq!(refused.stderr, b"error: failed\n");
    }
}
