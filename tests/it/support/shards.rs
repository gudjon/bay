//! Shard indexes in tests (ruling R11, G921, G923): where a compacted name is recorded, the
//! shards a runner moves next, two runners over a ref budget, shard commits written
//! on a host directly, past its hook, as old compactions left them, and runner-signed appends
//! forged for a host's hook to judge (G922, G1034).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::Digest as _;

use super::{
    AGENT, EXECUTOR, PRODUCER, REGISTRAR, TestBox, TestKeys, check_files, key_line, passing_result,
    result_json,
};

/// The shard of `name`: the first byte of sha256(name).
#[must_use]
pub fn shard(name: &str) -> u8 {
    sha2::Sha256::digest(name.as_bytes())[0]
}

/// The shard index that records `name`.
#[must_use]
pub fn index(name: &str) -> String {
    format!("refs/bay/landed-index/{}", shard(name))
}

/// The path that records `name` in its shard (G923): the second byte of sha256(name) in hex,
/// then the name with `/` as `%2F`.
#[must_use]
pub fn path(name: &str) -> String {
    let digest = sha2::Sha256::digest(name.as_bytes());
    format!("{:02x}/{}", digest[1], name.replace('/', "%2F"))
}

/// The refs of one change that move once retention cut it, its chain first: its chain, a
/// submitted change's request, its claim, and a landed change's marker and landed claim.
pub type Change = Vec<String>;

/// The names of `changes` the host still holds (`left`) that a runner may move now: a chain only
/// once the host holds no other ref of its change (G921), its claim among them (G1110).
#[must_use]
pub fn movable(changes: &[Change], left: &BTreeSet<String>) -> Vec<String> {
    let mut names = Vec::new();
    for change in changes {
        let Some((chain, rest)) = change.split_first() else {
            continue;
        };
        let others: Vec<&String> = rest.iter().filter(|name| left.contains(*name)).collect();
        if others.is_empty() && left.contains(chain) {
            names.push(chain.clone());
        }
        names.extend(others.into_iter().cloned());
    }
    names
}

/// The weight of shard `number` in the order of runner `runner` (its name): sha256 of its
/// presence ref, a NUL and the shard number (BACKLOG 353).
fn weight(runner: &str, number: u8) -> [u8; 32] {
    let mut input = format!("refs/bay/executor/{runner}").into_bytes();
    input.extend([0, number]);
    let mut weight = [0; 32];
    weight.copy_from_slice(&sha2::Sha256::digest(&input));
    weight
}

/// The runner of `runners` (their names) that owns shard `number` (BACKLOG 397): its weight
/// there is the highest.
#[must_use]
pub fn owner<'a>(runners: &[&'a str], number: u8) -> &'a str {
    runners
        .iter()
        .copied()
        .max_by_key(|runner| weight(runner, number))
        .unwrap()
}

/// The shards of `names` in the order runner `runner` takes them among `runners` (BACKLOG 353,
/// 397): its own first, by its weight, highest first; then the others, by their owner's weight,
/// lowest first.
#[must_use]
pub fn name_order(names: &[String], runner: &str, runners: &[&str]) -> Vec<u8> {
    let mut shards: Vec<u8> = names
        .iter()
        .map(|name| shard(name))
        .collect::<BTreeSet<u8>>()
        .into_iter()
        .collect();
    shards.sort_by_key(|&number| {
        let owner = owner(runners, number);
        let weight = weight(owner, number);
        if owner == runner {
            (false, weight.map(|byte| !byte))
        } else {
            (true, weight)
        }
    });
    shards
}

/// Whether `taken` is what a push of at most `size` names by runner `runner` among `runners`
/// takes from `names` (BACKLOG 397): whole shards in its order, the last of them perhaps in part,
/// as many names as `size` and `names` allow; only its own shards when `own_only`. Says why
/// not.
pub fn takes(
    taken: &BTreeSet<String>,
    names: &[String],
    (runner, runners): (&str, &[&str]),
    size: usize,
    own_only: bool,
) -> Result<(), String> {
    let mut room = size;
    let mut seen = BTreeSet::new();
    for number in name_order(names, runner, runners) {
        if room == 0 || (own_only && owner(runners, number) != runner) {
            break;
        }
        let here: BTreeSet<&String> = names.iter().filter(|name| shard(name) == number).collect();
        let took = here.iter().filter(|name| taken.contains(**name)).count();
        let want = here.len().min(room);
        if took != want {
            return Err(format!(
                "{runner} took {took} of shard {number}'s {} names, not {want}: {taken:?}",
                here.len()
            ));
        }
        room -= want;
        seen.insert(number);
    }
    match taken.iter().find(|name| !seen.contains(&shard(name))) {
        Some(name) => Err(format!("{runner} took {name}, past its order: {taken:?}")),
        None => Ok(()),
    }
}

