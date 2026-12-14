//! Read-only integration tests for `monitor::memory_adoption` across
//! Claude Code, Antigravity CLI, and OpenCode session fixtures.

use libc::{c_char, c_int, c_void};
use monitor::memory_adoption::{
    classify_memory_tool, scan_memory_adoption, scan_memory_adoption_all,
};
use serde_json::json;
use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-monitor-adoption-{label}-{}-{id}",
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

#[repr(C)]
struct Sqlite3 {
    _private: [u8; 0],
}

#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open(filename: *const c_char, pp_db: *mut *mut Sqlite3) -> c_int;
    fn sqlite3_close(db: *mut Sqlite3) -> c_int;
    fn sqlite3_exec(
        db: *mut Sqlite3,
        sql: *const c_char,
        cb: Option<
            unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_char, *mut *mut c_char) -> c_int,
        >,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
}

fn create_opencode_fixture(root: &Path, now_ms: i64) {
    fs::create_dir_all(root).unwrap();
    let db_path = root.join("opencode.db");
    let c_path = CString::new(db_path.to_string_lossy().as_ref()).unwrap();
    let mut db: *mut Sqlite3 = ptr::null_mut();
    assert_eq!(unsafe { sqlite3_open(c_path.as_ptr(), &mut db) }, 0);

    let sql = format!(
        "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, time_updated INTEGER);
         CREATE TABLE part (id TEXT PRIMARY KEY, session_id TEXT, data TEXT);
         INSERT INTO session VALUES ('oc-with-mem', NULL, '/tmp/demo-proj', {now_ms});
         INSERT INTO session VALUES ('oc-no-mem', NULL, '/tmp/demo-proj', {now_ms});
         INSERT INTO part VALUES ('p1', 'oc-with-mem', '{{\"type\":\"tool\",\"tool\":\"agent-memory_memory_brief\"}}');
         INSERT INTO part VALUES ('p2', 'oc-with-mem', '{{\"type\":\"tool\",\"tool\":\"agent-memory_memory_read\"}}');
         INSERT INTO part VALUES ('p3', 'oc-no-mem', '{{\"type\":\"tool\",\"tool\":\"bash\"}}');"
    );
    let c_sql = CString::new(sql).unwrap();
    let rc = unsafe { sqlite3_exec(db, c_sql.as_ptr(), None, ptr::null_mut(), ptr::null_mut()) };
    assert_eq!(rc, 0);
    unsafe {
        let _ = sqlite3_close(db);
    }
}

#[test]
fn classify_memory_tool_handles_bare_and_prefixed_names() {
    assert_eq!(classify_memory_tool("memory_brief"), Some("memory_brief"));
    assert_eq!(
        classify_memory_tool("mcp__agent-memory__memory_search"),
        Some("memory_search")
    );
    assert_eq!(
        classify_memory_tool("agent-memory_memory_read"),
        Some("memory_read")
    );
    assert_eq!(
        classify_memory_tool("agent-memory:memory_write"),
        Some("memory_write")
    );
    assert_eq!(
        classify_memory_tool("agent-memory/memory_handoff"),
        Some("memory_handoff")
    );
    assert_eq!(classify_memory_tool("bash"), None);
    assert_eq!(classify_memory_tool("read_file"), None);
}

