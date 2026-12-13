//! 9.1 to 9.4: derived parentage, presumed parent, ancestor as path and
//! count by state, over the fixtures with `subagents/`.
//! Fixture mutations happen only on a temporary copy.

mod common;

use common::*;
use monitor::nodes::discover_nodes;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor_domain::{AgentId, AgentState, Counts, Parent, Tree};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

const A1: &str = "a0000000000000001";
const A2: &str = "a0000000000000002";
const A3: &str = "a0000000000000003";
const A4: &str = "a0000000000000004";
const A5: &str = "a0000000000000005";

fn id(s: &str) -> AgentId {
    AgentId::new(s)
}

fn tree_of(transcript: &Path) -> Tree {
    let (_, observer) = Observer::start(
        transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    observer.tree(now())
}

fn session_copy(name: &str) -> (TempDir, PathBuf) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, name);
    (tmp, transcript)
}

fn ids_of(v: Vec<&monitor_domain::AgentView>) -> Vec<String> {
    v.into_iter().map(|a| a.id.as_str().to_owned()).collect()
}

/// Puts the agent in a known state, touching only the meta and the mtimes of the copy.
fn by_state(transcript: &Path, agent: &str, state: AgentState) {
    match state {
        AgentState::Completed => {
            rewrite_meta(transcript, agent, |m| m["finished"] = true.into());
            cool_agent(transcript, agent);
        }
        AgentState::Interrupted => {
            rewrite_meta(transcript, agent, |m| m["stoppedByUser"] = true.into());
            cool_agent(transcript, agent);
        }
        AgentState::Unknown | AgentState::Running => {
            rewrite_meta(transcript, agent, |m| {
                m.as_object_mut().expect("object").remove("finished");
            });
            cool_agent(transcript, agent);
            if state == AgentState::Running {
                mtime_ago(&agent_transcript(transcript, agent), 2);
            }
        }
    }
}

// ---------------------------------------------------------------- 9.1

#[test]
fn parentage_session_deep_three_levels() {
    let (_tmp, transcript) = session_copy("session_deep");
    let tree = tree_of(&transcript);
    assert_eq!(tree.len(), 5);

    // From the main session to any agent, going down through the children.
    assert_eq!(ids_of(tree.children(&Parent::Session)), [A1]);
    // Children in creation order (instant of the call): A3 was called before A2, A5 before A4.
    assert_eq!(ids_of(tree.children(&Parent::Agent(id(A1)))), [A3, A2]);
    assert_eq!(ids_of(tree.children(&Parent::Agent(id(A2)))), [A5, A4]);
    assert!(tree.children(&Parent::Agent(id(A3))).is_empty());

    let depth = |a: &str| tree.agent(&id(a)).map(|v| v.depth);
    assert_eq!(
        [depth(A1), depth(A2), depth(A3), depth(A4), depth(A5)],
        [Some(1), Some(2), Some(2), Some(3), Some(3)]
    );
    // The parent of the third-level agent is the agent that spawned it, not the session.
    for (child, parent) in [(A2, A1), (A3, A1), (A4, A2), (A5, A2)] {
        assert_eq!(
            tree.agent(&id(child)).map(|v| &v.parent),
            Some(&Parent::Agent(id(parent))),
            "{child}"
        );
    }
    for a in tree.agents() {
        let path = tree.path_to(&a.id).expect("reachable");
        assert_eq!(path.len() as u32, a.depth, "{}", a.id.as_str());
        assert_eq!(path.last().map(|v| &v.id), Some(&a.id));
        assert!(!a.assumed_parent);
    }
    assert_eq!(ids_of(tree.path_to(&id(A5)).unwrap()), [A1, A2, A5]);
}

#[test]
fn parentage_is_derived_every_round_not_accumulated() {
    let (_tmp, transcript) = session_copy("session_deep");
    let (mut poller, mut observer) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    assert_eq!(
        observer.tree(now()).agent(&id(A3)).map(|v| v.depth),
        Some(2)
    );

    // The meta now says that A3's parent is A2: the tree changes in the next round.
    rewrite_meta(&transcript, A3, |m| m["parentAgentId"] = A2.into());
    observer.update(poller.poll().unwrap());
    let after = observer.tree(now());
    assert_eq!(
        after.agent(&id(A3)).map(|v| (&v.parent, v.depth)),
        Some((&Parent::Agent(id(A2)), 3))
    );
    assert_eq!(ids_of(after.children(&Parent::Agent(id(A1)))), [A2]);

    // And back: nothing was left stuck from the previous state.
    rewrite_meta(&transcript, A3, |m| m["parentAgentId"] = A1.into());
    observer.update(poller.poll().unwrap());
    let back = observer.tree(now());
    assert_eq!(
        back.agent(&id(A3)).map(|v| (&v.parent, v.depth)),
        Some((&Parent::Agent(id(A1)), 2))
    );
}

// ---------------------------------------------------------------- 9.2

