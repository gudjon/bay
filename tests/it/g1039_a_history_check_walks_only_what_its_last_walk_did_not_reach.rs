//! G1039. A history check walks only the commits its store's last walk did not reach.
//!
//! Before a check that reads history runs in a blob-less clone, bay fetches every version of
//! the check's `when_paths` that the store lacks (G566). It found them by a walk of the whole
//! history on every run: 13 s for each run of a check on a long trunk, even when the store held
//! every version. Now the store keeps, for each set of paths, the last commit whose whole
//! history it held after a prefetch, and the next prefetch walks only the commits that commit
//! does not reach. A version that a later commit adds is still fetched before the check reads
//! it, and a mark that names a commit the store does not hold is no mark.
//!
//! The guards to mutate, in `src/materialize.rs`: `prefetch_history` returns early whenever a
//! mark exists (instead of a walk of the commits it does not reach), and the first test reads
//! the third version as absent; `reached_at` does not ask whether the store holds the commit,
//! and the second test's walk fails on the commit it lacks. The unit test
//! `a_history_mark_leaves_out_the_commits_it_reaches` guards the walk's exclusion.

use crate::support;

use std::path::{Path, PathBuf};

use support::{TestBox, check_files, passing_result, result_json};

/// What the check does before it passes: through `git.dir`, it reads `cfg/v.json` at every
/// commit of the candidate's history that changes it, and fails when one cannot be read or
/// fewer than the two seeded versions are found.
const READ_EVERY_VERSION: &str = r#"gitdir=$(printf '%s' "$req" | sed -n 's/.*"git":{"dir":"\([^"]*\)".*/\1/p')
[ -n "$gitdir" ] || exit 7
read=0
for c in $(GIT_DIR="$gitdir" git rev-list "$commit" -- cfg/v.json); do
  GIT_DIR="$gitdir" GIT_NO_LAZY_FETCH=1 git cat-file -p "$c:cfg/v.json" >/dev/null 2>&1 || exit 7
  read=$((read + 1))
done
[ "$read" -ge 2 ] || exit 8"#;

#[test]
fn a_version_after_the_mark_is_fetched_and_the_mark_moves_on() {
    let setup = Setup::new();
    setup.land("CARD-1", "src/one.rs");
    let marks = setup.marks();
    assert_eq!(
        marks.len(),
        1,
        "one mark for the one set of paths: {marks:?}"
    );
    assert!(
        setup.names_change(&marks[0], "src/one.rs"),
        "the mark does not name the first candidate"
    );
    let third = setup.third_version();
    assert!(
        !setup.holds(&third),
        "the clone already holds the third version"
    );
    setup.land("CARD-2", "src/two.rs");
    assert!(setup.holds(&third), "the third version was never fetched");
    let marks = setup.marks();
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert!(
        setup.names_change(&marks[0], "src/two.rs"),
        "the mark did not move to the second candidate"
    );
}

#[test]
fn a_mark_that_names_a_commit_the_store_lacks_is_no_mark() {
    let setup = Setup::new();
    setup.land("CARD-1", "src/one.rs");
    let marks = setup.marks();
    assert_eq!(marks.len(), 1, "{marks:?}");
    let named = std::fs::read_to_string(&marks[0]).unwrap();
    std::fs::write(&marks[0], format!("{}\n", "1".repeat(named.trim().len()))).unwrap();
    let third = setup.third_version();
    setup.land("CARD-2", "src/two.rs");
    assert!(setup.holds(&third), "the third version was never fetched");
    assert!(
        setup.names_change(&marks[0], "src/two.rs"),
        "the whole walk did not write a new mark"
    );
}

/// A blob-less clone of a trunk with two versions of `cfg/v.json`, whose policy has a history
/// check that reads every version of it.
struct Setup {
    test_box: TestBox,
    seed: PathBuf,
    cache: PathBuf,
}

impl Setup {
    fn new() -> Self {
        let test_box = TestBox::new();
        let seed = test_box.repo_any("seed");
        let remote = test_box.path().join("seed-remote.git");
        test_box.git_bare(&remote, &["config", "uploadpack.allowFilter", "true"]);
        let mut files = check_files(READ_EVERY_VERSION, &passing_result(1), 1, 60);
        for (name, text) in &mut files {
            if name == ".bay/policy.toml" {
                text.push_str("inputs = [\"history\"]\nwhen_paths = [\"cfg/*.json\", \"src/\"]\n");
            }
        }
        test_box.seed_with_check(
            &seed,
            &[("cfg/v.json", "{\"v\": 1}\n"), ("src/a.rs", "fn a() {}\n")],
            &files,
        );
        test_box.seed_trunk(&seed, &[("cfg/v.json", "{\"v\": 2}\n")]);
        let cache = test_box.path().join("cache");
        test_box.git_ok(
            test_box.path(),
            &[
                "clone",
                "-q",
                "--filter=blob:none",
                "--no-checkout",
                &format!("file://{}", remote.display()),
                cache.to_str().unwrap(),
            ],
        );
        Self {
            test_box,
            seed,
            cache,
        }
    }

    /// Lands a change of `card` that adds `file`, through the history check.
    fn land(&self, card: &str, file: &str) {
        let started = self
            .test_box
            .bay_ok(&self.cache, &["start", card, "--paths", "src/"]);
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        std::fs::write(view.join(file), "fn f() {}\n").unwrap();
        let (code, landed) = result_json(self.test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{landed}");
        assert_eq!(landed["decision"], "merged", "{landed}");
    }

    /// A third version of `cfg/v.json` on the trunk, which only the remote holds: its blob id.
    fn third_version(&self) -> String {
        self.test_box
            .git_ok(&self.seed, &["pull", "-q", "--ff-only", "origin", "main"]);
        self.test_box
            .seed_trunk(&self.seed, &[("cfg/v.json", "{\"v\": 3}\n")]);
        self.test_box
            .git_ok(&self.seed, &["rev-parse", "HEAD:cfg/v.json"])
    }

    /// The history marks of the clone's store.
    fn marks(&self) -> Vec<PathBuf> {
        let dir = self.cache.join(".git").join("bay").join("history");
        let mut marks: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
        marks.sort();
        marks
    }

    /// Whether `mark` names a commit whose tree holds `file` (trees only: no blob is fetched).
    fn names_change(&self, mark: &Path, file: &str) -> bool {
        let named = std::fs::read_to_string(mark).unwrap();
        self.git_no_fetch(&[
            "rev-parse",
            "--verify",
            "-q",
            &format!("{}:{file}", named.trim()),
        ])
    }

    /// Whether the clone holds `object`, without fetching it.
    fn holds(&self, object: &str) -> bool {
        self.git_no_fetch(&["cat-file", "-e", object])
    }

    fn git_no_fetch(&self, args: &[&str]) -> bool {
        self.test_box
            .git(&self.cache)
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    }
}
