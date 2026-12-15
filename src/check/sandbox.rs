//! The check sandbox is an allow-list (`INTERFACES` § 4, § 7; G62). A check reads nothing
//! outside its own scratch (its candidate tree and its adapter paths) and the system files a
//! program needs to start. The repository, its common dir, every view, `HOME` and every key
//! are absent because nothing binds them, not because a list hides them. The network is
//! denied unless the check's `[[check]]` entry, judged at the base, says `network = true`.
//!
//! The same list is used on both platforms: `bwrap` binds only these paths (never `/`), and
//! the `sandbox-exec` profile denies by default and allows only these paths.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The system directories bound read-only so a check can run programs: the commands, their
/// shared libraries and the dynamic loader. On a merged-`/usr` system all but `/usr` are
/// symlinks into it and are made as the same symlinks. Neither `/home`, `/root`, `/opt`,
/// `/srv`, `/var`, `/run` nor `/mnt` is here: they hold users' and services' files.
pub const SYSTEM_DIRS: &[&str] = &[
    "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32",
];

/// The files of `/etc` a check gets, read-only. Never the rest of `/etc`: it holds the box's
/// Git and SSH configuration, host keys and credentials of services.
/// - `ld.so.cache`, `ld.so.conf`, `ld.so.conf.d`: the dynamic loader finds shared libraries
///   (on a multiarch system they are not on its built-in path).
/// - `alternatives`: on Debian-family systems commands such as `awk` are symlinks through it.
/// - `passwd`, `group`, `nsswitch.conf`: a program can name the check's own user and group
///   (Git and SSH refuse to run without one). They hold no password hashes; `shadow` does,
///   and is not here.
/// - `hosts`: `localhost` resolves.
/// - `localtime`: timestamps are in the box's time zone.
pub const SYSTEM_ETC: &[&str] = &[
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/alternatives",
    "/etc/passwd",
    "/etc/group",
    "/etc/nsswitch.conf",
    "/etc/hosts",
    "/etc/localtime",
];

/// What a check with `network = true` also gets: name resolution and the CA certificates TLS
/// needs, which are of no use without a network.
pub const NETWORK_ETC: &[&str] = &[
    "/etc/resolv.conf",
    "/etc/ssl/certs",
    "/etc/ca-certificates",
    "/etc/pki/tls/certs",
    "/etc/pki/ca-trust",
];

/// G948: where a check under `bwrap` finds its scratch's `tmp`, the path its `TMPDIR` names.
/// The scratch lies deep in bay's state directory (98 bytes for a post check on a fleet box), and
/// a Unix socket a check binds in a directory of its `TMPDIR` must fit the 107 bytes of an
/// `AF_UNIX` path. `/tmp` is the sandbox's own empty tmpfs, so this path is free in every check.
pub const BWRAP_TMP: &str = "/tmp/bay";

/// The `TMPDIR` of a check or provider whose scratch is `scratch`, run in sandbox `kind`: the
/// scratch's `tmp`, at [`BWRAP_TMP`] under `bwrap` (G948), else at its own path.
#[must_use]
pub fn tmp_dir(kind: &str, scratch: &Path) -> PathBuf {
    if kind == "bwrap" {
        PathBuf::from(BWRAP_TMP)
    } else {
        scratch.join("tmp")
    }
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn os(text: &str) -> OsString {
    OsString::from(text)
}

/// The `bwrap` arguments of the system part of the sandbox: everything but the scratch and
/// the hidden paths. A private `/proc` (of a new PID namespace, so no other process of the
/// box and its root are visible), a minimal `/dev` and an empty `/tmp`, never `--dev-bind /`.
/// G1140: run by root, the check gets no capability (`system_args`).
#[must_use]
pub fn bwrap_system_args(network: bool) -> Vec<OsString> {
    system_args(network, run_by_root())
}

/// G1140: whether this process's real user is root, as `/proc/self/status` says: the uid
/// `bwrap` reads to decide that the sandbox keeps the caller's capabilities.
fn run_by_root() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|status| {
        status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|ids| ids.split_whitespace().next())
            .is_some_and(|uid| uid == "0")
    })
}

