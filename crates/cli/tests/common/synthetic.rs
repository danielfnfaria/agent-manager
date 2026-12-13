//! Synthetic snapshots: trees built in memory, with no file at all.
//! They serve the degradation tests, which need shapes that the fixtures
//! do not have (36 agents, six levels, mixed states).

use chrono::{DateTime, TimeDelta, Utc};
use monitor::tui::console::Console;
use monitor::tui::layout::{MainSession, Snapshot, View};
use monitor::tui::theme::Theme;
use monitor_domain::{AgentId, AgentMeta, AgentNode, Tokens, Tree};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Live,
    Done,
    Interrupted,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Spec {
    /// Index of the parent in the vector; `None` = child of the main session.
    pub parent: Option<usize>,
    pub state: Status,
    pub description: String,
    pub kind: String,
    pub model: Option<String>,
}

impl Spec {
    pub fn live(parent: Option<usize>, n: usize) -> Self {
        Self {
            parent,
            state: Status::Live,
            description: format!("task {n} example"),
            kind: format!("agent{n}"),
            model: Some("claude-sonnet-4-5".into()),
        }
    }
}

pub fn id(n: usize) -> String {
    format!("s{n:04}")
}

pub fn fixed_now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).expect("valid instant")
}

pub fn snapshot(specs: &[Spec]) -> Snapshot {
    let now = fixed_now();
    let nodes: Vec<AgentNode> = specs
        .iter()
        .enumerate()
        .map(|(n, s)| AgentNode {
            id: AgentId::new(id(n)),
            meta: Some(AgentMeta {
                kind: Some(s.kind.clone()),
                description: Some(s.description.clone()),
                tool_use_id: None,
                depth: None,
                parent: s.parent.map(|p| AgentId::new(id(p))),
                model: s.model.clone(),
                finished: (s.state == Status::Done).then_some(true),
                stopped_by_user: (s.state == Status::Interrupted).then_some(true),
            }),
            meta_mtime: None,
            transcript_mtime: (s.state == Status::Live).then(|| now - TimeDelta::seconds(1)),
        })
        .collect();
    let tree = Tree::build(
        &nodes,
        &HashMap::new(),
        &HashMap::new(),
        now,
        TimeDelta::seconds(300),
    );
    Snapshot {
        session: MainSession {
            id: Some("synthetic-session".into()),
            model: Some("claude-opus-5".into()),
            effort: Some("high".into()),
            advisor: None,
            busy: true,
            ..MainSession::default()
        },
        counts: tree.counts(),
        tree,
        log_entries: Vec::new(),
        tokens: Tokens::ZERO,
        warnings: Vec::new(),
        config_warnings: Vec::new(),
        unrecognized: 0,
        malformed: 0,
        view: View::default(),
        theme: Theme::default(),
        now,
        cpu: None,
        tick: 0,
        graph_height: None,
        session_color: None,
        console: Console::Closed,
    }
}

/// `roots` running agents that are children of the session, each with `children` children.
pub fn fan(roots: usize, children: usize) -> Vec<Spec> {
    let mut v = Vec::new();
    for _ in 0..roots {
        let r = v.len();
        v.push(Spec::live(None, r));
        for _ in 0..children {
            let n = v.len();
            v.push(Spec::live(Some(r), n));
        }
    }
    v
}

/// Chain of `n` running agents, one inside the other.
pub fn chain(n: usize) -> Vec<Spec> {
    (0..n).map(|k| Spec::live(k.checked_sub(1), k)).collect()
}
