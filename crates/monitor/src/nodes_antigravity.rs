//! Event-driven subagent discovery for Antigravity CLI (`agy`).
//!
//! Antigravity stores every subagent as a sibling conversation under
//! `<root>/brain/<child-id>/.system_generated/logs/transcript.jsonl`, with no
//! `meta.json` files. Parentage, metadata, and lifecycle state are derived
//! purely from the signals observed in the parent and child transcripts plus
//! each child transcript's `mtime`, without scanning `brain/` on every poll.

use crate::discovery::antigravity_transcript_path;
use crate::nodes::DiscoveredNode;
use crate::translation::antigravity::{AntigravitySignal, is_valid_id};
use chrono::{DateTime, Utc};
use monitor_domain::{AgentId, AgentMeta, AgentNode, Origin, SessionId, ToolUseId};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone)]
struct PendingInvoke {
    tool_use: ToolUseId,
    timestamp: DateTime<Utc>,
    kind: Option<String>,
    description: Option<String>,
    model: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingSwarmAdd {
    tool_use: ToolUseId,
    timestamp: DateTime<Utc>,
    base_name: Option<String>,
    model: Option<String>,
    is_batch: bool,
}

#[derive(Debug, Clone)]
struct TrackedSubagent {
    id: AgentId,
    parent: Option<AgentId>,
    parent_origin: Origin,
    tool_use_id: Option<ToolUseId>,
    kind: Option<String>,
    description: Option<String>,
    swarm_name: Option<String>,
    is_swarm: bool,
    requested_model: Option<String>,
    observed_model: Option<String>,
    spawn_time: DateTime<Utc>,
    turn_closed: bool,
    waiting: bool,
    open_tasks: HashSet<String>,
    interrupted: bool,
    transcript: PathBuf,
}

/// Tracks subagents and swarm workers discovered from Antigravity transcript signals
/// and the read-only `.system_generated/swarm/members.json` roster.
#[derive(Debug)]
pub struct AntigravityTracker {
    /// Equivalent of `~/.gemini/antigravity-cli` (parent of `brain/`).
    root: Option<PathBuf>,
    main_session: Option<SessionId>,
    swarm_members_path: Option<PathBuf>,
    swarm_members_stamp: Option<(Option<SystemTime>, u64)>,
    pending: HashMap<Origin, VecDeque<PendingInvoke>>,
    pending_swarm_adds: HashMap<Origin, VecDeque<PendingSwarmAdd>>,
    children: BTreeMap<AgentId, TrackedSubagent>,
}

impl AntigravityTracker {
    pub fn new(root: Option<PathBuf>) -> Self {
        Self::with_session(root, None)
    }

    pub fn with_session(root: Option<PathBuf>, session: Option<SessionId>) -> Self {
        let swarm_members_path = match (&root, &session) {
            (Some(r), Some(s)) if is_valid_id(s.as_str()) => Some(
                r.join("brain")
                    .join(s.as_str())
                    .join(".system_generated")
                    .join("swarm")
                    .join("members.json"),
            ),
            _ => None,
        };
        Self {
            root,
            main_session: session,
            swarm_members_path,
            swarm_members_stamp: None,
            pending: HashMap::new(),
            pending_swarm_adds: HashMap::new(),
            children: BTreeMap::new(),
        }
    }

    pub fn discard_origin(&mut self, origin: &Origin) {
        self.pending.remove(origin);
        self.pending_swarm_adds.remove(origin);
        match origin {
            Origin::Main => {
                self.children.clear();
                self.pending.clear();
                self.pending_swarm_adds.clear();
                self.swarm_members_stamp = None;
            }
            Origin::Subagent(id) => {
                if let Some(child) = self.children.get_mut(id) {
                    child.observed_model = None;
                    child.turn_closed = false;
                    child.waiting = false;
                    child.open_tasks.clear();
                    child.interrupted = false;
                }
            }
        }
    }

