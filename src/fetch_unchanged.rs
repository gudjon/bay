//! G1097: a fetch through the store's origin that would change no ref is answered by one
//! `ls-remote` of its sources, and Git's fetch does not run (a measurement, 2026-12-08: a
//! runner's store, a partial clone, ran about 1,500 fetches an hour, nearly all of them of refs
//! it already held. Each took about 0.36 s, 0.29 s of it in the walk Git runs before it fetches
//! nothing, `rev-list --objects --exclude-promisor-objects`, which first marks every object of
//! the store's promisor packs, 745,217 of them. One `ls-remote` of the same refs took 0.06 s).
//! This module is the judgement: which fetches it judges ([`plan`]), what the remote's config
//! adds to one ([`configured`], [`prunes`]), and whether the refs the origin lists leave each
//! ref the fetch writes as it is ([`unchanged`]). A fetch it does not judge runs as before.

use std::collections::BTreeMap;
use std::time::Duration;

/// The longest the listing of a fetch's sources may take; the fetch runs when it takes longer.
pub const PROBE_MOST: Duration = Duration::from_secs(10);

/// One refspec `[+]<source>:<destination>`: each side a full ref name, a `*` in both or in
/// neither.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    source: String,
    destination: String,
    /// It begins with `+`: Git moves the destination without a fast-forward.
    forced: bool,
}

impl Spec {
    /// Reads `text`; `None` for a negative refspec, one with no destination, a side that is not
    /// a full ref name, more than one `*` on a side, or a `*` on one side only.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (forced, text) = text
            .strip_prefix('+')
            .map_or((false, text), |rest| (true, rest));
        let (source, destination) = text.split_once(':')?;
        let stars = |side: &str| side.matches('*').count();
        (source.starts_with("refs/")
            && destination.starts_with("refs/")
            && stars(source) <= 1
            && stars(source) == stars(destination))
        .then(|| Self {
            source: source.to_owned(),
            destination: destination.to_owned(),
            forced,
        })
    }

    /// The source side, as `ls-remote` takes it for a pattern.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The destination side: a full ref name, or a pattern of them.
    #[must_use]
    pub fn destination(&self) -> &str {
        &self.destination
    }

    /// Whether the refspec begins with `+`.
    #[must_use]
    pub fn forced(&self) -> bool {
        self.forced
    }

    /// Where the remote ref `name` goes under this spec; `None` when the spec does not take it.
    #[must_use]
    pub fn map(&self, name: &str) -> Option<String> {
        substitute(&self.source, &self.destination, name)
    }

    /// The remote ref the local ref `name` comes from under this spec; `None` when the spec
    /// does not write it.
    #[must_use]
    pub fn unmap(&self, name: &str) -> Option<String> {
        substitute(&self.destination, &self.source, name)
    }

    /// The `for-each-ref` pattern that lists each ref this spec may write: the destination,
    /// or a glob's part up to the last `/` before its `*`.
    #[must_use]
    pub fn listing(&self) -> &str {
        match self.destination.split_once('*') {
            None => &self.destination,
            Some((head, _)) => head
                .rfind('/')
                .map_or(head, |slash| &self.destination[..=slash]),
        }
    }
}

/// `name` matched against the pattern `from` and written into `to` (a `*` matches any text,
/// `/` and none included, as Git's refspecs read it); `None` when `name` does not match.
fn substitute(from: &str, to: &str, name: &str) -> Option<String> {
    match (from.split_once('*'), to.split_once('*')) {
        (None, _) => (name == from).then(|| to.to_owned()),
        (Some((head, tail)), Some((to_head, to_tail))) => {
            let middle = name.strip_prefix(head)?.strip_suffix(tail)?;
            Some(format!("{to_head}{middle}{to_tail}"))
        }
        (Some(_), None) => None,
    }
}

