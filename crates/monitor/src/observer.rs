//! Session observer: joins the main transcript reader, the discovery of nodes
//! on disk and the `domain` fold (7.1, 7.5, 8.x, 9.x).
//!
//! Nothing here decides state: the state and the tree are **derived** on each
//! query by the `domain`, with the clock entering as a value. What is
//! accumulated (tokens, log, activity) lives in [`SessionState`], labeled by transcript.
//!
//! `Round::restarted` (transcript shrunk or replaced) is handled here: the
//! accumulated state of that transcript is **discarded** before applying the
//! reconstruction, otherwise tokens, log and activity would double.

use crate::discovery::{ChosenSession, antigravity_parts_from_transcript};
use crate::nodes::{Discoverer, session_dir};
use crate::nodes_antigravity::AntigravityTracker;
use crate::nodes_codex::{CodexTitleWatcher, CodexTracker, codex_root_from_transcript};
use crate::opencode::OpenCodeTracker;
use crate::polling::Poller;
use crate::reader::{IncrementalReader, Round};
use crate::translation::antigravity::AntigravityContext;
use crate::translation::codex::CodexContext;
use crate::translation::{FormatTranslator, SourceKind};
use chrono::{DateTime, TimeDelta, Utc};
use monitor_domain::{AgentId, AgentNode, Counts, Origin, SessionId, SessionState, Tree};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

thread_local! {
    // Per thread: the cost test (5.5) asserts on the counter itself.
    static TREE_BUILDS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many trees this thread has built. Goes up once per call to
/// [`Observer::tree`], and **each drawn frame builds one**: the loop
/// (`tui/event_loop.rs`) assembles `Snapshot::from_observer` per frame, which calls
/// `observer.tree(now)`. What does not rebuild is the `layout`: over the
/// same snapshot, changing only the animation tick does not touch the counter (5.5).
pub fn tree_builds() -> u64 {
    TREE_BUILDS.with(std::cell::Cell::get)
}

/// Default staleness interval: five minutes (D6).
pub const STALENESS_INTERVAL: TimeDelta = TimeDelta::seconds(300);
pub use monitor_domain::log::DEFAULT_CAP as DEFAULT_LOG_CAP;

/// The system clock as `DateTime<Utc>`. Only the `app` looks at the clock; the
/// `domain` receives the value (chrono's `clock` feature stays off).
pub fn now() -> DateTime<Utc> {
    DateTime::from(std::time::SystemTime::now())
}

/// Read-only watcher for Antigravity's `annotations/<conversation-id>.pbtxt`,
/// which stores the `/rename` title (`title: "..."`). Checks `(mtime, len)` before
/// reading so idle polling pays zero file reads and never writes anything to disk.
#[derive(Debug)]
struct AnnotationWatcher {
    path: PathBuf,
    last_stamp: Option<(Option<SystemTime>, u64)>,
    title: Option<String>,
}

impl AnnotationWatcher {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            last_stamp: None,
            title: None,
        }
    }

    /// Returns `true` when the resolved `/rename` title changed.
    fn poll(&mut self) -> bool {
        let Ok(meta) = fs::metadata(&self.path) else {
            let changed = self.title.is_some();
            self.last_stamp = None;
            self.title = None;
            return changed;
        };
        let stamp = (meta.modified().ok(), meta.len());
        if self.last_stamp == Some(stamp) {
            return false;
        }
        self.last_stamp = Some(stamp);
        let new_title = fs::read_to_string(&self.path)
            .ok()
            .as_deref()
            .and_then(parse_pbtxt_title);
        if new_title != self.title {
            self.title = new_title;
            true
        } else {
            false
        }
    }
}

/// Parses the top-level `title: "..."` (or `title:"..."`) field from an Antigravity
/// prototext annotation file (`annotations/<conversation-id>.pbtxt`).
///
/// Handles prototext escapes (`\"`, `\\`, `\n`, `\r`, `\t`, 3-digit octal UTF-8 byte
/// sequences like `\303\243`, and `\xHH`), sanitizes control characters to a single
/// trimmed line, and returns `None` if absent, malformed, or empty.
pub fn parse_pbtxt_title(content: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("title") else {
            continue;
        };
        let rest = rest.trim_start_matches([' ', '\t']);
        let Some(rest) = rest.strip_prefix(':') else {
            continue;
        };
        let rest = rest.trim_start_matches([' ', '\t']);
        if !rest.starts_with('"') {
            continue;
        }
        if let Some(decoded) = decode_pbtxt_string_value(rest) {
            let cleaned: String = decoded
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            let final_title = cleaned.trim();
            if !final_title.is_empty() {
                return Some(final_title.to_owned());
            }
        }
    }
    None
}

