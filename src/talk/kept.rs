//! Talks sent while the remote was out of reach, pushed by the next accept that reaches it (G1318).
//!
//! Such a talk is committed here and `bay talk` says `not_pushed`; the same command again pushed
//! it, and nothing else did, so an agent that went on lost its message. Each one is named by a
//! file of its own under `bay/talk-kept/`: the actors of a box share the clone of a talk home, and
//! two writes at once lose neither name. (A reply needs none: the accept pushes each talk to this
//! actor that moved here.)

use std::path::PathBuf;

use serde_json::{Value, json};

use super::send::{Pushed, push, with_predecessor};
use super::{TALK_PREFIX, Talk};
use crate::repo::Repo;

fn dir(repo: &Repo) -> PathBuf {
    repo.common_dir.join("bay").join("talk-kept")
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

/// Pushes each talk kept here, one at a time: one the host refuses holds back no other. Returns
/// the refused ones, `{talk, why}`; such a talk is gone here too, as on a first send.
pub(super) fn send(repo: &Repo) -> Vec<Value> {
    let Ok(files) = std::fs::read_dir(dir(repo)) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter_map(|file| {
            let name = std::fs::read_to_string(file.path()).ok()?;
            let refused = match one(repo, &name) {
                Ok(true) => None,
                Ok(false) => return None,
                Err(why) => Some(json!({"talk": name.rsplit('/').next(), "why": why})),
            };
            let _ = std::fs::remove_file(file.path());
            refused
        })
        .collect()
}

/// Whether the talk at `name` needs no further push: the remote holds it, or it is gone here.
fn one(repo: &Repo, name: &str) -> Result<bool, String> {
    if !name.starts_with(TALK_PREFIX) {
        return Ok(true);
    }
    let Ok(Some(tip)) = repo.git.ref_target(name) else {
        return Ok(true);
    };
    let talk = Talk::read(&repo.git, name, &tip)?;
    let Ok(refspecs) = with_predecessor(repo, &talk.body, format!("{tip}:{name}")) else {
        return Ok(false);
    };
    match push(repo, &refspecs) {
        Pushed::Yes => Ok(true),
        Pushed::NotNow(_) => Ok(false),
        Pushed::Refused(_, why)
            if why.contains("fetch first") || why.contains("non-fast-forward") =>
        {
            Ok(true)
        }
        Pushed::Refused(_, why) => {
            if talk.entries.is_empty() {
                let _ = repo.git.run(&["update-ref", "-d", name, &tip]);
            }
            Err(format!("the host refused the talk: {why}"))
        }
    }
}
