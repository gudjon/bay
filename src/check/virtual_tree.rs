//! S7 step 1 (BACKLOG 449): a read-only view of one commit's tree, served from the object
//! store over FUSE, that records what a command found, looked up in vain, listed and read in it.
//!
//! `bay virtual-tree <rev> <dir> --read-set <file> -- <command>` (hidden) runs `<command>` with
//! the tree of `<rev>` mounted at `<dir>`, and writes the read set to `<file>` ([`SCHEMA`]):
//! each path the command found (`present`), looked up and did not find (`absent`), listed
//! (`listed`) or opened (`read`). A failed lookup is in the set because a command that asks
//! whether a file exists depends on its absence; the access times of a written tree
//! ([`super::observe`]) cannot show that, nor a lookup that reads no bytes.
//!
//! A file of the view has no write bit (`0444`, `0555` when executable) and the commit's time, as
//! a kept file of a made tree has none, so an adapter trusts the listing's ids for it. The set
//! also says how long the view took to be ready for the command (`ready_ms`): S7 step 2 measures
//! a view against a made tree ([`super::view_shadow`]).
//!
//! bay needs no FUSE library and no unsafe code. It runs itself again in a new user and mount
//! namespace (`unshare -Urm`), where it is root: there it opens `/dev/fuse` and gives the file
//! to `mount` as its stdin (`fd=0`). The kernel refuses a device opened outside the namespace,
//! and refuses the mount to a user that is not root of the namespace. Every file belongs to that
//! root, which is the caller outside. The mount goes with the namespace when the command ends:
//! there is no unmount step, and no mount is left behind.
//!
//! Objects come from `git cat-file --batch-command`, read when the kernel first asks: a
//! directory when a lookup or a listing reaches it, a size when a lookup finds a file, the bytes
//! when an opened file is first read. The store fetches nothing (`GIT_NO_LAZY_FETCH`).
//!
//! A view answers requests at once (G1188). One thread a core, two at least and eight at most,
//! reads the device, and each request the store answers takes a `cat-file` no other request
//! holds, opened when the requests need it. No thread holds the view's nodes while the store
//! answers, and a directory or a file that several requests need at once is read from the store
//! once. The kernel may read files ahead and look up names in one directory at once
//! (`FUSE_ASYNC_READ`, `FUSE_PARALLEL_DIROPS`). The set counts the most requests the store
//! answered at once (`at_once`).
//!
//! A walk costs one request a directory, not one an entry (G1088). A listing gives each entry
//! with its attributes (READDIRPLUS), so the kernel asks no lookup of it, and the sizes of a
//! directory's files are read from the store in batches. The read set names each entry a
//! listing gave `present`: the command can use its attributes without asking again, so the set
//! may hold more than the command used, never less. The kernel keeps each listing, the target
//! of each link and the bytes of each opened file: the tree never changes.
//!
//! What the kernel keeps, it asks no more (G1170). A name the commit lacks is answered as an
//! entry with no node, which the kernel keeps as it keeps a found one, so it is looked up once.
//! A file opened again is read from the pages the kernel kept, so its bytes are read from the
//! store when the kernel first reads it, not at each opening. The view asks the kernel to open
//! directories and to close files without a request (`ENOSYS` to `OPENDIR` and `FLUSH`):
//! neither carries anything the view needs. The set counts the requests the kernel sent
//! (`asked`) and the objects whose bytes were read from the store (`fetched`), so a view
//! that costs more than a made tree says where.
//!
//! With a layer (`--layer <layer>`, G1087), the command writes in the view as it writes in a
//! made tree. The view is mounted at `<layer>/view`, and the kernel's overlay at the mount point
//! puts `<layer>/upper` over it ([`overlay`]): every write, delete and rename goes there, and
//! none reaches the store. A check whose adapter makes its tree a Git repository (`git init`
//! in it) runs on a view so. A file the command wrote is read from the layer, never the view, so
//! the read set names only what the commit gave it. Without a layer, the view refuses every write.
//!
//! A fault of the view (the mount refused, an object the store lacks) is in the set, and the run
//! answers [`VIEW_FAILED`], never the command's code: unknown is never a pass.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

use crate::git::Git;

/// The schema of a read set.
pub const SCHEMA: &str = "bay.read-set/1";
/// What a run answers when the view failed, whatever the command answered.
pub const VIEW_FAILED: u8 = 125;
/// How long the kernel may keep an answer, in seconds: the tree never changes.
const VALID_S: u64 = 86_400;
/// The most bytes the kernel may send in one write. The view takes none, but the kernel needs
/// a size.
const MAX_WRITE: u32 = 128 * 1024;
/// The buffer one request is read into: [`MAX_WRITE`] and the headers.
const BUFFER: usize = 128 * 1024 + 4096;
/// The newest minor version of the protocol (major 7) that the view speaks.
const MINOR: u32 = 31;
/// The header of a request: `len`, `opcode`, `unique`, `nodeid`, `uid`, `gid`, `pid`.
const IN_HEADER: usize = 40;
/// The kernel keeps an opened file's pages: its bytes never change.
const FOPEN_KEEP_CACHE: u32 = 2;
/// The kernel keeps a directory's listing, and [`FOPEN_KEEP_CACHE`] keeps it from one opening
/// to the next: a second walk of the view asks the server for no listing.
const FOPEN_CACHE_DIR: u32 = 8;
/// INIT: each entry of a listing carries its attributes, as a lookup's answer does, so a walk
/// that looks up each entry it lists asks the server no lookup.
const FUSE_DO_READDIRPLUS: u32 = 1 << 13;
/// INIT: the kernel keeps the target of a link: it never changes.
const FUSE_CACHE_SYMLINKS: u32 = 1 << 23;
/// INIT: the kernel may read a file ahead while a read of it waits (G1188).
const FUSE_ASYNC_READ: u32 = 1;
/// INIT: the kernel may look up names and list in one directory at once (G1188).
const FUSE_PARALLEL_DIROPS: u32 = 1 << 18;
/// The most threads that serve a view, and stores they read from (G1188).
const SERVERS: usize = 8;
/// INIT, from the kernel: it opens a directory without asking once `OPENDIR` is answered
/// `ENOSYS`, and keeps its listing as [`FOPEN_CACHE_DIR`] asks (Linux 5.1). A kernel that does
/// not offer it fails such an opening, so the view answers `OPENDIR` there.
const FUSE_NO_OPENDIR_SUPPORT: u32 = 1 << 24;
/// The most sizes asked of the store before their answers are read. The requests of a batch
/// (70 bytes each at most) and its answers (91 at most) each fit in one page, the least a pipe
/// holds, so neither side waits on the other with a full pipe.
const BATCH: usize = 32;