/// The runners whose presence `host` lists, by name.
#[must_use]
pub fn listed_runners(test_box: &TestBox, host: &Path) -> Vec<String> {
    let listed = test_box.git_bare(
        host,
        &["for-each-ref", "--format=%(refname)", "refs/bay/executor/"],
    );
    listed
        .lines()
        .filter_map(|name| name.strip_prefix("refs/bay/executor/"))
        .map(str::to_owned)
        .collect()
}

/// The batch a pass's compaction named, if it pushed.
#[must_use]
pub fn batch_of(ran: &Value) -> Option<u64> {
    ran["detail"]["ran"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|entry| entry.get("batch").and_then(Value::as_u64))
}

/// Sets the compaction record of the runner in `clone` to one push of `names` names that took
/// `ms` and ended `ago` seconds before now (BACKLOG 334, 397): a slow push sizes the next small,
/// and one that ended inside the hold holds the next.
pub fn record_push(clone: &Path, names: usize, ms: u64, ago: u64) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let record = clone.join(".git").join("bay").join("compaction-push");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, format!("{names} {ms} {} 100\n", now - ago)).unwrap();
}

/// The names of `changes` the host still holds as refs.
#[must_use]
pub fn remaining(test_box: &TestBox, host: &Path, changes: &[Change]) -> BTreeSet<String> {
    let listed = test_box.git_bare(host, &["for-each-ref", "--format=%(refname)", "refs/bay/"]);
    let held: BTreeSet<&str> = listed.lines().collect();
    changes
        .iter()
        .flatten()
        .filter(|name| held.contains(name.as_str()))
        .cloned()
        .collect()
}

/// One pass of the runner in `clone`, live for the next 300 s.
pub fn pass(test_box: &TestBox, clone: &Path) -> Value {
    let (code, ran) =
        result_json(
            test_box
                .bay(clone)
                .args(["runner", "run", "--once", "--interval-s", "300"]),
        );
    assert_eq!(code, 0, "{ran}");
    ran
}

/// The names a pass moved, and the errors it reported.
#[must_use]
pub fn moved(ran: &Value) -> (BTreeSet<String>, Vec<Value>) {
    let mut names = BTreeSet::new();
    let mut errors = Vec::new();
    for entry in ran["detail"]["ran"].as_array().into_iter().flatten() {
        if entry.get("error").is_some() {
            errors.push(entry.clone());
        }
        for name in entry["compacted"].as_array().into_iter().flatten() {
            names.insert(name.as_str().unwrap().to_owned());
        }
    }
    (names, errors)
}

/// A host whose changes retention cuts at once, over a ref budget, with two enrolled runners
/// `exec-1` and `exec-2` in their own clones.
pub struct TwoRunners {
    pub host: PathBuf,
    /// The agent's clone, which made the changes.
    pub repo: PathBuf,
    pub runners: [PathBuf; 2],
    /// The changes merged, then those abandoned.
    pub changes: Vec<Change>,
    /// The markers of each merged change, with their targets.
    pub markers: Vec<(String, String)>,
}

/// [`TwoRunners`] with `landed` changes merged and `abandoned` changes abandoned.
pub fn two_runners(test_box: &TestBox, landed: usize, abandoned: usize) -> TwoRunners {
    two_runners_under(test_box, landed, abandoned, 1)
}