/// A fetch [`plan`] judges: the remote it names, its refspecs, and its own `--prune` or
/// `--no-prune`.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan<'a> {
    /// The remote the fetch names.
    pub remote: &'a str,
    /// Its refspecs.
    pub specs: Vec<Spec>,
    /// Its negative refspecs, without their `^`: the remote refs it does not take.
    pub without: Vec<&'a str>,
    /// Its own `--prune` (`Some(true)`) or `--no-prune` (`Some(false)`).
    pub prune: Option<bool>,
}

impl Plan<'_> {
    /// Whether one of the fetch's negative refspecs leaves out the remote ref `name`.
    #[must_use]
    pub fn leaves_out(&self, name: &str) -> bool {
        self.without
            .iter()
            .any(|pattern| substitute(pattern, pattern, name).is_some())
    }
}

/// The fetch `args` as [`unchanged`] judges it: `git fetch --no-tags <remote> <spec>...`
/// with options that change no ref beyond its specs, and at least one spec [`Spec::parse`]
/// reads. `None` for any other call: a fetch that follows tags, names no spec, prunes with a
/// negative refspec (what Git then keeps is not judged), or takes
/// another option (`--depth`, `--filter`, `--tags`, `--prune-tags`, a `-c` before it).
#[must_use]
pub fn plan<'a>(args: &[&'a str]) -> Option<Plan<'a>> {
    let (&"fetch", rest) = args.split_first()? else {
        return None;
    };
    let mut prune = None;
    let mut no_tags = false;
    let mut words = Vec::new();
    for &word in rest {
        if !word.starts_with('-') {
            words.push(word);
            continue;
        }
        match word {
            "-n" | "--no-tags" => no_tags = true,
            "-p" | "--prune" => prune = Some(true),
            "--no-prune" => prune = Some(false),
            "-q"
            | "--quiet"
            | "-f"
            | "--force"
            | "--atomic"
            | "--no-write-fetch-head"
            | "--write-fetch-head"
            | "--no-auto-maintenance"
            | "--no-auto-gc"
            | "--no-filter"
            | "--no-recurse-submodules"
            | "--recurse-submodules=no"
            | "--show-forced-updates"
            | "--no-show-forced-updates" => {}
            _ => return None,
        }
    }
    let (&remote, specs) = words.split_first()?;
    let (without, specs): (Vec<&str>, Vec<&str>) =
        specs.iter().partition(|spec| spec.starts_with('^'));
    let without: Vec<&str> = without.iter().map(|spec| &spec[1..]).collect();
    if !no_tags
        || specs.is_empty()
        || !without.is_empty() && prune == Some(true)
        || without
            .iter()
            .any(|name| !name.starts_with("refs/") || name.matches('*').count() > 1)
    {
        return None;
    }
    let specs = specs
        .iter()
        .map(|spec| Spec::parse(spec))
        .collect::<Option<Vec<_>>>()?;
    Some(Plan {
        remote,
        specs,
        without,
        prune,
    })
}

/// What the config of a fetch's remote adds to it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Configured {
    /// `remote.<remote>.fetch`: a remote ref a fetch takes is also written where these put it.
    pub fetch: Vec<Spec>,
    /// `remote.<remote>.prune`, else `fetch.prune`.
    pub prune: Option<bool>,
    /// `remote.<remote>.pruneTags`, else `fetch.pruneTags`.
    pub prune_tags: bool,
}

/// The config of `remote` from `entries`, each key as `git config --list` writes it and its
/// value (`None` for a key with no value, which reads as true), in Git's order: the last value
/// of a key wins. `None` when a configured refspec is one [`Spec::parse`] does not read.
#[must_use]
pub fn configured(remote: &str, entries: &[(String, Option<String>)]) -> Option<Configured> {
    let fetch_key = format!("remote.{remote}.fetch");
    let prune_key = format!("remote.{remote}.prune");
    let tags_key = format!("remote.{remote}.prunetags");
    let mut fetch = Vec::new();
    let (mut own_prune, mut any_prune, mut own_tags, mut any_tags) = (None, None, None, None);
    for (key, value) in entries {
        let on = || value.as_deref().is_none_or(crate::git::config_true);
        if *key == fetch_key {
            fetch.push(Spec::parse(value.as_deref()?)?);
        } else if *key == prune_key {
            own_prune = Some(on());
        } else if *key == tags_key {
            own_tags = Some(on());
        } else if key == "fetch.prune" {
            any_prune = Some(on());
        } else if key == "fetch.prunetags" {
            any_tags = Some(on());
        }
    }
    Some(Configured {
        fetch,
        prune: own_prune.or(any_prune),
        prune_tags: own_tags.or(any_tags).unwrap_or(false),
    })
}

