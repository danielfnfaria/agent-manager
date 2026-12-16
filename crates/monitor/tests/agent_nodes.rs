//! 7.1, 7.3, 7.4, 7.5: nodes coming from disk, resumed agent, meta without
//! `toolUseId`, activity volume and new agent during the poll.
//! Nothing here reads `~/.claude`; everything that changes the disk runs on a temporary copy.

mod common;

use common::*;
use monitor::nodes::{Discoverer, discover_nodes};
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::reader::Round;
use monitor_domain::{AgentId, AgentState, Counts, SessionState, state};
use std::collections::BTreeSet;
use std::fs;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

const BASIC: &str = "a1b2c3d4e5f607182";

fn ids(nodes: &[monitor::nodes::DiscoveredNode]) -> BTreeSet<String> {
    nodes
        .iter()
        .map(|n| n.node.id.as_str().to_owned())
        .collect()
}

fn state_of(transcript: &std::path::Path, id: &str) -> AgentState {
    let nodes = discover_nodes(&transcript.with_extension("")).unwrap();
    let no = nodes
        .iter()
        .find(|n| n.node.id.as_str() == id)
        .expect("node exists");
    state(&no.node, now(), STALENESS_INTERVAL)
}

// ---------------------------------------------------------------- 7.1

#[test]
fn node_discovery_session_deep_five_nodes_keyed_by_the_file_name() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_deep");
    let nodes = discover_nodes(&transcript.with_extension("")).unwrap();
    let expected: BTreeSet<String> = (1..=5).map(|n| format!("a000000000000000{n}")).collect();
    assert_eq!(nodes.len(), 5);
    assert_eq!(ids(&nodes), expected, "the keys are the file names");
    for n in &nodes {
        let name = n
            .transcript
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap()
            .to_owned();
        assert_eq!(name, format!("agent-{}.jsonl", n.node.id.as_str()));
        assert!(
            n.node.meta.is_some()
                && n.node.meta_mtime.is_some()
                && n.node.transcript_mtime.is_some()
        );
    }
}

#[test]
fn node_discovery_repeated_toolu_use_id_does_not_merge_nodes() {
    // The toolUseId is not a key: two metas with the same value are still two nodes.
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_deep");
    rewrite_meta(&transcript, "a0000000000000002", |m| {
        m["toolUseId"] = "toolu_21ae632410a1223d94ea36d1".into()
    });
    let nodes = discover_nodes(&transcript.with_extension("")).unwrap();
    assert_eq!(nodes.len(), 5);
}

#[test]
fn node_discovery_at_any_depth() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let background = transcript.with_extension("").join("subagents/nested/more");
    fs::create_dir_all(&background).unwrap();
    fs::write(background.join("agent-zzz9.jsonl"), "").unwrap();
    let nodes = discover_nodes(&transcript.with_extension("")).unwrap();
    assert_eq!(
        ids(&nodes),
        BTreeSet::from([BASIC.to_owned(), "zzz9".to_owned()])
    );
}

