//! Talks sent while the remote was out of reach, pushed by the next accept that reaches it (G1318).
//!
//! Such a talk is committed here and `bay talk` says `not_pushed`; the same command again pushed
//! it, and nothing else did, so an agent that went on lost its message. Each one is named by a
//! file of its own under `bay/talk-kept/`: the actors of a box share the clone of a talk home, and
//! two writes at once lose neither name. (A reply needs none: the accept pushes each talk to this
//! actor that moved here.)
//!
//! Any actor of the clone may push it, so one the host refuses is noted under `bay/talk-refused/`
//! until its sender is told ([`refused`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::send::{Pushed, find_here, push, with_predecessor};
use super::{TALK_PREFIX, Talk};
use crate::repo::Repo;

/// How long after it was sent a talk is still pushed when the host refuses it for a reason that is
/// no judgement of the talk: a lock, or another hook's fault.
const TRY_S: u64 = 24 * 3600;

fn dir(repo: &Repo) -> PathBuf {
    repo.common_dir.join("bay").join("talk-kept")
}

fn refused_dir(repo: &Repo) -> PathBuf {
    repo.common_dir.join("bay").join("talk-refused")
}

/// The files of `dir`, each with its text.
fn files(dir: &Path) -> Vec<(PathBuf, String)> {
    let Ok(files) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter_map(|file| {
            let text = std::fs::read_to_string(file.path()).ok()?;
            Some((file.path(), text))
        })
        .collect()
}

/// Records that the new talk at `name` is not on the remote yet. Best effort: without the record
/// the same `bay talk` still pushes it.
pub(super) fn keep(repo: &Repo, name: &str) {
    let dir = dir(repo);
    let _ = std::fs::create_dir_all(&dir);
    if let Some(id) = name.rsplit('/').next() {
        let _ = std::fs::write(dir.join(id), name);
    }
}

/// What came of one kept talk.
enum Kept {
    /// It needs no further push: the remote holds it, or it is gone here.
    Done,
    /// It is pushed again by a later accept.
    Wait,
    /// The host does not take it.
    Refused {
        code: Option<&'static str>,
        why: String,
    },
}

/// Pushes each talk kept here, one at a time: one the host refuses holds back no other. Returns
/// the refused ones, `{talk, why}`; such a talk is gone here too, as on a first send, and its
/// sender is told.
pub(super) fn send(repo: &Repo) -> Vec<Value> {
    let mut all = Vec::new();
    for (file, name) in files(&dir(repo)) {
        match one(repo, &name) {
            Ok(Kept::Wait) => continue,
            Ok(Kept::Done) => {}
            Ok(Kept::Refused { code, why }) => {
                note(repo, &name, code);
                all.push(json!({"talk": name.rsplit('/').next(), "why": why}));
                drop_talk(repo, &name);
            }
            Err(why) => all.push(json!({"talk": name.rsplit('/').next(), "why": why})),
        }
        let _ = std::fs::remove_file(file);
    }
    all
}

fn here(repo: &Repo, name: &str) -> Result<Option<Talk>, String> {
    if !name.starts_with(TALK_PREFIX) {
        return Ok(None);
    }
    match repo.git.ref_target(name) {
        Ok(Some(tip)) => Talk::read(&repo.git, name, &tip).map(Some),
        _ => Ok(None),
    }
}

fn one(repo: &Repo, name: &str) -> Result<Kept, String> {
    let Some(talk) = here(repo, name)? else {
        return Ok(Kept::Done);
    };
    let Ok(refspecs) = with_predecessor(repo, &talk.body, format!("{}:{name}", talk.tip)) else {
        return Ok(Kept::Wait);
    };
    let refused = |code, why: &str| {
        Ok(Kept::Refused {
            code,
            why: format!("the host refused the talk: {why}"),
        })
    };
    match push(repo, &refspecs) {
        Pushed::Yes => Ok(Kept::Done),
        Pushed::NotNow(_) => Ok(Kept::Wait),
        Pushed::Refused(_, why)
            if why.contains("fetch first") || why.contains("non-fast-forward") =>
        {
            // The remote holds more of this talk, or the talk it passes on moved there first.
            match repo.git.run(&["ls-remote", repo.remote(), name]) {
                Ok(held) if !held.trim().is_empty() => Ok(Kept::Done),
                Ok(_) if talk.body["passes"].is_string() => refused(None, &why),
                _ => Ok(Kept::Wait),
            }
        }
        Pushed::Refused(Some(reason), why) => refused(Some(reason.code()), &why),
        // Not the talk's judgement: another push held a lock, say.
        Pushed::Refused(None, why) => {
            if crate::live::unix_now() < talk.sent().saturating_add(TRY_S) {
                return Ok(Kept::Wait);
            }
            refused(None, &why)
        }
    }
}

/// Takes the refused talk at `name` away here, and reopens the talk it passed on.
fn drop_talk(repo: &Repo, name: &str) {
    let Ok(Some(talk)) = here(repo, name) else {
        return;
    };
    if !talk.entries.is_empty() {
        return;
    }
    if let Some(old) = passed(repo, &talk) {
        let before = format!("{}~1", old.tip);
        let _ = repo.git.run(&["update-ref", &old.name, &before, &old.tip]);
    }
    let _ = repo.git.run(&["update-ref", "-d", name, &talk.tip]);
}

/// The talk that `next` passes on, when its close here says so.
pub(super) fn passed(repo: &Repo, next: &Talk) -> Option<Talk> {
    let old = find_here(repo, next.body["passes"].as_str()?).ok()??;
    let (to, by) = old.passed_to(&repo.git).ok()??;
    (to == next.who && by == next.id).then_some(old)
}

/// The refs of the talks passed on by the ones kept here: each goes with the talk that passes it
/// on, never alone, which the host refuses.
pub(super) fn passing(repo: &Repo) -> HashSet<String> {
    files(&dir(repo))
        .iter()
        .filter_map(|(_, name)| here(repo, name).ok()?)
        .filter_map(|talk| passed(repo, &talk))
        .map(|old| old.name)
        .collect()
}

/// Notes for the sender of the talk at `name` that the host refused it.
fn note(repo: &Repo, name: &str, code: Option<&str>) {
    let Ok(Some(talk)) = here(repo, name) else {
        return;
    };
    let dir = refused_dir(repo);
    let _ = std::fs::create_dir_all(&dir);
    let note = json!({"id": talk.id, "who": talk.who, "from": talk.from_name(), "code": code});
    let _ = std::fs::write(dir.join(&talk.id), note.to_string());
}

/// The talks `from` sent that the host refused after the command that sent them ended, each its
/// id, its recipient and the refusal's code, until [`forget`].
pub(super) fn refused(repo: &Repo, from: &str) -> Vec<(String, String, Option<String>)> {
    files(&refused_dir(repo))
        .iter()
        .filter_map(|(_, text)| serde_json::from_str::<Value>(text).ok())
        .filter(|note| note["from"] == from)
        .filter_map(|note| {
            Some((
                note["id"].as_str()?.to_owned(),
                note["who"].as_str()?.to_owned(),
                note["code"].as_str().map(str::to_owned),
            ))
        })
        .collect()
}

/// The sender of the refused talk `id` was told.
pub(super) fn forget(repo: &Repo, id: &str) {
    if super::is_talk_id(id) {
        let _ = std::fs::remove_file(refused_dir(repo).join(id));
    }
}