/// Whether the fetch of `plan` prunes: its own option, else its remote's config. `None` when it
/// would prune tags as well, which [`unchanged`] does not judge.
#[must_use]
pub fn prunes(plan: &Plan<'_>, configured: &Configured) -> Option<bool> {
    let prunes = plan.prune.or(configured.prune).unwrap_or(false);
    if prunes && configured.prune_tags {
        None
    } else {
        Some(prunes)
    }
}

/// The refs a listing names, by name: each line `<id>\t<name>` of `ls-remote`, or of
/// `for-each-ref --format=%(objectname)%09%(refname)`.
#[must_use]
pub fn refs(listing: &[u8]) -> BTreeMap<String, String> {
    String::from_utf8_lossy(listing)
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(id, name)| (name.to_owned(), id.to_owned()))
        .collect()
}

/// Whether the fetch of `plan` would leave every ref as it is, given the refs its remote lists
/// for its sources (`remote`) and the store's own refs where it writes (`local`): each ref it
/// writes, by its specs and by its remote's configured ones for each ref those take, already
/// holds the remote's id; each exact source is on the remote (Git fails a fetch of an absent
/// one, and the caller is given that failure); and, when it `prunes`, no ref one of its specs
/// writes has lost its source. Two writes of different ids to one ref (a fetch Git refuses)
/// are not unchanged either.
#[must_use]
pub fn unchanged(
    plan: &Plan<'_>,
    configured: &Configured,
    prunes: bool,
    remote: &BTreeMap<String, String>,
    local: &BTreeMap<String, String>,
) -> bool {
    if plan
        .specs
        .iter()
        .any(|spec| !spec.source.contains('*') && !remote.contains_key(&spec.source))
    {
        return false;
    }
    let mut written: BTreeMap<String, &str> = BTreeMap::new();
    for (name, id) in remote {
        let taken: Vec<String> = plan
            .specs
            .iter()
            .filter_map(|spec| spec.map(name))
            .collect();
        if taken.is_empty() {
            continue;
        }
        let also = configured.fetch.iter().filter_map(|spec| spec.map(name));
        for destination in taken.into_iter().chain(also) {
            if written
                .insert(destination, id)
                .is_some_and(|before| before != id.as_str())
            {
                return false;
            }
        }
    }
    if !written
        .iter()
        .all(|(name, id)| local.get(name).is_some_and(|held| held.as_str() == *id))
    {
        return false;
    }
    !prunes
        || local.keys().all(|name| {
            plan.specs
                .iter()
                .filter_map(|spec| spec.unmap(name))
                .all(|source| remote.contains_key(&source))
        })
}

#[cfg(test)]
mod tests {
    use super::{Configured, Plan, Spec, configured, plan, prunes, refs, unchanged};
    use std::collections::BTreeMap;

    fn spec(text: &str) -> Spec {
        Spec::parse(text).unwrap()
    }

