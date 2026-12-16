//! G1192. An origin in `main` mode keeps bay's records off its hosted remote.
//!
//! In `main` mode (`git config bay.upstreamMode main` on the origin) the origin mirrors as in
//! `mirror` mode, except that the hosted remote keeps only the trunk and the releases: the tail
//! sends the trunk and deletes each of bay's refs and notes there. A write an older client puts
//! there the sweep judges against the origin's value: the origin takes a create or a
//! fast-forward, keeps any other value apart, and the tail deletes it there. The origin mirrors
//! until no machine wrote bay's records there for `bay.mainQuietS` (seven days unless set), and
//! `bay doctor` on it names each machine seen in that time. Another mode in the config makes it
//! mirror again, and its tail sends the records again.
//!
//! Asked 2026-12-15: refs only for main and the releases on the hosted remote.
//!
//! The guards to mutate: `differences` in `src/origin.rs` brings a tailed ref to none without
//! `records` (keep its value, and the hosted remote keeps bay's refs); `found_kept` in
//! `src/origin/adopted.rs` judges a write against the origin's value (judge it against the tail
//! state, and the older client's create and fast-forward are deleted, not taken); `take` there
//! swaps on the origin's value (swap on the tail state's, and the fast-forward is refused);
//! `Writers::waits` in `src/origin/trunk.rs` waits out each writer (wait out none, and the origin
//! that saw a writer leaves `mirror` mode); `trunk_turn` in `src/origin.rs` leaves `main` mode
//! when the config names another (leave it out, and the records never go back); `ready` in
//! `src/origin/relayed.rs` sends at once the answer to a relayed write of bay's records alone
//! (wait for the tail to send them, and the answer never goes, as the tail sends none).

// The origin's hooks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use std::path::Path;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, serve_once, value,
};
use crate::g1003_a_landing_never_waits_on_the_hosted_remote::mirroring;
use crate::g1073_a_machine_that_cannot_reach_its_origin_writes_through_its_relay::{
    answer, request,
};
use crate::support::{TestBox, result_json, row};

const MAIN: &str = "refs/heads/main";
/// The mark of an origin in `main` mode on its hosted remote.
const MARK: &str = "refs/bay-origin/trunk";

/// The names of bay's refs and notes `bare` holds that an origin's tail sends: not those it
/// keeps to itself (a lease, a live ref, the trunk's lag).
fn records(test_box: &TestBox, bare: &Path) -> Vec<String> {
    test_box
        .git_bare(
            bare,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/bay/",
                "refs/notes/bay/",
            ],
        )
        .lines()
        .filter(|line| !line.is_empty())
        .filter(|line| {
            !["refs/bay/lease/", "refs/bay/live/", "refs/bay/origin/lag"]
                .iter()
                .any(|local| line.starts_with(local))
        })
        .map(str::to_owned)
        .collect()
}

/// Puts `spec` on `remote` from `repo`, as a client that writes there alone.
fn put(test_box: &TestBox, repo: &Path, remote: &Path, spec: &str) {
    test_box.git_ok(repo, &["push", "-q", "-f", remote.to_str().unwrap(), spec]);
}

