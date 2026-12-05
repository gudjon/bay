//! G1062 (BACKLOG 491; a reading of a day of timing lines, 2026-12-05: every runner's store held
//! no line, since a command writes its line in `crate::spent` when it ends, and a looping runner
//! does not end, so where a runner's network time went could not be read): a runner writes one
//! line an hour to its store's `bay/spent`, command `runner`. The line holds its Git and network
//! time since its last line, by command, ref families and tier, as any command's line does, and
//! its `parts` name the passes it ran in that time, the rows they ran (one per operation
//! visited) and what ended the line: `hour`, or `end` when the runner returns (a drain, a move
//! to a new binary, `--once`, a failure). The process's counts start again after each line, so
//! each line counts only its own time.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;

/// How often a looping runner writes its line.
const EVERY: Duration = Duration::from_secs(3600);

/// [`EVERY`]; a test build honours `BAY_TEST_SPENT_EVERY_S`, a release build never does.
fn every() -> Duration {
    if crate::version::TEST_HOOKS
        && let Some(secs) = std::env::var("BAY_TEST_SPENT_EVERY_S")
            .ok()
            .and_then(|secs| secs.parse().ok())
    {
        return Duration::from_secs(secs);
    }
    EVERY
}

/// A runner's time since its last line.
pub struct Roll {
    dir: PathBuf,
    began: Instant,
    passes: u64,
    ran: u64,
    every: Duration,
}

impl Roll {
    /// The time of the runner of the clone at `dir`, from now.
    pub fn of(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            began: Instant::now(),
            passes: 0,
            ran: 0,
            every: every(),
        }
    }

    /// Counts a pass that ran `rows` rows, and writes the line once its hour is over.
    pub fn pass(&mut self, rows: usize) {
        self.passes += 1;
        self.ran = self
            .ran
            .saturating_add(u64::try_from(rows).unwrap_or(u64::MAX));
        if self.began.elapsed() >= self.every {
            self.write("hour");
        }
    }

    /// Writes the line, ended by `until`, and counts the next from now.
    fn write(&mut self, until: &str) {
        let output = crate::spent::Output {
            how: "runner",
            stdout: 0,
            stderr: 0,
            stderr_terminal: false,
            stale_s: None,
        };
        let parts = json!({"passes": self.passes, "ran": self.ran, "until": until});
        crate::spent::record_parts(&self.dir, "runner", "ok", self.began, &output, parts);
        crate::git::restart_process_counts();
        self.began = Instant::now();
        self.passes = 0;
        self.ran = 0;
    }
}

impl Drop for Roll {
    /// The runner's last line, written as it returns.
    fn drop(&mut self) {
        self.write("end");
    }
}
