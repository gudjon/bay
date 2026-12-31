//! SSH signatures (`GIT-FEATURES`).
//!
//! Commits are signed by Git (`gpg.format=ssh`, `commit-tree -S`) and verified with
//! `git verify-commit` against the class file the commit must verify against; the exit code
//! is the only accept signal, and the principal must equal the actor the commit names.
//! Evidence records are signed with `ssh-keygen -Y sign -n bay-producer` over their canonical
//! JSON. Keys are this machine's: local Git config `bay.agentKey`, `bay.runnerKey`,
//! `bay.producerKey`, with `bay.runnerName` and `bay.producerName`.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::git::{self, Git, GitError};

/// The Git config keys 0.4.0 renamed: each old name and
/// the one bay reads. bay never reads an old name; `bay install` moves its value to the new one
/// (`--machine` in global config, else in the clone's), and `bay doctor` names one still set.
pub const RENAMED_KEYS: &[(&str, &str)] = &[
    ("bay.executorKey", "bay.runnerKey"),
    ("bay.executorName", "bay.runnerName"),
    ("bay.executorSandbox", "bay.runnerSandbox"),
];

/// The [`RENAMED_KEYS`] whose old name is still set where `git` reads its config, each with the
/// new name.
#[must_use]
pub fn renamed_keys_set(git: &Git) -> Vec<(&'static str, &'static str)> {
    RENAMED_KEYS
        .iter()
        .copied()
        .filter(|(old, _)| config(git, old).is_some())
        .collect()
}

/// A key and the principal it signs as.
#[derive(Clone, Debug)]
pub struct Signer {
    pub key: PathBuf,
    pub name: String,
}

impl Signer {
    /// The `-c` options and identity under which Git signs a commit with this key.
    #[must_use]
    pub fn config_args(&self) -> Vec<String> {
        vec![
            "-c".to_owned(),
            "gpg.format=ssh".to_owned(),
            "-c".to_owned(),
            format!("user.signingkey={}", self.key.display()),
        ]
    }

    #[must_use]
    pub fn identity(&self) -> Vec<(String, String)> {
        let email = format!("{}@bay.invalid", self.name);
        vec![
            ("GIT_AUTHOR_NAME".to_owned(), self.name.clone()),
            ("GIT_AUTHOR_EMAIL".to_owned(), email.clone()),
            ("GIT_COMMITTER_NAME".to_owned(), self.name.clone()),
            ("GIT_COMMITTER_EMAIL".to_owned(), email),
        ]
    }
}

/// This machine's signing keys, from local Git config.
#[derive(Clone, Debug)]
pub struct Keys {
    pub agent: Option<PathBuf>,
    pub executor: Option<Signer>,
    pub producer: Option<Signer>,
    /// The operator-chosen names, with or without keys. Every executor needs its own producer
    /// name: one producer name used by two executors collides on one notes ref. A clone that
    /// names no producer takes one of its own when it first writes unsigned evidence (G297,
    /// [`own_producer_name`]).
    pub executor_name: String,
    pub producer_name: String,
    /// `bay.reviewerName`, when this machine records reviews (G75).
    pub reviewer_name: Option<String>,
    /// `bay.approverName`, when a person approves from this machine (G245).
    pub approver_name: Option<String>,
}

fn config(git: &Git, key: &str) -> Option<String> {
    git.config_get(key)
        .ok()
        .flatten()
        .filter(|value| !value.is_empty())
}

/// G297: the producer name this clone writes unsigned evidence under. One name has one writer,
/// so a clone that set no `bay.producerName` takes a name of its own, `local-<id>`, the first
/// time it writes, and keeps it in its own Git config: two machines of a team under
/// `signing = "approvals"` never write one evidence ref. Until that first write the clone holds
/// no record under the new name, and a read names it `local` ([`Keys::load`]); a command that
/// only reads writes no config. A clone whose config cannot be written keeps `local`.
#[must_use]
pub fn own_producer_name(git: &Git) -> String {
    if let Some(name) = config(git, "bay.producerName") {
        return name;
    }
    let Ok(id) = crate::ids::new_change_id() else {
        return UNNAMED.to_owned();
    };
    let name = format!("local-{id}");
    match git.run(&["config", "--local", "bay.producerName", &name]) {
        Ok(_) => name,
        Err(_) => UNNAMED.to_owned(),
    }
}

/// The name of a runner or producer this clone did not name (`bay.runnerName`,
/// `bay.producerName` unset): a change's own run, on a clone that is no runner (G679).
pub const UNNAMED: &str = "local";