/// [`two_runners`] under a ref budget of `budget` (0: none).
pub fn two_runners_under(
    test_box: &TestBox,
    landed: usize,
    abandoned: usize,
    budget: u64,
) -> TwoRunners {
    let host = test_box.path().join("host.git");
    test_box.host_init(&host);
    let repo = test_box.repo_without_remote_any("repo");
    test_box.add_origin(&repo, &host);
    let mut files = check_files("true", &passing_result(1), 1, 60);
    files.push((
        ".bay/config.toml".to_owned(),
        format!("[retention]\nwindow_s = 0\nref_budget = {budget}\n"),
    ));
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
    let keys = test_box.keys();
    // Each runner signs its results under its own producer name, with its own key.
    let producer_2 = test_box.path().join("keys").join("producer-2");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "producer-2", "-f"])
        .arg(&producer_2)
        .status()
        .unwrap();
    assert!(made.success());
    test_box.enroll_files(
        &repo,
        &keys,
        &[
            ("agent", key_line(AGENT, &keys.agent)),
            (
                "runner",
                key_line(EXECUTOR, &keys.executor) + &key_line("exec-2", &keys.rogue),
            ),
            (
                "producer",
                key_line(PRODUCER, &keys.producer) + &key_line("ci-2", &producer_2),
            ),
            ("registry", key_line(REGISTRAR, &keys.registry)),
        ],
    );
    test_box.use_keys(&repo, &keys);

    let mut changes = Vec::new();
    let mut markers = Vec::new();
    for n in 1..=landed + abandoned {
        let started = test_box.bay_ok(&repo, &["start", &format!("SHARD-{n}"), "--paths", "src/"]);
        let id = started["change"].as_str().unwrap().to_owned();
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        std::fs::write(
            view.join(format!("src/n{n}.rs")),
            format!("fn n{n}() {{}}\n"),
        )
        .unwrap();
        let intent = started["detail"]["intent"].as_str().unwrap().to_owned();
        if n > landed {
            // Never submitted, an abandoned change has a chain and a claim, and no request.
            let (code, ended) = result_json(test_box.bay(&view).arg("abandon"));
            assert_eq!(code, 0, "{ended}");
            changes.push(vec![format!("refs/bay/changes/{id}"), intent]);
            continue;
        }
        let mut change = vec![
            format!("refs/bay/changes/{id}"),
            format!("refs/bay/requests/{id}"),
        ];
        let (code, merged) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{merged}");
        let landed_intent = intent.replace("refs/bay/intent/", "refs/bay/landed-intent/");
        for name in [format!("refs/bay/landed/{id}"), intent, landed_intent] {
            let target = test_box.git_bare(&host, &["rev-parse", &name]);
            markers.push((name.clone(), target));
            change.push(name);
        }
        changes.push(change);
    }

    let first = test_box.clone_of(&host, "runner-1");
    test_box.use_keys(&first, &keys);
    let second = test_box.clone_of(&host, "runner-2");
    test_box.use_keys(&second, &keys);
    for (key, value) in [
        ("bay.runnerKey", keys.rogue.to_str().unwrap()),
        ("bay.runnerName", "exec-2"),
        ("bay.producerName", "ci-2"),
        ("bay.producerKey", producer_2.to_str().unwrap()),
    ] {
        test_box.git_ok(&second, &["config", key, value]);
    }
    TwoRunners {
        host,
        repo,
        runners: [first, second],
        changes,
        markers,
    }
}

/// [`two_runners`] once its first runner moved every ref the cut changes left into the shards.
pub fn compacted(test_box: &TestBox, landed: usize, abandoned: usize) -> TwoRunners {
    let runners = two_runners(test_box, landed, abandoned);
    for _ in 0..40 {
        if remaining(test_box, &runners.host, &runners.changes).is_empty() {
            break;
        }
        let (_, errors) = moved(&pass(test_box, &runners.runners[0]));
        assert!(errors.is_empty(), "{errors:?}");
    }
    assert_eq!(
        remaining(test_box, &runners.host, &runners.changes),
        BTreeSet::new()
    );
    runners
}

/// The target the shard of `name` on `host` records for it: a marker's blob, a request's record.
#[must_use]
pub fn recorded(test_box: &TestBox, host: &Path, name: &str) -> String {
    let entry = format!("{}:{}", index(name), path(name));
    if name.starts_with("refs/bay/requests/") {
        test_box.git_bare(host, &["cat-file", "-p", &format!("{entry}/target")])
    } else {
        test_box.git_bare(host, &["cat-file", "-p", &entry])
    }
}

/// Whether `host` lists `name`.
#[must_use]
pub fn listed(test_box: &TestBox, host: &Path, name: &str) -> bool {
    !test_box
        .git_bare(host, &["for-each-ref", "--format=%(refname)", name])
        .is_empty()
}

