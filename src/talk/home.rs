//! One home for the talks of several repositories (G1318).
//!
//! Talks are refs of one repository, so an agent of one repository could reach only agents of the
//! same one. A repository names another as the home of its talks, by `[talk] home` in the policy
//! on main or, on one box, by `git config bay.talkHome`: its talks are then refs of that one. Each
//! box keeps one clone of the home, under bay's state directory, that all its repositories share.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fetch_bound::Ended;
use crate::git::{Git, GitError};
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
    let here = names(repo).contains(&identity(&home));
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

/// The places whose talks of `me` a wait watches, opened: the home, and `repo` itself when it names
/// none or still holds an open talk of `me`. (An old place with none is looked at each
/// [`OLD_PLACE_S`], by a full read.)
#[must_use]
pub fn placed(repo: &Repo, me: &str) -> Vec<Repo> {
    let home = held(repo);
    let here = home.is_none() || old_open(repo, me);
    home.into_iter()
        .chain(
            here.then(|| Repo::open_quick(&repo.opened_in).ok())
                .flatten(),
        )
        .collect()
}

/// Whether a talk to or from `me` is open in `repo` itself.
fn old_open(repo: &Repo, me: &str) -> bool {
    super::open_talks(&repo.git, super::TALK_PREFIX, |talk| {
        talk.who == me || talk.from_name() == me
    })
    .is_ok_and(|open| !open.is_empty())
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

/// Whether `repo` names a home whose clone this machine does not hold yet: a caller that a person
/// waits for then goes on without it, and a poll makes the clone.
#[must_use]
pub fn awaited(repo: &Repo) -> bool {
    let named = crate::registry::talk_policy(&repo.git).and_then(|table| named(repo, &table));
    matches!(named, Ok(Some(_))) && held(repo).is_none()
}

/// How often an actor's talks are still looked for in the repository itself once it names a home
/// and none of them is open there: a sender on an older checkout may still send one.
const OLD_PLACE_S: u64 = 3600;

/// Whether the repository itself is still to be asked for this actor's talks: while one to it or
/// from it is open there, else once in [`OLD_PLACE_S`]. Records the look.
#[must_use]
pub fn old_due(repo: &Repo, now: u64) -> bool {
    let me = crate::change::talk_actor_name();
    let path = repo
        .common_dir
        .join("bay")
        .join(format!("talk-old-{}.json", key_of(&me)));
    super::poll::once_in(&path, now, OLD_PLACE_S, old_open(repo, &me))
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
    if !mailbox.is_home() {
        return None;
    }
    names(mailbox.caller()).into_iter().next()
}

/// What `repo` is called: by the `[origin]` its main names, the same in every clone, when it has
/// one, and by this clone's own way to it, which may be an alias only this machine knows.
fn names(repo: &Repo) -> Vec<String> {
    let origin = repo.config.origin.as_ref().map(|origin| origin.url.clone());
    let own = repo.git.remote_url(repo.remote()).ok().flatten();
    called(origin.as_deref(), own.as_deref())
}

fn called(origin: Option<&str>, own: Option<&str>) -> Vec<String> {
    [origin, own].into_iter().flatten().map(identity).collect()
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
    names(caller)
        .iter()
        .any(|name| name == source)
        .then_some(caller)
}

/// Where this box keeps its clone of `home`, under the bay state directory `state`.
#[must_use]
pub fn clone_dir(state: &Path, home: &str) -> PathBuf {
    let digest = crate::agent_settings::hex(&<sha2::Sha256 as sha2::Digest>::digest(
        identity(home).as_bytes(),
    ));
    state.join("homes").join(&digest[..16])
}

/// How long a command waits for another one that clones the same home.
const CLONE_WAIT: Duration = Duration::from_mins(1);

/// This box's clone of `home`, made when there is none, by one command at a time. A clone that ran
/// out of time is given longer the next time ([`crate::fetch_bound`]), as a fetch is.
///
/// # Errors
///
/// The home cannot be cloned, its clone cannot be put in place, or another command still makes it.
pub fn ensure(state: &Path, home: &str) -> Result<PathBuf, String> {
    let dir = clone_dir(state, home);
    if dir.join(".git").is_dir() {
        return Ok(dir);
    }
    let parent = state.join("homes");
    let why = |error: std::io::Error| format!("the clone of the talk home {home}: {error}");
    std::fs::create_dir_all(&parent).map_err(why)?;
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let aside = format!(".{name}-");
    let lock = parent.join(format!(".{name}.lock"));
    let Some(_lock) = one_clone(&lock, CLONE_WAIT).map_err(why)? else {
        return Err(format!(
            "another bay command is cloning the talk home {home}"
        ));
    };
    if dir.join(".git").is_dir() {
        return Ok(dir);
    }
    // This command holds the lock, so a clone still aside is one that was stopped.
    for left in std::fs::read_dir(&parent).map_err(why)?.flatten() {
        if left.file_name().to_string_lossy().starts_with(&aside) {
            let _ = std::fs::remove_dir_all(left.path());
        }
    }
    let aside = parent.join(format!("{aside}{}", std::process::id()));
    let args = ["clone", "-q", "--no-checkout", "--no-tags", "--", home];
    let bound = crate::fetch_bound::of(&parent, &args);
    let began = Instant::now();
    let cloned = Git::new(&parent).run_bytes_for(
        &[&args[..], &[&*aside.to_string_lossy()]].concat(),
        &[],
        None,
        bound,
    );
    let ended = match &cloned {
        Ok(_) => Some(Ended::In(began.elapsed())),
        Err(GitError::Timeout { .. }) => Some(Ended::OutOfTime),
        Err(_) => None,
    };
    if let Some(ended) = ended {
        crate::fetch_bound::learn(&parent, &args, bound, ended);
    }
    if let Err(error) = cloned {
        let _ = std::fs::remove_dir_all(&aside);
        return Err(format!(
            "the talk home {home} cannot be cloned: {}",
            error.message()
        ));
    }
    crate::durable::rename_dir(&aside, &dir).map_err(why)?;
    Ok(dir)
}

/// The lock at `path`, held by this process until it is dropped; `None` when another one still
/// holds it after `wait`.
fn one_clone(path: &Path, wait: Duration) -> std::io::Result<Option<std::fs::File>> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let began = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) if began.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
    }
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
        // A clone that was stopped is taken away by the next one.
        let place = clone_dir(state.path(), &home);
        let name = place.file_name().unwrap().to_string_lossy();
        let left = place.with_file_name(format!(".{name}-1"));
        std::fs::create_dir_all(left.join("objects")).unwrap();
        let first = ensure(state.path(), &home).unwrap();
        assert!(!left.exists(), "the stopped clone stayed behind");
        std::fs::write(first.join("kept"), "").unwrap();
        assert_eq!(ensure(state.path(), &home).unwrap(), first);
        assert!(first.join("kept").exists(), "the second use cloned again");

        let gone = state.path().join("gone").to_string_lossy().into_owned();
        assert!(ensure(state.path(), &gone).is_err());
        let held = std::fs::read_dir(state.path().join("homes"))
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().path().is_dir())
            .count();
        assert_eq!(held, 1, "a failed clone stayed behind");
    }

    #[test]
    fn one_command_at_a_time_clones_a_home() {
        let state = tempfile::tempdir().unwrap();
        let lock = state.path().join("lock");
        let first = one_clone(&lock, Duration::ZERO).unwrap();
        assert!(first.is_some());
        assert!(one_clone(&lock, Duration::ZERO).unwrap().is_none());
        drop(first);
        // A child another test's thread forked holds the lock too, until it runs its program.
        assert!(one_clone(&lock, Duration::from_secs(10)).unwrap().is_some());
    }

    #[test]
    fn a_repository_is_called_by_its_origin_first_and_by_this_machines_way_to_it() {
        // The one name every clone knows is written; a machine's own alias is still its own.
        let names = called(Some("git@host:acme/w.git"), Some("w-alias:acme/w.git"));
        assert_eq!(names, ["host/acme/w", "w-alias/acme/w"]);
        assert_eq!(called(None, Some("host:w")), ["host/w"]);
    }
}
