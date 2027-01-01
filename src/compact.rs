//! Marker and record compaction (ref-growth budget;).
//!
//! A change leaves refs for the life of the repository: its chain (`refs/bay/changes/<id>`), its
//! latest request (`refs/bay/requests/<id>`), its claim (`refs/bay/intent/<hash>/<gen>`) and, once
//! it landed, its marker (`refs/bay/landed/<id>`) and its landed claim
//! (`refs/bay/landed-intent/<hash>/<gen>`). Once retention
//! cut its chain, an executor moves them into `refs/bay/landed-index/<shard>`: the shard is the first
//! byte of sha256(ref name) in decimal, 0–255, and each shard is a chain of executor-signed commits.
//! G923: a shard's tree has two levels, a name at `<hh>/<name>` ([`path`]), so an append rewrites
//! the top tree and one small tree under it. A marker's entry is a blob holding its target. G921: a
//! chain's or a request's entry is a tree holding its record: `target`, the record file its target
//! holds (`change.json`, `request.json`) and `log`, the time and subject of the step it holds. A shard
//! written before two levels keeps its flat entries, a marker's blob at the top, and both are read.
//! The executor only appends; the host takes a shard by fast-forward only, deletes a ref only with
//! its record in the same push, and refuses a create of a name its shard records (`crate::hook`), so
//! create-only still holds once the ref is gone. Every lookup reads the ref and then its one shard.
//! A push moves at most [`sized`] names, on a runner's pass that ran no operation: whole shards in
//! an order of the runner's own name ([`order`]), first those it owns among the runners the remote
//! lists ([`owned`]), so a push's cost stays near [`TARGET`] and two runners seldom race one shard.
//! A store holds its push until the shards it owns fill a batch, or [`hold`] after its
//! last push, so a push carries more than the names of one landing. Under the default budget, none,
//! every cut change moves: the refs the remote holds are those of the retention window, and a store
//! drops its copy of a ref moved elsewhere ([`forget`]). S4: over a budget, the budget is the
//! window: a pass also cuts the oldest ended changes the remote has no room for ([`to_cut`]).
//! G1034: a talk closed for longer than its window moves too, its record holding its entries as
//! well ([`crate::talk::compact`]); under no budget only on a pass that also moves a cut change.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use sha2::{Digest as _, Sha256};

use crate::change::{Chain, ChangeRecord, ChangeState, HeldChain, RECORD_FILE, RECORD_IDENTITY};
use crate::git::Git;
use crate::names::{CHANGES, INTENT, LANDED, LANDED_INTENT, REQUESTS, TALK};
use crate::repo::Repo;
use crate::signing::Signer;

pub const INDEX_PREFIX: &str = crate::names::LANDED_INDEX;
/// The default ref-growth budget: none, so every change retention cut moves into its
/// shard, the refs the remote holds are those of the retention window, and no change is cut
/// before the window ends.
pub const DEFAULT_BUDGET: u64 = 0;

/// The most names one compaction push moves, so the host's judgement of it stays bounded.
pub const PUSH_MAX: usize = 4096;
/// The name × remote-ref matches one compaction push may cost its git client (a
/// lowered budget put six runners on one push of 4,096 names against 60,000 remote refs; each git
/// client ran a full core until the push bound stopped it, and no name moved). Git matches each
/// explicit name, and each lease, against every ref the remote lists, about 1 µs a match; the push
/// holds one lease, its shard's, so n names cost about 1 µs × n × the remote's refs.
const PUSH_PAIRS: usize = 2_000_000;
/// The fewest names a compaction push moves, however many refs the remote holds.
const PUSH_MIN: usize = 16;
/// The time a compaction push aims at. A host that forwards each push upstream,
/// on a busy box, spent about 9 s a push and 0.5–0.7 s a name at 59,000 refs, far from the bench
/// model behind [`PUSH_PAIRS`]; a constant cannot know the topology or the load, and the times of
/// the last pushes can ([`sized`]).
const TARGET: std::time::Duration = std::time::Duration::from_secs(15);
/// The pushes a store keeps the names and time of, to part a push's fixed cost from
/// its cost a name.
const KEPT: usize = 4;
/// The names a store's first compaction push moves, before it has timed one.
const FIRST: usize = 4;
/// G695: how long a count of the remote's bay refs under the budget stands at most, so a pass
/// lists them at most this often while the remote stays under it ([`counted`]).
const COUNTED_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
/// (Seen 2026-11-26: a push timed at another hour's load, 21.5 s, kept
/// one runner's batches at one to four names until three more pushes replaced it): how long a
/// push's time stands in the fit ([`pushes`]).
const PUSH_STANDS: std::time::Duration = std::time::Duration::from_secs(3600);
/// (Seen 2026-11-27: a hosted remote listed a chain ref it could not lock,
/// "cannot lock ref '<name>': unable to resolve reference", and one runner pushed the same atomic
/// compaction 85 times in 5 h, so no other name of its shard moved): how long a name the host
/// refused to lock stays out of this store's compaction pushes ([`refused`]).
const REFUSED_STANDS: std::time::Duration = std::time::Duration::from_hours(24);
/// (Seen 2026-11-28: 357 compaction pushes in 3 h on two runners moved
/// 574 names, 1.6 a push): how long after its last push a store waits for the shards it owns to
/// fill a batch before it pushes what it holds.
const HOLD: std::time::Duration = std::time::Duration::from_mins(10);
/// The namespaces whose markers are compacted: an entry is the target the marker names.
const MARKERS: [&str; 3] = [LANDED, INTENT, LANDED_INTENT];
/// G921: the namespaces whose refs are compacted with their record, each with the file its
/// target's tree holds the record in. G1034: a closed talk's record also holds each of its entries
/// ([`crate::talk::compact`]).
const RECORDS: [(&str, &str); 3] = [
    (CHANGES, RECORD_FILE),
    (REQUESTS, "request.json"),
    (TALK, crate::talk::TALK_FILE),
];
/// The file of a record entry that holds the target of its ref.
pub const TARGET_FILE: &str = "target";
/// The file of a record entry that holds its step log ([`logs`]).
pub const LOG_FILE: &str = "log";

/// Whether `name` is in a compacted namespace.
#[must_use]
pub fn compactable(name: &str) -> bool {
    MARKERS.iter().any(|prefix| name.starts_with(prefix)) || record_file(name).is_some()
}

/// The record file a compacted chain or request keeps beside its target, as its target's tree
/// holds it; `None` for a marker.
#[must_use]
pub fn record_file(name: &str) -> Option<&'static str> {
    RECORDS
        .iter()
        .find(|(prefix, _)| name.starts_with(prefix))
        .map(|(_, file)| *file)
}

/// The shard of `name`: the first byte of sha256(name).
#[must_use]
pub fn shard(name: &str) -> u8 {
    Sha256::digest(name.as_bytes())[0]
}

/// `refs/bay/landed-index/<shard>` for `name`.
#[must_use]
pub fn index_ref(name: &str) -> String {
    format!("{INDEX_PREFIX}{}", shard(name))
}

/// G923: the tree path that records `name`, `<hh>/<name>`: hh the second byte of sha256(name)
/// in hex, and `/` written `%2F` (no bay ref name holds `%`).
#[must_use]
pub fn path(name: &str) -> String {
    format!("{:02x}/{}", Sha256::digest(name.as_bytes())[1], flat(name))
}

/// The path a shard written before two levels records `name` at.
fn flat(name: &str) -> String {
    name.replace('/', "%2F")
}

/// The name an entry at `path` records, at its [`path`] or flat; `None` for a path of neither.
#[must_use]
pub fn name_of(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?.replace("%2F", "/");
    (path == flat(&name) || path == self::path(&name)).then_some(name)
}

/// The name whose target the blob at `path` holds: a marker's entry, flat or at its path, or a
/// record's `target` file.
fn target_of(path: &str) -> Option<String> {
    if let Some(entry) = path
        .strip_suffix(TARGET_FILE)
        .and_then(|entry| entry.strip_suffix('/'))
        .filter(|entry| entry.contains('/'))
    {
        return name_of(entry).filter(|name| record_file(name).is_some());
    }
    name_of(path).filter(|name| record_file(name).is_none())
}

/// The type, object and path of each entry of an `ls-tree` listing.
fn listing(listed: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    listed.lines().filter_map(|line| {
        let (entry, path) = line.split_once('\t')?;
        let mut fields = entry.split_whitespace().skip(1);
        Some((fields.next()?, fields.next()?, path))
    })
}

/// Whether `text` is a full object id (40 or 64 lower-case hex).
#[must_use]
pub fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The target the shard commit `index` records for `name`, or `None` when it records none.
///
/// # Errors
///
/// A git fault, or a record that is not an object id: unknown is never "absent".
pub fn recorded_at(git: &Git, index: &str, name: &str) -> Result<Option<String>, String> {
    Ok(recorded_in(git, index, &[name.to_owned()])?.remove(name))
}

/// G1066: the commit of the shard history at `index` that last wrote the entry of `name`, in
/// either layout: when `name` moved there, which a later move into the shard leaves as it is.
/// `None` when no commit of that history wrote it.
///
/// # Errors
///
/// A git fault.
pub fn written_at(git: &Git, index: &str, name: &str) -> Result<Option<String>, String> {
    let written = git
        .run(&[
            "log",
            "-1",
            "--format=%H",
            index,
            "--",
            &flat(name),
            &path(name),
        ])
        .map_err(|error| error.message())?;
    let written = written.trim();
    Ok(is_object_id(written).then(|| written.to_owned()))
}

/// The target the shard commit `index` records for each of `names`, all of its shard, in either
/// layout: one `ls-tree` and one batch read.
fn recorded_in(
    git: &Git,
    index: &str,
    names: &[String],
) -> Result<HashMap<String, String>, String> {
    let mut args = vec![
        "ls-tree".to_owned(),
        "-r".to_owned(),
        index.to_owned(),
        "--".to_owned(),
    ];
    for name in names {
        args.extend([flat(name), path(name)]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let listed = git.run(&args).map_err(|error| error.message())?;
    let wanted: HashSet<&str> = names.iter().map(String::as_str).collect();
    let found: Vec<(String, String)> = listing(&listed)
        .filter(|(kind, _, _)| *kind == "blob")
        .filter_map(|(_, blob, path)| {
            let name = target_of(path)?;
            wanted
                .contains(name.as_str())
                .then(|| (name, blob.to_owned()))
        })
        .collect();
    let blobs: Vec<String> = found.iter().map(|(_, blob)| blob.clone()).collect();
    let targets = read_blobs(git, &blobs)?;
    found
        .into_iter()
        .map(|(name, blob)| match targets.get(&blob) {
            Some(target) => Ok((name, target.clone())),
            None => Err(format!("the shard index record of {name} cannot be read")),
        })
        .collect()
}

/// The target this repository's copy of the shard index records for `name`.
///
/// # Errors
///
/// A git fault, or a malformed record.
pub fn recorded(git: &Git, name: &str) -> Result<Option<String>, String> {
    match git
        .ref_target(&index_ref(name))
        .map_err(|error| error.message())?
    {
        Some(index) => recorded_at(git, &index, name),
        None => Ok(None),
    }
}

/// What this repository's copy of the shard indexes records for each of `names`: one listing of
/// the tips of the shards that would hold any of them (G1098), and one `ls-tree` per shard.
///
/// # Errors
///
/// A git fault reading the shards, or a malformed record.
pub(crate) fn recorded_all<'a>(
    git: &Git,
    names: impl Iterator<Item = &'a str>,
) -> Result<HashMap<String, String>, String> {
    let mut wanted: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in names {
        wanted
            .entry(index_ref(name))
            .or_default()
            .push(name.to_owned());
    }
    let indexes: Vec<&str> = wanted.keys().map(String::as_str).collect();
    let tips = git.ref_targets(&indexes).map_err(|error| error.message())?;
    let mut found = HashMap::new();
    for (index, names) in &wanted {
        let Some(tip) = tips.get(index) else {
            continue;
        };
        found.extend(recorded_in(git, tip, names)?);
    }
    Ok(found)
}

/// G921: the record of change `id` the shard commit `index` keeps, once its chain moved there.
///
/// # Errors
///
/// A git fault, or a record that does not parse.
pub fn kept_at(git: &Git, index: &str, id: &str) -> Result<Option<ChangeRecord>, String> {
    let at = path(&format!("{CHANGES}{id}"));
    let listed = git
        .run(&["ls-tree", index, "--", &at])
        .map_err(|error| error.message())?;
    let Some((_, tree, _)) = listing(&listed).find(|(kind, _, _)| *kind == "tree") else {
        return Ok(None);
    };
    Chain::new(git)
        .record_at(tree)
        .map(Some)
        .map_err(|error| error.message())
}

/// The record of change `id` this repository's copy of its chain's shard keeps ([`kept_at`]).
///
/// # Errors
///
/// A git fault, or a record that does not parse.
pub fn kept(git: &Git, id: &str) -> Result<Option<ChangeRecord>, String> {
    match git
        .ref_target(&index_ref(&format!("{CHANGES}{id}")))
        .map_err(|error| error.message())?
    {
        Some(index) => kept_at(git, &index, id),
        None => Ok(None),
    }
}

/// G1066: change `id`'s chain as this repository's copy of its shard keeps it once it moved
/// there ([`kept_chain`]).
pub struct KeptChain {
    /// The shard commit that keeps it.
    pub index: String,
    /// The head the chain had when it moved. The shard names it and holds none of the chain's
    /// commits, so a store may have pruned it since.
    pub head: String,
    /// The record at that head.
    pub record: ChangeRecord,
}

/// G1066: change `id`'s chain as this repository's copy of its shard keeps it; `None` when the
/// shard keeps no chain of that id.
///
/// # Errors
///
/// A git fault, or a record that does not parse.
pub fn kept_chain(git: &Git, id: &str) -> Result<Option<KeptChain>, String> {
    let name = format!("{CHANGES}{id}");
    let Some(index) = git
        .ref_target(&index_ref(&name))
        .map_err(|error| error.message())?
    else {
        return Ok(None);
    };
    let Some(head) = recorded_at(git, &index, &name)? else {
        return Ok(None);
    };
    let Some(record) = kept_at(git, &index, id)?.filter(|record| record.id == id) else {
        return Ok(None);
    };
    Ok(Some(KeptChain {
        index,
        head,
        record,
    }))
}

/// G921: the record of change `id` the remote's shard keeps, once its chain moved there: one
/// `ls-remote` of the shard and, only when the remote holds it, one fetch of it.
///
/// # Errors
///
/// The remote cannot be read, or the record does not parse.
pub fn remote_kept(repo: &Repo, id: &str) -> Result<Option<ChangeRecord>, String> {
    let index = index_ref(&format!("{CHANGES}{id}"));
    let listed = repo
        .git
        .run(&["ls-remote", repo.remote(), &index])
        .map_err(|error| error.message())?;
    if !listed
        .lines()
        .any(|line| line.split_once('\t').is_some_and(|(_, name)| name == index))
    {
        return Ok(None);
    }
    fetch_indexes(repo, std::slice::from_ref(&index))?;
    kept(&repo.git, id)
}

/// The refspec [`fetch`] fetches: every shard index ref.
#[must_use]
pub fn refspec() -> String {
    format!("+{INDEX_PREFIX}*:{INDEX_PREFIX}*")
}

/// Brings in the remote's shard indexes, unless [`Repo::prefetch`] just did (G733). A remote that
/// cannot be read is an error.
///
/// # Errors
///
/// The fetch fails.
pub fn fetch(repo: &Repo) -> Result<(), String> {
    let refspec = refspec();
    if repo.take_prefetched(&refspec) {
        return Ok(());
    }
    repo.git
        .run(&["fetch", "-q", "--no-tags", repo.remote(), &refspec])
        .map(|_| ())
        .map_err(|error| error.message())
}

/// Brings in the remote's shard indexes `indexes`, in one fetch.
fn fetch_indexes(repo: &Repo, indexes: &[String]) -> Result<(), String> {
    let refspecs: Vec<String> = indexes
        .iter()
        .map(|index| format!("+{index}:{index}"))
        .collect();
    let mut args = vec!["fetch", "-q", "--no-tags", repo.remote()];
    args.extend(refspecs.iter().map(String::as_str));
    repo.git
        .run(&args)
        .map(|_| ())
        .map_err(|error| error.message())
}

/// The remote's marker `name`: the ref's target, or else the target its shard records, read by
/// one `ls-remote` of the ref and its shard and, only when the shard exists, one fetch of it.
///
/// # Errors
///
/// The remote cannot be read, or the shard holds a malformed record.
pub fn remote_marker(repo: &Repo, name: &str) -> Result<Option<String>, String> {
    let index = index_ref(name);
    let mut args = vec!["ls-remote", repo.remote(), name];
    if compactable(name) {
        args.push(&index);
    }
    let listed = repo.git.run(&args).map_err(|error| error.message())?;
    let target = |wanted: &str| {
        listed.lines().find_map(|line| {
            let (oid, listed_name) = line.split_once('\t')?;
            (listed_name == wanted).then(|| oid.to_owned())
        })
    };
    if let Some(oid) = target(name) {
        return Ok(Some(oid));
    }
    if target(&index).is_none() {
        return Ok(None);
    }
    fetch_indexes(repo, std::slice::from_ref(&index))?;
    recorded(&repo.git, name)
}

/// The record each of `blobs` holds, by one `cat-file --batch`: a blob that is not a record
/// (one object id and a newline) is an error, as is one that is missing.
///
/// # Errors
///
/// A git fault, a missing blob, or a blob that is not a record.
pub fn read_blobs(git: &Git, blobs: &[String]) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    if blobs.is_empty() {
        return Ok(out);
    }
    let input = blobs.join("\n") + "\n";
    let read = git
        .run_bytes(&["cat-file", "--batch"], &[], Some(input.as_bytes()))
        .map_err(|error| error.message())?;
    let mut rest = read.as_slice();
    for blob in blobs {
        let malformed = || format!("the shard index blob {blob} is not a record");
        let end = rest
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or_else(malformed)?;
        let header = String::from_utf8_lossy(&rest[..end]).into_owned();
        let fields: Vec<&str> = header.split(' ').collect();
        let [oid, "blob", size] = fields.as_slice() else {
            return Err(malformed());
        };
        let size: usize = size.parse().map_err(|_| malformed())?;
        let body = rest.get(end + 1..end + 1 + size).ok_or_else(malformed)?;
        let text = std::str::from_utf8(body).map_err(|_| malformed())?;
        let target = text.strip_suffix('\n').ok_or_else(malformed)?;
        if *oid != blob.as_str() || !is_object_id(target) {
            return Err(malformed());
        }
        out.insert(blob.clone(), target.to_owned());
        rest = rest.get(end + 2 + size..).unwrap_or_default();
    }
    Ok(out)
}