/// A git command on the bare `host`, through the index file `index`, given `input`: its output.
fn on_host(test_box: &TestBox, host: &Path, index: &Path, args: &[&str], input: &str) -> String {
    let mut child = test_box
        .git(test_box.path())
        .arg(format!("--git-dir={}", host.display()))
        .args(args)
        .env("GIT_INDEX_FILE", index)
        .env("GIT_COMMITTER_NAME", EXECUTOR)
        .env("GIT_COMMITTER_EMAIL", "exec@bay.invalid")
        .env("GIT_AUTHOR_NAME", EXECUTOR)
        .env("GIT_AUTHOR_EMAIL", "exec@bay.invalid")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Appends to each shard index of `host` the entries `entries` holds for it (a path and the
/// blob there), past the host's hook, as old compactions left them: one unsigned commit a
/// shard, written through a temporary index.
pub fn write_shards(
    test_box: &TestBox,
    host: &Path,
    entries: &BTreeMap<u8, Vec<(String, String)>>,
) {
    let index = test_box.path().join("written-shard-index");
    for (shard, entries) in entries {
        let _ = std::fs::remove_file(&index);
        let name = format!("refs/bay/landed-index/{shard}");
        let tip = test_box.git_bare(host, &["for-each-ref", "--format=%(objectname)", &name]);
        if tip.is_empty() {
            on_host(test_box, host, &index, &["read-tree", "--empty"], "");
        } else {
            on_host(test_box, host, &index, &["read-tree", &tip], "");
        }
        let info = entries
            .iter()
            .fold(String::new(), |mut info, (path, blob)| {
                let _ = writeln!(info, "100644 {blob}\t{path}");
                info
            });
        on_host(
            test_box,
            host,
            &index,
            &["update-index", "--index-info"],
            &info,
        );
        let tree = on_host(test_box, host, &index, &["write-tree"], "");
        let mut commit = vec!["commit-tree", tree.as_str(), "-m", "shard"];
        if !tip.is_empty() {
            commit.extend(["-p", tip.as_str()]);
        }
        let commit = on_host(test_box, host, &index, &commit, "");
        test_box.git_bare(host, &["update-ref", &name, &commit]);
    }
    let _ = std::fs::remove_file(&index);
}

/// The id of the blob holding `content`, written in `repo`.
pub fn blob(test_box: &TestBox, repo: &Path, content: &str) -> String {
    let file = test_box.path().join("forged-blob");
    std::fs::write(&file, content).unwrap();
    test_box.git_ok(repo, &["hash-object", "-w", file.to_str().unwrap()])
}

/// The step log line of `commit`: its committer time and the first line of its message.
pub fn step(test_box: &TestBox, repo: &Path, commit: &str) -> String {
    let time = test_box.git_ok(repo, &["log", "-1", "--format=%ct", commit]);
    let message = test_box.git_ok(repo, &["log", "-1", "--format=%B", commit]);
    format!("{time} {}\n", message.lines().next().unwrap_or_default())
}

/// A runner-signed append of `entries` to the shard index of `name`, on its tip on the host.
pub fn forge(
    test_box: &TestBox,
    repo: &Path,
    keys: &TestKeys,
    name: &str,
    entries: &[(String, String)],
) -> String {
    let shard = index(name);
    test_box.git_ok(
        repo,
        &[
            "fetch",
            "-q",
            "origin",
            "+refs/bay/landed-index/*:refs/bay/landed-index/*",
        ],
    );
    let tip = test_box.git_ok(repo, &["for-each-ref", "--format=%(objectname)", &shard]);
    let index_file = test_box.path().join("forged-index");
    let _ = std::fs::remove_file(&index_file);
    let with_index = |args: &[&str]| {
        let out = test_box
            .git(repo)
            .env("GIT_INDEX_FILE", &index_file)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    if !tip.is_empty() {
        with_index(&["read-tree", &tip]);
    }
    for (at, blob) in entries {
        with_index(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},{at}"),
        ]);
    }
    let tree = with_index(&["write-tree"]);
    let signing_key = format!("user.signingkey={}", keys.executor.display());
    let mut forge = vec![
        "-c",
        "gpg.format=ssh",
        "-c",
        signing_key.as_str(),
        "commit-tree",
        tree.as_str(),
        "-m",
        "forged",
        "-S",
    ];
    if !tip.is_empty() {
        forge.extend(["-p", tip.as_str()]);
    }
    let forged = test_box
        .git(repo)
        .env("GIT_COMMITTER_NAME", EXECUTOR)
        .env("GIT_COMMITTER_EMAIL", "exec@bay.invalid")
        .env("GIT_AUTHOR_NAME", EXECUTOR)
        .env("GIT_AUTHOR_EMAIL", "exec@bay.invalid")
        .args(&forge)
        .output()
        .unwrap();
    assert!(forged.status.success(), "{forged:?}");
    String::from_utf8(forged.stdout).unwrap().trim().to_owned()
}

/// An atomic push of `refspecs` from `repo` to origin, with `envs` set for it and so for the
/// host's hook: whether it was taken, and its stderr.
pub fn push(
    test_box: &TestBox,
    repo: &Path,
    refspecs: &[String],
    envs: &[(&str, &str)],
) -> (bool, String) {
    let out = test_box
        .git(repo)
        .envs(envs.iter().copied())
        .args(["push", "--atomic", "origin"])
        .args(refspecs)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}
