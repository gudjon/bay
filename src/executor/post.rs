//! #123: the runner's post work, side by side (`crate::bisect::plan`).
//!
//! Each [`Piece`] runs on its own thread, at most one for each environment, so a post check of
//! one environment never waits for one of another. A pass never waits for a piece: it starts
//! the pieces its plan names and collects the verdict of each piece that ended since
//! ([`Post::collect`]). `--once` waits for every piece it started ([`Post::finish`]), and so
//! does a runner before it moves to a new binary: a piece is never handed over, and a runner
//! never stops while one runs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::thread::JoinHandle;

use serde_json::{Map, Value, json};

use crate::bisect::Piece;
use crate::change::{Chain, ChangeRecord};
use crate::repo::Repo;

/// One running piece.
struct Running {
    environment: String,
    kind: &'static str,
    /// G981: the checks it runs, by id.
    checks: Vec<String>,
    /// G1122: when it started, RFC 3339 by this machine's clock.
    since: String,
    thread: JoinHandle<Value>,
}

/// The runner's running post pieces.
pub struct Post {
    running: Vec<Running>,
    /// Whether each pass waits for the pieces it started (`--once`).
    pub waits: bool,
    /// G1410: whether the last pass started no piece because the box is at a load limit.
    pub held_back: bool,
    /// The journal words each kind's planned rows said the pass before.
    said: BTreeMap<String, String>,
    /// G981: the pieces `running` holds, as the runner's presence says them.
    posting: crate::presence::Posting,
}

impl Post {
    /// No piece runs yet. With `waits`, each pass waits for the pieces it starts.
    #[must_use]
    pub fn new(waits: bool) -> Self {
        Self {
            running: Vec::new(),
            waits,
            held_back: false,
            said: BTreeMap::new(),
            posting: crate::presence::Posting::default(),
        }
    }

    /// G981: what the runner's presence says of its pieces, kept as they start and end.
    #[must_use]
    pub fn posting(&self) -> crate::presence::Posting {
        Arc::clone(&self.posting)
    }

    /// G981: tells [`Self::posting`] the pieces `running` holds now. G1241: a piece whose thread
    /// ended took itself out (`left`), and stays out.
    fn tell(&self) {
        let now: Vec<Value> = self
            .running
            .iter()
            .filter(|running| !running.thread.is_finished())
            .map(|running| {
                json!({
                    "environment": running.environment,
                    "kind": running.kind,
                    "checks": running.checks,
                    "since": running.since,
                })
            })
            .collect();
        if let Ok(mut posting) = self.posting.lock() {
            *posting = now;
        }
    }

