//! G1043 (BACKLOG 431 part c; a fleet reading, 2026-12-02: a runner's log said `tree made in` and
//! `still running (Ns)` through 70 minutes of a batch search, with no time on any line, so a
//! reader could not tell a live search from a stall). A runner, and an origin that serves, whose
//! stderr is a file (the log its service appends to) start each line they write there with its
//! UTC time. Through a terminal or a pipe, and in every other command, the text is unchanged, so
//! an agent reads no time it did not ask for. Stdout is never changed.

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether this process's stderr lines are a log's: set once by [`for_a_log`].
static STAMPED: AtomicBool = AtomicBool::new(false);

/// Marks this process as one whose stderr lines are a log: from now on, when its stderr is a
/// file, each line it writes there starts with its UTC time. A runner and a serving origin call
/// it as they start.
pub fn for_a_log() {
    STAMPED.store(stderr_is_a_file(), Ordering::Relaxed);
}

/// Writes `text` to stderr as it is, or, in a log ([`for_a_log`]), each of its lines after its
/// UTC time. A write that fails is dropped: a closed stderr never ends the process.
pub fn write(text: &str) {
    if text.is_empty() {
        return;
    }
    let out = if STAMPED.load(Ordering::Relaxed) {
        stamped(text, &crate::clock::now_rfc3339())
    } else {
        text.to_owned()
    };
    let _ = std::io::stderr().lock().write_all(out.as_bytes());
}

/// [`write`] of `args` and a newline: what [`stderr_line!`](crate::stderr_line) writes.
pub fn write_line(args: std::fmt::Arguments) {
    let mut text = args.to_string();
    text.push('\n');
    write(&text);
}

/// `text` with `now` and a space before each of its lines.
fn stamped(text: &str, now: &str) -> String {
    let mut out = String::with_capacity(text.len() + now.len() + 1);
    for line in text.split_inclusive('\n') {
        out.push_str(now);
        out.push(' ');
        out.push_str(line);
    }
    out
}

/// Whether this process's stderr is a regular file, as a service's appended log is.
#[cfg(unix)]
fn stderr_is_a_file() -> bool {
    use std::os::fd::AsFd as _;
    std::io::stderr()
        .as_fd()
        .try_clone_to_owned()
        .ok()
        .and_then(|fd| std::fs::File::from(fd).metadata().ok())
        .is_some_and(|meta| meta.is_file())
}

/// Whether this process's stderr is a regular file: never known here, so no line is stamped.
#[cfg(not(unix))]
fn stderr_is_a_file() -> bool {
    false
}

/// `eprintln!` through [`logline::write`](crate::logline::write): the same text, after its UTC
/// time on each line when the process's stderr is a log.
#[macro_export]
macro_rules! stderr_line {
    () => {
        $crate::logline::write("\n")
    };
    ($($arg:tt)*) => {
        $crate::logline::write_line(format_args!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_line_of_a_text_starts_with_the_time() {
        assert_eq!(super::stamped("a\nb\n", "T"), "T a\nT b\n");
        assert_eq!(super::stamped("one", "T"), "T one");
        assert_eq!(super::stamped("\n", "T"), "T \n");
    }

    #[test]
    fn a_process_that_is_no_log_writes_its_text_as_it_is() {
        // GIVEN a process that never called for_a_log (a unit test's)
        // THEN nothing marks it stamped
        assert!(!super::STAMPED.load(std::sync::atomic::Ordering::Relaxed));
    }
}
