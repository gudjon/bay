//! G1153 (seen 2026-12-12: on bay 0.7.111 one machine's two runners started about 100
//! `git ls-remote` calls a minute, one for each ref family in each pass, and each went to their
//! origin on the same disk. Each call starts a second process, the origin's `upload-pack`, which
//! lists every ref the origin holds, since Git sends no ref prefix for a pattern: 4,608 refs there.
//! One call took 0.05 s and 195 MB at its peak; a `for-each-ref` in the origin took 0.01 s to
//! 0.02 s and 7 MB). A listing of the store's origin on this machine is read there by one
//! `for-each-ref`, and its patterns match as `ls-remote` matches them ([`Plan::answer`]). A
//! listing this module does not read ([`plan`]) runs as before.
//!
//! G1407 (a measurement, 2026-12-30: 26 agents of one machine each asked twice a minute what
//! waits for them, and each read listed all 5,590 refs of the origin to find one agent's; 34 ms,
//! and 3 ms for its own directory): the `for-each-ref` reads only under the directory each
//! pattern names ([`Plan::places`]), so a name that only ends like the pattern, such as
//! `refs/remotes/o/refs/heads/dev`, is not listed. bay asks for no such name.

/// The `for-each-ref` format that writes a ref as `ls-remote` writes it, with the peeled value
/// of a tag on the next line under the tag's name and `^{}`.
const PEELED: &str =
    "%(objectname)%09%(refname)%(if)%(*objectname)%(then)%0a%(*objectname)%09%(refname)^{}%(end)";

/// The format for `--refs`, which writes no peeled value.
const REFS: &str = "%(objectname)%09%(refname)";

/// The variables Git removes from the environment of a process it starts in a repository on this
/// machine (its `local_repo_env`), so the origin is read as the origin's own `upload-pack` reads it.
pub const LOCAL_REPO_ENV: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// One listing this module reads: `ls-remote [--refs] <remote> <pattern>...`.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan<'a> {
    /// The remote as the call names it.
    pub remote: &'a str,
    /// `--refs`: no peeled value of a tag.
    refs_only: bool,
    patterns: Vec<&'a str>,
}

/// Reads the words of the listing `args`. `None` for any other word, for a listing with no
/// pattern (`ls-remote` then writes `HEAD` too), and for a pattern that does not start with
/// `refs/` or holds a glob character other than `*`.
#[must_use]
pub fn plan<'a>(args: &[&'a str]) -> Option<Plan<'a>> {
    let ["ls-remote", rest @ ..] = args else {
        return None;
    };
    let (refs_only, rest) = match rest {
        ["--refs", rest @ ..] => (true, rest),
        rest => (false, rest),
    };
    let [remote, patterns @ ..] = rest else {
        return None;
    };
    let read = |pattern: &&str| pattern.starts_with("refs/") && !pattern.contains(['?', '[', '\\']);
    (!remote.starts_with('-') && !patterns.is_empty() && patterns.iter().all(read)).then(|| Plan {
        remote,
        refs_only,
        patterns: patterns.to_vec(),
    })
}

impl Plan<'_> {
    /// The `--format` of the `for-each-ref` this listing reads.
    #[must_use]
    pub fn format(&self) -> &'static str {
        if self.refs_only { REFS } else { PEELED }
    }

    /// G1407: where in the origin the names this listing may hold are: for each pattern the
    /// directory before its first `*`, or the one ref it names (a tag, for its peeled value).
    #[must_use]
    pub fn places(&self) -> Vec<&str> {
        let place = |pattern: &&'_ str| -> usize {
            let end = pattern.find(['*', '^']).unwrap_or(pattern.len());
            if pattern[end..].starts_with('*') {
                pattern[..end].rfind('/').map_or(end, |slash| slash + 1)
            } else {
                end
            }
        };
        self.patterns
            .iter()
            .map(|pattern| &pattern[..place(pattern)])
            .collect()
    }

    /// What `ls-remote` writes for this listing, from `listed`, the output of `for-each-ref`
    /// with [`Self::format`] in the origin. `None` for output that is not text.
    #[must_use]
    pub fn answer(&self, listed: &[u8]) -> Option<Vec<u8>> {
        let text = std::str::from_utf8(listed).ok()?;
        let mut out = String::new();
        for line in text.lines() {
            let (_, name) = line.split_once('\t')?;
            if tail_match(&self.patterns, name) {
                out.push_str(line);
                out.push('\n');
            }
        }
        Some(out.into_bytes())
    }
}

