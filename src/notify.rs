//! The notify adapter (`INTERFACES` § 4, `DESIGN` § 9; ruling R6): `[plugin.notify] command` in
//! `.bay/config.toml`, called once after each event is written, with the event's JSON on
//! stdin. Exit 0 means delivered. The event carries its id so the adapter can deduplicate;
//! bay cannot make another system exactly-once.
//!
//! A notice is a convenience, never the record: the event is already on the executor's log
//! when the adapter runs, its answer is never written back, and a failed or slow notice is
//! never retried. `bay status --since` reads what a lost notice would have said (G9).

use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::repo::Repo;

/// How long one notice may take before the adapter is killed and the notice counts as lost.
pub const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);

/// What became of one notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// No `[plugin.notify] command` is configured.
    Unconfigured,
    /// The adapter exited 0.
    Delivered,
    /// The adapter could not start, exited non-zero, or ran past [`NOTIFY_TIMEOUT`].
    Lost,
    /// G1141: the box starts no program a repository names (`bay.repoPrograms = none`), so the
    /// adapter is not started. The box chose it: not a loss.
    Skipped,
}

/// Calls the configured notify adapter once with `event` on stdin. The command is a program
/// path relative to the repository's top, then its arguments, run as main holds it
/// (`crate::run::at_trunk`), with only `PATH` and `HOME` from bay's environment.
#[must_use]
pub fn notify(repo: &Repo, event: &Value) -> Delivery {
    let Some(plugin) = repo.config.plugin.notify.as_ref() else {
        return Delivery::Unconfigured;
    };
    let timeout = plugin.timeout(NOTIFY_TIMEOUT);
    let deadline = std::time::Instant::now() + timeout;
    let Some(command) = plugin
        .command
        .as_deref()
        .filter(|command| !command.trim().is_empty())
    else {
        return Delivery::Unconfigured;
    };
    if crate::run::repo_programs_refused().is_some() {
        return Delivery::Skipped;
    }
    let Some(made) = crate::run::at_trunk(repo, "notify adapter", command, "notify", deadline)
    else {
        return Delivery::Unconfigured;
    };
    // A script not on main, or one bay cannot start here (a `#!` script on Windows), is lost
    // as an adapter that cannot start is.
    let Ok(made) = made else {
        return Delivery::Lost;
    };
    send(made.command, notice(event).as_bytes(), timeout).delivery(timeout)
}

/// The bytes one notice of `event` puts on the adapter's stdin: its JSON and a newline.
#[must_use]
pub fn notice(event: &Value) -> String {
    let mut text = event.to_string();
    text.push('\n');
    text
}

/// How one notice ended.
#[derive(Clone, Copy, Debug)]
pub struct Sent {
    /// The adapter's exit status; `None` when it did not start or ran past the bound.
    pub status: Option<ExitStatus>,
    pub elapsed: Duration,
}

impl Sent {
    /// What bay records for this notice when its bound is `limit`: delivered only on an exit
    /// of 0 within it.
    #[must_use]
    pub fn delivery(&self, limit: Duration) -> Delivery {
        if self.status.is_some_and(|status| status.success()) && self.elapsed <= limit {
            Delivery::Delivered
        } else {
            Delivery::Lost
        }
    }
}

/// Runs `cmd` with `input` on stdin, in a process group of its own, and waits at most
/// `timeout` on the monotonic clock; past it the whole group is killed, so no child of the
/// adapter outlives the bound (`crate::run::bounded`). Its output goes nowhere, so a child it
/// leaves behind after exiting holds no pipe of ours open.
#[must_use]
pub fn send(cmd: Command, input: &[u8], timeout: Duration) -> Sent {
    let started = Instant::now();
    let ran = crate::run::bounded(
        cmd,
        Some(input),
        timeout,
        crate::run::Streams::Discarded,
        &mut || {},
        None,
    );
    Sent {
        status: ran.ok().map(|ran| ran.status),
        elapsed: started.elapsed(),
    }
}

/// [`send`], delivered or not, as the unit tests read it.
#[cfg(test)]
fn deliver(cmd: Command, input: &[u8], timeout: Duration) -> bool {
    send(cmd, input, timeout).delivery(timeout) == Delivery::Delivered
}

#[cfg(test)]
mod tests {
    use super::deliver;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn sh(script: &str) -> Command {
        // Windows has no `sh` on PATH; Git for Windows brings one.
        let sh = crate::platform::git_sh().filter(|_| cfg!(windows));
        let mut cmd = Command::new(sh.unwrap_or_else(|| "sh".into()));
        cmd.args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    #[test]
    fn exit_zero_is_delivered_and_anything_else_is_lost() {
        assert!(deliver(
            sh("while read -r _; do :; done"),
            b"{}\n",
            Duration::from_secs(5)
        ));
        assert!(!deliver(
            sh("while read -r _; do :; done; exit 1"),
            b"{}\n",
            Duration::from_secs(5)
        ));
        assert!(!deliver(
            Command::new("/nonexistent/notify"),
            b"{}\n",
            Duration::from_secs(5)
        ));
    }

    #[test]
    fn a_slow_adapter_is_killed_at_its_timeout() {
        let started = Instant::now();
        assert!(!deliver(
            sh("sleep 30"),
            b"{}\n",
            Duration::from_millis(300)
        ));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    // The shell of Git for Windows numbers processes its own way, so `$!` names none there.
    #[cfg(unix)]
    #[test]
    fn a_child_of_a_slow_adapter_dies_with_it() {
        let dir = std::env::temp_dir().join(format!("bay-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("child.pid");
        let script = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
        assert!(!deliver(sh(&script), b"{}\n", Duration::from_millis(500)));
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let alive = || {
            Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!alive(), "the adapter's child {pid} outlived the bound");
    }
}