impl Keys {
    /// Validates the operator-chosen names.
    ///
    /// # Errors
    ///
    /// The executor or producer name is not a valid bay name.
    pub fn validate(&self) -> Result<(), String> {
        crate::names::operator_name(&self.executor_name)
            .map_err(|why| format!("bay.runnerName: {why}"))?;
        crate::names::operator_name(&self.producer_name)
            .map_err(|why| format!("bay.producerName: {why}"))
    }

    #[must_use]
    pub fn load(git: &Git) -> Self {
        let named = |key: &str, name: &str| {
            config(git, key).map(|path| Signer {
                key: PathBuf::from(path),
                name: config(git, name).unwrap_or_else(|| UNNAMED.to_owned()),
            })
        };
        Self {
            agent: config(git, "bay.agentKey").map(PathBuf::from),
            executor: named("bay.runnerKey", "bay.runnerName"),
            producer: named("bay.producerKey", "bay.producerName"),
            executor_name: config(git, "bay.runnerName").unwrap_or_else(|| UNNAMED.to_owned()),
            producer_name: config(git, "bay.producerName").unwrap_or_else(|| UNNAMED.to_owned()),
            reviewer_name: config(git, "bay.reviewerName"),
            approver_name: config(git, "bay.approverName"),
        }
    }

    /// Every name this machine writes evidence as: its producer and, when set, its reviewer and
    /// its approver. Only this machine writes their notes refs, so no fetch overwrites them.
    #[must_use]
    pub fn own_names(&self) -> Vec<&str> {
        std::iter::once(self.producer_name.as_str())
            .chain(self.reviewer_name.as_deref())
            .chain(self.approver_name.as_deref())
            .collect()
    }
}

/// Verifies `commit` against `allowed` (one class file). Returns the principal on a good
/// signature, or `None` when it does not verify.
///
/// # Errors
///
/// A git fault other than a failed verification.
pub fn verify_commit(git: &Git, commit: &str, allowed: &Path) -> Result<Option<String>, GitError> {
    Ok(verify_commit_key(git, commit, allowed)?.map(|(principal, _)| principal))
}

/// [`verify_commit`], with the signing key's fingerprint (`SHA256:…`) next to the principal.
///
/// G987 (a load run, 2026-11-29: a batch visit ran `git verify-commit` about 95 times, 3.3 s of
/// its 17.4 s, on commits the visit before it had verified). A verdict depends only on the
/// commit, which a full object id names for good, the bytes of the class file, and the Git that
/// reads them under its config, so a yes is kept in the store's answers under those and read
/// back by every later process. Git verifies against a copy of exactly the bytes the answer is
/// keyed by, so a key taken out of the class file is never answered from what was kept. A no is
/// never kept: Git or ssh-keygen may have failed for a reason of the moment.
///
/// # Errors
///
/// A git fault other than a failed verification.
pub fn verify_commit_key(
    git: &Git,
    commit: &str,
    allowed: &Path,
) -> Result<Option<(String, String)>, GitError> {
    let Some((common, key, keys)) = kept_key(git, commit, allowed) else {
        return verify_commit_by_git(git, commit, allowed);
    };
    if let Some(kept) = crate::facts::get(&common, &key)
        .as_deref()
        .and_then(kept_answer)
    {
        return Ok(Some(kept));
    }
    let Ok(dir) = tempdir() else {
        return verify_commit_by_git(git, commit, allowed);
    };
    let copy = dir.join("allowed_signers");
    let verified = if std::fs::write(&copy, &keys).is_ok() {
        verify_commit_by_git(git, commit, &copy).map(|verified| (verified, true))
    } else {
        verify_commit_by_git(git, commit, allowed).map(|verified| (verified, false))
    };
    let _ = std::fs::remove_dir_all(&dir);
    let (verified, copied) = verified?;
    if copied && let Some((principal, fingerprint)) = &verified {
        crate::facts::put(
            &common,
            &key,
            format!("{principal}\n{fingerprint}").as_bytes(),
        );
    }
    Ok(verified)
}

/// G987: where a verdict on `commit` against `allowed` is kept, its key, and the bytes of
/// `allowed` it is keyed by. `None` when none can be kept: `commit` is no full object id, the
/// store keeps no answers, or `allowed` cannot be read.
fn kept_key(git: &Git, commit: &str, allowed: &Path) -> Option<(PathBuf, [u8; 32], Vec<u8>)> {
    if !crate::compact::is_object_id(commit) {
        return None;
    }
    let (common, context) = git.facts()?;
    let keys = std::fs::read(allowed).ok()?;
    let key = crate::facts::key(&context, "verify-commit", &[commit], Some(&keys));
    Some((common, key, keys))
}