    fn named(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, id)| ((*name).to_owned(), (*id).to_owned()))
            .collect()
    }

    #[test]
    fn a_negative_refspec_leaves_its_refs_out_and_judges_no_prune() {
        let args = ["fetch", "-n", "o", "+refs/a/*:refs/a/*", "^refs/a/x/*"];
        let taken = plan(&args).unwrap();
        assert!(taken.leaves_out("refs/a/x/1"));
        assert!(!taken.leaves_out("refs/a/y"));
        let pruned = [
            "fetch",
            "-n",
            "-p",
            "o",
            "+refs/a/*:refs/a/*",
            "^refs/a/x/*",
        ];
        assert_eq!(plan(&pruned), None);
        assert_eq!(
            plan(&["fetch", "-n", "o", "^refs/a/x"]),
            None,
            "takes nothing"
        );
    }

    #[test]
    fn a_spec_reads_full_names_with_a_star_on_both_sides_or_neither() {
        assert_eq!(
            spec("+refs/bay/queue/*:refs/bay/queue/*").map("refs/bay/queue/a/b"),
            Some("refs/bay/queue/a/b".to_owned())
        );
        assert_eq!(
            spec("refs/heads/dev:refs/remotes/origin/dev").map("refs/heads/dev"),
            Some("refs/remotes/origin/dev".to_owned())
        );
        assert_eq!(
            spec("refs/heads/dev:refs/remotes/origin/dev").map("refs/heads/devx"),
            None
        );
        assert_eq!(
            spec("refs/heads/*:refs/remotes/origin/*").unmap("refs/remotes/origin/x"),
            Some("refs/heads/x".to_owned())
        );
        for refused in [
            "^refs/heads/x",
            "refs/heads/dev",
            "dev:refs/heads/dev",
            "refs/heads/*:refs/heads/x",
            "refs/a/*/*:refs/b/*/*",
            "",
        ] {
            assert_eq!(Spec::parse(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_spec_lists_its_destination_or_its_globs_directory() {
        assert_eq!(
            spec("+refs/bay/queue/*:refs/bay/queue/*").listing(),
            "refs/bay/queue/"
        );
        assert_eq!(
            spec("+refs/bay/registry:refs/bay/registry").listing(),
            "refs/bay/registry"
        );
        assert_eq!(
            spec("refs/heads/a*:refs/remotes/o/a*").listing(),
            "refs/remotes/o/"
        );
    }

    #[test]
    fn a_fetch_without_tags_of_named_specs_is_judged_and_any_other_is_not() {
        let judged = plan(&[
            "fetch",
            "-q",
            "--no-tags",
            "--prune",
            "origin",
            "+refs/bay/queue/*:refs/bay/queue/*",
        ])
        .unwrap();
        assert_eq!(
            judged,
            Plan {
                remote: "origin",
                specs: vec![spec("+refs/bay/queue/*:refs/bay/queue/*")],
                without: Vec::new(),
                prune: Some(true),
            }
        );
        let others: [&[&str]; 8] = [
            &["fetch", "-q", "origin", "+refs/a:refs/a"],
            &["fetch", "--no-tags", "origin"],
            &[
                "fetch",
                "--no-tags",
                "--depth=1",
                "origin",
                "+refs/a:refs/a",
            ],
            &[
                "fetch",
                "--no-tags",
                "--prune-tags",
                "origin",
                "+refs/a:refs/a",
            ],
            &["fetch", "--no-tags", "origin", "refs/a"],
            &[
                "-c",
                "x.y=1",
                "fetch",
                "--no-tags",
                "origin",
                "+refs/a:refs/a",
            ],
            &["ls-remote", "origin", "refs/a"],
            &["fetch", "-qn", "origin", "+refs/a:refs/a"],
        ];
        for other in others {
            assert_eq!(plan(other), None, "{other:?}");
        }
    }

    #[test]
    fn a_remotes_config_gives_its_specs_and_its_prune_and_the_last_value_wins() {
        let entry = |key: &str, value: Option<&str>| (key.to_owned(), value.map(str::to_owned));
        let read = configured(
            "origin",
            &[
                entry("fetch.prune", Some("true")),
                entry(
                    "remote.origin.fetch",
                    Some("+refs/heads/*:refs/remotes/origin/*"),
                ),
                entry("remote.origin.prune", Some("true")),
                entry("remote.origin.prune", Some("false")),
                entry("remote.other.prunetags", None),
            ],
        )
        .unwrap();
        assert_eq!(
            read,
            Configured {
                fetch: vec![spec("+refs/heads/*:refs/remotes/origin/*")],
                prune: Some(false),
                prune_tags: false,
            }
        );
        let fetch_wide = configured("origin", &[entry("fetch.prune", None)]).unwrap();
        assert_eq!(fetch_wide.prune, Some(true));
        assert_eq!(
            configured(
                "origin",
                &[entry("remote.origin.fetch", Some("refs/heads/*"))]
            ),
            None
        );
        let tags = Configured {
            prune_tags: true,
            ..Configured::default()
        };
        let pruning = plan(&["fetch", "-n", "-p", "o", "+refs/a:refs/a"]).unwrap();
        assert_eq!(prunes(&pruning, &tags), None);
        let kept = plan(&["fetch", "-n", "o", "+refs/a:refs/a"]).unwrap();
        assert_eq!(prunes(&kept, &tags), Some(false));
    }

    #[test]
    fn listings_read_as_names_to_ids() {
        assert_eq!(
            refs(b"aa\trefs/a\nbb\trefs/b\n"),
            named(&[("refs/a", "aa"), ("refs/b", "bb")])
        );
    }

    #[test]
    fn a_fetch_is_unchanged_only_when_each_ref_it_writes_holds_the_remotes_id() {
        let queue = plan(&[
            "fetch",
            "-n",
            "origin",
            "+refs/q/*:refs/q/*",
            "+refs/r:refs/r",
        ])
        .unwrap();
        let none = Configured::default();
        let remote = named(&[("refs/q/a", "1"), ("refs/q/b", "2"), ("refs/r", "3")]);
        let same = remote.clone();
        assert!(unchanged(&queue, &none, false, &remote, &same));
        let mut moved = same.clone();
        moved.insert("refs/q/b".to_owned(), "9".to_owned());
        assert!(!unchanged(&queue, &none, false, &remote, &moved));
        let mut missing = same.clone();
        missing.remove("refs/q/a");
        assert!(!unchanged(&queue, &none, false, &remote, &missing));
        let mut gone = remote.clone();
        gone.remove("refs/r");
        assert!(
            !unchanged(&queue, &none, false, &gone, &same),
            "an exact source the remote lacks fails in Git"
        );
    }

    #[test]
    fn a_pruning_fetch_is_unchanged_only_when_no_ref_it_writes_lost_its_source() {
        let queue = plan(&["fetch", "-n", "-p", "origin", "+refs/q/*:refs/q/*"]).unwrap();
        let none = Configured::default();
        let remote = named(&[("refs/q/a", "1")]);
        let extra = named(&[("refs/q/a", "1"), ("refs/q/old", "2"), ("refs/other", "3")]);
        assert!(unchanged(&queue, &none, false, &remote, &extra));
        assert!(!unchanged(&queue, &none, true, &remote, &extra));
        let only = named(&[("refs/q/a", "1"), ("refs/other", "3")]);
        assert!(unchanged(&queue, &none, true, &remote, &only));
    }

    #[test]
    fn a_fetch_also_writes_where_its_remotes_config_puts_each_ref_it_takes() {
        let dev = plan(&["fetch", "-n", "origin", "+refs/heads/dev:refs/bay/trunk"]).unwrap();
        let tracking = Configured {
            fetch: vec![spec("+refs/heads/*:refs/remotes/origin/*")],
            ..Configured::default()
        };
        let remote = named(&[("refs/heads/dev", "1"), ("refs/heads/other", "2")]);
        let current = named(&[("refs/bay/trunk", "1"), ("refs/remotes/origin/dev", "1")]);
        assert!(
            unchanged(&dev, &tracking, false, &remote, &current),
            "a ref the fetch does not take is not written"
        );
        let behind = named(&[("refs/bay/trunk", "1"), ("refs/remotes/origin/dev", "0")]);
        assert!(!unchanged(&dev, &tracking, false, &remote, &behind));
        let two = plan(&["fetch", "-n", "o", "+refs/a:refs/x", "+refs/b:refs/x"]).unwrap();
        let both = named(&[("refs/a", "1"), ("refs/b", "2")]);
        assert!(
            !unchanged(
                &two,
                &Configured::default(),
                false,
                &both,
                &named(&[("refs/x", "1")])
            ),
            "two ids for one ref"
        );
    }
}