/// G921: the step log a record of each of `targets` keeps: its commit's committer time and
/// subject, `<unix time> <subject>` and a newline. A cut chain holds one step, its cut, and a request
/// is one. One batch read.
///
/// # Errors
///
/// A git fault, or a target that is not a commit.
pub fn logs(git: &Git, targets: &[String]) -> Result<HashMap<String, String>, String> {
    let read = git.objects(targets).map_err(|error| error.message())?;
    targets
        .iter()
        .zip(read)
        .map(|(target, commit)| {
            let unreadable = || format!("{target} is not a commit");
            let text =
                String::from_utf8(commit.ok_or_else(unreadable)?).map_err(|_| unreadable())?;
            let (header, message) = text.split_once("\n\n").unwrap_or((text.as_str(), ""));
            let time = header
                .lines()
                .find_map(|line| line.strip_prefix("committer "))
                .and_then(|committer| committer.rsplit(' ').nth(1))
                .ok_or_else(unreadable)?;
            let subject = message.lines().next().unwrap_or_default();
            Ok((target.clone(), format!("{time} {subject}\n")))
        })
        .collect()
}

/// Whether `record` ended its change and retention cut its chain, so its refs move: it
/// landed, or (G1173) it ended unlanded ([`ends_unlanded`]).
pub(crate) fn moves(record: &ChangeRecord) -> bool {
    record.retention_cut && (record.state == ChangeState::Landed || ends_unlanded(record.state))
}

/// G1173 (seen 2026-12-13: 19 changes that ended with no effect held their refs on one
/// remote for weeks, as no retention cut took them): whether `state` ends a change with no landing
/// that retention cuts, abandoned or with no effect (G213). Its claim moves with it, once the
/// commit the claim names is its own.
const fn ends_unlanded(state: ChangeState) -> bool {
    matches!(state, ChangeState::Abandoned | ChangeState::NoEffect)
}

/// The refs the change `id` of `record` leaves that move once retention cut it: its chain and its
/// latest request, a landed change's marker, claim and landed claim, and (G1110, G1173) the claim
/// of a change that ended unlanded.
fn names_of(id: &str, record: &ChangeRecord) -> Vec<String> {
    let mut names = vec![format!("{CHANGES}{id}"), format!("{REQUESTS}{id}")];
    match (&record.state, &record.claim) {
        (ChangeState::Landed, claim) => {
            names.push(format!("{LANDED}{id}"));
            if let Some(claim) = claim {
                names.extend([claim.intent_ref(), claim.landed_ref()]);
            }
        }
        (state, Some(claim)) if ends_unlanded(*state) => names.push(claim.intent_ref()),
        _ => {}
    }
    names
}

/// G1034: the closed talks past their window, which move with the cut changes. A read of the
/// talks that fails moves no talk and says why, and the cut changes move all the same.
fn movable_talks(
    repo: &Repo,
    remote: &HashMap<String, String>,
) -> (Vec<(String, String)>, Option<String>) {
    match crate::talk::compact::movable(
        repo,
        remote,
        crate::talk::standing::reader_now(),
        state_file(repo, crate::talk::compact::SEEN_FILE).as_deref(),
    ) {
        Ok(talks) => (talks, None),
        Err(error) => (Vec::new(), Some(format!("no talk moved: {error}"))),
    }
}

/// The refs of the changes in `cut` the remote lists that may move now by the listing alone: a
/// chain only once the remote holds no other ref of its change, and only at the head its record
/// was read at (a chain that moved on since waits for a pass that reads it again). An
/// upper bound of [`candidates`], read before this store reads its shards.
fn listed_movable(cut: &[&HeldChain], remote: &HashMap<String, String>) -> Vec<String> {
    let mut names = Vec::new();
    for held in cut {
        let chain = format!("{CHANGES}{}", held.id);
        if remote.get(&chain).is_some_and(|head| *head != held.head) {
            continue;
        }
        let refs = names_of(&held.id, &held.record);
        // G1110, G1173: the chain of a change that ended unlanded does not wait here on its claim,
        // which may be another change's (a start that lost the race for a generation names it in
        // its record): [`candidates`] holds the chain back while the claim it holds moves, or
        // cannot be read.
        let rest = refs.iter().any(|name| {
            *name != chain
                && remote.contains_key(name)
                && !(ends_unlanded(held.record.state) && name.starts_with(INTENT))
        });
        names.extend(
            refs.into_iter()
                .filter(|name| remote.contains_key(name) && !(rest && *name == chain)),
        );
    }
    names
}

/// The refs of the changes in `cut` the remote still holds and may move now, with their targets:
/// a chain or a request only at a target this store holds (`stored`), whose record it writes,
/// and a landed change's claim only once its landed claim, which names the publication and so the
/// change once the claim's own commit is gone, is on the remote or recorded in its shard, as the
/// host judges it. G1110: an abandoned change's claim moves when the commit the remote's claim
/// names is its change's (a start that lost the race for a generation names it in its record and
/// does not hold it); G1112: while this store cannot read that commit, the claim waits, and so
/// does each chain that names it. G1173: so does the claim of a change with no effect, and that of
/// a landed change whose landed claim is neither on the remote nor in its shard. A chain moves
/// last, once the remote holds no other ref of its change but a claim its change does not hold: a
/// store reads a change from its chain, so a ref left after its chain moved moves apart from it
/// ([`Strays`]).
fn candidates(
    git: &Git,
    cut: &[&HeldChain],
    remote: &HashMap<String, String>,
    stored: &HashSet<String>,
) -> Result<Vec<(String, String)>, String> {
    // Two changes that ended unlanded may name one claim: the one that holds it and one that lost
    // it. Each is listed with the claim it names, and whether it ended unlanded.
    let holders: Vec<(String, &str, bool)> = cut
        .iter()
        .filter_map(|held| {
            let claim = held.record.claim.as_ref()?.intent_ref();
            let ended = ends_unlanded(held.record.state);
            (ended || held.record.state == ChangeState::Landed).then_some((
                claim,
                held.id.as_str(),
                ended,
            ))
        })
        .collect();
    let unlanded_claims: HashSet<&str> = holders
        .iter()
        .filter(|(_, _, ended)| *ended)
        .map(|(claim, _, _)| claim.as_str())
        .collect();
    let mut names = Vec::new();
    let mut claims = Vec::new();
    let mut by_commit = Vec::new();
    for name in listed_movable(cut, remote) {
        let Some(target) = remote.get(&name) else {
            continue;
        };
        if record_file(&name).is_some() && !stored.contains(target) {
            continue;
        }
        if unlanded_claims.contains(name.as_str()) {
            by_commit.push((name.clone(), target.clone()));
            continue;
        }
        match name.strip_prefix(INTENT) {
            Some(claim) if !remote.contains_key(&format!("{LANDED_INTENT}{claim}")) => {
                claims.push((
                    name.clone(),
                    target.clone(),
                    format!("{LANDED_INTENT}{claim}"),
                ));
            }
            _ => names.push((name, target.clone())),
        }
    }
    let recorded = recorded_all(git, claims.iter().map(|(_, _, landed)| landed.as_str()))?;
    for (claim, target, landed) in claims {
        if recorded.contains_key(&landed) {
            names.push((claim, target));
        } else if holders.iter().any(|(named, _, _)| *named == claim) {
            // G1173 (seen 2026-12-13: on one remote 159 cut chains of landed changes
            // waited on claims whose landed claims a push before G1069 lost): it moves as the
            // claim of a change that ended unlanded does.
            by_commit.push((claim, target));
        }
    }
    let targets: Vec<&str> = by_commit
        .iter()
        .map(|(_, target)| target.as_str())
        .collect();
    let records = Chain::new(git)
        .records_at(&targets)
        .map_err(|error| error.message())?;
    // G1110: the chain of a change whose claim moves now waits for a later pass. G1112: so does
    // the chain of each change that names a claim whose commit this store cannot read.
    let mut waiting = HashSet::new();
    for ((claim, target), record) in by_commit.into_iter().zip(records) {
        let Some(record) = record else {
            waiting.extend(
                holders
                    .iter()
                    .filter(|(named, _, _)| *named == claim)
                    .map(|(_, id, _)| format!("{CHANGES}{id}")),
            );
            continue;
        };
        if holders
            .iter()
            .any(|(named, id, _)| *named == claim && *id == record.id)
        {
            waiting.insert(format!("{CHANGES}{}", record.id));
            names.push((claim, target));
        }
    }
    names.retain(|(name, _)| !waiting.contains(name));
    Ok(names)
}

/// A claim the remote lists with no landed claim, its target, and the change the commit it names
/// records: none while this store holds no such commit (G1112).
type Unlanded = (String, String, Option<String>);

/// G1110 (seen 2026-12-10: one remote held 739 claims of abandoned changes whose
/// chains had moved into their shards, half its intent claims, and more each day, as a claim
/// moved only with a landed claim): the claims the remote lists with no landed claim and that no
/// change of `chains` holds, each with its target and the change the commit it names records,
/// where the remote no longer lists that change's chain; G1112: and each whose commit this store
/// does not hold, which [`fetch_claims`] brings in. An upper bound of [`orphaned`], read before
/// this store reads its shards; one `cat-file --batch`.
fn unlanded_claims(
    git: &Git,
    chains: &[HeldChain],
    remote: &HashMap<String, String>,
) -> Result<Vec<Unlanded>, String> {
    let held: HashSet<String> = chains
        .iter()
        .filter_map(|held| Some(held.record.claim.as_ref()?.intent_ref()))
        .collect();
    let claims: Vec<(&String, &String)> = remote
        .iter()
        .filter(|(name, _)| {
            name.strip_prefix(INTENT).is_some_and(|claim| {
                !held.contains(*name) && !remote.contains_key(&format!("{LANDED_INTENT}{claim}"))
            })
        })
        .collect();
    let targets: Vec<&str> = claims.iter().map(|(_, target)| target.as_str()).collect();
    let records = Chain::new(git)
        .records_at(&targets)
        .map_err(|error| error.message())?;
    Ok(claims
        .into_iter()
        .zip(records)
        .filter_map(|((name, target), record)| match record {
            Some(record) => (!remote.contains_key(&format!("{CHANGES}{}", record.id)))
                .then(|| (name.clone(), target.clone(), Some(record.id))),
            None => Some((name.clone(), target.clone(), None)),
        })
        .collect())
}

/// G1112: brings in, by one fetch that writes no ref, the commits the claims this pass may move
/// name on the remote (`remote`) where this store holds none: the claim of each change of `cut`
/// that ended unlanded (G1173: or landed, its landed claim not on the remote), and each claim of
/// `unlanded` whose commit it could not read. A cut chain links no commit
/// its claim names, so a store that first read an abandoned change after its cut, or that let
/// those commits go, could not tell the claim its change's own: the chain moved first and the claim
/// stayed (g925, a dev run). A fetch that fails leaves those claims unread, says why, and a later
/// pass tries again.
///
/// # Errors
///
/// A git fault reading this store.
fn fetch_claims(
    repo: &Repo,
    (cut, unlanded): (&[&HeldChain], &[Unlanded]),
    remote: &HashMap<String, String>,
) -> Result<(), String> {
    let claims: BTreeSet<String> = cut
        .iter()
        .filter_map(|held| {
            let claim = held.record.claim.as_ref()?;
            // G1173: and a landed change's whose landed claim the remote does not list.
            let lost = held.record.state == ChangeState::Landed
                && !remote.contains_key(&claim.landed_ref());
            (ends_unlanded(held.record.state) || lost).then(|| claim.intent_ref())
        })
        .chain(
            unlanded
                .iter()
                .filter(|(_, _, id)| id.is_none())
                .map(|(name, _, _)| name.clone()),
        )
        .collect();
    let listed: Vec<(&str, String)> = claims
        .iter()
        .filter_map(|name| Some((name.as_str(), remote.get(name)?.clone())))
        .collect();
    let targets: Vec<String> = listed.iter().map(|(_, target)| target.clone()).collect();
    let held = repo
        .git
        .object_ids(&targets)
        .map_err(|error| error.message())?;
    let lacking: Vec<&str> = listed
        .iter()
        .zip(held)
        .filter(|(_, held)| held.is_none())
        .map(|((name, _), _)| *name)
        .collect();
    if lacking.is_empty() {
        return Ok(());
    }
    let mut args = vec!["fetch", "-q", "--no-tags", "--refmap=", repo.remote()];
    args.extend(&lacking);
    if let Err(error) = repo.git.run(&args) {
        let why = error.message();
        let why = why.lines().map(str::trim).collect::<Vec<_>>().join("; ");
        crate::stderr_line!(
            "bay runner: the commits of {} claims could not be fetched, and they wait: {why}",
            lacking.len()
        );
    }
    Ok(())
}

/// G1112: the claims of `unlanded` ([`unlanded_claims`]) once this store read what
/// [`fetch_claims`] brought in, each with the change its commit records, where the remote no
/// longer lists that change's chain; one whose commit this store still does not hold waits for a
/// later pass. One `cat-file --batch`.
fn read_unlanded(
    git: &Git,
    unlanded: Vec<Unlanded>,
    remote: &HashMap<String, String>,
) -> Result<Vec<(String, String, String)>, String> {
    let unread: Vec<&str> = unlanded
        .iter()
        .filter(|(_, _, id)| id.is_none())
        .map(|(_, target, _)| target.as_str())
        .collect();
    let mut records = Chain::new(git)
        .records_at(&unread)
        .map_err(|error| error.message())?
        .into_iter();
    Ok(unlanded
        .into_iter()
        .filter_map(|(name, target, id)| {
            let id = match id {
                Some(id) => id,
                None => records.next().flatten()?.id,
            };
            (!remote.contains_key(&format!("{CHANGES}{id}"))).then_some((name, target, id))
        })
        .collect())
}

/// G1110: the claims of `unlanded` ([`read_unlanded`]) that may move now, with their targets:
/// each whose change this store's copy of its chain's shard keeps as ended unlanded (G1173),
/// cut by retention and holding that claim, as the host judges it (`crate::hook`). Its chain moved
/// before it, so no pass of its change moves it ([`candidates`]). One listing of the shard tips and
/// two batch reads.
fn orphaned(
    git: &Git,
    unlanded: &[(String, String, String)],
) -> Result<Vec<(String, String)>, String> {
    let ids: Vec<&str> = unlanded.iter().map(|(_, _, id)| id.as_str()).collect();
    let records = kept_records(git, &ids)?;
    Ok(unlanded
        .iter()
        .zip(records)
        .filter_map(|((claim, target, id), record)| {
            let record = record?;
            let holds = record
                .claim
                .as_ref()
                .is_some_and(|held| held.intent_ref() == *claim);
            (record.id == *id && ends_unlanded(record.state) && record.retention_cut && holds)
                .then(|| (claim.clone(), target.clone()))
        })
        .collect())
}

/// The record of each change of `ids` this store's copy of its chain's shard keeps (G921), none
/// where it keeps none: one listing of the shard tips and two batch reads.
///
/// # Errors
///
/// A git fault, or a record that does not parse.
pub(crate) fn kept_records(git: &Git, ids: &[&str]) -> Result<Vec<Option<ChangeRecord>>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let chains: Vec<String> = ids.iter().map(|id| format!("{CHANGES}{id}")).collect();
    let indexes: Vec<String> = chains.iter().map(|chain| index_ref(chain)).collect();
    let listed: Vec<&str> = indexes.iter().map(String::as_str).collect();
    let tips = git.ref_targets(&listed).map_err(|error| error.message())?;
    let entries: Vec<Option<String>> = chains
        .iter()
        .zip(&indexes)
        .map(|(chain, index)| Some(format!("{}:{}", tips.get(index)?, path(chain))))
        .collect();
    let wanted: Vec<String> = entries.iter().flatten().cloned().collect();
    let mut trees = git
        .object_ids(&wanted)
        .map_err(|error| error.message())?
        .into_iter();
    let trees: Vec<Option<String>> = entries
        .iter()
        .map(|entry| entry.as_ref().and_then(|_| trees.next().flatten()))
        .collect();
    let heads: Vec<&str> = trees.iter().flatten().map(String::as_str).collect();
    let mut records = Chain::new(git)
        .records_at(&heads)
        .map_err(|error| error.message())?
        .into_iter();
    Ok(trees
        .iter()
        .map(|tree| tree.as_ref().and_then(|_| records.next().flatten()))
        .collect())
}