    pub fn apply_signals(&mut self, origin: &Origin, signals: &[AntigravitySignal]) {
        for signal in signals {
            match signal {
                AntigravitySignal::InvokeSubagent {
                    tool_use,
                    timestamp,
                    kind,
                    description,
                    model,
                } => {
                    self.pending
                        .entry(origin.clone())
                        .or_default()
                        .push_back(PendingInvoke {
                            tool_use: tool_use.clone(),
                            timestamp: *timestamp,
                            kind: kind.clone(),
                            description: description.clone(),
                            model: model.clone(),
                        });
                }
                AntigravitySignal::SubagentCreated {
                    child_id,
                    timestamp,
                } => {
                    let invoke = self.pending.get_mut(origin).and_then(VecDeque::pop_front);
                    let Some(root) = &self.root else {
                        continue;
                    };
                    let transcript = antigravity_transcript_path(root, child_id.as_str());
                    let parent = match origin {
                        Origin::Main => None,
                        Origin::Subagent(pid) => Some(pid.clone()),
                    };
                    let entry =
                        self.children
                            .entry(child_id.clone())
                            .or_insert_with(|| TrackedSubagent {
                                id: child_id.clone(),
                                parent: parent.clone(),
                                parent_origin: origin.clone(),
                                tool_use_id: invoke.as_ref().map(|i| i.tool_use.clone()),
                                kind: invoke.as_ref().and_then(|i| i.kind.clone()),
                                description: invoke.as_ref().and_then(|i| i.description.clone()),
                                swarm_name: None,
                                is_swarm: false,
                                requested_model: invoke.as_ref().and_then(|i| i.model.clone()),
                                observed_model: None,
                                spawn_time: invoke
                                    .as_ref()
                                    .map(|i| i.timestamp)
                                    .unwrap_or(*timestamp),
                                turn_closed: false,
                                waiting: false,
                                open_tasks: HashSet::new(),
                                interrupted: false,
                                transcript,
                            });
                    if let Some(inv) = invoke {
                        if entry.tool_use_id.is_none() {
                            entry.tool_use_id = Some(inv.tool_use);
                        }
                        if entry.kind.is_none() {
                            entry.kind = inv.kind;
                        }
                        if entry.description.is_none() {
                            entry.description = inv.description;
                        }
                        if entry.requested_model.is_none() {
                            entry.requested_model = inv.model;
                        }
                    }
                }
                AntigravitySignal::SwarmAddRequested {
                    tool_use,
                    timestamp,
                    name,
                    model,
                    is_batch,
                } => {
                    // If the worker was already discovered from `members.json` before its
                    // parent's transcript was read, backfill the tool_use correlation now.
                    let mut linked_single = false;
                    if let Some(req_name) = name.as_deref() {
                        for child in self.children.values_mut() {
                            if !child.is_swarm
                                || &child.parent_origin != origin
                                || child.tool_use_id.is_some()
                            {
                                continue;
                            }
                            let matches = child.swarm_name.as_deref().is_some_and(|wn| {
                                wn == req_name
                                    || (*is_batch
                                        && wn
                                            .strip_prefix(req_name)
                                            .is_some_and(|rest| rest.starts_with('-')))
                            });
                            if matches {
                                child.tool_use_id = Some(tool_use.clone());
                                child.spawn_time = *timestamp;
                                if child.requested_model.is_none() {
                                    child.requested_model = model.clone();
                                }
                                if !*is_batch {
                                    linked_single = true;
                                    break;
                                }
                            }
                        }
                    }
                    if !linked_single {
                        self.pending_swarm_adds
                            .entry(origin.clone())
                            .or_default()
                            .push_back(PendingSwarmAdd {
                                tool_use: tool_use.clone(),
                                timestamp: *timestamp,
                                base_name: name.clone(),
                                model: model.clone(),
                                is_batch: *is_batch,
                            });
                    }
                }
                AntigravitySignal::SwarmWorkerAdded {
                    child_id,
                    name,
                    model,
                    timestamp,
                } => {
                    let pending = self.take_pending_swarm_add(origin, name.as_deref());
                    let Some(root) = &self.root else {
                        continue;
                    };
                    let transcript = antigravity_transcript_path(root, child_id.as_str());
                    let parent = match origin {
                        Origin::Main => None,
                        Origin::Subagent(pid) => Some(pid.clone()),
                    };
                    let resolved_name = name
                        .clone()
                        .or_else(|| pending.as_ref().and_then(|p| p.base_name.clone()));
                    let resolved_model = model
                        .clone()
                        .or_else(|| pending.as_ref().and_then(|p| p.model.clone()));
                    let entry =
                        self.children
                            .entry(child_id.clone())
                            .or_insert_with(|| TrackedSubagent {
                                id: child_id.clone(),
                                parent: parent.clone(),
                                parent_origin: origin.clone(),
                                tool_use_id: pending.as_ref().map(|p| p.tool_use.clone()),
                                kind: Some("swarm".to_owned()),
                                description: resolved_name.clone(),
                                swarm_name: resolved_name.clone(),
                                is_swarm: true,
                                requested_model: resolved_model.clone(),
                                observed_model: None,
                                spawn_time: pending
                                    .as_ref()
                                    .map(|p| p.timestamp)
                                    .unwrap_or(*timestamp),
                                turn_closed: false,
                                waiting: false,
                                open_tasks: HashSet::new(),
                                interrupted: false,
                                transcript,
                            });
                    entry.is_swarm = true;
                    if entry.kind.is_none() {
                        entry.kind = Some("swarm".to_owned());
                    }
                    if entry.tool_use_id.is_none() {
                        entry.tool_use_id = pending.map(|p| p.tool_use);
                    }
                    if entry.description.is_none() {
                        entry.description = resolved_name.clone();
                    }
                    if entry.swarm_name.is_none() {
                        entry.swarm_name = resolved_name;
                    }
                    if entry.requested_model.is_none() {
                        entry.requested_model = resolved_model;
                    }
                }
                AntigravitySignal::SwarmWorkerKilled { name, child_id } => {
                    self.kill_swarm_worker(name.as_deref(), child_id.as_ref());
                }
                AntigravitySignal::SwarmWorkerModelChanged { name, model } => {
                    for child in self.children.values_mut() {
                        if child.swarm_name.as_deref() == Some(name.as_str()) && !child.interrupted
                        {
                            child.observed_model = Some(model.clone());
                        }
                    }
                }
                AntigravitySignal::SwarmWaiting => {
                    if let Origin::Subagent(id) = origin {
                        if let Some(child) = self.children.get_mut(id) {
                            child.turn_closed = true;
                            child.waiting = true;
                        }
                    }
                }
                AntigravitySignal::SubagentsKilled { child_ids } => {
                    self.interrupt_subtrees(child_ids.clone());
                }
                AntigravitySignal::SubagentsKilledAll => {
                    let direct: Vec<AgentId> = self
                        .children
                        .values()
                        .filter(|c| &c.parent_origin == origin && !c.is_swarm)
                        .map(|c| c.id.clone())
                        .collect();
                    self.interrupt_subtrees(direct);
                }
                AntigravitySignal::TurnOpened => {
                    if let Origin::Subagent(id) = origin {
                        if let Some(child) = self.children.get_mut(id) {
                            child.turn_closed = false;
                            child.waiting = false;
                        }
                    }
                }
                AntigravitySignal::TurnClosed => {
                    if let Origin::Subagent(id) = origin {
                        if let Some(child) = self.children.get_mut(id) {
                            child.turn_closed = true;
                        }
                    }
                }
                AntigravitySignal::BackgroundTaskStarted(task_id) => {
                    if let Origin::Subagent(id) = origin {
                        if let Some(child) = self.children.get_mut(id) {
                            child.open_tasks.insert(task_id.clone());
                            child.turn_closed = false;
                            child.waiting = false;
                        }
                    }
                }
                AntigravitySignal::BackgroundTaskFinished(task_id) => {
                    if let Origin::Subagent(id) = origin {
                        if let Some(child) = self.children.get_mut(id) {
                            child.open_tasks.remove(task_id);
                        }
                    }
                }
                AntigravitySignal::Cancelled => {
                    if let Origin::Subagent(id) = origin {
                        if let Some(child) = self.children.get_mut(id) {
                            child.interrupted = true;
                        }
                    }
                }
                AntigravitySignal::ModelObserved(model) => {
                    if let Origin::Subagent(id) = origin {
                        if let Some(child) = self.children.get_mut(id) {
                            child.observed_model = Some(model.clone());
                        }
                    }
                }
            }
        }
    }