#[test]
fn scans_claude_antigravity_and_opencode_read_only() {
    let tmp = TempDir::new("all-platforms");
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;

    // 1. Claude fixture: 2 sessions (1 uses memory_brief + memory_search, 1 does not).
    let claude_root = tmp.path().join("claude");
    let claude_proj = claude_root.join("projects/-tmp-demo-proj");
    fs::create_dir_all(&claude_proj).unwrap();
    let claude_used = [
        json!({
            "type": "assistant",
            "cwd": "/tmp/demo-proj",
            "message": {
                "content": [
                    { "type": "tool_use", "name": "mcp__agent-memory__memory_brief", "input": {} },
                    { "type": "tool_use", "name": "mcp__agent-memory__memory_search", "input": { "query": "wal" } }
                ]
            }
        })
        .to_string(),
    ]
    .join("\n");
    fs::write(claude_proj.join("sess-claude-1.jsonl"), claude_used).unwrap();
    fs::write(
        claude_proj.join("sess-claude-2.jsonl"),
        json!({"type": "user", "cwd": "/tmp/demo-proj", "message": {"content": "hello"}})
            .to_string(),
    )
    .unwrap();

    // 2. Antigravity fixture: 2 sessions (1 uses direct memory_read + call_mcp_tool(memory_write), 1 does not).
    let agy_root = tmp.path().join("agy");
    let conv_1 = "11111111-2222-3333-4444-555555555555";
    let conv_2 = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    fs::create_dir_all(agy_root.join(format!("brain/{conv_1}/.system_generated/logs"))).unwrap();
    fs::create_dir_all(agy_root.join(format!("brain/{conv_2}/.system_generated/logs"))).unwrap();
    fs::write(
        agy_root.join("history.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"workspace": "/tmp/demo-proj", "conversationId": conv_1, "timestamp": now_ms}),
            json!({"workspace": "/tmp/demo-proj", "conversationId": conv_2, "timestamp": now_ms}),
        ),
    )
    .unwrap();
    let agy_transcript_1 = json!({
        "type": "PLANNER_RESPONSE",
        "plannerResponse": {
            "toolCalls": [
                { "name": "memory_read", "argsJson": "{}" },
                { "name": "call_mcp_tool", "argsJson": "{\"tool_name\":\"memory_write\"}" }
            ]
        }
    })
    .to_string();
    fs::write(
        agy_root.join(format!(
            "brain/{conv_1}/.system_generated/logs/transcript.jsonl"
        )),
        agy_transcript_1,
    )
    .unwrap();
    fs::write(
        agy_root.join(format!(
            "brain/{conv_2}/.system_generated/logs/transcript.jsonl"
        )),
        json!({"type": "USER_INPUT", "userInput": {"text": "hi"}}).to_string(),
    )
    .unwrap();

    // 3. OpenCode fixture: 2 sessions (1 uses memory_brief + memory_read, 1 does not).
    let opencode_root = tmp.path().join("opencode");
    create_opencode_fixture(&opencode_root, now_ms);

    let report = scan_memory_adoption(
        Some(&claude_root),
        Some(&agy_root),
        Some(&opencode_root),
        30,
        50,
    );

    assert_eq!(report.sessions_scanned, 6);
    assert_eq!(report.sessions_using_memory, 3);
    assert_eq!(report.adoption_rate_pct, Some(50.0));

    for platform in ["claude", "agy", "opencode"] {
        let p = report
            .by_platform
            .iter()
            .find(|x| x.platform == platform)
            .expect("platform entry");
        assert_eq!(p.sessions_scanned, 2, "{platform}");
        assert_eq!(p.sessions_using_memory, 1, "{platform}");
        assert_eq!(p.adoption_rate_pct, Some(50.0), "{platform}");
        assert_eq!(p.total_memory_calls, 2, "{platform}");
    }

    let claude_sess = report
        .sessions
        .iter()
        .find(|s| s.session_id == "sess-claude-1")
        .unwrap();
    assert!(claude_sess.used_memory);
    assert_eq!(claude_sess.memory_calls.brief, 1);
    assert_eq!(claude_sess.memory_calls.search, 1);
    assert_eq!(claude_sess.workspace.as_deref(), Some("/tmp/demo-proj"));

    let agy_sess = report
        .sessions
        .iter()
        .find(|s| s.session_id == conv_1)
        .unwrap();
    assert!(agy_sess.used_memory);
    assert_eq!(agy_sess.memory_calls.read, 1);
    assert_eq!(agy_sess.memory_calls.write, 1);
    assert_eq!(agy_sess.workspace.as_deref(), Some("/tmp/demo-proj"));
}

#[test]
fn scans_real_antigravity_cli_snake_case_tool_calls_with_json_quoted_args() {
    let tmp = TempDir::new("agy-cli-real");
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;

    let agy_root = tmp.path().join("agy");
    let conv_id = "d5b8ddd4-04bc-49a1-869e-21204a546eb8";
    fs::create_dir_all(agy_root.join(format!("brain/{conv_id}/.system_generated/logs"))).unwrap();
    fs::write(
        agy_root.join("history.jsonl"),
        format!(
            "{}\n",
            json!({"workspace": "/tmp/demo-proj", "conversationId": conv_id, "timestamp": now_ms})
        ),
    )
    .unwrap();

    // Real Antigravity CLI transcript shape: top-level `tool_calls` (snake_case)
    // and JSON-encoded string values inside `args` (e.g. `"\"memory_brief\""`).
    let transcript = [
        json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "tool_calls": [
                {
                    "name": "run_command",
                    "args": { "CommandLine": "\"git status\"" }
                },
                {
                    "name": "call_mcp_tool",
                    "args": {
                        "Arguments": "{}",
                        "ServerName": "\"agent-memory\"",
                        "ToolName": "\"memory_brief\""
                    }
                }
            ]
        })
        .to_string(),
        json!({
            "step_index": 2,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "tool_calls": [
                {
                    "name": "call_mcp_tool",
                    "args": {
                        "Arguments": "{\"query\":\"adoption\"}",
                        "ServerName": "\"agent-memory\"",
                        "ToolName": "\"memory_search\""
                    }
                },
                {
                    "name": "call_mcp_tool",
                    "args": {
                        "Arguments": "{\"action\":\"create\"}",
                        "ServerName": "\"agent-memory\"",
                        "ToolName": "\"memory_handoff\""
                    }
                }
            ]
        })
        .to_string(),
    ]
    .join("\n");

    fs::write(
        agy_root.join(format!(
            "brain/{conv_id}/.system_generated/logs/transcript.jsonl"
        )),
        transcript,
    )
    .unwrap();

    let report = scan_memory_adoption(None, Some(&agy_root), None, 30, 50);
    assert_eq!(report.sessions_scanned, 1);
    assert_eq!(report.sessions_using_memory, 1);
    assert_eq!(report.adoption_rate_pct, Some(100.0));

    let sess = &report.sessions[0];
    assert_eq!(sess.session_id, conv_id);
    assert_eq!(sess.platform, "agy");
    assert!(sess.used_memory);
    assert_eq!(sess.memory_calls.brief, 1);
    assert_eq!(sess.memory_calls.search, 1);
    assert_eq!(sess.memory_calls.handoff, 1);
    assert_eq!(sess.memory_calls.total, 3);
}

