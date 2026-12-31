//! (Seen 2026-11-29: a fix changed its post check, its own post run
//! failed under the old check, and the red stayed until a second change named it with
//! `--fixes`). A post run judges a landing with its first parent's check (G91), so the run of a
//! merge that changes the check is a run of the old one. A runner with `bisect_post` runs the
//! new check once on such a newest failure, under its own policy; a pass there answers the check,
//! and the red clears with no other merge. A merge below a failure that changed the check (G947)
//! is run the same way, and a pass there is the range's good end.
//!
//! The post check `suite` fails a tree with `src/bad.rs` while its adapter file
//! `scripts/suite-mode` says `strict`, and a tree with `src/d.rs` while it says `lenient`.
//!
//! (Seen 2026-12-31: a merge that changed its check read as failed in its own `bay status` for
//! good, while main was not red.) The change's own row, and the row of an older merge that reads
//! its answer there, say `pass` too, and what the old check answered.
//!
//! Guards to mutate: in `src/publish.rs`, `post_checks_on_trunk` reads no run of the new check on
//! the landing (the fix's row says it failed) or on a newer one (the older merge's row names a
//! failure); in `src/red.rs`, `decide` keeps the failure of a newest answer whose new
//! check passed (the red stays), and `green_at` keeps it too (the green tip stays below the fix);
//! in `src/bisect.rs`, `bisect` skips the run of the new check (no run of it, and the red stays).

// Each case runs shell scripts (the adapter), so these run on Unix only.
#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::{TestBox, result_json};

/// A pre check `tests` that always passes, and a post check `suite` on `src/**` whose adapter
/// holds its mode file.
fn policy(revision: u32) -> String {
    format!(
        "revision = {revision}\n\n[[check]]\nid = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\n\n[[check]]\nid = \"suite\"\nenvironment = \"local\"\nstage = \"post\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\", \"scripts/suite-mode\"]\nexpected_minimum = 1\ntimeout_s = 60\nwhen_paths = [\"src/**\"]\n"
    )
}

/// The adapter. `suite` fails a tree with `src/bad.rs` while the mode file of its own adapter
/// says `strict`, and a tree with `src/d.rs` while it says `lenient`; every other run passes.
const ADAPTER: &str = r#"#!/bin/sh
req=$(cat)
commit=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\1/p')
tree=$(printf '%s' "$req" | sed -n 's/.*"candidate":{"commit":"\([0-9a-f]*\)","tree":"\([0-9a-f]*\)"[,}].*/\2/p')
verdict=pass
case "$req" in
*'"plan":{"id":"suite"'*)
  mode=$(cat "$BAY_ADAPTER_DIR/scripts/suite-mode")
  if { [ -f src/bad.rs ] && [ "$mode" = strict ]; } || { [ -f src/d.rs ] && [ "$mode" = lenient ]; }; then
    verdict=product_failure
  fi
  ;;
esac
printf '{"schema":"bay.check.result/1","exercised":{"commit":"%s","tree":"%s"},"plan":{"selected":1,"completed":1},"checks":[{"id":"t1","verdict":"%s"}]}' "$commit" "$tree" "$verdict"
"#;

/// The records of post check `check` on the remote about `tip`.
fn records(test_box: &TestBox, remote: &Path, check: &str, tip: &str) -> Vec<Value> {
    let refs = test_box.git_bare(
        remote,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/notes/bay/evidence/",
        ],
    );
    let mut out = Vec::new();
    for notes_ref in refs.lines() {
        let blobs = test_box.git_bare(
            remote,
            &["ls-tree", "-r", "--format=%(objectname)", notes_ref],
        );
        for blob in blobs.lines() {
            let text = test_box.git_bare(remote, &["cat-file", "blob", blob]);
            let records: Vec<Value> = serde_json::from_str(&text).unwrap();
            out.extend(records.into_iter().filter(|record| {
                record["check"]["id"] == check && record["subject"]["commit"] == tip
            }));
        }
    }
    out
}

struct Line {
    test_box: TestBox,
    repo: PathBuf,
    remote: PathBuf,
}