/// G1114: what the remote lists that no cut chain this store holds moves: the claims of
/// [`unlanded_claims`], the requests and markers of [`loose`], and (G1117) the landed claims and
/// claims of [`landed_claims`].
struct Strays {
    unlanded: Vec<Unlanded>,
    loose: Vec<(String, String)>,
    landed: Vec<Claimed>,
}

/// [`Strays`] by the listing `remote` alone, read before this store reads its shards.
fn strays(
    git: &Git,
    chains: &[HeldChain],
    remote: &HashMap<String, String>,
) -> Result<Strays, String> {
    Ok(Strays {
        unlanded: unlanded_claims(git, chains, remote)?,
        loose: loose(chains, remote),
        landed: landed_claims(git, chains, remote)?,
    })
}

impl Strays {
    fn is_empty(&self) -> bool {
        self.unlanded.is_empty() && self.loose.is_empty() && self.landed.is_empty()
    }

    /// Their names: an upper bound of what [`Self::movable`] moves.
    fn names(&self) -> impl Iterator<Item = &String> {
        let claims = self.unlanded.iter().map(|(name, _, _)| name);
        let landed = self.landed.iter().map(|(name, _, _)| name);
        claims
            .chain(self.loose.iter().map(|(name, _)| name))
            .chain(landed)
    }

    /// Those that may move now, with their targets, once this store read its shards and the
    /// commits [`fetch_claims`] brought in: the claims of [`orphaned`], and the names of
    /// [`loose_movable`] and of [`landed_movable`].
    fn movable(
        self,
        git: &Git,
        remote: &HashMap<String, String>,
    ) -> Result<Vec<(String, String)>, String> {
        let unlanded = read_unlanded(git, self.unlanded, remote)?;
        let mut movable = orphaned(git, &unlanded)?;
        movable.extend(loose_movable(git, self.loose)?);
        movable.extend(landed_movable(git, self.landed, remote)?);
        Ok(movable)
    }
}

/// G1114 (seen 2026-12-10: one remote listed 6 markers and 5 requests of changes whose
/// chains had moved into their shards, each at the target its shard records, and no pass moved
/// them): the requests and markers `remote` lists, with their targets, of changes whose chain it
/// no longer lists and none of `chains` is. A change's refs move with its cut chain
/// ([`candidates`]), and no store holds that chain once it moved, so a ref listed again after
/// that stayed. An upper bound of [`loose_movable`], read from the listing alone.
fn loose(chains: &[HeldChain], remote: &HashMap<String, String>) -> Vec<(String, String)> {
    let held: HashSet<&str> = chains.iter().map(|held| held.id.as_str()).collect();
    let mut loose: Vec<(String, String)> = remote
        .iter()
        .filter(|(name, _)| {
            change_of(name).is_some_and(|id| {
                !held.contains(id) && !remote.contains_key(&format!("{CHANGES}{id}"))
            })
        })
        .map(|(name, target)| (name.clone(), target.clone()))
        .collect();
    loose.sort();
    loose
}

/// G1114: the change whose request or marker `name` is.
fn change_of(name: &str) -> Option<&str> {
    name.strip_prefix(REQUESTS)
        .or_else(|| name.strip_prefix(LANDED))
}

/// G1114: the names of `loose` ([`loose`]) that may move now, as the host judges them
/// (`crate::hook`): each its shard records at the target the remote lists, so the push only
/// deletes it (G966), of a change this store's copy of its chain's shard keeps as ended and cut by
/// retention, and landed for a marker.
fn loose_movable(git: &Git, loose: Vec<(String, String)>) -> Result<Vec<(String, String)>, String> {
    if loose.is_empty() {
        return Ok(Vec::new());
    }
    let recorded = recorded_all(git, loose.iter().map(|(name, _)| name.as_str()))?;
    let loose: Vec<(String, String)> = loose
        .into_iter()
        .filter(|(name, target)| recorded.get(name) == Some(target))
        .collect();
    let ids: Vec<&str> = loose
        .iter()
        .filter_map(|(name, _)| change_of(name))
        .collect();
    let records = kept_records(git, &ids)?;
    Ok(loose
        .iter()
        .zip(ids.iter().zip(records))
        .filter_map(|((name, target), (id, record))| {
            let record = record?;
            let landed = name.starts_with(REQUESTS) || record.state == ChangeState::Landed;
            (record.id == *id && moves(&record) && landed).then(|| (name.clone(), target.clone()))
        })
        .collect())
}

/// A claim or a landed claim the remote lists, its target, and the change that held it (G1117).
type Claimed = (String, String, String);

/// G1117 (seen 2026-12-10: one remote listed 6 landed claims and 4 claims of landed
/// changes whose chains had moved into their shards, each at the target its shard records, and no
/// pass moved them): the landed claims and claims of [`landed_of`], read from the listing and the
/// publications this store holds. A change's claims move with its cut chain ([`candidates`]), and
/// no store holds that chain once it moved. A publication this store does not hold waits for a
/// later pass. An upper bound of [`landed_movable`]: one `cat-file --batch-check` and one `log`.
///
/// # Errors
///
/// A git fault reading this store.
fn landed_claims(
    git: &Git,
    chains: &[HeldChain],
    remote: &HashMap<String, String>,
) -> Result<Vec<Claimed>, String> {
    let unheld = unheld_landed(chains, remote);
    let targets: Vec<String> = unheld
        .iter()
        .map(|(_, target)| (*target).to_owned())
        .collect();
    let present = git.object_ids(&targets).map_err(|error| error.message())?;
    let publications: Vec<&str> = targets
        .iter()
        .zip(present)
        .filter(|(_, present)| present.is_some())
        .map(|(target, _)| target.as_str())
        .collect();
    let changes = publication_changes(git, &publications);
    Ok(landed_of(chains, remote, &unheld, &changes))
}

/// G1117: the landed claims `remote` lists whose claim no change of `chains` holds, each as its
/// claim (`<hash>/<generation>`) and its target, in claim order.
fn unheld_landed<'a>(
    chains: &[HeldChain],
    remote: &'a HashMap<String, String>,
) -> Vec<(&'a str, &'a str)> {
    let held: HashSet<String> = chains
        .iter()
        .filter_map(|held| Some(held.record.claim.as_ref()?.intent_ref()))
        .collect();
    let mut unheld: Vec<(&str, &str)> = remote
        .iter()
        .filter_map(|(name, target)| {
            let claim = name.strip_prefix(LANDED_INTENT)?;
            (!held.contains(&format!("{INTENT}{claim}"))).then_some((claim, target.as_str()))
        })
        .collect();
    unheld.sort_unstable();
    unheld
}

/// G1117: of `unheld` ([`unheld_landed`]), each landed claim whose publication names a change
/// (`changes`, by commit) whose chain `remote` does not list and none of `chains` is, with its
/// target and that change, and then its claim with the same change, where the remote lists it.
fn landed_of(
    chains: &[HeldChain],
    remote: &HashMap<String, String>,
    unheld: &[(&str, &str)],
    changes: &HashMap<String, String>,
) -> Vec<Claimed> {
    let ids: HashSet<&str> = chains.iter().map(|held| held.id.as_str()).collect();
    let mut landed = Vec::new();
    for (claim, target) in unheld {
        let Some(id) = changes.get(*target) else {
            continue;
        };
        if ids.contains(id.as_str()) || remote.contains_key(&format!("{CHANGES}{id}")) {
            continue;
        }
        landed.push((
            format!("{LANDED_INTENT}{claim}"),
            (*target).to_owned(),
            id.clone(),
        ));
        let intent = format!("{INTENT}{claim}");
        if let Some(at) = remote.get(&intent) {
            landed.push((intent, at.clone(), id.clone()));
        }
    }
    landed
}

/// G1117: the change the `Change-Id` trailer of each commit of `commits` names, by commit, as the
/// host reads a publication (`crate::hook`): none for a commit with none or with several. One
/// `log`; a read that fails says why and names none, and a later pass reads again.
fn publication_changes(git: &Git, commits: &[&str]) -> HashMap<String, String> {
    if commits.is_empty() {
        return HashMap::new();
    }
    let input = commits.iter().fold(String::new(), |mut out, oid| {
        let _ = writeln!(out, "{oid}");
        out
    });
    let read = git.run_with(
        &[
            "log",
            "--no-walk=unsorted",
            "--stdin",
            "--format=%H%x1f%(trailers:key=Change-Id,valueonly,separator=%x2c)",
        ],
        &[],
        Some(input.as_bytes()),
    );
    match read {
        Ok(text) => text
            .lines()
            .filter_map(|line| {
                let (oid, change) = line.split_once('\x1f')?;
                let change = change.trim();
                (!change.is_empty() && !change.contains(','))
                    .then(|| (oid.to_owned(), change.to_owned()))
            })
            .collect(),
        Err(error) => {
            let why = error.message();
            let why = why.lines().map(str::trim).collect::<Vec<_>>().join("; ");
            crate::stderr_line!(
                "bay runner: {} publications of landed claims went unread, and they wait: {why}",
                commits.len()
            );
            HashMap::new()
        }
    }
}

/// G1117: the names of `landed` ([`landed_claims`]) that may move now, with their targets, as the
/// host judges them (`crate::hook`): each its shard records at the target the remote lists, so the
/// push only deletes it (G966), of a change whose marker the remote lists or its shard records,
/// and that this store's copy of its chain's shard keeps as landed, cut by retention and holding
/// the claim.
///
/// # Errors
///
/// A git fault reading the shards, or a malformed record.
fn landed_movable(
    git: &Git,
    landed: Vec<Claimed>,
    remote: &HashMap<String, String>,
) -> Result<Vec<(String, String)>, String> {
    if landed.is_empty() {
        return Ok(Vec::new());
    }
    let markers: Vec<String> = landed
        .iter()
        .map(|(_, _, id)| format!("{LANDED}{id}"))
        .collect();
    let names = landed.iter().map(|(name, _, _)| name.as_str());
    let recorded = recorded_all(git, names.chain(markers.iter().map(String::as_str)))?;
    let landed: Vec<Claimed> = landed
        .into_iter()
        .zip(&markers)
        .filter(|((name, target, _), marker)| {
            recorded.get(name) == Some(target)
                && (remote.contains_key(*marker) || recorded.contains_key(*marker))
        })
        .map(|(claimed, _)| claimed)
        .collect();
    let ids: Vec<&str> = landed.iter().map(|(_, _, id)| id.as_str()).collect();
    let records = kept_records(git, &ids)?;
    Ok(landed
        .iter()
        .zip(records)
        .filter_map(|((name, target, id), record)| {
            let record = record?;
            let claim = name
                .strip_prefix(LANDED_INTENT)
                .map_or_else(|| name.clone(), |claim| format!("{INTENT}{claim}"));
            let holds = record
                .claim
                .as_ref()
                .is_some_and(|held| held.intent_ref() == claim);
            (record.id == *id
                && record.state == ChangeState::Landed
                && record.retention_cut
                && holds)
                .then(|| (name.clone(), target.clone()))
        })
        .collect())
}

/// G921: deletes from this store each of `held` (a ref and its target here) that this store's copy
/// of its shard records: a ref another store moved, which the remote no longer holds and never
/// takes again. A chain here may be older than the cut its shard keeps, and goes all the same:
/// the record kept there answers for its change. One `ls-tree` per shard and one transaction;
/// returns how many went.
///
/// # Errors
///
/// A git fault reading the shards, or a malformed record.
pub fn forget(git: &Git, held: &[(String, String)]) -> Result<usize, String> {
    forgotten(git, held).map(|gone| gone.len())
}

/// [`forget`], returning the names that went.
fn forgotten(git: &Git, held: &[(String, String)]) -> Result<HashSet<String>, String> {
    let recorded = recorded_all(git, held.iter().map(|(name, _)| name.as_str()))?;
    let mut deletes = String::new();
    let mut gone = HashSet::new();
    for (name, target) in held {
        if recorded.contains_key(name) {
            let _ = writeln!(deletes, "delete {name} {target}");
            gone.insert(name.clone());
        }
    }
    if !gone.is_empty() {
        git.run_with(&["update-ref", "--stdin"], &[], Some(deletes.as_bytes()))
            .map_err(|error| error.message())?;
    }
    Ok(gone)
}

/// G963 (seen 2026-11-28: two runners of one repository pushed an empty shard commit
/// about every 40 s, 1,366 pushes, each into a shard that already recorded the name it moved): the
/// names of `lacking` (a chain here the remote does not hold, and its target here, each in a
/// shard the remote holds) that the remote's shard records, [`forget`]ed here after one fetch of
/// those shards. Each was compacted, and a compacted name is never created again (`crate::hook`);
/// a sync that pushed it back put it on a host with no bay hook, and the next compaction moved
/// it again.
///
/// # Errors
///
/// The shards cannot be fetched, or [`forget`] fails.
pub fn forget_compacted(
    repo: &Repo,
    lacking: &[(String, String)],
) -> Result<HashSet<String>, String> {
    if lacking.is_empty() {
        return Ok(HashSet::new());
    }
    let indexes: BTreeSet<String> = lacking.iter().map(|(name, _)| index_ref(name)).collect();
    fetch_indexes(repo, &indexes.into_iter().collect::<Vec<_>>())?;
    forgotten(&repo.git, lacking)
}

/// G921: [`forget`]s each of `held` (a chain here and its target) the remote no longer holds,
/// after one fetch of the shards that would record them, made only when there are some: a read
/// that lists the store's changes never reads a shard otherwise.
///
/// # Errors
///
/// The shards cannot be fetched, or [`forget`] fails.
pub fn forget_moved(repo: &Repo, held: &[(String, String)]) -> Result<usize, String> {
    if held.is_empty() {
        return Ok(0);
    }
    let indexes: std::collections::BTreeSet<String> =
        held.iter().map(|(name, _)| index_ref(name)).collect();
    fetch_indexes(repo, &indexes.into_iter().collect::<Vec<_>>())?;
    forget(&repo.git, held)
}

/// The state file whose age says when a read last looked for stale markers ([`forget_markers`]).
const MARKERS_LOOKED: &str = "compaction-markers-looked";
/// The most marker copies one transaction deletes, so no writer waits long for the refs.
const MARKERS_AT_ONCE: usize = 1000;

/// G1356 (seen 2026-12-28: a clone kept 18,217 markers and claims, 16,931 of them gone from the
/// remote; [`forget_moved`] lets a change's chain go, and nothing let its marker and its claims
/// go): once each [`COUNTED_EVERY`], [`forget`]s each marker and claim here that the remote no longer
/// holds and its shard records. One listing of the remote, and a fetch of the shards only when
/// some are stale.
///
/// # Errors
///
/// The refs or the remote cannot be listed, the shards cannot be fetched, or [`forget`] fails.
pub fn forget_markers(repo: &Repo) -> Result<usize, String> {
    // The first read of a clone only starts the clock: it asks the remote no more than it did.
    let first = state_file(repo, MARKERS_LOOKED).is_none_or(|mark| !mark.exists());
    if !due(repo, MARKERS_LOOKED) || first {
        return Ok(0);
    }
    let format = "--format=%(objectname) %(refname)";
    let mut args = vec!["for-each-ref", format, CHANGES];
    args.extend(MARKERS);
    let listed = repo.git.run(&args).map_err(|error| error.message())?;
    let local: Vec<(String, String)> = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(oid, name)| (name.to_owned(), oid.to_owned()))
        .collect();
    if local.iter().all(|(name, _)| name.starts_with(CHANGES)) {
        return Ok(0);
    }
    let stale = stale_markers(&local, &remote_bay_refs(repo)?);
    if stale.is_empty() {
        return Ok(0);
    }
    let indexes: BTreeSet<String> = stale.iter().map(|(name, _)| index_ref(name)).collect();
    fetch_indexes(repo, &indexes.into_iter().collect::<Vec<_>>())?;
    let mut gone = 0;
    for part in stale.chunks(MARKERS_AT_ONCE) {
        gone += forget(&repo.git, part)?;
    }
    Ok(gone)
}

/// The markers and claims of `local` (a ref here and its target) that `remote` lacks while it holds
/// the shard that would record them. A landing marker stays while the chain of its change is
/// here: what counts as live reads the two together ([`crate::overlap::counts_live`]).
fn stale_markers(
    local: &[(String, String)],
    remote: &HashMap<String, String>,
) -> Vec<(String, String)> {
    let chains: HashSet<&str> = local
        .iter()
        .filter_map(|(name, _)| name.strip_prefix(CHANGES))
        .collect();
    local
        .iter()
        .filter(|(name, _)| {
            !name.starts_with(CHANGES)
                && !remote.contains_key(name)
                && remote.contains_key(&index_ref(name))
                && name
                    .strip_prefix(LANDED)
                    .is_none_or(|id| !chains.contains(id))
        })
        .cloned()
        .collect()
}

/// How many names one compaction push moves against a remote that lists `remote_refs` refs:
/// [`PUSH_PAIRS`] over them, from [`PUSH_MIN`] to [`PUSH_MAX`].
#[must_use]
pub fn batch(remote_refs: usize) -> usize {
    (PUSH_PAIRS / remote_refs.max(1)).clamp(PUSH_MIN, PUSH_MAX)
}

