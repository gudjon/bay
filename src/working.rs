//! G984 (a fleet finding, 2026-11-29: a runner pass hung for 23 hours while its heartbeat
//! thread still pushed a fresh presence, holding its operation, every second): work with a
//! thread beside it that runs until the work ends, also when the work panics.

use std::sync::atomic::{AtomicBool, Ordering};

/// Runs `work` with `beside` on a scoped thread, which runs while the flag it is given is
/// unset. The flag is set when `work` returns and when it panics, so the thread ends either
/// way: a panic in `work` ends the scope and the process, and never leaves it waiting on
/// `beside` forever.
pub fn with_beside<T>(beside: impl FnOnce(&AtomicBool) + Send, work: impl FnOnce() -> T) -> T {
    /// Sets the flag when dropped: at the end of `work`, or as a panic of it unwinds.
    struct Ended<'a>(&'a AtomicBool);
    impl Drop for Ended<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| beside(&done));
        let _ended = Ended(&done);
        work()
    })
}

#[cfg(test)]
mod tests {
    use super::with_beside;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    /// The thread beside the work, which runs until the work ends.
    fn beat(done: &std::sync::atomic::AtomicBool) {
        while !done.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_thread_beside_ends_with_the_work() {
        assert_eq!(with_beside(beat, || 7), 7);
    }

    /// G984: a panic in the work ends the thread beside it, so the panic ends the scope.
    #[test]
    fn a_panic_in_the_work_ends_the_thread_beside_it() {
        let (sent, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let out = std::panic::catch_unwind(|| with_beside::<()>(beat, || panic!("the work")));
            let _ = sent.send(out.is_err());
        });
        assert_eq!(ended.recv_timeout(Duration::from_secs(30)), Ok(true));
    }
}
