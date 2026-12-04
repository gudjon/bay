//! bay's own gate, recorded as bay evidence: `scripts/gate.sh` runs each check on the exact tree
//! it pushes and records a producer-signed `bay.evidence/1` record of it on that tree, under
//! `refs/notes/bay/evidence/<producer>`. A guarantee is tested when its G-test passed in a gate
//! whose records verify (`AGENTS.md`).
//!
//! ```text
//! gate_evidence record <producer> <key> <check> <environment> [<sandbox>]
//!                                         a pass of <check> on HEAD's tree, run under <sandbox>
//! gate_evidence verify <allowed-signers> [<commit>] <check>...   every <check> has a verified pass
//! ```
//!
//! `<sandbox>` is `bwrap` or `sandbox-exec`: the check sandbox the tests ran their sandbox
//! cases in (the gate requires it where `bwrap` is present), named in the record.

use std::path::Path;
use std::process::ExitCode;

use bay::evidence::{self, CheckId, EvidenceRecord, Producer, Subject, Verdict};
use bay::git::Git;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let git = Git::new(Path::new("."));
    let result = match args.first().map(String::as_str) {
        Some("record") if args.len() == 5 || args.len() == 6 => record(
            &git,
            [&args[1], &args[2], &args[3], &args[4]],
            args.get(5).map(String::as_str),
        ),
        Some("verify") if args.len() >= 3 => verify(&git, &args[1], &args[2..]),
        _ => Err("usage: gate_evidence record <producer> <key> <check> <environment> [<sandbox>] | verify <allowed-signers> [<commit>] <check>...".to_owned()),
    };
    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("gate_evidence: {why}");
            ExitCode::FAILURE
        }
    }
}

fn rev(git: &Git, name: &str) -> Result<String, String> {
    git.run(&["rev-parse", "--verify", name])
        .map_err(|error| error.message())
}

fn record(
    git: &Git,
    [producer, key, check, environment]: [&str; 4],
    sandbox: Option<&str>,
) -> Result<String, String> {
    bay::names::operator_name(producer)?;
    if let Some(other) = sandbox.filter(|name| !matches!(*name, "bwrap" | "sandbox-exec")) {
        return Err(format!(
            "sandbox {other} is not one bay runs checks in (bwrap or sandbox-exec)"
        ));
    }
    let commit = rev(git, "HEAD")?;
    let tree = rev(git, "HEAD^{tree}")?;
    let base_tree = rev(git, "HEAD^^{tree}").unwrap_or_default();
    let mut record = EvidenceRecord {
        schema: evidence::EVIDENCE_SCHEMA.to_owned(),
        id: format!("{producer}/{check}-{environment}-{}", &commit[..12]),
        kind: "check".to_owned(),
        subject: Subject {
            tree,
            commit,
            base_tree,
            unknown: serde_json::Map::new(),
        },
        inputs: None,
        check: CheckId::new(check, environment),
        // bay's own repository has no acceptance policy; the gate is its policy.
        policy_revision: 0,
        manifest_digest: "gate".to_owned(),
        policy_provenance: None,
        producer: Producer {
            name: producer.to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            unknown: serde_json::Map::new(),
        },
        verdict: Verdict::Pass,
        at: now_rfc3339(git)?,
        why: None,
        units: Vec::new(),
        selection: None,
        sandbox: sandbox.map(str::to_owned),
        seconds: None,
        cpu_s: None,
        signature: None,
        unknown: serde_json::Map::new(),
    };
    // G1047: the gate pushes its records only at its end, so a run that stopped or failed keeps
    // the records it made in this clone. A run again on that commit takes the next free
    // `-again-<n>` id, as a runner's try does (G958), and both runs stay on the tree.
    record.id = evidence::unused_id(git, producer, &record)?;
    record.sign(Path::new(key))?;
    evidence::append(git, producer, &record)?;
    Ok(record.id)
}

fn verify(git: &Git, allowed: &str, rest: &[String]) -> Result<String, String> {
    // An optional commit comes first; everything after it names a check.
    let (commit, checks) = match rest.split_first() {
        Some((first, checks)) if rev(git, &format!("{first}^{{commit}}")).is_ok() => {
            (rev(git, &format!("{first}^{{commit}}"))?, checks)
        }
        _ => (rev(git, "HEAD")?, rest),
    };
    let tree = rev(git, &format!("{commit}^{{tree}}"))?;
    let records = evidence::records_for(git, &tree)?;
    let mut missing = Vec::new();
    for check in checks {
        let verified = records.iter().any(|record| {
            record.check.id == *check
                && record.verdict == Verdict::Pass
                && record.subject.tree == tree
                && record.verifies(Path::new(allowed))
        });
        if !verified {
            missing.push(check.as_str());
        }
    }
    if missing.is_empty() {
        Ok(format!(
            "{commit}: a verified pass for {} on tree {tree}",
            checks.join(", ")
        ))
    } else {
        Err(format!(
            "{commit}: no verified pass for {} on tree {tree}",
            missing.join(", ")
        ))
    }
}

/// The current time as RFC 3339 UTC, from `date`, so the example adds no dependency.
fn now_rfc3339(git: &Git) -> Result<String, String> {
    let _ = git;
    let out = std::process::Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .map_err(|error| error.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// G1047 (BACKLOG 475; a gate box, 2026-12-04: a gate stopped after its first three records was
/// run again on the same commit, and its first record was refused: "two different records under
/// one evidence id"). The gate pushes its records only at its end, so a run that stops leaves its
/// records in the clone. A run again on that commit takes the next free `-again-<n>` id.
///
/// Guard to mutate: `record`'s call of `evidence::unused_id` (the id as built: the second record
/// is refused, as the gate box saw).
#[cfg(all(test, unix))]
mod tests {
    use super::{Git, Path, evidence, record};
    use std::process::Command;

    /// `git` in `dir`, with no configuration but the one this test gives.
    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "gate")
            .env("GIT_AUTHOR_EMAIL", "gate@example.invalid")
            .env("GIT_COMMITTER_NAME", "gate")
            .env("GIT_COMMITTER_EMAIL", "gate@example.invalid")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn a_run_again_on_a_commit_with_kept_records_takes_the_next_free_id() {
        // GIVEN a clone with one commit, and a producer key
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let key = dir.path().join("key");
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "gate", "-f"])
            .arg(&key)
            .status()
            .unwrap();
        assert!(made.success(), "ssh-keygen made no key");
        let key = key.to_str().unwrap();
        let clone = Git::new(repo.clone());
        // AND a run that kept its fmt record and stopped before it pushed
        let first = record(&clone, ["gate", key, "fmt", "linux"], None).unwrap();

        // WHEN the gate runs fmt again on that commit, and the new record differs
        let again = record(&clone, ["gate", key, "fmt", "linux"], Some("bwrap"));

        // THEN the run goes on under the next free id, and both records stay on the tree
        let again = again.unwrap();
        assert_eq!(again, format!("{first}-again-1"));
        let tree = clone.run(&["rev-parse", "HEAD^{tree}"]).unwrap();
        let ids: Vec<String> = evidence::records_for(&clone, tree.trim())
            .unwrap()
            .into_iter()
            .map(|kept| kept.id)
            .collect();
        assert_eq!(ids, [first, again]);
    }
}
