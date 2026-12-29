//! Bay ref names.
//!
//! Every id bay puts in a ref name is generated from a fixed alphabet; the names an operator
//! chooses (producer, executor, machine) use lower-case letters, digits and `-`, at most 32
//! characters, never `/`. So no bay ref is a directory of another (Git refuses a ref that is
//! also a directory of another, on both backends), and `<producer>/<id>` parses at its one `/`.

// Every bay ref namespace is spelled here and nowhere else (G103): other modules build their
// names from these constants.

/// Every bay ref but the evidence notes.
pub const BAY: &str = "refs/bay/";
/// bay's notes refs.
pub const NOTES: &str = "refs/notes/bay/";
/// `refs/notes/bay/evidence/<producer>`: evidence records, one notes ref per producer.
pub const EVIDENCE: &str = "refs/notes/bay/evidence/";
/// `refs/bay/changes/<Change-Id>`: a change chain.
pub const CHANGES: &str = "refs/bay/changes/";
/// `refs/bay/requests/<Change-Id>`: the agent-signed requests of a change.
pub const REQUESTS: &str = "refs/bay/requests/";
/// `refs/bay/landed/<Change-Id>`: a change's landing marker.
pub const LANDED: &str = "refs/bay/landed/";
/// `refs/bay/lease/<Change-Id>`: the lease a runner beats while it checks the change's
/// operation, replaced in place (G787, `crate::lease`).
pub const LEASE: &str = "refs/bay/lease/";
/// `refs/bay/branch/<branch>`: what bay did with a branch a runner took in (G1390,
/// `crate::branches`), each answer on the one before it.
pub const BRANCH: &str = "refs/bay/branch/";
/// `refs/bay/branch-tip/<branch>`: a runner's copy of such a branch's tip, local only.
pub const BRANCH_TIP: &str = "refs/bay/branch-tip/";
/// `refs/bay/intent/<hash>/<generation>`: an intent claim.
pub const INTENT: &str = "refs/bay/intent/";
/// `refs/bay/landed-intent/<hash>/<generation>`: a landed intent claim.
pub const LANDED_INTENT: &str = "refs/bay/landed-intent/";
/// `refs/bay/landed-index/<shard>`: compacted markers, and the records of compacted changes
/// (G921).
pub const LANDED_INDEX: &str = "refs/bay/landed-index/";
/// `refs/bay/queue/<n>`: the publication queue.
pub const QUEUE: &str = "refs/bay/queue/";
/// `refs/bay/queue-done/<shard>`: finished queue places.
pub const QUEUE_DONE: &str = "refs/bay/queue-done/";
/// `refs/bay/view-kept/<Change-Id>`: the `HEAD` of a freed view of an ended change, which only
/// that view held (G769), local only.
pub const VIEW_KEPT: &str = "refs/bay/view-kept/";
/// `refs/bay/live/<machine>`: a machine's live summary.
pub const LIVE: &str = "refs/bay/live/";
/// `refs/bay/log/<name>`: an event log.
pub const LOG: &str = "refs/bay/log/";
/// `refs/bay/executor/<executor>`: an executor's presence (G67, `crate::presence`).
pub const EXECUTOR: &str = "refs/bay/executor/";
/// `refs/bay/talk/<agent>/<id>`: talks.
pub const TALK: &str = "refs/bay/talk/";
/// `refs/bay/locks/<hash>`: the lock of one lockable path (`crate::locks`).
pub const LOCKS: &str = "refs/bay/locks/";
/// `refs/bay/fleet/<machine>`: `bay status`'s copy of the remote's live refs.
pub const FLEET: &str = "refs/bay/fleet/";
/// `refs/bay/fleet-executor/<executor>`: `bay status`'s copy of the remote's executor
/// presences (G67), local only.
pub const FLEET_EXECUTOR: &str = "refs/bay/fleet-executor/";
/// `refs/bay/target/<name>`: `bay status`'s copy of the remote's promotion target refs
/// (NEW-5, `crate::target`), local only.
pub const TARGET: &str = "refs/bay/target/";
/// `refs/bay/fetch/<pid>/<Change-Id>`: a fetched remote chain, local only, deleted once read
/// (G781: under the process that wrote it, so `crate::scratch::prune` can tell a leftover).
pub const FETCH: &str = "refs/bay/fetch/";
/// `refs/bay/kept/<Change-Id>/<sha>`: a local chain head the remote's chain moved apart from,
/// set aside before the chain ref moves to the remote's head (G294), local only.
pub const KEPT: &str = "refs/bay/kept/";
/// `refs/bay/fetch-evidence/<pid>/<writer>`: the remote's copy of this machine's own evidence
/// notes ref, local only, while `bay evidence record` compares the two (G781: per process).
pub const FETCH_EVIDENCE: &str = "refs/bay/fetch-evidence/";
/// `refs/bay/fetch-log/<pid>/<executor>`: the remote's copy of this executor's own log, local
/// only, while a refused push of the log is joined to it (G886), deleted once read.
pub const FETCH_LOG: &str = "refs/bay/fetch-log/";
/// `refs/bay/fetch-waiting/<pid>/<Change-Id>`: `bay waiting`'s and `bay approve`'s copy of a
/// remote change chain this store lacks (G280), local only, deleted before the read returns
/// (G781).
pub const FETCH_WAITING: &str = "refs/bay/fetch-waiting/";
/// `refs/bay/census/heads/<branch>`: `bay status --branches`'s copy of the remote's branches,
/// local only, removed when the census ends.
pub const CENSUS: &str = "refs/bay/census/";
/// `refs/bay/archive/heads/<branch>`: the tip of a branch `bay prune` deleted,
/// pushed before the delete so the remote keeps its objects. Create-only on a bay host.
pub const ARCHIVE_HEADS: &str = "refs/bay/archive/heads/";
/// The enrolment registry.
pub const REGISTRY: &str = "refs/bay/registry";
/// `refs/bay-origin/tails` on a hosted remote: its bay origin tails (`crate::origin`), so the
/// hosted remote may lag the origin's bay refs. The origin writes it before it
/// tails and removes it once it works through again. It is outside `refs/bay/`, so no mirror,
/// tail or sweep of bay's refs moves it, and a peer reads it from the hosted remote.
pub const ORIGIN_TAILS: &str = "refs/bay-origin/tails";
/// The names a bay origin keeps about itself: on its hosted remote ([`ORIGIN_TAILS`],
/// [`RELAY_SERVED`], [`ORIGIN_TRUNK`]) and in its own store ([`ORIGIN_STRAY`]). Only the origin
/// writes them.
pub const ORIGIN_MARKS: &str = "refs/bay-origin/";
/// G1073: `refs/bay-origin/relay` on a hosted remote: its bay origin applies the
/// relay requests ([`RELAY`]) of a machine that cannot reach it (`crate::relay`). Every serve
/// writes it, in any mode, while `bay.relay` is not `false`, so the machines write through the
/// relay before the origin tails.
pub const RELAY_SERVED: &str = "refs/bay-origin/relay";
/// G1192: `refs/bay-origin/trunk` on a hosted remote: its bay origin works in `main` mode, so
/// the hosted remote holds none of bay's refs and notes; they are at the origin
/// (`crate::origin::trunk`). The origin writes it before its tail deletes the first of them, and
/// removes it when it leaves the mode.
pub const ORIGIN_TRUNK: &str = "refs/bay-origin/trunk";
/// G1073: `refs/bay-origin/stray/<oid>` in a bay origin: a value another writer
/// wrote over a bay ref on the hosted remote, which the origin did not take, kept for a person to
/// read. It is never sent to the hosted remote.
pub const ORIGIN_STRAY: &str = "refs/bay-origin/stray/";
/// G1166: `refs/bay-origin/epoch` on a hosted remote and in each of its two peer
/// origins: which origin holds the authority now (`crate::origin::peer`). A commit of the empty
/// tree whose message names its number and its holder's URL, each epoch's parent the one before.
/// Only `bay host takeover` moves it on the hosted remote, by compare-and-swap.
pub const ORIGIN_EPOCH: &str = "refs/bay-origin/epoch";
/// G1166: `refs/bay-origin/tailed/state` in the origin that holds the epoch: a commit whose one
/// file, `state`, is its tail state, so its peer knows what the hosted remote held of each ref.
/// It is outside `refs/bay/`, so the tail never sends it.
pub const ORIGIN_TAILED: &str = "refs/bay-origin/tailed/state";
/// G1166: where a follower keeps its copy of the holder's [`ORIGIN_TAILED`].
pub const ORIGIN_PEER_TAILED: &str = "refs/bay-origin/peer-tailed/state";
/// G1204: `refs/bay-origin/handed` in the origin that holds the epoch: the epoch's commit, once it
/// hands it to its peer (`bay host handover`). Its peer's takeover reads it, so it need not wait
/// for the holder to stop answering. It is outside `refs/bay/`, so no copy carries it.
pub const ORIGIN_HANDED: &str = "refs/bay-origin/handed";
/// G1166: `refs/bay-origin/kept/<epoch>/<name>` in an origin: its own value of `<name>` that the
/// holder of `<epoch>` lacked, kept for a person to read when it lost the epoch, or when its
/// takeover took the hosted remote's value instead.
pub const ORIGIN_KEPT: &str = "refs/bay-origin/kept/";
/// G1073: `refs/bay-relay/<machine>/<id>` on a hosted remote: the relay request
/// `id` of `machine`, a commit of the empty tree whose message lists the updates it asks for. It is
/// outside `refs/bay/`, so no mirror, tail or sweep of bay's refs copies or deletes it (R4).
pub const RELAY: &str = "refs/bay-relay/";
/// G1073: `refs/bay-relay-done/<machine>/<id>`: the origin's answer to the request `id`.
pub const RELAY_DONE: &str = "refs/bay-relay-done/";
/// G1073: `refs/bay-relay-seen/`: a machine's local copy of what it reads of the relay.
pub const RELAY_SEEN: &str = "refs/bay-relay-seen/";