/// The names the next compaction push moves, from `pushes`, the names and the time of this
/// store's last compaction pushes, oldest first: [`FIRST`] before any; half
/// the last after a push over twice [`TARGET`]; else as many as the fitted `cost` says take [`TARGET`].
/// A push over the target never grows the next, and one under it at most doubles it, so one push
/// never runs past twice the target. Always at least one, at most [`batch`] of the remote's refs.
#[must_use]
pub fn sized(pushes: &[(usize, std::time::Duration)], remote_refs: usize) -> usize {
    let next = match pushes.last() {
        None => FIRST,
        Some(&(names, took)) if took > TARGET * 2 => names / 2,
        Some(&(names, took)) => {
            let most = if took > TARGET {
                names
            } else {
                names.saturating_mul(2)
            };
            let fit = if let Some((fixed, each)) = cost(pushes) {
                TARGET.saturating_sub(fixed).as_micros() / each.as_micros().max(1)
            } else {
                // One size only: all of its time is charged a name, which is never too many,
                // and a push under the target tries one more name, so the next fit can part them.
                let rate = u128::try_from(names).unwrap_or(u128::MAX) * TARGET.as_millis()
                    / took.as_millis().max(1);
                if took < TARGET {
                    rate.max(u128::try_from(names).unwrap_or(u128::MAX) + 1)
                } else {
                    rate
                }
            };
            usize::try_from(fit).unwrap_or(usize::MAX).min(most)
        }
    };
    next.clamp(1, batch(remote_refs))
}

/// A push's fixed cost and its cost a name, fitted by least squares to `pushes`
/// (names, time): a host that forwards each push upstream spent about 9 s a push whatever its
/// names, so a rate a name charged that cost to every name and shrank each push to one or two.
/// The fixed cost is at most the quickest push, and a name costs at least 1 µs. None when the
/// pushes all moved the same names, which cannot part the two.
fn cost(
    pushes: &[(usize, std::time::Duration)],
) -> Option<(std::time::Duration, std::time::Duration)> {
    let k = i128::try_from(pushes.len()).ok()?;
    let (mut moved, mut spent, mut squares, mut products) = (0i128, 0i128, 0i128, 0i128);
    for &(names, took) in pushes {
        let names = i128::try_from(names).ok()?;
        let micros = i128::try_from(took.as_micros()).ok()?;
        moved += names;
        spent += micros;
        squares += names * names;
        products += names * micros;
    }
    let spread = k * squares - moved * moved;
    if spread <= 0 {
        return None;
    }
    let each = ((k * products - moved * spent) / spread).max(1);
    let quickest = pushes.iter().map(|&(_, took)| took).min()?;
    let fixed = ((spent - each * moved) / k).clamp(0, i128::try_from(quickest.as_micros()).ok()?);
    Some((
        std::time::Duration::from_micros(u64::try_from(fixed).ok()?),
        std::time::Duration::from_micros(u64::try_from(each).ok()?),
    ))
}

/// A compaction push a store timed: the names it moved, how long it took, when it
/// ended, in Unix seconds, and the refs the remote listed then (0 in a line written
/// before it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Timed {
    names: usize,
    took: std::time::Duration,
    ended: u64,
    listed: usize,
}

/// The compaction pushes `record` holds that ended less than [`PUSH_STANDS`] before `now` (Unix
/// seconds), oldest first, one `<names> <ms> <ended> <listed>` line each. A line that does not
/// read, or that names no time it ended, is passed over.
fn pushes(record: &std::path::Path, now: u64) -> Vec<Timed> {
    std::fs::read_to_string(record)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let push = Timed {
                names: fields.next()?.parse().ok()?,
                took: std::time::Duration::from_millis(fields.next()?.parse().ok()?),
                ended: fields.next()?.parse().ok()?,
                listed: fields
                    .next()
                    .and_then(|field| field.parse().ok())
                    .unwrap_or(0),
            };
            (now.saturating_sub(push.ended) < PUSH_STANDS.as_secs()).then_some(push)
        })
        .collect()
}

/// The names and the time of each of `kept`, as [`sized`] reads them.
fn timed(kept: &[Timed]) -> Vec<(usize, std::time::Duration)> {
    kept.iter().map(|push| (push.names, push.took)).collect()
}

/// Adds a push of `names` that took `took` and ended at `now`, against a remote that listed
/// `listed` refs, to `record`, which keeps the last [`KEPT`] of those that still stand.
fn keep(
    record: &std::path::Path,
    (names, took): (usize, std::time::Duration),
    now: u64,
    listed: usize,
) {
    let mut kept = pushes(record, now);
    kept.push(Timed {
        names,
        took,
        ended: now,
        listed,
    });
    let from = kept.len().saturating_sub(KEPT);
    let lines: Vec<String> = kept[from..]
        .iter()
        .map(|push| {
            format!(
                "{} {} {} {}",
                push.names,
                push.took.as_millis(),
                push.ended,
                push.listed
            )
        })
        .collect();
    let text = lines.join("\n") + "\n";
    if let Some(dir) = record.parent()
        && std::fs::create_dir_all(dir).is_ok()
    {
        let _ = std::fs::write(record, text);
    }
}

/// How long after its last compaction push a store holds the next, unless the shards
/// it owns fill a batch ([`run`]). `BAY_TEST_COMPACTION_HOLD_S` sets it in a test build.
fn hold() -> std::time::Duration {
    if crate::version::TEST_HOOKS
        && let Some(secs) = std::env::var("BAY_TEST_COMPACTION_HOLD_S")
            .ok()
            .and_then(|text| text.parse().ok())
    {
        return std::time::Duration::from_secs(secs);
    }
    HOLD
}

/// Whether a store's hold is over at `now`: no push of `kept` stands, or the last
/// of them ended [`hold`] or more before.
fn lifted(kept: &[Timed], now: u64) -> bool {
    kept.last()
        .is_none_or(|last| now.saturating_sub(last.ended) >= hold().as_secs())
}

/// The names `record` holds that the host refused to lock less than
/// [`REFUSED_STANDS`] before `now`, each with the time it was refused.
pub(crate) fn refused(record: &std::path::Path, now: u64) -> BTreeMap<String, u64> {
    std::fs::read_to_string(record)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (at, name) = line.split_once(' ')?;
            let at: u64 = at.parse().ok()?;
            (now.saturating_sub(at) < REFUSED_STANDS.as_secs()).then(|| (name.to_owned(), at))
        })
        .collect()
}

/// The names of `moved` that `refusal`, a refused push's message, says the host
/// could not lock. A relaying origin repeats the hosted remote's words, so one test reads both.
fn unlockable<'m>(refusal: &str, moved: &'m [(String, String)]) -> Vec<&'m str> {
    moved
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| refusal.contains(&format!("cannot lock ref '{name}'")))
        .collect()
}

/// Adds `names`, refused at `now`, to `record`, which keeps those that still stand.
pub(crate) fn refuse(record: &std::path::Path, names: &[&str], now: u64) {
    let mut kept = refused(record, now);
    for name in names {
        kept.insert((*name).to_owned(), now);
    }
    let text = kept.iter().fold(String::new(), |mut text, (name, at)| {
        let _ = writeln!(text, "{at} {name}");
        text
    });
    if let Some(dir) = record.parent()
        && std::fs::create_dir_all(dir).is_ok()
    {
        let _ = std::fs::write(record, text);
    }
}

/// One compaction push: the names it moved, the shard indexes it appended, the most it could move
/// ([`sized`]) and how long it took, its shard commits written and pushed.
#[derive(Debug)]
pub struct Pushed {
    pub names: Vec<String>,
    /// G966: how many of `names` their shard already recorded, so only their refs went.
    pub recorded: usize,
    pub indexes: Vec<String>,
    pub batch: usize,
    pub took: std::time::Duration,
    /// G1034: why no talk moved in this push, when a fault kept the talks from being read.
    pub talks_unread: Option<String>,
    /// G1063: each name the push left on the remote, as `<name>: <why>`, because this store could
    /// not write its record.
    pub left_out: Vec<String>,
}

/// G995 (seen 2026-11-30: a runner drained and disabled the day before
/// kept 28 of its store's 256 shards, which the live runners took last): the presence refs of
/// `remote` whose runner last passed [`crate::presence::RETIRED_AFTER_S`] or more before `now`
/// ([`crate::presence::retired`]), read from this store's copy of their records. Runners can
/// disagree on which are retired only for a presence that has not moved for a day, and a runner
/// that passes pushes its own each pass, so each shard keeps one owner among the runners that
/// pass. A presence this store cannot read is not retired: it keeps its shards, as every listed
/// presence did before.
fn retired_presences(git: &Git, remote: &HashMap<String, String>, now: u64) -> HashSet<String> {
    let presences: Vec<(&String, &String)> = remote
        .iter()
        .filter(|(name, _)| name.starts_with(crate::presence::PRESENCE_PREFIX))
        .collect();
    let commits: Vec<String> = presences
        .iter()
        .map(|(_, commit)| (*commit).clone())
        .collect();
    let Ok(reads) = crate::live::files_at(
        git,
        &commits,
        crate::presence::PRESENCE_FILE,
        crate::presence::PRESENCE_MAX_BYTES,
    ) else {
        return HashSet::new();
    };
    presences
        .into_iter()
        .zip(reads)
        .filter(|(_, read)| {
            read.as_ref().is_ok_and(|record| {
                record
                    .as_ref()
                    .is_some_and(|record| crate::presence::retired(record, now))
            })
        })
        .map(|((name, _), _)| name.clone())
        .collect()
}

/// The runners `remote` lists, `me` among them, each by its presence ref. G995: a
/// presence a day past its runner's last pass owns no shard.
fn listed_runners<'a>(git: &Git, remote: &'a HashMap<String, String>, me: &'a str) -> Vec<&'a str> {
    let retired = retired_presences(git, remote, crate::presence::reader_now());
    runners(
        remote
            .keys()
            .map(String::as_str)
            .filter(|name| !retired.contains(*name)),
        me,
    )
}

/// G1074: the shards `me`, a runner's presence ref, owns among the runners `remote` lists
/// ([`owned`]), by shard number: each runner writes to the names of its own shards only.
pub(crate) fn owned_by(git: &Git, remote: &HashMap<String, String>, me: &str) -> [bool; 256] {
    owned(me, &listed_runners(git, remote, me))
}

/// G1083: the shards `me`, a runner's presence ref, owns among the runners whose
/// presence this store holds, as its pass fetched them ([`owned_by`]). A store that cannot list
/// them reads `me` alone, which owns every shard.
pub(crate) fn owned_here(git: &Git, me: &str) -> [bool; 256] {
    let listed = git
        .run(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            crate::presence::PRESENCE_PREFIX,
        ])
        .unwrap_or_default();
    let held: HashMap<String, String> = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, commit)| (name.to_owned(), commit.to_owned()))
        .collect();
    owned_by(git, &held, me)
}

/// G1083: whether the chain of change `id` is in one of the shards `owned` marks.
#[must_use]
pub fn chain_owned(owned: &[bool; 256], id: &str) -> bool {
    owned[usize::from(shard(&format!("{CHANGES}{id}")))]
}

/// The runners whose presence refs `refs` names, and `me` (a presence ref too),
/// whose first pass may not have pushed its own yet.
fn runners<'a>(refs: impl Iterator<Item = &'a str>, me: &'a str) -> Vec<&'a str> {
    let mut runners: Vec<&str> = refs
        .filter(|name| name.starts_with(crate::presence::PRESENCE_PREFIX))
        .collect();
    if !runners.contains(&me) {
        runners.push(me);
    }
    runners
}

/// The runner of `runners` that owns `shard`, and its [`weight`] there: the
/// highest (rendezvous hashing). Runners that list the same runners give every shard one owner,
/// whichever of them they read live. A presence stays listed once its runner is gone for good;
/// a day after its last pass it is retired and listed no more ([`retired_presences`], G995).
fn owner<'a>(runners: &[&'a str], shard: u8) -> Option<(&'a str, [u8; 32])> {
    runners
        .iter()
        .map(|runner| (*runner, weight(runner, shard)))
        .max_by_key(|(_, weight)| *weight)
}

/// The shards `me` owns among `runners` ([`owner`]), by shard number.
fn owned(me: &str, runners: &[&str]) -> [bool; 256] {
    let mut owned = [false; 256];
    for (shard, mine) in (0..=u8::MAX).zip(owned.iter_mut()) {
        *mine = owner(runners, shard).is_some_and(|(owner, _)| owner == me);
    }
    owned
}

/// The order a runner moves `shards` in (each shard that holds a name it may move), `me` its
/// presence ref among `runners`: the shards it owns first ([`owner`]), by its [`weight`],
/// highest first; then the others, each by the weight of its owner, lowest first, so a push that
/// runs past its own shards takes those their owners take last. Each runner lists its own shards,
/// from the records it holds, so a place in the list sent two runners to one shard when their
/// lists differed (11 of 145 pushes refused on the shard's lease); in an order of its
/// own, a shard keeps its place whatever else a list holds. (Seen 2026-11-27: 17 compaction pushes
/// in 35 minutes refused, as two runners took one shard): a shard was the runner's whose rank among
/// the runners it read live was the shard modulo their count, and a runner whose pass outlasted its
/// presence read as gone to the other, so both counted one rank. Ownership reads the presence refs
/// the remote lists, never which of them are live; only those a day past their last pass are not
/// runners (G995).
#[must_use]
pub fn order(shards: &[u8], me: &str, runners: &[&str]) -> Vec<u8> {
    let mut order = shards.to_vec();
    order.sort_by_cached_key(|&shard| match owner(runners, shard) {
        Some((owner, weight)) if owner == me => (false, weight.map(|byte| !byte)),
        Some((_, weight)) => (true, weight),
        None => (true, [0; 32]),
    });
    order
}

/// Where `shard` stands in the order of `me`: sha256 of `me`, a NUL and the shard number.
fn weight(me: &str, shard: u8) -> [u8; 32] {
    let mut input = me.as_bytes().to_vec();
    input.extend([0, shard]);
    let mut weight = [0; 32];
    weight.copy_from_slice(&Sha256::digest(&input));
    weight
}

/// The remote's bay refs, name to target, in one `ls-remote`.
fn remote_bay_refs(repo: &Repo) -> Result<HashMap<String, String>, String> {
    let listed = repo
        .git
        .run(&[
            "ls-remote",
            repo.remote(),
            &format!("{}*", crate::names::BAY),
            &format!("{}*", crate::names::NOTES),
        ])
        .map_err(|error| error.message())?;
    Ok(listed
        .lines()
        .filter_map(|line| {
            let (oid, name) = line.split_once('\t')?;
            (name.starts_with(crate::names::BAY) || name.starts_with(crate::names::NOTES))
                .then(|| (name.to_owned(), oid.to_owned()))
        })
        .collect())
}

/// G695: whether the count `marker` records stands for a store that holds `chains`
/// chains now: it found the remote's bay refs under `budget`, the budget in force now, less than
/// [`COUNTED_EVERY`] ago, and the chains the store took since, at the refs a chain it held then,
/// would not fill the room the count left under the budget (S4: at a landing every three seconds,
/// seven refs each, an hour's landings are 8,400 refs). A count under another budget stands for
/// nothing, so a lowered budget is read on the next pass. One `<budget> <refs> <chains>` line.
fn counted(marker: &std::path::Path, budget: u64, chains: usize) -> bool {
    let Ok(text) = std::fs::read_to_string(marker) else {
        return false;
    };
    let fields: Vec<u64> = text
        .split_whitespace()
        .map_while(|field| field.parse().ok())
        .collect();
    let &[under, refs, then] = fields.as_slice() else {
        return false;
    };
    let grown = u64::try_from(chains)
        .unwrap_or(u64::MAX)
        .saturating_sub(then);
    under == budget
        && grown.saturating_mul(refs.div_ceil(then.max(1))) <= budget.saturating_sub(refs)
        && std::fs::metadata(marker)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age < COUNTED_EVERY)
}

/// Takes the mark of [`talks_due`] away: more talks may wait than one push moved.
fn look_again(repo: &Repo) {
    if let Some(mark) = state_file(repo, TALKS_LOOKED) {
        let _ = std::fs::remove_file(mark);
    }
}

/// The state file whose age says when a pass last listed the remote for its talks alone.
const TALKS_LOOKED: &str = "compaction-talks-looked";

/// G1329 (2026-12-26: a repository that only carries talks cuts no change, so no pass of its runner
/// listed the remote, and its quiet and its closed talks stayed there for good): whether a pass
/// that has no cut change lists the remote for the talks to lapse or to move. Once each
/// [`COUNTED_EVERY`] where main turns talk on, and again at once after a pass that moved some
/// ([`look_again`]).
fn talks_due(repo: &Repo) -> bool {
    crate::registry::talk_policy(&repo.git).is_ok_and(|table| table.on()) && due(repo, TALKS_LOOKED)
}

/// Whether the state file `name` is absent or [`COUNTED_EVERY`] old. It is written anew then, so the
/// next look is as long away; with no file kept, nothing is due.
fn due(repo: &Repo, name: &str) -> bool {
    let Some(mark) = state_file(repo, name) else {
        return false;
    };
    let fresh = std::fs::metadata(&mark)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < COUNTED_EVERY);
    // With no mark kept, each pass would list the remote.
    !fresh
        && mark
            .parent()
            .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
        && std::fs::write(&mark, "").is_ok()
}

/// `name` in this store's own bay state, `<git-common-dir>/bay/<name>`.
pub(crate) fn state_file(repo: &Repo, name: &str) -> Option<std::path::PathBuf> {
    repo.git
        .common_dir()
        .ok()
        .map(|common| std::path::Path::new(&common).join("bay").join(name))
}

