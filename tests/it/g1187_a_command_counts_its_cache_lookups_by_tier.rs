//! G1187 (BACKLOG 447: cache tiers, each with more than 99 % hits; three tiers were not
//! counted). A command's line in `bay/spent` counts its cache lookups by tier (`cache`,
//! `{"<tier>": [hits, misses]}`): here the objects tier, a read by name in a blob-less store,
//! which misses when bay fetches the object it names and hits when the store holds it. `bay
//! doctor`'s `caches` row sums the store's lines of the last day by tier, with the LAN origin's
//! calls read from `network_by_tier`, and is `advisory` for a tier under 99 % of at least 100
//! lookups.
//!
//! The refs tier is counted here too: a fetch through the origin in a blob-less store whose refs
//! the store already holds (G1097) is a hit. G1250: one whose ref moved on the origin found new
//! data, which is counted apart (`cache_new`) and is not a miss. The units tier is counted in
//! `g1046_`.
//!
//! Guards to mutate: drop the miss count in `with_absent` (`src/git.rs`), and the first test
//! fails; drop its hit count, and it fails as well. Drop the `caches` row from `src/doctor.rs`,
//! or the time filter or the day filter of `lines_since` (`src/spent.rs`), and the second test
//! fails. Drop the refs count in `fetch_unchanged` (`src/git.rs`), and the third test fails;
//! count a moved ref as a miss again there, and it fails as well.

use crate::g104b_metadata_reads_never_fetch_lazily::{cache_and_view, move_trunk};
use crate::g738_a_command_records_where_its_time_went::lines;
use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, fleet, serve_once,
};
use crate::support;

use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{TestBox, result_json, unchecked_files};

/// The hits and misses of `tier` summed over `lines`.
fn counted(lines: &[Value], tier: &str) -> (u64, u64) {
    lines.iter().fold((0, 0), |(hits, misses), line| {
        let pair = &line["cache"][tier];
        (
            hits + pair[0].as_u64().unwrap_or(0),
            misses + pair[1].as_u64().unwrap_or(0),
        )
    })
}

/// The lookups of `tier` that found new data, summed over `lines` (G1250).
fn fresh(lines: &[Value], tier: &str) -> u64 {
    lines
        .iter()
        .map(|line| line["cache_new"][tier].as_u64().unwrap_or(0))
        .sum()
}