const S_IFDIR: u32 = 0o040_000;
const S_IFREG: u32 = 0o100_000;
const S_IFLNK: u32 = 0o120_000;
const DT_DIR: u32 = 4;
const DT_REG: u32 = 8;
const DT_LNK: u32 = 10;

// The answers, as positive numbers; a reply carries the negative.
const ENOENT: i32 = 2;
const EIO: i32 = 5;
const EBADF: i32 = 9;
const ENOTDIR: i32 = 20;
const EISDIR: i32 = 21;
const EINVAL: i32 = 22;
const EROFS: i32 = 30;
const ENOSYS: i32 = 38;
const EPROTO: i32 = 71;
// The errors of a read of the device that the server reads again after.
const EINTR: i32 = 4;
const EAGAIN: i32 = 11;

/// The opcodes the view serves (`include/uapi/linux/fuse.h`).
mod op {
    pub const LOOKUP: u32 = 1;
    pub const FORGET: u32 = 2;
    pub const GETATTR: u32 = 3;
    pub const READLINK: u32 = 5;
    pub const OPEN: u32 = 14;
    pub const READ: u32 = 15;
    pub const STATFS: u32 = 17;
    pub const RELEASE: u32 = 18;
    pub const FLUSH: u32 = 25;
    pub const INIT: u32 = 26;
    pub const OPENDIR: u32 = 27;
    pub const READDIR: u32 = 28;
    pub const RELEASEDIR: u32 = 29;
    pub const INTERRUPT: u32 = 36;
    pub const DESTROY: u32 = 38;
    pub const BATCH_FORGET: u32 = 42;
    pub const READDIRPLUS: u32 = 44;
    /// The opcodes that write; the view answers each with `EROFS` (the mount is `ro` too).
    pub const WRITES: &[u32] = &[4, 6, 8, 9, 10, 11, 12, 13, 16, 21, 24, 35, 43, 45, 47, 51];
}

/// Runs `command` with the tree of `rev` (in the repository at `repo`) mounted read-only at
/// `dir`, in a new user and mount namespace, and leaves its read set in `read_set`. With
/// `layer`, the command's writes go to that directory ([`overlay`]). Answers the command's exit
/// code, or [`VIEW_FAILED`] when the view failed: the set then names the fault.
#[must_use]
pub fn run(
    repo: &Path,
    rev: &str,
    (dir, layer): (&Path, Option<&Path>),
    read_set: &Path,
    command: &[String],
) -> u8 {
    let (Ok(repo), Ok(dir), Ok(layer), Ok(read_set)) = (
        std::path::absolute(repo),
        std::path::absolute(dir),
        layer.map(std::path::absolute).transpose(),
        std::path::absolute(read_set),
    ) else {
        eprintln!("bay: virtual-tree: a path cannot be made absolute");
        return VIEW_FAILED;
    };
    let _ = std::fs::remove_file(&read_set);
    let entered = enter(&repo, rev, (&dir, layer.as_deref()), &read_set, command);
    let record = std::fs::read_to_string(&read_set)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|record| record["schema"] == SCHEMA);
    let why = match (record, entered) {
        (Some(record), _) if record["fault"].is_null() => {
            return record["exit"]
                .as_u64()
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or(VIEW_FAILED);
        }
        (Some(record), _) => record["fault"]
            .as_str()
            .unwrap_or("the view failed")
            .to_owned(),
        (None, Err(why)) => {
            write_record(&read_set, None, &Seen::fault(&why));
            why
        }
        (None, Ok(())) => {
            let why = "the view wrote no read set".to_owned();
            write_record(&read_set, None, &Seen::fault(&why));
            why
        }
    };
    eprintln!("bay: virtual-tree: {why}");
    VIEW_FAILED
}

/// Starts this program again inside a new user and mount namespace, as [`serve`].
fn enter(
    repo: &Path,
    rev: &str,
    (dir, layer): (&Path, Option<&Path>),
    read_set: &Path,
    command: &[String],
) -> Result<(), String> {
    let program = crate::update::own_binary().ok_or("bay cannot name its own program")?;
    let mut inside = Command::new("unshare");
    inside
        .args(["-Urm", "--propagation", "private"])
        .arg(program)
        .arg("-C")
        .arg(repo)
        .arg("virtual-tree")
        .arg(rev)
        .arg(dir)
        .arg("--read-set")
        .arg(read_set);
    if let Some(layer) = layer {
        inside.arg("--layer").arg(layer);
    }
    inside
        .arg("--inside")
        .arg("--")
        .args(command)
        .status()
        .map(drop)
        .map_err(|error| format!("unshare could not start: {error}"))
}

/// Inside the namespaces [`run`] made: mounts the tree of `rev` at `dir`, with `layer` over it
/// when one is given, serves it while `command` runs, and writes the read set. Answers the
/// command's exit code (128 when a signal ended it), or [`VIEW_FAILED`] when the view failed.
#[must_use]
pub fn serve(
    repo: &Path,
    rev: &str,
    (dir, layer): (&Path, Option<&Path>),
    read_set: &Path,
    command: &[String],
) -> u8 {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let began = std::time::Instant::now();
    let mounted = match layer {
        Some(layer) => layers(layer).and_then(|dirs| {
            start(repo, rev, &dirs[0], &seen)?;
            overlay(&dirs, dir)
        }),
        None => start(repo, rev, dir, &seen),
    };
    let exit = match mounted {
        Ok(()) => {
            let ready = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
            note(&seen, |seen| seen.ready_ms = Some(ready));
            // A directory a mount covers is still the one a process started in: a command
            // started in the mount point is moved into the view (G1065).
            if std::env::current_dir().is_ok_and(|cwd| cwd == dir) {
                let _ = std::env::set_current_dir(dir);
            }
            run_command(command)
        }
        Err(why) => {
            note(&seen, |seen| seen.fail(why));
            None
        }
    };
    // Each answer is noted before it is sent, so the set holds all the command was told.
    let seen = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if !write_record(read_set, exit, &seen) || seen.fault.is_some() {
        return VIEW_FAILED;
    }
    exit.and_then(|code| u8::try_from(code).ok())
        .unwrap_or(VIEW_FAILED)
}

/// Writes the read set; `false` when it cannot be written.
fn write_record(path: &Path, exit: Option<i32>, seen: &Seen) -> bool {
    let record = json!({
        "schema": SCHEMA,
        "exit": exit,
        "fault": seen.fault,
        "present": seen.present,
        "absent": seen.absent,
        "listed": seen.listed,
        "read": seen.read,
        "ready_ms": seen.ready_ms,
        "asked": seen.asked,
        "fetched": seen.fetched,
        "at_once": seen.at_once,
    });
    std::fs::write(path, format!("{record}\n")).is_ok()
}

