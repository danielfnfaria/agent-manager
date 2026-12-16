//! Agent tree and parentage, derived every round (D3, D4).
//!
//! Nothing here is accumulated: the tree is a function of `(nodes coming from
//! disk, calls seen in the transcripts, activity, now)`. A node only exists if
//! it came from disk; the [`Call`] (the subagent creation event) merely
//! **enriches** it.

use crate::agent::{AgentNode, AgentState, Origin};
use crate::ids::{AgentId, ToolUseId};
use crate::state::state;
use chrono::{DateTime, TimeDelta, Utc};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Grace window when comparing an agent's disk mtime against a parent-transcript
/// `SubagentEnd` timestamp. Absorbs sub-second/filesystem flush rounding while
/// letting a resumed subagent (Pitfall #2) return to `Running` as soon as its
/// transcript/meta is modified after the previous completion.
pub const RESOLUTION_TOLERANCE: TimeDelta = TimeDelta::seconds(2);

/// Resolution observed in a parent transcript when a subagent finishes or stops.
///
/// Claude Code does not write `finished: true` to `agent-<id>.meta.json`; the
/// completion signal lives in the parent transcript (`tool_result` with
/// `toolUseResult.agentId` or `<task-notification>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentResolution {
    /// Transcript where the resolution appeared (used by `discard_origin`).
    pub origin: Origin,
    pub timestamp: DateTime<Utc>,
    pub interrupted: bool,
}

/// Parent-transcript subagent resolutions indexed by `ToolUseId` and `AgentId`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolutions {
    by_tool_use: HashMap<ToolUseId, SubagentResolution>,
    by_agent: HashMap<AgentId, SubagentResolution>,
}

impl Resolutions {
    pub fn record(
        &mut self,
        origin: Origin,
        timestamp: DateTime<Utc>,
        tool_use: Option<&ToolUseId>,
        agent: Option<&AgentId>,
        interrupted: bool,
    ) {
        let entry = SubagentResolution {
            origin,
            timestamp,
            interrupted,
        };
        if let Some(id) = tool_use {
            Self::upsert(&mut self.by_tool_use, id, entry.clone());
        }
        if let Some(id) = agent {
            Self::upsert(&mut self.by_agent, id, entry);
        }
    }

    fn upsert<K: Eq + std::hash::Hash + Clone>(
        map: &mut HashMap<K, SubagentResolution>,
        key: &K,
        candidate: SubagentResolution,
    ) {
        let replace = map.get(key).is_none_or(|existing| {
            candidate.timestamp > existing.timestamp
                || (candidate.timestamp == existing.timestamp
                    && (candidate.interrupted || !existing.interrupted))
        });
        if replace {
            map.insert(key.clone(), candidate);
        }
    }

    pub fn discard_origin(&mut self, origin: &Origin) {
        self.by_tool_use.retain(|_, r| &r.origin != origin);
        self.by_agent.retain(|_, r| &r.origin != origin);
    }

    pub fn for_node(&self, node: &AgentNode) -> Option<&SubagentResolution> {
        let by_agent = self.by_agent.get(&node.id);
        let by_tool = node
            .meta
            .as_ref()
            .and_then(|m| m.tool_use_id.as_ref())
            .and_then(|id| self.by_tool_use.get(id));
        match (by_agent, by_tool) {
            (Some(a), Some(b)) => {
                if a.timestamp > b.timestamp
                    || (a.timestamp == b.timestamp && a.interrupted && !b.interrupted)
                {
                    Some(a)
                } else {
                    Some(b)
                }
            }
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

/// What the transcript says about the call that created a subagent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// Transcript where the call appeared: it is the parent by correlation.
    pub origin: Origin,
    pub timestamp: DateTime<Utc>,
    pub kind: Option<String>,
    pub description: Option<String>,
    pub model: Option<String>,
}

/// Parent of an agent: the main session or another agent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Parent {
    Session,
    Agent(AgentId),
}

/// Derived view of an agent. There is no progress field (D10): the
/// "Progress not available" scenario is guaranteed by the type, not by convention.
///
/// Accessing a progress field **does not compile** (`E0609`, nonexistent field;
/// the import is valid, so the failure is not about the path):
///
/// ```compile_fail,E0609
/// use monitor_domain::AgentView;
///
/// fn wants_progress(v: &AgentView) -> f64 {
///     v.progress
/// }
/// ```
///
/// What the view exposes is activity volume and elapsed time (`start`):
///
/// ```
/// use monitor_domain::AgentView;
///
/// fn exposes(v: &AgentView) -> (u64, Option<chrono::DateTime<chrono::Utc>>) {
///     (v.activity, v.start)
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentView {
    pub id: AgentId,
    pub state: AgentState,
    pub kind: Option<String>,
    pub description: Option<String>,
    pub model: Option<String>,
    /// Derived from the tree: a child of the main session has depth 1.
    pub depth: u32,
    pub parent: Parent,
    /// True when the parent **could not be determined**: the agent shows up
    /// as a child of the main session for lack of anything better, not as fact.
    pub assumed_parent: bool,
    /// Instant of the creation call, when it was seen.
    pub start: Option<DateTime<Utc>>,
    /// Events observed in the agent's transcript.
    pub activity: u64,
}

/// Count of agents per state. Unknown never goes into `running`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub running: usize,
    pub completed: usize,
    pub interrupted: usize,
    pub unknown: usize,
}