    /// (A load-run finding: two runners each wrote `bisect work (0s)` every 10 s for
    /// a red neither could bisect, and never why): the journal words of a plan's `planned` rows,
    /// one line for each kind, that differ from what that kind's planned rows said the pass
    /// before. A kind with no planned rows this pass says its next words again.
    pub fn fresh_lines(&mut self, planned: &[(&'static str, Value)]) -> Vec<String> {
        let before = std::mem::take(&mut self.said);
        let mut fresh = Vec::new();
        for (kind, row) in planned {
            let line = super::post_line(&kinded(kind, row.clone()));
            if before.get(*kind) != Some(&line) {
                fresh.push(line.clone());
            }
            self.said.insert((*kind).to_owned(), line);
        }
        fresh
    }

    /// The environments a running piece holds.
    #[must_use]
    pub fn busy(&self) -> BTreeSet<String> {
        self.running
            .iter()
            .map(|running| running.environment.clone())
            .collect()
    }

    /// Whether every piece started has ended.
    #[must_use]
    pub fn idle(&self) -> bool {
        self.pending() == 0
    }

    /// Whether a piece started whose rows no collect took yet.
    #[must_use]
    pub fn holds(&self) -> bool {
        !self.running.is_empty()
    }

    /// How many pieces still run.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.running
            .iter()
            .filter(|running| !running.thread.is_finished())
            .count()
    }

    /// Starts `piece` on its own thread, which writes its own journal line when it ends (E21).
    /// A thread that cannot start is its row, by kind. G1241: the thread takes its piece out of
    /// [`Self::posting`] as it ends (`left`), so the runner's next beat says it ended.
    pub fn start(&mut self, repo: &Arc<Repo>, piece: Piece) -> Option<(&'static str, Value)> {
        let environment = piece.environment.clone();
        let kind = piece.kind;
        let checks = piece.checks();
        let since = crate::clock::now_rfc3339();
        let repo = Arc::clone(repo);
        let posting = Arc::clone(&self.posting);
        let mine = (environment.clone(), since.clone());
        let spawned = std::thread::Builder::new()
            .name(format!("bay post {environment}"))
            .spawn(move || {
                let began = std::time::Instant::now();
                let mut done = piece.run(&repo);
                crate::stderr_line!(
                    "bay runner: {} ({}s)",
                    super::post_line(&kinded(kind, done.clone())),
                    began.elapsed().as_secs()
                );
                red_work_at_naming(&repo, kind, &mut done);
                left(&posting, &mine);
                done
            });
        match spawned {
            Ok(thread) => {
                self.running.push(Running {
                    environment,
                    kind,
                    checks,
                    since,
                    thread,
                });
                self.tell();
                None
            }
            Err(error) => Some((
                kind,
                json!({"error": format!("the post work in {environment} could not start: {error}")}),
            )),
        }
    }

    /// The rows of each piece that ended since the last collect, by kind.
    pub fn collect(&mut self) -> Vec<(&'static str, Value)> {
        let (ended, running): (Vec<Running>, Vec<Running>) = std::mem::take(&mut self.running)
            .into_iter()
            .partition(|running| running.thread.is_finished());
        self.running = running;
        if !ended.is_empty() {
            self.tell();
        }
        ended.into_iter().map(joined).collect()
    }

    /// Waits for every running piece: the rows of each, by kind.
    pub fn finish(&mut self) -> Vec<(&'static str, Value)> {
        let rows = std::mem::take(&mut self.running)
            .into_iter()
            .map(joined)
            .collect();
        self.tell();
        rows
    }
}

impl Drop for Post {
    /// A runner that stops waits for its pieces, so none ends inside a write.
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// G1241: takes the piece of `environment` that began at `since` out of `posting`, as its
/// thread ends. One environment runs one piece at a time, so the two name it.
fn left(posting: &crate::presence::Posting, (environment, since): &(String, String)) {
    if let Ok(mut pieces) = posting.lock() {
        pieces.retain(|piece| {
            piece["environment"] != environment.as_str() || piece["since"] != since.as_str()
        });
    }
}

/// The rows of `running`, once it ended: its own, or an error row when its thread panicked.
fn joined(running: Running) -> (&'static str, Value) {
    let Running {
        environment,
        kind,
        thread,
        ..
    } = running;
    let done = thread.join().unwrap_or_else(|_| {
        let why = format!("the post work in {environment} stopped on a panic");
        crate::stderr_line!("bay runner: {why}");
        json!({"error": why})
    });
    (kind, done)
}

/// G1005 (the red window at fleet volume: with `[red] undo_after_s = 0`, the
/// culprit a bisection named was told and undone only at the pass's next red work, which comes
/// once every `RED_EVERY` between its visits, or at the next pass): a bisect piece that names a
/// red's culprit does the red work at once, on its own thread, when that wait is 0
/// ([`super::red_owners`]). It tells the culprit and opens its undo, and its notes go in the
/// culprit's row (`notes`). With a wait, the pass's red work tells the culprit, as before.
fn red_work_at_naming(repo: &Repo, kind: &str, done: &mut Value) {
    if kind != "bisect" || repo.config.red_undo_after() != Some(std::time::Duration::ZERO) {
        return;
    }
    let Some(row) = done
        .as_array_mut()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
        .find(|row| row.get("outcome").and_then(Value::as_str) == Some("culprit"))
    else {
        return;
    };
    let records: Vec<ChangeRecord> = super::local_records(&Chain::new(&repo.git))
        .into_iter()
        .map(|held| held.record)
        .collect();
    row.insert(
        "notes".to_owned(),
        Value::Array(super::red_owners(repo, &records)),
    );
}

/// `value` under its kind: `{"<kind>": value}`.
#[must_use]
pub fn kinded(kind: &str, value: Value) -> Value {
    let mut row = Map::new();
    row.insert(kind.to_owned(), value);
    Value::Object(row)
}

/// The pass's post rows: one row for each kind, its arrays joined in the order they came, and
/// each error row on its own.
#[must_use]
pub fn rows(parts: Vec<(&'static str, Value)>) -> Vec<Value> {
    let mut joined: Vec<(&'static str, Vec<Value>)> = Vec::new();
    let mut errors = Vec::new();
    for (kind, value) in parts {
        match value {
            Value::Array(items) if items.is_empty() => {}
            Value::Array(items) => match joined.iter_mut().find(|(seen, _)| *seen == kind) {
                Some((_, all)) => all.extend(items),
                None => joined.push((kind, items)),
            },
            other => errors.push(kinded(kind, other)),
        }
    }
    joined
        .into_iter()
        .map(|(kind, items)| kinded(kind, Value::Array(items)))
        .chain(errors)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// G1241: a piece that ends takes only itself out of what the presence says.
    #[test]
    fn an_ended_piece_takes_only_itself_out_of_the_posting() {
        // GIVEN the pieces of two environments, and an older piece of the first
        let posting = crate::presence::Posting::default();
        posting.lock().unwrap().extend([
            json!({"environment": "a", "since": "2026-12-18T22:00:00Z"}),
            json!({"environment": "b", "since": "2026-12-18T22:00:00Z"}),
            json!({"environment": "a", "since": "2026-12-18T21:00:00Z"}),
        ]);
        // WHEN the first piece ends
        left(
            &posting,
            &("a".to_owned(), "2026-12-18T22:00:00Z".to_owned()),
        );
        // THEN only it leaves
        assert_eq!(
            *posting.lock().unwrap(),
            vec![
                json!({"environment": "b", "since": "2026-12-18T22:00:00Z"}),
                json!({"environment": "a", "since": "2026-12-18T21:00:00Z"}),
            ]
        );
    }

    #[test]
    fn the_rows_of_one_kind_are_one_row_and_an_error_stands_alone() {
        let parts = vec![
            ("post", json!([{"check": "a"}])),
            ("bisect", json!([])),
            ("post", json!([{"check": "b"}])),
            ("warm", json!({"error": "no"})),
        ];
        assert_eq!(
            rows(parts),
            vec![
                json!({"post": [{"check": "a"}, {"check": "b"}]}),
                json!({"warm": {"error": "no"}}),
            ]
        );
    }
}