#[test]
fn a_main_mode_origin_keeps_the_records_and_sends_them_again_back_in_mirror_mode() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    let chain = "refs/bay/test/chain";
    let first = commit_on(&test_box, &repo, &trunk, "first");
    put(&test_box, &repo, &origin, &format!("{first}:{chain}"));
    serve_once(&test_box, &origin);
    assert_eq!(value(&test_box, &hosted, chain), Some(first.clone()));

    // With no quiet time to wait, the origin works in `main` mode from its next pass: the
    // hosted remote holds the mark first, then none of bay's records; the origin keeps them.
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "main"]);
    test_box.git_bare(&origin, &["config", "bay.mainQuietS", "0"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "main", "{served}");
    assert_eq!(served["detail"]["main_mark"], "written", "{served}");
    assert_eq!(served["detail"]["tailed"]["pending"], 0, "{served}");
    assert!(value(&test_box, &hosted, MARK).is_some());
    assert!(origin.join("bay/trunk").exists());
    assert_eq!(records(&test_box, &hosted), Vec::<String>::new());
    assert_eq!(value(&test_box, &origin, chain), Some(first.clone()));
    let kept = records(&test_box, &origin);
    assert!(kept.contains(&chain.to_owned()), "{kept:?}");

    // A landing reaches the origin alone; the serve sends the hosted remote main and no record.
    let (id, view) = test_box.start_and_edit(&repo);
    let (code, landed) = result_json(test_box.bay(&view).args(["merge", "--wait"]));
    assert_eq!(code, 0, "{landed}");
    let commit = landed["detail"]["commit"].as_str().unwrap().to_owned();
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["tailed"]["trunk_lag_s"], 0, "{served}");
    assert_eq!(value(&test_box, &hosted, MAIN), Some(commit.clone()));
    assert_eq!(records(&test_box, &hosted), Vec::<String>::new());
    let record = format!("refs/bay/changes/{id}");
    assert!(value(&test_box, &origin, &record).is_some());
    let (_, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    let origin_row = row(&doctor, "origin");
    assert_eq!(origin_row["state"], "green", "{doctor}");
    assert_eq!(origin_row["mode"], "main", "{doctor}");
    let only = &origin_row["main_only"];
    assert_eq!(only["on"], true, "{doctor}");
    assert_eq!(only["writers"], serde_json::json!([]), "{doctor}");

    // Back in `mirror` mode the mark goes first, and the tail sends every record again.
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "mirror"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "mirror", "{served}");
    assert_eq!(served["detail"]["main_mark"], "removed", "{served}");
    assert_eq!(value(&test_box, &hosted, MARK), None);
    assert!(!origin.join("bay/trunk").exists());
    assert_eq!(records(&test_box, &hosted), records(&test_box, &origin));
    assert_eq!(
        value(&test_box, &hosted, &record),
        value(&test_box, &origin, &record)
    );
    assert_eq!(value(&test_box, &hosted, MAIN), Some(commit));
}

#[test]
fn a_main_mode_origin_takes_what_an_older_client_wrote_there_before_it_deletes_it() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    let (chain, side, made, held) = (
        "refs/bay/test/chain",
        "refs/bay/test/side",
        "refs/bay/test/made",
        "refs/bay/test/held",
    );
    let first = commit_on(&test_box, &repo, &trunk, "first");
    put(&test_box, &repo, &origin, &format!("{first}:{chain}"));
    put(&test_box, &repo, &origin, &format!("{first}:{side}"));
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "main"]);
    test_box.git_bare(&origin, &["config", "bay.mainQuietS", "0"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "main", "{served}");
    assert_eq!(records(&test_box, &hosted), Vec::<String>::new());

    // A client that writes the hosted remote alone creates a ref, moves the chain forward from
    // the origin's value, and moves another ref to a commit that is no fast-forward of it. A
    // client that writes both puts a ref on each at one value, so the hosted remote holds a
    // value the origin holds too.
    let next = commit_on(&test_box, &repo, &first, "next");
    let other = commit_on(&test_box, &repo, &trunk, "other");
    let beside = commit_on(&test_box, &repo, &trunk, "beside");
    put(&test_box, &repo, &hosted, &format!("{other}:{made}"));
    put(&test_box, &repo, &hosted, &format!("{next}:{chain}"));
    put(&test_box, &repo, &hosted, &format!("{beside}:{side}"));
    put(&test_box, &repo, &origin, &format!("{first}:{held}"));
    put(&test_box, &repo, &hosted, &format!("{first}:{held}"));

    // The origin takes the create and the fast-forward, keeps the other value apart, counts the
    // value it holds already as neither taken nor a stray, and the hosted remote holds none of
    // them after the same pass.
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["adopted"], 2, "{served}");
    assert_eq!(tailed["strays"], 1, "{served}");
    assert_eq!(tailed["quarantined"], 1, "{served}");
    assert_eq!(tailed["pending"], 0, "{served}");
    assert_eq!(value(&test_box, &origin, made), Some(other));
    assert_eq!(value(&test_box, &origin, chain), Some(next));
    assert_eq!(value(&test_box, &origin, side), Some(first.clone()));
    assert_eq!(value(&test_box, &origin, held), Some(first));
    let at = format!("refs/bay-origin/stray/{beside}");
    assert_eq!(value(&test_box, &origin, &at), Some(beside));
    assert_eq!(records(&test_box, &hosted), Vec::<String>::new());

    // A person reads the kept value and removes it. In `main` mode a writer seen there is named
    // too, once the quiet time holds it: the origin row is degraded, and the origin stays in
    // `main` mode.
    test_box.git_bare(&origin, &["update-ref", "-d", &at]);
    test_box.git_bare(&origin, &["config", "bay.mainQuietS", "3600"]);
    let (_, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    let origin_row = row(&doctor, "origin");
    assert_eq!(origin_row["state"], "degraded", "{doctor}");
    assert_eq!(origin_row["main_only"]["on"], true, "{doctor}");
    assert_eq!(
        origin_row["main_only"]["writers"][0]["writer"], "wrote test",
        "{doctor}"
    );
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "main", "{served}");
}