impl Counts {
    pub fn total(&self) -> usize {
        self.running + self.completed + self.interrupted + self.unknown
    }
}

/// Path from the main session to a running agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePath {
    pub agent: AgentId,
    /// Ancestors from the root to the parent, each with its state: those that
    /// are not running are the closed ancestor that is still a path.
    pub ancestors: Vec<(AgentId, AgentState)>,
}

#[derive(Debug, Clone, Default)]
pub struct Tree {
    agents: BTreeMap<AgentId, AgentView>,
}

impl Tree {
    pub fn build(
        nodes: &[AgentNode],
        calls: &HashMap<ToolUseId, Call>,
        activity: &HashMap<AgentId, u64>,
        now: DateTime<Utc>,
        interval: TimeDelta,
    ) -> Tree {
        Self::build_with_resolutions(
            nodes,
            calls,
            &Resolutions::default(),
            &HashMap::new(),
            activity,
            now,
            interval,
        )
    }

    pub fn build_with_resolutions(
        nodes: &[AgentNode],
        calls: &HashMap<ToolUseId, Call>,
        resolutions: &Resolutions,
        agent_models: &HashMap<AgentId, String>,
        activity: &HashMap<AgentId, u64>,
        now: DateTime<Utc>,
        interval: TimeDelta,
    ) -> Tree {
        let known: HashSet<&AgentId> = nodes.iter().map(|n| &n.id).collect();
        let mut agents = BTreeMap::new();
        for node in nodes {
            let meta = node.meta.as_ref();
            let call = meta
                .and_then(|m| m.tool_use_id.as_ref())
                .and_then(|t| calls.get(t));
            let (parent, assumed_parent) = resolve_parent(node, call, &known);
            let resolved_state = resolve_state(node, resolutions.for_node(node), now, interval);
            let model = resolve_agent_model(
                meta.and_then(|m| m.model.as_deref()),
                agent_models.get(&node.id).map(String::as_str),
                call.and_then(|c| c.model.as_deref()),
            );
            agents.insert(
                node.id.clone(),
                AgentView {
                    id: node.id.clone(),
                    state: resolved_state,
                    kind: meta
                        .and_then(|m| m.kind.clone())
                        .or_else(|| call.and_then(|c| c.kind.clone())),
                    description: meta
                        .and_then(|m| m.description.clone())
                        .or_else(|| call.and_then(|c| c.description.clone())),
                    model,
                    depth: 0,
                    parent,
                    assumed_parent,
                    start: call.map(|c| c.timestamp),
                    activity: activity.get(&node.id).copied().unwrap_or(0),
                },
            );
        }
        let mut tree = Tree { agents };
        tree.break_cycles();
        tree.compute_depths();
        tree
    }

    /// A malformed meta can point two agents at each other. Whoever is in a
    /// cycle becomes an assumed child of the session: nothing is left without a path.
    fn break_cycles(&mut self) {
        let in_cycle: Vec<AgentId> = self
            .agents
            .keys()
            .filter(|id| self.climbs_to_self(id))
            .cloned()
            .collect();
        for id in in_cycle {
            if let Some(a) = self.agents.get_mut(&id) {
                a.parent = Parent::Session;
                a.assumed_parent = true;
            }
        }
    }

