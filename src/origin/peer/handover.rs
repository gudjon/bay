//! G1204: `bay host handover <path>`: the origin that holds main hands it to its peer while both
//! answer, as a drill or a planned stop of its machine needs. A takeover alone cannot: it is
//! refused while the holder answers (`PEER_ANSWERS`), as a holder that answers may still forward
//! a push that the takeover makes it refuse after the hosted remote took it.
//!
//! The handover writes its state first ([`HANDING_FILE`]): from then on the origin admits no
//! push ([`super::admit`]). It waits for each push it admitted before ([`ADMITTED`]) and each
//! forward and copy still in flight, then compares its peer with itself until one comparison sends
//! every ref that differs. Only then does it name the epoch it hands ([`names::ORIGIN_HANDED`]).
//! The peer's `bay host takeover` reads that name with the holder's trunk, so it moves the epoch
//! while the holder answers; it then waits out the holder's fence as any takeover does. The old
//! holder admits no push until it reads the new epoch and follows. A takeover in the old holder
//! before the peer's takes main back by a new epoch, so the peer's then fails.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

use super::super::{FORWARDING, MARK_TTL, MODE_KEY, Mode, UPSTREAM_KEY};
use super::{
    ADMITTED, HANDING_FILE, PEER_KEY, Role, SENDING, answers, config, millis, read_epoch, role,
    sync, write_file,
};
use crate::git::Git;
use crate::names;
use crate::result::{BayResult, Decision, Reason};

/// How often the handover reads whether a push is still in flight.
const DRAIN_POLL: Duration = Duration::from_millis(100);

/// `bay host handover <path>`: hands the authority of the origin at `path` to its peer (module
/// docs).
#[must_use]
pub fn handover(path: &Path) -> BayResult {
    run(path).unwrap_or_else(BayResult::failed)
}

fn run(path: &Path) -> Result<BayResult, String> {
    let git = Git::new(path);
    let upstream = super::super::upstream(&git, path)?.ok_or_else(|| {
        format!(
            "{} has no {UPSTREAM_KEY}: it is a host, not an origin",
            path.display()
        )
    })?;
    if upstream.configured == Mode::Through {
        return Err(format!(
            "{MODE_KEY} is through: the hosted remote is the authority, so no origin hands it on"
        ));
    }
    let peer = config(&git, PEER_KEY)?.ok_or_else(|| {
        format!("{PEER_KEY} is not set: an origin with no peer has no origin to hand main to")
    })?;
    let Role::Holder(held) = role(&git, path)? else {
        return Err(
            "this origin does not hold main: run `bay host handover` in the origin that holds it"
                .to_owned(),
        );
    };
    let epoch = read_epoch(&git, &upstream.url, Some(&held))
        .map_err(|why| format!("the handover reads the epoch on the hosted remote first: {why}"))?
        .filter(|epoch| epoch.number == held.number && epoch.holder == held.holder)
        .ok_or("the epoch moved on the hosted remote, so this origin no longer holds main")?;
    let mut detail = json!({
        "origin": path.display().to_string(),
        "peer": super::super::shown(&peer),
        "epoch": epoch.number,
    });
    if !answers(&git, &peer, &super::super::trunk_ref(&git)) {
        return Ok(
            BayResult::refused(Decision::Blocked, Reason::RemoteUnreachable).with_detail(detail),
        );
    }
    write_file(path, HANDING_FILE, &format!("{}\n", epoch.number))?;
    let sent = drain(path).and_then(|waited| {
        detail["waited_ms"] = json!(waited);
        sync::send_all(&git, path, &peer, epoch.number)
    });
    let sent = match sent {
        Ok(sent) => sent,
        Err(why) => {
            // A peer that read the handed epoch may take it now: only a takeover moves on.
            if !named(&git, &epoch.oid) {
                let _ = std::fs::remove_file(path.join(HANDING_FILE));
            }
            return Err(why);
        }
    };
    detail["sent"] = sent;
    git.run(&["update-ref", names::ORIGIN_HANDED, &epoch.oid])
        .map_err(|error| error.message())?;
    Ok(BayResult::ok(detail))
}

/// Whether this origin names the epoch `oid` as the one it hands.
fn named(git: &Git, oid: &str) -> bool {
    git.run(&["rev-parse", "-q", "--verify", names::ORIGIN_HANDED])
        .is_ok_and(|value| value.trim() == oid)
}

/// Waits until no push the origin at `dir` admitted, forwards or copies is in flight; how long, in
/// milliseconds. A mark past its age is removed (`MARK_TTL`), so the wait ends.
fn drain(dir: &Path) -> Result<u64, String> {
    let started = Instant::now();
    loop {
        let live: usize = [ADMITTED, FORWARDING, SENDING]
            .into_iter()
            .map(|folder| sync::mark_names(dir, folder).len())
            .sum();
        if live == 0 {
            return Ok(millis(started.elapsed()));
        }
        if started.elapsed() > MARK_TTL + Duration::from_secs(1) {
            return Err(format!(
                "bay origin: {live} pushes are still in flight after {} s",
                MARK_TTL.as_secs()
            ));
        }
        std::thread::sleep(DRAIN_POLL);
    }
}