#[test]
fn an_origin_whose_config_says_main_mirrors_while_its_quiet_time_runs() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "main"]);

    // The record begins now, so the origin mirrors and keeps bay's records on the hosted remote.
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "mirror", "{served}");
    assert!(served["detail"]["main_mark"].is_null(), "{served}");
    assert_eq!(value(&test_box, &hosted, MARK), None);
    assert_eq!(records(&test_box, &hosted), records(&test_box, &origin));

    // A client that writes the hosted remote alone creates a ref: the origin takes it, as in
    // `mirror` mode, and `bay doctor` names that writer and how long the mode waits.
    let made = "refs/bay/test/made";
    let other = commit_on(&test_box, &repo, &trunk, "other");
    put(&test_box, &repo, &hosted, &format!("{other}:{made}"));
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["tailed"]["adopted"], 1, "{served}");
    assert_eq!(value(&test_box, &origin, made), Some(other));
    let (_, doctor) = result_json(test_box.bay(&origin).arg("doctor"));
    let origin_row = row(&doctor, "origin");
    let only = &origin_row["main_only"];
    assert_eq!(only["on"], false, "{doctor}");
    assert_eq!(only["quiet_s"], 604_800, "{doctor}");
    assert_eq!(only["writers"][0]["writer"], "wrote test", "{doctor}");
    assert!(only["waits_s"].as_u64().unwrap() > 604_000, "{doctor}");
    assert_eq!(origin_row["state"], "degraded", "{doctor}");

    // A quiet time that the writer is still inside keeps the origin mirroring.
    test_box.git_bare(&origin, &["config", "bay.mainQuietS", "3600"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "mirror", "{served}");
    assert_eq!(
        value(&test_box, &hosted, made),
        value(&test_box, &origin, made)
    );
}

#[test]
fn a_main_mode_origin_answers_a_relayed_record_in_the_pass_that_takes_it() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = mirroring(&test_box);
    let trunk = value(&test_box, &origin, MAIN).unwrap();
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "main"]);
    test_box.git_bare(&origin, &["config", "bay.mainQuietS", "0"]);
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "main", "{served}");

    // A machine that cannot reach the origin writes a record by the relay. The hosted remote
    // holds no record in `main` mode, so the answer waits for no tail: it goes in the pass
    // that takes the request.
    let chain = "refs/bay/test/chain";
    let made = commit_on(&test_box, &repo, &trunk, "made");
    let writes = [(chain, "", made.as_str())];
    let id = request(&test_box, &repo, &hosted, "laptop-a", &writes);
    let served = serve_once(&test_box, &origin);
    let relay = &served["detail"]["relay"];
    assert_eq!(relay["taken"], 1, "{served}");
    assert_eq!(relay["answered"], 1, "{served}");
    assert_eq!(relay["deleted"], 1, "{served}");
    assert_eq!(value(&test_box, &origin, chain), Some(made));
    assert_eq!(records(&test_box, &hosted), Vec::<String>::new());
    let said = answer(&test_box, &hosted, "laptop-a", &id).unwrap();
    assert_eq!(said["taken"], true, "{said}");
    let asked = format!("refs/bay-relay/laptop-a/{id}");
    assert_eq!(value(&test_box, &hosted, &asked), None);
}