/// A kept verdict: the principal, a line break, and the key's fingerprint.
fn kept_answer(kept: &[u8]) -> Option<(String, String)> {
    let (principal, fingerprint) = std::str::from_utf8(kept).ok()?.split_once('\n')?;
    (!principal.is_empty()).then(|| (principal.to_owned(), fingerprint.to_owned()))
}

/// [`verify_commit_key`], asked of Git.
fn verify_commit_by_git(
    git: &Git,
    commit: &str,
    allowed: &Path,
) -> Result<Option<(String, String)>, GitError> {
    let setting = format!("gpg.ssh.allowedSignersFile={}", allowed.display());
    let (code, stdout, stderr) =
        git.run_status(&["-c", &setting, "verify-commit", "--raw", commit])?;
    if code != 0 {
        return Ok(None);
    }
    let text = format!("{stdout}\n{stderr}");
    Ok(text.lines().find_map(|line| {
        // Git's own words for an SSH signature: a name in an OpenPGP one may hold any text.
        let rest = line.strip_prefix("Good \"git\" signature for ")?;
        let (principal, key) = rest.split_once(" with ")?;
        let fingerprint = key.rsplit(' ').next().unwrap_or_default();
        Some((principal.to_owned(), fingerprint.to_owned()))
    }))
}

