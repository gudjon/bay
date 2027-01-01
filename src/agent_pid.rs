//! The session of the agent that runs a bay command.
//!
//! Only Claude Code hands an agent's shell its session (`BAY_SESSION`). Under any
//! other product, an agent's own `bay save` knew no session, so its own hook's lock refused it
//! `PATH_HELD` until the turn ended. Both run under the agent's process: a product starts its
//! hooks and its shell commands through a shell, from its own process. So each hook names its
//! session against the agent's process, the nearest ancestor that is no shell, by its pid and
//! start time (a pid is reused; the pair is not), in `<git-common-dir>/bay/agents/<pid>`. A bay
//! command with no `BAY_SESSION` walks its own ancestors to the first one so named whose start
//! time still matches, and acts as that session. A person's terminal is no agent's process,
//! so it finds none, and acts as before. Unix only: elsewhere nothing is named or found.

use std::path::{Path, PathBuf};

/// The programs a product starts its hooks and tools through, never the agent itself.
const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "fish", "ash", "busybox"];

/// G1338 (seen 2026-12-27: a talk's ack named a session that had ended five days before): the
/// service managers that take over a process whose parent ended. One is no agent's process, and
/// every background program of the machine is below it, so a walk up ends there.
const MANAGERS: &[&str] = &["systemd", "init", "launchd"];

/// How far up a command looks for an agent's process.
const MAX_DEPTH: usize = 16;

/// A process: its parent's pid, its start time as the system reports it, and its name.
struct Process {
    parent: u32,
    start: String,
    name: String,
}

/// The folder of the agents' names in the repository whose git common directory is `common`.
fn dir(common: &Path) -> PathBuf {
    common.join("bay").join("agents")
}

/// Names `session` against the agent's process of this hook, in the repository whose git
/// common directory is `common`. A hook with no agent's process above it names nothing. Best
/// effort: a name that cannot be written leaves the command as it would be without one.
pub fn remember(common: &Path, session: &str) {
    let Some((pid, agent)) = agent_of(std::process::id()) else {
        return;
    };
    let path = dir(common).join(pid.to_string());
    let text = format!("{}\n{session}\n", agent.start);
    if std::fs::read_to_string(&path).is_ok_and(|now| now == text) {
        return;
    }
    if std::fs::create_dir_all(dir(common)).is_err() {
        return;
    }
    // Written beside its place, then renamed: a reader never sees half a name.
    let part = path.with_extension(format!("part-{}", std::process::id()));
    if std::fs::write(&part, &text).is_ok() && crate::durable::rename(&part, &path).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

/// The session a hook named against one of this process's ancestors, the nearest first, in
/// the repository whose git common directory is `common`; `None` when none is named, or its
/// process has ended and its pid was reused.
#[must_use]
pub fn session_of_caller(common: &Path) -> Option<String> {
    session_above(common, std::process::id())
}

/// [`session_of_caller`], for the process `caller`.
fn session_above(common: &Path, caller: u32) -> Option<String> {
    let mut pid = caller;
    for _ in 0..MAX_DEPTH {
        let process = process(pid)?;
        if MANAGERS.contains(&process.name.as_str()) {
            return None;
        }
        if pid != caller
            && let Some(session) = named(common, pid, &process.start)
        {
            return Some(session);
        }
        if process.parent <= 1 {
            return None;
        }
        pid = process.parent;
    }
    None
}

/// The session a hook named against the process `pid` that started at `start`, in the
/// repository whose git common directory is `common`; `None` when no hook named it, or one
/// named an earlier process of that pid.
fn named(common: &Path, pid: u32, start: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir(common).join(pid.to_string())).ok()?;
    let mut lines = text.lines();
    if lines.next() != Some(start) {
        return None;
    }
    lines
        .next()
        .filter(|session| crate::session::SessionId::parse(session).is_some())
        .map(str::to_owned)
}

/// G873: this process's agent: its pid and its start time; `None` with no agent's process above
/// it.
#[must_use]
pub fn agent() -> Option<(u32, String)> {
    agent_of(std::process::id()).map(|(pid, process)| (pid, process.start))
}

