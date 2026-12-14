//! End-to-end strictly read-only integration tests for OpenAI Codex CLI support:
//! discovery, auto-discovery, rollout translation, nested subagent tracking
//! (including forked history prefix skipping via `subagent_history_start_ordinal`),
//! `session_index.jsonl` title watching, and `--follow`.

use monitor::auto_discovery;
use monitor::discovery::{
    FollowTracker, Request, SourceChoice, detect_format_of_file, resolve_all_sources,
    resolve_with_root, snapshot_session_ids_sources,
};
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL};
use monitor::polling::POLL_INTERVAL;
use monitor::translation::SourceKind;
use monitor_domain::{AgentId, AgentState, Parent, SessionPlatform};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

static SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-manager-codex-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_jsonl(path: &Path, lines: &[serde_json::Value]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let body = lines
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(path, body).unwrap();
}

#[test]
fn codex_discovery_nested_subagents_tokens_titles_and_read_only() {
    let tmp = TempDir::new("e2e");
    let codex_root = tmp.path().join("codex");
    let project_dir = tmp.path().join("repo");
    fs::create_dir_all(&project_dir).unwrap();
    let project_str = project_dir.to_string_lossy().into_owned();

    let main_id = "01a274d0-215b-7cf2-9953-ab5e51416082";
    let child_id = "01a274d1-2394-7501-9f45-4f5bb7dd5e6f";
    let grandchild_id = "01a274d1-2e7f-79b0-b279-87dd773e32f3";

    let day_dir = codex_root.join("sessions/2026/12/14");
    let main_path = day_dir.join(format!("rollout-2026-12-14T10-48-46-{main_id}.jsonl"));
    let child_path = day_dir.join(format!("rollout-2026-12-14T10-49-52-{child_id}.jsonl"));
    let grandchild_path =
        day_dir.join(format!("rollout-2026-12-14T10-49-55-{grandchild_id}.jsonl"));

    write_jsonl(
        &codex_root.join("session_index.jsonl"),
        &[
            json!({"id": main_id, "thread_name": "Initial", "updated_at": "2026-12-14T13:49:00Z"}),
            json!({"id": main_id, "thread_name": "Codex Agents", "updated_at": "2026-12-14T13:50:00Z"}),
        ],
    );

    write_jsonl(
        &main_path,
        &[
            json!({
                "timestamp": "2026-12-14T13:48:46.834Z",
                "ordinal": 0,
                "type": "session_meta",
                "payload": {
                    "id": main_id,
                    "session_id": main_id,
                    "cwd": project_str,
                    "cli_version": "0.177.4",
                    "source": "cli",
                    "thread_source": "user",
                    "git": {"branch": "feat/codex-support"}
                }
            }),
            json!({
                "timestamp": "2026-12-14T13:49:49.234Z",
                "ordinal": 1,
                "type": "event_msg",
                "payload": {"type": "task_started", "turn_id": "t1"}
            }),
            json!({
                "timestamp": "2026-12-14T13:49:49.252Z",
                "ordinal": 2,
                "type": "turn_context",
                "payload": {"turn_id": "t1", "model": "gpt-6.3-astra", "effort": "high", "cwd": project_str}
            }),
            json!({
                "timestamp": "2026-12-14T13:49:49.255Z",
                "ordinal": 3,
                "type": "event_msg",
                "payload": {
                    "type": "item_completed",
                    "item": {
                        "type": "UserMessage",
                        "content": [{"type": "text", "text": "Map the workspace with nested subagents"}]
                    }
                }
            }),
            json!({
                "timestamp": "2026-12-14T13:49:52.910Z",
                "ordinal": 4,
                "type": "response_item",
                "payload": {
                    "type": "function_call",
                    "name": "spawn_agent",
                    "namespace": "collaboration",
                    "call_id": "call_spawn_mapa",
                    "arguments": "{\"task_name\":\"mapa\",\"message\":\"inspect repository\"}"
                }
            }),
            json!({
                "timestamp": "2026-12-14T13:49:52.914Z",
                "ordinal": 5,
                "type": "token_usage_record",
                "payload": {
                    "model": "gpt-6.3-astra",
                    "response_id": "resp_main_1",
                    "usage": {
                        "input_tokens": 12799,
                        "cached_input_tokens": 9472,
                        "cache_write_input_tokens": 0,
                        "output_tokens": 115,
                        "total_tokens": 12914
                    }
                }
            }),
            json!({
                "timestamp": "2026-12-14T13:49:52.964Z",
                "ordinal": 6,
                "type": "response_item",
                "payload": {
                    "type": "function_call_output",
                    "call_id": "call_spawn_mapa",
                    "output": "{\"task_name\":\"/root/mapa\"}"
                }
            }),
            json!({
                "timestamp": "2026-12-14T13:49:53.100Z",
                "ordinal": 7,
                "type": "response_item",
                "payload": {
                    "type": "function_call",
                    "name": "memory_brief",
                    "namespace": "mcp__agent-memory",
                    "call_id": "call_mem_brief",
                    "arguments": "{}"
                }
            }),
        ],
    );

    // Depth-1 subagent ("Euclid" / "/root/mapa") with forked prefix (ordinals 1..=2)
    // followed by its own turn (completed) and a nested spawn of "/root/mapa/dominio".
    write_jsonl(
        &child_path,
        &[
            json!({
                "timestamp": "2026-12-14T13:49:52.942Z",
                "ordinal": 0,
                "type": "session_meta",
                "payload": {
                    "id": child_id,
                    "session_id": main_id,
                    "parent_thread_id": main_id,
                    "cwd": project_str,
                    "thread_source": "subagent",
                    "agent_nickname": "Euclid",
                    "agent_path": "/root/mapa",
                    "subagent_history_start_ordinal": 3,
                    "source": {
                        "subagent": {
                            "thread_spawn": {
                                "parent_thread_id": main_id,
                                "depth": 1,
                                "agent_path": "/root/mapa",
                                "agent_nickname": "Euclid",
                                "agent_role": null
                            }
                        }
                    }
                }
            }),
            // Forked parent history prefix (must be skipped!).
            json!({
                "timestamp": "2026-12-14T13:48:46.834Z",
                "ordinal": 1,
                "type": "session_meta",
                "payload": {"id": main_id, "session_id": main_id, "source": "cli", "thread_source": "user"}
            }),
            json!({
                "timestamp": "2026-12-14T13:49:52.900Z",
                "ordinal": 2,
                "type": "event_msg",
                "payload": {"type": "turn_aborted", "reason": "interrupted"}
            }),
            // Own history starts at ordinal 3.
            json!({
                "timestamp": "2026-12-14T13:49:53.000Z",
                "ordinal": 3,
                "type": "event_msg",
                "payload": {"type": "task_started", "turn_id": "t_child"}
            }),
            json!({
                "timestamp": "2026-12-14T13:49:53.050Z",
                "ordinal": 4,
                "type": "turn_context",
                "payload": {"turn_id": "t_child", "model": "gpt-6.3-astra", "effort": "low"}
            }),
            json!({
                "timestamp": "2026-12-14T13:49:55.500Z",
                "ordinal": 5,
                "type": "response_item",
                "payload": {
                    "type": "function_call",
                    "name": "spawn_agent",
                    "namespace": "collaboration",
                    "call_id": "call_spawn_dominio",
                    "arguments": "{\"task_name\":\"dominio\"}"
                }
            }),
            json!({
                "timestamp": "2026-12-14T13:49:55.700Z",
                "ordinal": 6,
                "type": "response_item",
                "payload": {
                    "type": "function_call_output",
                    "call_id": "call_spawn_dominio",
                    "output": "{\"task_name\":\"/root/mapa/dominio\"}"
                }
            }),
            json!({
                "timestamp": "2026-12-14T13:49:59.000Z",
                "ordinal": 7,
                "type": "event_msg",
                "payload": {"type": "task_complete", "turn_id": "t_child"}
            }),
        ],
    );

    // Depth-2 subagent ("Zeno" / "/root/mapa/dominio"), currently running!
    write_jsonl(
        &grandchild_path,
        &[
            json!({
                "timestamp": "2026-12-14T13:49:55.731Z",
                "ordinal": 0,
                "type": "session_meta",
                "payload": {
                    "id": grandchild_id,
                    "session_id": main_id,
                    "parent_thread_id": child_id,
                    "cwd": project_str,
                    "thread_source": "subagent",
                    "agent_nickname": "Zeno",
                    "agent_path": "/root/mapa/dominio",
                    "subagent_history_start_ordinal": 2,
                    "source": {
                        "subagent": {
                            "thread_spawn": {
                                "parent_thread_id": child_id,
                                "depth": 2,
                                "agent_path": "/root/mapa/dominio",
                                "agent_nickname": "Zeno",
                                "agent_role": "explorer"
                            }
                        }
                    }
                }
            }),
            json!({
                "timestamp": "2026-12-14T13:49:55.600Z",
                "ordinal": 1,
                "type": "event_msg",
                "payload": {"type": "turn_aborted", "reason": "interrupted"}
            }),
            json!({
                "timestamp": "2026-12-14T13:49:56.000Z",
                "ordinal": 2,
                "type": "event_msg",
                "payload": {"type": "task_started", "turn_id": "t_grand"}
            }),
            json!({
                "timestamp": "2026-12-14T13:49:56.100Z",
                "ordinal": 3,
                "type": "turn_context",
                "payload": {"turn_id": "t_grand", "model": "gpt-6.3-astra"}
            }),
        ],
    );

    // 1. Format detection + discovery ignores subagents and selects main session.
    assert_eq!(detect_format_of_file(&main_path), SourceKind::Codex);
    let req = Request {
        project: Some(project_dir.clone()),
        current_dir: project_dir.clone(),
        ..Request::default()
    };
    let chosen = resolve_with_root(&codex_root, SourceChoice::Auto, &req).unwrap();
    assert_eq!(chosen.source, SourceKind::Codex);
    assert_eq!(chosen.session.as_str(), main_id);

    let via_all = resolve_all_sources(
        None,
        None,
        None,
        Some(&codex_root),
        SourceChoice::Codex,
        &req,
    )
    .unwrap();
    assert_eq!(via_all.session.as_str(), main_id);

    // Snapshot lists only the root session (subagents excluded).
    let snap_ids = snapshot_session_ids_sources(
        None,
        None,
        None,
        Some(&codex_root),
        SourceChoice::Codex,
        &project_dir,
    );
    assert_eq!(snap_ids, vec![main_id.to_owned()]);

    // Auto-discovery finds the Codex session as active.
    let detection = auto_discovery::detect_all_sources(
        None,
        None,
        None,
        Some(&codex_root),
        SourceChoice::Auto,
        &project_dir,
        None,
        SystemTime::now(),
        Duration::from_secs(300),
    )
    .unwrap();
    assert_eq!(detection.chosen.session.as_str(), main_id);
    assert!(detection.active);

    // 2. Observer loads main + nested depth-1 and depth-2 subagents.
    let (_poller, observer) =
        Observer::start_for_session(&chosen, POLL_INTERVAL, STALENESS_INTERVAL, DEFAULT_LOG_CAP)
            .unwrap();
    assert_eq!(observer.state().platform(), Some(SessionPlatform::Codex));
    assert_eq!(observer.session_title(), Some("Codex Agents"));
    assert_eq!(observer.state().model(), Some("gpt-6.3-astra"));
    assert_eq!(observer.state().effort(), Some("high"));
    assert_eq!(observer.state().git_branch(), Some("feat/codex-support"));
    assert_eq!(observer.state().version(), Some("0.177.4"));
    assert_eq!(observer.state().tokens().total(), 12914);
    assert_eq!(observer.state().memory_calls().brief, 1);

    let now = monitor::observer::now();
    let tree = observer.tree(now);
    assert_eq!(tree.len(), 2);

    let euclid = tree.agent(&AgentId::new(child_id)).expect("Euclid child");
    assert_eq!(euclid.parent, Parent::Session);
    assert_eq!(euclid.kind.as_deref(), Some("Euclid"));
    assert_eq!(euclid.description.as_deref(), Some("mapa"));
    assert_eq!(euclid.state, AgentState::Completed);

    let zeno = tree
        .agent(&AgentId::new(grandchild_id))
        .expect("Zeno grandchild");
    assert_eq!(zeno.parent, Parent::Agent(AgentId::new(child_id)));
    assert_eq!(zeno.kind.as_deref(), Some("explorer"));
    assert_eq!(zeno.description.as_deref(), Some("Zeno · dominio"));
    assert_eq!(zeno.state, AgentState::Running);

    // 3. FollowTracker detects a newly created Codex root session and ignores seen ones.
    let now_ms = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut tracker = FollowTracker::new_sources(
        None,
        None,
        None,
        Some(codex_root.clone()),
        SourceChoice::Codex,
        project_dir.clone(),
        &[],
        Some(main_id),
        now_ms,
    );
    assert!(tracker.poll_next_at(now_ms).unwrap().is_none());

    let next_id = "01a274d9-9999-7000-8000-000000000002";
    let next_path = day_dir.join(format!("rollout-2026-12-14T11-05-00-{next_id}.jsonl"));
    let now_rfc3339 = monitor::observer::now().to_rfc3339();
    write_jsonl(
        &next_path,
        &[json!({
            "timestamp": now_rfc3339,
            "ordinal": 0,
            "type": "session_meta",
            "payload": {
                "id": next_id,
                "session_id": next_id,
                "cwd": project_str,
                "source": "cli",
                "thread_source": "user"
            }
        })],
    );
    let followed = tracker
        .poll_next_at(now_ms + 500)
        .unwrap()
        .expect("detected new codex session");
    assert_eq!(followed.session.as_str(), next_id);
    assert_eq!(followed.source, SourceKind::Codex);
}
