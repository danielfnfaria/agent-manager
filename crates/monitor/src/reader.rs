//! Incremental read of a transcript file (5.1, 5.2, 5.3).
//!
//! Read-only: the file is opened with `OpenOptions` without `write`, `create`
//! or `append`. Keeps the offset, returns only complete lines and retains the
//! tail without `\n` until it completes. Detects a shrunk or replaced file
//! (identity `dev` + `inode`) and starts over from zero.

use crate::translation::FormatTranslator;
use crate::translation::antigravity::AntigravitySignal;
use crate::translation::codex::CodexSignal;
use monitor_domain::Event;
use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Result of one round of reading.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Round {
    /// New events, each delivered exactly once.
    pub events: Vec<Event>,
    /// Side-channel Antigravity signals (empty for non-Antigravity transcripts).
    pub signals: Vec<AntigravitySignal>,
    /// Side-channel Codex signals (empty for non-Codex transcripts).
    pub codex_signals: Vec<CodexSignal>,
    /// The file shrank or was replaced: the read started over from zero and
    /// `events` is the complete reconstruction. Whoever accumulates state must discard it.
    pub restarted: bool,
    /// Unrecognized lines of the file up to the end of this round (the counter
    /// resets along with the translator when the read restarts).
    pub unrecognized: u64,
    /// Lines that are not a valid JSON object (or lack the minimum fields),
    /// also of the file up to the end of this round.
    pub malformed: u64,
}

#[derive(Debug)]
pub struct IncrementalReader {
    path: PathBuf,
    /// Bytes already read from the file, including the retained tail.
    offset: u64,
    /// Tail without `\n`, still incomplete.
    retained: Vec<u8>,
    /// `(dev, inode)` of the file read in the previous round.
    identity: Option<(u64, u64)>,
    translator: FormatTranslator,
}

impl IncrementalReader {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_translator(path, FormatTranslator::claude())
    }

    pub fn with_translator(path: impl Into<PathBuf>, translator: FormatTranslator) -> Self {
        Self {
            path: path.into(),
            offset: 0,
            retained: Vec::new(),
            identity: None,
            translator,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn unrecognized(&self) -> u64 {
        self.translator.unrecognized()
    }

    pub fn malformed(&self) -> u64 {
        self.translator.malformed()
    }

    /// Reads what was appended since the previous round. The first call
    /// processes the whole file (history load).
    ///
    /// A cheap `stat` comes before the `open`: if the `(dev, inode)` identity and
    /// the size are those of the previous round, there is nothing new and the file
    /// is not even opened (11.5). It is only a shortcut: any difference (file
    /// replaced, shrunk or grown) falls into the full path below, which decides.
    pub fn read_new(&mut self) -> io::Result<Round> {
        if let (Some(identity), Ok(m)) = (self.identity, std::fs::metadata(&self.path)) {
            if (m.dev(), m.ino()) == identity && m.len() == self.offset {
                return Ok(Round {
                    unrecognized: self.translator.unrecognized(),
                    malformed: self.translator.malformed(),
                    ..Round::default()
                });
            }
        }
        let mut file = OpenOptions::new().read(true).open(&self.path)?;
        let meta = file.metadata()?;
        let identity = (meta.dev(), meta.ino());

        let replaced = self.identity.is_some_and(|old| old != identity);
        let shrank = meta.len() < self.offset;
        let restarted = replaced || shrank;
        if restarted {
            self.offset = 0;
            self.retained.clear();
            self.translator = self.translator.fresh_same_kind();
        }
        self.identity = Some(identity);

        file.seek(SeekFrom::Start(self.offset))?;
        let mut fresh = Vec::new();
        file.read_to_end(&mut fresh)?;
        self.offset += fresh.len() as u64;

        let mut buffer = std::mem::take(&mut self.retained);
        buffer.extend_from_slice(&fresh);

        let mut events = Vec::new();
        let mut signals = Vec::new();
        let mut codex_signals = Vec::new();
        let mut start = 0;
        while let Some(pos) = buffer[start..].iter().position(|&b| b == b'\n') {
            let end = start + pos;
            let line = String::from_utf8_lossy(&buffer[start..end]);
            let line = line.trim_end_matches('\r');
            if !line.trim().is_empty() {
                let (evs, sigs, csigs) = self.translator.feed(line);
                events.extend(evs);
                signals.extend(sigs);
                codex_signals.extend(csigs);
            }
            start = end + 1;
        }
        self.retained = buffer.split_off(start);

        Ok(Round {
            events,
            signals,
            codex_signals,
            restarted,
            unrecognized: self.translator.unrecognized(),
            malformed: self.translator.malformed(),
        })
    }
}
