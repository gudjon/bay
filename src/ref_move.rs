//! G1194 (GATE132, 2026-12-16: `bay start` lost the ref of the change it had just made, and its
//! push said "src refspec ... does not match any"). `git refs migrate` blocks no concurrent
//! write (git-refs(1), known limitations): a ref written while Git copies a store is deleted with
//! the old files. A looping runner moves its clone's refs to reftable as it starts (G1148), and a
//! person or an agent may run bay in that clone at the same moment. So every bay process that
//! opens a store holds the store's ref-move lock shared for the rest of its life ([`share`]),
//! and a runner moves the store only while it holds that lock alone ([`alone`]). A process that
//! opens the store during a move waits for the move to end. A Git command a person runs by hand
//! takes no such lock; Git leaves that to its user.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a process waits for a move to end: the bound on one move (300 s, the runner's
/// timeout on `git refs migrate`) and a minute more.
const WAIT: Duration = Duration::from_secs(360);

/// The stores whose lock this process holds shared, each with the file that holds it.
static SHARED: Mutex<Vec<(PathBuf, File)>> = Mutex::new(Vec::new());

/// The store at `common`, as one path whatever way it was named.
fn key(common: &Path) -> PathBuf {
    std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf())
}

fn path(common: &Path) -> PathBuf {
    common.join("bay").join("ref-move.lock")
}

/// The lock file of the store at `common`, made when it is absent: `None` when this process
/// can neither make it nor read it. Such a process cannot write the store's refs either.
fn open(common: &Path) -> Option<File> {
    let path = path(common);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .or_else(|_| File::open(&path))
        .ok()
}

/// Holds the ref-move lock of the store at `common` shared for the rest of this process, once
/// a move of its refs has ended.
///
/// # Errors
///
/// A move has held the store for longer than [`WAIT`], or the lock cannot be taken.
pub fn share(common: &Path) -> Result<(), String> {
    let key = key(common);
    let mut held = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    if held.iter().any(|(at, _)| *at == key) {
        return Ok(());
    }
    let Some(file) = open(&key) else {
        return Ok(());
    };
    let began = Instant::now();
    loop {
        match file.try_lock_shared() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if began.elapsed() < WAIT => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "a runner has moved this store's refs to reftable for over {} s; {} is \
                     still locked",
                    WAIT.as_secs(),
                    path(&key).display()
                ));
            }
            Err(TryLockError::Error(error)) => {
                return Err(format!("cannot lock {}: {error}", path(&key).display()));
            }
        }
    }
    held.push((key, file));
    Ok(())
}

/// The ref-move lock of the store at `common`, held by this process alone while the file it
/// returns lives: `None` while another process holds it. This process lets its own shared hold
/// go first, so a runner asks before any thread of its own writes a ref.
///
/// # Errors
///
/// The lock file cannot be made or locked.
pub fn alone(common: &Path) -> Result<Option<File>, String> {
    let key = key(common);
    SHARED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|(at, _)| *at != key);
    let file = open(&key).ok_or_else(|| format!("cannot open {}", path(&key).display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => {
            Err(format!("cannot lock {}: {error}", path(&key).display()))
        }
    }
}