/// Decodes one or more adjacent double-quoted prototext string literals starting at `s`.
fn decode_pbtxt_string_value(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut out: Vec<u8> = Vec::new();
    let mut saw_string = false;

    while i < bytes.len() {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'"' {
            break;
        }
        saw_string = true;
        i += 1;
        let mut closed = false;
        while i < bytes.len() {
            match bytes[i] {
                b'"' => {
                    i += 1;
                    closed = true;
                    break;
                }
                b'\\' if i + 1 < bytes.len() => {
                    i += 1;
                    match bytes[i] {
                        b'"' => {
                            out.push(b'"');
                            i += 1;
                        }
                        b'\\' => {
                            out.push(b'\\');
                            i += 1;
                        }
                        b'n' | b'r' | b't' => {
                            out.push(b' ');
                            i += 1;
                        }
                        b'0'..=b'7' => {
                            // Up to 3 octal digits representing one UTF-8 byte in prototext.
                            let mut val = u16::from(bytes[i] - b'0');
                            i += 1;
                            for _ in 0..2 {
                                if i < bytes.len() && (b'0'..=b'7').contains(&bytes[i]) {
                                    val = val * 8 + u16::from(bytes[i] - b'0');
                                    i += 1;
                                } else {
                                    break;
                                }
                            }
                            if val <= 0xFF {
                                out.push(val as u8);
                            }
                        }
                        b'x' | b'X' if i + 2 < bytes.len() => {
                            if let Some(v) = std::str::from_utf8(&bytes[i + 1..i + 3])
                                .ok()
                                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                            {
                                out.push(v);
                                i += 3;
                            } else {
                                out.push(bytes[i]);
                                i += 1;
                            }
                        }
                        other => {
                            out.push(other);
                            i += 1;
                        }
                    }
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        if !closed {
            return None;
        }
    }

    saw_string.then(|| String::from_utf8_lossy(&out).into_owned())
}

fn antigravity_annotation_path(transcript: &Path) -> Option<PathBuf> {
    let (root, conv_id) = antigravity_parts_from_transcript(transcript)?;
    Some(
        root.join("annotations")
            .join(format!("{}.pbtxt", conv_id.as_str())),
    )
}

#[derive(Debug)]
enum NodeSource {
    Claude {
        session_dir: PathBuf,
        discoverer: Discoverer,
    },
    Antigravity {
        tracker: AntigravityTracker,
        annotation: Option<AnnotationWatcher>,
    },
    OpenCode(OpenCodeTracker),
    Codex {
        tracker: CodexTracker,
        title_watcher: Option<CodexTitleWatcher>,
    },
}

#[derive(Debug)]
pub struct Observer {
    transcript: PathBuf,
    node_source: NodeSource,
    staleness: TimeDelta,
    state: SessionState,
    readers: BTreeMap<AgentId, IncrementalReader>,
    nodes: Vec<AgentNode>,
    main_mtime: Option<DateTime<Utc>>,
    failures: Vec<String>,
    /// Monotonic counter of what the screen shows (9.2): goes up when a round
    /// brought anything new. It is the loop's "changed" signal (D2).
    revision: u64,
    /// Malformed lines per transcript (the counter lives in the reader).
    malformed: BTreeMap<Option<AgentId>, u64>,
}

impl Observer {
    pub fn new(transcript: impl Into<PathBuf>, staleness: TimeDelta, log_cap: usize) -> Self {
        let transcript = transcript.into();
        Self {
            node_source: NodeSource::Claude {
                session_dir: session_dir(&transcript),
                discoverer: Discoverer::new(),
            },
            transcript,
            staleness,
            state: SessionState::new(log_cap),
            readers: BTreeMap::new(),
            nodes: Vec::new(),
            main_mtime: None,
            failures: Vec::new(),
            revision: 0,
            malformed: BTreeMap::new(),
        }
    }

    pub fn new_for_session(chosen: &ChosenSession, staleness: TimeDelta, log_cap: usize) -> Self {
        match chosen.source {
            SourceKind::Claude => Self::new(&chosen.path, staleness, log_cap),
            SourceKind::Antigravity => {
                let (root, session) = match antigravity_parts_from_transcript(&chosen.path) {
                    Some((r, s)) => (Some(r), Some(s)),
                    None => (None, None),
                };
                let annotation =
                    antigravity_annotation_path(&chosen.path).map(AnnotationWatcher::new);
                Self {
                    transcript: chosen.path.clone(),
                    node_source: NodeSource::Antigravity {
                        tracker: AntigravityTracker::with_session(root, session),
                        annotation,
                    },
                    staleness,
                    state: SessionState::new(log_cap),
                    readers: BTreeMap::new(),
                    nodes: Vec::new(),
                    main_mtime: None,
                    failures: Vec::new(),
                    revision: 0,
                    malformed: BTreeMap::new(),
                }
            }
            SourceKind::OpenCode => Self {
                transcript: chosen.path.clone(),
                node_source: NodeSource::OpenCode(OpenCodeTracker::new(
                    chosen.path.clone(),
                    chosen.session.as_str().to_owned(),
                )),
                staleness,
                state: SessionState::new(log_cap),
                readers: BTreeMap::new(),
                nodes: Vec::new(),
                main_mtime: None,
                failures: Vec::new(),
                revision: 0,
                malformed: BTreeMap::new(),
            },
            SourceKind::Codex => {
                let title_watcher = codex_root_from_transcript(&chosen.path)
                    .map(|root| CodexTitleWatcher::new(&root, chosen.session.as_str()));
                Self {
                    transcript: chosen.path.clone(),
                    node_source: NodeSource::Codex {
                        tracker: CodexTracker::new(chosen.path.clone(), chosen.session.clone()),
                        title_watcher,
                    },
                    staleness,
                    state: SessionState::new(log_cap),
                    readers: BTreeMap::new(),
                    nodes: Vec::new(),
                    main_mtime: None,
                    failures: Vec::new(),
                    revision: 0,
                    malformed: BTreeMap::new(),
                }
            }
        }
    }

    /// Loads the history (main and agents) and returns the poller of the main
    /// transcript, ready for the loop, together with the observer already fed
    /// by the first round.
    pub fn start(
        transcript: impl Into<PathBuf>,
        polling: Duration,
        staleness: TimeDelta,
        log_cap: usize,
    ) -> io::Result<(Poller, Observer)> {
        let transcript = transcript.into();
        let (poller, history) = Poller::start(&transcript, polling)?;
        let mut observer = Observer::new(transcript, staleness, log_cap);
        observer.update(history);
        Ok((poller, observer))
    }

    /// Starts observing a resolved session (Claude Code, Antigravity CLI, or OpenCode).
    pub fn start_for_session(
        chosen: &ChosenSession,
        polling: Duration,
        staleness: TimeDelta,
        log_cap: usize,
    ) -> io::Result<(Poller, Observer)> {
        if chosen.source == SourceKind::OpenCode {
            let (poller, empty) = Poller::start_external(&chosen.path, polling);
            let mut observer = Observer::new_for_session(chosen, staleness, log_cap);
            // Perform initial load synchronously so unreadable/missing DB errors surface immediately.
            if let NodeSource::OpenCode(tracker) = &mut observer.node_source {
                tracker.poll(&mut observer.state)?;
                observer.main_mtime = tracker.main_mtime;
                observer.nodes = tracker.nodes.clone();
                observer.revision += 1;
            }
            let _ = empty;
            return Ok((poller, observer));
        }
        let translator = match chosen.source {
            SourceKind::Claude => FormatTranslator::claude(),
            SourceKind::Antigravity => FormatTranslator::antigravity(AntigravityContext {
                session: Some(chosen.session.clone()),
                directory: chosen.directory.clone(),
                is_subagent: false,
            }),
            SourceKind::Codex => FormatTranslator::codex(CodexContext {
                session: Some(chosen.session.clone()),
                directory: chosen.directory.clone(),
                is_subagent: false,
            }),
            SourceKind::OpenCode => unreachable!(),
        };
        let (poller, history) = Poller::start_with_translator(&chosen.path, polling, translator)?;
        let mut observer = Observer::new_for_session(chosen, staleness, log_cap);
        observer.update(history);
        Ok((poller, observer))
    }

    pub fn state(&self) -> &SessionState {
        &self.state
    }

    /// Effective session title: on Antigravity, the `/rename` annotation file
    /// (`annotations/<conversation-id>.pbtxt`) always takes precedence over
    /// `swarm { action: "title" }` from the transcript. On Claude Code, reads
    /// [`SessionState::session_title`] where explicit `/rename` (`custom-title` /
    /// `agent-name`) always takes precedence over automatic `ai-title`.
    pub fn session_title(&self) -> Option<&str> {
        match &self.node_source {
            NodeSource::Antigravity {
                annotation: Some(watcher),
                ..
            } => {
                if let Some(title) = watcher.title.as_deref() {
                    return Some(title);
                }
            }
            NodeSource::Codex {
                title_watcher: Some(watcher),
                ..
            } => {
                if let Some(title) = watcher.title() {
                    return Some(title);
                }
            }
            _ => {}
        }
        self.state.session_title()
    }

    pub fn nodes(&self) -> &[AgentNode] {
        &self.nodes
    }

    pub fn staleness(&self) -> TimeDelta {
        self.staleness
    }

    /// Malformed lines summed across the observed transcripts.
    pub fn malformed(&self) -> u64 {
        self.malformed.values().sum()
    }

    /// Read failures of the last round (never silenced, never fatal).
    pub fn failures(&self) -> &[String] {
        &self.failures
    }

    /// Tree and states derived now, from the nodes of the last round.
    pub fn tree(&self, now: DateTime<Utc>) -> Tree {
        TREE_BUILDS.with(|c| c.set(c.get() + 1));
        self.state.tree(&self.nodes, now, self.staleness)
    }

    /// Like [`Observer::tree`], without entering the build counter: the time
    /// key runs on every poll and is not a frame's build.
    fn tree_uncounted(&self, now: DateTime<Utc>) -> Tree {
        self.state.tree(&self.nodes, now, self.staleness)
    }

    pub fn busy(&self, now: DateTime<Utc>) -> bool {
        self.state.busy(self.main_mtime, now, self.staleness)
    }

    /// Revision of what the screen shows, monotonic. Goes up when the round
    /// brought events, a read restart, a change in the log (including an
    /// out-of-order insertion with a full log), in the tokens, in the
    /// unrecognized lines, in the nodes discovered on disk or in the read
    /// failures. An empty round does not move it.
    ///
    /// It does not cover what changes **only with time** (an agent that goes
    /// stale without a single new byte): the loop catches that by comparing
    /// [`Observer::time_key`] on every polling tick.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// What changes with the clock and does not go through the revision: the
    /// count of agents per derived state and whether the session is busy. Two
    /// integer comparisons per tick, not a signature of the content (D2).
    pub fn time_key(&self, now: DateTime<Utc>) -> (Counts, bool) {
        (self.tree_uncounted(now).counts(), self.busy(now))
    }

    /// Applies the main transcript's round and polls the agents on disk.
    pub fn update(&mut self, main: Round) {
        self.update_result(Ok(main));
    }

    /// Like [`Observer::update`], but accepting the main transcript's read
    /// failure as **state**: the error becomes a line in [`Observer::failures`],
    /// the last state (log, tokens, tree) stays as it was and the observation
    /// continues. Never returns `Err` and never panics (D9).
    pub fn update_result(&mut self, main: io::Result<Round>) {
        let before = (
            self.state.log().revision(),
            self.state.tokens(),
            self.state.unrecognized(),
            self.malformed(),
        );
        let failures_before = std::mem::take(&mut self.failures);
        let mut changed = self.poll(main);
        changed |= before
            != (
                self.state.log().revision(),
                self.state.tokens(),
                self.state.unrecognized(),
                self.malformed(),
            );
        changed |= failures_before != self.failures;
        if changed {
            self.revision += 1;
        }
    }

    /// The polling itself; returns whether the round brought something that the
    /// before-and-after comparisons do not see (events that only change session fields, nodes).
    fn poll(&mut self, main: io::Result<Round>) -> bool {
        if let NodeSource::OpenCode(tracker) = &mut self.node_source {
            return match tracker.poll(&mut self.state) {
                Ok(changed) => {
                    let mtime_changed = tracker.main_mtime != self.main_mtime;
                    let nodes_changed = tracker.nodes != self.nodes;
                    self.main_mtime = tracker.main_mtime;
                    if nodes_changed {
                        self.nodes = tracker.nodes.clone();
                    }
                    changed || mtime_changed || nodes_changed
                }
                Err(e) => {
                    self.failures.push(loss_reason(&self.transcript, &e));
                    false
                }
            };
        }
        let mut changed = false;
        match main {
            Ok(round) => changed |= self.apply(&Origin::Main, round),
            Err(e) => self.failures.push(loss_reason(&self.transcript, &e)),
        }
        self.main_mtime = fs::metadata(&self.transcript)
            .and_then(|m| m.modified())
            .map(DateTime::<Utc>::from)
            .ok();

        match &mut self.node_source {
            NodeSource::OpenCode(_) => unreachable!(),
            NodeSource::Claude {
                session_dir,
                discoverer,
            } => {
                let discovered = match discoverer.discover(session_dir) {
                    Ok(d) => d,
                    Err(e) => {
                        self.failures
                            .push(format!("{}: {e}", session_dir.display()));
                        return changed;
                    }
                };
                // Agent file that vanished: the node goes away and so does its accumulated state.
                let vanished: Vec<AgentId> = self
                    .readers
                    .keys()
                    .filter(|id| !discovered.iter().any(|d| &d.node.id == *id))
                    .cloned()
                    .collect();
                for id in vanished {
                    self.readers.remove(&id);
                    self.malformed.remove(&Some(id.clone()));
                    self.state.discard_origin(&Origin::Subagent(id));
                    changed = true;
                }
                for found in &discovered {
                    let id = &found.node.id;
                    let reader = self
                        .readers
                        .entry(id.clone())
                        .or_insert_with(|| IncrementalReader::new(&found.transcript));
                    match reader.read_new() {
                        Ok(round) => changed |= self.apply(&Origin::Subagent(id.clone()), round),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => self
                            .failures
                            .push(format!("{}: {e}", found.transcript.display())),
                    }
                }
                let nodes: Vec<AgentNode> = discovered.into_iter().map(|d| d.node).collect();
                changed |= nodes != self.nodes;
                self.nodes = nodes;
            }
            NodeSource::Antigravity { annotation, .. } => {
                if let Some(watcher) = annotation {
                    changed |= watcher.poll();
                }
                changed |= self.poll_antigravity_subagents();
            }
            NodeSource::Codex { title_watcher, .. } => {
                if let Some(watcher) = title_watcher {
                    changed |= watcher.poll();
                }
                changed |= self.poll_codex_subagents();
            }
        }
        changed
    }

    fn poll_codex_subagents(&mut self) -> bool {
        let mut changed = false;
        let discovered = match &mut self.node_source {
            NodeSource::Codex { tracker, .. } => match tracker.discover() {
                Ok(d) => d,
                Err(e) => {
                    self.failures.push(format!("codex subagents: {e}"));
                    return changed;
                }
            },
            _ => return changed,
        };
        let vanished: Vec<AgentId> = self
            .readers
            .keys()
            .filter(|id| !discovered.iter().any(|d| &d.node.id == *id))
            .cloned()
            .collect();
        for id in vanished {
            self.readers.remove(&id);
            self.malformed.remove(&Some(id.clone()));
            self.state.discard_origin(&Origin::Subagent(id.clone()));
            if let NodeSource::Codex { tracker, .. } = &mut self.node_source {
                tracker.discard_origin(&Origin::Subagent(id));
            }
            changed = true;
        }
        for found in &discovered {
            let id = &found.node.id;
            let reader = self.readers.entry(id.clone()).or_insert_with(|| {
                IncrementalReader::with_translator(
                    &found.transcript,
                    FormatTranslator::codex(CodexContext {
                        session: Some(SessionId::new(id.as_str())),
                        directory: None,
                        is_subagent: true,
                    }),
                )
            });
            match reader.read_new() {
                Ok(round) => changed |= self.apply(&Origin::Subagent(id.clone()), round),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => self
                    .failures
                    .push(format!("{}: {e}", found.transcript.display())),
            }
        }
        // Re-discover after applying subagent rounds so newly observed model/turn
        // signals populate `AgentNode.meta` within the same round.
        let final_discovered = match &mut self.node_source {
            NodeSource::Codex { tracker, .. } => tracker.discover().unwrap_or(discovered),
            _ => discovered,
        };
        let nodes: Vec<AgentNode> = final_discovered.into_iter().map(|d| d.node).collect();
        changed |= nodes != self.nodes;
        self.nodes = nodes;
        changed
    }

    fn poll_antigravity_subagents(&mut self) -> bool {
        let mut changed = false;
        if let NodeSource::Antigravity { tracker, .. } = &mut self.node_source {
            changed |= tracker.poll_swarm_roster();
        }
        let mut polled: HashSet<AgentId> = HashSet::new();
        // Fixpoint loop so nested subagents (child -> grandchild -> ...) are
        // discovered and read within the same round.
        for _ in 0..32 {
            let discovered = match &self.node_source {
                NodeSource::Antigravity { tracker, .. } => tracker.discovered(),
                NodeSource::Claude { .. } | NodeSource::OpenCode(_) | NodeSource::Codex { .. } => {
                    return changed;
                }
            };
            let to_read: Vec<_> = discovered
                .into_iter()
                .filter(|d| !polled.contains(&d.node.id))
                .collect();
            if to_read.is_empty() {
                break;
            }
            for found in to_read {
                let id = found.node.id.clone();
                polled.insert(id.clone());
                let reader = self.readers.entry(id.clone()).or_insert_with(|| {
                    IncrementalReader::with_translator(
                        &found.transcript,
                        FormatTranslator::antigravity(AntigravityContext {
                            session: Some(SessionId::new(id.as_str())),
                            directory: None,
                            is_subagent: true,
                        }),
                    )
                });
                match reader.read_new() {
                    Ok(round) => changed |= self.apply(&Origin::Subagent(id), round),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => self
                        .failures
                        .push(format!("{}: {e}", found.transcript.display())),
                }
            }
        }
        let discovered = match &self.node_source {
            NodeSource::Antigravity { tracker, .. } => tracker.discovered(),
            NodeSource::Claude { .. } | NodeSource::OpenCode(_) | NodeSource::Codex { .. } => {
                Vec::new()
            }
        };
        let vanished: Vec<AgentId> = self
            .readers
            .keys()
            .filter(|id| !discovered.iter().any(|d| &d.node.id == *id))
            .cloned()
            .collect();
        for id in vanished {
            self.readers.remove(&id);
            self.malformed.remove(&Some(id.clone()));
            self.state.discard_origin(&Origin::Subagent(id));
            changed = true;
        }
        let nodes: Vec<AgentNode> = discovered.into_iter().map(|d| d.node).collect();
        changed |= nodes != self.nodes;
        self.nodes = nodes;
        changed
    }

    /// Applies the round; returns whether it brought events or restarted the read.
    fn apply(&mut self, origin: &Origin, round: Round) -> bool {
        let brought = round.restarted
            || !round.events.is_empty()
            || !round.signals.is_empty()
            || !round.codex_signals.is_empty();
        if round.restarted {
            self.state.discard_origin(origin);
            match &mut self.node_source {
                NodeSource::Antigravity { tracker, .. } => tracker.discard_origin(origin),
                NodeSource::Codex { tracker, .. } => tracker.discard_origin(origin),
                _ => {}
            }
        }
        for event in &round.events {
            self.state.apply(origin, event);
        }
        match &mut self.node_source {
            NodeSource::Antigravity { tracker, .. } if !round.signals.is_empty() => {
                tracker.apply_signals(origin, &round.signals);
            }
            NodeSource::Codex { tracker, .. } if !round.codex_signals.is_empty() => {
                tracker.apply_signals(origin, &round.codex_signals);
            }
            _ => {}
        }
        self.state.set_unrecognized(origin, round.unrecognized);
        let key = match origin {
            Origin::Main => None,
            Origin::Subagent(id) => Some(id.clone()),
        };
        self.malformed.insert(key, round.malformed);
        brought
    }
}

/// Readable line for the loss of reading the main transcript: the reason in
/// English, the file name and no stack trace (12.1, 12.3).
fn loss_reason(transcript: &std::path::Path, error: &io::Error) -> String {
    let name = transcript
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| transcript.display().to_string());
    let reason = match error.kind() {
        io::ErrorKind::NotFound => "file not found".to_owned(),
        io::ErrorKind::PermissionDenied => "no read permission".to_owned(),
        _ => error.to_string(),
    };
    format!("session unavailable: {name} ({reason})")
}