/// G873: whether the process `pid` that started at `start` still runs (a pid is reused; the
/// pair is not).
#[must_use]
pub fn alive(pid: u32, start: &str) -> bool {
    process(pid).is_some_and(|process| process.start == start)
}

/// The agent's process of `pid`: its nearest ancestor that is no shell, and that process.
fn agent_of(pid: u32) -> Option<(u32, Process)> {
    let mut pid = process(pid)?.parent;
    for _ in 0..MAX_DEPTH {
        if pid <= 1 {
            return None;
        }
        let process = process(pid)?;
        if MANAGERS.contains(&process.name.as_str()) {
            return None;
        }
        if !SHELLS.contains(&process.name.as_str()) {
            return Some((pid, process));
        }
        pid = process.parent;
    }
    None
}

#[cfg(target_os = "linux")]
fn process(pid: u32) -> Option<Process> {
    // `<pid> (<name>) <state> <ppid> ... <starttime> ...`: the name may hold spaces and
    // parentheses, so the fields are read after its last `)`.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_owned();
    let fields: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
    Some(Process {
        parent: fields.get(1)?.parse().ok()?,
        start: (*fields.get(19)?).to_owned(),
        name,
    })
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process(pid: u32) -> Option<Process> {
    let mut ps = std::process::Command::new("ps");
    ps.args(["-o", "ppid=,lstart=,ucomm=", "-p", &pid.to_string()]);
    let output = crate::git::run_bounded(ps, "ps").ok()?;
    if !output.status.success() {
        return None;
    }
    // `<ppid> <weekday> <month> <day> <time> <year> <name>`.
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let words: Vec<&str> = text.split_whitespace().collect();
    Some(Process {
        parent: words.first()?.parse().ok()?,
        start: words.get(1..6)?.join(" "),
        name: words.get(6..)?.join(" "),
    })
}

#[cfg(not(unix))]
fn process(_pid: u32) -> Option<Process> {
    None
}

/// G985: how far up a process's ancestors [`others_in`] looks for the agent's process.
const TREE_DEPTH: usize = 64;

/// G985: the processes whose working directory is in `tree`, other than this command's own,
/// each with its name. Its own are its ancestors; every process below a process of this program
/// (G993); and, when a hook named its agent's process in the repository whose git common
/// directory is `common`, every process below that one (a session's shells, tools and their
/// children). An SSH client is none of them (G1373). `None` where this system cannot list working
/// directories. A process of another user is not seen.
#[must_use]
pub fn others_in(tree: &Path, common: &Path) -> Option<Vec<(u32, String)>> {
    let me = std::process::id();
    let mut ancestors = vec![me];
    let mut pid = me;
    for _ in 0..TREE_DEPTH {
        match process(pid) {
            Some(process) if process.parent > 1 => {
                pid = process.parent;
                ancestors.push(pid);
            }
            _ => break,
        }
    }
    // G992: only a process a hook named is an agent's. Under a terminal multiplexer (a tmux
    // pane, a job it runs) the nearest ancestor that is no shell is the multiplexer, and the
    // processes of every other pane are below it.
    let agent = agent_of(me)
        .filter(|(pid, process)| named(common, *pid, &process.start).is_some())
        .map(|(pid, _)| pid);
    let below_agent = |pid: u32| -> bool {
        let Some(agent) = agent else {
            return false;
        };
        let mut at = pid;
        for _ in 0..TREE_DEPTH {
            match process(at) {
                Some(process) if process.parent == agent => return true,
                Some(process) if process.parent > 1 => at = process.parent,
                _ => return false,
            }
        }
        false
    };
    // G993 (a finding on 0.7.65: a follow run in the worktree was held by its own Git child):
    // what runs below a process of this program is that process's own: a Git command it waits
    // on, a reader it keeps open. A check bay runs works in a tree of its own.
    let below_this_program = |pid: u32| -> bool {
        let Some(mut parent) = process(pid).map(|process| process.parent) else {
            return false;
        };
        for _ in 0..TREE_DEPTH {
            if parent <= 1 {
                return false;
            }
            let Some(up) = process(parent) else {
                return false;
            };
            if runs_this_program(parent, &up.name) {
                return true;
            }
            parent = up.parent;
        }
        false
    };
    let mut others: Vec<(u32, String)> = cwds()?
        .into_iter()
        .filter(|(pid, cwd)| cwd.starts_with(tree) && !ancestors.contains(pid))
        .filter(|(pid, _)| !below_agent(*pid) && !below_this_program(*pid))
        .filter_map(|(pid, _)| process(pid).map(|process| (pid, process.name)))
        .filter(|(pid, name)| !is_ssh(*pid, name))
        .collect();
    others.sort_unstable();
    Some(others)
}

/// G986: every process whose working directory is in `tree` but this one, the processes of this
/// command's own session too: a look a session works in is in use. An SSH client is none of them
/// (G1373). `None` where this system
/// cannot list working directories. A process of another user is not seen.
#[must_use]
pub fn any_in(tree: &Path) -> Option<Vec<u32>> {
    let me = std::process::id();
    let mut pids: Vec<u32> = cwds()?
        .into_iter()
        .filter(|(pid, cwd)| *pid != me && cwd.starts_with(tree))
        .map(|(pid, _)| pid)
        .filter(|pid| !process(*pid).is_some_and(|process| is_ssh(*pid, &process.name)))
        .collect();
    pids.sort_unstable();
    Some(pids)
}

/// G992: whether the process `pid`, which the system names `name`, runs this program's file
/// (a file replaced since the process started reads as `<path> (deleted)`). Any program may
/// be named like this one, so the name alone does not say.
#[cfg(target_os = "linux")]
#[must_use]
pub fn runs_this_program(pid: u32, _name: &str) -> bool {
    match (runs(pid), std::env::current_exe()) {
        (Some(theirs), Ok(mine)) => theirs == whole(mine),
        _ => false,
    }
}

/// The file the process `pid` runs; `None` when this user may not read it.
#[cfg(target_os = "linux")]
fn runs(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .map(whole)
}

/// `path` without the mark the system puts on a file replaced since its process started.
#[cfg(target_os = "linux")]
fn whole(path: PathBuf) -> PathBuf {
    let kept = path
        .to_str()
        .and_then(|text| text.strip_suffix(" (deleted)"))
        .map(PathBuf::from);
    kept.unwrap_or(path)
}

/// G1373 (seen 2026-12-28: an SSH connection that Git opened and SSH keeps for the next commands
/// (`ControlPersist`) held a worktree on an 11-day-old main): whether the process `pid`, which the
/// system names `name`, is an SSH client. It reads no file of the folder it was started in, so it
/// works in no tree, and a kept one stays in the folder of whichever command came first.
#[cfg(target_os = "linux")]
fn is_ssh(pid: u32, _name: &str) -> bool {
    runs(pid).is_some_and(|file| file.file_name().is_some_and(|name| name == "ssh"))
}

/// G1373: whether the process the system names `name` is an SSH client, by its name where the file
/// a process runs is not read.
#[cfg(not(target_os = "linux"))]
fn is_ssh(_pid: u32, name: &str) -> bool {
    name == "ssh"
}

/// G992: whether the process `pid`, which the system names `name`, runs this program: here,
/// where the file a process runs is not read, by the name of this program's file.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn runs_this_program(_pid: u32, name: &str) -> bool {
    std::env::current_exe().ok().is_some_and(|exe| {
        exe.file_name()
            .is_some_and(|file| file == std::ffi::OsStr::new(name))
    })
}

