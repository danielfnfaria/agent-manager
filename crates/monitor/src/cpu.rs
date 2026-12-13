//! CPU consumed by the process itself (D8, 11.3).
//!
//! `std` does not expose the equivalent of `getrusage`; `libc` is only the
//! binding to that system call. Lives in `app/`: the `domain/` stays dependency-free.
//!
//! `RUSAGE_SELF` sums the whole process, all threads (on Linux and on
//! macOS). The CPU time is `ru_utime + ru_stime`.

use std::time::Duration;

fn from_timeval(tv: libc::timeval) -> Duration {
    // `tv_sec`/`tv_usec` are never negative for CPU time; the floor at zero
    // avoids any signed conversion.
    let seconds = u64::try_from(tv.tv_sec).unwrap_or(0);
    let micros = u32::try_from(tv.tv_usec).unwrap_or(0);
    Duration::new(seconds, micros.saturating_mul(1_000))
}

/// CPU time (user + system) consumed by the process so far, or `None` when
/// the system does not report it. Never `Duration::ZERO` in place of the
/// failure: zero is a measurement, and the failure is "unknown" (10.1).
pub fn process_cpu_time() -> Option<Duration> {
    // SAFETY: `rusage` is a struct of integers, valid zeroed; `getrusage`
    // only writes to it and `RUSAGE_SELF` is an always-valid argument.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let code = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    if code != 0 {
        return None;
    }
    Some(from_timeval(usage.ru_utime) + from_timeval(usage.ru_stime))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn spin(duration: Duration) -> u64 {
        let start = Instant::now();
        let mut accumulator = 0u64;
        while start.elapsed() < duration {
            accumulator = std::hint::black_box(accumulator.wrapping_mul(31).wrapping_add(7));
        }
        accumulator
    }

    #[test]
    fn cpu_grows_with_measurable_work() {
        let before = process_cpu_time().expect("getrusage");
        std::hint::black_box(spin(Duration::from_millis(50)));
        let after = process_cpu_time().expect("getrusage");
        assert!(after > before, "before={before:?} after={after:?}");
    }

    #[test]
    fn cpu_includes_the_work_of_other_threads() {
        let before = process_cpu_time().expect("getrusage");
        let handle = std::thread::spawn(|| spin(Duration::from_millis(100)));
        std::hint::black_box(handle.join().expect("thread"));
        let consumed = process_cpu_time().expect("getrusage") - before;
        // The main thread slept in `join`: what went up came from the other thread.
        assert!(
            consumed >= Duration::from_millis(50),
            "consumed={consumed:?}"
        );
    }
}
