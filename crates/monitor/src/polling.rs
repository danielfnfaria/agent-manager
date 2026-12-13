//! History load and polling loop (5.3, 5.4; D7: no `notify`).

use crate::reader::{IncrementalReader, Round};
use crate::translation::FormatTranslator;
use std::io;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

/// Default polling interval (D6/D7). It is only the default value: the interval
/// is always a parameter.
pub const POLL_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug)]
pub struct Poller {
    reader: IncrementalReader,
    interval: Duration,
    /// When `true` (SQLite-backed OpenCode sessions), the `Observer` drives
    /// incremental reads directly from the database rather than line-reading a
    /// `.jsonl` file.
    external_source: bool,
}

impl Poller {
    /// Loads the whole history and only then returns the poller, ready for
    /// follow-up. The returned round is the initial state.
    pub fn start(path: impl Into<PathBuf>, interval: Duration) -> io::Result<(Self, Round)> {
        Self::start_with_translator(path, interval, FormatTranslator::claude())
    }

    pub fn start_with_translator(
        path: impl Into<PathBuf>,
        interval: Duration,
        translator: FormatTranslator,
    ) -> io::Result<(Self, Round)> {
        let mut reader = IncrementalReader::with_translator(path, translator);
        let history = reader.read_new()?;
        Ok((
            Self {
                reader,
                interval,
                external_source: false,
            },
            history,
        ))
    }

    /// Creates a timer-driven poller for non-JSONL sources (e.g. OpenCode SQLite)
    /// whose [`crate::observer::Observer`] performs incremental reads itself.
    pub fn start_external(path: impl Into<PathBuf>, interval: Duration) -> (Self, Round) {
        let reader = IncrementalReader::new(path);
        (
            Self {
                reader,
                interval,
                external_source: true,
            },
            Round::default(),
        )
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    pub fn reader(&self) -> &IncrementalReader {
        &self.reader
    }

    /// One polling round, without waiting.
    pub fn poll(&mut self) -> io::Result<Round> {
        if self.external_source {
            return Ok(Round::default());
        }
        self.reader.read_new()
    }

    /// Sleeps the interval, polls, and hands the round (even if empty) to
    /// `on_round`, until it returns `Break`.
    pub fn run_loop(
        &mut self,
        mut on_round: impl FnMut(Round) -> ControlFlow<()>,
    ) -> io::Result<()> {
        loop {
            thread::sleep(self.interval);
            if on_round(self.poll()?).is_break() {
                return Ok(());
            }
        }
    }
}
