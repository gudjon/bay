//! G987 (a load run, 2026-11-29: a batch visit ran about 1,200 local Git processes outside its
//! check, claim x315, batch x178, mark x301, tell x417, about 3 s of each step's time). The
//! profile of one pass that lands a batch of eight: its Git calls by step and command, and the
//! calls it repeats most, read from the trace a test build writes (G171), each call named by
//! the step it ran in. Run it by name with `--ignored --nocapture`; it measures, it does not
//! judge, so a change to the calls a visit makes can be read against it.

#![cfg(unix)]

use crate::support;

use std::collections::BTreeMap;

use support::PRODUCER;
use support::queued::{Check, host};

/// One call's arguments with its object names, change ids and ref leaves made general, so the
/// same call on other objects counts as one.
fn general(args: &[&str]) -> String {
    args.iter()
        .map(|arg| {
            let parts: Vec<String> = arg
                .split('/')
                .enumerate()
                .map(|(at, part)| {
                    let hex = part.len() >= 7 && part.chars().all(|c| c.is_ascii_hexdigit());
                    let leaf = arg.starts_with("refs/") && at >= 3;
                    if hex || leaf {
                        "*".to_owned()
                    } else {
                        part.to_owned()
                    }
                })
                .collect();
            parts.join("/")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
#[ignore = "a profile: run it by name with --ignored --nocapture"]
fn a_batch_visit_profiles_its_git_calls() {
    let held = host(&Check {
        config: "[runner]\nlease_s = 30\nheartbeat_s = 30\nbatch = { min = 2, max = 16 }\n",
        policy: None,
        seed: &[("src/a.rs", "fn a() {}\n")],
        hold_first: false,
        fails: "false",
    });
    let exec = held.executor("exec", PRODUCER);
    // A first pass on its own, so the measured one starts from a runner that has run.
    let _ = held.queue("first", "src");
    let _ = held.pass(&exec);

    // GIVEN eight changes in line WHEN one pass lands them as one batch
    let ids: Vec<String> = (0..8)
        .map(|n| held.queue(&format!("m{n}"), "src"))
        .collect();
    let trace = held.test_box.path().join("trace.jsonl");
    let (code, ran) = support::result_json(
        held.test_box
            .bay(&exec)
            .env("BAY_TEST_GIT_TRACE", &trace)
            .args(["runner", "run", "--once"]),
    );
    assert_eq!(code, 0, "{ran}");
    let on_main = held.test_box.trunk_change_ids(&held.remote);
    for id in &ids {
        assert!(on_main.contains(id), "{id} did not merge: {ran}");
    }

    // THEN the profile: calls and time by step and command, and the most repeated calls
    let mut by_step: BTreeMap<(String, String), (u32, u64)> = BTreeMap::new();
    let mut repeated: BTreeMap<(String, String), (u32, u64)> = BTreeMap::new();
    let mut total = (0u32, 0u64);
    for line in std::fs::read_to_string(&trace).unwrap().lines() {
        let call: serde_json::Value = serde_json::from_str(line).unwrap();
        let step = call["step"].as_str().unwrap_or("").to_owned();
        let sub = call["sub"].as_str().unwrap_or("").to_owned();
        let us = call["us"].as_u64().unwrap_or(0);
        let args: Vec<&str> = call["args"]
            .as_array()
            .map(|args| args.iter().filter_map(serde_json::Value::as_str).collect())
            .unwrap_or_default();
        for (map, key) in [
            (&mut by_step, (step.clone(), sub.clone())),
            (&mut repeated, (step, general(&args))),
        ] {
            let entry = map.entry(key).or_default();
            entry.0 += 1;
            entry.1 += us;
        }
        total.0 += 1;
        total.1 += us;
    }
    println!("G987 PROFILE calls={} ms={}", total.0, total.1 / 1000);
    for ((step, sub), (count, us)) in &by_step {
        println!(
            "G987 STEP {step:<10} {sub:<18} x{count:<5} {} ms",
            us / 1000
        );
    }
    let mut top: Vec<_> = repeated.into_iter().collect();
    top.sort_by_key(|entry| std::cmp::Reverse(entry.1.0));
    for ((step, args), (count, us)) in top.into_iter().take(60) {
        println!(
            "G987 CALL {step:<10} x{count:<5} {:>6} ms  {}",
            us / 1000,
            args.chars().take(220).collect::<String>()
        );
    }
}