/// The remote's bay refs as a pass listed them, more than the budget: what the pass's
/// compaction ([`run`]) and its budget's cut ([`to_cut`]) read.
#[derive(Debug)]
pub struct Over {
    pub(crate) remote: HashMap<String, String>,
    budget: u64,
}

impl Over {
    /// How many refs the remote holds past the budget.
    fn excess(&self) -> u64 {
        (self.remote.len() as u64).saturating_sub(self.budget)
    }
}

/// Whether a store's compaction holds this pass ([`run`]) by what the store holds
/// alone, so that a store with no budget lists nothing: its last push ended less than [`hold`]
/// before, and the names its cut changes leave to move, every shard's, fill no batch of the size
/// the pushes it kept set at the refs the last one listed. An upper bound of what [`run`] counts:
/// some of the names may be gone, and some are other runners' to move.
fn waits(repo: &Repo, chains: &[HeldChain]) -> bool {
    let Some(record) = state_file(repo, "compaction-push") else {
        return false;
    };
    let now = crate::live::unix_now();
    let kept = pushes(&record, now);
    if lifted(&kept, now) {
        return false;
    }
    let held_out = state_file(repo, "compaction-refused")
        .map(|refusals| refused(&refusals, now))
        .unwrap_or_default();
    let names = chains
        .iter()
        .filter(|held| held.record.id == held.id && moves(&held.record))
        .flat_map(|held| names_of(&held.id, &held.record))
        .filter(|name| !held_out.contains_key(name))
        .count();
    let listed = kept.last().map_or(0, |push| push.listed);
    names < sized(&timed(&kept), listed)
}

/// G695 (seen 2026-11-10: every runner pass listed 30,000 refs, 2.3 MB and 1.7 s, to
/// learn the remote was under a budget of 100,000): the remote's bay refs, when it holds more than
/// the budget; `None` under it. Under the budget, the count stands while [`counted`] says so, and
/// a pass lists nothing; over it, each pass counts again until the refs are moved. A store with
/// no budget that holds no cut change lists nothing but its talks, hourly ([`talks_due`]).
///
/// # Errors
///
/// The remote cannot be read.
pub fn over(repo: &Repo, chains: &[HeldChain]) -> Result<Option<Over>, String> {
    let budget = repo.config.ref_budget();
    let cut = chains
        .iter()
        .any(|held| held.record.id == held.id && moves(&held.record));
    // Under no budget the listing serves only the compaction, so none while it holds.
    if budget == 0 {
        let idle = if cut {
            waits(repo, chains)
        } else {
            !talks_due(repo)
        };
        if idle {
            return Ok(None);
        }
    }
    let marker = state_file(repo, "under-ref-budget");
    if marker
        .as_deref()
        .is_some_and(|marker| counted(marker, budget, chains.len()))
    {
        return Ok(None);
    }
    let over = Over {
        remote: remote_bay_refs(repo)?,
        budget,
    };
    if over.excess() > 0 {
        return Ok(Some(over));
    }
    if let Some(marker) = &marker
        && let Some(dir) = marker.parent()
        && std::fs::create_dir_all(dir).is_ok()
    {
        let count = format!("{budget} {} {}\n", over.remote.len(), chains.len());
        let _ = std::fs::write(marker, count);
    }
    Ok(None)
}

/// S4 (the ref budget is the retention window; a history of 453 landings left 3,179 refs on its
/// remote, and a week's window keeps them all): the changes of `within`, ended inside the retention
/// window and oldest first, that a pass over the budget cuts now, so their refs move. It takes them
/// oldest first until the refs they hold on the remote cover its excess over the budget, less the
/// refs that already wait to move: those of the changes cut before, and of those `due` for the
/// window's cut in this pass. It never takes a change still owed a post check (`owed`, read only
/// when a cut is needed; `None`, unread, takes none), and takes none under no budget.
pub fn to_cut(
    over: &Over,
    chains: &[HeldChain],
    within: &[String],
    due: &BTreeSet<String>,
    owed: impl FnOnce() -> Option<BTreeSet<String>>,
) -> Vec<String> {
    if over.budget == 0 {
        return Vec::new();
    }
    let records: HashMap<&str, &ChangeRecord> = chains
        .iter()
        .filter(|held| held.record.id == held.id)
        .map(|held| (held.id.as_str(), &held.record))
        .collect();
    let held = |id: &str, record: &ChangeRecord| {
        names_of(id, record)
            .iter()
            .filter(|name| over.remote.contains_key(*name))
            .count() as u64
    };
    let waiting: u64 = records
        .iter()
        .filter(|(id, record)| moves(record) || due.contains(**id))
        .map(|(id, record)| held(id, record))
        .sum();
    let mut need = over.excess().saturating_sub(waiting);
    if need == 0 {
        return Vec::new();
    }
    let Some(owed) = owed() else {
        return Vec::new();
    };
    let mut cut = Vec::new();
    for id in within {
        if need == 0 {
            break;
        }
        let Some(record) = records.get(id.as_str()) else {
            continue;
        };
        let freed = held(id, record);
        if freed == 0 || owed.contains(id) {
            continue;
        }
        need = need.saturating_sub(freed);
        cut.push(id.clone());
    }
    cut
}

/// G921: [`forget`]s each of `names` this store holds that `remote` no longer does, and answers
/// the remote's targets of the chains and requests among `names` whose objects this store holds:
/// only those move ([`candidates`]). A request's ref is the remote's alone, but the cut chain
/// keeps its commit as a parent.
fn settle_held(
    git: &Git,
    names: &[String],
    remote: &HashMap<String, String>,
) -> Result<HashSet<String>, String> {
    let gone: Vec<(String, String)> = names
        .iter()
        .cloned()
        .zip(git.object_ids(names).map_err(|error| error.message())?)
        .filter(|(name, _)| !remote.contains_key(name))
        .filter_map(|(name, target)| Some((name, target?)))
        .collect();
    forget(git, &gone)?;
    let records: Vec<String> = names
        .iter()
        .filter(|name| record_file(name).is_some())
        .filter_map(|name| remote.get(name).cloned())
        .collect();
    Ok(records
        .iter()
        .cloned()
        .zip(git.object_ids(&records).map_err(|error| error.message())?)
        .filter_map(|(target, held)| held.map(|_| target))
        .collect())
}

/// One executor pass of compaction, `over` the budget: moves the refs of the changes in `chains`
/// that ended and that retention cut, the talks closed for longer than their window (G1034,
/// [`crate::talk::compact::movable`]), and the claims abandoned changes left when their chains
/// moved (G1110, [`orphaned`]), into their shard indexes, at most [`sized`] names in one
/// atomic push that appends each shard it moves under a lease on its tip and deletes each moved
/// ref. (Seen 2026-11-28: 357 compaction pushes in 3 h on two runners
/// moved 574 names, 1.6 a push, as one landing's names fall in as many shards and a push moved
/// one shard): a push takes whole shards in this runner's [`order`] (`me`, its presence ref),
/// the shards it [`owned`] first, until the batch is full. A store pushes only when the names of
/// the shards it owns fill a batch, and then moves only those; or once its last push ended
/// [`hold`] before, or none stands, and then moves other runners' shards too. The push's names
/// and time, its appends included, are kept for the next ones to size themselves by. G921: each of
/// those refs this store holds that the remote no longer does, and that its shard records at the
/// target here, goes from this store first ([`forget`]), so the chains a runner holds stay the live
/// ones and the window's. Returns the push; none when nothing moves.
///
/// A delete carries no lease of its own (a lease is one more match against every
/// remote ref, a name): the push sends the target the remote listed as the ref's old value, and
/// the host's hook takes a delete only when the shard this push appends records that same target
/// (`crate::hook`), or already records it (G966: a ref listed again after its compaction, which
/// this push only deletes, with no shard commit when no name of its shard is new). A marker is
/// create-only there, and a chain or a request moves only from the target this store holds, so
/// the target the shard records is the one the delete removes. On a host without bay's hook a
/// ref moved between the listing and the push is deleted at its new target while the shard
/// records the old one.
///
/// # Errors
///
/// A git fault, or the push was refused.
pub fn run(
    repo: &Repo,
    (signer, me): (Option<&Signer>, &str),
    chains: &[HeldChain],
    over: &Over,
) -> Result<Option<Pushed>, String> {
    let cut: Vec<&HeldChain> = chains
        .iter()
        .filter(|held| held.record.id == held.id && moves(&held.record))
        .collect();
    let remote = &over.remote;
    let now = crate::live::unix_now();
    let (talks, unread) = movable_talks(repo, remote);
    let strays = strays(&repo.git, chains, remote)?;
    if cut.is_empty() && talks.is_empty() && strays.is_empty() {
        return unmoved(unread);
    }
    let record = state_file(repo, "compaction-push");
    let refusals = state_file(repo, "compaction-refused");
    let held_out = refusals
        .as_deref()
        .map(|refusals| refused(refusals, now))
        .unwrap_or_default();
    let kept = record
        .as_deref()
        .map(|record| pushes(record, now))
        .unwrap_or_default();
    let size = sized(&timed(&kept), remote.len());
    let names: Vec<String> = cut
        .iter()
        .flat_map(|held| names_of(&held.id, &held.record))
        .collect();
    let listed_runners = listed_runners(&repo.git, remote, me);
    let mine = owned(me, &listed_runners);
    let hold_over = lifted(&kept, now);
    let own = listed_movable(&cut, remote)
        .iter()
        .chain(talks.iter().map(|(name, _)| name))
        .chain(strays.names())
        .filter(|name| !held_out.contains_key(*name) && mine[usize::from(shard(name))])
        .count();
    if !hold_over && own < size {
        return unmoved(unread);
    }
    // What the shards already record is read from this repository's copy of them.
    fetch(repo)?;
    // G1112: the commits this store does not hold of the claims this pass may move.
    fetch_claims(repo, (cut.as_slice(), strays.unlanded.as_slice()), remote)?;
    let orphans = strays.movable(&repo.git, remote)?;
    let stored = settle_held(&repo.git, &names, remote)?;
    // A name the host could not lock stays where it is, and its shard moves on.
    let movable = candidates(&repo.git, &cut, remote, &stored)?
        .into_iter()
        .chain(talks)
        .chain(orphans)
        .filter(|(name, _)| !held_out.contains_key(name));
    let taken = take(movable, (me, &listed_runners), &mine, (size, hold_over));
    // G1113: inside its hold a store pushes only a full batch. `own` counts what the listing alone
    // lets move, and the reads since may let fewer (a chain that waits on its claim, a record this
    // store does not hold), so the hold is decided again on the names taken.
    let filled: usize = taken.iter().map(|(_, names)| names.len()).sum();
    if filled == 0 || (!hold_over && filled < size) {
        return unmoved(unread);
    }
    let began = std::time::Instant::now();
    let fresh = fresh_of(&repo.git, remote, &taken)?;
    let appends: Vec<Shard<'_>> = fresh
        .iter()
        .map(|(index, parent, entries)| Shard {
            index,
            parent: *parent,
            entries,
        })
        .collect();
    let written = append(&repo.git, signer, &appends)?;
    let appended: Vec<Appended<'_>> = fresh
        .iter()
        .zip(&written.commits)
        .filter_map(|((index, parent, _), commit)| Some((*index, *parent, commit.as_deref()?)))
        .collect();
    let (moved, left_out) = to_move(&taken, &written.left_out)?;
    let args = push_args(repo.remote(), &appended, &moved);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (pushed, waited) = crate::git::lock_waited(|| repo.git.run(&args));
    let took = began.elapsed().saturating_sub(waited);
    let ended = crate::live::unix_now();
    // A quick refusal (a lease another runner won) says nothing of what a push costs, nor does a
    // push of deletes only.
    if !appended.is_empty()
        && (pushed.is_ok() || took > TARGET * 2)
        && let Some(record) = &record
    {
        keep(record, (moved.len(), took), ended, remote.len());
    }
    pushed.map_err(|error| not_pushed(repo, &error, &moved, took, refusals.as_deref()))?;
    settle_local(&repo.git, &appended, &moved);
    look_again(repo);
    let new: usize = fresh
        .iter()
        .map(|(_, _, entries)| entries.len())
        .sum::<usize>()
        - left_out.len();
    Ok(Some(Pushed {
        recorded: moved.len() - new,
        names: moved.into_iter().map(|(name, _)| name).collect(),
        indexes: appended
            .iter()
            .map(|(index, _, _)| (*index).to_owned())
            .collect(),
        batch: size,
        took,
        talks_unread: unread,
        left_out,
    }))
}

/// The names a pass moves, each with its tip, and each name it leaves out with why (G1063).
type ToMove = (Vec<(String, String)>, Vec<String>);

/// G1063: the names of `taken` to move, all but those `left_out` holds (a name whose record this
/// store could not write stays a ref), and each name left out with why.
///
/// # Errors
///
/// No name is left to move.
fn to_move(
    taken: &[(String, Vec<(String, String)>)],
    left_out: &BTreeMap<String, String>,
) -> Result<ToMove, String> {
    let moved: Vec<(String, String)> = taken
        .iter()
        .flat_map(|(_, moved)| moved.iter().cloned())
        .filter(|(name, _)| !left_out.contains_key(name))
        .collect();
    let said: Vec<String> = left_out
        .iter()
        .map(|(name, why)| format!("{name}: {why}"))
        .collect();
    if moved.is_empty() {
        return Err(format!(
            "no name moved: this store could not write the record of any of the {} it took ({})",
            said.len(),
            said.first().map_or("", String::as_str)
        ));
    }
    Ok((moved, said))
}

/// A pass that pushed nothing: none, or the fault that kept its talks from being read (G1034).
fn unmoved(unread: Option<String>) -> Result<Option<Pushed>, String> {
    unread.map_or(Ok(None), Err)
}

/// The shards a push takes from the names it may move, `movable`, in its runner's [`order`]
/// (`me` among the listed `runners`): whole shards until `size` names, the last perhaps in part,
/// each as its index ref and its names. Inside its hold (`hold_over` false) a runner takes only
/// the shards it owns (`mine`).
fn take(
    movable: impl IntoIterator<Item = (String, String)>,
    (me, runners): (&str, &[&str]),
    mine: &[bool; 256],
    (size, hold_over): (usize, bool),
) -> Vec<(String, Vec<(String, String)>)> {
    let mut shards: BTreeMap<u8, Vec<(String, String)>> = BTreeMap::new();
    for (name, target) in movable {
        shards.entry(shard(&name)).or_default().push((name, target));
    }
    let listed: Vec<u8> = shards.keys().copied().collect();
    let mut room = size;
    let mut taken = Vec::new();
    for number in order(&listed, me, runners) {
        // The order puts this runner's shards first; under the hold, it moves no other's.
        if room == 0 || !(hold_over || mine[usize::from(number)]) {
            break;
        }
        let mut names = shards.remove(&number).unwrap_or_default();
        names.truncate(room);
        room -= names.len();
        taken.push((format!("{INDEX_PREFIX}{number}"), names));
    }
    taken
}

/// A shard a push records names in: its index ref, the tip the remote lists, and the names that
/// tip does not record yet.
type Fresh<'a> = (&'a str, Option<&'a str>, Vec<(String, String)>);

/// Each shard of `taken` with the names its tip in `remote` does not record yet ([`unrecorded`]);
/// a shard that records them all is left out, and gets no commit (G966).
fn fresh_of<'a>(
    git: &Git,
    remote: &'a HashMap<String, String>,
    taken: &'a [(String, Vec<(String, String)>)],
) -> Result<Vec<Fresh<'a>>, String> {
    let mut fresh = Vec::new();
    for (index, moved) in taken {
        let parent = remote.get(index).map(String::as_str);
        let new = unrecorded(git, parent, moved)?;
        if !new.is_empty() {
            fresh.push((index.as_str(), parent, new));
        }
    }
    Ok(fresh)
}

/// Whether a push was refused only because another runner moved one of its refs first: a word of
/// the refusal says so, and each rejected ref says it too or fell with the whole push (seen
/// 2026-12-24: two runners race about twice an hour, and each loss printed ten lines of Git
/// errors). Git's client words that race `stale info` on the ref. G1428 (seen 2026-12-30 to
/// 2027-01-01, 87 times on an origin with a peer): the host words it on a `remote:` line, its hook
/// as a ref that moved on the peer and Git as a ref that is at another value than the push
/// expected, and each ref then says only that the hook or the transaction failed.
fn lost_race(refusal: &str) -> bool {
    let moved = |said: &&str| {
        let inner = said.matches("rejected] ").count();
        (said.contains(" moved on the peer (stale info)")
            && !said.contains("cannot lock ref")
            && inner == said.matches("rejected] (stale info)").count())
            || (said.contains("cannot lock ref '") && said.contains(" but expected "))
    };
    // Git's client names each ref it could not push on a line of its own, ` ! [rejected] ...`. A
    // line of the host may quote another Git's words for the same.
    let (rejected, others): (Vec<&str>, Vec<&str>) = refusal
        .lines()
        .partition(|line| line.trim_start().starts_with("! ["));
    let host: Vec<&str> = others
        .iter()
        .filter_map(|line| line.split_once("remote: ").map(|(_, said)| said))
        .collect();
    // Each fault the host names is that race: one of another kind beside it is told in full.
    let raced = !host.is_empty() && host.iter().all(moved);
    !rejected.is_empty()
        && (raced || rejected.iter().any(|line| line.ends_with("(stale info)")))
        && rejected.iter().all(|line| {
            line.ends_with("(stale info)")
                || line.ends_with("(atomic push failed)")
                || (raced
                    && (line.ends_with("(pre-receive hook declined)")
                        || line.ends_with("(atomic transaction failed)")))
        })
}