    /// Reconciles the tracker against `<root>/brain/<session>/.system_generated/swarm/members.json`.
    ///
    /// Strictly read-only (`fs::metadata` + `fs::read_to_string`). Uses an `(mtime, len)`
    /// stamp so idle polls and non-swarm sessions incur zero file reads. Only caches the
    /// stamp after valid JSON parses, so a partial mid-write read retries on the next tick.
    pub fn poll_swarm_roster(&mut self) -> bool {
        let Some(path) = self.swarm_members_path.as_ref() else {
            return false;
        };
        let Some(root) = self.root.clone() else {
            return false;
        };
        let Ok(meta) = fs::metadata(path) else {
            self.swarm_members_stamp = None;
            return false;
        };
        let stamp = (meta.modified().ok(), meta.len());
        if self.swarm_members_stamp == Some(stamp) {
            return false;
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return false;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
            return false;
        };
        self.swarm_members_stamp = Some(stamp);

        let Some(members) = parsed.get("members").and_then(Value::as_object) else {
            return false;
        };

        let fallback_spawn_time = stamp
            .0
            .map(DateTime::<Utc>::from)
            .unwrap_or_else(|| DateTime::<Utc>::from(SystemTime::now()));

        // Map every valid non-coordinator member name to its conversation ID so
        // nested `added_by` references resolve regardless of iteration order.
        let mut name_to_id: HashMap<&str, AgentId> = HashMap::new();
        for (name, entry) in members {
            if let Some(conv_id) =
                non_empty_str(entry.get("conversation_id")).filter(|id| is_valid_id(id))
            {
                name_to_id.insert(name.as_str(), AgentId::new(conv_id));
            }
        }

        let mut changed = false;
        for (name, entry) in members {
            let Some(child_id) = name_to_id.get(name.as_str()).cloned() else {
                continue;
            };
            if non_empty_str(entry.get("role")) == Some("coordinator") {
                continue;
            }
            if self
                .main_session
                .as_ref()
                .is_some_and(|main| main.as_str() == child_id.as_str())
            {
                continue;
            }

            let parent = non_empty_str(entry.get("added_by"))
                .filter(|adder| *adder != "coordinator" && *adder != name.as_str())
                .filter(|adder| {
                    members
                        .get(*adder)
                        .and_then(|e| non_empty_str(e.get("role")))
                        != Some("coordinator")
                })
                .and_then(|adder| name_to_id.get(adder))
                .filter(|pid| {
                    pid.as_str() != child_id.as_str()
                        && self
                            .main_session
                            .as_ref()
                            .is_none_or(|main| main.as_str() != pid.as_str())
                })
                .cloned();
            let parent_origin = match &parent {
                Some(pid) => Origin::Subagent(pid.clone()),
                None => Origin::Main,
            };

            let roster_model = non_empty_str(entry.get("applied_model"))
                .or_else(|| non_empty_str(entry.get("model")))
                .or_else(|| non_empty_str(entry.get("desired_model")))
                .map(str::to_owned);

            let killed = entry
                .get("killed")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || non_empty_str(entry.get("phase"))
                    .is_some_and(|p| p.eq_ignore_ascii_case("KILLED"))
                || non_empty_str(entry.get("desired_state"))
                    .is_some_and(|s| s.eq_ignore_ascii_case("KILLED"));

            if !self.children.contains_key(&child_id) {
                let pending = self.take_pending_swarm_add(&parent_origin, Some(name.as_str()));
                let resolved_model =
                    roster_model.or_else(|| pending.as_ref().and_then(|p| p.model.clone()));
                let transcript = antigravity_transcript_path(&root, child_id.as_str());
                self.children.insert(
                    child_id.clone(),
                    TrackedSubagent {
                        id: child_id,
                        parent,
                        parent_origin,
                        tool_use_id: pending.as_ref().map(|p| p.tool_use.clone()),
                        kind: Some("swarm".to_owned()),
                        description: Some(name.clone()),
                        swarm_name: Some(name.clone()),
                        is_swarm: true,
                        requested_model: resolved_model,
                        observed_model: None,
                        spawn_time: pending
                            .as_ref()
                            .map(|p| p.timestamp)
                            .unwrap_or(fallback_spawn_time),
                        turn_closed: false,
                        waiting: false,
                        open_tasks: HashSet::new(),
                        interrupted: killed,
                        transcript,
                    },
                );
                changed = true;
            } else {
                let mut needs_kill = false;
                if let Some(existing) = self.children.get_mut(&child_id) {
                    if !existing.is_swarm {
                        existing.is_swarm = true;
                        changed = true;
                    }
                    if existing.kind.is_none() {
                        existing.kind = Some("swarm".to_owned());
                        changed = true;
                    }
                    if existing.parent.is_none() && parent.is_some() {
                        existing.parent = parent;
                        existing.parent_origin = parent_origin;
                        changed = true;
                    }
                    if existing.swarm_name.is_none() {
                        existing.swarm_name = Some(name.clone());
                        changed = true;
                    }
                    if existing.description.is_none() {
                        existing.description = Some(name.clone());
                        changed = true;
                    }
                    if existing.requested_model.is_none() {
                        if let Some(m) = roster_model {
                            existing.requested_model = Some(m);
                            changed = true;
                        }
                    }
                    if killed && !existing.interrupted {
                        needs_kill = true;
                    }
                }
                if needs_kill {
                    self.kill_swarm_worker(Some(name.as_str()), Some(&child_id));
                    changed = true;
                }
            }
        }

        changed
    }

