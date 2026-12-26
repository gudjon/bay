//! One home for the talks of several repositories (G1318).
//!
//! Talks are refs of one repository, so an agent of one repository could reach only agents of the
//! same one. A repository names another as the home of its talks, by `[talk] home` in the policy
//! on main or, on one box, by `git config bay.talkHome`: its talks are then refs of that one. Each
//! box keeps one clone of the home, under bay's state directory, that all its repositories share.

use std::path::{Path, PathBuf};

use crate::git::Git;
use crate::policy::TalkPolicy;
use crate::repo::Repo;

/// The box's own name for the home, where the policy on main names none.
pub const HOME_KEY: &str = "bay.talkHome";

/// The home the talks of `repo` live in, as a URL git clones; `None` when they live in `repo`.
///
/// # Errors
///
/// The policy and the box name two different homes, or git cannot say.
pub fn named(repo: &Repo, policy: &TalkPolicy) -> Result<Option<String>, String> {
    let boxed = repo
        .git
        .config_get(HOME_KEY)
        .map_err(|error| error.message())?;
    let Some(home) = one_of(policy.home.as_deref(), boxed.as_deref())? else {
        return Ok(None);
    };
    let own = repo
        .git
        .remote_url(repo.remote())
        .map_err(|error| error.message())?;
    let origin = repo.config.origin.as_ref().map(|origin| origin.url.clone());
    let here = [own, origin]
        .into_iter()
        .flatten()
        .any(|url| identity(&url) == identity(&home));
    Ok((!here).then_some(home))
}

