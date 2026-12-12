//! G1152. A landing to an origin on its own machine moves the refs there in place.
//!
//! Asked 2026-12-01 (OE-26-12-01 AC3): the landing push step on a box whose origin shares its
//! disk took p50 1.1 s and p90 1.4 s, against a bar of 0.5 s and 1.0 s. At the same load a probe
//! moved the same refs in 0.22 s with an object copy and one ref transaction: the time was the
//! push's own processes and the two hooks it starts. So a landing whose push goes to a bare origin
//! on this machine, one that sends none of the pushed refs to its hosted remote first (`mirror`
//! mode: the trunk and bay's refs are the origin's own), links the objects the origin lacks into
//! it, judges the push with the origin's own judge in the runner's process, and moves the refs in
//! one transaction whose reflog says `bay: landed in place`. An origin whose push would do more
//! than bay's own hooks run by the same program (here, a hook of another program) takes the push
//! as before, and its reflog says `push`.
//!
//! G1162 (a fleet reading, 2026-12-12: of 12 landings by the runners on an origin's machine, the
//! one batch pushed): a batch's landing moves its refs in place too.
//!
//! The guards to mutate: `land_push` in `src/publish.rs` asks `inplace::land` first (leave it
//! out, and the first and third tests read `push`); `publish_batch_push` lands by `land_push`
//! (run its push itself, and the third test reads `push`); `hooks` in `src/inplace.rs` refuses
//! a hook bay did not write (accept it, and the second test reads `bay: landed in place`).

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{serve_once, value};
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::{mirroring, mirroring_with};
use crate::support;

use support::queued::ran_for;
use support::{TestBox, result_json};

const MAIN: &str = "refs/heads/main";

/// The reflog message of the origin's latest move of its trunk.
fn moved_by(test_box: &TestBox, origin: &Path) -> String {
    test_box.git_bare(origin, &["reflog", "show", "-n1", "--format=%gs", MAIN])
}

/// Lands one change from a new view of `repo` that adds `src/{name}.rs` (every view's own edit
/// is the same file, so a second landing of it alone would change nothing); its landed commit.
fn land(test_box: &TestBox, repo: &Path, name: &str) -> String {
    let (_, view) = test_box.start_and_edit(repo);
    std::fs::write(
        view.join(format!("src/{name}.rs")),
        format!("fn {name}() {{}}\n"),
    )
    .unwrap();
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    landed["detail"]["commit"]
        .as_str()
        .unwrap_or_else(|| panic!("{landed}"))
        .to_owned()
}

#[test]
fn a_landing_to_a_mirroring_origin_on_its_machine_moves_the_refs_in_place() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);

    let first = land(&test_box, &repo, "first");
    assert_eq!(value(&test_box, &origin, MAIN), Some(first.clone()));
    assert_eq!(moved_by(&test_box, &origin), "bay: landed in place");

    // The next landing builds on the first.
    let second = land(&test_box, &repo, "second");
    assert_eq!(value(&test_box, &origin, MAIN), Some(second.clone()));
    assert_eq!(moved_by(&test_box, &origin), "bay: landed in place");
    let parents = test_box.git_bare(&origin, &["rev-list", "--parents", "-n1", &second]);
    assert!(
        parents.split(' ').any(|parent| parent == first),
        "{parents}"
    );

    // The origin holds every object of its trunk, and the serve sends the trunk on.
    test_box.git_bare(&origin, &["fsck", "--connectivity-only", "--no-dangling"]);
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, MAIN), Some(second));
}

#[test]
fn an_origin_with_a_hook_bay_did_not_write_takes_the_landing_as_a_push() {
    let test_box = TestBox::new();
    let (_, origin, repo) = mirroring(&test_box);
    test_box.git_bare(&origin, &["config", "hook.other.command", "true"]);
    test_box.git_bare(&origin, &["config", "hook.other.event", "post-receive"]);

    let landed = land(&test_box, &repo, "other");
    assert_eq!(value(&test_box, &origin, MAIN), Some(landed));
    assert_eq!(moved_by(&test_box, &origin), "push");
}

/// G1162: the trunk's config after its `[origin]` table: a head batches the line behind it.
const BATCHING: &str =
    "\n[policy]\nevidence_reuse = \"exact-inputs\"\n\n[runner]\nbatch = { max = 8 }\n";

/// G1162: the trunk's check, whose unsigned evidence a batch may reuse.
const REUSING: &str = "revision = 1\n\n[policy]\nreuse_unsigned = true\n\n[[check]]\nid = \"tests\"\nenvironment = \"local\"\ncommand = \"scripts/bay-check\"\nadapter = [\"scripts/bay-check\"]\nexpected_minimum = 1\ntimeout_s = 60\n";

/// Starts change `name` on `src/` in `repo`, adds `src/{name}.rs` and submits it for a runner,
/// in the line: its change id.
fn queued(test_box: &TestBox, repo: &Path, name: &str) -> String {
    let started = test_box.bay_ok(repo, &["start", name, "--paths", "src/"]);
    let id = started["change"].as_str().unwrap().to_owned();
    let view = PathBuf::from(started["detail"]["view"].as_str().unwrap());
    std::fs::write(
        view.join(format!("src/{name}.rs")),
        format!("fn {name}() {{}}\n"),
    )
    .unwrap();
    let (code, submitted) = result_json(
        test_box
            .bay(&view)
            .env("BAY_TEST_LEAVE_TO_RUNNER", "1")
            .arg("merge"),
    );
    assert_eq!(code, 0, "{submitted}");
    let handle = bay::repo::Repo::open(repo).unwrap();
    bay::queue::join(&handle, None, &format!("{id}.1"), &id).unwrap();
    id
}

#[test]
fn a_batch_to_a_mirroring_origin_on_its_machine_moves_the_refs_in_place() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring_with(&test_box, BATCHING, Some(REUSING));
    // GIVEN two changes in the line, and a runner whose config sends its traffic to the origin
    let ids = [
        queued(&test_box, &repo, "one"),
        queued(&test_box, &repo, "two"),
    ];
    let runner = test_box.clone_of(&hosted, "exec-a");
    test_box.git_ok(&runner, &["config", "bay.runnerName", "exec-a"]);
    test_box.git_ok(&runner, &["config", "bay.producerName", "exec-a-checks"]);

    // WHEN the runner takes the head
    let pass = test_box.bay_ok(&runner, &["runner", "run", "--once"]);

    // THEN both land in one batch, and the origin's trunk moved in place
    for id in &ids {
        assert_eq!(ran_for(&pass, id)["decision"], "merged", "{pass}");
    }
    assert_eq!(
        ran_for(&pass, &ids[0])["detail"]["batch"]["size"],
        2,
        "{pass}"
    );
    assert_eq!(
        test_box.trunk_change_ids(&origin),
        vec![ids[1].clone(), ids[0].clone()]
    );
    assert_eq!(moved_by(&test_box, &origin), "bay: landed in place");
}