/// Every process's pid and working directory that this user may read.
#[cfg(target_os = "linux")]
fn cwds() -> Option<Vec<(u32, PathBuf)>> {
    let entries = std::fs::read_dir("/proc").ok()?;
    Some(
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .filter_map(|pid| Some((pid, std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?)))
            .collect(),
    )
}

/// Every process's pid and working directory that this user may read, as `lsof` lists them
/// (`p<pid>` then `n<path>` lines). `lsof` exits 1 when it could not read some process; what
/// it listed still counts.
#[cfg(all(unix, not(target_os = "linux")))]
fn cwds() -> Option<Vec<(u32, PathBuf)>> {
    let mut lsof = std::process::Command::new("lsof");
    lsof.args(["-n", "-P", "-w", "-d", "cwd", "-F", "pn"]);
    let output = crate::git::run_bounded(lsof, "lsof").ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() && text.is_empty() {
        return None;
    }
    let mut cwds = Vec::new();
    let mut pid = None;
    for line in text.lines() {
        if let Some(number) = line.strip_prefix('p') {
            pid = number.parse().ok();
        } else if let (Some(path), Some(pid)) = (line.strip_prefix('n'), pid) {
            cwds.push((pid, PathBuf::from(path)));
        }
    }
    Some(cwds)
}