/// G1073: whether `name` is a relay name: a request, an answer, or a machine's copy of one.
#[must_use]
pub fn relay_name(name: &str) -> bool {
    [RELAY, RELAY_DONE, RELAY_SEEN]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}
/// G1028: `refs/bay/origin/lag` on a bay origin that mirrors: how far its hosted remote's trunk
/// lags its own, the record `bay host serve` keeps in its git directory, as the message of a
/// commit of the empty tree (`crate::origin`). The tail never sends it to the hosted remote, and
/// a clone's status sweep brings it, so a reader on any box reads the lag.
pub const ORIGIN_LAG: &str = "refs/bay/origin/lag";
/// The refs of the temporary history repository a check with `inputs = ["history"]` reads
/// (G267, `crate::check`): the base the candidate was merged onto, the candidate, and the
/// change's revision. They exist only in that repository, in the check's scratch, and are never
/// in the store or pushed.
pub const CHECK_BASE: &str = "refs/bay/check/base";
pub const CHECK_CANDIDATE: &str = "refs/bay/check/candidate";
pub const CHECK_REVISION: &str = "refs/bay/check/revision";

/// Validates a producer, executor or machine name.
///
/// # Errors
///
/// The name is empty, longer than 32 characters, or has a character outside `a-z 0-9 -`.
pub fn operator_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 32 {
        return Err(format!("the name {name:?} must have 1 to 32 characters"));
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(format!(
            "the name {name:?} may use only lower-case letters, digits and -"
        ));
    }
    Ok(())
}

