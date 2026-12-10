//! G1116 (a fleet finding, 2026-12-10: on one origin, seconds after tail passes the hosted
//! remote took whole, a sweep's listing still showed what those passes had replaced, so it took
//! back 69 refs they had deleted as creates, claims and markers their shards recorded among them,
//! and named 62 refs they had moved strays). A sweep of a tailing origin takes no create of a name
//! its shard records, as the origin's hook takes none (§ 10a). At the target its shard records,
//! the tail deletes it on the hosted remote; at another target it is a stray, kept apart. A name
//! in a compacted namespace that no shard records is a create, as before. What the tail's own
//! writes replaced lives in one serve's memory across its passes, so its unit test is in
//! `src/origin/adopted.rs` (`lags`).
//!
//! Guards to mutate: in `src/origin/adopted.rs` `relisted`, the first arm dropped: the marker its
//! shard records is taken back; the second arm dropped: the marker at another target is taken; in
//! `sweep`, the `Found::Compacted` state write dropped: the hosted remote keeps the marker.

// The origin's hooks are shell scripts, so these run on Unix only.
#![cfg(unix)]

use std::collections::BTreeMap;

use crate::g879_an_origin_sends_its_hosted_remote_every_push_it_takes::{
    commit_on, fleet, serve_once, value,
};
use crate::support::TestBox;
use crate::support::shards::{path, shard, write_shards};

#[test]
fn a_sweep_deletes_a_compacted_ref_listed_again_and_keeps_one_at_another_target_apart() {
    let test_box = TestBox::new();
    let (hosted, origin, repo) = fleet(&test_box);
    test_box.git_bare(&origin, &["config", "bay.upstreamMode", "tail"]);
    let trunk = value(&test_box, &origin, "refs/heads/main").unwrap();
    let served = serve_once(&test_box, &origin);
    assert_eq!(served["detail"]["mode"], "tail", "{served}");
    let (relisted, forged, fresh) = (
        "refs/bay/landed/qqqqaaaa",
        "refs/bay/landed/qqqqbbbb",
        "refs/bay/landed/qqqqcccc",
    );
    let (landed, other, beside) = (
        commit_on(&test_box, &repo, &trunk, "landed"),
        commit_on(&test_box, &repo, &trunk, "other"),
        commit_on(&test_box, &repo, &trunk, "beside"),
    );

    // GIVEN the origin's shards record two markers the origin no longer holds, at one commit
    let record = test_box.path().join("g1116-record");
    std::fs::write(&record, format!("{landed}\n")).unwrap();
    let record = test_box.git_bare(&origin, &["hash-object", "-w", record.to_str().unwrap()]);
    let mut entries: BTreeMap<u8, Vec<(String, String)>> = BTreeMap::new();
    for name in [relisted, forged] {
        entries
            .entry(shard(name))
            .or_default()
            .push((path(name), record.clone()));
    }
    write_shards(&test_box, &origin, &entries);
    // AND the hosted remote lists one at that commit, one at another, and a third marker no shard
    // records
    let to_hosted = |spec: String| {
        test_box.git_ok(
            &repo,
            &["push", "-q", "-f", hosted.to_str().unwrap(), &spec],
        );
    };
    to_hosted(format!("{landed}:{relisted}"));
    to_hosted(format!("{other}:{forged}"));
    to_hosted(format!("{beside}:{fresh}"));

    // WHEN the origin serves once, which sweeps the hosted remote
    let served = serve_once(&test_box, &origin);

    // THEN it takes back only the marker no shard records, and deletes the other two there,
    // keeping the one at another target apart first
    let tailed = &served["detail"]["tailed"];
    assert_eq!(tailed["compacted"], 1, "{served}");
    assert_eq!(tailed["adopted"], 1, "{served}");
    assert_eq!(tailed["strays"], 1, "{served}");
    assert_eq!(tailed["quarantined"], 1, "{served}");
    for name in [relisted, forged] {
        assert_eq!(value(&test_box, &origin, name), None, "{name}");
        assert_eq!(value(&test_box, &hosted, name), None, "{name}");
    }
    let kept = format!("refs/bay-origin/stray/{other}");
    assert_eq!(value(&test_box, &origin, &kept), Some(other));
    assert_eq!(value(&test_box, &origin, fresh), Some(beside.clone()));
    assert_eq!(value(&test_box, &hosted, fresh), Some(beside));

    // AND the next pass finds nothing more to take, delete or keep apart
    let served = serve_once(&test_box, &origin);
    let tailed = &served["detail"]["tailed"];
    for count in ["compacted", "adopted", "strays"] {
        assert_eq!(tailed[count], 0, "{count}: {served}");
    }
}