#[test]
fn scans_codex_sessions_and_excludes_subagent_rollouts() {
    let tmp = TempDir::new("codex-adoption");
    let codex_root = tmp.path().join("codex");
    let day_dir = codex_root.join("sessions/2026/12/14");
    fs::create_dir_all(&day_dir).unwrap();

    // 1. Root Codex session invoking memory_brief + memory_search.
    let sess_used = [
        json!({
            "timestamp": "2026-12-14T13:48:46.834Z",
            "type": "session_meta",
            "payload": {
                "id": "codex-used-1",
                "session_id": "codex-used-1",
                "cwd": "/tmp/demo-proj",
                "source": "cli",
                "thread_source": "user"
            }
        })
        .to_string(),
        json!({
            "timestamp": "2026-12-14T13:49:00.000Z",
            "type": "response_item",
            "payload": {
                "type": "function_call",
                "name": "memory_brief",
                "namespace": "mcp__agent-memory",
                "call_id": "c1",
                "arguments": "{}"
            }
        })
        .to_string(),
        json!({
            "timestamp": "2026-12-14T13:49:05.000Z",
            "type": "response_item",
            "payload": {
                "type": "function_call",
                "name": "mcp__agent-memory__memory_search",
                "call_id": "c2",
                "arguments": "{\"query\":\"codex\"}"
            }
        })
        .to_string(),
    ]
    .join("\n");
    fs::write(
        day_dir.join("rollout-2026-12-14T10-48-46-codex-used-1.jsonl"),
        sess_used,
    )
    .unwrap();

    // 2. Root Codex session without memory usage.
    let sess_unused = json!({
        "timestamp": "2026-12-14T13:50:00.000Z",
        "type": "session_meta",
        "payload": {
            "id": "codex-unused-2",
            "session_id": "codex-unused-2",
            "cwd": "/tmp/demo-proj",
            "source": "cli",
            "thread_source": "user"
        }
    })
    .to_string();
    fs::write(
        day_dir.join("rollout-2026-12-14T10-50-00-codex-unused-2.jsonl"),
        sess_unused,
    )
    .unwrap();

    // 3. Subagent rollout must be ignored in session adoption counts.
    let subagent = json!({
        "timestamp": "2026-12-14T13:49:10.000Z",
        "type": "session_meta",
        "payload": {
            "id": "codex-sub-3",
            "session_id": "codex-used-1",
            "cwd": "/tmp/demo-proj",
            "thread_source": "subagent"
        }
    })
    .to_string();
    fs::write(
        day_dir.join("rollout-2026-12-14T10-49-10-codex-sub-3.jsonl"),
        subagent,
    )
    .unwrap();

    let report = scan_memory_adoption_all(None, None, None, Some(&codex_root), 30, 50);
    assert_eq!(report.sessions_scanned, 2);
    assert_eq!(report.sessions_using_memory, 1);
    assert_eq!(report.adoption_rate_pct, Some(50.0));

    let codex_summary = report
        .by_platform
        .iter()
        .find(|p| p.platform == "codex")
        .expect("codex platform summary");
    assert_eq!(codex_summary.sessions_scanned, 2);
    assert_eq!(codex_summary.sessions_using_memory, 1);
    assert_eq!(codex_summary.total_memory_calls, 2);

    let used = report
        .sessions
        .iter()
        .find(|s| s.session_id == "codex-used-1")
        .unwrap();
    assert!(used.used_memory);
    assert_eq!(used.memory_calls.brief, 1);
    assert_eq!(used.memory_calls.search, 1);
}
