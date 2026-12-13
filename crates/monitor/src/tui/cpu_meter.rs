//! Own-process CPU indicator (D11; 10.1 and 10.2).
//!
//! Percentage of **one** core: Δ(process CPU) ÷ Δ(wall time) between
//! two samples. The CPU reader and the clock come in as parameters, so the
//! meter is testable without waiting or depending on the system. When the
//! reading fails, the value is **unknown** (`None`): never zero and never the
//! old value presented as current.
//!
//! It is not task, agent or session progress: it is only the observer's
//! cost, and so it has no bar, gauge or completion percentage.

use crate::cpu::process_cpu_time;
use std::time::Duration;

/// Declared interval between samples.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
/// Text label of the indicator in the title bar.
pub const LABEL: &str = "cpu";

/// CPU meter. `now` is the **injected** wall-clock instant (any
/// monotonic origin, as a `Duration`); the loop passes the elapsed time.
#[derive(Debug)]
pub struct Meter<L: FnMut() -> Option<Duration>> {
    reader: L,
    interval: Duration,
    /// Last good reading: `(wall, cpu)`. It is the base of the next difference.
    base: Option<(Duration, Duration)>,
    /// When the last sampling attempt happened (good or not).
    last_attempt: Option<Duration>,
    value: Option<f64>,
}

/// Meter tied to the process's `getrusage`.
pub type ProcessMeter = Meter<fn() -> Option<Duration>>;

impl ProcessMeter {
    pub fn of_process() -> Self {
        Meter::new(process_cpu_time, SAMPLE_INTERVAL)
    }
}

impl<L: FnMut() -> Option<Duration>> Meter<L> {
    pub fn new(reader: L, interval: Duration) -> Self {
        Self {
            reader,
            interval,
            base: None,
            last_attempt: None,
            value: None,
        }
    }

    /// The value in force: `None` = unknown (still without two samples, or the
    /// last reading failed).
    pub fn value(&self) -> Option<f64> {
        self.value
    }

    /// Called on every loop cycle. Only samples when the interval has passed
    /// since the last attempt; otherwise returns the value in force.
    pub fn sample(&mut self, now: Duration) -> Option<f64> {
        let due = self
            .last_attempt
            .is_none_or(|t| now.saturating_sub(t) >= self.interval);
        if !due {
            return self.value;
        }
        self.last_attempt = Some(now);
        match (self.reader)() {
            // Failure: unknown, and the last good one remains the base for
            // when the reading comes back.
            None => self.value = None,
            Some(cpu) => {
                self.value = self.base.and_then(|(wall0, cpu0)| {
                    let wall = now.saturating_sub(wall0);
                    (!wall.is_zero()).then(|| {
                        cpu.saturating_sub(cpu0).as_secs_f64() / wall.as_secs_f64() * 100.0
                    })
                });
                self.base = Some((now, cpu));
            }
        }
        self.value
    }
}

/// Indicator text, the same one the title bar shows and the loop compares
/// to decide whether to redraw: it only changes when the displayed text changes.
pub fn indicator_text(value: Option<f64>) -> String {
    match value {
        Some(v) => format!("{LABEL} {v:.1}%"),
        None => format!("{LABEL} unknown"),
    }
}