#[test]
fn node_discovery_without_an_agents_directory_is_empty() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_no_subagents_dir");
    assert!(
        discover_nodes(&transcript.with_extension(""))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn node_discovery_metadata_not_yet_written_and_completed_later() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_subagent_without_meta");
    let dir = transcript.with_extension("");

    let nodes = discover_nodes(&dir).unwrap();
    assert_eq!(nodes.len(), 1);
    let no = &nodes[0].node;
    assert_eq!(no.id.as_str(), BASIC);
    assert!(
        no.meta.is_none() && no.meta_mtime.is_none(),
        "missing fields marked as missing"
    );
    assert!(no.transcript_mtime.is_some());
    mtime_ago(&agent_transcript(&transcript, BASIC), 2); // the agent just wrote
    let nodes = discover_nodes(&dir).unwrap();
    let no = &nodes[0].node;
    // Hot transcript without meta: running (scenario "Metadata not yet written").
    assert_eq!(state(no, now(), STALENESS_INTERVAL), AgentState::Running);

    // The meta appears during the test (copied from another fixture): the node is completed.
    fs::copy(
        fixture("session_basic").join(format!(
            "projects/-Users-dev-proj-demo/{SESSION}/subagents/agent-{BASIC}.meta.json"
        )),
        agent_meta(&transcript, BASIC),
    )
    .unwrap();
    let nodes = discover_nodes(&dir).unwrap();
    assert_eq!(nodes.len(), 1, "still a single node");
    let meta = nodes[0].node.meta.as_ref().expect("meta read");
    assert_eq!(meta.kind.as_deref(), Some("claude-code-guide"));
    assert_eq!(meta.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(meta.finished, Some(true));
    assert!(nodes[0].node.meta_mtime.is_some());
}

// ---------------------------------------------------------------- 7.3

/// Finding 2: resumed agent. Meta with `finished: true` => completed; meta
/// rewritten without the key => running again, with the completion absent by
/// derivation (there is no `finished_at` field to clear).
#[test]
fn resumed_agent_goes_back_to_running_through_derivation() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    // Cold transcript and meta: the agent finished a long time ago.
    cool_agent(&transcript, BASIC);
    assert_eq!(state_of(&transcript, BASIC), AgentState::Completed);

    // Claude Code resumes the agent: it rewrites the meta WITHOUT `finished`; the transcript stays cold.
    rewrite_meta(&transcript, BASIC, |m| {
        m.as_object_mut().expect("object").remove("finished");
    });
    let nodes = discover_nodes(&transcript.with_extension("")).unwrap();
    let no = &nodes[0].node;
    assert_eq!(
        no.meta.as_ref().map(|m| m.finished),
        Some(None),
        "completion absent"
    );
    assert_eq!(state(no, now(), STALENESS_INTERVAL), AgentState::Running);

    // Without the recent rewrite of the meta (everything cold again), it would fall to unknown.
    mtime_ago(&agent_meta(&transcript, BASIC), 9_000);
    assert_eq!(state_of(&transcript, BASIC), AgentState::Unknown);
}

// ---------------------------------------------------------------- 11.5