/// Resolves the tree, mounts it at `dir` and starts its server.
fn start(repo: &Path, rev: &str, dir: &Path, seen: &Arc<Mutex<Seen>>) -> Result<(), String> {
    let git = Git::new(repo);
    let tree = git
        .run(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{tree}}"),
        ])
        .map_err(|error| format!("{rev} names no tree: {}", error.message()))?;
    // Every time in the view is the commit's; a tree named alone has none.
    let time = git
        .run(&[
            "show",
            "-s",
            "--format=%ct",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ])
        .ok()
        .and_then(|time| time.trim().parse().ok())
        .unwrap_or(0);
    let store = Store::open(&git)?;
    let device = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/fuse")
        .map_err(|error| format!("/dev/fuse cannot be opened: {error}"))?;
    let given = device
        .try_clone()
        .map_err(|error| format!("/dev/fuse cannot be given to mount: {error}"))?;
    // The kernel sends INIT once the mount is made, and holds every request until the server
    // answers it: `mount` itself never waits for the server.
    let mounted = Command::new("mount")
        .args(["-i", "-t", "fuse", "-o"])
        .arg("fd=0,rootmode=40000,user_id=0,group_id=0,ro,default_permissions")
        .arg("bayview")
        .arg(dir)
        .stdin(Stdio::from(given))
        .status()
        .map_err(|error| format!("mount could not start: {error}"))?;
    if !mounted.success() {
        return Err(format!(
            "mount refused the view at {}: {mounted}",
            dir.display()
        ));
    }
    let threads = servers();
    let server = Arc::new(Server {
        state: Mutex::new(State {
            nodes: vec![Node::new(1, String::new(), Kind::Dir, tree.clone())],
            files: Vec::new(),
        }),
        no_opendir: AtomicBool::new(false),
        pool: Pool::new(git, store, threads),
        raw: tree.len() / 2,
        time,
        seen: Arc::clone(seen),
    });
    // The device gives each read one whole request and takes each answer in one write, so each
    // thread reads a request and answers it, beside the others (G1188).
    let device = Arc::new(device);
    for at in 0..threads {
        let (server, device) = (Arc::clone(&server), Arc::clone(&device));
        std::thread::Builder::new()
            .name(format!("virtual-tree-{at}"))
            .spawn(move || server.serve(&device))
            .map(drop)
            .map_err(|error| format!("the view's server could not start: {error}"))?;
    }
    Ok(())
}

/// How many threads serve a view: one a core, two at least, so that a request the store is slow
/// to answer holds up no other, and [`SERVERS`] at most (G1188).
fn servers() -> usize {
    std::thread::available_parallelism()
        .map_or(2, usize::from)
        .clamp(2, SERVERS)
}

/// The directories of `layer`, made: the view's mount point, the overlay's upper directory,
/// which takes the command's writes, and its work directory, the kernel's.
fn layers(layer: &Path) -> Result<[PathBuf; 3], String> {
    let dirs = [layer.join("view"), layer.join("upper"), layer.join("work")];
    for dir in &dirs {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("{} cannot be made: {error}", dir.display()))?;
    }
    Ok(dirs)
}

/// Mounts the kernel's overlay at `dir`: the view, mounted at `view`, under it, and `upper` over
/// it, which takes every write, delete and rename (`work` is the kernel's). The overlay keeps
/// its own marks in user xattrs, the kind a user namespace may write (Linux 5.11 or later). An
/// option names each directory, so a path that holds a separator of the options is refused.
fn overlay([view, upper, work]: &[PathBuf; 3], dir: &Path) -> Result<(), String> {
    let mut options = String::new();
    for (key, path) in [("lowerdir", view), ("upperdir", upper), ("workdir", work)] {
        let text = path
            .to_str()
            .filter(|text| !text.contains([',', ':', '\\']))
            .ok_or_else(|| format!("{} cannot be named in an overlay's options", path.display()))?;
        let _ = write!(options, "{key}={text},");
    }
    options.push_str("userxattr");
    let mounted = Command::new("mount")
        .args(["-i", "-t", "overlay", "-o"])
        .arg(options)
        .arg("bayview")
        .arg(dir)
        .status()
        .map_err(|error| format!("mount could not start: {error}"))?;
    if mounted.success() {
        Ok(())
    } else {
        Err(format!(
            "mount refused the layer at {}: {mounted}",
            dir.display()
        ))
    }
}

/// Runs the command to its end: its exit code, 128 when a signal ended it, 127 when it could
/// not start; `None` for no command.
fn run_command(command: &[String]) -> Option<i32> {
    let (program, args) = command.split_first()?;
    match Command::new(program).args(args).status() {
        Ok(status) => Some(status.code().unwrap_or(128)),
        Err(error) => {
            eprintln!("bay: virtual-tree: {program} could not start: {error}");
            Some(127)
        }
    }
}

/// What the command did in the view, by path from the tree's root (`""` is the root).
#[derive(Clone, Debug, Default)]
struct Seen {
    present: BTreeSet<String>,
    absent: BTreeSet<String>,
    listed: BTreeSet<String>,
    read: BTreeSet<String>,
    /// The first fault of the view.
    fault: Option<String>,
    /// How long the view took to be ready for the command, in milliseconds: its tree
    /// resolved, its store opened and its mount made (G1065).
    ready_ms: Option<u64>,
    /// The requests the kernel sent the view (G1170).
    asked: u64,
    /// The objects whose bytes were read from the store: trees, files and link targets (G1170).
    fetched: u64,
    /// The requests the store answers now (G1188).
    reading: u64,
    /// The most requests the store answered at once (G1188).
    at_once: u64,
}

impl Seen {
    fn fault(why: &str) -> Self {
        Self {
            fault: Some(why.to_owned()),
            ..Self::default()
        }
    }

    fn fail(&mut self, why: String) {
        self.fault.get_or_insert(why);
    }
}

fn note(seen: &Mutex<Seen>, record: impl FnOnce(&mut Seen)) {
    record(&mut seen.lock().unwrap_or_else(PoisonError::into_inner));
}

/// One long-lived `git cat-file --batch-command`: the objects of the view, read as they are
/// asked for.
struct Store {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Store {
    fn open(git: &Git) -> Result<Self, String> {
        let mut child = git
            .command()
            .args(["cat-file", "--batch-command"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("git cat-file could not start: {error}"))?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("git cat-file started with no pipes".to_owned());
        };
        Ok(Self {
            child,
            input,
            output: BufReader::new(output),
        })
    }

    /// The size of blob `oid`.
    fn size(&mut self, oid: &str) -> Result<u64, String> {
        let (found, size) = self.ask("info", oid)?;
        expect(oid, &found, "blob")?;
        Ok(size)
    }

