//! G1148 (BACKLOG 425; card AC 2, "every bay store runs reftable"; a fleet census, 2026-12-12:
//! fourteen runner clones on five machines held their refs as files, while the origins they push
//! to ran reftable). On files a multi-ref update is not one atomic write, and every fetch into
//! the clone reads each loose ref and the whole `packed-refs` file. Git moves a store with
//! `git refs migrate`, but blocks no concurrent write while it runs (git-refs(1), known
//! limitations), and a runner's clone has one writer: its runner. So a looping runner moves its
//! clone's refs as it starts, before any thread of its own reads a ref. A runner starts again on
//! every release it moves to, so each clone moves with the next release, and nobody runs it by
//! hand. Git migrates no store with a work tree of its own; a clone that holds a view stays on
//! files, says so, and moves at a later start, once its runner's idle passes freed the view
//! (G1075).

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The bound on one migration. 6,300 refs took 0.5 s on a fleet machine (2026-12-12); the
/// largest runner clone holds about 6,300.
const MIGRATE_TIMEOUT: Duration = Duration::from_secs(300);

/// Moves the refs of the runner's clone at `dir` from files to reftable. `None` when the clone
/// is on another format already, or Git could not say which; otherwise the row that names the
/// move, or why the clone stays on files.
pub(super) fn migrate(dir: &Path) -> Option<Value> {
    let git = crate::git::Git::new(dir);
    let format = git.run(&["rev-parse", "--show-ref-format"]).ok()?;
    if format.trim() != "files" {
        return None;
    }
    let listed = git.run(&["worktree", "list", "--porcelain"]).ok()?;
    let views = listed
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count()
        .saturating_sub(1);
    if views > 0 {
        crate::stderr_line!(
            "bay runner: this clone's refs stay on files: it holds {views} view(s), and Git \
             migrates no store with a work tree of its own"
        );
        return Some(json!({"ref_format": {"stays": "files", "views": views}}));
    }
    let began = Instant::now();
    let moved = git.run_bytes_for(
        &["refs", "migrate", "--ref-format=reftable"],
        &[],
        None,
        MIGRATE_TIMEOUT,
    );
    let ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
    match moved {
        Ok(_) => {
            crate::stderr_line!(
                "bay runner: moved this clone's refs from files to reftable in {ms} ms"
            );
            Some(json!({"ref_format": {"from": "files", "to": "reftable", "ms": ms}}))
        }
        Err(error) => {
            let error = error.message();
            crate::stderr_line!("bay runner: this clone's refs stay on files: {error}");
            Some(json!({"ref_format": {"stays": "files", "error": error}}))
        }
    }
}