/// Whether `refusal` names only refs the remote no longer lists. G1395 (seen 2026-12-29 and -30 on
/// an origin with two runners): another runner's push deleted them between this push's listing and
/// its writes, and the host then says it cannot lock a ref it cannot resolve, not `stale info`. A
/// name the remote still lists is one it cannot lock, and so is each one when it cannot be asked.
fn moved_first(repo: &Repo, refusal: &str, moved: &[(String, String)]) -> bool {
    let names = unlockable(refusal, moved);
    if names.is_empty() || !refusal.contains("unable to resolve reference") {
        return false;
    }
    let mut args = vec!["ls-remote", repo.remote()];
    args.extend(names);
    repo.git
        .run(&args)
        .is_ok_and(|listed| listed.trim().is_empty())
}

/// What a push of `names` names says that another runner's push came before.
fn raced(names: usize, took: std::time::Duration) -> String {
    format!(
        "another runner moved a shard of this push first, so its {names} names stay for a later \
         pass ({:.1} s); nothing is lost",
        took.as_secs_f64(),
    )
}

/// What a compaction push of `moved` that the host refused says: a race another runner won, however
/// the host words it, or the refusal.
fn not_pushed(
    repo: &Repo,
    refusal: &crate::git::GitError,
    moved: &[(String, String)],
    took: std::time::Duration,
    refusals: Option<&std::path::Path>,
) -> String {
    let refusal = refusal.message();
    if moved_first(repo, &refusal, moved) {
        return raced(moved.len(), took);
    }
    refused_push(&refusal, moved, took, refusals)
}

/// What a refused compaction push of `moved` that took `took` says. Each name the
/// host could not lock goes into `refusals`, so the next pushes leave it out.
fn refused_push(
    refusal: &str,
    moved: &[(String, String)],
    took: std::time::Duration,
    refusals: Option<&std::path::Path>,
) -> String {
    if lost_race(refusal) {
        return raced(moved.len(), took);
    }
    let unlocked = unlockable(refusal, moved);
    let mut said = format!(
        "the compaction could not be pushed ({} names, {:.1} s): {refusal}",
        moved.len(),
        took.as_secs_f64(),
    );
    if !unlocked.is_empty()
        && let Some(refusals) = refusals
    {
        refuse(refusals, &unlocked, crate::live::unix_now());
        let _ = write!(
            said,
            "; the host could not lock {}: this store leaves it out of its compaction pushes for {} h",
            unlocked.join(", "),
            REFUSED_STANDS.as_secs() / 3600
        );
    }
    said
}

/// G966: the names of `moved` the shard commit `parent` does not record at the
/// target the remote lists. A name it records there is a ref listed again after its compaction:
/// the push only deletes it and appends no record again, so no shard commit has its parent's
/// tree, and a push of only such names moves no shard.
fn unrecorded(
    git: &Git,
    parent: Option<&str>,
    moved: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    let Some(parent) = parent else {
        return Ok(moved.to_vec());
    };
    let names: Vec<String> = moved.iter().map(|(name, _)| name.clone()).collect();
    let recorded = recorded_in(git, parent, &names)?;
    Ok(moved
        .iter()
        .filter(|(name, target)| recorded.get(name) != Some(target))
        .cloned()
        .collect())
}

/// A shard commit a compaction push appends: its index, the parent its lease names (none: a new
/// shard), and the commit.
type Appended<'a> = (&'a str, Option<&'a str>, &'a str);