/// `session_agent_orphan` carries no `parentAgentId` on agents 1 and 2, but the
/// call that created each one appears in a transcript (the main one and that of
/// agent 1): by the spec's rule the parent is determinable by correlation, so the
/// parentage is NOT presumed. This is the `session_deep` tree.
#[test]
fn presumed_parent_session_agent_orphan_resolves_by_correlation() {
    let (_tmp, transcript) = session_copy("session_agent_orphan");
    let tree = tree_of(&transcript);
    let a1 = tree.agent(&id(A1)).unwrap();
    let a2 = tree.agent(&id(A2)).unwrap();
    assert_eq!(
        (&a1.parent, a1.assumed_parent),
        (&Parent::Session, false),
        "call seen in the main transcript"
    );
    assert_eq!(
        (&a2.parent, a2.assumed_parent),
        (&Parent::Agent(id(A1)), false),
        "call seen in the transcript of agent 1"
    );
    assert!(tree.agents().all(|a| !a.assumed_parent));
}

/// The case of the truly indeterminable parent: without `parentAgentId` and without
/// `toolUseId` in the meta, nothing correlates. Built at test time.
#[test]
fn presumed_parent_orphan_without_tooluseid_is_flagged() {
    let (_tmp, transcript) = session_copy("session_agent_orphan");
    rewrite_meta(&transcript, A2, |m| {
        m.as_object_mut().expect("object").remove("toolUseId");
    });
    let tree = tree_of(&transcript);
    let a2 = tree.agent(&id(A2)).unwrap();
    assert_eq!(
        a2.parent,
        Parent::Session,
        "appears as a child of the main session"
    );
    assert!(
        a2.assumed_parent,
        "marked as presumed, not as a real parent"
    );
    assert_eq!(tree.len(), 5);
    // Whoever has a known parent stays with the flag off.
    let known = tree.agent(&id(A4)).unwrap();
    assert_eq!(known.parent, Parent::Agent(id(A2)));
    assert!(!known.assumed_parent);
}

#[test]
fn presumed_parent_subagent_without_meta_is_a_presumed_child_of_the_session() {
    let (_tmp, transcript) = session_copy("session_subagent_without_meta");
    let tree = tree_of(&transcript);
    let a = tree
        .agent(&id("a1b2c3d4e5f607182"))
        .expect("node from disk");
    assert_eq!(a.parent, Parent::Session);
    assert!(a.assumed_parent);
    assert_eq!(a.depth, 1);
    // With the meta, the call correlates (toolUseId) and the parentage becomes real.
    std::fs::copy(
        fixture("session_basic").join(format!(
            "projects/-Users-dev-proj-demo/{SESSION}/subagents/agent-a1b2c3d4e5f607182.meta.json"
        )),
        agent_meta(&transcript, "a1b2c3d4e5f607182"),
    )
    .unwrap();
    let complete = tree_of(&transcript);
    let a = complete.agent(&id("a1b2c3d4e5f607182")).unwrap();
    assert_eq!((&a.parent, a.assumed_parent), (&Parent::Session, false));
}

#[test]
fn presumed_parent_meta_parent_nonexistent_or_in_a_cycle_is_not_invented() {
    let (_tmp, transcript) = session_copy("session_deep");
    // Ghost parent; and A4 <-> A5 pointing at each other (no toolUseId to correlate).
    rewrite_meta(&transcript, A3, |m| {
        m["parentAgentId"] = "does_not_exist".into();
        m.as_object_mut().expect("object").remove("toolUseId");
    });
    rewrite_meta(&transcript, A4, |m| {
        m["parentAgentId"] = A5.into();
        m.as_object_mut().expect("object").remove("toolUseId");
    });
    rewrite_meta(&transcript, A5, |m| {
        m["parentAgentId"] = A4.into();
        m.as_object_mut().expect("object").remove("toolUseId");
    });
    let tree = tree_of(&transcript);
    for a in [A3, A4, A5] {
        let v = tree.agent(&id(a)).unwrap();
        assert_eq!(
            (&v.parent, v.assumed_parent, v.depth),
            (&Parent::Session, true, 1),
            "{a}"
        );
        assert!(tree.path_to(&id(a)).is_some(), "no loose branch: {a}");
    }
}

// ---------------------------------------------------------------- 9.3