/// The lines `common` holds past the first `before`, once `done` holds for them or 20 s pass:
/// a status leaves its sweep to a child process, which writes its own line when it ends.
fn lines_until(common: &Path, before: usize, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let new: Vec<Value> = lines(common).into_iter().skip(before).collect();
        if done(&new) || Instant::now() > deadline {
            return new;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_read_by_name_counts_a_miss_when_it_fetches_and_a_hit_when_the_store_holds_it() {
    // GIVEN a blob-less store whose trunk moved bay's config
    let (test_box, _remote, seed, cache, view) = cache_and_view();
    let common = cache.join(".git");
    move_trunk(&test_box, &seed, ".bay/config.toml", "moved");
    let before = lines(&common).len();

    // WHEN a status in a view reads it by name
    test_box.bay_ok(&view, &["status"]);

    // THEN a line counts a miss of the objects tier: the blob bay fetched by id
    let new = lines_until(&common, before, |new| counted(new, "objects").1 >= 1);
    assert!(counted(&new, "objects").1 >= 1, "{new:#?}");
    assert!(new.iter().all(|line| line["cache"].is_object()), "{new:#?}");

    // AND a status with nothing moved reads it from the store: a hit
    let before = lines(&common).len();
    test_box.bay_ok(&view, &["status"]);
    let new = lines_until(&common, before, |new| counted(new, "objects").0 >= 1);
    assert!(counted(&new, "objects").0 >= 1, "{new:#?}");
}

#[test]
fn a_fetch_through_the_origin_counts_a_hit_when_it_holds_its_refs_and_new_data_when_one_moved() {
    // GIVEN a store whose trunk sends bay's traffic to an origin, read as a blob-less store
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    test_box.git_ok(&repo, &["config", "remote.origin.promisor", "true"]);
    test_box.git_ok(
        &repo,
        &["config", "remote.origin.partialclonefilter", "blob:none"],
    );
    let common = repo.join(".git");
    let before = lines(&common).len();

    // WHEN a status reads the origin, which holds what the store holds
    test_box.bay_ok(&repo, &["status"]);

    // THEN a line counts a hit of the refs tier: a fetch of refs the store holds did not run
    let new = lines_until(&common, before, |new| counted(new, "refs").0 >= 1);
    assert!(counted(&new, "refs").0 >= 1, "{new:#?}");

    // AND after the trunk moved on the origin, a status counts new data, not a miss: the fetch
    // of main ran (G1250)
    let moved = commit_on(&test_box, &repo, "HEAD", "moved");
    test_box.git_ok(
        &repo,
        &[
            "push",
            "-q",
            hosted.to_str().unwrap(),
            &format!("{moved}:refs/heads/main"),
        ],
    );
    serve_once(&test_box, &origin);
    let before = lines(&common).len();
    test_box.bay_ok(&repo, &["status"]);
    let new = lines_until(&common, before, |new| fresh(new, "refs") >= 1);
    assert!(fresh(&new, "refs") >= 1, "{new:#?}");
    assert_eq!(counted(&new, "refs").1, 0, "{new:#?}");
}

/// `bay doctor`'s `caches` row in `repo`.
fn caches(test_box: &TestBox, repo: &Path) -> Value {
    let (_, doctor) = result_json(test_box.bay(repo).arg("doctor"));
    doctor["detail"]["rows"]
        .as_array()
        .expect("doctor rows")
        .iter()
        .find(|row| row["name"] == "caches")
        .cloned()
        .unwrap_or_else(|| panic!("no caches row: {doctor}"))
}

/// Appends `line` to the day file `day` of the store at `common`.
fn append(common: &Path, day: &str, line: &Value) {
    let folder = common.join("bay").join("spent");
    std::fs::create_dir_all(&folder).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join(format!("{day}.jsonl")))
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

#[test]
fn doctor_sums_the_stores_lines_of_the_last_day_by_tier() {
    let test_box = TestBox::new();
    let repo = test_box.repo_any("repo");
    let common = repo.join(".git");
    // GIVEN a full clone of a seeded trunk, with no origin route in its config, whose own
    // commands count no tier
    test_box.seed_with_check(&repo, &[("src/a.rs", "fn a() {}\n")], &unchecked_files());
    test_box.bay_ok(&repo, &["status"]);
    let today = lines(&common)
        .iter()
        .find_map(|line| line["at"].as_str().map(str::to_owned))
        .expect("a line of the status");
    // AND lines of the last day that count three tiers
    let line =
        |cache: Value, tiers: Value| json!({"at": today, "cache": cache, "network_by_tier": tiers});
    append(
        &common,
        &today[..10],
        &line(
            json!({"refs": [90, 1], "units": [5, 5]}),
            json!([["origin", 10, 3], ["origin-down", 2000, 1]]),
        ),
    );
    append(
        &common,
        &today[..10],
        &line(json!({"refs": [9, 0]}), json!([])),
    );
    // AND a line of a day long gone in today's file, and a day file from before the last day,
    // which is not read whatever its lines say
    append(
        &common,
        &today[..10],
        &json!({"at": "2000-01-01T00:00:00Z", "cache": {"refs": [0, 1000]}}),
    );
    append(
        &common,
        "2000-01-01",
        &line(json!({"refs": [0, 1000]}), json!([])),
    );

    // WHEN doctor runs
    let row = caches(&test_box, &repo);

    // THEN its row sums each tier of the last day, and nothing older
    assert_eq!(
        row["tiers"]["refs"],
        json!({"hits": 99, "misses": 1, "share": 0.99}),
        "{row}"
    );
    assert_eq!(
        row["tiers"]["units"],
        json!({"hits": 5, "misses": 5, "share": 0.5}),
        "{row}"
    );
    assert_eq!(row["tiers"]["origin"]["hits"], 3, "{row}");
    assert_eq!(row["tiers"]["origin"]["misses"], 1, "{row}");
    assert!(row["tiers"].get("objects").is_none(), "{row}");
    assert_eq!(row["whole"], true, "{row}");
    // AND no tier with at least 100 lookups is under 99 %, so the row is green
    assert_eq!(row["state"], "green", "{row}");

    // WHEN the refs tier misses 100 more
    append(
        &common,
        &today[..10],
        &line(json!({"refs": [0, 100]}), json!([])),
    );
    let row = caches(&test_box, &repo);

    // THEN the row is advisory and names it
    assert_eq!(row["state"], "advisory", "{row}");
    assert_eq!(row["below"], json!(["refs"]), "{row}");
}