/// G1363 (seen 2026-12-28: a team's sessions were named with a `_`, no talk reached them, and none
/// of them could be renamed while their person was away): the name a talk knows the actor `name`
/// by, its `_` read as `-`. A talk's recipient is part of a ref name, which has no `_`. Only talk
/// reads a name so: a change's record keeps the name its actor gave.
#[must_use]
pub fn talk_name(name: &str) -> String {
    name.replace('_', "-")
}

fn hex32(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn decimal(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) && !value.starts_with('0')
}

/// Validates a full bay ref name: its namespace and every id or name in it. Refs outside
/// `refs/bay/` and `refs/notes/bay/` are not bay's and pass.
///
/// # Errors
///
/// The name is in a bay namespace but is not a bay ref name.
pub fn bay_ref(name: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("{name} is not a bay ref name: {why}"));
    if let Some(producer) = name.strip_prefix("refs/notes/bay/evidence/") {
        return operator_name(producer).map_err(|why| format!("{name}: {why}"));
    }
    if name.starts_with("refs/notes/bay/") {
        return refuse("bay's notes are refs/notes/bay/evidence/<producer>");
    }
    let Some(rest) = name.strip_prefix("refs/bay/") else {
        return Ok(());
    };
    if rest == "registry" {
        return Ok(());
    }
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["changes" | "requests" | "landed" | "lease", id] => {
            if crate::ids::is_change_id(id) {
                Ok(())
            } else {
                refuse("a change id is 8 characters of lower-case base32")
            }
        }
        ["intent" | "landed-intent", hash, generation] => {
            if hex32(hash) && decimal(generation) {
                Ok(())
            } else {
                refuse("an intent claim is <32 hex>/<generation>")
            }
        }
        ["locks", hash] => {
            if hex32(hash) {
                Ok(())
            } else {
                refuse("a lock is named by 32 hex characters")
            }
        }
        ["landed-index", shard] => {
            // A shard is one byte, in decimal, 0 to 255.
            if *shard == "0" || (decimal(shard) && shard.parse::<u16>().is_ok_and(|n| n < 256)) {
                Ok(())
            } else {
                refuse("a shard is a decimal number from 0 to 255")
            }
        }
        ["queue" | "queue-done", number] => {
            if decimal(number) {
                Ok(())
            } else {
                refuse("a queue place or shard is a decimal number")
            }
        }
        ["talk", who, id] => {
            operator_name(who).map_err(|why| format!("{name}: {why}"))?;
            if crate::talk::is_talk_id(id) {
                Ok(())
            } else {
                refuse("a talk id is 16 characters of lower-case base32")
            }
        }
        // G269: a pruned branch's archive, named by the branch, slashes too.
        ["archive", "heads", branch @ ..] if !branch.is_empty() && !branch.contains(&"") => Ok(()),
        // G1390: the answer to a branch, named by the branch, slashes too.
        ["branch", branch @ ..] if !branch.is_empty() && !branch.contains(&"") => Ok(()),
        ["live" | "log" | "executor", operator] => {
            operator_name(operator).map_err(|why| format!("{name}: {why}"))
        }
        _ => refuse("unknown namespace"),
    }
}