/// The home `policy` and the box name, when either does. The two may spell one repository
/// differently; the box's spelling is the one its git can reach.
fn one_of(policy: Option<&str>, boxed: Option<&str>) -> Result<Option<String>, String> {
    let given = |name: Option<&str>| {
        name.map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    match (given(policy), given(boxed)) {
        (Some(policy), Some(boxed)) if identity(&policy) != identity(&boxed) => Err(format!(
            "[talk] home on main is {policy}, and {HOME_KEY} on this machine is {boxed}: unset {HOME_KEY}, or make them name one repository"
        )),
        (policy, boxed) => Ok(boxed.or(policy)),
    }
}

/// What repository `url` names, whatever the way to it: `host/path` with no scheme, user or
/// `.git`, the host in lower case. A path on this machine stays a path.
#[must_use]
pub fn identity(url: &str) -> String {
    let bare = |path: &str| {
        let path = path.trim_end_matches('/');
        path.strip_suffix(".git")
            .unwrap_or(path)
            .trim_end_matches('/')
            .to_owned()
    };
    let url = url.trim();
    let (host, path) = if let Some(path) = url.strip_prefix("file://") {
        return bare(path);
    } else if let Some((_, rest)) = url.split_once("://") {
        rest.split_once('/').unwrap_or((rest, ""))
    } else {
        match url.split_once(':') {
            // `host:path`, git's short form; one letter before the colon is a Windows drive.
            Some((host, path)) if host.len() > 1 && !host.contains(['/', '\\']) => {
                (host, path.trim_start_matches('/'))
            }
            _ => return bare(url),
        }
    };
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    bare(&format!("{}/{path}", host.to_ascii_lowercase()))
}

/// How often a box fetches the home's main, whose policy says whether talk is on there, and looks
/// whether its clone needs a compaction (G1327): no landing and no other command does either in
/// that clone.
const MAIN_S: u64 = 3600;

/// The state directory the clones of talk homes are under.
fn state() -> Result<PathBuf, String> {
    crate::update::state_dir()
        .ok_or_else(|| "bay has no state directory to keep the talk home's clone in".to_owned())
}

/// The clone of the home `repo` names, opened for a command that runs in `repo`; `None` when
/// the talks live in `repo`. With `clone`, a clone that is not there yet is made; without, it
/// is `None`, and nothing asks the network.
fn opened(repo: &Repo, clone: bool) -> Result<Option<Repo>, String> {
    let policy = crate::registry::talk_policy(&repo.git)?;
    let Some(home) = named(repo, &policy)? else {
        return Ok(None);
    };
    let state = state()?;
    let dir = if clone {
        ensure(&state, &home)?
    } else {
        clone_dir(&state, &home)
    };
    if !dir.join(".git").is_dir() {
        return Ok(None);
    }
    let caller = Repo::open_quick(&repo.opened_in)?;
    let home = Repo::open_quick(&dir).map_err(|why| format!("the talk home {home}: {why}"))?;
    let seen = home.common_dir.join("bay").join("talk-home.json");
    if clone && super::poll::once_in(&seen, crate::live::unix_now(), MAIN_S, false) {
        // Best effort: out of reach, the policy last fetched still says whether talk is on.
        let _ = home.fetch_trunk();
        crate::packs::bound_home(&home.common_dir);
    }
    Ok(Some(home.called_from(caller)))
}

/// Where a command that runs in `repo` sends and reads talks: the clone of its home, else `repo`.
///
/// # Errors
///
/// The home cannot be named, cloned or opened.
pub fn mailbox(repo: Repo) -> Result<Repo, String> {
    Ok(opened(&repo, true)?.unwrap_or(repo))
}

/// [`mailbox`]'s home for a poll, which may clone it.
///
/// # Errors
///
/// As [`mailbox`].
pub fn polled(repo: &Repo) -> Result<Option<Repo>, String> {
    opened(repo, true)
}

/// What `read` gives in each place that may hold a talk of `repo`: its home, when this box holds
/// the clone, then `repo` itself, which keeps the talks of the time before it had one.
pub fn each<T>(repo: &Repo, mut read: impl FnMut(&Repo) -> T) -> Vec<T> {
    let mut found: Vec<T> = held(repo).iter().map(&mut read).collect();
    found.push(read(repo));
    found
}

/// Whether talk is on for `repo`: by the policy of its home when it names one.
#[must_use]
pub fn on(repo: &Repo) -> bool {
    let on = |repo: &Repo| crate::registry::talk_policy(&repo.git).is_ok_and(|table| table.on());
    match polled(repo) {
        Ok(Some(home)) => on(&home),
        Ok(None) => on(repo),
        // The home cannot be cloned now: a later poll tries again.
        Err(_) => true,
    }
}

/// The home of `repo` when this box holds its clone: for a reader that asks no network.
#[must_use]
pub fn held(repo: &Repo) -> Option<Repo> {
    opened(repo, false).ok().flatten()
}

/// How often an actor's talks are still looked for in the repository itself once it names a home
/// and none of them is open there: a sender on an older checkout may still send one.
const OLD_PLACE_S: u64 = 3600;

/// Whether the repository itself is still to be asked for this actor's talks: while one to it or
/// from it is open there, else once in [`OLD_PLACE_S`]. Records the look.
#[must_use]
pub fn old_due(repo: &Repo, now: u64) -> bool {
    let me = crate::change::actor_name();
    let path = repo
        .common_dir
        .join("bay")
        .join(format!("talk-old-{}.json", key_of(&me)));
    let open = super::open_talks(&repo.git, super::TALK_PREFIX, |talk| {
        talk.who == me || talk.from_name() == me
    })
    .is_ok_and(|open| !open.is_empty());
    super::poll::once_in(&path, now, OLD_PLACE_S, open)
}

/// `text` as a file name.
pub(super) fn key_of(text: &str) -> String {
    use sha2::{Digest, Sha256};
    crate::agent_settings::hex(&Sha256::digest(text.as_bytes()))[..16].to_owned()
}

/// The repository a talk sent through `mailbox` is about, as its body's `in` names it; `None`
/// when that is the mailbox itself.
#[must_use]
pub fn source(mailbox: &Repo) -> Option<String> {
    mailbox.is_home().then(|| of(mailbox.caller())).flatten()
}

fn of(repo: &Repo) -> Option<String> {
    let url = repo.git.remote_url(repo.remote()).ok().flatten()?;
    Some(identity(&url))
}

/// The repository here that holds the changes `talk` is about: `mailbox` for a talk of its own,
/// the caller for one whose `in` names it. `None` when that repository is not this command's:
/// what closes such a talk by a merge is seen by an accept that runs there.
#[must_use]
pub fn about<'a>(mailbox: &'a Repo, talk: &super::Talk) -> Option<&'a Repo> {
    let Some(source) = talk.body["in"].as_str() else {
        return Some(mailbox);
    };
    let caller = mailbox.caller();
    (of(caller).as_deref() == Some(source)).then_some(caller)
}