impl Line {
    /// A line whose runner runs post checks and bisects a red.
    fn new() -> Self {
        let test_box = TestBox::new();
        let repo = test_box.repo_any("repo");
        let remote = test_box.path().join("repo-remote.git");
        let files = vec![
            ("scripts/bay-check".to_owned(), ADAPTER.to_owned()),
            ("scripts/suite-mode".to_owned(), "strict\n".to_owned()),
            (".bay/policy.toml".to_owned(), policy(1)),
            (
                ".bay/config.toml".to_owned(),
                "[runner]\npost = true\nbisect_post = true\n".to_owned(),
            ),
        ];
        test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &files);
        Self {
            test_box,
            repo,
            remote,
        }
    }

    /// Lands change `name` on `paths`, writing `written` in its view (with `--fixes fixes` when
    /// it names one), runs passes until `suite` has a record on the new tip, and returns it.
    fn land(
        &self,
        name: &str,
        paths: &[&str],
        written: &[(&str, &str)],
        fixes: Option<&str>,
    ) -> String {
        let (_, tip) = self.merge(name, paths, written, fixes);
        let mut ran = Vec::new();
        for _ in 0..3 {
            if !records(&self.test_box, &self.remote, "suite", &tip).is_empty() {
                return tip;
            }
            ran.push(self.pass());
        }
        panic!("no run of suite on {name}'s tip: {ran:?}");
    }

    /// [`Self::land`] with no runner pass after the merge: the change and its landing.
    fn merge(
        &self,
        name: &str,
        paths: &[&str],
        written: &[(&str, &str)],
        fixes: Option<&str>,
    ) -> (String, String) {
        let mut args = vec!["start", name, "--paths"];
        args.extend(paths);
        if let Some(fixes) = fixes {
            args.extend(["--fixes", fixes]);
        }
        let started = self.test_box.bay_ok(&self.repo, &args);
        let id = started["change"].as_str().unwrap().to_owned();
        let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
        for (path, text) in written {
            std::fs::write(view.join(path), text).unwrap();
        }
        let (code, merged) = result_json(self.test_box.bay(&view).args(["merge", "--wait"]));
        assert_eq!(code, 0, "{merged}");
        assert!(
            self.test_box.trunk_change_ids(&self.remote).contains(&id),
            "{name} lands: {merged}"
        );
        let tip = self
            .test_box
            .git_bare(&self.remote, &["rev-parse", "main"])
            .trim()
            .to_owned();
        (id, tip)
    }

    /// The row of `suite` in `bay status <change>`.
    fn row(&self, change: &str) -> Value {
        let status = self.test_box.bay_ok(&self.repo, &["status", change]);
        status["detail"]["changes"][0]["post_checks"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["check"] == "suite").cloned())
            .unwrap_or_else(|| panic!("no row of suite: {status}"))
    }

    /// The commit `status --green-tip` names.
    fn green_tip(&self) -> Value {
        self.test_box.bay_ok(&self.repo, &["status", "--green-tip"])["detail"]["green_tip"]["commit"]
            .clone()
    }

    /// Asserts `status --green-tip` names `commit` within three reads, with a runner pass
    /// between them (one run in 54 read an older green tip here, though the red was
    /// clear and the pass on the remote). A read that names another prints what bay said then.
    fn green_tip_is(&self, commit: &str) {
        let mut seen = Vec::new();
        for _ in 0..3 {
            let status = self.test_box.bay_ok(&self.repo, &["status", "--green-tip"]);
            if status["detail"]["green_tip"]["commit"] == commit {
                if !seen.is_empty() {
                    eprintln!("the green tip came late: {seen:?}");
                }
                return;
            }
            seen.push(json!({
                "green_tip": status["detail"],
                "status": self.test_box.bay_ok(&self.repo, &["status"])["detail"],
                "records": records(&self.test_box, &self.remote, "suite", commit),
            }));
            self.pass();
        }
        panic!("the green tip is not {commit}: {seen:?}");
    }

    /// `status`'s `detail.red`.
    fn red(&self) -> Value {
        self.test_box.bay_ok(&self.repo, &["status"])["detail"]["red"].clone()
    }

    /// One runner pass.
    fn pass(&self) -> Value {
        let (code, pass) = result_json(
            self.test_box
                .bay(&self.repo)
                .args(["runner", "run", "--once"]),
        );
        assert_eq!(code, 0, "{pass}");
        pass
    }

    /// The verdicts of `suite` on the remote about `tip`.
    fn verdicts(&self, tip: &str) -> Vec<Value> {
        records(&self.test_box, &self.remote, "suite", tip)
            .into_iter()
            .map(|record| record["verdict"].clone())
            .collect()
    }

    /// Runner passes, at most `passes`, until `done` holds of `status`'s `detail.red`;
    /// returns that red.
    fn until(&self, passes: usize, done: impl Fn(&Value) -> bool) -> Value {
        let mut red = self.red();
        let mut ran = Vec::new();
        for _ in 0..passes {
            if done(&red) {
                return red;
            }
            ran.push(self.pass());
            red = self.red();
        }
        assert!(done(&red), "{red}: {ran:?}");
        red
    }
}