/// [`bwrap_system_args`] for a caller that is root (`root`) or not. `bwrap` run by root keeps
/// every capability in the sandbox and makes no user namespace, so a check could mount its way
/// to a path the sandbox hides; `--cap-drop ALL` takes them all. A caller that is not root has
/// none in the sandbox already, so it gets no flag an older `bwrap` may refuse from it.
fn system_args(network: bool, root: bool) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--unshare-pid", "--die-with-parent"]
        .into_iter()
        .map(os)
        .collect();
    if root {
        args.extend([os("--cap-drop"), os("ALL")]);
    }
    if !network {
        args.push(os("--unshare-net"));
    }
    for dir in SYSTEM_DIRS {
        let path = Path::new(dir);
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.file_type().is_symlink() {
            if let Ok(target) = std::fs::read_link(path) {
                args.extend([os("--symlink"), target.into_os_string(), os(dir)]);
            }
        } else if meta.is_dir() {
            args.extend([os("--ro-bind"), os(dir), os(dir)]);
        }
    }
    let network_etc: &[&str] = if network { NETWORK_ETC } else { &[] };
    for file in SYSTEM_ETC.iter().chain(network_etc) {
        args.extend([os("--ro-bind-try"), os(file), os(file)]);
    }
    for (kind, dir) in [("--proc", "/proc"), ("--dev", "/dev"), ("--tmpfs", "/tmp")] {
        args.extend([os(kind), os(dir)]);
    }
    args
}

/// Whether `path` lies inside something the system part binds, so it would be visible unless
/// it is hidden on top.
fn under_system(path: &Path, network: bool) -> bool {
    let path = real(path);
    let network_etc: &[&str] = if network { NETWORK_ETC } else { &[] };
    SYSTEM_DIRS
        .iter()
        .chain(SYSTEM_ETC)
        .chain(network_etc)
        .any(|root| path.starts_with(real(Path::new(root))))
}

/// G978: the first directory of a check's `path` that this box has and the sandbox of `kind` does
/// not show: outside the system part and every directory of `read_only`, or under a hidden path
/// that no directory of `read_only` reopens. Every lookup skips such a directory, so a program of
/// the same name later on `PATH` runs in its place. `None` with no sandbox (`none`), and for a
/// directory this box lacks: there a lookup finds what it would find outside the sandbox.
#[must_use]
pub fn unseen_on_path<'a>(
    kind: &str,
    path: &'a [String],
    (read_only, hidden): (&[PathBuf], &[PathBuf]),
    network: bool,
) -> Option<&'a str> {
    if kind == "none" {
        return None;
    }
    path.iter().map(String::as_str).find(|dir| {
        let dir = Path::new(dir);
        dir.is_dir() && !shows(kind, dir, (read_only, hidden), network)
    })
}

/// G979 (BACKLOG 403, a fleet finding, 2026-11-29: a package manager's program on one box was a
/// link to a file outside every read path, so the sandbox showed the link and not its file, the
/// program never started, and every check of the environment collected 0 units): each place of
/// `places` (a directory programs are looked up in, or a file) that the sandbox of `kind` does
/// not show, and each link in a shown directory outside the system part (or a shown file that is
/// a link) whose next file on its way is one the sandbox does not show. Each is the place or link
/// and the file the sandbox hides; a place this box lacks is none. Empty with no sandbox.
#[must_use]
pub fn unseen_links(
    kind: &str,
    places: &[String],
    (read_only, hidden): (&[PathBuf], &[PathBuf]),
    network: bool,
) -> Vec<(PathBuf, PathBuf)> {
    if kind == "none" {
        return Vec::new();
    }
    let shown = |dir: &Path| shows(kind, dir, (read_only, hidden), network);
    let mut found = Vec::new();
    for place in places.iter().map(Path::new) {
        let dir = if place.is_dir() {
            place
        } else if place.exists() {
            place.parent().unwrap_or(place)
        } else {
            continue;
        };
        if !shown(dir) {
            found.push((place.to_path_buf(), real(place)));
            continue;
        }
        if !place.is_dir() {
            found.extend(hidden_on_the_way(place, &shown).map(|file| (place.to_path_buf(), file)));
            continue;
        }
        if under_system(place, network) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(place) else {
            continue;
        };
        for link in entries.flatten().map(|entry| entry.path()) {
            found.extend(hidden_on_the_way(&link, &shown).map(|file| (link.clone(), file)));
        }
    }
    found
}