    fn climbs_to_self(&self, start: &AgentId) -> bool {
        let mut current = start;
        for _ in 0..=self.agents.len() {
            match self.agents.get(current).map(|a| &a.parent) {
                Some(Parent::Agent(parent)) => {
                    if parent == start {
                        return true;
                    }
                    current = parent;
                }
                _ => return false,
            }
        }
        false
    }

    fn compute_depths(&mut self) {
        let depths: Vec<(AgentId, u32)> = self
            .agents
            .keys()
            .map(|id| (id.clone(), self.ancestors(id).len() as u32 + 1))
            .collect();
        for (id, d) in depths {
            if let Some(a) = self.agents.get_mut(&id) {
                a.depth = d;
            }
        }
    }

    /// Ancestors of `id`, from the parent up to the root (without the main session).
    fn ancestors(&self, id: &AgentId) -> Vec<&AgentId> {
        let mut out = Vec::new();
        let mut current = id;
        while let Some(AgentView {
            parent: Parent::Agent(parent),
            ..
        }) = self.agents.get(current)
        {
            if out.len() > self.agents.len() {
                break; // defense: the cycles have already been broken
            }
            out.push(parent);
            current = parent;
        }
        out
    }

    pub fn len(&self) -> usize {
        self.agents.len()
    }

    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    pub fn agent(&self, id: &AgentId) -> Option<&AgentView> {
        self.agents.get(id)
    }

    /// All agents, in identifier order.
    pub fn agents(&self) -> impl Iterator<Item = &AgentView> {
        self.agents.values()
    }

    /// Direct children, by creation instant and then by identifier.
    pub fn children(&self, parent: &Parent) -> Vec<&AgentView> {
        let mut children: Vec<&AgentView> = self
            .agents
            .values()
            .filter(|a| &a.parent == parent)
            .collect();
        children.sort_by(|a, b| (a.start, &a.id).cmp(&(b.start, &b.id)));
        children
    }

    /// Path from the main session to the agent (root first, the agent itself
    /// last). `None` if the agent does not exist.
    pub fn path_to(&self, id: &AgentId) -> Option<Vec<&AgentView>> {
        let target = self.agents.get(id)?;
        let mut path: Vec<&AgentView> = self
            .ancestors(id)
            .into_iter()
            .filter_map(|a| self.agents.get(a))
            .collect();
        path.reverse();
        path.push(target);
        Some(path)
    }

    pub fn counts(&self) -> Counts {
        let mut c = Counts::default();
        for a in self.agents.values() {
            match a.state {
                AgentState::Running => c.running += 1,
                AgentState::Completed => c.completed += 1,
                AgentState::Interrupted => c.interrupted += 1,
                AgentState::Unknown => c.unknown += 1,
            }
        }
        c
    }

    /// One path per running agent, in identifier order.
    pub fn live_paths(&self) -> Vec<LivePath> {
        self.agents
            .values()
            .filter(|a| a.state == AgentState::Running)
            .map(|a| {
                let mut ancestors: Vec<(AgentId, AgentState)> = self
                    .ancestors(&a.id)
                    .into_iter()
                    .filter_map(|id| self.agents.get(id).map(|v| (id.clone(), v.state)))
                    .collect();
                ancestors.reverse();
                LivePath {
                    agent: a.id.clone(),
                    ancestors,
                }
            })
            .collect()
    }

    /// **Closed** ancestors (completed, interrupted or unknown) that lead to at
    /// least one running agent: they are the path. An ancestor that leads to no
    /// running agent is not in this set.
    pub fn closed_ancestors_on_path(&self) -> BTreeSet<AgentId> {
        self.live_paths()
            .into_iter()
            .flat_map(|c| c.ancestors)
            .filter(|(_, e)| *e != AgentState::Running)
            .map(|(id, _)| id)
            .collect()
    }

    pub fn is_path(&self, id: &AgentId) -> bool {
        self.closed_ancestors_on_path().contains(id)
    }
}

/// Bare spawn aliases (e.g. Claude Code `Agent(model: "opus")`) carry only the
/// family name, not the resolved API version.
fn is_model_alias(model: &str) -> bool {
    matches!(
        model.trim().to_ascii_lowercase().as_str(),
        "opus" | "sonnet" | "haiku" | "inherit" | "default"
    )
}

