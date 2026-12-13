//! Headless mode (11.1) and CPU measurement (11.4, D8): observes a transcript,
//! prints a summary per round and measures the cost of reading.

use crate::cpu::process_cpu_time;
use crate::discovery::ChosenSession;
use crate::observer::{Observer, now};
use crate::polling::Poller;
use chrono::TimeDelta;
use monitor_domain::Tokens;
use std::io::{self, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Config {
    pub duration: Duration,
    pub interval: Duration,
    pub staleness: TimeDelta,
    pub log_cap: usize,
    /// `false` skips the derived state (tree, counts, busy) to measure the
    /// cost of recalculation by difference (D4).
    pub recalculate: bool,
    /// `false` prints only the final summary (printing also costs CPU).
    pub per_round: bool,
}

impl Config {
    pub fn defaults(duration: Duration) -> Self {
        Self {
            duration,
            interval: crate::polling::POLL_INTERVAL,
            staleness: crate::observer::STALENESS_INTERVAL,
            log_cap: crate::observer::DEFAULT_LOG_CAP,
            recalculate: true,
            per_round: true,
        }
    }
}

/// Measurement numbers, using the Python method: process CPU over wall time.
#[derive(Debug, Clone, Copy)]
pub struct Measurement {
    /// Polling rounds after the load (the load does not count).
    pub rounds: u64,
    pub wall: Duration,
    /// Process CPU over the whole window (load included); `None` = the system
    /// did not report it (unknown, never zero).
    pub cpu_total: Option<Duration>,
    /// CPU of the history load only (first round).
    pub cpu_load: Option<Duration>,
    /// CPU spent inside the polling rounds (without the load and without sleeping).
    pub cpu_rounds: Option<Duration>,
}

/// Difference between two CPU readings; unknown if either failed.
fn difference(after: Option<Duration>, before: Option<Duration>) -> Option<Duration> {
    Some(after?.saturating_sub(before?))
}

fn in_ms(cpu: Option<Duration>) -> String {
    cpu.map_or_else(
        || "unavailable".to_owned(),
        |d| format!("{:.1}ms", d.as_secs_f64() * 1_000.0),
    )
}

impl Measurement {
    /// Percentage of **one** core over the window: CPU ÷ wall. `None` when the
    /// CPU was not measured or the window did not last.
    pub fn percent_of_one_core(&self) -> Option<f64> {
        let wall = self.wall.as_secs_f64();
        if wall == 0.0 {
            return None;
        }
        Some(self.cpu_total?.as_secs_f64() / wall * 100.0)
    }

    pub fn ms_per_round(&self) -> Option<f64> {
        if self.rounds == 0 {
            return None;
        }
        Some(self.cpu_rounds?.as_secs_f64() * 1_000.0 / self.rounds as f64)
    }
}

fn summary_line(round: u64, observer: &Observer, recalculate: bool) -> String {
    let t: Tokens = observer.state().tokens();
    let tokens = format!(
        "tokens input={} output={} cache_read={} cache_creation={}",
        t.input, t.output, t.cache_read, t.cache_creation
    );
    let unrecognized = observer.state().unrecognized();
    if !recalculate {
        return format!(
            "round {round}: (no recalculation) | {tokens} | unrecognized={unrecognized}"
        );
    }
    let now = now();
    let c = observer.tree(now).counts();
    let busy = if observer.busy(now) { "busy" } else { "idle" };
    format!(
        "round {round}: agents running={} completed={} interrupted={} unknown={} | session {busy} | {tokens} | unrecognized={unrecognized}",
        c.running, c.completed, c.interrupted, c.unknown
    )
}

/// Observes `transcript` (Claude Code format) for `config.duration`.
pub fn run(transcript: &Path, config: &Config, out: &mut impl Write) -> io::Result<Measurement> {
    run_with_starter(transcript, config, out, || {
        Observer::start(
            transcript,
            config.interval,
            config.staleness,
            config.log_cap,
        )
    })
}

/// Observes a resolved session (Claude Code or Antigravity CLI) for `config.duration`.
pub fn run_session(
    chosen: &ChosenSession,
    config: &Config,
    out: &mut impl Write,
) -> io::Result<Measurement> {
    run_with_starter(&chosen.path, config, out, || {
        Observer::start_for_session(chosen, config.interval, config.staleness, config.log_cap)
    })
}

fn run_with_starter(
    transcript: &Path,
    config: &Config,
    out: &mut impl Write,
    start: impl FnOnce() -> io::Result<(Poller, Observer)>,
) -> io::Result<Measurement> {
    let wall_start = Instant::now();
    let cpu_start = process_cpu_time();

    let (mut poller, mut observer) = start()?;
    let cpu_load = difference(process_cpu_time(), cpu_start);
    if config.per_round {
        writeln!(out, "{}", summary_line(0, &observer, config.recalculate))?;
    }

    let mut rounds = 0u64;
    let mut cpu_rounds = Some(Duration::ZERO);
    while wall_start.elapsed() < config.duration {
        let remaining = config.duration.saturating_sub(wall_start.elapsed());
        thread::sleep(config.interval.min(remaining));

        let cpu_before = process_cpu_time();
        match poller.poll() {
            Ok(round) => observer.update(round),
            Err(e) => writeln!(out, "failed to poll {}: {e}", transcript.display())?,
        }
        rounds += 1;
        for failure in observer.failures() {
            writeln!(out, "read failure: {failure}")?;
        }
        if config.per_round {
            writeln!(
                out,
                "{}",
                summary_line(rounds, &observer, config.recalculate)
            )?;
        }
        cpu_rounds = match (cpu_rounds, difference(process_cpu_time(), cpu_before)) {
            (Some(sum), Some(d)) => Some(sum + d),
            _ => None,
        };
    }

    let measurement = Measurement {
        rounds,
        wall: wall_start.elapsed(),
        cpu_total: difference(process_cpu_time(), cpu_start),
        cpu_load,
        cpu_rounds,
    };
    let percent = measurement
        .percent_of_one_core()
        .map_or_else(|| "unavailable".to_owned(), |p| format!("{p:.2}%"));
    let per_round = measurement
        .ms_per_round()
        .map_or_else(|| "unavailable".to_owned(), |m| format!("{m:.3}"));
    writeln!(
        out,
        "measurement: wall={:.2}s cpu_total={} ({percent} of one core) cpu_load={} rounds={} ms_per_round={per_round} recalculation={}",
        measurement.wall.as_secs_f64(),
        in_ms(measurement.cpu_total),
        in_ms(measurement.cpu_load),
        measurement.rounds,
        if config.recalculate { "yes" } else { "no" },
    )?;
    Ok(measurement)
}
