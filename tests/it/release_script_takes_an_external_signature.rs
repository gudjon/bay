//! G151. `scripts/release.sh` takes a signature made by an external signer (a hardware key
//! that signs only with a touch): `attach-sig` copies it in only when it verifies against a
//! key in `scripts/release/allowed_signers`, and `publish` refuses a release whose
//! `SHA256SUMS.sig` is absent or does not verify. `publish` tags a commit on main, or a patch of
//! an older minor on its own line, `origin/release-<MAJOR>.<MINOR>`. The script runs in a
//! throwaway repository whose allowed-signers file lists a throwaway key A; no build and no
//! network is involved.
//!
//! Guard to mutate for the release line: `scripts/release.sh` `publish`: drop the
//! `origin/release-$minor` alternative (a patch of an older minor is refused).
//!
//! `build` packages a Windows target as `bay-<target>.zip` with `bay.exe` at its root, the archive
//! `bay update` asks for, and `publish` uploads it. Guards to mutate: `check_windows_tools` (a host
//! without cargo-xwin finds out after the other builds), and the `vcruntime` refusal in `build`.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

const VERSION: &str = "9.9.9";

struct Release {
    root: TempDir,
}

fn ok(cmd: &mut Command) -> Output {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {out:?}");
    out
}

impl Release {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join("scripts/release")).unwrap();
        std::fs::create_dir_all(root.path().join("keys")).unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/release.sh"),
            repo.join("scripts/release.sh"),
        )
        .unwrap();
        std::fs::write(
            repo.join("Cargo.toml"),
            format!("[package]\nname = \"x\"\nversion = \"{VERSION}\"\n"),
        )
        .unwrap();
        std::fs::write(
            repo.join("CHANGELOG.md"),
            format!("# Changelog\n\n## {VERSION}\nPre-release.\n"),
        )
        .unwrap();
        let release = Self { root };
        let a = release.keygen("a");
        std::fs::write(
            repo.join("scripts/release/allowed_signers"),
            format!(
                "bay-release namespaces=\"bay-release\" {}\n",
                public_line(&a)
            ),
        )
        .unwrap();
        release.git(&["init", "-q"]);
        release.git(&["add", "."]);
        release.git(&["commit", "-q", "-m", "release fixture"]);
        let out = release.out();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("VERSION"), format!("{VERSION}\n")).unwrap();
        let sums = Command::new("shasum")
            .args(["-a", "256", "VERSION"])
            .current_dir(&out)
            .output()
            .unwrap();
        std::fs::write(out.join("SHA256SUMS"), sums.stdout).unwrap();
        std::fs::write(out.join("COMMIT"), format!("{}\n", release.head())).unwrap();
        release
    }

    fn repo(&self) -> PathBuf {
        self.root.path().join("repo")
    }

    fn out(&self) -> PathBuf {
        self.repo().join("target/release").join(VERSION)
    }

    fn git(&self, args: &[&str]) {
        ok(Command::new("git")
            .arg("-C")
            .arg(self.repo())
            .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1"));
    }

    fn head(&self) -> String {
        let out = ok(Command::new("git")
            .arg("-C")
            .arg(self.repo())
            .args(["rev-parse", "HEAD"]));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn keygen(&self, name: &str) -> PathBuf {
        let key = self.root.path().join("keys").join(name);
        ok(Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key));
        key
    }

    /// A signature over the release's SHA256SUMS by `key`, outside the release directory.
    fn signed_by(&self, key: &Path) -> PathBuf {
        let name = key.file_name().unwrap().to_string_lossy().into_owned();
        let sums = self.root.path().join(format!("sums-{name}"));
        std::fs::copy(self.out().join("SHA256SUMS"), &sums).unwrap();
        ok(Command::new("ssh-keygen")
            .args(["-Y", "sign", "-q", "-n", "bay-release", "-f"])
            .arg(key)
            .arg(&sums));
        sums.with_file_name(format!("sums-{name}.sig"))
    }

    fn script(&self, args: &[&str]) -> (i32, String) {
        self.script_with(args, &[])
    }

    /// Stand-ins for what `build` runs: a gate that passes, a `cargo` that logs its arguments and
    /// writes the binary it was asked for, and a `zip` whose archive names its one entry. They
    /// read `FAKE_XWIN_EXIT` (the exit of `cargo xwin --version`), `FAKE_IMPORTS` (text in the
    /// built binary) and `FAKE_BROKEN` (a target that does not compile).
    fn fake_build_tools(&self) {
        let log = self.root.path().display();
        let bin = self.root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let cargo = format!(
            r#"#!/bin/sh
echo "$*" >> {log}/cargo-args
[ "$1 $2" = "xwin --version" ] && exit "${{FAKE_XWIN_EXIT:-0}}"
case "$*" in *"${{FAKE_BROKEN:-no such target}}"*) exit 101 ;; esac
while [ $# -gt 0 ]; do
    if [ "$1" = --target ]; then
        dir="${{CARGO_TARGET_DIR:-target}}/$2/release"
        mkdir -p "$dir"
        case $2 in *-windows-*) name=bay.exe ;; *) name=bay ;; esac
        echo "$2 $BAY_RELEASE_VERSION ${{FAKE_IMPORTS:-}}" > "$dir/$name"
    fi
    shift
done
"#
        );
        let zip = "#!/bin/sh\n[ $# -eq 4 ] && { echo \"$4\"; cat \"$4\"; } > \"$3\"\n";
        for (path, text) in [
            (bin.join("cargo"), cargo.as_str()),
            (bin.join("zip"), zip),
            (self.repo().join("scripts/gate.sh"), "#!/bin/sh\n"),
        ] {
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
        }
    }

    /// The arguments of every `cargo` the script ran, one line each.
    fn cargo_args(&self) -> String {
        std::fs::read_to_string(self.root.path().join("cargo-args")).unwrap()
    }

    fn script_with(&self, args: &[&str], envs: &[(&str, &str)]) -> (i32, String) {
        // A `gh` that records its arguments and the notes file, in place of the real one.
        let bin = self.root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let gh = bin.join("gh");
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > {log}/gh-args\nwhile [ $# -gt 0 ]; do [ \"$1\" = --notes-file ] && cp \"$2\" {log}/gh-notes; shift; done\n",
                log = self.root.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let out = Command::new("sh")
            .arg("scripts/release.sh")
            .args(args)
            .current_dir(self.repo())
            .env("PATH", path)
            .env("HOME", self.root.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

fn public_line(key: &Path) -> String {
    let text = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    text.split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn attach_sig_takes_only_a_signature_by_a_listed_key() {
    let release = Release::new();
    let b = release.keygen("b");
    let (code, stderr) = release.script(&[
        "attach-sig",
        VERSION,
        release.signed_by(&b).to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("does not verify"), "{stderr}");
    assert!(!release.out().join("SHA256SUMS.sig").exists());

    let a = release.root.path().join("keys/a");
    let signature = release.signed_by(&a);
    let (code, stderr) = release.script(&["attach-sig", VERSION, signature.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        std::fs::read(release.out().join("SHA256SUMS.sig")).unwrap(),
        std::fs::read(&signature).unwrap()
    );
}

#[test]
fn publish_refuses_an_absent_or_unverified_signature() {
    let release = Release::new();
    let (code, stderr) = release.script(&["publish", VERSION]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("SHA256SUMS.sig is absent"), "{stderr}");

    let b = release.keygen("b");
    std::fs::copy(release.signed_by(&b), release.out().join("SHA256SUMS.sig")).unwrap();
    let (code, stderr) = release.script(&["publish", VERSION]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("does not verify"), "{stderr}");
}

/// publish tags the commit build recorded and reads its notes there, so trunk can move while an
/// external signature is made; a release directory without that record is refused.
#[test]
fn publish_tags_the_built_commit_after_trunk_moved() {
    let release = Release::new();
    let built = release.head();
    let origin = release.root.path().join("origin.git");
    ok(Command::new("git")
        .arg("init")
        .arg("-q")
        .arg("--bare")
        .arg(&origin));
    release.git(&["remote", "add", "origin", origin.to_str().unwrap()]);
    std::fs::write(release.repo().join("later.txt"), "later\n").unwrap();
    release.git(&["add", "later.txt"]);
    std::fs::write(
        release.repo().join("CHANGELOG.md"),
        "# Changelog\n\n## 9.9.10\nLater.\n\n## 9.9.9\nMoved on.\n",
    )
    .unwrap();
    release.git(&["commit", "-qam", "trunk moves on"]);
    release.git(&["push", "-q", "origin", "HEAD:refs/heads/main"]);
    assert_ne!(release.head(), built);

    let a = release.root.path().join("keys/a");
    let (code, stderr) = release.script(&[
        "attach-sig",
        VERSION,
        release.signed_by(&a).to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let (code, stderr) = release.script(&["publish", VERSION]);
    assert_eq!(code, 0, "{stderr}");
    let args = std::fs::read_to_string(release.root.path().join("gh-args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    let target = args.iter().position(|arg| *arg == "--target").unwrap();
    assert_eq!(args[target + 1], built, "{args:?}");
    let notes = std::fs::read_to_string(release.root.path().join("gh-notes")).unwrap();
    assert!(
        notes.contains("Pre-release."),
        "the built commit's notes: {notes}"
    );
    assert!(!notes.contains("Moved on."), "{notes}");
    assert!(notes.contains(&format!("Built from {built}.")), "{notes}");

    std::fs::remove_file(release.out().join("COMMIT")).unwrap();
    let (code, stderr) = release.script(&["publish", VERSION]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("COMMIT is absent"), "{stderr}");
}

/// A patch of an older minor is built on its own line (0.3.8 on release-0.3 while main holds
/// 0.4): publish takes a built commit on `origin/release-<MAJOR>.<MINOR>` of the version's own
/// minor, and refuses one on neither that line nor main (the Mac's report, 2026-10-24).
#[test]
fn publish_takes_a_commit_on_its_minors_release_line() {
    let release = Release::new();
    let built = release.head();
    let origin = release.root.path().join("origin.git");
    ok(Command::new("git")
        .arg("init")
        .arg("-q")
        .arg("--bare")
        .arg(&origin));
    release.git(&["remote", "add", "origin", origin.to_str().unwrap()]);
    // main is another line that never held the built commit.
    release.git(&["checkout", "-q", "--orphan", "other"]);
    release.git(&["commit", "-q", "-m", "main of the next minor"]);
    release.git(&["push", "-q", "origin", "HEAD:refs/heads/main"]);
    release.git(&["checkout", "-q", "-f", &built]);
    let a = release.root.path().join("keys/a");
    let (code, stderr) = release.script(&[
        "attach-sig",
        VERSION,
        release.signed_by(&a).to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");

    let (code, stderr) = release.script(&["publish", VERSION]);
    assert_eq!(
        code, 1,
        "a commit on no release line was published: {stderr}"
    );
    assert!(
        stderr.contains("on neither origin/main nor origin/release-9.9"),
        "{stderr}"
    );

    release.git(&[
        "push",
        "-q",
        "origin",
        &format!("{built}:refs/heads/release-9.9"),
    ]);
    let (code, stderr) = release.script(&["publish", VERSION]);
    assert_eq!(code, 0, "{stderr}");
}

const WINDOWS: &str = "x86_64-pc-windows-msvc";
const TARGETS: (&str, &str) = (
    "BAY_RELEASE_TARGETS",
    "x86_64-unknown-linux-musl x86_64-pc-windows-msvc",
);
const EXTERNAL: (&str, &str) = ("BAY_RELEASE_EXTERNAL_SIGNER", "1");

#[test]
fn a_windows_target_is_built_signed_and_published_as_a_zip() {
    let release = Release::new();
    release.fake_build_tools();
    let (code, stderr) = release.script_with(&["build", VERSION], &[TARGETS, EXTERNAL]);
    assert_eq!(code, 0, "{stderr}");
    let built = release.cargo_args();
    assert!(
        built.contains(&format!(
            "xwin build -q --release --locked --target {WINDOWS}"
        )),
        "{built}"
    );
    let zip = std::fs::read_to_string(release.out().join(format!("bay-{WINDOWS}.zip"))).unwrap();
    assert!(zip.starts_with("bay.exe\n"), "{zip}");
    let sums = std::fs::read_to_string(release.out().join("SHA256SUMS")).unwrap();
    let names: Vec<&str> = sums
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1))
        .collect();
    assert_eq!(
        names,
        [
            "VERSION",
            "bay-x86_64-pc-windows-msvc.zip",
            "bay-x86_64-unknown-linux-musl.tar.gz"
        ]
    );

    let origin = release.root.path().join("origin.git");
    ok(Command::new("git")
        .args(["init", "-q", "--bare"])
        .arg(&origin));
    release.git(&["remote", "add", "origin", origin.to_str().unwrap()]);
    release.git(&["push", "-q", "origin", "HEAD:refs/heads/main"]);
    let a = release.root.path().join("keys/a");
    let (code, stderr) = release.script(&[
        "attach-sig",
        VERSION,
        release.signed_by(&a).to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let (code, stderr) = release.script(&["publish", VERSION]);
    assert_eq!(code, 0, "{stderr}");
    let args = std::fs::read_to_string(release.root.path().join("gh-args")).unwrap();
    for name in names {
        assert!(
            args.lines().any(|arg| arg.ends_with(name)),
            "{name}: {args}"
        );
    }
}

/// One cargo run compiles every target of a builder, beside the Windows one; `compile` does that part
/// alone, with no gate evidence and nothing packaged, so it can run while the gate does.
#[test]
fn compile_builds_every_target_of_a_builder_in_one_run_and_packages_nothing() {
    let release = Release::new();
    release.fake_build_tools();
    std::fs::write(
        release.repo().join("scripts/gate.sh"),
        "#!/bin/sh\nexit 1\n",
    )
    .unwrap();
    release.git(&["add", "scripts/gate.sh"]);
    release.git(&["commit", "-qm", "a gate that does not pass"]);
    std::fs::remove_dir_all(release.out()).unwrap();
    let (arm, intel) = ("aarch64-unknown-linux-musl", "x86_64-unknown-linux-musl");
    let targets = format!("{arm} {intel} {WINDOWS}");
    let envs = [("BAY_RELEASE_TARGETS", targets.as_str()), EXTERNAL];

    let (code, stderr) = release.script_with(&["compile", VERSION], &envs);
    assert_eq!(code, 0, "{stderr}");
    let ran = release.cargo_args();
    let mut ran: Vec<&str> = ran.lines().filter(|l| !l.contains("--version")).collect();
    ran.sort_unstable();
    assert_eq!(
        ran,
        [
            format!("xwin build -q --release --locked --target {WINDOWS}"),
            format!("zigbuild -q --release --locked --target {arm} --target {intel}"),
        ]
    );
    assert!(!release.out().exists(), "compile packaged a release");

    let (code, _) = release.script_with(&["build", VERSION], &envs);
    assert_eq!(code, 1, "build went on without the gate's evidence");
    assert!(!release.out().exists());
}

/// A target that does not compile stops the release, whichever of the two runs it is in.
#[test]
fn a_target_that_does_not_compile_stops_the_build() {
    for broken in [WINDOWS, "x86_64-unknown-linux-musl"] {
        let release = Release::new();
        release.fake_build_tools();
        let (code, stderr) = release.script_with(
            &["build", VERSION],
            &[TARGETS, EXTERNAL, ("FAKE_BROKEN", broken)],
        );
        assert_eq!(code, 1, "{broken}: {stderr}");
        assert!(stderr.contains("did not compile"), "{broken}: {stderr}");
        assert!(!release.out().join("SHA256SUMS").exists(), "{broken}");
    }
}

#[test]
fn a_host_without_cargo_xwin_is_told_before_anything_is_built() {
    let release = Release::new();
    release.fake_build_tools();
    let (code, stderr) = release.script_with(
        &["build", VERSION],
        &[TARGETS, EXTERNAL, ("FAKE_XWIN_EXIT", "101")],
    );
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("needs cargo-xwin"), "{stderr}");
    assert_eq!(release.cargo_args(), "xwin --version\n");
}

#[test]
fn a_windows_build_that_needs_the_visual_c_runtime_is_refused() {
    let release = Release::new();
    release.fake_build_tools();
    let (code, stderr) = release.script_with(
        &["build", VERSION],
        &[TARGETS, EXTERNAL, ("FAKE_IMPORTS", "VCRUNTIME140.dll")],
    );
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("Visual C++ runtime"), "{stderr}");
    assert!(!release.out().join("SHA256SUMS").exists());
}