/// G979: the first file on the way of link `link` (each link it reads, then the file) whose
/// directory `shown` does not hold; `None` when every one is shown or `link` is no link.
fn hidden_on_the_way(link: &Path, shown: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let mut at = link.to_path_buf();
    // A loop of links ends: the kernel gives up after 40 links, this after 16.
    for _ in 0..16 {
        let next = std::fs::read_link(&at).ok()?;
        let next = match at.parent() {
            Some(parent) if next.is_relative() => parent.join(next),
            _ => next,
        };
        if !shown(next.parent().unwrap_or(&next)) {
            return Some(next);
        }
        at = next;
    }
    None
}

/// Whether the sandbox of `kind` shows directory `dir`: a directory of `read_only` holds it (it
/// is bound or allowed after the hidden paths, so it wins over them), or the system part holds it
/// (`bwrap`'s binds, or the macOS read list) and no hidden path does.
fn shows(
    kind: &str,
    dir: &Path,
    (read_only, hidden): (&[PathBuf], &[PathBuf]),
    network: bool,
) -> bool {
    let dir = real(dir);
    let within = |root: &Path| dir.starts_with(real(root));
    let system = if kind == "sandbox-exec" {
        MACOS_READ
            .iter()
            .any(|(rule, root)| *rule == "subpath" && within(Path::new(root)))
    } else {
        under_system(&dir, network)
    };
    read_only.iter().any(|root| within(root)) || (system && !hidden.iter().any(|path| within(path)))
}

/// The whole `bwrap` argument list before `--`: the system part, then each hidden path that
/// lies inside it made empty, then each directory of `read_only` read-only (the object store a
/// history check reads, G267: bound at its own path, so a write there fails), then `scratch`
/// read-write (the candidate, the adapter and the history repository of its run).
#[must_use]
pub fn bwrap_args(
    hidden: &[PathBuf],
    (scratch, read_only): (&Path, &[PathBuf]),
    network: bool,
) -> Vec<OsString> {
    let mut args = bwrap_system_args(network);
    for path in hidden.iter().filter(|path| under_system(path, network)) {
        let target = real(path).into_os_string();
        if path.is_file() {
            args.extend([os("--ro-bind"), os("/dev/null"), target]);
        } else {
            args.extend([os("--tmpfs"), target]);
        }
    }
    for dir in read_only {
        let dir = real(dir).into_os_string();
        args.extend([os("--ro-bind"), dir.clone(), dir]);
    }
    let scratch = real(scratch).into_os_string();
    let tmp = Path::new(&scratch).join("tmp").into_os_string();
    args.extend([os("--bind"), scratch.clone(), scratch]);
    // G948: the scratch's `tmp` again, at a short path in the sandbox's own `/tmp`.
    args.extend([os("--bind"), tmp, os(BWRAP_TMP)]);
    args
}

/// The macOS read-only allow-list: the system, the dynamic loader's cache, the time zone and
/// the same few files of `/etc` as on Linux (`/etc` is `/private/etc` there), and the link
/// `/bin/sh` reads to pick its shell.
pub const MACOS_READ: &[(&str, &str)] = &[
    ("subpath", "/usr"),
    ("subpath", "/bin"),
    ("subpath", "/sbin"),
    ("subpath", "/System"),
    ("subpath", "/Library/Apple"),
    ("subpath", "/private/var/db/dyld"),
    ("subpath", "/private/var/db/timezone"),
    ("literal", "/private/etc/passwd"),
    ("literal", "/private/etc/group"),
    ("literal", "/private/etc/hosts"),
    ("literal", "/private/etc/localtime"),
    ("literal", "/private/var/select/sh"),
    ("literal", "/dev/null"),
    ("literal", "/dev/zero"),
    ("literal", "/dev/random"),
    ("literal", "/dev/urandom"),
    ("literal", "/dev/dtracehelper"),
    ("subpath", "/dev/fd"),
];

/// The mach services a program on macOS needs to start and name its user. Not every service:
/// the keychain is one, and a check never reaches it.
pub const MACOS_MACH: &[&str] = &[
    "com.apple.system.opendirectoryd.libinfo",
    "com.apple.system.notification_center",
    "com.apple.system.logger",
    "com.apple.logd",
    "com.apple.diagnosticd",
];