    fn take_pending_swarm_add(
        &mut self,
        origin: &Origin,
        worker_name: Option<&str>,
    ) -> Option<PendingSwarmAdd> {
        let queue = self.pending_swarm_adds.get_mut(origin)?;
        if let Some(wn) = worker_name {
            if let Some(idx) = queue
                .iter()
                .position(|p| p.base_name.as_deref() == Some(wn))
            {
                return if queue[idx].is_batch {
                    Some(queue[idx].clone())
                } else {
                    queue.remove(idx)
                };
            }
            if let Some(idx) = queue.iter().position(|p| {
                p.is_batch
                    && p.base_name.as_deref().is_some_and(|base| {
                        wn.strip_prefix(base)
                            .is_some_and(|rest| rest.starts_with('-'))
                    })
            }) {
                return Some(queue[idx].clone());
            }
        }
        if let Some(idx) = queue.iter().position(|p| p.base_name.is_none()) {
            return if queue[idx].is_batch {
                Some(queue[idx].clone())
            } else {
                queue.remove(idx)
            };
        }
        None
    }

    /// Permanently marks a killed swarm worker as interrupted (even if it was
    /// parked in `swarm_wait`). Killing a swarm worker does not kill its swarm
    /// helpers, but any non-swarm `invoke_subagent` descendants are interrupted.
    fn kill_swarm_worker(&mut self, name: Option<&str>, child_id: Option<&AgentId>) {
        let targets: Vec<AgentId> = if let Some(id) = child_id {
            if self.children.contains_key(id) {
                vec![id.clone()]
            } else {
                Vec::new()
            }
        } else if let Some(n) = name {
            self.children
                .values()
                .filter(|c| c.swarm_name.as_deref() == Some(n))
                .map(|c| c.id.clone())
                .collect()
        } else {
            Vec::new()
        };

        let mut non_swarm_descendants = Vec::new();
        for id in targets {
            if let Some(child) = self.children.get_mut(&id) {
                child.interrupted = true;
                child.open_tasks.clear();
            }
            non_swarm_descendants.extend(
                self.children
                    .values()
                    .filter(|c| c.parent.as_ref() == Some(&id) && !c.is_swarm)
                    .map(|c| c.id.clone()),
            );
        }
        if !non_swarm_descendants.is_empty() {
            self.interrupt_subtrees(non_swarm_descendants);
        }
    }