/// The fingerprint (`SHA256:…`) of the key at `key`, as `ssh-keygen -l` prints it.
///
/// # Errors
///
/// ssh-keygen cannot read the key.
pub fn fingerprint(key: &Path) -> Result<String, String> {
    let mut cmd = Command::new("ssh-keygen");
    cmd.args(["-l", "-E", "sha256", "-f"]).arg(key);
    let output = git::run_bounded(cmd, "ssh-keygen -l").map_err(|error| error.message())?;
    let text = String::from_utf8_lossy(&output.stdout);
    match (output.status.success(), text.split_whitespace().nth(1)) {
        (true, Some(fingerprint)) if fingerprint.starts_with("SHA256:") => {
            Ok(fingerprint.to_owned())
        }
        _ => Err(format!(
            "ssh-keygen could not read {}: {}",
            key.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

/// The public half of the private key at `key`: its key type and key blob.
///
/// # Errors
///
/// ssh-keygen cannot read the key.
pub fn public_key(key: &Path) -> Result<(String, String), String> {
    let mut cmd = Command::new("ssh-keygen");
    cmd.args(["-y", "-f"]).arg(key);
    let output = git::run_bounded(cmd, "ssh-keygen -y").map_err(|error| error.message())?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut words = text.split_whitespace();
    match (output.status.success(), words.next(), words.next()) {
        (true, Some(key_type), Some(blob)) => Ok((key_type.to_owned(), blob.to_owned())),
        _ => Err(format!(
            "ssh-keygen could not read {}: {}",
            key.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

/// Signs `data` with `key` under `namespace`; returns the armored signature.
///
/// # Errors
///
/// ssh-keygen fails.
pub fn sign_data(key: &Path, namespace: &str, data: &[u8]) -> Result<String, String> {
    let mut cmd = Command::new("ssh-keygen");
    cmd.args(["-Y", "sign", "-q", "-n", namespace, "-f"])
        .arg(key);
    let output = git::run_bounded_with_input(cmd, "ssh-keygen -Y sign", data)
        .map_err(|error| error.message())?;
    if !output.status.success() {
        return Err(format!(
            "ssh-keygen could not sign: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| error.to_string())
}

/// Whether `signature` over `data` verifies for `principal` in `allowed` under `namespace`.
#[must_use]
pub fn verify_data(
    allowed: &Path,
    principal: &str,
    namespace: &str,
    data: &[u8],
    signature: &str,
) -> bool {
    let Ok(dir) = tempdir() else {
        return false;
    };
    let sig_path = dir.join("data.sig");
    if std::fs::write(&sig_path, signature).is_err() {
        return false;
    }
    let mut cmd = Command::new("ssh-keygen");
    cmd.args(["-Y", "verify", "-n", namespace, "-I", principal, "-f"])
        .arg(allowed)
        .arg("-s")
        .arg(&sig_path);
    let verified = git::run_bounded_with_input(cmd, "ssh-keygen -Y verify", data)
        .is_ok_and(|output| output.status.success());
    let _ = std::fs::remove_dir_all(&dir);
    verified
}

pub(crate) fn tempdir() -> std::io::Result<PathBuf> {
    let id = crate::ids::new_change_id()?;
    let dir = std::env::temp_dir().join(format!("bay-verify-{id}"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::{Signer, fingerprint, kept_key, verify_commit_key};
    use crate::git::Git;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// A store holding one commit alice's key signed, and the public lines of her key and of
    /// another.
    struct Signed {
        dir: tempfile::TempDir,
        git: Git,
        commit: String,
        alice: String,
        other: String,
        fingerprint: String,
    }

    impl Signed {
        /// A class file naming `key` for alice.
        fn class_file(&self, key: &str) -> PathBuf {
            let file = self.dir.path().join("allowed");
            std::fs::write(&file, format!("alice {key}\n")).unwrap();
            file
        }
    }

    fn run(cmd: &mut Command) {
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{cmd:?}: {out:?}");
    }

    /// The public line of a new key at `path`.
    fn new_key(path: &Path) -> String {
        run(Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
            .arg(path));
        let public = std::fs::read_to_string(path.with_extension("pub")).unwrap();
        public
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn signed() -> Signed {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        run(Command::new("git").args(["init", "-q"]).arg(&repo));
        let key = dir.path().join("alice");
        let alice = new_key(&key);
        let other = new_key(&dir.path().join("other"));
        let git = Git::new(&repo);
        let tree = git.run_with(&["mktree"], &[], Some(b"")).unwrap();
        let signer = Signer {
            key: key.clone(),
            name: "alice".to_owned(),
        };
        let mut args = signer.config_args();
        args.extend(["commit-tree", &tree, "-S", "-m", "signed"].map(str::to_owned));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let identity = signer.identity();
        let envs: Vec<(&str, &str)> = identity
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let commit = git.run_with(&args, &envs, None).unwrap();
        let fingerprint = fingerprint(&key).unwrap();
        Signed {
            dir,
            git,
            commit,
            alice,
            other,
            fingerprint,
        }
    }

    #[test]
    fn a_good_signature_is_kept_and_read_back_without_git() {
        let signed = signed();
        let allowed = signed.class_file(&signed.alice);
        // GIVEN a commit alice signed WHEN it is verified against a class file naming her key
        let verdict = verify_commit_key(&signed.git, &signed.commit, &allowed).unwrap();
        // THEN it verifies, and the verdict is kept in the store's answers
        assert_eq!(
            verdict,
            Some(("alice".to_owned(), signed.fingerprint.clone()))
        );
        let (common, key, _) = kept_key(&signed.git, &signed.commit, &allowed).unwrap();
        assert_eq!(
            crate::facts::get(&common, &key),
            Some(format!("alice\n{}", signed.fingerprint).into_bytes())
        );
        // AND a later verify takes the kept verdict, not Git's
        crate::facts::put(&common, &key, b"kept\nSHA256:kept");
        assert_eq!(
            verify_commit_key(&signed.git, &signed.commit, &allowed).unwrap(),
            Some(("kept".to_owned(), "SHA256:kept".to_owned()))
        );
    }

    #[test]
    fn a_key_taken_out_of_the_class_file_is_never_answered_from_a_kept_verdict() {
        let signed = signed();
        let allowed = signed.class_file(&signed.alice);
        // GIVEN a kept verdict that alice signed the commit
        assert!(
            verify_commit_key(&signed.git, &signed.commit, &allowed)
                .unwrap()
                .is_some()
        );
        // WHEN the same class file names another key for alice in place of hers
        let allowed = signed.class_file(&signed.other);
        // THEN the commit does not verify, and no verdict is kept for it
        assert_eq!(
            verify_commit_key(&signed.git, &signed.commit, &allowed).unwrap(),
            None
        );
        let (common, key, _) = kept_key(&signed.git, &signed.commit, &allowed).unwrap();
        assert_eq!(crate::facts::get(&common, &key), None);
    }

    #[test]
    fn a_commit_named_short_is_asked_of_git_and_never_kept() {
        let signed = signed();
        let allowed = signed.class_file(&signed.alice);
        let short = &signed.commit[..12];
        assert!(kept_key(&signed.git, short, &allowed).is_none());
        assert_eq!(
            verify_commit_key(&signed.git, short, &allowed).unwrap(),
            Some(("alice".to_owned(), signed.fingerprint.clone()))
        );
    }
}