/// The `sandbox-exec` profile: deny by default (never `allow default`), then allow running
/// programs, reading the system list, reading and writing the scratch, and, with
/// `network = true` only, the network. A hidden path inside the system list is denied on top;
/// each directory of `read_only` (the object store a history check reads, G267) is readable
/// after that, never writable.
#[must_use]
pub fn macos_profile(
    hidden: &[PathBuf],
    (scratch, read_only): (&Path, &[PathBuf]),
    network: bool,
) -> String {
    let quote = |path: &Path| {
        format!(
            "\"{}\"",
            path.display()
                .to_string()
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
        )
    };
    let filter = |kind: &str, path: &Path| format!("({kind} {})", quote(path));
    let scratch = real(scratch);
    let mut rules = vec![
        "(version 1)(deny default)".to_owned(),
        "(allow process-fork)(allow process-exec)(allow process-info* (target same-sandbox))(allow signal (target same-sandbox))(allow sysctl-read)".to_owned(),
    ];
    let mach: Vec<String> = MACOS_MACH
        .iter()
        .map(|name| format!("(global-name \"{name}\")"))
        .collect();
    rules.push(format!("(allow mach-lookup {})", mach.join(" ")));
    // A path is opened by walking it: each directory above the scratch and the root itself
    // can be looked up, never listed or read.
    let read_only: Vec<PathBuf> = read_only.iter().map(PathBuf::as_path).map(real).collect();
    let mut ancestors: Vec<String> = std::iter::once(&scratch)
        .chain(&read_only)
        .flat_map(|path| path.ancestors().skip(1))
        .map(|dir| filter("literal", dir))
        .collect();
    ancestors.sort();
    ancestors.dedup();
    for link in ["/etc", "/var", "/tmp", "/private"] {
        ancestors.push(filter("literal", Path::new(link)));
    }
    rules.push(format!(
        "(allow file-read-metadata {})",
        ancestors.join(" ")
    ));
    // The dynamic loader reads the root's names before `main` (macOS 27 aborts every program
    // without it). That lists `/`, nothing below it.
    rules.push("(allow file-read-data (literal \"/\"))".to_owned());
    let read: Vec<String> = MACOS_READ
        .iter()
        .map(|(kind, path)| filter(kind, Path::new(path)))
        .collect();
    rules.push(format!("(allow file-read* {})", read.join(" ")));
    rules.push(
        "(allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/dtracehelper\") (subpath \"/dev/fd\"))".to_owned(),
    );
    if network {
        rules.push("(allow network*)(allow system-socket)(allow file-read* (literal \"/private/var/run/resolv.conf\") (subpath \"/private/etc/ssl\"))(allow mach-lookup (global-name \"com.apple.dnssd.service\") (global-name \"com.apple.SystemConfiguration.configd\") (global-name \"com.apple.trustd\"))".to_owned());
    }
    let denied: Vec<String> = hidden
        .iter()
        .map(|path| {
            let path = real(path);
            if path.is_file() {
                filter("literal", &path)
            } else {
                filter("subpath", &path)
            }
        })
        .collect();
    if !denied.is_empty() {
        rules.push(format!(
            "(deny file-read* file-write* {})",
            denied.join(" ")
        ));
    }
    // G267: the store a history check reads, under the hidden repository: readable after the
    // deny above (the later rule wins), and nothing allows a write there.
    if !read_only.is_empty() {
        let readable: Vec<String> = read_only.iter().map(|dir| filter("subpath", dir)).collect();
        rules.push(format!("(allow file-read* {})", readable.join(" ")));
    }
    rules.push(format!(
        "(allow file-read* file-write* {})",
        filter("subpath", &scratch)
    ));
    rules.concat()
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::unseen_on_path;
    use super::{bwrap_args, macos_profile};
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    /// G62 on macOS, as text: the profile denies by default, never allows by default, allows
    /// the scratch read-write, and the network only with `network = true`.
    #[test]
    fn the_macos_profile_is_an_allow_list() {
        let scratch = Path::new("/nonexistent/scratch/check-0");
        let hidden = [PathBuf::from("/nonexistent/repo")];
        let closed = macos_profile(&hidden, (scratch, &[]), false);
        assert!(closed.starts_with("(version 1)(deny default)"), "{closed}");
        assert!(!closed.contains("(allow default)"), "{closed}");
        assert!(!closed.contains("network"), "{closed}");
        assert!(
            closed.ends_with(
                "(allow file-read* file-write* (subpath \"/nonexistent/scratch/check-0\"))"
            ),
            "{closed}"
        );
        assert!(
            closed.contains("(deny file-read* file-write* (subpath \"/nonexistent/repo\"))"),
            "{closed}"
        );
        // The loader lists the root's names to start any program (macOS 27 aborts it
        // otherwise), but nothing below the root is readable, and HOME is not on the list.
        assert!(
            closed.contains("(allow file-read-data (literal \"/\"))"),
            "{closed}"
        );
        assert!(!closed.contains("(subpath \"/\")"), "{closed}");
        assert!(!closed.contains("/Users"), "{closed}");
        let open = macos_profile(&hidden, (scratch, &[]), true);
        assert!(open.contains("(allow network*)"), "{open}");
        assert!(!open.contains("(allow default)"), "{open}");
        // G267: a history check reads the store under the hidden repository, after the deny,
        // and never writes it.
        let store = [PathBuf::from("/nonexistent/repo/.git/objects")];
        let history = macos_profile(&hidden, (scratch, &store), false);
        let deny = history.find("(deny file-read* file-write*").unwrap();
        let read = history
            .find("(allow file-read* (subpath \"/nonexistent/repo/.git/objects\"))")
            .unwrap_or_else(|| panic!("{history}"));
        assert!(deny < read, "{history}");
        assert!(
            !history.contains("file-write* (subpath \"/nonexistent/repo/.git/objects\")"),
            "{history}"
        );
    }

    /// G979: a link in a read path whose file lies outside every read path is named with that
    /// file; a link inside the read path, a plain file and every one with no sandbox are not; an
    /// `env` place the sandbox does not show is named itself.
    #[cfg(unix)]
    #[test]
    fn a_link_to_a_file_the_sandbox_hides_is_named() {
        use super::{real, unseen_links};
        let home = tempfile::tempdir().unwrap();
        let (tools, store) = (home.path().join("tools"), home.path().join("store"));
        std::fs::create_dir(&tools).unwrap();
        std::fs::create_dir(&store).unwrap();
        std::fs::write(store.join("pnpm.cjs"), "").unwrap();
        std::fs::write(tools.join("node"), "").unwrap();
        std::os::unix::fs::symlink(store.join("pnpm.cjs"), tools.join("pnpm")).unwrap();
        std::os::unix::fs::symlink("node", tools.join("nodejs")).unwrap();
        let places = vec![tools.display().to_string()];
        let read = [tools.clone()];
        for kind in ["bwrap", "sandbox-exec"] {
            assert_eq!(
                unseen_links(kind, &places, (&read, &[]), false),
                vec![(tools.join("pnpm"), store.join("pnpm.cjs"))],
                "{kind}"
            );
            let both = [tools.clone(), store.clone()];
            assert!(
                unseen_links(kind, &places, (&both, &[]), false).is_empty(),
                "{kind}"
            );
            let lost = vec![store.display().to_string()];
            assert_eq!(
                unseen_links(kind, &lost, (&read, &[]), false),
                vec![(store.clone(), real(&store))],
                "{kind}"
            );
        }
        assert_eq!(
            unseen_links("none", &places, (&read, &[]), false),
            Vec::<(std::path::PathBuf, std::path::PathBuf)>::new()
        );
    }

    /// G978: a `path` directory the sandbox does not show is named; one a read path shows (or a
    /// read path above it), one this box lacks, and every one with no sandbox are not.
    #[cfg(unix)]
    #[test]
    fn a_path_directory_outside_the_sandbox_is_named() {
        let home = tempfile::tempdir().unwrap();
        let tools = home.path().join("tools");
        std::fs::create_dir(&tools).unwrap();
        let named = tools.display().to_string();
        let path = vec![named.clone(), "/usr/bin".to_owned(), "/bin".to_owned()];
        for kind in ["bwrap", "sandbox-exec"] {
            assert_eq!(
                unseen_on_path(kind, &path, (&[], &[]), false),
                Some(named.as_str()),
                "{kind}"
            );
            let read = [tools.clone()];
            assert_eq!(
                unseen_on_path(kind, &path, (&read, &[]), false),
                None,
                "{kind}"
            );
            let above = [home.path().to_path_buf()];
            assert_eq!(
                unseen_on_path(kind, &path, (&above, &[]), false),
                None,
                "{kind}"
            );
            // A hidden path hides a system directory, and a read path reopens it.
            let usr_bin = ["/usr/bin".to_owned()];
            let hidden = [PathBuf::from("/usr/bin")];
            assert_eq!(
                unseen_on_path(kind, &usr_bin, (&[], &hidden), false),
                Some("/usr/bin"),
                "{kind}"
            );
            assert_eq!(
                unseen_on_path(kind, &usr_bin, (&hidden, &hidden), false),
                None,
                "{kind}"
            );
        }
        let absent = vec![home.path().join("absent").display().to_string()];
        assert_eq!(unseen_on_path("bwrap", &absent, (&[], &[]), false), None);
        assert_eq!(unseen_on_path("none", &path, (&[], &[]), false), None);
    }

    /// G1140: `bwrap` run by root keeps every capability unless it is told to drop them, so
    /// the system part drops them all for a root caller; a caller that is not root has none.
    #[test]
    fn a_root_caller_drops_every_capability_in_the_sandbox() {
        // GIVEN the system part for a root caller and for one that is not root
        let root = super::system_args(false, true);
        let user = super::system_args(false, false);
        // THEN only the root caller's names --cap-drop ALL
        assert!(
            root.windows(2)
                .any(|pair| pair[0] == "--cap-drop" && pair[1] == "ALL"),
            "{root:?}"
        );
        assert!(!user.contains(&OsString::from("--cap-drop")), "{user:?}");
    }

    /// G1140, run: a check in the `bwrap` sandbox has no effective capability, whoever runs
    /// bay; run by root, this is the case the flag is for.
    #[test]
    fn a_check_in_the_bwrap_sandbox_has_no_capability() {
        // GIVEN a box whose checks run in bwrap
        if crate::check::sandbox_kind() != "bwrap" {
            return;
        }
        // WHEN a program in the sandbox reads its own status
        let out = std::process::Command::new("bwrap")
            .args(super::bwrap_system_args(false))
            .args(["cat", "/proc/self/status"])
            .output()
            .unwrap();
        // THEN its effective capability set is empty
        let status = String::from_utf8_lossy(&out.stdout);
        let effective = status
            .lines()
            .find_map(|line| line.strip_prefix("CapEff:"))
            .map(str::trim);
        assert_eq!(effective, Some("0000000000000000"), "{status}");
    }

    /// G62 on Linux, as arguments: `/` is never bound, the network is unshared unless the
    /// check declares it, and the scratch is bound read-write last, then its `tmp` at the short
    /// path (G948).
    #[test]
    fn the_bwrap_arguments_are_an_allow_list() {
        let scratch = Path::new("/nonexistent/scratch/check-0");
        let args = bwrap_args(&[], (scratch, &[]), false);
        let text: Vec<&str> = args.iter().filter_map(|arg| arg.to_str()).collect();
        assert!(
            !text
                .windows(2)
                .any(|pair| pair[1] == "/" && pair[0].ends_with("bind")),
            "{text:?}"
        );
        assert!(text.contains(&"--unshare-net"), "{text:?}");
        assert!(
            !text.contains(&"/home") && !text.contains(&"/etc"),
            "{text:?}"
        );
        assert_eq!(
            &args[args.len() - 6..],
            &[
                OsString::from("--bind"),
                OsString::from(scratch),
                OsString::from(scratch),
                OsString::from("--bind"),
                OsString::from(scratch.join("tmp")),
                OsString::from(super::BWRAP_TMP)
            ]
        );
        let open = bwrap_args(&[], (scratch, &[]), true);
        assert!(!open.contains(&OsString::from("--unshare-net")));
        assert!(open.contains(&OsString::from("/etc/resolv.conf")));
        // G267: the store a history check reads is bound read-only at its own path, before the
        // scratch, which stays the last bind but for its `tmp` (G948).
        let store = PathBuf::from("/nonexistent/repo/.git/objects");
        let history = bwrap_args(&[], (scratch, std::slice::from_ref(&store)), false);
        assert!(
            history.windows(3).any(|three| three
                == [
                    OsString::from("--ro-bind"),
                    OsString::from(&store),
                    OsString::from(&store)
                ]),
            "{history:?}"
        );
        assert!(
            !history
                .windows(2)
                .any(|pair| pair[0] == "--bind" && pair[1] == store.as_os_str()),
            "{history:?}"
        );
        assert_eq!(history[history.len() - 6], OsString::from("--bind"));
    }
}