#[test]
fn a_fix_that_changed_its_check_clears_the_red_by_one_run_of_the_new_check() {
    // GIVEN `bad` on src/, which fails `suite` in its strict mode.
    let line = Line::new();
    line.land("bad", &["src/"], &[("src/bad.rs", "x\n")], None);
    assert_eq!(line.red()[0]["check"], "suite");

    // WHEN its fix, off the check's paths, makes the mode lenient, raising the policy's revision,
    // and its own post run judges it with the strict mode of its first parent.
    let revised = policy(2);
    let fix = line.land(
        "fix",
        &[".bay/policy.toml", "scripts/suite-mode"],
        &[
            (".bay/policy.toml", revised.as_str()),
            ("scripts/suite-mode", "lenient\n"),
        ],
        None,
    );
    assert_eq!(line.verdicts(&fix)[0], "product_failure");
    assert_ne!(line.green_tip(), fix.as_str());

    // THEN a runner pass runs the new check once on the fix, and its pass clears the red, with
    // no other merge; the fix is the green tip.
    let red = line.until(4, |red| red == &json!([]));
    assert_eq!(red, json!([]));
    assert!(
        line.verdicts(&fix).iter().any(|verdict| verdict == "pass"),
        "{:?}",
        line.verdicts(&fix)
    );
    let tip = line
        .test_box
        .git_bare(&line.remote, &["rev-parse", "main"])
        .trim()
        .to_owned();
    assert_eq!(tip, fix, "no merge after the fix");
    line.green_tip_is(&fix);
}

#[test]
fn a_change_that_changed_its_check_reads_the_new_checks_pass_in_its_own_status() {
    // GIVEN `bad`, merged with no post run on it, and its fix, which changes the check and whose
    // own post run fails under the old one.
    let line = Line::new();
    let (bad, _) = line.merge("bad", &["src/"], &[("src/bad.rs", "x\n")], None);
    let revised = policy(2);
    let (fix, tip) = line.merge(
        "fix",
        &[".bay/policy.toml", "scripts/suite-mode"],
        &[
            (".bay/policy.toml", revised.as_str()),
            ("scripts/suite-mode", "lenient\n"),
        ],
        None,
    );

    // WHEN runner passes run the old check on the fix, then the new one.
    for _ in 0..6 {
        if line.verdicts(&tip).iter().any(|verdict| verdict == "pass") {
            break;
        }
        line.pass();
    }
    assert_eq!(line.verdicts(&tip), ["product_failure", "pass"]);
    assert_eq!(line.red(), json!([]));

    // THEN the fix's own row says it passed, and what the old check said; and so does the row of
    // the merge below it, which names the fix's landing.
    let own = line.row(&fix);
    assert_eq!(own["state"], "pass", "{own}");
    assert_eq!(own["old_check"], "product_failure", "{own}");
    let older = line.row(&bad);
    assert_eq!(older["state"], "pass", "{older}");
    assert_eq!(older["answered_on"], tip.as_str(), "{older}");
    assert!(older.get("failed_on").is_none(), "{older}");
}

#[test]
fn a_pass_of_the_new_check_below_a_failure_is_its_good_end_and_names_the_culprit() {
    // GIVEN `grow`, which makes the mode lenient, and whose own run, under the strict mode,
    // passes; and `next`, which fails the lenient mode.
    let line = Line::new();
    line.land("good", &["src/"], &[("src/b.rs", "x\n")], None);
    let revised = policy(2);
    let grow = line.land(
        "grow",
        &["src/", ".bay/policy.toml", "scripts/suite-mode"],
        &[
            ("src/c.rs", "x\n"),
            (".bay/policy.toml", revised.as_str()),
            ("scripts/suite-mode", "lenient\n"),
        ],
        None,
    );
    assert_eq!(line.verdicts(&grow), ["pass"]);
    let next = line.land("next", &["src/"], &[("src/d.rs", "x\n")], None);
    assert_eq!(line.verdicts(&next)[0], "product_failure");

    // WHEN runner passes run the new check on `grow` and bisect above it.
    let red = line.until(5, |red| !red[0]["culprit"].is_null());

    // THEN the new check passed on `grow`, and `next` broke it.
    assert_eq!(line.verdicts(&grow), ["pass", "pass"]);
    assert_eq!(red[0]["culprit"]["merge"], next.as_str(), "{red}");
    let said = red[0]["say"].as_str().unwrap();
    assert!(said.contains("broke it"), "{said}");
}