    /// Marks every non-completed agent in `roots` and all of their non-completed
    /// descendants as interrupted (Antigravity's `kill` / `kill_all` kills
    /// descendants too, while already-completed agents keep their completed state).
    fn interrupt_subtrees(&mut self, roots: Vec<AgentId>) {
        let mut queue: VecDeque<AgentId> = roots.into_iter().collect();
        let mut visited: HashSet<AgentId> = HashSet::new();
        while let Some(id) = queue.pop_front() {
            if !visited.insert(id.clone()) {
                continue;
            }
            if let Some(child) = self.children.get_mut(&id) {
                let completed = (child.turn_closed && child.open_tasks.is_empty()) || child.waiting;
                if !completed {
                    child.interrupted = true;
                    child.open_tasks.clear();
                }
            }
            let next: Vec<AgentId> = self
                .children
                .values()
                .filter(|c| c.parent.as_ref() == Some(&id) && !c.is_swarm)
                .map(|c| c.id.clone())
                .collect();
            queue.extend(next);
        }
    }

    pub fn discovered(&self) -> Vec<DiscoveredNode> {
        self.children
            .values()
            .map(|child| {
                let transcript_mtime = mtime(&child.transcript);
                // Use spawn_time only as fallback while the child transcript file
                // has not been created on disk yet, so an old spawn never masks
                // staleness once the transcript exists.
                let meta_mtime = if transcript_mtime.is_some() {
                    None
                } else {
                    Some(child.spawn_time)
                };
                let model = child
                    .observed_model
                    .clone()
                    .or_else(|| child.requested_model.clone());
                DiscoveredNode {
                    node: AgentNode {
                        id: child.id.clone(),
                        meta: Some(AgentMeta {
                            kind: child.kind.clone(),
                            description: child.description.clone(),
                            tool_use_id: child.tool_use_id.clone(),
                            depth: None,
                            parent: child.parent.clone(),
                            model,
                            finished: ((child.turn_closed && child.open_tasks.is_empty())
                                || child.waiting)
                                .then_some(true),
                            stopped_by_user: child.interrupted.then_some(true),
                        }),
                        meta_mtime,
                        transcript_mtime,
                    },
                    transcript: child.transcript.clone(),
                }
            })
            .collect()
    }
}

fn mtime(path: &Path) -> Option<DateTime<Utc>> {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .map(DateTime::<Utc>::from)
        .ok()
}

fn non_empty_str(val: Option<&Value>) -> Option<&str> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
