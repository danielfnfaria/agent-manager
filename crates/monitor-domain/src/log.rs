//! Log ordered by `(timestamp, seq)` with a cap and a revision counter (D5).
//!
//! It is not a `Vec` with `push` (finding 7): the order is the timestamp's, so
//! the history of two transcripts interleaves correctly. And change is signaled
//! by a **monotonic** counter, not by `(count, last entry)` (finding 8):
//! with the log full, an insertion in the middle alters neither of the two.

use crate::agent::Origin;
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;

/// Default cap of entries.
pub const DEFAULT_CAP: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    Prompt,
    Assistant,
    Tool,
    Result,
    Agent,
    AgentEnd,
    TurnEnd,
}

/// One log entry. `text` is always a single line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub timestamp: DateTime<Utc>,
    /// Arrival order; breaks ties between equal timestamps.
    pub seq: u64,
    pub origin: Origin,
    pub kind: LogKind,
    pub text: String,
}

/// Reduces any text to one line: line breaks and control characters become spaces.
fn single_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone)]
pub struct Log {
    entries: BTreeMap<(DateTime<Utc>, u64), LogEntry>,
    cap: usize,
    next_seq: u64,
    revision: u64,
}

impl Default for Log {
    fn default() -> Self {
        Self::with_cap(DEFAULT_CAP)
    }
}

impl Log {
    pub fn with_cap(cap: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            cap,
            next_seq: 0,
            revision: 0,
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Monotonic counter: changes whenever the visible content changes, even
    /// on an out-of-order insertion with the log full.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Entries in chronological order (oldest first).
    pub fn entries(&self) -> impl Iterator<Item = &LogEntry> {
        self.entries.values()
    }

    /// Inserts at the timestamp's position. Going over the cap, drops the oldest.
    /// An entry older than all others in a full log is dropped on the spot and
    /// changes nothing (the revision stays).
    pub fn insert(&mut self, timestamp: DateTime<Utc>, origin: Origin, kind: LogKind, text: &str) {
        let seq = self.next_seq;
        self.next_seq += 1;
        let key = (timestamp, seq);
        let entry = LogEntry {
            timestamp,
            seq,
            origin,
            kind,
            text: single_line(text),
        };
        self.entries.insert(key, entry);
        let mut visible = true;
        while self.entries.len() > self.cap {
            if let Some((dropped, _)) = self.entries.pop_first() {
                if dropped == key {
                    visible = false;
                }
            }
        }
        if visible {
            self.revision += 1;
        }
    }

    /// Removes the entries of one origin (its transcript was restarted and
    /// will redeliver the events).
    pub fn discard_origin(&mut self, origin: &Origin) {
        let before = self.entries.len();
        self.entries.retain(|_, e| &e.origin != origin);
        if self.entries.len() != before {
            self.revision += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::AgentId;
    use chrono::{TimeDelta, TimeZone};

    fn t(s: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0)
            .single()
            .expect("valid date")
            + TimeDelta::seconds(s)
    }

    fn texts(log: &Log) -> Vec<String> {
        log.entries().map(|e| e.text.clone()).collect()
    }

    fn agent() -> Origin {
        Origin::Subagent(AgentId::new("a1"))
    }

    /// Finding 7: two transcripts read one after the other come out interleaved
    /// by timestamp, with the cap respected and the oldest dropped.
    #[test]
    fn log_interleaves_two_transcripts_in_chronological_order_with_cap() {
        let mut log = Log::with_cap(5);
        // First the whole main transcript...
        for s in [1, 3, 5, 7] {
            log.insert(t(s), Origin::Main, LogKind::Prompt, &format!("p{s}"));
        }
        // ...then the subagent's, with timestamps in the middle.
        for s in [2, 4, 6, 8] {
            log.insert(t(s), agent(), LogKind::Result, &format!("a{s}"));
        }
        // Eight entries, cap five: the five most recent stay, in order.
        assert_eq!(texts(&log), ["a4", "p5", "a6", "p7", "a8"]);
        assert_eq!(log.len(), 5);
    }

    #[test]
    fn log_equal_timestamps_keep_arrival_order() {
        let mut log = Log::default();
        for name in ["x", "y", "z"] {
            log.insert(t(1), Origin::Main, LogKind::Prompt, name);
        }
        assert_eq!(texts(&log), ["x", "y", "z"]);
    }

    /// Finding 8: full log, insertion in the middle. Count and last entry do
    /// not change (the naive signature sees nothing), but the revision does.
    #[test]
    fn log_out_of_order_insertion_with_full_log_increments_revision() {
        let mut log = Log::with_cap(3);
        for s in [10, 20, 30] {
            log.insert(t(s), Origin::Main, LogKind::Prompt, &format!("e{s}"));
        }
        let naive_signature = |l: &Log| (l.len(), l.entries().last().map(|e| e.text.clone()));
        let before = (naive_signature(&log), log.revision());

        log.insert(t(25), agent(), LogKind::Result, "late");

        let after = (naive_signature(&log), log.revision());
        assert_eq!(
            before.0, after.0,
            "premise: the naive signature does NOT change"
        );
        assert_eq!(texts(&log), ["e20", "late", "e30"]);
        assert!(after.1 > before.1, "the revision must change");
    }

    #[test]
    fn log_revision_is_monotonic() {
        let mut log = Log::with_cap(2);
        let mut previous = log.revision();
        for s in [5, 1, 9, 3, 7] {
            log.insert(t(s), Origin::Main, LogKind::Prompt, "x");
            assert!(log.revision() >= previous);
            previous = log.revision();
        }
    }

    #[test]
    fn log_entry_older_than_all_in_a_full_log_changes_nothing() {
        let mut log = Log::with_cap(2);
        log.insert(t(10), Origin::Main, LogKind::Prompt, "a");
        log.insert(t(20), Origin::Main, LogKind::Prompt, "b");
        let rev = log.revision();
        log.insert(t(1), Origin::Main, LogKind::Prompt, "old");
        assert_eq!(texts(&log), ["a", "b"]);
        assert_eq!(log.revision(), rev);
    }

    #[test]
    fn log_text_always_one_line() {
        let mut log = Log::default();
        log.insert(t(1), Origin::Main, LogKind::Prompt, "a\nb\r\n\tc");
        assert_eq!(texts(&log), ["a b c"]);
    }

    #[test]
    fn log_discard_origin_removes_only_it() {
        let mut log = Log::default();
        log.insert(t(1), Origin::Main, LogKind::Prompt, "p");
        log.insert(t(2), agent(), LogKind::Prompt, "a");
        let rev = log.revision();
        log.discard_origin(&agent());
        assert_eq!(texts(&log), ["p"]);
        assert!(log.revision() > rev);
    }
}