#[test]
fn live_path_session_deep_state_combinations() {
    use AgentState::*;
    type Case = (
        &'static str,
        [(&'static str, AgentState); 5],
        Vec<&'static str>,
    );
    let cases: Vec<Case> = vec![
        (
            "grandparent completed, parent unknown, grandchild running",
            [
                (A1, Completed),
                (A2, Unknown),
                (A3, Completed),
                (A4, Running),
                (A5, Completed),
            ],
            vec![A1, A2],
        ),
        (
            "only the sibling running: the unknown parent is not a path",
            [
                (A1, Completed),
                (A2, Unknown),
                (A3, Running),
                (A4, Completed),
                (A5, Completed),
            ],
            vec![A1],
        ),
        (
            "grandparent interrupted and parent completed down to the live grandchild",
            [
                (A1, Interrupted),
                (A2, Completed),
                (A3, Completed),
                (A4, Completed),
                (A5, Running),
            ],
            vec![A1, A2],
        ),
        (
            "running parent also brings in the grandparent",
            [
                (A1, Completed),
                (A2, Running),
                (A3, Completed),
                (A4, Completed),
                (A5, Completed),
            ],
            vec![A1],
        ),
        (
            "nobody running: no ancestor is a path",
            [
                (A1, Completed),
                (A2, Unknown),
                (A3, Completed),
                (A4, Completed),
                (A5, Interrupted),
            ],
            vec![],
        ),
    ];
    for (name, states, expected) in cases {
        let (_tmp, transcript) = session_copy("session_deep");
        for (agent, state) in states {
            by_state(&transcript, agent, state);
        }
        let tree = tree_of(&transcript);
        for (agent, state) in states {
            assert_eq!(
                tree.agent(&id(agent)).map(|v| v.state),
                Some(state),
                "{name}: {agent}"
            );
        }
        let found: BTreeSet<String> = tree
            .closed_ancestors_on_path()
            .into_iter()
            .map(|a| a.as_str().to_owned())
            .collect();
        let expected: BTreeSet<String> = expected.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(found, expected, "{name}");
        // Running is not confused with a finished ancestor.
        for a in tree.agents() {
            assert_eq!(
                tree.is_path(&a.id),
                expected.contains(a.id.as_str()),
                "{name}: {}",
                a.id.as_str()
            );
            if a.state == Running {
                assert!(!tree.is_path(&a.id), "{name}");
            }
        }
    }
}

#[test]
fn live_path_distinguishes_finished_from_running_on_the_path() {
    use AgentState::*;
    let (_tmp, transcript) = session_copy("session_deep");
    for (agent, state) in [
        (A1, Completed),
        (A2, Running),
        (A3, Completed),
        (A4, Running),
        (A5, Completed),
    ] {
        by_state(&transcript, agent, state);
    }
    let paths = tree_of(&transcript).live_paths();
    assert_eq!(paths.len(), 2);
    let of_a4 = paths.iter().find(|c| c.agent == id(A4)).unwrap();
    assert_eq!(
        of_a4.ancestors,
        vec![(id(A1), Completed), (id(A2), Running)]
    );
    let of_a2 = paths.iter().find(|c| c.agent == id(A2)).unwrap();
    assert_eq!(of_a2.ancestors, vec![(id(A1), Completed)]);
}

// ---------------------------------------------------------------- 9.4

const WITH_AGENTS: [&str; 8] = [
    "session_basic",
    "session_deep",
    "session_agent_orphan",
    "session_agent_stopped",
    "session_agent_unknown",
    "session_subagent_without_meta",
    "session_invalid_json",
    "session_truncated_tail",
];

#[test]
fn count_sum_of_the_counts_equals_the_total_nodes_in_all_fixtures() {
    // (fixture, has `subagents/`) -- the sum is the total of agent-*.jsonl files.
    for name in WITH_AGENTS
        .iter()
        .chain(["session_unknown_type", "session_no_subagents_dir"].iter())
    {
        let (_tmp, transcript) = session_copy(name);
        let files = discover_nodes(&transcript.with_extension(""))
            .unwrap()
            .len();
        let expected = std::fs::read_dir(agents_dir(&transcript))
            .map(|d| {
                d.filter_map(Result::ok)
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl"))
                    .count()
            })
            .unwrap_or(0);
        let c = tree_of(&transcript).counts();
        assert_eq!(files, expected, "{name}");
        assert_eq!(c.total(), expected, "{name}");
    }
}

#[test]
fn count_unknown_never_enters_running() {
    // With no sign of life, every agent without `finished` is unknown.
    for name in WITH_AGENTS {
        let (_tmp, transcript) = session_copy(name);
        for d in discover_nodes(&transcript.with_extension("")).unwrap() {
            let agent = d.node.id.as_str().to_owned();
            if agent_meta(&transcript, &agent).exists() {
                rewrite_meta(&transcript, &agent, |m| {
                    m.as_object_mut().expect("object").remove("finished");
                    m.as_object_mut().expect("object").remove("stoppedByUser");
                });
            }
            cool_agent(&transcript, &agent);
        }
        let c = tree_of(&transcript).counts();
        assert_eq!(c.running, 0, "{name}");
        assert_eq!(c.unknown, c.total(), "{name}");
    }
    // And the exact case of the scenario: an agent without `finished`, cold, next to a hot one.
    let (_tmp, transcript) = session_copy("session_agent_unknown");
    cool_agent(&transcript, A5);
    let c = tree_of(&transcript).counts();
    assert_eq!(
        c,
        Counts {
            running: 0,
            completed: 4,
            interrupted: 0,
            unknown: 1
        }
    );
}