/// Where an executor holds an operation's in-flight objects (G173). Local to the executor's
/// store and never pushed: [`bay_ref`] does not know the namespace, so the host hook refuses
/// it as an unknown one, and no ref of it is a directory of a pushable bay ref.
pub const INFLIGHT_PREFIX: &str = "refs/bay/inflight/";

/// The in-flight ref of the operation `op_id` (`<change id>.<n>`).
///
/// # Errors
///
/// `op_id` is not a change id, a `.` and an operation number.
pub fn inflight_ref(op_id: &str) -> Result<String, String> {
    let plain = op_id
        .split_once('.')
        .is_some_and(|(change, n)| crate::ids::is_change_id(change) && decimal(n));
    if plain {
        Ok(format!("{INFLIGHT_PREFIX}{op_id}"))
    } else {
        Err(format!(
            "the operation id {op_id:?} is not <change id>.<operation number>"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{bay_ref, operator_name, relay_name};

    #[test]
    fn operator_names_are_short_lower_case_and_have_no_slash() {
        assert!(operator_name("ci-linux-2").is_ok());
        assert!(operator_name("ci/linux").is_err());
        assert!(operator_name("CI").is_err());
        assert!(operator_name(&"a".repeat(33)).is_err());
        assert!(operator_name("").is_err());
    }

    #[test]
    fn ids_come_from_the_fixed_alphabet() {
        assert!(bay_ref("refs/bay/changes/abcd2345").is_ok());
        assert!(bay_ref("refs/bay/changes/ABCD2345").is_err());
        assert!(bay_ref("refs/bay/changes/abcd2345/request").is_err());
        assert!(bay_ref("refs/bay/queue/07").is_err());
        assert!(bay_ref("refs/bay/intent/0123456789abcdef0123456789abcdef/1").is_ok());
        assert!(bay_ref("refs/bay/landed-index/0").is_ok());
        assert!(bay_ref("refs/bay/landed-index/255").is_ok());
        assert!(bay_ref("refs/bay/landed-index/256").is_err());
        assert!(bay_ref("refs/bay/landed-index/007").is_err());
        assert!(bay_ref("refs/bay/whatever").is_err());
        assert!(bay_ref("refs/notes/bay/evidence/ci/linux").is_err());
        assert!(bay_ref("refs/heads/main").is_ok());
        assert!(bay_ref("refs/bay/talk/agent-b/abcdefghijklmnop").is_ok());
        assert!(bay_ref("refs/bay/talk/agent-b/abcd2345").is_err());
        assert!(bay_ref("refs/bay/talk/Agent/abcdefghijklmnop").is_err());
        // An in-flight ref is local only: as a pushed name it is an unknown namespace.
        assert!(bay_ref("refs/bay/inflight/abcd2345.1").is_err());
        // G67: an executor's presence is named by its executor; the fleet's copy is local only.
        assert!(bay_ref("refs/bay/executor/ci-linux-2").is_ok());
        assert!(bay_ref("refs/bay/executor/ci/linux").is_err());
        assert!(bay_ref("refs/bay/fleet-executor/ci-linux-2").is_err());
        // G269: a pruned branch's archive is named by the branch, slashes too.
        assert!(bay_ref("refs/bay/archive/heads/ff").is_ok());
        assert!(bay_ref("refs/bay/archive/heads/agent/task-1").is_ok());
        assert!(bay_ref("refs/bay/archive/heads/").is_err());
        assert!(bay_ref("refs/bay/archive/ff").is_err());
        // G1390: so is the answer to a branch; a runner's copy of the tip is local only.
        assert!(bay_ref("refs/bay/branch/merge/one").is_ok());
        assert!(bay_ref("refs/bay/branch/").is_err());
        assert!(bay_ref("refs/bay/branch-tip/merge/one").is_err());
        // The census copy is local only.
        assert!(bay_ref("refs/bay/census/heads/ff").is_err());
    }

    #[test]
    fn relay_names_are_the_three_relay_prefixes_only() {
        assert!(relay_name("refs/bay-relay/laptop-a/0123abcd"));
        assert!(relay_name("refs/bay-relay-done/laptop-a/0123abcd"));
        assert!(relay_name("refs/bay-relay-seen/laptop-a/0123abcd"));
        assert!(!relay_name("refs/bay-relayed/laptop-a/0123abcd"));
        assert!(!relay_name("refs/bay-origin/relay"));
        assert!(!relay_name("refs/bay/changes/abcd2345"));
        assert!(!relay_name("refs/heads/main"));
    }

    #[test]
    fn an_inflight_ref_is_named_by_its_op_id() {
        use super::inflight_ref;
        assert_eq!(
            inflight_ref("abcd2345.1").unwrap(),
            "refs/bay/inflight/abcd2345.1"
        );
        assert!(inflight_ref("abcd2345.01").is_err());
        assert!(inflight_ref("abcd2345").is_err());
        assert!(inflight_ref("abcd2345.1/x").is_err());
        assert!(inflight_ref("ABCD2345.1").is_err());
    }
}