/// The compaction push to `remote`, all or none: each shard commit of `appended` onto its index,
/// leased on its parent (G966: a shard whose names it already records appends none), and the
/// delete of each of `moved`.
fn push_args(remote: &str, appended: &[Appended<'_>], moved: &[(String, String)]) -> Vec<String> {
    let mut args = vec!["push".to_owned(), "-q".to_owned(), "--atomic".to_owned()];
    args.extend(appended.iter().map(|(index, parent, _)| {
        format!("--force-with-lease={index}:{}", parent.unwrap_or_default())
    }));
    args.push(remote.to_owned());
    args.extend(
        appended
            .iter()
            .map(|(index, _, commit)| format!("{commit}:{index}")),
    );
    args.extend(moved.iter().map(|(name, _)| format!(":{name}")));
    args
}

/// This store's refs after a compaction push, in one `update-ref --stdin`: each shard index of
/// `appended` at its commit, and each of `moved` deleted. Its fault is not the push's.
fn settle_local(git: &Git, appended: &[Appended<'_>], moved: &[(String, String)]) {
    let local: String = appended
        .iter()
        .map(|(index, _, commit)| format!("update {index} {commit}\n"))
        .chain(moved.iter().map(|(name, _)| format!("delete {name}\n")))
        .collect();
    let _ = git.run_with(&["update-ref", "--stdin"], &[], Some(local.as_bytes()));
}

/// G923: a directory of this process's own under the store's `bay` state, removed when dropped:
/// a shard append writes its blobs and its index there.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(git: &Git) -> Result<Self, String> {
        let common = git.common_dir().map_err(|error| error.message())?;
        let dir = std::path::Path::new(&common)
            .join("bay")
            .join(format!("compaction-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(Self(dir))
    }

    /// Writes each of `contents` as a blob, by one `hash-object`; their ids, in order.
    fn blobs(&self, git: &Git, contents: &[String]) -> Result<Vec<String>, String> {
        let mut paths = String::new();
        for (at, content) in contents.iter().enumerate() {
            let file = self.0.join(at.to_string());
            std::fs::write(&file, content)
                .map_err(|error| format!("{}: {error}", file.display()))?;
            let _ = writeln!(paths, "{}", file.display());
        }
        let ids = git
            .run_with(
                &["hash-object", "-w", "--no-filters", "--stdin-paths"],
                &[],
                Some(paths.as_bytes()),
            )
            .map_err(|error| error.message())?;
        let ids: Vec<String> = ids.lines().map(str::to_owned).collect();
        if ids.len() != contents.len() {
            return Err(format!(
                "git wrote {} of {} shard index blobs",
                ids.len(),
                contents.len()
            ));
        }
        Ok(ids)
    }

    /// The tree of `parent` (none: the empty tree) with the entries `info` adds, as
    /// `update-index --index-info` reads them, by an index of its own, so only the trees on their
    /// paths are written.
    fn tree(&self, git: &Git, parent: Option<&str>, info: &str) -> Result<String, String> {
        let index = self.0.join("index");
        let index = index.display().to_string();
        let envs = [("GIT_INDEX_FILE", index.as_str())];
        let base = parent.map_or(["read-tree", "--empty"], |parent| ["read-tree", parent]);
        git.run_with(&base, &envs, None)
            .map_err(|error| error.message())?;
        git.run_with(
            &["update-index", "--index-info"],
            &envs,
            Some(info.as_bytes()),
        )
        .map_err(|error| error.message())?;
        git.run_with(&["write-tree"], &envs, None)
            .map_err(|error| error.message())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A shard a compaction push appends: its index, its tip (none: a new shard) and the entries it
/// adds, each name with its target.
struct Shard<'a> {
    index: &'a str,
    parent: Option<&'a str>,
    entries: &'a [(String, String)],
}

/// What [`append`] wrote: for each shard, in order, its commit, or `None` when every name of the
/// shard was left out; and each name it left out (G1063), with why.
struct Appendix {
    commits: Vec<Option<String>>,
    left_out: BTreeMap<String, String>,
}

/// A shard commit for each of `shards`, in order, on its parent, whose tree is the parent's plus
/// the shard's entries at their [`path`]s: a marker's target as a blob, a chain's or a request's
/// record as a tree of its target, its record file and its step log (G921). Written through an
/// index of its own (G923); signed when a signer is given. The step logs, the record
/// files and the blobs of every shard are read and written once for the push. G1063: a name whose
/// record this store cannot write ([`unwritable`]) is left out, and its shard takes the rest.
fn append(git: &Git, signer: Option<&Signer>, shards: &[Shard<'_>]) -> Result<Appendix, String> {
    let entries: Vec<&(String, String)> = shards.iter().flat_map(|shard| shard.entries).collect();
    // G1034: a talk's record also holds each of its entries, at the path its tip's tree holds it.
    let talks: Vec<(String, String)> = entries
        .iter()
        .filter(|(name, _)| name.starts_with(TALK))
        .map(|(name, target)| (name.clone(), target.clone()))
        .collect();
    let mut talk_entries: HashMap<String, Vec<crate::talk::Entry>> =
        crate::talk::shapes(git, &talks)?
            .into_iter()
            .map(|shape| (shape.name, shape.entries))
            .collect();
    let (named, files): (Vec<&str>, Vec<String>) = entries
        .iter()
        .filter_map(|(name, target)| {
            Some((name.as_str(), format!("{target}:{}", record_file(name)?)))
        })
        .unzip();
    let held: HashMap<&str, String> = named
        .into_iter()
        .zip(git.object_ids(&files).map_err(|error| error.message())?)
        .filter_map(|(name, held)| Some((name, held?)))
        .collect();
    let left_out = unwritable(git, &entries, &held, &talk_entries)?;
    let kept = |name: &String| !left_out.contains_key(name);
    let records: Vec<String> = entries
        .iter()
        .filter(|(name, _)| kept(name) && record_file(name).is_some())
        .map(|(_, target)| target.clone())
        .collect();
    let steps = logs(git, &records)?;
    let mut contents = Vec::new();
    for (name, target) in entries.iter().filter(|(name, _)| kept(name)) {
        contents.push(format!("{target}\n"));
        if record_file(name).is_some() {
            contents.push(
                steps
                    .get(target)
                    .cloned()
                    .ok_or_else(|| format!("{target} of {name} has no step log"))?,
            );
        }
    }
    let scratch = Scratch::new(git)?;
    let mut blobs = scratch.blobs(git, &contents)?.into_iter();
    let mut commits = Vec::new();
    for shard in shards {
        let mut info = String::new();
        let mut written = 0;
        for (name, target) in shard.entries.iter().filter(|(name, _)| kept(name)) {
            written += 1;
            let at = path(name);
            let blob = blobs.next().unwrap_or_default();
            let Some(file) = record_file(name) else {
                let _ = writeln!(info, "100644 blob {blob}\t{at}");
                continue;
            };
            let step = blobs.next().unwrap_or_default();
            let held = held
                .get(name.as_str())
                .ok_or_else(|| format!("{target} of {name} holds no {file}"))?;
            let _ = writeln!(info, "100644 blob {blob}\t{at}/{TARGET_FILE}");
            let _ = writeln!(info, "100644 blob {held}\t{at}/{file}");
            let _ = writeln!(info, "100644 blob {step}\t{at}/{LOG_FILE}");
            for entry in talk_entries.remove(name).unwrap_or_default() {
                let _ = writeln!(info, "100644 blob {}\t{at}/{}", entry.blob, entry.path);
            }
        }
        if written == 0 {
            commits.push(None);
            continue;
        }
        let tree = scratch.tree(git, shard.parent, &info)?;
        commits.push(Some(commit(git, signer, &tree, shard, written)?));
    }
    Ok(Appendix { commits, left_out })
}

/// G1063 (seen 2026-12-05: from 06:07Z every compaction pass of the two
/// runner stores of one machine failed at `write-tree`, `could not fetch <blob> from promisor
/// remote`, about 250 an hour, so neither moved a ref): the names of `entries` whose record this
/// store cannot write, each with why. A blob-less store fetches a talk's tip with no blob (G1034),
/// and a talk's record names the blob of each of its entries, so the store asks for them all
/// ([`absent_blobs`]). A name whose record file (`held`, by name) or entry blob is still absent
/// after that stays a ref on the remote, and the push moves the rest: before, one such name failed
/// the whole push.
///
/// # Errors
///
/// A git fault.
fn unwritable(
    git: &Git,
    entries: &[&(String, String)],
    held: &HashMap<&str, String>,
    talk_entries: &HashMap<String, Vec<crate::talk::Entry>>,
) -> Result<BTreeMap<String, String>, String> {
    let mut left = BTreeMap::new();
    for (name, target) in entries {
        if let Some(file) = record_file(name)
            && !held.contains_key(name.as_str())
        {
            left.insert(
                name.clone(),
                format!("{target} holds no {file} this store has or could fetch"),
            );
        }
    }
    let blobs: Vec<String> = talk_entries
        .values()
        .flatten()
        .map(|entry| entry.blob.clone())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    let absent = absent_blobs(git, blobs)?;
    for (name, listed) in talk_entries {
        if let Some(entry) = listed
            .iter()
            .find(|entry| absent.contains(entry.blob.as_str()))
        {
            left.entry(name.clone()).or_insert_with(|| {
                format!(
                    "its entry {} ({}) is not in this store and its promisor remote did not give it",
                    entry.path, entry.blob
                )
            });
        }
    }
    Ok(left)
}

/// G1063: at most how many asks [`absent_of`] spends on one pass's blobs. A set it has not asked by
/// then counts as absent, so its names stay refs until a later pass.
const ASKS: usize = 32;

/// G1063: how long a store counts a blob its promisor remote did not give as absent without
/// asking for it again. The remote takes the blob back from any store that pushes it.
const UNGIVEN_FOR: std::time::Duration = std::time::Duration::from_hours(1);

/// G1063: the blobs each store's promisor remote did not give, by the store's directory.
static UNGIVEN: std::sync::LazyLock<std::sync::Mutex<HashMap<std::path::PathBuf, Ungiven>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// G1063: the blobs one store's promisor remote did not give, each with when it was asked.
#[derive(Debug, Default)]
struct Ungiven(HashMap<String, std::time::Instant>);

impl Ungiven {
    /// The blobs of `blobs` the remote did not give less than [`UNGIVEN_FOR`] before `now`. It
    /// forgets the older ones.
    fn known(&mut self, blobs: &[String], now: std::time::Instant) -> BTreeSet<String> {
        self.0
            .retain(|_, at| now.saturating_duration_since(*at) < UNGIVEN_FOR);
        blobs
            .iter()
            .filter(|blob| self.0.contains_key(*blob))
            .cloned()
            .collect()
    }

    /// Notes that the remote did not give `blobs` at `now`.
    fn note(&mut self, blobs: BTreeSet<String>, now: std::time::Instant) {
        self.0.extend(blobs.into_iter().map(|blob| (blob, now)));
    }
}

/// G1063: the blobs of `blobs` this store lacks after it asks its promisor remote for them
/// ([`absent_of`]). A blob the remote did not give less than [`UNGIVEN_FOR`] ago counts as absent
/// and is not asked again: a lost blob stays lost, and a runner passes many times an hour.
fn absent_blobs(git: &Git, blobs: Vec<String>) -> Result<BTreeSet<String>, String> {
    let key = std::fs::canonicalize(git.dir()).unwrap_or_else(|_| git.dir().to_path_buf());
    let now = std::time::Instant::now();
    let known = UNGIVEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(key.clone())
        .or_default()
        .known(&blobs, now);
    let asked: Vec<String> = blobs
        .into_iter()
        .filter(|blob| !known.contains(blob))
        .collect();
    let (mut absent, alone) = absent_of(asked, |set| {
        git.object_ids(set).map_err(|error| error.message())
    })?;
    UNGIVEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(key)
        .or_default()
        .note(alone, now);
    absent.extend(known);
    Ok(absent)
}

/// G1063: the blobs of `blobs` the store lacks after `ask`, and those of them that were the only
/// blob their ask lacked. `ask` is one `cat-file --batch-check`: the store fetches the absent
/// blobs by id in one fetch (G104b). That fetch fails whole when the remote lacks any one of them,
/// and then every blob it asked for reads absent. So a set with two or more absent blobs is asked
/// again in halves, until each absent blob is the only one its ask lacked. After [`ASKS`] asks, a
/// set not yet asked counts as absent.
///
/// # Errors
///
/// The error of `ask`.
fn absent_of(
    blobs: Vec<String>,
    mut ask: impl FnMut(&[String]) -> Result<Vec<Option<String>>, String>,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let (mut absent, mut alone) = (BTreeSet::new(), BTreeSet::new());
    let mut sets = vec![blobs];
    let mut asks = 0;
    while let Some(set) = sets.pop() {
        if set.is_empty() {
            continue;
        }
        if asks == ASKS {
            absent.extend(set);
            continue;
        }
        asks += 1;
        let answers = ask(&set)?;
        let mut lacked: Vec<String> = set
            .into_iter()
            .zip(answers)
            .filter_map(|(blob, answer)| answer.is_none().then_some(blob))
            .collect();
        if lacked.len() < 2 {
            alone.extend(lacked.iter().cloned());
            absent.extend(lacked);
        } else {
            let high = lacked.split_off(lacked.len() / 2);
            sets.push(high);
            sets.push(lacked);
        }
    }
    Ok((absent, alone))
}

/// The shard commit of `tree` on the parent of `shard`, recording `names` of its entries, signed
/// when a signer is given.
fn commit(
    git: &Git,
    signer: Option<&Signer>,
    tree: &str,
    shard: &Shard<'_>,
    names: usize,
) -> Result<String, String> {
    let mut args: Vec<String> = signer.map(Signer::config_args).unwrap_or_default();
    args.extend(["commit-tree".to_owned(), tree.to_owned()]);
    if let Some(parent) = shard.parent {
        args.extend(["-p".to_owned(), parent.to_owned()]);
    }
    args.push(
        if signer.is_some() {
            "-S"
        } else {
            "--no-gpg-sign"
        }
        .to_owned(),
    );
    args.extend([
        "-m".to_owned(),
        format!("compact {names} names into {}", shard.index),
    ]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let identity: Vec<(String, String)> = signer.map_or_else(
        || {
            RECORD_IDENTITY
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        },
        Signer::identity,
    );
    let envs: Vec<(&str, &str)> = identity
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    git.run_with(&args, &envs, None)
        .map_err(|error| error.message())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    /// A push that lost its shard to another runner says so in one line; any other refusal
    /// keeps Git's words. Guard to mutate: have `lost_race` accept every rejected line.
    #[test]
    fn a_push_that_lost_its_shard_says_so_in_one_line() {
        let moved = vec![("refs/bay/landed/aaaa".to_owned(), "a1".to_owned())];
        let said = |refusal: &str| refused_push(refusal, &moved, Duration::from_secs(1), None);
        let race = "git push failed: To ssh://host/store.git\n \
                    ! [rejected]  a1 -> refs/bay/landed-index/107 (stale info)\n \
                    ! [rejected]  b1 -> refs/bay/landed-index/116 (atomic push failed)\n\
                    error: failed to push some refs";
        let line = said(race);
        assert!(line.contains("another runner"), "{line}");
        assert_eq!(line.lines().count(), 1, "{line}");
        // A refusal of another kind beside the lost shard is named in full.
        let other = format!("{race}\n ! [remote rejected] c1 -> refs/bay/landed/aaaa (disk full)");
        assert!(said(&other).contains("disk full"));
        assert!(said("fatal: unable to access the host").contains("unable to access"));
    }

    /// G1428: a race the host words itself, in its hook or in Git's transaction, is the same race,
    /// and a fault of another kind beside it is told in full. Guards to mutate, in `lost_race`:
    /// `raced` saying `false`, `any` for its `all`, or a peer's line taken with any reason.
    #[test]
    fn a_race_the_host_words_itself_says_so_in_one_line() {
        let moved = vec![("refs/bay/changes/aaaa".to_owned(), "a1".to_owned())];
        let dir = tempfile::tempdir().unwrap();
        let held_out = dir.path().join("refused");
        let said =
            |refusal: &str| refused_push(refusal, &moved, Duration::from_secs(1), Some(&held_out));
        let peer = "git push -q --atomic origin :refs/bay/changes/aaaa failed: remote: bay: bay origin: \
                    refs/bay/changes/aaaa moved on the peer (stale info), and another push moves it here";
        let value = "git push -q --atomic origin :refs/bay/changes/aaaa failed: remote: error: cannot \
                     lock ref 'refs/bay/changes/aaaa': is at b0ff02c4 but expected 7799c9b3";
        let refs = |why: &str| {
            format!(
                "To ssh://host/store.git\n ! [remote rejected]  refs/bay/changes/aaaa ({why})\n \
                 ! [remote rejected]  a1 -> refs/bay/landed-index/7 ({why})\n\
                 error: failed to push some refs"
            )
        };
        let again = "git push failed: remote: bay: bay origin: moved on the peer (stale info): \
                     refs/bay/changes/aaaa [rejected] (stale info)";
        for (words, why) in [
            (peer, "pre-receive hook declined"),
            (again, "pre-receive hook declined"),
            (value, "atomic transaction failed"),
        ] {
            let line = said(&format!("{words}\n{}", refs(why)));
            assert!(line.contains("nothing is lost"), "{line}");
            assert_eq!(line.lines().count(), 1, "{line}");
            // The name is not held out of the next pushes: it moved, the host can lock it.
            assert!(!held_out.exists(), "{line}");
            let beside = format!("{words}\nremote: bay: the disk is full\n{}", refs(why));
            assert!(said(&beside).contains("the disk is full"));
            let _ = std::fs::remove_file(&held_out);
        }
        // A peer that refuses a ref it cannot lock is at fault, whatever moved beside it.
        let locked = format!(
            "{}\n{}",
            again.replace(
                "[rejected] (stale info)",
                "[remote rejected] (cannot lock ref 'refs/bay/changes/aaaa': File exists)"
            ),
            refs("pre-receive hook declined")
        );
        assert!(said(&locked).contains("File exists"));
        // The hook's own refusal, with no ref that moved, keeps its words.
        let hook = format!("remote: bay: no\n{}", refs("pre-receive hook declined"));
        assert!(said(&hook).contains("remote: bay: no"));
    }

    use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

    use super::{
        ASKS, FIRST, HOLD, KEPT, Over, PUSH_MAX, PUSH_MIN, REFUSED_STANDS, TARGET, Timed,
        UNGIVEN_FOR, Ungiven, absent_of, batch, compactable, cost, counted, forgotten, index_ref,
        keep, landed_of, lifted, loose, name_of, order, owned, path, pushes, record_file, refuse,
        refused, refused_push, runners, shard, sized, target_of, to_cut, unheld_landed, unlockable,
    };
    use crate::change::{HeldChain, IntentClaim};
    use crate::git::{Git, take_times};
    use crate::names::{CHANGES, LANDED, REQUESTS};

    /// G1114: a request or a marker the remote lists of a change whose chain it does not list, and
    /// that no chain this store holds is of, is loose; one of a listed chain is not, nor a landed
    /// claim or a shard.
    #[test]
    fn a_request_or_a_marker_of_an_unlisted_chain_is_loose() {
        let remote: HashMap<String, String> = [
            ("refs/bay/requests/aaaa", "1"),
            ("refs/bay/landed/aaaa", "2"),
            ("refs/bay/requests/bbbb", "3"),
            ("refs/bay/changes/bbbb", "4"),
            ("refs/bay/landed-intent/cc/1", "5"),
            ("refs/bay/landed-index/7", "6"),
        ]
        .into_iter()
        .map(|(name, target)| (name.to_owned(), target.to_owned()))
        .collect();
        assert_eq!(
            loose(&[], &remote),
            vec![
                ("refs/bay/landed/aaaa".to_owned(), "2".to_owned()),
                ("refs/bay/requests/aaaa".to_owned(), "1".to_owned()),
            ]
        );
    }

    /// G1117: a landed claim the remote lists whose publication names a change whose chain it does
    /// not list goes, and its claim with it; not one of a listed chain or of a chain this store
    /// holds, one whose claim a chain here holds, or one whose publication this store did not read.
    #[test]
    fn a_landed_claim_of_an_unlisted_chain_goes_with_its_claim() {
        let remote: HashMap<String, String> = [
            ("refs/bay/landed-intent/aa/1", "p1"),
            ("refs/bay/intent/aa/1", "c1"),
            ("refs/bay/landed-intent/bb/1", "p2"),
            ("refs/bay/intent/bb/1", "c2"),
            ("refs/bay/changes/bbbb", "4"),
            ("refs/bay/landed-intent/cc/1", "p3"),
            ("refs/bay/landed-intent/dd/2", "p4"),
            ("refs/bay/landed-intent/ee/1", "p5"),
            ("refs/bay/landed-intent/ff/1", "p6"),
            ("refs/bay/intent/gg/1", "c7"),
        ]
        .into_iter()
        .map(|(name, target)| (name.to_owned(), target.to_owned()))
        .collect();
        let changes: HashMap<String, String> = [
            ("p1", "aaaa"),
            ("p2", "bbbb"),
            ("p4", "dddd"),
            ("p5", "eeee"),
            ("p6", "ffff"),
        ]
        .into_iter()
        .map(|(commit, id)| (commit.to_owned(), id.to_owned()))
        .collect();
        // A chain here holds the claim ff/1, which the change ffff of its publication never held.
        let mut claimed = held("gggg", "landed", false);
        claimed.record.claim = Some(IntentClaim {
            hash: "ff".to_owned(),
            generation: 1,
        });
        let chains = [held("eeee", "landed", false), claimed];
        let unheld = unheld_landed(&chains, &remote);
        assert_eq!(
            unheld,
            [
                ("aa/1", "p1"),
                ("bb/1", "p2"),
                ("cc/1", "p3"),
                ("dd/2", "p4"),
                ("ee/1", "p5"),
            ]
        );
        let claim = |name: &str, target: &str, id: &str| {
            (name.to_owned(), target.to_owned(), id.to_owned())
        };
        assert_eq!(
            landed_of(&chains, &remote, &unheld, &changes),
            [
                claim("refs/bay/landed-intent/aa/1", "p1", "aaaa"),
                claim("refs/bay/intent/aa/1", "c1", "aaaa"),
                claim("refs/bay/landed-intent/dd/2", "p4", "dddd"),
            ]
        );
    }

    /// G1356. The guards to mutate: each of the three conditions of `stale_markers`.
    #[test]
    fn a_marker_goes_only_when_the_remote_dropped_it_into_a_shard_and_its_chain_is_gone() {
        let refs = |names: &[&str]| -> Vec<(String, String)> {
            names
                .iter()
                .map(|name| ((*name).to_owned(), "1".to_owned()))
                .collect()
        };
        let local = refs(&[
            "refs/bay/changes/held",
            "refs/bay/landed/held",
            "refs/bay/landed/gone",
            "refs/bay/landed/kept",
            "refs/bay/intent/aa/1",
            "refs/bay/intent/bb/1",
        ]);
        let mut remote = vec!["refs/bay/landed/kept".to_owned()];
        for name in ["held", "gone", "kept"] {
            remote.push(index_ref(&format!("refs/bay/landed/{name}")));
        }
        remote.push(index_ref("refs/bay/intent/aa/1"));
        assert!(!remote.contains(&index_ref("refs/bay/intent/bb/1")));
        let remote = remote
            .into_iter()
            .map(|name| (name, "1".to_owned()))
            .collect();
        assert_eq!(
            super::stale_markers(&local, &remote),
            refs(&["refs/bay/landed/gone", "refs/bay/intent/aa/1"])
        );
    }

    /// G923: a name sits at `<hh>/<name>` in its shard, and a shard written flat still reads.
    #[test]
    fn a_name_has_one_shard_and_one_path() {
        let name = "refs/bay/landed/abcdefgh";
        assert_eq!(
            index_ref(name),
            format!("refs/bay/landed-index/{}", shard(name))
        );
        let flat = "refs%2Fbay%2Flanded%2Fabcdefgh";
        let at = path(name);
        let (hh, rest) = at.split_once('/').expect("two levels");
        assert_eq!((hh.len(), rest), (2, flat));
        assert_eq!(name_of(&at).as_deref(), Some(name));
        assert_eq!(name_of(flat).as_deref(), Some(name));
        let other = if hh == "00" { "01" } else { "00" };
        assert_eq!(name_of(&format!("{other}/{flat}")), None);
        assert_eq!(target_of(&at).as_deref(), Some(name));
        assert_eq!(target_of(flat).as_deref(), Some(name));
        assert!(compactable(name));
        assert!(compactable("refs/bay/landed-intent/0123/1"));
        assert!(!compactable("refs/bay/landed-index/7"));
    }

    /// G1098: what the shards record for a dozen names in about as many shards is read with one
    /// listing of the shards' tips, not one `rev-parse` of each (one may resolve the store), and
    /// just the names a shard records are forgotten.
    #[test]
    fn the_shards_a_read_needs_are_listed_at_once() {
        let dir = tempfile::TempDir::new().unwrap();
        let run = |index: Option<&std::path::Path>, args: &[&str]| -> String {
            let mut git = std::process::Command::new("git");
            git.arg("-C")
                .arg(dir.path())
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.invalid");
            if let Some(index) = index {
                git.env("GIT_INDEX_FILE", index);
            }
            let out = git.output().unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        run(None, &["init", "-q"]);
        let empty = run(None, &["mktree"]);
        let target = run(None, &["commit-tree", "-m", "t", empty.as_str()]);
        std::fs::write(dir.path().join("record"), format!("{target}\n")).unwrap();
        let blob = run(None, &["hash-object", "-w", "record"]);
        let names: Vec<String> = (0..12).map(|n| format!("{LANDED}n{n}")).collect();
        let (recorded, unrecorded) = names.split_at(6);
        let mut shards: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for name in recorded {
            shards
                .entry(index_ref(name))
                .or_default()
                .push(name.as_str());
        }
        for (number, (index, names)) in shards.iter().enumerate() {
            let file = dir.path().join(format!("index-{number}"));
            for name in names {
                let entry = format!("100644,{blob},{}", path(name));
                run(
                    Some(file.as_path()),
                    &["update-index", "--add", "--cacheinfo", entry.as_str()],
                );
            }
            let tree = run(Some(file.as_path()), &["write-tree"]);
            let commit = run(None, &["commit-tree", "-m", "shard", tree.as_str()]);
            run(None, &["update-ref", index.as_str(), commit.as_str()]);
        }
        let held: Vec<(String, String)> = names
            .iter()
            .map(|name| (name.clone(), target.clone()))
            .collect();
        for name in &names {
            run(None, &["update-ref", name.as_str(), target.as_str()]);
        }
        let git = Git::new(dir.path());
        let _ = take_times(usize::MAX);
        let gone = forgotten(&git, &held).unwrap();
        let times = take_times(usize::MAX);
        let count = |command: &str| -> u32 {
            times
                .split(", ")
                .find_map(|time| {
                    let (_, rest) = time.strip_prefix(command)?.split_once(" x")?;
                    rest.split(' ').next()?.parse().ok()
                })
                .unwrap_or(0)
        };
        assert!(count("rev-parse ") <= 1, "{times}");
        assert_eq!(count("for-each-ref "), 1, "{times}");
        assert_eq!(gone, recorded.iter().cloned().collect::<HashSet<_>>());
        for name in recorded {
            assert!(
                run(None, &["for-each-ref", name.as_str()]).is_empty(),
                "{name} stayed"
            );
        }
        for name in unrecorded {
            assert_eq!(run(None, &["rev-parse", name.as_str()]), target);
        }
    }

    /// G921: a chain and a request move with their record, a tree whose `target` names the ref's.
    #[test]
    fn a_chain_and_a_request_move_with_their_record() {
        let chain = "refs/bay/changes/abcdefgh";
        assert!(compactable(chain));
        assert_eq!(record_file(chain), Some("change.json"));
        assert_eq!(
            record_file("refs/bay/requests/abcdefgh"),
            Some("request.json")
        );
        assert_eq!(record_file("refs/bay/landed/abcdefgh"), None);
        assert_eq!(
            target_of(&format!("{}/target", path(chain))).as_deref(),
            Some(chain)
        );
        assert_eq!(target_of(&path(chain)), None);
        assert_eq!(target_of(&format!("{}/log", path(chain))), None);
        assert_eq!(target_of("refs%2Fbay%2Fchanges%2Fabcdefgh"), None);
    }

    /// A push's names fall as the remote's refs grow, so its cost on the git client
    /// (about 1 µs a name for each remote ref) stays near two seconds.
    #[test]
    fn a_push_costs_at_most_its_pairs() {
        assert_eq!(batch(60_000), 33);
        assert_eq!(batch(1_000), 2_000);
        assert_eq!(batch(0), PUSH_MAX);
        assert_eq!(batch(10), PUSH_MAX);
        assert_eq!(batch(10_000_000), PUSH_MIN);
    }

    /// A runner takes the shards in an order of its own: the shard it takes first
    /// from every shard is the one it takes first from any list that holds it, whatever else the
    /// list holds (two runners' lists differ), and once that shard is gone it takes the
    /// next in its order.
    #[test]
    fn a_runner_takes_the_shards_in_an_order_of_its_own() {
        let me = "refs/bay/executor/exec-1";
        let alone = [me];
        let every: Vec<u8> = (0..=255).collect();
        let first = order(&every, me, &alone)[0];
        for list in [vec![first], vec![0, first, 255], vec![first, 7, 9, 200]] {
            assert_eq!(order(&list, me, &alone)[0], first, "{list:?}");
        }
        let rest: Vec<u8> = every.iter().copied().filter(|&s| s != first).collect();
        let next = order(&rest, me, &alone)[0];
        assert_ne!(next, first);
        assert_eq!(order(&[next, first], me, &alone), [first, next]);
        assert_eq!(order(&[7], me, &alone), [7]);
        assert_eq!(order(&[], me, &alone), Vec::<u8>::new());
    }

    /// Runners of different names seldom take one shard first; no rank and no view
    /// of the live runners sends two to one. Of 64 runners over every shard, each reading only
    /// itself, about one pair in 256 meets: here at most one in 64. Runners that list
    /// each other and own a shard never do (one that owns none takes another's last).
    #[test]
    fn runners_of_different_names_seldom_take_one_shard() {
        let every: Vec<u8> = (0..=255).collect();
        let names: Vec<String> = (0..64)
            .map(|n| format!("refs/bay/executor/exec-{n}"))
            .collect();
        let listed: Vec<&str> = names.iter().map(String::as_str).collect();
        let met = |firsts: &[u8]| {
            (0..firsts.len())
                .flat_map(|a| (a + 1..firsts.len()).map(move |b| (a, b)))
                .filter(|&(a, b)| firsts[a] == firsts[b])
                .count()
        };
        let pairs = names.len() * (names.len() - 1) / 2;
        let alone: Vec<u8> = names
            .iter()
            .map(|me| order(&every, me, &[me.as_str()])[0])
            .collect();
        assert!(
            met(&alone) * 64 <= pairs,
            "{} of {pairs} pairs",
            met(&alone)
        );
        let together: Vec<u8> = names
            .iter()
            .filter(|me| owned(me, &listed).contains(&true))
            .map(|me| order(&every, me, &listed)[0])
            .collect();
        assert!(together.len() > 48, "{together:?}");
        assert_eq!(met(&together), 0, "{together:?}");
    }

    /// The runners the remote lists own every shard, each shard one of them, whichever
    /// of them asks; a runner whose presence the remote does not list yet counts itself, and a ref
    /// that is no presence is no runner. A runner takes its own shards first, highest first, then
    /// the others' in the order their owners take them, from the last.
    #[test]
    fn every_shard_has_one_owner_among_the_listed_runners() {
        let names: Vec<String> = (1..=4)
            .map(|n| format!("refs/bay/executor/exec-{n}"))
            .collect();
        let mut listed: Vec<&str> = names.iter().map(String::as_str).collect();
        listed.push("refs/bay/landed/abc");
        let all = runners(listed.iter().copied(), &names[0]);
        assert_eq!(all, names.iter().map(String::as_str).collect::<Vec<_>>());
        let owners: Vec<[bool; 256]> = names.iter().map(|me| owned(me, &all)).collect();
        for shard in 0..256 {
            let count = owners.iter().filter(|mine| mine[shard]).count();
            assert_eq!(count, 1, "shard {shard}");
        }
        assert!(
            owners
                .iter()
                .all(|mine| mine.iter().filter(|&&o| o).count() > 16)
        );
        let alone = runners(listed[1..].iter().copied(), &names[0]);
        assert_eq!(alone.len(), 4, "{alone:?}");
        assert_eq!(owned(&names[0], &[names[0].as_str()]), [true; 256]);
        let every: Vec<u8> = (0..=255).collect();
        let (me, other) = (&names[0], &names[1]);
        let mine = order(&every, me, &all);
        let theirs = order(&every, other, &all);
        let own = owners[0].iter().filter(|&&o| o).count();
        assert!(
            mine[..own]
                .iter()
                .all(|&shard| owners[0][usize::from(shard)])
        );
        let of_other: Vec<u8> = theirs
            .iter()
            .copied()
            .filter(|&shard| owners[1][usize::from(shard)])
            .collect();
        let taken_by_me: Vec<u8> = mine[own..]
            .iter()
            .copied()
            .filter(|&shard| owners[1][usize::from(shard)])
            .collect();
        let mut last_first = of_other.clone();
        last_first.reverse();
        assert_eq!(
            taken_by_me, last_first,
            "its shards, from the last its owner takes"
        );
    }

    /// A store's hold lasts [`HOLD`] from the end of its last push that stands, and
    /// none holds with no push standing.
    #[test]
    fn a_hold_ends_its_time_after_the_last_push() {
        let now = 1_800_000_000;
        let push = |ended: u64| Timed {
            names: 3,
            took: Duration::from_secs(9),
            ended,
            listed: 100,
        };
        let hold = HOLD.as_secs();
        assert!(lifted(&[], now), "no push stands");
        assert!(!lifted(&[push(now - 60)], now));
        assert!(!lifted(&[push(now - hold - 60), push(now - hold + 1)], now));
        assert!(lifted(&[push(now - 60), push(now - hold)], now));
    }

    /// A push of one size is sized by its time: the first moves FIRST names; a push
    /// under the target grows the next towards it, at most twice, and by one at the least; a push
    /// over the target shrinks the next, and one over twice the target halves it; never none,
    /// never past the bound of the remote's refs.
    #[test]
    fn a_push_is_sized_by_the_last_push_time() {
        let secs = Duration::from_secs;
        assert_eq!(sized(&[], 60_000), FIRST);
        assert_eq!(sized(&[(4, secs(5))], 60_000), 8, "twice, never more");
        assert_eq!(sized(&[(4, TARGET / 2 * 3)], 60_000), 2);
        assert_eq!(sized(&[(10, TARGET)], 60_000), 10, "on target: the same");
        assert_eq!(sized(&[(33, secs(35))], 60_000), 16, "over twice: half");
        assert_eq!(sized(&[(1, secs(60))], 60_000), 1, "never none");
        assert_eq!(
            sized(&[(30, secs(1))], 60_000),
            batch(60_000),
            "the bound holds"
        );
        assert_eq!(sized(&[(0, Duration::ZERO)], 1_000), 1);
        assert_eq!(
            sized(&[(1, Duration::from_millis(9600))], 60_000),
            2,
            "under the target, one more name, so the next push can part the fixed cost"
        );
    }

    /// (About 9 s a push and 0.6 s a name into a host that forwards each push upstream
    /// shrank each push to one to four names): a push's fixed cost is not charged a name. The fit aims
    /// the next push at the target; a push over the target never grows the next.
    #[test]
    fn a_fixed_cost_is_not_charged_a_name() {
        let ms = Duration::from_millis;
        assert_eq!(
            cost(&[(4, ms(10_400)), (8, ms(12_800))]),
            Some((ms(8_000), ms(600)))
        );
        assert_eq!(cost(&[(4, ms(9_400)), (4, ms(9_800))]), None, "one size");
        assert_eq!(
            sized(&[(4, ms(9_400)), (8, ms(9_800))], 60_000),
            16,
            "9 s fixed and 0.1 s a name: twice the last"
        );
        assert_eq!(
            sized(&[(4, ms(10_400)), (8, ms(12_800))], 60_000),
            11,
            "8 s fixed and 0.6 s a name: as many as take the target"
        );
        assert_eq!(
            sized(&[(4, ms(10_400)), (8, ms(16_000))], 60_000),
            7,
            "over the target: fewer than the last"
        );
        let (fixed, each) = cost(&[(8, ms(9_000)), (4, ms(12_000))]).unwrap();
        assert_eq!(
            each,
            Duration::from_micros(1),
            "more names, less time: a name costs 1 µs"
        );
        assert_eq!(
            fixed,
            ms(9_000),
            "the fixed cost is at most the quickest push"
        );
    }

    #[test]
    fn a_push_record_reads_back_and_keeps_the_last() {
        let dir = std::env::temp_dir().join(format!("bay-push-record-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("compaction-push");
        let now = 1_800_000_000;
        assert!(pushes(&record, now).is_empty(), "no push yet");
        std::fs::write(&record, format!("12 8500 {now}\n")).unwrap();
        let read = pushes(&record, now);
        assert_eq!(
            (read.len(), read[0].names, read[0].took),
            (1, 12, Duration::from_millis(8500))
        );
        assert_eq!(read[0].listed, 0, "a line an older bay wrote");
        std::fs::write(&record, format!("12 8500 {now} 61000\n")).unwrap();
        assert_eq!(pushes(&record, now)[0].listed, 61_000);
        std::fs::write(&record, "12 8500\n").unwrap();
        assert!(pushes(&record, now).is_empty(), "a record without its end");
        for names in 1..=KEPT + 2 {
            keep(&record, (names, Duration::from_millis(1000)), now, names);
        }
        let kept: Vec<usize> = pushes(&record, now).iter().map(|push| push.names).collect();
        assert_eq!(
            kept,
            (3..=KEPT + 2).collect::<Vec<_>>(),
            "the last KEPT, oldest first"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A name the host could not lock is read from the refusal, a relayed one too,
    /// and stands out of the pushes for a day; a name the refusal does not name is not held out.
    #[test]
    fn a_name_the_host_could_not_lock_stands_out_for_a_day() {
        let moved = vec![
            ("refs/bay/changes/aaaa".to_owned(), "1".to_owned()),
            ("refs/bay/landed/bbbb".to_owned(), "2".to_owned()),
        ];
        let direct = " ! [remote rejected]     refs/bay/changes/aaaa (cannot lock ref 'refs/bay/changes/aaaa': unable to resolve reference 'refs/bay/changes/aaaa')";
        assert_eq!(unlockable(direct, &moved), ["refs/bay/changes/aaaa"]);
        let relayed = "remote: bay: bay origin: moved on the hosted remote (stale info): refs/bay/landed/bbbb [remote rejected] (cannot lock ref 'refs/bay/landed/bbbb': unable to resolve reference 'refs/bay/landed/bbbb')";
        assert_eq!(unlockable(relayed, &moved), ["refs/bay/landed/bbbb"]);
        assert_eq!(unlockable("stale info", &moved), [""; 0]);

        let dir = std::env::temp_dir().join(format!("bay-refused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("compaction-refused");
        let now = 1_800_000_000;
        assert!(refused(&record, now).is_empty(), "none refused yet");
        refuse(&record, &["refs/bay/changes/aaaa"], now);
        refuse(&record, &["refs/bay/landed/bbbb"], now + 60);
        let day = REFUSED_STANDS.as_secs();
        let held: Vec<String> = refused(&record, now + day - 1).into_keys().collect();
        assert_eq!(held, ["refs/bay/changes/aaaa", "refs/bay/landed/bbbb"]);
        let held: Vec<String> = refused(&record, now + day).into_keys().collect();
        assert_eq!(
            held,
            ["refs/bay/landed/bbbb"],
            "a day on, the first is tried again"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_count_stands_only_under_the_budget_it_was_made_against() {
        let dir = std::env::temp_dir().join(format!("bay-counted-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("under-ref-budget");
        assert!(!counted(&marker, 100_000, 10), "no count yet");
        std::fs::write(&marker, "").unwrap();
        assert!(
            !counted(&marker, 100_000, 10),
            "a count that names no budget"
        );
        std::fs::write(&marker, "100000").unwrap();
        assert!(!counted(&marker, 100_000, 10), "a count that names no refs");
        std::fs::write(&marker, "100000 30000 10\n").unwrap();
        assert!(counted(&marker, 100_000, 10));
        assert!(
            !counted(&marker, 56_000, 10),
            "the budget was lowered since"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S4 (an hour's landings at one every three seconds are 8,400 refs, past a budget of 5,000):
    /// a count under the budget stands while the chains the store took since, at the refs a chain
    /// it counted, fit in the room it left under the budget; chains the store dropped since take
    /// no room.
    #[test]
    fn a_count_stands_only_while_the_chains_since_fit_under_the_budget() {
        let dir = std::env::temp_dir().join(format!("bay-counted-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("under-ref-budget");
        // 3,500 refs for 500 chains, 7 a chain: room for 214 chains under 5,000.
        std::fs::write(&marker, "5000 3500 500\n").unwrap();
        assert!(counted(&marker, 5_000, 500));
        assert!(counted(&marker, 5_000, 714), "214 chains more: 1,498 refs");
        assert!(!counted(&marker, 5_000, 715), "215 chains more: 1,505 refs");
        assert!(counted(&marker, 5_000, 400), "chains dropped since");
        std::fs::write(&marker, "5000 30 0\n").unwrap();
        assert!(
            counted(&marker, 5_000, 1),
            "no chain then: each new one counts all its refs"
        );
        assert!(!counted(&marker, 5_000, 200));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// (Seen 2026-11-26: a record that held a push timed at another hour's
    /// load, 21.5 s, kept one runner's batches at one to four names): a push that ended an hour ago
    /// or more leaves the fit, so the next push is sized by the pushes of this hour alone.
    #[test]
    fn a_push_timed_an_hour_ago_leaves_the_fit() {
        let dir = std::env::temp_dir().join(format!("bay-push-aged-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("compaction-push");
        let now = 1_800_000_000;
        let ms = Duration::from_millis;
        let old = now - 3600;
        std::fs::write(
            &record,
            format!("3 21542 {old}\n1 9000 {}\n2 9500 {}\n", now - 120, now - 60),
        )
        .unwrap();
        let read: Vec<(usize, Duration)> = pushes(&record, now)
            .iter()
            .map(|push| (push.names, push.took))
            .collect();
        assert_eq!(read, [(1, ms(9000)), (2, ms(9500))]);
        assert_eq!(sized(&read, 60_000), 4, "fitted on this hour: 8.5 s fixed");
        assert_eq!(
            sized(&[(3, ms(21_542)), (1, ms(9000)), (2, ms(9500))], 60_000),
            2,
            "the old push would have pinned it"
        );
        std::fs::write(&record, format!("2 60000 {old}\n")).unwrap();
        assert_eq!(pushes(&record, now), Vec::new());
        keep(&record, (4, ms(7000)), now, 60_000);
        let kept = std::fs::read_to_string(&record).unwrap();
        assert_eq!(
            kept,
            format!("4 7000 {now} 60000\n"),
            "the old push is not kept"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A change `id` of `state`, its chain cut by retention when `cut`.
    fn held(id: &str, state: &str, cut: bool) -> HeldChain {
        let record = serde_json::from_value(serde_json::json!({
            "schema": "bay.change/1", "id": id,
            "intent": {"reference": id, "revision": "1"},
            "actor": {"name": "agent", "session": "s"},
            "base_first": "b", "base": "b", "observed_remote": "b",
            "declared_inputs": [], "state": state, "retention_cut": cut,
        }))
        .unwrap();
        HeldChain {
            id: id.to_owned(),
            head: String::new(),
            committed: 0,
            record,
        }
    }

    /// S4: over the budget, a pass cuts the oldest changes that ended inside the window, as many as
    /// the remote's excess needs past the refs that already wait to move; never one owed a post
    /// check, none when what is owed cannot be read, and none under no budget.
    #[test]
    fn over_the_budget_the_oldest_ended_changes_are_cut_first() {
        // Four landed changes, oldest first, each with its chain, request and marker on the
        // remote; a cut abandoned change whose chain and request wait to move; and the registry.
        let mut chains: Vec<HeldChain> = ["a", "b", "c", "d"]
            .iter()
            .map(|id| held(id, "landed", false))
            .collect();
        chains.push(held("e", "abandoned", true));
        let mut remote = HashMap::new();
        for id in ["a", "b", "c", "d", "e"] {
            for prefix in [CHANGES, REQUESTS, LANDED] {
                if id != "e" || prefix != LANDED {
                    remote.insert(format!("{prefix}{id}"), "t".to_owned());
                }
            }
        }
        remote.insert("refs/bay/registry".to_owned(), "t".to_owned());
        let over = |budget| Over {
            remote: remote.clone(),
            budget,
        };
        let within: Vec<String> = ["a", "b", "c", "d"].map(str::to_owned).to_vec();
        let none = BTreeSet::new();
        let owed_none = || Some(BTreeSet::new());

        // 15 refs over a budget of 10: e's 2 wait, and a's 3 cover the rest.
        assert_eq!(to_cut(&over(10), &chains, &within, &none, owed_none), ["a"]);
        assert_eq!(
            to_cut(&over(8), &chains, &within, &none, owed_none),
            ["a", "b"]
        );
        let owed = || Some(BTreeSet::from(["a".to_owned()]));
        assert_eq!(
            to_cut(&over(8), &chains, &within, &none, owed),
            ["b", "c"],
            "a change owed a post check is passed over"
        );
        let due = BTreeSet::from(["a".to_owned()]);
        assert_eq!(
            to_cut(&over(8), &chains, &within[1..], &due, owed_none),
            ["b"],
            "a change the window cuts this pass waits to move"
        );
        assert!(
            to_cut(&over(13), &chains, &within, &none, || unreachable!(
                "what is owed is read only when a cut is needed"
            ))
            .is_empty(),
            "the refs that wait to move cover the excess"
        );
        assert!(
            to_cut(&over(8), &chains, &within, &none, || None).is_empty(),
            "what is owed is unread"
        );
        assert!(
            to_cut(&over(0), &chains, &within, &none, owed_none).is_empty(),
            "no budget"
        );
    }

    /// G1063: a fetch the remote fails whole reads every blob it asked for absent, so a set with
    /// two or more absent blobs is asked again in halves, until each lost blob is the only one its
    /// ask lacked; after `ASKS` asks, a set not yet asked counts as absent.
    #[test]
    fn a_set_whose_fetch_fails_whole_is_asked_again_in_halves() {
        let blobs: Vec<String> = (0..40_u32).map(|n| format!("{n:040x}")).collect();
        let lost = BTreeSet::from([blobs[3].clone(), blobs[29].clone()]);
        let mut held = BTreeSet::new();
        let mut asks = 0;
        let (absent, alone) = absent_of(blobs.clone(), |set| {
            asks += 1;
            if !set.iter().any(|blob| lost.contains(blob)) {
                held.extend(set.iter().cloned());
            }
            Ok(set
                .iter()
                .map(|blob| held.contains(blob).then(|| blob.clone()))
                .collect())
        })
        .unwrap();
        assert_eq!(absent, lost);
        assert_eq!(alone, lost);
        assert!(asks < ASKS, "{asks} asks");

        let mut asks = 0;
        let (absent, alone) = absent_of(blobs.clone(), |set| {
            asks += 1;
            Ok(vec![None; set.len()])
        })
        .unwrap();
        assert_eq!(asks, ASKS);
        assert_eq!(absent.len(), blobs.len());
        assert!(!alone.is_empty() && alone.len() < blobs.len(), "{alone:?}");
    }

    /// G1063: a blob the remote did not give counts as absent, unasked, for `UNGIVEN_FOR`.
    #[test]
    fn a_blob_the_remote_did_not_give_is_not_asked_again_within_the_hour() {
        let mut ungiven = Ungiven::default();
        let now = std::time::Instant::now();
        let (lost, other) = ("a".repeat(40), "b".repeat(40));
        ungiven.note(BTreeSet::from([lost.clone()]), now);
        let blobs = [lost.clone(), other];
        assert_eq!(
            ungiven.known(
                &blobs,
                now + UNGIVEN_FOR.saturating_sub(Duration::from_secs(1))
            ),
            BTreeSet::from([lost])
        );
        assert!(ungiven.known(&blobs, now + UNGIVEN_FOR).is_empty());
    }
}