    /// The sizes of blobs `oids`, in their order: every request in one write, then every
    /// answer, so the batch costs one round trip. Each answer is read before the first fault is
    /// answered, so the next answer starts where it should.
    fn sizes(&mut self, oids: &[&str]) -> Result<Vec<u64>, String> {
        let mut requests = String::with_capacity(oids.len() * 70);
        for oid in oids {
            let _ = writeln!(requests, "info {oid}");
        }
        self.input
            .write_all(requests.as_bytes())
            .and_then(|()| self.input.flush())
            .map_err(|error| format!("git cat-file stopped: {error}"))?;
        // Every answer is read before a fault is answered.
        let answers: Vec<_> = oids.iter().map(|oid| self.answer(oid)).collect();
        oids.iter()
            .zip(answers)
            .map(|(oid, answer)| -> Result<u64, String> {
                let (found, size) = answer?;
                expect(oid, &found, "blob")?;
                Ok(size)
            })
            .collect()
    }

    /// The bytes of `oid`, an object of type `kind`. The bytes are read whatever the type, so
    /// the next answer starts where it should.
    fn contents(&mut self, oid: &str, kind: &str) -> Result<Vec<u8>, String> {
        let (found, size) = self.ask("contents", oid)?;
        let size = usize::try_from(size).map_err(|_| format!("object {oid} is too large"))?;
        let mut bytes = vec![0; size + 1];
        self.output
            .read_exact(&mut bytes)
            .map_err(|error| format!("git cat-file stopped: {error}"))?;
        if bytes.pop() != Some(b'\n') {
            return Err("git cat-file answered out of step".to_owned());
        }
        expect(oid, &found, kind)?;
        Ok(bytes)
    }

    /// Sends one command and reads its header line: the object's type and size.
    fn ask(&mut self, command: &str, oid: &str) -> Result<(String, u64), String> {
        writeln!(self.input, "{command} {oid}")
            .and_then(|()| self.input.flush())
            .map_err(|error| format!("git cat-file stopped: {error}"))?;
        self.answer(oid)
    }

    /// Reads the header line of the answer for `oid`: the object's type and size.
    fn answer(&mut self, oid: &str) -> Result<(String, u64), String> {
        let mut line = String::new();
        self.output
            .read_line(&mut line)
            .map_err(|error| format!("git cat-file stopped: {error}"))?;
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [_, "missing"] => Err(format!("object {oid} is missing from the store")),
            [_, found, size] => size
                .parse()
                .map(|size| ((*found).to_owned(), size))
                .map_err(|_| format!("git cat-file answered {:?}", line.trim_end())),
            _ => Err(format!("git cat-file answered {:?}", line.trim_end())),
        }
    }
}