#[cfg(not(unix))]
fn cwds() -> Option<Vec<(u32, PathBuf)>> {
    None
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{agent_of, others_in, session_above};

    /// A `sleep` in `dir`, stopped on drop.
    struct Sleep(u32);

    impl Sleep {
        /// One this process starts.
        fn mine(dir: &std::path::Path) -> (Self, std::process::Child) {
            let child = std::process::Command::new("sleep")
                .arg("60")
                .current_dir(dir)
                .spawn()
                .unwrap();
            (Self(child.id()), child)
        }

        /// One whose parent shell has ended, so no process of this program is above it.
        fn stranger(dir: &std::path::Path) -> Self {
            let out = std::process::Command::new("sh")
                .current_dir(dir)
                .args(["-c", "sleep 60 >/dev/null 2>&1 </dev/null & echo $!"])
                .output()
                .unwrap();
            Self(
                String::from_utf8(out.stdout)
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap(),
            )
        }
    }

    impl Drop for Sleep {
        fn drop(&mut self) {
            let _ = std::process::Command::new("kill")
                .arg(self.0.to_string())
                .status();
        }
    }

    /// G993: what this program started in the worktree is its own, and holds no
    /// move; a process no process of this program started there still does.
    ///
    /// Mutant: drop `below_this_program` from `others_in` (this program's own child is listed).
    #[test]
    fn what_this_program_started_in_the_tree_is_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let tree = std::fs::canonicalize(dir.path()).unwrap();
        let common = tree.join("no-common");
        let (mine, mut child) = Sleep::mine(&tree);
        let listed = others_in(&tree, &common).unwrap();
        assert!(
            !listed.iter().any(|(pid, _)| *pid == mine.0),
            "this program's own child is listed: {listed:?}"
        );
        let stranger = Sleep::stranger(&tree);
        let listed = others_in(&tree, &common).unwrap();
        assert!(
            listed.iter().any(|(pid, _)| *pid == stranger.0),
            "a process no bay started is not listed: {listed:?}"
        );
        let _ = child.kill();
        let _ = child.wait();
    }

    /// G1338: a program below the machine's service manager has no agent, and acts as no session,
    /// even where an orphaned hook once named one against the manager. Below a program of any
    /// other name both are found.
    ///
    /// Mutants: drop `MANAGERS` from `agent_of`, or from `session_above`.
    #[test]
    fn a_service_manager_is_no_agents_process() {
        use std::io::BufRead as _;
        let dir = tempfile::tempdir().unwrap();
        let below = |name: &str| {
            let program = dir.path().join(name);
            // A child copies it: one this program wrote may be busy when it runs.
            let copied = std::process::Command::new("cp")
                .arg("/bin/sh")
                .arg(&program)
                .status()
                .unwrap();
            assert!(copied.success());
            let mut parent = std::process::Command::new(&program)
                .args(["-c", "sleep 60 & echo $!; wait"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut line = String::new();
            std::io::BufReader::new(parent.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            let child = Sleep(line.trim().parse().unwrap());
            // What an orphaned hook below `parent` wrote.
            let agents = super::dir(dir.path());
            std::fs::create_dir_all(&agents).unwrap();
            let start = super::process(parent.id()).unwrap().start;
            std::fs::write(
                agents.join(parent.id().to_string()),
                format!("{start}\ns-old\n"),
            )
            .unwrap();
            let found = (
                agent_of(child.0).map(|(pid, _)| pid == parent.id()),
                session_above(dir.path(), child.0),
            );
            drop(child);
            let _ = parent.wait();
            found
        };
        assert_eq!(below("product"), (Some(true), Some("s-old".to_owned())));
        assert_eq!(below("systemd"), (None, None));
    }
}