/// Resolves an agent's model preferring concrete resolved identifiers over bare
/// spawn aliases:
/// 1. Concrete (non-alias) `meta.model` (preserves Antigravity `SwarmModelSwitch`
///    and concrete `meta.json` models)
/// 2. Model observed directly in the subagent's own transcript (`agent-<id>.jsonl`)
/// 3. Alias `meta.model` (before the subagent emits its first assistant turn)
/// 4. Creation `call.model` (`Agent` tool input)
fn clean_model(m: Option<&str>) -> Option<&str> {
    m.map(str::trim)
        .filter(|s| !(s.is_empty() || s.starts_with('<') && s.ends_with('>')))
}

fn resolve_agent_model(
    meta_model: Option<&str>,
    observed_model: Option<&str>,
    call_model: Option<&str>,
) -> Option<String> {
    let meta = clean_model(meta_model);
    let observed = clean_model(observed_model);
    let call = clean_model(call_model);
    if let Some(m) = meta.filter(|m| !is_model_alias(m)) {
        return Some(m.to_owned());
    }
    if let Some(m) = observed {
        return Some(m.to_owned());
    }
    meta.or(call).map(str::to_owned)
}

/// Agent state combining disk observations (`meta` flags and file mtimes) with
/// any parent-transcript resolution (`SubagentEnd`).
///
/// Precedence:
/// 1. `meta.stopped_by_user == Some(true)` => `Interrupted`
/// 2. `meta.finished == Some(true)` => `Completed`
/// 3. Parent-transcript `SubagentResolution`, unless disk activity (`max(transcript_mtime, meta_mtime)`)
///    is newer than `resolution.timestamp + RESOLUTION_TOLERANCE` (Pitfall #2: resumed agent
///    returns to `Running`).
/// 4. Fallback to [`crate::state::state`] (mtime hot => `Running`, cold/missing => `Unknown`).
fn resolve_state(
    node: &AgentNode,
    resolution: Option<&SubagentResolution>,
    now: DateTime<Utc>,
    interval: TimeDelta,
) -> AgentState {
    let meta = node.meta.as_ref();
    if meta.and_then(|m| m.stopped_by_user) == Some(true) {
        return AgentState::Interrupted;
    }
    if meta.and_then(|m| m.finished) == Some(true) {
        return AgentState::Completed;
    }
    if let Some(res) = resolution {
        let last_life = node.transcript_mtime.max(node.meta_mtime);
        let superseded_by_resume =
            last_life.is_some_and(|life| life > res.timestamp + RESOLUTION_TOLERANCE);
        if !superseded_by_resume {
            return if res.interrupted {
                AgentState::Interrupted
            } else {
                AgentState::Completed
            };
        }
    }
    state(node, now, interval)
}