/// An object of the type the view needs, or the fault that it is not.
fn expect(oid: &str, found: &str, kind: &str) -> Result<(), String> {
    if found == kind {
        Ok(())
    } else {
        Err(format!("object {oid} is a {found}, not a {kind}"))
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The stores a view reads from. A request the store answers holds a store no other request
/// holds, and one more is opened only while each open one is held, up to the view's threads
/// (G1188).
struct Pool {
    git: Git,
    stores: Mutex<Stores>,
    /// Told each time a store is given back or closed.
    freed: Condvar,
    /// How long each answer of the store waits first: a test build honours
    /// `BAY_TEST_VIEW_READ_MS`, which holds requests in the store at once.
    pause: Option<Duration>,
}

/// The open stores no request holds, and how many are open in all.
struct Stores {
    idle: Vec<Store>,
    open: usize,
    most: usize,
}

impl Pool {
    /// A pool of `store`, which may grow to `most` stores.
    fn new(git: Git, store: Store, most: usize) -> Self {
        let pause = if crate::version::TEST_HOOKS {
            std::env::var("BAY_TEST_VIEW_READ_MS")
                .ok()
                .and_then(|ms| ms.parse().ok())
                .map(Duration::from_millis)
        } else {
            None
        };
        Self {
            git,
            stores: Mutex::new(Stores {
                idle: vec![store],
                open: 1,
                most,
            }),
            freed: Condvar::new(),
            pause,
        }
    }

    /// Answers `ask` with a store no other request holds, counted among the requests the store
    /// answers at once. A store that faulted may answer out of step: it is closed, not given
    /// back.
    fn with<T>(
        &self,
        seen: &Mutex<Seen>,
        ask: impl FnOnce(&mut Store) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut store = self.take()?;
        note(seen, |seen| {
            seen.reading += 1;
            seen.at_once = seen.at_once.max(seen.reading);
        });
        if let Some(pause) = self.pause {
            std::thread::sleep(pause);
        }
        let answer = ask(&mut store);
        note(seen, |seen| seen.reading -= 1);
        let mut stores = lock(&self.stores);
        let closed = if answer.is_ok() {
            stores.idle.push(store);
            None
        } else {
            stores.open -= 1;
            Some(store)
        };
        drop(stores);
        self.freed.notify_one();
        drop(closed);
        answer
    }

    /// A store no request holds: an idle one, a new one while fewer than `most` are open, or
    /// the first one given back.
    fn take(&self) -> Result<Store, String> {
        let mut stores = lock(&self.stores);
        loop {
            if let Some(store) = stores.idle.pop() {
                return Ok(store);
            }
            if stores.open < stores.most {
                stores.open += 1;
                drop(stores);
                return Store::open(&self.git).inspect_err(|_| {
                    lock(&self.stores).open -= 1;
                    self.freed.notify_one();
                });
            }
            stores = self
                .freed
                .wait(stores)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a tree entry is in the view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Dir,
    /// A submodule's commit: an empty directory.
    Gitlink,
    File,
    Exec,
    Link,
}

impl Kind {
    fn of(mode: &[u8]) -> Self {
        match mode {
            b"40000" | b"040000" => Self::Dir,
            b"160000" => Self::Gitlink,
            b"100755" => Self::Exec,
            b"120000" => Self::Link,
            _ => Self::File,
        }
    }

    /// A file has no write bit, as a kept file of a made tree has none (G1065).
    fn mode(self) -> u32 {
        match self {
            Self::Dir | Self::Gitlink => S_IFDIR | 0o755,
            Self::Exec => S_IFREG | 0o555,
            Self::Link => S_IFLNK | 0o777,
            Self::File => S_IFREG | 0o444,
        }
    }

    fn dirent(self) -> u32 {
        match self {
            Self::Dir | Self::Gitlink => DT_DIR,
            Self::Link => DT_LNK,
            Self::File | Self::Exec => DT_REG,
        }
    }

    fn is_dir(self) -> bool {
        matches!(self, Self::Dir | Self::Gitlink)
    }
}

/// One entry of the tree. Its inode is its index plus 1, so the root (index 0) is inode 1.
struct Node {
    parent: u64,
    path: String,
    kind: Kind,
    oid: String,
    /// A blob's size, read at the first lookup that finds it or listing that gives it.
    size: Option<u64>,
    /// A directory's entries, by name, read at the first lookup or listing in it.
    children: Option<Vec<(Vec<u8>, u64)>>,
    /// A directory's tree while the store reads it for the requests that wait for it (G1188).
    tree: Option<Once<Vec<TreeEntry>>>,
}

impl Node {
    fn new(parent: u64, path: String, kind: Kind, oid: String) -> Self {
        Self {
            parent,
            path,
            kind,
            oid,
            size: None,
            children: None,
            tree: None,
        }
    }
}

/// The inode of the node at `index`.
fn ino_of(index: usize) -> u64 {
    u64::try_from(index).map_or(u64::MAX, |index| index + 1)
}

/// One entry of a binary tree object: `(mode, name, oid)`.
type TreeEntry = (Vec<u8>, Vec<u8>, String);

/// The entries of a binary tree object, with object ids `raw` bytes long; `None` when it is
/// malformed.
fn parse_tree(mut bytes: &[u8], raw: usize) -> Option<Vec<TreeEntry>> {
    let mut entries = Vec::new();
    while !bytes.is_empty() {
        let space = bytes.iter().position(|&byte| byte == b' ')?;
        let rest = &bytes[space + 1..];
        let nul = rest.iter().position(|&byte| byte == 0)?;
        let oid = rest.get(nul + 1..nul + 1 + raw)?;
        let hex = oid
            .iter()
            .fold(String::with_capacity(raw * 2), |mut hex, byte| {
                let _ = write!(hex, "{byte:02x}");
                hex
            });
        entries.push((bytes[..space].to_vec(), rest[..nul].to_vec(), hex));
        bytes = &rest[nul + 1 + raw..];
    }
    Some(entries)
}

/// `dir/name`, or `name` at the root.
fn join(dir: &str, name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    if dir.is_empty() {
        name.into_owned()
    } else {
        format!("{dir}/{name}")
    }
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// The answer to one request.
enum Reply {
    /// The request takes no answer (`FORGET`, `INTERRUPT`).
    None,
    Error(i32),
    Data(Vec<u8>),
}

/// The bytes of `reply` to request `unique`: the header (`len`, `-errno`, `unique`) and the
/// body.
fn frame(unique: u64, reply: &Reply) -> Option<Vec<u8>> {
    let (error, body): (i32, &[u8]) = match reply {
        Reply::None => return None,
        Reply::Error(errno) => (-errno, &[]),
        Reply::Data(body) => (0, body),
    };
    let len = u32::try_from(16 + body.len()).ok()?;
    let mut out = Vec::with_capacity(16 + body.len());
    out.extend(len.to_le_bytes());
    out.extend(error.to_le_bytes());
    out.extend(unique.to_le_bytes());
    out.extend_from_slice(body);
    Some(out)
}

/// The answer to `INIT`: protocol 7, at most minor [`MINOR`], and the features the view asks for
/// of those the kernel offers.
fn init(body: &[u8]) -> Reply {
    let (Some(major), Some(minor), Some(readahead)) =
        (u32_at(body, 0), u32_at(body, 4), u32_at(body, 8))
    else {
        return Reply::Error(EINVAL);
    };
    if major != 7 {
        return Reply::Error(EPROTO);
    }
    let minor = minor.min(MINOR);
    // The flags the view asks for, of those the kernel offers.
    let flags = u32_at(body, 12).unwrap_or(0)
        & (FUSE_DO_READDIRPLUS | FUSE_CACHE_SYMLINKS | FUSE_ASYNC_READ | FUSE_PARALLEL_DIROPS);
    let mut out = Vec::with_capacity(64);
    // major, minor, max_readahead (the kernel's), flags
    for value in [7, minor, readahead, flags] {
        out.extend(value.to_le_bytes());
    }
    // max_background and congestion_threshold: the kernel's own
    out.extend([0_u8; 4]);
    out.extend(MAX_WRITE.to_le_bytes());
    // time_gran: 1 ns
    out.extend(1_u32.to_le_bytes());
    out.resize(64, 0);
    // Before 7.23 the answer ends after max_write.
    if minor < 23 {
        out.truncate(24);
    }
    Reply::Data(out)
}

/// The size of `fuse_attr`.
const ATTR: usize = 88;

/// `fuse_attr` ([`ATTR`] bytes): every time is the commit's, every entry the namespace root's.
fn attr(ino: u64, size: u64, kind: Kind, time: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(ATTR);
    // ino, size, blocks, atime, mtime, ctime
    for value in [ino, size, size.div_ceil(512), time, time, time] {
        out.extend(value.to_le_bytes());
    }
    let nlink = if kind.is_dir() { 2 } else { 1 };
    // atimensec, mtimensec, ctimensec, mode, nlink, uid, gid, rdev, blksize, flags
    for value in [0, 0, 0, kind.mode(), nlink, 0, 0, 0, 4096, 0_u32] {
        out.extend(value.to_le_bytes());
    }
    out
}

/// An object read from the store once, whatever the requests that need it at once, or the fault
/// that it could not be read (G1188).
type Once<T> = Arc<OnceLock<Result<T, String>>>;

/// An opened file: its node, and its bytes, read at the kernel's first read of it.
struct Opened {
    node: usize,
    bytes: Once<Vec<u8>>,
}

/// What the threads of one view share: the nodes read so far and the opened files. No thread
/// holds it while the store answers.
struct State {
    nodes: Vec<Node>,
    /// Each opened file, by handle.
    files: Vec<Option<Opened>>,
}

impl State {
    /// The index of inode `ino`, when it names a node.
    fn index(&self, ino: u64) -> Option<usize> {
        usize::try_from(ino)
            .ok()?
            .checked_sub(1)
            .filter(|&index| index < self.nodes.len())
    }

    /// The handle of the opened file a request's `fh` names.
    fn file(&self, body: &[u8]) -> Option<usize> {
        let handle = usize::try_from(u64_at(body, 0)?).ok()?;
        self.files.get(handle)?.as_ref().map(|_| handle)
    }
}

/// The server of one view: its state, the stores it reads from and what it saw.
struct Server {
    state: Mutex<State>,
    /// Whether the kernel opens a directory without asking (`FUSE_NO_OPENDIR_SUPPORT`).
    no_opendir: AtomicBool,
    pool: Pool,
    /// The length of an object id in bytes: 20 (SHA-1) or 32 (SHA-256).
    raw: usize,
    time: u64,
    seen: Arc<Mutex<Seen>>,
}

impl Server {
    /// Reads requests from `device` and answers each, until the mount is gone. The device gives
    /// each read one whole request and takes a whole answer in one write or none of it, so
    /// `write_all` writes once, and threads that serve one device each answer the requests they
    /// read.
    fn serve(&self, device: &File) {
        let mut buffer = vec![0_u8; BUFFER];
        let (mut reader, mut writer) = (device, device);
        loop {
            let read = match reader.read(&mut buffer) {
                Ok(read) => read,
                // ENOENT: the request was interrupted before it was read.
                Err(error) if matches!(error.raw_os_error(), Some(EINTR | EAGAIN | ENOENT)) => {
                    continue;
                }
                // ENODEV: the mount is gone.
                Err(_) => return,
            };
            let request = &buffer[..read];
            let (Some(opcode), Some(unique), Some(nodeid)) =
                (u32_at(request, 4), u64_at(request, 8), u64_at(request, 16))
            else {
                self.fail(format!("the kernel sent a request of {read} bytes"));
                return;
            };
            let body = request.get(IN_HEADER..).unwrap_or_default();
            note(&self.seen, |seen| seen.asked += 1);
            let reply = self.answer(opcode, nodeid, body);
            if let Some(out) = frame(unique, &reply)
                && let Err(error) = writer.write_all(&out)
                && error.raw_os_error() != Some(ENOENT)
            {
                self.fail(format!("an answer could not be sent: {error}"));
                return;
            }
            if opcode == op::DESTROY {
                return;
            }
        }
    }

    fn answer(&self, opcode: u32, nodeid: u64, body: &[u8]) -> Reply {
        match opcode {
            // The kernel sends no other request before INIT is answered.
            op::INIT => {
                let no_opendir =
                    u32_at(body, 12).is_some_and(|offered| offered & FUSE_NO_OPENDIR_SUPPORT != 0);
                self.no_opendir.store(no_opendir, Ordering::Relaxed);
                init(body)
            }
            op::LOOKUP => self.lookup(nodeid, body),
            op::GETATTR => self.getattr(nodeid),
            op::READLINK => self.readlink(nodeid),
            op::OPEN => self.open(nodeid, body),
            op::READ => self.read(body),
            op::RELEASE => self.release(body),
            // The kernel then opens and closes each directory without asking.
            op::OPENDIR if self.no_opendir.load(Ordering::Relaxed) => Reply::Error(ENOSYS),
            op::OPENDIR => self.opendir(nodeid),
            op::READDIR => self.list(nodeid, body, false),
            op::READDIRPLUS => self.list(nodeid, body, true),
            op::STATFS => Reply::Data(self.statfs()),
            // The kernel then closes each file without asking: the view holds no write to flush.
            op::FLUSH => Reply::Error(ENOSYS),
            op::RELEASEDIR | op::DESTROY => Reply::Data(Vec::new()),
            op::FORGET | op::BATCH_FORGET | op::INTERRUPT => Reply::None,
            other if op::WRITES.contains(&other) => Reply::Error(EROFS),
            _ => Reply::Error(ENOSYS),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Notes the first fault of the view; a store fault answers `EIO`.
    fn fail(&self, why: String) -> Reply {
        note(&self.seen, |seen| seen.fail(why));
        Reply::Error(EIO)
    }

    /// The bytes of object `oid`, of type `kind`, read from the store.
    fn fetch(&self, oid: &str, kind: &str) -> Result<Vec<u8>, String> {
        note(&self.seen, |seen| seen.fetched += 1);
        self.pool
            .with(&self.seen, |store| store.contents(oid, kind))
    }

    /// The index of the directory inode `ino` names, or the error to answer.
    fn dir(&self, ino: u64) -> Result<usize, i32> {
        let state = self.state();
        let index = state.index(ino).ok_or(ENOENT)?;
        if state.nodes[index].kind.is_dir() {
            Ok(index)
        } else {
            Err(ENOTDIR)
        }
    }

    /// Reads the entries of the directory at `index` once: requests that need them while
    /// the store answers wait for that one answer.
    fn load(&self, index: usize) -> Result<(), String> {
        let (tree, oid) = {
            let mut state = self.state();
            let node = &mut state.nodes[index];
            if node.children.is_some() {
                return Ok(());
            }
            if node.kind != Kind::Dir {
                node.children = Some(Vec::new());
                return Ok(());
            }
            (
                Arc::clone(node.tree.get_or_insert_default()),
                node.oid.clone(),
            )
        };
        let entries = tree
            .get_or_init(|| {
                let bytes = self.fetch(&oid, "tree")?;
                parse_tree(&bytes, self.raw).ok_or_else(|| format!("tree {oid} is malformed"))
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let mut state = self.state();
        if state.nodes[index].children.is_some() {
            return Ok(());
        }
        let parent = ino_of(index);
        let dir = state.nodes[index].path.clone();
        let mut children = Vec::with_capacity(entries.len());
        for (mode, name, oid) in entries {
            let path = join(&dir, name);
            state
                .nodes
                .push(Node::new(parent, path, Kind::of(mode), oid.clone()));
            children.push((name.clone(), ino_of(state.nodes.len() - 1)));
        }
        // Git sorts a directory's name as if it ended with '/'; a lookup searches plain order. A
        // tree holds each name once, so the inode never decides the order.
        children.sort_unstable();
        let node = &mut state.nodes[index];
        node.children = Some(children);
        node.tree = None;
        Ok(())
    }

    /// The attributes of the node at `index`; a blob's size is read until one request has it.
    fn attr_of(&self, index: usize) -> Result<Vec<u8>, String> {
        let (kind, known) = {
            let state = self.state();
            (state.nodes[index].kind, state.nodes[index].size)
        };
        let size = match (kind.is_dir(), known) {
            (true, _) => 0,
            (false, Some(size)) => size,
            (false, None) => {
                let oid = self.state().nodes[index].oid.clone();
                let size = self.pool.with(&self.seen, |store| store.size(&oid))?;
                self.state().nodes[index].size = Some(size);
                size
            }
        };
        Ok(attr(ino_of(index), size, kind, self.time))
    }

    fn lookup(&self, parent: u64, body: &[u8]) -> Reply {
        let name = body.split(|&byte| byte == 0).next().unwrap_or_default();
        let index = match self.dir(parent) {
            Ok(index) => index,
            Err(errno) => return Reply::Error(errno),
        };
        if let Err(why) = self.load(index) {
            return self.fail(why);
        }
        let (path, found) = {
            let state = self.state();
            let found = state.nodes[index].children.as_ref().and_then(|children| {
                children
                    .binary_search_by(|(child, _)| child.as_slice().cmp(name))
                    .ok()
                    .and_then(|at| state.index(children[at].1))
            });
            (join(&state.nodes[index].path, name), found)
        };
        let Some(child) = found else {
            note(&self.seen, |seen| {
                seen.absent.insert(path);
            });
            // An entry with no node: the kernel keeps the name's absence as long as it keeps a
            // found entry, and asks no lookup of it again (G1170).
            let mut out = Vec::with_capacity(40 + ATTR);
            for value in [0, 0, VALID_S, 0] {
                out.extend(value.to_le_bytes());
            }
            out.resize(40 + ATTR, 0);
            return Reply::Data(out);
        };
        let attr = match self.attr_of(child) {
            Ok(attr) => attr,
            Err(why) => return self.fail(why),
        };
        note(&self.seen, |seen| {
            seen.present.insert(path);
        });
        // nodeid, generation, entry_valid, attr_valid, their nanoseconds, the attributes
        let mut out = Vec::with_capacity(40 + attr.len());
        for value in [ino_of(child), 0, VALID_S, VALID_S] {
            out.extend(value.to_le_bytes());
        }
        out.extend([0_u8; 8]);
        out.extend(attr);
        Reply::Data(out)
    }

    fn getattr(&self, ino: u64) -> Reply {
        let Some(index) = self.state().index(ino) else {
            return Reply::Error(ENOENT);
        };
        match self.attr_of(index) {
            // attr_valid, its nanoseconds, a pad, the attributes
            Ok(attr) => {
                let mut out = Vec::with_capacity(16 + attr.len());
                out.extend(VALID_S.to_le_bytes());
                out.extend([0_u8; 8]);
                out.extend(attr);
                Reply::Data(out)
            }
            Err(why) => self.fail(why),
        }
    }

    fn readlink(&self, ino: u64) -> Reply {
        let (oid, path) = {
            let state = self.state();
            let Some(index) = state.index(ino) else {
                return Reply::Error(ENOENT);
            };
            let node = &state.nodes[index];
            if node.kind != Kind::Link {
                return Reply::Error(EINVAL);
            }
            (node.oid.clone(), node.path.clone())
        };
        match self.fetch(&oid, "blob") {
            Ok(target) => {
                note(&self.seen, |seen| {
                    seen.read.insert(path);
                });
                Reply::Data(target)
            }
            Err(why) => self.fail(why),
        }
    }

    fn open(&self, ino: u64, body: &[u8]) -> Reply {
        let mut state = self.state();
        let Some(index) = state.index(ino) else {
            return Reply::Error(ENOENT);
        };
        if state.nodes[index].kind.is_dir() {
            return Reply::Error(EISDIR);
        }
        // O_WRONLY or O_RDWR: the view takes no write.
        if u32_at(body, 0).is_some_and(|flags| flags & 3 != 0) {
            return Reply::Error(EROFS);
        }
        let path = state.nodes[index].path.clone();
        // The bytes are read at the first read: a file opened again is read from the kernel's
        // pages, and asks for none.
        let opened = Opened {
            node: index,
            bytes: Once::default(),
        };
        let handle = if let Some(free) = state.files.iter().position(Option::is_none) {
            state.files[free] = Some(opened);
            free
        } else {
            state.files.push(Some(opened));
            state.files.len() - 1
        };
        drop(state);
        note(&self.seen, |seen| {
            seen.read.insert(path);
        });
        // fh, open_flags, a pad
        let mut out = Vec::with_capacity(16);
        out.extend(u64::try_from(handle).unwrap_or(u64::MAX).to_le_bytes());
        out.extend(FOPEN_KEEP_CACHE.to_le_bytes());
        out.extend(0_u32.to_le_bytes());
        Reply::Data(out)
    }

    /// A read of an opened file: its bytes are read from the store at the first read of the
    /// handle, and reads of it while the store answers wait for that one answer.
    fn read(&self, body: &[u8]) -> Reply {
        let (Some(offset), Some(size)) = (u64_at(body, 8), u32_at(body, 16)) else {
            return Reply::Error(EBADF);
        };
        let (bytes, oid) = {
            let state = self.state();
            let Some(opened) = state
                .file(body)
                .and_then(|handle| state.files[handle].as_ref())
            else {
                return Reply::Error(EBADF);
            };
            (
                Arc::clone(&opened.bytes),
                state.nodes[opened.node].oid.clone(),
            )
        };
        let bytes = match bytes.get_or_init(|| self.fetch(&oid, "blob")) {
            Ok(bytes) => bytes,
            Err(why) => return self.fail(why.clone()),
        };
        let start = usize::try_from(offset).map_or(bytes.len(), |offset| offset.min(bytes.len()));
        let end = usize::try_from(size).map_or(bytes.len(), |size| {
            start.saturating_add(size).min(bytes.len())
        });
        Reply::Data(bytes[start..end].to_vec())
    }

    fn release(&self, body: &[u8]) -> Reply {
        let mut state = self.state();
        if let Some(handle) = state.file(body) {
            state.files[handle] = None;
        }
        Reply::Data(Vec::new())
    }

    fn opendir(&self, ino: u64) -> Reply {
        let index = match self.dir(ino) {
            Ok(index) => index,
            Err(errno) => return Reply::Error(errno),
        };
        if let Err(why) = self.load(index) {
            return self.fail(why);
        }
        // fh 0, open_flags, a pad
        let mut out = vec![0; 16];
        out[8..12].copy_from_slice(&(FOPEN_CACHE_DIR | FOPEN_KEEP_CACHE).to_le_bytes());
        Reply::Data(out)
    }

    /// A listing (READDIR), or with `plus` a listing whose entries carry their attributes
    /// (READDIRPLUS): the kernel then asks no lookup of them, so the read set names each entry
    /// it gave `present`, as a lookup that found it would.
    fn list(&self, ino: u64, body: &[u8], plus: bool) -> Reply {
        let (Some(offset), Some(size)) = (u64_at(body, 8), u32_at(body, 16)) else {
            return Reply::Error(EINVAL);
        };
        let index = match self.dir(ino) {
            Ok(index) => index,
            Err(errno) => return Reply::Error(errno),
        };
        if let Err(why) = self.load(index) {
            return self.fail(why);
        }
        if plus && let Err(why) = self.sizes(index) {
            return self.fail(why);
        }
        let state = self.state();
        let node = &state.nodes[index];
        let path = node.path.clone();
        note(&self.seen, |seen| {
            seen.listed.insert(path);
        });
        // The dots carry no attributes (node 0): the kernel links neither.
        let dots = [
            (b".".as_slice(), ino, None),
            (b"..".as_slice(), node.parent, None),
        ];
        let children = node.children.as_deref().unwrap_or_default();
        let entries = dots.into_iter().chain(
            children
                .iter()
                .map(|(name, child)| (name.as_slice(), *child, state.index(*child))),
        );
        let skip = usize::try_from(offset).unwrap_or(usize::MAX);
        let limit = usize::try_from(size).unwrap_or(usize::MAX);
        // An entry: with `plus`, a `fuse_entry_out` (40 bytes and the attributes); then a
        // `fuse_dirent`: ino, the offset of the next, namelen, type, the name padded to 8.
        let head = if plus { 40 + ATTR } else { 0 };
        let mut out = Vec::new();
        let mut given = Vec::new();
        for (at, (name, child, found)) in entries.enumerate().skip(skip) {
            let whole = (head + 24 + name.len()).next_multiple_of(8);
            if out.len() + whole > limit {
                break;
            }
            let kind = found.map_or(DT_DIR, |entry| state.nodes[entry].kind.dirent());
            if plus && let Some(at_node) = found {
                let entry = &state.nodes[at_node];
                let size = if entry.kind.is_dir() {
                    Some(0)
                } else {
                    entry.size
                };
                let Some(size) = size else {
                    let why = format!("{} has no size in a listing", entry.path);
                    return self.fail(why);
                };
                // nodeid, generation, entry_valid, attr_valid, their nanoseconds
                for value in [child, 0, VALID_S, VALID_S] {
                    out.extend(value.to_le_bytes());
                }
                out.extend([0_u8; 8]);
                out.extend(attr(child, size, entry.kind, self.time));
                given.push(entry.path.clone());
            } else {
                // a dot, or a listing without attributes (`head` is then 0)
                out.resize(out.len() + head, 0);
            }
            out.extend(child.to_le_bytes());
            out.extend(u64::try_from(at + 1).unwrap_or(u64::MAX).to_le_bytes());
            out.extend(u32::try_from(name.len()).unwrap_or(u32::MAX).to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend_from_slice(name);
            out.resize(out.len() + whole - head - 24 - name.len(), 0);
        }
        drop(state);
        note(&self.seen, |seen| seen.present.extend(given));
        Reply::Data(out)
    }

    /// Reads the size of each file of the directory at `index` that has none yet, [`BATCH`]
    /// at a time: a listing with attributes needs them all, and one request a file costs a
    /// round trip to the store each.
    fn sizes(&self, index: usize) -> Result<(), String> {
        let wanted: Vec<(usize, String)> = {
            let state = self.state();
            state.nodes[index]
                .children
                .as_deref()
                .unwrap_or_default()
                .iter()
                .filter_map(|(_, child)| state.index(*child))
                .filter(|&at| !state.nodes[at].kind.is_dir() && state.nodes[at].size.is_none())
                .map(|at| (at, state.nodes[at].oid.clone()))
                .collect()
        };
        for batch in wanted.chunks(BATCH) {
            let oids: Vec<&str> = batch.iter().map(|(_, oid)| oid.as_str()).collect();
            let sizes = self.pool.with(&self.seen, |store| store.sizes(&oids))?;
            let mut state = self.state();
            for ((at, _), size) in batch.iter().zip(sizes) {
                state.nodes[*at].size = Some(size);
            }
        }
        Ok(())
    }

    /// `fuse_kstatfs` (80 bytes): no free space, one file per node read so far.
    fn statfs(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(80);
        let files = u64::try_from(self.state().nodes.len()).unwrap_or(u64::MAX);
        // blocks, bfree, bavail, files, ffree
        for value in [0, 0, 0, files, 0_u64] {
            out.extend(value.to_le_bytes());
        }
        // bsize, namelen, frsize, a pad
        for value in [4096, 255, 4096, 0_u32] {
            out.extend(value.to_le_bytes());
        }
        out.resize(80, 0);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Reply, frame, init, parse_tree};

    /// A tree's entries are read with an object id of either length.
    #[test]
    fn a_tree_object_is_read_for_both_object_formats() {
        for raw in [20, 32] {
            let mut tree = Vec::new();
            tree.extend_from_slice(b"100644 a.txt\0");
            tree.extend(vec![0xab; raw]);
            tree.extend_from_slice(b"40000 dir\0");
            tree.extend(vec![0x01; raw]);
            let entries = parse_tree(&tree, raw).expect("a well formed tree");
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].1, b"a.txt");
            assert_eq!(entries[0].2, "ab".repeat(raw));
            assert_eq!(Kind::of(&entries[1].0), Kind::Dir);
            assert!(
                parse_tree(&tree[..tree.len() - 1], raw).is_none(),
                "a cut tree"
            );
        }
    }

    /// INIT is answered with protocol 7 and at most the view's minor; an old kernel gets the
    /// short answer it reads.
    #[test]
    fn init_is_answered_in_the_kernels_size() {
        let body = |minor: u32| [7_u32, minor, 4096, 0].map(u32::to_le_bytes).concat();
        let Reply::Data(new) = init(&body(34)) else {
            panic!("no answer")
        };
        assert_eq!(new.len(), 64);
        assert_eq!(new[4..8], 31_u32.to_le_bytes());
        let Reply::Data(old) = init(&body(19)) else {
            panic!("no answer")
        };
        assert_eq!(old.len(), 24);
        assert!(matches!(
            init(&[8_u32, 0, 0, 0].map(u32::to_le_bytes).concat()),
            Reply::Error(71)
        ));
    }

    /// G1088, G1188: INIT asks for listings with attributes, kept links, reads ahead and lookups in
    /// one directory at once, of what the kernel offers.
    #[test]
    fn init_asks_for_listings_with_attributes_only_when_the_kernel_offers_them() {
        let flags = |offered: u32| {
            let body = [7_u32, 31, 4096, offered].map(u32::to_le_bytes).concat();
            let Reply::Data(out) = init(&body) else {
                panic!("no answer")
            };
            out[12..16].to_vec()
        };
        let all: u32 = (1 << 13) | (1 << 23) | 1 | (1 << 18);
        assert_eq!(flags(u32::MAX), all.to_le_bytes());
        assert_eq!(flags(1 << 13), (1_u32 << 13).to_le_bytes());
        assert_eq!(flags(0), 0_u32.to_le_bytes());
    }

    #[test]
    fn an_error_is_sent_negative_and_a_forget_unanswered() {
        let out = frame(9, &Reply::Error(2)).expect("an answer");
        assert_eq!(out.len(), 16);
        assert_eq!(out[4..8], (-2_i32).to_le_bytes());
        assert_eq!(out[8..16], 9_u64.to_le_bytes());
        assert!(frame(9, &Reply::None).is_none());
    }
}
