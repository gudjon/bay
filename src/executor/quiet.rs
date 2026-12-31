//! G1410: the wait of a runner with nothing to do.
//!
//! A looping runner made a whole pass each interval, whether or not anything moved: over a hundred
//! Git calls each time, on one server about 37,000 an hour for one repository, 322 of its passes in
//! a row running nothing. After a pass that ran nothing over an empty line, the runner now lists
//! once an interval the refs a pass acts on, and makes the next pass when one of them moved. It
//! makes one at the latest every sixth interval, and never waits past a minute for that reason
//! alone: some work comes due by the clock (a check's `every_s`, a red's owner told again, a
//! change left idle), and some answers come on refs this wait does not read.
//!
//! The listing a wait compares with is the one taken before the last pass began, so what moved
//! while that pass ran starts the next one too. What moves meanwhile is seen as soon as before,
//! within one interval.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::names::{CHANGES, QUEUE, QUEUE_DONE, REGISTRY, REQUESTS};
use crate::presence::Beat;
use crate::repo::Repo;

use super::LINE_PROBE;

/// How many intervals a runner goes without a pass at the most.
const INTERVALS: u32 = 6;

/// How long a runner goes without a pass at the most, unless its interval is longer.
const LONGEST: Duration = Duration::from_secs(60);

/// What the wait between a runner's passes keeps.
#[derive(Default)]
pub struct Quiet {
    /// The refs a pass acts on, as listed before the last pass began.
    before: Option<String>,
}

impl Quiet {
    /// The wait after a pass that ran nothing. `ends` is a look at this box alone, every
    /// [`LINE_PROBE`], that ends the wait at once, as a post piece that ended does (G1241); `room`,
    /// asked once an interval, ends it when work this box held back can start. The runner's presence goes on through `beat`. False when no listing from before
    /// that pass is held: the caller then waits as after any pass, and calls [`Self::look`] as its
    /// next pass begins.
    pub fn wait(
        &mut self,
        repo: &Arc<Repo>,
        interval: Duration,
        (ends, room): (&dyn Fn() -> bool, &dyn Fn() -> bool),
        beat: &mut Beat,
    ) -> bool {
        let Some(before) = self.before.take() else {
            return false;
        };
        let most = longest(interval);
        let began = Instant::now();
        loop {
            let turn = Instant::now();
            loop {
                if ends() || beat.owes_an_end() {
                    self.before = Some(before);
                    return true;
                }
                let left = interval.saturating_sub(turn.elapsed());
                if left.is_zero() {
                    break;
                }
                std::thread::sleep(left.min(LINE_PROBE));
            }
            self.before = listed(repo);
            if self.before.as_ref() != Some(&before) || began.elapsed() >= most || room() {
                return true;
            }
            beat.publish_beside(repo, None, 0);
        }
    }

    /// Lists the refs a pass acts on, as the pass after one that ran nothing begins (`idle`); a
    /// runner with work asks nothing more than before.
    pub fn look(&mut self, repo: &Repo, idle: bool) {
        self.before = if idle { listed(repo) } else { None };
    }
}

/// How long a runner whose interval is `interval` goes without a pass.
fn longest(interval: Duration) -> Duration {
    interval
        .saturating_mul(INTERVALS)
        .min(LONGEST)
        .max(interval)
}

/// The refs on the remote whose move gives a pass something to do, one line each; `None` when the
/// remote cannot be read. Main and bay's own refs go in one call, as Git sends a call that names
/// any other branch past a store's origin ([`crate::git`]), where they may be old or missing; the
/// branches a runner merges (`[runner] merge_branches`) in a second, when the config names any. The records other runners write (evidence, presence, leases, logs) and
/// the agents' talks are left out: they move all day and give an idle runner no work by themselves.
fn listed(repo: &Repo) -> Option<String> {
    let list = |names: &[String]| {
        let mut args = vec!["ls-remote", repo.remote()];
        args.extend(names.iter().map(String::as_str));
        repo.git.run(&args).ok()
    };
    let mut ours = vec![format!("refs/heads/{}", repo.trunk()), REGISTRY.to_owned()];
    ours.extend([CHANGES, REQUESTS, QUEUE, QUEUE_DONE].map(|prefix| format!("{prefix}*")));
    let mut held = list(&ours)?;
    let mut branches: Vec<String> = repo
        .config
        .merge_branches()
        .iter()
        .map(|pattern| format!("refs/heads/{pattern}"))
        .collect();
    if !branches.is_empty() {
        branches.push(format!("refs/heads/{}*", crate::cloud_talk::HEADS));
        held.push('\n');
        held.push_str(&list(&branches)?);
    }
    Some(held)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runner_goes_six_intervals_a_minute_or_its_own_interval_without_a_pass() {
        let s = Duration::from_secs;
        assert_eq!(longest(s(1)), s(6));
        assert_eq!(longest(s(10)), s(60));
        assert_eq!(longest(s(20)), s(60));
        assert_eq!(longest(s(300)), s(300));
    }
}