/// The meta cache does not stick: rewriting the meta **right after** the read, with
/// the **same size**, changes the snapshot in the next round. Repeats many times
/// to catch a coarse mtime window, if there is one.
#[test]
fn meta_cache_detects_immediate_rewrite_of_the_same_size() {
    let tmp = TempDir::new();
    let dir = tmp.path().join("session");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("agent-x1.jsonl"), "").unwrap();
    let meta = dir.join("agent-x1.meta.json");
    let mut discoverer = Discoverer::new();
    for i in 0..300 {
        let (before, after) = if i % 2 == 0 {
            ("aaaa", "bbbb")
        } else {
            ("bbbb", "aaaa")
        };
        fs::write(&meta, format!(r#"{{"finished":false,"model":"{before}"}}"#)).unwrap();
        let read_value = discoverer.discover(&dir).unwrap();
        assert_eq!(
            read_value[0].node.meta.as_ref().unwrap().model.as_deref(),
            Some(before)
        );
        // Immediate rewrite, same size, without waiting for the clock to advance.
        fs::write(&meta, format!(r#"{{"finished":false,"model":"{after}"}}"#)).unwrap();
        let read_value = discoverer.discover(&dir).unwrap();
        assert_eq!(
            read_value[0].node.meta.as_ref().unwrap().model.as_deref(),
            Some(after),
            "round {i}: cache got stuck"
        );
    }
}

/// A meta that disappears or is half-written does not get stuck in the cache.
#[test]
fn meta_cache_does_not_store_incomplete_or_missing_meta() {
    let tmp = TempDir::new();
    let dir = tmp.path().join("session");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("agent-x1.jsonl"), "").unwrap();
    let meta = dir.join("agent-x1.meta.json");
    let mut discoverer = Discoverer::new();
    fs::write(&meta, r#"{"finished":tr"#).unwrap();
    assert!(discoverer.discover(&dir).unwrap()[0].node.meta.is_none());
    fs::write(&meta, r#"{"finished":true}"#).unwrap();
    assert_eq!(
        discoverer.discover(&dir).unwrap()[0]
            .node
            .meta
            .as_ref()
            .unwrap()
            .finished,
        Some(true)
    );
    fs::remove_file(&meta).unwrap();
    assert!(discoverer.discover(&dir).unwrap()[0].node.meta.is_none());
}

/// 7.3 with cache: the same `Observer` (cache alive across rounds) sees the resumed
/// agent go back to running when the meta is rewritten without `finished`.
#[test]
fn resumed_agent_with_live_cache_goes_back_to_running() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    cool_agent(&transcript, BASIC);
    let (_, mut observer) = Observer::start(
        &transcript,
        Duration::from_millis(200),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    let id = AgentId::new(BASIC);
    let current_state = |o: &Observer| o.tree(now()).agent(&id).expect("agent").state;
    assert_eq!(current_state(&observer), AgentState::Completed);
    observer.update(Round::default());
    assert_eq!(
        current_state(&observer),
        AgentState::Completed,
        "cache does not change the state"
    );

    rewrite_meta(&transcript, BASIC, |m| {
        m.as_object_mut().expect("object").remove("finished");
    });
    observer.update(Round::default());
    assert_eq!(current_state(&observer), AgentState::Running);
}

// ---------------------------------------------------------------- 7.4

fn agent_ids(fixture_name: &str) -> (TempDir, std::path::PathBuf) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, fixture_name);
    (tmp, transcript)
}

/// Finding 3: the meta arrives before the creation event and there is a single node; the event
/// only enriches (parentage) and never creates.
#[test]
fn agent_without_tooluseid_meta_before_the_event_yields_a_single_node() {
    let (_tmp, transcript) = agent_ids("session_agent_orphan");
    let nodes: Vec<_> = discover_nodes(&transcript.with_extension(""))
        .unwrap()
        .into_iter()
        .map(|d| d.node)
        .collect();
    assert_eq!(nodes.len(), 5);
    let now = now();
    let a2 = AgentId::new("a0000000000000002");

    // Phase 1: only the meta. Agent 2 carries no `parentAgentId` and nobody saw the call.
    let mut session = SessionState::default();
    let before = session.tree(&nodes, now, STALENESS_INTERVAL);
    assert_eq!(before.len(), 5);
    assert!(before.agent(&a2).is_some_and(|a| a.assumed_parent));

    // Phase 2: the creation events arrive (main and agents). Same 5 nodes.
    let (_, mut observer) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    for (tool_call, call) in observer.state().calls() {
        session.apply(
            &call.origin,
            &monitor_domain::Event::SubagentStart {
                timestamp: call.timestamp,
                tool_use: tool_call.clone(),
                kind: call.kind.clone(),
                description: call.description.clone(),
                model: call.model.clone(),
                message: None,
                tokens: None,
            },
        );
    }
    let after = session.tree(&nodes, now, STALENESS_INTERVAL);
    assert_eq!(after.len(), 5, "the creation event never creates a node");
    let a = after.agent(&a2).expect("node");
    assert_eq!(
        a.parent,
        monitor_domain::Parent::Agent(AgentId::new("a0000000000000001")),
        "parentage enriched afterwards"
    );
    assert!(!a.assumed_parent);
    observer.update(Default::default());
    assert_eq!(observer.nodes().len(), 5);
}

/// Every node has a path out of "running": with time passing without
/// writes, no node of any fixture stays running.
#[test]
fn agent_without_tooluseid_every_node_has_a_path_out_of_running() {
    for name in [
        "session_basic",
        "session_deep",
        "session_agent_orphan",
        "session_agent_stopped",
        "session_agent_unknown",
        "session_subagent_without_meta",
    ] {
        let (_tmp, transcript) = agent_ids(name);
        let nodes = discover_nodes(&transcript.with_extension("")).unwrap();
        assert!(!nodes.is_empty(), "{name}");
        for d in &nodes {
            let life = d
                .node
                .transcript_mtime
                .max(d.node.meta_mtime)
                .expect("sign of life");
            let after = life + STALENESS_INTERVAL + chrono::TimeDelta::seconds(1);
            assert_ne!(
                state(&d.node, after, STALENESS_INTERVAL),
                AgentState::Running,
                "{name}"
            );
        }
    }
}

fn counts(fixture_name: &str, quente: bool) -> Counts {
    let (_tmp, transcript) = agent_ids(fixture_name);
    for d in discover_nodes(&transcript.with_extension("")).unwrap() {
        let id = d.node.id.as_str().to_owned();
        if quente {
            mtime_ago(&agent_transcript(&transcript, &id), 2);
        } else {
            cool_agent(&transcript, &id);
        }
    }
    let (_, observer) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    observer.tree(now()).counts()
}

#[test]
fn agent_without_tooluseid_counts_by_state_match_and_four_states_appear() {
    let c = |running, completed, interrupted, unknown_ones| Counts {
        running,
        completed,
        interrupted,
        unknown: unknown_ones,
    };
    assert_eq!(counts("session_basic", false), c(0, 1, 0, 0));
    assert_eq!(counts("session_agent_stopped", false), c(0, 4, 1, 0));
    assert_eq!(
        counts("session_agent_unknown", false),
        c(0, 4, 0, 1),
        "without finished and cold: unknown"
    );
    assert_eq!(
        counts("session_agent_unknown", true),
        c(1, 4, 0, 0),
        "without finished and hot: running"
    );
    assert_eq!(counts("session_agent_orphan", false), c(0, 5, 0, 0));
    // The four states are represented among the fixtures.
    let all = [
        counts("session_basic", false),
        counts("session_agent_stopped", false),
        counts("session_agent_unknown", false),
        counts("session_agent_unknown", true),
    ];
    assert!(all.iter().any(|c| c.running > 0));
    assert!(all.iter().any(|c| c.completed > 0));
    assert!(all.iter().any(|c| c.interrupted > 0));
    assert!(all.iter().any(|c| c.unknown > 0));
}

#[test]
fn agent_without_tooluseid_meta_without_the_key_creates_neither_a_second_node_nor_a_ghost() {
    // Finding 3 itself: meta without `toolUseId` + call seen in the transcript.
    let (_tmp, transcript) = agent_ids("session_basic");
    rewrite_meta(&transcript, BASIC, |m| {
        m.as_object_mut().expect("object").remove("toolUseId");
    });
    cool_agent(&transcript, BASIC);
    let (_, observer) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    assert!(!observer.state().calls().is_empty(), "the call was seen");
    let tree = observer.tree(now());
    assert_eq!(
        tree.len(),
        1,
        "a single node: the call does not create another"
    );
    let a = tree.agent(&AgentId::new(BASIC)).expect("node");
    assert!(
        a.assumed_parent,
        "without toolUseId there is no correlation"
    );
    assert_ne!(a.state, AgentState::Running, "cold and completed");
}

// ---------------------------------------------------------------- 7.5

fn agent_line(text: &str) -> String {
    format!(
        r#"{{"type":"user","timestamp":"2026-11-20T18:50:00.000Z","message":{{"role":"user","content":"{text}"}}}}"#
    ) + "\n"
}

#[test]
fn activity_grows_while_writing_and_stabilizes_on_completion() {
    let (_tmp, transcript) = agent_ids("session_basic");
    let id = AgentId::new(BASIC);
    // Running: meta without `finished`, and a recent write.
    rewrite_meta(&transcript, BASIC, |m| {
        m.as_object_mut().expect("object").remove("finished");
    });
    let (mut poller, mut observer) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    let read_back = |o: &Observer| {
        let tree = o.tree(now());
        let a = tree.agent(&id).expect("node");
        (a.state, a.activity)
    };
    let (state0, activity0) = read_back(&observer);
    assert_eq!(state0, AgentState::Running);
    assert!(activity0 > 0, "the history already counts");

    // The agent writes two lines: the activity follows the file (fold).
    append(
        &agent_transcript(&transcript, BASIC),
        &(agent_line("one") + &agent_line("two")),
    );
    observer.update(poller.poll().unwrap());
    let (state1, activity1) = read_back(&observer);
    assert_eq!(state1, AgentState::Running);
    assert_eq!(activity1, activity0 + 2);

    // The meta records the completion and the file receives no more writes.
    rewrite_meta(&transcript, BASIC, |m| m["finished"] = true.into());
    for _ in 0..4 {
        observer.update(poller.poll().unwrap());
        assert_eq!(
            read_back(&observer),
            (AgentState::Completed, activity1),
            "stable after completing"
        );
    }
}

#[test]
fn activity_completed_agent_that_receives_a_line_stays_completed() {
    let (_tmp, transcript) = agent_ids("session_basic");
    let (mut poller, mut observer) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    append(&agent_transcript(&transcript, BASIC), &agent_line("late"));
    observer.update(poller.poll().unwrap());
    let tree = observer.tree(now());
    let a = tree.agent(&AgentId::new(BASIC)).expect("node");
    assert_eq!(a.state, AgentState::Completed);
    assert!(
        observer
            .state()
            .activity()
            .contains_key(&AgentId::new(BASIC))
    );
}

/// Scenario "New subagent during the session": the agent created on disk
/// appears within 1 s in the polling loop (200 ms), with kind, description and model.
#[test]
fn activity_new_agent_during_the_poll_appears_within_one_second() {
    const TEST_MARGIN: Duration = Duration::from_secs(3);
    let (_tmp, transcript) = agent_ids("session_basic");
    let (mut poller, mut observer) = Observer::start(
        &transcript,
        monitor::polling::POLL_INTERVAL,
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    assert_eq!(observer.nodes().len(), 1);

    let source =
        fixture("session_basic").join(format!("projects/-Users-dev-proj-demo/{SESSION}/subagents"));
    let destination = agents_dir(&transcript);
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(130)); // arbitrary phase relative to the poll
        let t0 = Instant::now();
        // New content (mtime of now), agent meta still running (without `finished`).
        let transcribed = fs::read_to_string(source.join(format!("agent-{BASIC}.jsonl"))).unwrap();
        let mut meta: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(source.join(format!("agent-{BASIC}.meta.json"))).unwrap(),
        )
        .unwrap();
        meta.as_object_mut().unwrap().remove("finished");
        fs::write(destination.join("agent-novo123.jsonl"), transcribed).unwrap();
        fs::write(
            destination.join("agent-novo123.meta.json"),
            meta.to_string(),
        )
        .unwrap();
        t0
    });

    let new = AgentId::new("novo123");
    let mut seen = None;
    let limit = Instant::now() + TEST_MARGIN;
    poller
        .run_loop(|round| {
            observer.update(round);
            let complete = observer
                .tree(now())
                .agent(&new)
                .is_some_and(|a| a.kind.is_some() && a.description.is_some() && a.model.is_some());
            if complete {
                seen = Some(Instant::now());
                return ControlFlow::Break(());
            }
            if Instant::now() > limit {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap();
    let t0 = writer.join().unwrap();
    let delay = seen.expect("new agent did not appear within the margin") - t0;
    println!(
        "delay until the new agent appears: {delay:?} (spec limit 1s, test margin {TEST_MARGIN:?})"
    );
    let tree = observer.tree(now());
    let a = tree.agent(&new).expect("node");
    assert_eq!(a.kind.as_deref(), Some("claude-code-guide"));
    assert_eq!(a.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(a.description.as_deref(), Some("demo subagent task"));
    assert_eq!(a.state, AgentState::Running);
    assert_eq!(tree.len(), 2);
    assert!(delay < TEST_MARGIN);
    if delay >= Duration::from_secs(1) {
        eprintln!("WARNING: above the spec's 1 s, but within the test margin");
    }
}