/// Whether `ls-remote` lists `name` for `patterns`: it matches `*/<pattern>` against
/// `/<name>`, where a `*` matches any text, `/` included.
fn tail_match(patterns: &[&str], name: &str) -> bool {
    let path = format!("/{name}");
    patterns
        .iter()
        .any(|pattern| glob(&format!("*/{pattern}"), &path))
}

/// `text` against `pattern`, whose only special character is `*`: any text, `/` included.
fn glob(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(mut rest) = text.strip_prefix(parts.next().unwrap_or_default()) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        let Some(at) = rest.find(part) else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

/// Whether the remote the call names, `remote`, is reached at `hosted`, one of the URLs a
/// store's route sends to its origin, and the store's `config` (with what this process was
/// given) changes nothing of how Git lists it there: no other URL rewrite that applies to it, no
/// `upload-pack` of the remote's own, no protocol rule that can refuse the origin's path.
#[must_use]
pub fn reaches(remote: &str, config: &[(String, Option<String>)], hosted: &[String]) -> bool {
    let named = format!("remote.{remote}.url");
    let urls: Vec<&str> = config
        .iter()
        .filter(|(key, _)| *key == named)
        .filter_map(|(_, value)| value.as_deref())
        .collect();
    let url = match urls[..] {
        [] if remote.contains('/') => remote,
        [url] => url,
        _ => return false,
    };
    let upload = format!("remote.{remote}.uploadpack");
    let changes = |(key, value): &(String, Option<String>)| {
        *key == upload
            || ((key == "protocol.allow" || key == "protocol.file.allow")
                && !matches!(value.as_deref(), Some("always" | "user")))
            || (key.starts_with("url.")
                && key.ends_with(".insteadof")
                && value.as_deref().is_some_and(|value| url.starts_with(value)))
    };
    let limits = |name: &str| std::env::var_os(name).is_some();
    hosted.iter().any(|one| one == url)
        && !limits("GIT_NAMESPACE")
        && !limits("GIT_ALLOW_PROTOCOL")
        && std::env::var("GIT_PROTOCOL_FROM_USER").as_deref() != Ok("0")
        && !config.iter().any(changes)
}

/// Whether the origin's `config` hides no ref from a listing (`uploadpack.hideRefs`,
/// `transfer.hideRefs`).
#[must_use]
pub fn hides_none(config: &[(String, Option<String>)]) -> bool {
    !config.iter().any(|(key, _)| key.ends_with(".hiderefs"))
}

#[cfg(test)]
mod tests {
    use super::{Plan, glob, hides_none, plan, reaches};

    fn entry(key: &str, value: &str) -> (String, Option<String>) {
        (key.to_owned(), Some(value.to_owned()))
    }

    const HOSTED: &str = "https://forge.example/r.git";

    #[test]
    fn a_listing_of_ref_patterns_is_read_and_any_other_word_is_not() {
        assert_eq!(
            plan(&[
                "ls-remote",
                "--refs",
                "origin",
                "refs/bay/queue/*",
                "refs/heads/dev"
            ]),
            Some(Plan {
                remote: "origin",
                refs_only: true,
                patterns: vec!["refs/bay/queue/*", "refs/heads/dev"],
            })
        );
        assert!(plan(&["ls-remote", "origin", "refs/bay/landed/x"]).is_some());
        assert_eq!(plan(&["ls-remote", "origin"]), None);
        assert_eq!(
            plan(&["ls-remote", "--exit-code", "origin", "refs/x"]),
            None
        );
        assert_eq!(
            plan(&["ls-remote", "--refs", "--symref", "origin", "refs/x"]),
            None
        );
        assert_eq!(plan(&["ls-remote", "origin", "dev"]), None);
        assert_eq!(plan(&["ls-remote", "origin", "refs/bay/[a-z]*"]), None);
        assert_eq!(plan(&["fetch", "origin", "refs/x"]), None);
    }

    #[test]
    fn a_pattern_matches_as_ls_remote_matches_it() {
        let listing = plan(&[
            "ls-remote",
            "origin",
            "refs/bay/queue/*",
            "refs/heads/dev",
            "refs/bay/lease/ab*",
        ])
        .unwrap();
        let listed = b"a1\trefs/bay/queue/1\nb2\trefs/bay/queue-done/1\nc3\trefs/heads/dev\n\
d4\trefs/heads/devx\ne5\trefs/heads/old/dev\nf6\trefs/remotes/o/refs/heads/dev\n\
a7\trefs/bay/lease/abc\nb8\trefs/bay/lease/zab\n";
        let answer = String::from_utf8(listing.answer(listed).unwrap()).unwrap();
        assert_eq!(
            answer,
            "a1\trefs/bay/queue/1\nc3\trefs/heads/dev\nf6\trefs/remotes/o/refs/heads/dev\na7\trefs/bay/lease/abc\n"
        );
        assert!(glob("*/refs/tags/*", "/refs/tags/v1^{}"));
        assert!(!glob("*/refs/tags/v1", "/refs/tags/v1^{}"));
        assert!(glob("*/a*b*c", "/a-b-b-c"));
        assert!(!glob("*/a*b*c", "/a-c-b"));
    }

    #[test]
    fn a_listing_reads_only_under_the_directories_its_patterns_name() {
        let listing = plan(&[
            "ls-remote",
            "origin",
            "refs/bay/queue/*",
            "refs/heads/dev",
            "refs/bay/lease/ab*",
            "refs/*/x",
            "refs/tags/v1^{}",
        ])
        .unwrap();
        assert_eq!(
            listing.places(),
            [
                "refs/bay/queue/",
                "refs/heads/dev",
                "refs/bay/lease/",
                "refs/",
                "refs/tags/v1"
            ]
        );
    }

    #[test]
    fn a_tag_is_written_with_its_peeled_value_unless_refs_only_is_asked() {
        let peeled = plan(&["ls-remote", "origin", "refs/tags/*"]).unwrap();
        let refs = plan(&["ls-remote", "--refs", "origin", "refs/tags/*"]).unwrap();
        assert!(peeled.format().contains("*objectname"));
        assert!(!refs.format().contains("*objectname"));
        let listed = b"t1\trefs/tags/v1\nc1\trefs/tags/v1^{}\n";
        assert_eq!(peeled.answer(listed).unwrap(), listed.to_vec());
    }

    #[test]
    fn only_the_hosted_url_as_git_would_reach_it_is_read_in_the_origin() {
        let config = vec![entry("remote.origin.url", HOSTED)];
        let hosted = vec![HOSTED.to_owned()];
        assert!(reaches("origin", &config, &hosted));
        assert!(reaches(HOSTED, &[], &hosted));
        assert!(!reaches("upstream", &config, &hosted));
        assert!(!reaches(
            "origin",
            &[entry(
                "remote.origin.url",
                "https://forge.example/other.git"
            )],
            &hosted
        ));
        let mut rewritten = config.clone();
        rewritten.push(entry(
            "url.ssh://forge.example/.insteadof",
            "https://forge.example/",
        ));
        assert!(!reaches("origin", &rewritten, &hosted));
        let mut unrelated = config.clone();
        unrelated.push(entry("url.ssh://other/.insteadof", "https://other/"));
        assert!(reaches("origin", &unrelated, &hosted));
        let mut own = config.clone();
        own.push(entry("remote.origin.uploadpack", "/bin/false"));
        assert!(!reaches("origin", &own, &hosted));
        let mut version = config.clone();
        version.push(entry("protocol.version", "2"));
        version.push(entry("protocol.file.allow", "always"));
        assert!(reaches("origin", &version, &hosted));
        let mut refused = config.clone();
        refused.push(entry("protocol.file.allow", "never"));
        assert!(!reaches("origin", &refused, &hosted));
        let mut twice = config;
        twice.push(entry("remote.origin.url", HOSTED));
        assert!(!reaches("origin", &twice, &hosted));
    }

    #[test]
    fn an_origin_that_hides_a_ref_is_listed_by_its_own_upload_pack() {
        assert!(hides_none(&[entry("uploadpack.allowfilter", "true")]));
        assert!(!hides_none(&[entry(
            "transfer.hiderefs",
            "refs/bay-origin/"
        )]));
        assert!(!hides_none(&[entry("uploadpack.hiderefs", "refs/x")]));
    }
}