/// Where this box keeps its clone of `home`, under the bay state directory `state`.
#[must_use]
pub fn clone_dir(state: &Path, home: &str) -> PathBuf {
    let digest = crate::agent_settings::hex(&<sha2::Sha256 as sha2::Digest>::digest(
        identity(home).as_bytes(),
    ));
    state.join("homes").join(&digest[..16])
}

/// This box's clone of `home`, made when there is none. Two commands may make it at once: each
/// clones aside, the first to finish keeps its own, and the other uses that.
///
/// # Errors
///
/// The home cannot be cloned, or its clone cannot be put in place.
pub fn ensure(state: &Path, home: &str) -> Result<PathBuf, String> {
    let dir = clone_dir(state, home);
    if dir.join(".git").is_dir() {
        return Ok(dir);
    }
    let parent = state.join("homes");
    let why = |error: std::io::Error| format!("the clone of the talk home {home}: {error}");
    std::fs::create_dir_all(&parent).map_err(why)?;
    let aside = aside_of(&parent, &dir);
    let cloned = Git::new(&parent).run(&[
        "clone",
        "-q",
        "--no-checkout",
        "--no-tags",
        "--",
        home,
        &aside.to_string_lossy(),
    ]);
    if let Err(error) = cloned {
        let _ = std::fs::remove_dir_all(&aside);
        return Err(format!(
            "the talk home {home} cannot be cloned: {}",
            error.message()
        ));
    }
    let placed = crate::durable::rename_dir(&aside, &dir);
    if placed.is_err() {
        let _ = std::fs::remove_dir_all(&aside);
    }
    if dir.join(".git").is_dir() {
        return Ok(dir);
    }
    placed.map_err(why)?;
    Ok(dir)
}

/// A name beside `dir` no other command uses: this process's id and the time.
fn aside_of(parent: &Path, dir: &Path) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    parent.join(format!(".{name}-{}-{nanos}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_to_one_repository_names_it_the_same() {
        for url in [
            "https://github.com/acme/widgets.git",
            "https://token@GitHub.com/acme/widgets",
            "ssh://git@github.com/acme/widgets.git/",
            "git@github.com:acme/widgets.git",
            "github.com:/acme/widgets",
        ] {
            assert_eq!(identity(url), "github.com/acme/widgets", "{url}");
        }
        assert_eq!(identity("/srv/git/talk.git"), "/srv/git/talk");
        assert_eq!(identity("file:///srv/git/talk.git/"), "/srv/git/talk");
        assert_eq!(identity("C:\\git\\talk.git"), "C:\\git\\talk");
        assert_ne!(identity("github.com:acme/a"), identity("github.com:acme/b"));
    }

    #[test]
    fn the_policy_and_the_box_name_one_home() {
        assert_eq!(one_of(None, None), Ok(None));
        assert_eq!(one_of(Some(" "), Some("")), Ok(None));
        assert_eq!(one_of(Some("h:t"), None), Ok(Some("h:t".to_owned())));
        assert_eq!(one_of(None, Some("h:t")), Ok(Some("h:t".to_owned())));
        assert_eq!(
            one_of(Some("https://h/t.git"), Some("git@h:t")),
            Ok(Some("git@h:t".to_owned())),
            "the box's spelling is the one it can reach"
        );
        let two = one_of(Some("h:t"), Some("h:other")).unwrap_err();
        assert!(two.contains("h:t") && two.contains("h:other"), "{two}");
    }

    #[test]
    fn a_home_is_cloned_once_and_a_failed_clone_leaves_nothing() {
        let state = tempfile::tempdir().unwrap();
        let source = state.path().join("source");
        std::fs::create_dir(&source).unwrap();
        Git::new(&source).run(&["init", "-q"]).unwrap();
        let home = source.to_string_lossy().into_owned();
        let first = ensure(state.path(), &home).unwrap();
        std::fs::write(first.join("kept"), "").unwrap();
        assert_eq!(ensure(state.path(), &home).unwrap(), first);
        assert!(first.join("kept").exists(), "the second use cloned again");

        let gone = state.path().join("gone").to_string_lossy().into_owned();
        assert!(ensure(state.path(), &gone).is_err());
        let held = std::fs::read_dir(state.path().join("homes"))
            .unwrap()
            .count();
        assert_eq!(held, 1, "a failed clone stayed behind");
    }
}