/// Parent from the meta; otherwise, from the correlation with the call; otherwise, assumed.
fn resolve_parent(
    node: &AgentNode,
    call: Option<&Call>,
    known: &HashSet<&AgentId>,
) -> (Parent, bool) {
    let existing = |id: &AgentId| id != &node.id && known.contains(id);
    if let Some(parent) = node
        .meta
        .as_ref()
        .and_then(|m| m.parent.as_ref())
        .filter(|p| existing(p))
    {
        return (Parent::Agent(parent.clone()), false);
    }
    match call.map(|c| &c.origin) {
        Some(Origin::Main) => (Parent::Session, false),
        Some(Origin::Subagent(id)) if existing(id) => (Parent::Agent(id.clone()), false),
        _ => (Parent::Session, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentMeta;
    use chrono::TimeZone;

    const INTERVAL: TimeDelta = TimeDelta::seconds(300);

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0)
            .single()
            .expect("valid date")
    }

    fn id(s: &str) -> AgentId {
        AgentId::new(s)
    }

    /// Node with meta; `finished: true` => completed, `false` => alive/unknown
    /// depending on the mtime (`alive`).
    fn node(
        name: &str,
        parent: Option<&str>,
        tool: Option<&str>,
        finished: bool,
        alive: bool,
    ) -> AgentNode {
        let mtime = Some(now() - TimeDelta::seconds(if alive { 5 } else { 9_000 }));
        AgentNode {
            id: id(name),
            meta: Some(AgentMeta {
                kind: Some("general".into()),
                description: None,
                tool_use_id: tool.map(ToolUseId::new),
                depth: None,
                parent: parent.map(AgentId::new),
                model: None,
                finished: finished.then_some(true),
                stopped_by_user: None,
            }),
            meta_mtime: mtime,
            transcript_mtime: mtime,
        }
    }

    fn call(origin: Origin) -> Call {
        Call {
            origin,
            timestamp: now(),
            kind: None,
            description: None,
            model: None,
        }
    }

    fn build(nodes: &[AgentNode], calls: &HashMap<ToolUseId, Call>) -> Tree {
        Tree::build(nodes, calls, &HashMap::new(), now(), INTERVAL)
    }

    /// grandparent(1) -> parent(2) -> grandchild(4); 3 is a sibling of 2.
    fn three_levels(states: [(bool, bool); 4]) -> Vec<AgentNode> {
        let [(c1, v1), (c2, v2), (c3, v3), (c4, v4)] = states;
        vec![
            node("1", None, Some("t1"), c1, v1),
            node("2", Some("1"), Some("t2"), c2, v2),
            node("3", Some("1"), Some("t3"), c3, v3),
            node("4", Some("2"), Some("t4"), c4, v4),
        ]
    }

    fn main_calls() -> HashMap<ToolUseId, Call> {
        HashMap::from([(ToolUseId::new("t1"), call(Origin::Main))])
    }

    /// "Progress not available" scenario: the view exposes activity volume and
    /// start (elapsed time = now - start) and no completion fraction.
    /// The destructuring is **exhaustive** (no `..`): a new field, of progress
    /// or anything else, breaks the compilation here and forces a new decision.
    #[test]
    fn view_exposes_activity_and_elapsed_time_and_no_progress() {
        let nodes = vec![node("1", None, Some("t1"), false, true)];
        let mut calls = main_calls();
        calls.insert(
            ToolUseId::new("t1"),
            Call {
                timestamp: now() - TimeDelta::seconds(42),
                ..call(Origin::Main)
            },
        );
        let activity = HashMap::from([(id("1"), 7u64)]);
        let tree = Tree::build(&nodes, &calls, &activity, now(), INTERVAL);
        let AgentView {
            id: _,
            state: _,
            kind: _,
            description: _,
            model: _,
            depth: _,
            parent: _,
            assumed_parent: _,
            start,
            activity,
        } = tree.agent(&id("1")).expect("exists").clone();
        assert_eq!(activity, 7, "activity volume");
        assert_eq!(
            now() - start.expect("start seen"),
            TimeDelta::seconds(42),
            "elapsed time"
        );
    }

    #[test]
    fn parentage_three_levels_and_session_path() {
        let nodes = three_levels([(true, false); 4]);
        let tree = build(&nodes, &main_calls());
        let ids = |v: Vec<&AgentView>| {
            v.into_iter()
                .map(|a| a.id.as_str().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(tree.children(&Parent::Session)), ["1"]);
        assert_eq!(ids(tree.children(&Parent::Agent(id("1")))), ["2", "3"]);
        assert_eq!(ids(tree.children(&Parent::Agent(id("2")))), ["4"]);
        assert!(tree.children(&Parent::Agent(id("4"))).is_empty());
        let depth = |s: &str| tree.agent(&id(s)).map(|a| a.depth);
        assert_eq!(
            [depth("1"), depth("2"), depth("3"), depth("4")],
            [Some(1), Some(2), Some(2), Some(3)]
        );
        assert_eq!(
            ids(tree.path_to(&id("4")).expect("exists")),
            ["1", "2", "4"]
        );
        assert_eq!(
            tree.agent(&id("4")).map(|a| &a.parent),
            Some(&Parent::Agent(id("2")))
        );
    }

    #[test]
    fn parentage_falls_back_to_correlation_when_the_meta_has_no_parent() {
        let nodes = vec![
            node("1", None, Some("t1"), true, false),
            node("2", None, Some("t2"), true, false),
        ];
        let mut calls = main_calls();
        calls.insert(ToolUseId::new("t2"), call(Origin::Subagent(id("1"))));
        let tree = build(&nodes, &calls);
        let a2 = tree.agent(&id("2")).expect("exists");
        assert_eq!(
            (&a2.parent, a2.assumed_parent),
            (&Parent::Agent(id("1")), false)
        );
        let a1 = tree.agent(&id("1")).expect("exists");
        assert_eq!((&a1.parent, a1.assumed_parent), (&Parent::Session, false));
    }

    #[test]
    fn parentage_assumed_parent_is_flagged() {
        // No toolUseId (nothing to correlate), no parent in the meta, ghost parent and cycle.
        let nodes = vec![
            node("no_tool", None, None, true, false),
            node("ghost", Some("does_not_exist"), None, true, false),
            node("c1", Some("c2"), None, true, false),
            node("c2", Some("c1"), None, true, false),
            node("self_loop", Some("self_loop"), None, true, false),
        ];
        let tree = build(&nodes, &HashMap::new());
        for a in tree.agents() {
            assert_eq!(a.parent, Parent::Session, "{}", a.id.as_str());
            assert!(a.assumed_parent, "{}", a.id.as_str());
            assert_eq!(a.depth, 1);
        }
    }

    #[test]
    fn parentage_call_from_unknown_origin_is_assumed() {
        let nodes = vec![node("1", None, Some("t1"), true, false)];
        let calls = HashMap::from([(ToolUseId::new("t1"), call(Origin::Subagent(id("gone"))))]);
        let a = build(&nodes, &calls);
        assert!(a.agent(&id("1")).is_some_and(|a| a.assumed_parent));
    }

    #[test]
    fn live_path_table() {
        use AgentState::*;
        // (name, states of the 4 nodes (finished, alive), expected closed ancestors, is path of 1/2/3)
        type Case = (&'static str, [(bool, bool); 4], Vec<&'static str>);
        let cases: Vec<Case> = vec![
            // grandparent completed, parent unknown (no finished, cold), grandchild running
            (
                "grandparent completed, parent unknown, grandchild alive",
                [(true, false), (false, false), (true, false), (false, true)],
                vec!["1", "2"],
            ),
            ("all alive: none closed", [(false, true); 4], vec![]),
            (
                "grandchild completed: nobody is a path",
                [(true, false); 4],
                vec![],
            ),
            (
                "only the sibling alive: only the grandparent is a path",
                [(true, false), (true, false), (false, true), (true, false)],
                vec!["1"],
            ),
            (
                "parent alive: the grandparent is a path to it, the completed grandchild is not",
                [(true, false), (false, true), (true, false), (true, false)],
                vec!["1"],
            ),
        ];
        for (name, states, expected) in cases {
            let tree = build(&three_levels(states), &main_calls());
            let found: Vec<String> = tree
                .closed_ancestors_on_path()
                .into_iter()
                .map(|a| a.as_str().to_owned())
                .collect();
            assert_eq!(found, expected, "{name}");
            for a in tree.agents() {
                assert_eq!(
                    tree.is_path(&a.id),
                    expected.contains(&a.id.as_str()),
                    "{name}: {}",
                    a.id.as_str()
                );
                if a.state == Running {
                    assert!(!tree.is_path(&a.id), "running is not 'closed on the path'");
                }
            }
        }
        // Tells closed apart from running within the path.
        let tree = build(
            &three_levels([(true, false), (false, true), (true, false), (false, true)]),
            &main_calls(),
        );
        let paths = tree.live_paths();
        let grandchild_path = paths
            .iter()
            .find(|c| c.agent == id("4"))
            .expect("grandchild alive");
        assert_eq!(
            grandchild_path.ancestors,
            vec![(id("1"), Completed), (id("2"), Running)]
        );
    }

    #[test]
    fn counts_per_state_add_up_to_the_total_and_unknown_is_not_running() {
        let mut nodes =
            three_levels([(true, false), (false, true), (false, false), (false, false)]);
        if let Some(m) = nodes[3].meta.as_mut() {
            m.stopped_by_user = Some(true);
        }
        let c = build(&nodes, &main_calls()).counts();
        assert_eq!(
            c,
            Counts {
                running: 1,
                completed: 1,
                interrupted: 1,
                unknown: 1
            }
        );
        assert_eq!(c.total(), nodes.len());
    }

    #[test]
    fn call_only_enriches_never_creates_a_node() {
        let nodes = vec![node("1", None, Some("t1"), true, false)];
        let mut calls = main_calls();
        calls.insert(ToolUseId::new("fantasma"), call(Origin::Main));
        assert_eq!(build(&nodes, &calls).len(), 1);
        assert_eq!(build(&nodes, &HashMap::new()).len(), 1);
    }
}
