//! Integration tests covering multi-turn session checkpoints, SQLite schema
//! migration, `memory_sessions` (project/workspace/all/agent filters),
//! `memory_session_read` (by session_id, latest, max_chars budget, read-only
//! transcript fallback for Claude/Antigravity/OpenCode), `memory_search` with
//! `include_sessions`, `memory_brief` session_id/turn_count metadata, and
//! comprehensive secret redaction.

use memory::{
    InstallAgent, Kind, MAX_SESSION_TURNS, MEMORY_ROUTING_INSTRUCTIONS, McpServerConfig,
    MemoryStore, Scope, SessionCheckpoint, SessionReadOptions, SessionScope, SessionTurn,
    TranscriptRoots, WritePageInput, parse_checkpoint_markdown, read_session_checkpoint,
    redact_sensitive, render_checkpoint_markdown, resolve_project_id, run_hook_capture,
    run_hook_prompt, run_hook_tool_use, run_stdio, write_checkpoint,
};
use serde_json::{Value, json};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-manager-sessions-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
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

fn init_fake_git_repo(dir: &Path, remote_url: &str) {
    fs::create_dir_all(dir.join(".git")).expect("create .git");
    fs::write(
        dir.join(".git/config"),
        format!("[remote \"origin\"]\n\turl = {remote_url}\n"),
    )
    .expect("write git config");
    fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").expect("write HEAD");
}

fn run_mcp_session(cfg: McpServerConfig, requests: &[Value]) -> Vec<Value> {
    let mut input = String::new();
    for req in requests {
        input.push_str(&serde_json::to_string(req).unwrap());
        input.push('\n');
    }
    let mut output = Vec::new();
    run_stdio(cfg, Cursor::new(input.as_bytes()), &mut output).expect("run_stdio");
    let text = String::from_utf8(output).expect("utf-8 responses");
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("valid json response line"))
        .collect()
}

#[test]
fn secret_redaction_covers_webhooks_query_params_auth_and_keys() {
    let logic_app = "POST https://prod-21.eastus.logic.azure.com:443/workflows/abcdef1234567890abcdef/triggers/manual/paths/invoke?api-version=2016-06-01&sp=%2Ftriggers%2Fmanual%2Frun&sv=1.0&sig=SuperSecretSignatureValue_987654321";
    let clean_la = redact_sensitive(logic_app);
    assert!(!clean_la.contains("abcdef1234567890abcdef"), "{clean_la}");
    assert!(
        !clean_la.contains("SuperSecretSignatureValue"),
        "{clean_la}"
    );
    assert!(clean_la.contains("api-version=2016-06-01"), "{clean_la}");
    assert!(clean_la.contains("sig=[REDACTED]"), "{clean_la}");

    let power_platform = "https://env99.environment.api.powerplatform.com:443/powerautomate/automations/direct/workflows/deadbeefcafebabe1234/triggers/manual/paths/invoke?api-version=1&sig=PowerAutomateSecretSig777";
    let clean_pp = redact_sensitive(power_platform);
    assert!(!clean_pp.contains("deadbeefcafebabe1234"), "{clean_pp}");
    assert!(
        !clean_pp.contains("PowerAutomateSecretSig777"),
        "{clean_pp}"
    );
    assert!(clean_pp.contains("sig=[REDACTED]"), "{clean_pp}");

    let teams = "https://contoso.webhook.office.com/webhookb2/1111-2222@3333-4444/IncomingWebhook/secretHashValue999/5555-6666";
    let clean_teams = redact_sensitive(teams);
    assert!(!clean_teams.contains("secretHashValue999"), "{clean_teams}");
    assert!(
        clean_teams.contains("webhookb2/[REDACTED]"),
        "{clean_teams}"
    );

    let slack = "https://hooks.slack.com/services/T01234567/B89ABCDEF/SecretSlackWebhookToken123";
    let clean_slack = redact_sensitive(slack);
    assert!(
        !clean_slack.contains("SecretSlackWebhookToken123"),
        "{clean_slack}"
    );
    assert!(
        clean_slack.contains("hooks.slack.com/services/[REDACTED]"),
        "{clean_slack}"
    );

    let query_url = "https://api.example.com/v1/items?page=2&token=tok_secret_999&api_key=ak_live_888&key=my_api_key_777&sort=desc";
    let clean_q = redact_sensitive(query_url);
    assert!(clean_q.contains("page=2"), "{clean_q}");
    assert!(clean_q.contains("sort=desc"), "{clean_q}");
    assert!(!clean_q.contains("tok_secret_999"), "{clean_q}");
    assert!(!clean_q.contains("ak_live_888"), "{clean_q}");
    assert!(!clean_q.contains("my_api_key_777"), "{clean_q}");
    assert!(clean_q.contains("token=[REDACTED]"), "{clean_q}");
    assert!(clean_q.contains("api_key=[REDACTED]"), "{clean_q}");
    assert!(clean_q.contains("key=[REDACTED]"), "{clean_q}");

    let auth = "Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    let clean_auth = redact_sensitive(auth);
    assert!(!clean_auth.contains("eyJhbGciOi"), "{clean_auth}");
    assert!(
        clean_auth.contains("Authorization: Bearer [REDACTED]"),
        "{clean_auth}"
    );

    let pem =
        "-----BEGIN EC PRIVATE KEY-----\nMHcCAQEEIPsecretkeybytes\n-----END EC PRIVATE KEY-----";
    let clean_pem = redact_sensitive(pem);
    assert!(
        !clean_pem.contains("MHcCAQEEIPsecretkeybytes"),
        "{clean_pem}"
    );
    assert!(clean_pem.contains("[REDACTED_PRIVATE_KEY]"), "{clean_pem}");

    // Idempotency: redacting already-redacted output must produce the exact same string.
    for redacted in [
        &clean_la,
        &clean_pp,
        &clean_teams,
        &clean_slack,
        &clean_q,
        &clean_auth,
        &clean_pem,
    ] {
        assert_eq!(&redact_sensitive(redacted), redacted);
    }
}

#[test]
fn multi_turn_checkpoint_preserves_history_across_prompts_tools_and_interruptions() {
    let tmp = TempDir::new("multiturn");
    let repo = tmp.path().join("repo");
    init_fake_git_repo(&repo, "https://github.com/acme/multiturn.git");
    let vault = tmp.path().join("vault");
    fs::create_dir_all(&vault).unwrap();
    let project_id = resolve_project_id(&repo);
    let sid = "sess-multi-01";

    // Turn 1: prompt -> tool_use -> stop capture
    let _ = run_hook_prompt(
        InstallAgent::Antigravity,
        &vault,
        &json!({
            "conversationId": sid,
            "cwd": repo.to_string_lossy(),
            "invocationNum": 0,
            "prompt": "Turn 1: inspect schema.\n## Nested heading\n```sql\nSELECT 1;\n```"
        })
        .to_string(),
        &repo,
        None,
    );
    let _ = run_hook_tool_use(
        InstallAgent::Antigravity,
        &vault,
        &json!({
            "conversationId": sid,
            "cwd": repo.to_string_lossy(),
            "toolCall": {
                "name": "edit_file",
                "args": { "Path": repo.join("src/schema.rs").to_string_lossy() }
            },
            "result": "ok"
        })
        .to_string(),
        &repo,
    );
    let _ = run_hook_capture(
        InstallAgent::Antigravity,
        "stop",
        &vault,
        &json!({
            "conversationId": sid,
            "cwd": repo.to_string_lossy(),
            "lastAssistantMessage": "Schema inspected and updated in src/schema.rs."
        })
        .to_string(),
        &repo,
    );

    // Turn 2: prompt + tool_use, then INTERRUPTED (no `stop` fires!)
    let _ = run_hook_prompt(
        InstallAgent::Antigravity,
        &vault,
        &json!({
            "conversationId": sid,
            "cwd": repo.to_string_lossy(),
            "invocationNum": 0,
            "prompt": "Turn 2: start migration script (interrupted mid-turn)"
        })
        .to_string(),
        &repo,
        None,
    );
    let _ = run_hook_tool_use(
        InstallAgent::Antigravity,
        &vault,
        &json!({
            "conversationId": sid,
            "cwd": repo.to_string_lossy(),
            "toolCall": {
                "name": "write_file",
                "args": { "Path": repo.join("src/migrate.rs").to_string_lossy() }
            },
            "result": "ok"
        })
        .to_string(),
        &repo,
    );

    // Turn 3: new prompt arrives BEFORE Turn 2 stopped -> must preserve Turn 1 AND Turn 2!
    let _ = run_hook_prompt(
        InstallAgent::Antigravity,
        &vault,
        &json!({
            "conversationId": sid,
            "cwd": repo.to_string_lossy(),
            "invocationNum": 0,
            "prompt": "Turn 3: finish tests and verify webhook https://prod-1.eastus.logic.azure.com/workflows/secretwf123456/triggers/manual/paths/invoke?sig=TopSecretSig999"
        })
        .to_string(),
        &repo,
        None,
    );
    let _ = run_hook_capture(
        InstallAgent::Antigravity,
        "stop",
        &vault,
        &json!({
            "conversationId": sid,
            "cwd": repo.to_string_lossy(),
            "lastAssistantMessage": "All migration tests passed."
        })
        .to_string(),
        &repo,
    );

    let cp = read_session_checkpoint(&vault, &project_id, sid).expect("checkpoint exists");
    assert_eq!(
        cp.turns.len(),
        3,
        "expected all 3 turns preserved: {:#?}",
        cp.turns
    );
    assert_eq!(cp.turns[0].effective_status(), "completed");
    assert!(
        cp.turns[0]
            .user_prompt
            .as_deref()
            .unwrap()
            .contains("## Nested heading"),
        "nested markdown heading must round-trip losslessly: {:?}",
        cp.turns[0].user_prompt
    );
    assert!(
        cp.turns[0]
            .assistant_summary
            .as_deref()
            .unwrap()
            .contains("src/schema.rs")
    );
    assert!(
        cp.turns[0]
            .touched_files
            .contains(&"src/schema.rs".to_owned())
    );

    // Turn 2 was preserved intact despite never receiving a `stop` event!
    assert_eq!(cp.turns[1].effective_status(), "open");
    assert!(
        cp.turns[1]
            .user_prompt
            .as_deref()
            .unwrap()
            .contains("Turn 2: start migration script")
    );
    assert!(
        cp.turns[1]
            .touched_files
            .contains(&"src/migrate.rs".to_owned())
    );

    // Turn 3 completed and secret redacted!
    assert_eq!(cp.turns[2].effective_status(), "completed");
    let t3_prompt = cp.turns[2].user_prompt.as_deref().unwrap();
    assert!(!t3_prompt.contains("TopSecretSig999"), "{t3_prompt}");
    assert!(!t3_prompt.contains("secretwf123456"), "{t3_prompt}");
    assert!(t3_prompt.contains("sig=[REDACTED]"), "{t3_prompt}");
    assert_eq!(
        cp.turns[2].assistant_summary.as_deref(),
        Some("All migration tests passed.")
    );
    assert_eq!(cp.cwd.as_deref(), Some(repo.to_string_lossy().as_ref()));
    assert_eq!(cp.project_id.as_deref(), Some(project_id.as_str()));

    // Verify Markdown round-trip preserves everything identically.
    let rendered = render_checkpoint_markdown(&cp);
    let reparsed = parse_checkpoint_markdown(&rendered, sid);
    assert_eq!(reparsed.turns, cp.turns);

    // Verify turn cap keeps at most MAX_SESSION_TURNS chronological turns.
    for i in 4..=(MAX_SESSION_TURNS + 5) {
        let _ = run_hook_prompt(
            InstallAgent::Antigravity,
            &vault,
            &json!({
                "conversationId": sid,
                "cwd": repo.to_string_lossy(),
                "invocationNum": 0,
                "prompt": format!("Turn {i}: iterative step {i}")
            })
            .to_string(),
            &repo,
            None,
        );
    }
    let capped = read_session_checkpoint(&vault, &project_id, sid).unwrap();
    assert_eq!(capped.turns.len(), MAX_SESSION_TURNS);
    assert!(
        capped
            .turns
            .last()
            .unwrap()
            .user_prompt
            .as_deref()
            .unwrap()
            .contains(&format!("Turn {}:", MAX_SESSION_TURNS + 5))
    );
}

#[test]
fn schema_migration_preserves_existing_pages_and_indexes_legacy_checkpoints() {
    let tmp = TempDir::new("migration");
    let repo = tmp.path().join("repo");
    init_fake_git_repo(&repo, "https://github.com/acme/legacy-vault.git");
    let vault = tmp.path().join("vault");
    let project_id = resolve_project_id(&repo);

    // 1. Create a legacy `index.sqlite` WITHOUT `sessions`, `sessions_fts`, or `pages.pinned`.
    fs::create_dir_all(&vault).unwrap();
    let index_path = vault.join("index.sqlite");
    let init_sql = "
        CREATE TABLE pages (
            page_key TEXT PRIMARY KEY,
            scope TEXT NOT NULL,
            project_id TEXT,
            kind TEXT NOT NULL,
            rel_path TEXT NOT NULL,
            title TEXT NOT NULL,
            summary TEXT NOT NULL,
            body TEXT NOT NULL,
            tags_json TEXT NOT NULL,
            mtime_ns INTEGER NOT NULL,
            size_bytes INTEGER NOT NULL,
            updated_at TEXT NOT NULL,
            expires_at TEXT
        );
        CREATE VIRTUAL TABLE pages_fts USING fts5(
            page_key UNINDEXED, title, summary, body, tags, rel_path,
            tokenize=\"unicode61 tokenchars '/'\"
        );
        CREATE TABLE page_tags (
            page_key TEXT NOT NULL, tag TEXT NOT NULL, PRIMARY KEY(page_key, tag)
        );
        CREATE TABLE page_links (
            from_key TEXT NOT NULL, to_ref TEXT NOT NULL, PRIMARY KEY(from_key, to_ref)
        );
    ";
    let status = Command::new("sqlite3")
        .arg(&index_path)
        .arg(init_sql)
        .status()
        .expect("run sqlite3 to seed legacy schema");
    assert!(status.success(), "sqlite3 seed failed");

    // 2. Write a legacy single-turn checkpoint directly (old frontmatter without cwd/status/started_at/Turn History).
    let cp_dir = vault
        .join("projects")
        .join(&project_id)
        .join("_checkpoints");
    fs::create_dir_all(&cp_dir).unwrap();
    fs::write(
        cp_dir.join("legacy-session-01.md"),
        "---\nsession_id: \"legacy-session-01\"\nagent: \"claude\"\nevent: \"stop\"\nbranch: \"main\"\nupdated_at: \"2026-12-10T10:00:00Z\"\n---\n\n## Last Goal\n\nInvestigate legacy webhook timeout with ?sig=LegacySecret999\n\n## Last Output\n\nIncreased HTTP client timeout to 30s.\n\n## Touched Files\n\n- src/client.rs\n",
    )
    .unwrap();

    // 3. Open MemoryStore -> must migrate cleanly without losing anything.
    let store = MemoryStore::open(&vault).expect("open migrates legacy sqlite");
    store
        .write_page(
            &project_id,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Note,
                slug: "timeout-note".to_owned(),
                title: "HTTP Timeout Note".to_owned(),
                summary: "Keep client timeout at 30s.".to_owned(),
                body: "Configured in src/client.rs.".to_owned(),
                tags: vec!["http".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: true,
            },
        )
        .expect("write page after migration");

    let sessions = store
        .list_sessions(&repo, SessionScope::Project, None, 10)
        .expect("list legacy sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, "legacy-session-01");
    assert_eq!(sessions[0].turn_count, 1);
    assert_eq!(sessions[0].status, "completed");
    assert!(
        !sessions[0]
            .last_goal
            .as_deref()
            .unwrap()
            .contains("LegacySecret999"),
        "legacy unredacted checkpoint must be redacted on read: {:?}",
        sessions[0].last_goal
    );

    let read = store
        .read_session(
            &repo,
            &SessionReadOptions {
                session_id: Some("legacy-session-01".to_owned()),
                roots: TranscriptRoots::default(),
                ..SessionReadOptions::default()
            },
        )
        .expect("read legacy session");
    assert_eq!(read.total_turns, 1);
    assert!(
        !read.rendered.contains("LegacySecret999"),
        "{}",
        read.rendered
    );
    assert!(
        read.rendered
            .contains("Increased HTTP client timeout to 30s.")
    );
}

#[test]
fn mcp_sessions_workspace_scope_session_read_and_search_sessions() {
    let tmp = TempDir::new("workspace-mcp");
    let workspace = tmp.path().join("accessnewswire");
    let sub_onoff = workspace.join("repos").join("platform-onoff");
    let sub_billing = workspace.join("repos").join("billing-api");
    let prefix_trap = tmp.path().join("accessnewswire-other");
    let unrelated = tmp.path().join("other-client");

    fs::create_dir_all(&workspace).unwrap();
    init_fake_git_repo(&sub_onoff, "https://github.com/anw/platform-onoff.git");
    init_fake_git_repo(&sub_billing, "https://github.com/anw/billing-api.git");
    init_fake_git_repo(&prefix_trap, "https://github.com/anw/other.git");
    init_fake_git_repo(&unrelated, "https://github.com/other/repo.git");

    let vault = tmp.path().join("vault");
    let ws_pid = resolve_project_id(&workspace);
    let onoff_pid = resolve_project_id(&sub_onoff);
    let billing_pid = resolve_project_id(&sub_billing);
    let trap_pid = resolve_project_id(&prefix_trap);
    let unrelated_pid = resolve_project_id(&unrelated);

    // 1. Root workspace session (completed, 2 turns)
    write_checkpoint(
        &vault,
        &ws_pid,
        &SessionCheckpoint {
            session_id: "ws-root-01".to_owned(),
            agent: "agy".to_owned(),
            event: "stop".to_owned(),
            project_id: Some(ws_pid.clone()),
            cwd: Some(workspace.to_string_lossy().into_owned()),
            branch: None,
            status: "completed".to_owned(),
            started_at: "2026-12-15T10:00:00Z".to_owned(),
            updated_at: "2026-12-15T10:15:00Z".to_owned(),
            last_user_prompt: Some("Audit cross-repo Terraform modules".to_owned()),
            last_assistant_summary: Some("Mapped dependencies across repos.".to_owned()),
            touched_files: vec!["WORKLOG.md".to_owned()],
            turns: vec![
                SessionTurn {
                    ts: "2026-12-15T10:00:00Z".to_owned(),
                    status: "completed".to_owned(),
                    user_prompt: Some("Inventory repos under accessnewswire".to_owned()),
                    assistant_summary: Some("Found platform-onoff and billing-api.".to_owned()),
                    touched_files: vec![],
                    tools: vec!["run_command(ls repos)".to_owned()],
                },
                SessionTurn {
                    ts: "2026-12-15T10:10:00Z".to_owned(),
                    status: "completed".to_owned(),
                    user_prompt: Some("Audit cross-repo Terraform modules".to_owned()),
                    assistant_summary: Some("Mapped dependencies across repos.".to_owned()),
                    touched_files: vec!["WORKLOG.md".to_owned()],
                    tools: vec!["edit_file(WORKLOG.md)".to_owned()],
                },
            ],
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();

    // 2. Sub-repo `platform-onoff` session (Claude, with cwd set)
    write_checkpoint(
        &vault,
        &onoff_pid,
        &SessionCheckpoint {
            session_id: "onoff-claude-01".to_owned(),
            agent: "claude".to_owned(),
            event: "stop".to_owned(),
            project_id: Some(onoff_pid.clone()),
            cwd: Some(sub_onoff.to_string_lossy().into_owned()),
            branch: Some("feat/canary-toggle".to_owned()),
            status: "completed".to_owned(),
            started_at: "2026-12-15T11:00:00Z".to_owned(),
            updated_at: "2026-12-15T11:30:00Z".to_owned(),
            last_user_prompt: Some("Fix Power Automate alert webhook".to_owned()),
            last_assistant_summary: Some("Updated canary toggle retry backoff.".to_owned()),
            touched_files: vec!["src/toggle.go".to_owned()],
            turns: vec![SessionTurn {
                ts: "2026-12-15T11:00:00Z".to_owned(),
                status: "completed".to_owned(),
                user_prompt: Some(
                    "Fix Power Automate alert webhook https://prod-09.westus.logic.azure.com/workflows/wfsecret99887766/triggers/manual/paths/invoke?sig=WebhookSigSecret42"
                        .to_owned(),
                ),
                assistant_summary: Some("Updated canary toggle retry backoff in src/toggle.go.".to_owned()),
                touched_files: vec!["src/toggle.go".to_owned()],
                tools: vec!["Edit(src/toggle.go)".to_owned()],
            }],
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();

    // 3. Sub-repo `billing-api` legacy checkpoint (NO cwd recorded -> still found via subrepo scan!)
    write_checkpoint(
        &vault,
        &billing_pid,
        &SessionCheckpoint {
            session_id: "billing-legacy-01".to_owned(),
            agent: "opencode".to_owned(),
            event: "stop".to_owned(),
            project_id: Some(billing_pid.clone()),
            cwd: None,
            branch: Some("main".to_owned()),
            status: "completed".to_owned(),
            started_at: "2026-12-15T09:00:00Z".to_owned(),
            updated_at: "2026-12-15T09:20:00Z".to_owned(),
            last_user_prompt: Some("Add invoice reconciliation check".to_owned()),
            last_assistant_summary: Some("Added reconciliation SQL query.".to_owned()),
            touched_files: vec!["sql/reconcile.sql".to_owned()],
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();

    // 4. Prefix-trap & unrelated sessions (must NEVER appear in workspace scope!)
    write_checkpoint(
        &vault,
        &trap_pid,
        &SessionCheckpoint {
            session_id: "trap-sess-01".to_owned(),
            agent: "claude".to_owned(),
            event: "stop".to_owned(),
            project_id: Some(trap_pid.clone()),
            cwd: Some(prefix_trap.to_string_lossy().into_owned()),
            updated_at: "2026-12-15T12:00:00Z".to_owned(),
            last_user_prompt: Some("Trap workspace canary".to_owned()),
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();
    write_checkpoint(
        &vault,
        &unrelated_pid,
        &SessionCheckpoint {
            session_id: "unrelated-sess-01".to_owned(),
            agent: "agy".to_owned(),
            event: "stop".to_owned(),
            project_id: Some(unrelated_pid.clone()),
            cwd: Some(unrelated.to_string_lossy().into_owned()),
            updated_at: "2026-12-15T12:05:00Z".to_owned(),
            last_user_prompt: Some("Unrelated canary".to_owned()),
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();

    // 5. Brand-new active turn-1 session at workspace root (simulates caller's own turn 1!)
    write_checkpoint(
        &vault,
        &ws_pid,
        &SessionCheckpoint {
            session_id: "ws-brand-new-turn1".to_owned(),
            agent: "agy".to_owned(),
            event: "prompt".to_owned(),
            project_id: Some(ws_pid.clone()),
            cwd: Some(workspace.to_string_lossy().into_owned()),
            status: "active".to_owned(),
            started_at: "2026-12-15T12:10:00Z".to_owned(),
            updated_at: "2026-12-15T12:10:00Z".to_owned(),
            last_user_prompt: Some("Continue where we left off".to_owned()),
            turns: vec![SessionTurn {
                ts: "2026-12-15T12:10:00Z".to_owned(),
                status: "open".to_owned(),
                user_prompt: Some("Continue where we left off".to_owned()),
                assistant_summary: None,
                touched_files: vec![],
                tools: vec![],
            }],
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();

    let cfg = McpServerConfig {
        project_dir: workspace.clone(),
        project_explicit: true,
        vault_dir: vault.clone(),
        require_env: None,
        agent: Some("agy".to_owned()),
    };

    let requests = vec![
        // 1. memory_sessions (default project scope)
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "memory_sessions", "arguments": {} }
        }),
        // 2. memory_sessions (workspace scope -> root + sub-repos, excluding trap & unrelated)
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "memory_sessions", "arguments": { "scope": "workspace" } }
        }),
        // 3. memory_sessions (workspace scope + agent: claude)
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "memory_sessions", "arguments": { "scope": "workspace", "agent": "claude" } }
        }),
        // 4. memory_sessions (all scope)
        json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "memory_sessions", "arguments": { "scope": "all", "limit": 20 } }
        }),
        // 5. memory_session_read (latest: true at root -> skips brand-new turn1 and reads ws-root-01)
        json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "memory_session_read", "arguments": { "latest": true } }
        }),
        // 6. memory_session_read by explicit sub-repo session_id from root (verifies redaction too!)
        json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "memory_session_read", "arguments": { "session_id": "onoff-claude-01" } }
        }),
        // 7. memory_search with include_sessions: true & session_scope: workspace
        json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {
                "name": "memory_search",
                "arguments": {
                    "query": "canary toggle backoff",
                    "include_sessions": true,
                    "session_scope": "workspace"
                }
            }
        }),
        // 8. memory_brief -> includes session_id, turn_count, and memory_session_read tip
        json!({
            "jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": { "name": "memory_brief", "arguments": {} }
        }),
    ];

    let responses = run_mcp_session(cfg, &requests);
    assert_eq!(responses.len(), 8);

    // 1. project scope -> only ws-brand-new-turn1 and ws-root-01
    let proj_json: Value = serde_json::from_str(
        responses[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let proj_ids: Vec<&str> = proj_json["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["session_id"].as_str().unwrap())
        .collect();
    assert_eq!(proj_ids, vec!["ws-brand-new-turn1", "ws-root-01"]);

    // 2. workspace scope -> ws-brand-new-turn1, onoff-claude-01, ws-root-01, billing-legacy-01 (no trap, no unrelated!)
    let ws_json: Value = serde_json::from_str(
        responses[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let ws_ids: Vec<&str> = ws_json["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["session_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ws_ids,
        vec![
            "ws-brand-new-turn1",
            "onoff-claude-01",
            "ws-root-01",
            "billing-legacy-01"
        ]
    );
    assert!(!ws_ids.contains(&"trap-sess-01"));
    assert!(!ws_ids.contains(&"unrelated-sess-01"));

    // 3. workspace + agent=claude -> only onoff-claude-01
    let claude_json: Value = serde_json::from_str(
        responses[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(claude_json["count"], 1);
    assert_eq!(claude_json["sessions"][0]["session_id"], "onoff-claude-01");

    // 4. all scope -> all 6 sessions
    let all_json: Value = serde_json::from_str(
        responses[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(all_json["count"], 6);

    // 5. latest: true -> skipped brand-new turn1 and returned ws-root-01 with both turns!
    let latest_text = responses[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        latest_text.contains("# Session `ws-root-01`"),
        "{latest_text}"
    );
    assert!(
        latest_text.contains("Inventory repos under accessnewswire"),
        "{latest_text}"
    );
    assert!(
        latest_text.contains("Audit cross-repo Terraform modules"),
        "{latest_text}"
    );

    // 6. explicit sub-repo session_id -> found across projects, redacted!
    let sub_text = responses[5]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        sub_text.contains("# Session `onoff-claude-01`"),
        "{sub_text}"
    );
    assert!(!sub_text.contains("WebhookSigSecret42"), "{sub_text}");
    assert!(!sub_text.contains("wfsecret99887766"), "{sub_text}");
    assert!(sub_text.contains("sig=[REDACTED]"), "{sub_text}");
    assert!(
        sub_text.contains("Updated canary toggle retry backoff"),
        "{sub_text}"
    );

    // 7. memory_search include_sessions=true -> finds onoff-claude-01 via FTS5, redacted snippet!
    let search_json: Value = serde_json::from_str(
        responses[6]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(search_json["session_count"], 1, "{search_json}");
    let hit = &search_json["session_hits"][0];
    assert_eq!(hit["session_id"], "onoff-claude-01");
    assert_eq!(hit["agent"], "claude");
    assert_eq!(hit["updated_at"], "2026-12-15T11:30:00Z");
    let snippet = hit["snippet"].as_str().unwrap();
    assert!(snippet.contains("canary toggle retry backoff"), "{snippet}");
    assert!(!snippet.contains("WebhookSigSecret42"), "{snippet}");

    // 8. memory_brief -> includes session_id, turn_count, and memory_session_read tip!
    let brief_text = responses[7]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(brief_text.contains("ws-root-01"), "{brief_text}");
    assert!(brief_text.contains("2 turns"), "{brief_text}");
    assert!(brief_text.contains("memory_session_read"), "{brief_text}");
}

#[test]
fn session_read_enforces_max_chars_budget_and_prioritizes_newest_turns() {
    let tmp = TempDir::new("budget");
    let repo = tmp.path().join("repo");
    init_fake_git_repo(&repo, "https://github.com/acme/budget.git");
    let vault = tmp.path().join("vault");
    let pid = resolve_project_id(&repo);

    let mut turns = Vec::new();
    for i in 1..=8 {
        turns.push(SessionTurn {
            ts: format!("2026-12-15T10:{i:02}:00Z"),
            status: "completed".to_owned(),
            user_prompt: Some(format!("Turn {i} prompt: {}", "alpha ".repeat(80))),
            assistant_summary: Some(format!("Turn {i} output: {}", "omega ".repeat(80))),
            touched_files: vec![format!("src/file_{i}.rs")],
            tools: vec![format!("edit_file(src/file_{i}.rs)")],
        });
    }
    write_checkpoint(
        &vault,
        &pid,
        &SessionCheckpoint {
            session_id: "budget-sess".to_owned(),
            agent: "claude".to_owned(),
            event: "stop".to_owned(),
            project_id: Some(pid.clone()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            status: "completed".to_owned(),
            started_at: "2026-12-15T10:01:00Z".to_owned(),
            updated_at: "2026-12-15T10:08:00Z".to_owned(),
            turns,
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();

    let store = MemoryStore::open(&vault).unwrap();
    let res = store
        .read_session(
            &repo,
            &SessionReadOptions {
                session_id: Some("budget-sess".to_owned()),
                turns: 8,
                max_chars: 2_500,
                roots: TranscriptRoots::default(),
                ..SessionReadOptions::default()
            },
        )
        .unwrap();

    assert!(res.chars <= 2_500, "chars={} exceeded 2500", res.chars);
    assert!(res.rendered.chars().count() <= 2_500);
    assert!(res.truncated);
    assert!(res.returned_turns >= 1 && res.returned_turns < 8);
    // Most recent turn (#8) must be preserved when older turns are dropped.
    assert!(res.rendered.contains("Turn 8 prompt:"), "{}", res.rendered);
    assert!(!res.rendered.contains("Turn 1 prompt:"), "{}", res.rendered);
}

#[test]
fn session_read_readonly_fallback_enriches_claude_agy_and_opencode_without_modifying_files() {
    let tmp = TempDir::new("fallback");
    let repo = tmp.path().join("repo");
    init_fake_git_repo(&repo, "https://github.com/acme/fallback.git");
    let vault = tmp.path().join("vault");
    let pid = resolve_project_id(&repo);

    // 1. Claude Code transcript under custom CLAUDE_CONFIG_DIR
    let claude_root = tmp.path().join("claude-cfg");
    let encoded_dir: String = repo
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    let claude_proj = claude_root.join("projects").join(encoded_dir);
    fs::create_dir_all(&claude_proj).unwrap();
    let claude_jsonl = claude_proj.join("claude-fb-01.jsonl");
    let claude_content = format!(
        "{}\n{}\n{}\n{}\n",
        json!({"type": "user", "timestamp": "2026-12-15T08:00:00Z", "message": {"role": "user", "content": "Investigate Redis latency"}}),
        json!({"type": "assistant", "timestamp": "2026-12-15T08:01:00Z", "message": {"role": "assistant", "content": [{"type": "text", "text": "Found slow pipelining in src/cache.rs"}, {"type": "tool_use", "name": "Edit", "input": {"file_path": repo.join("src/cache.rs").to_string_lossy()}}]}}),
        json!({"type": "user", "timestamp": "2026-12-15T08:02:00Z", "message": {"role": "user", "content": "Add connection pooling with token=SecretRedisTok999"}}),
        json!({"type": "assistant", "timestamp": "2026-12-15T08:03:00Z", "message": {"role": "assistant", "content": [{"type": "text", "text": "Connection pool implemented and benchmarked."}]}})
    );
    fs::write(&claude_jsonl, &claude_content).unwrap();

    // Seed an incomplete checkpoint (only 1 open turn without assistant output).
    write_checkpoint(
        &vault,
        &pid,
        &SessionCheckpoint {
            session_id: "claude-fb-01".to_owned(),
            agent: "claude".to_owned(),
            event: "prompt".to_owned(),
            project_id: Some(pid.clone()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            status: "active".to_owned(),
            updated_at: "2026-12-15T08:02:00Z".to_owned(),
            last_user_prompt: Some("Add connection pooling".to_owned()),
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();

    // 2. Antigravity transcript.jsonl (with snake_case tool_calls)
    let agy_root = tmp.path().join("agy-root");
    let agy_logs = agy_root
        .join("brain")
        .join("agy-fb-02")
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&agy_logs).unwrap();
    let agy_jsonl = agy_logs.join("transcript.jsonl");
    let agy_content = format!(
        "{}\n{}\n",
        json!({"type": "USER_INPUT", "created_at": "2026-12-15T09:00:00Z", "content": "<USER_REQUEST>Refactor popup keybinding</USER_REQUEST>"}),
        json!({"type": "PLANNER_RESPONSE", "created_at": "2026-12-15T09:01:00Z", "response": "Refactored Esc handling in popup.", "tool_calls": [{"name": "edit_file", "args": {"Path": repo.join("src/popup.rs").to_string_lossy()}}]})
    );
    fs::write(&agy_jsonl, &agy_content).unwrap();

    // 3. OpenCode opencode.db (strictly read-only lookup even without checkpoint!)
    let oc_root = tmp.path().join("opencode-root");
    fs::create_dir_all(&oc_root).unwrap();
    let oc_db = oc_root.join("opencode.db");
    let oc_sql = format!(
        "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT, version TEXT, time_created INTEGER, time_updated INTEGER);
         CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
         CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
         INSERT INTO session VALUES ('oc-fb-03', NULL, '{}', 'Fix metrics', '1.0', 1765789200000, 1765789260000);
         INSERT INTO message VALUES ('m1', 'oc-fb-03', 1765789200000, 1765789200000, '{{\"role\":\"user\"}}');
         INSERT INTO part VALUES ('p1', 'm1', 'oc-fb-03', 1765789200000, 1765789200000, '{{\"type\":\"text\",\"text\":\"Check Prometheus metrics endpoint with ?api_key=SecretPromKey123\"}}');
         INSERT INTO message VALUES ('m2', 'oc-fb-03', 1765789230000, 1765789260000, '{{\"role\":\"assistant\"}}');
         INSERT INTO part VALUES ('p2', 'm2', 'oc-fb-03', 1765789230000, 1765789240000, '{{\"type\":\"tool\",\"tool\":\"edit\",\"state\":{{\"input\":{{\"filePath\":\"{}\"}}}}}}');
         INSERT INTO part VALUES ('p3', 'm2', 'oc-fb-03', 1765789250000, 1765789260000, '{{\"type\":\"text\",\"text\":\"Fixed histogram bucket labels in src/metrics.rs.\"}}');",
        repo.to_string_lossy(),
        repo.join("src/metrics.rs").to_string_lossy()
    );
    let status = Command::new("sqlite3")
        .arg(&oc_db)
        .arg(&oc_sql)
        .status()
        .expect("seed opencode.db");
    assert!(status.success());

    let roots = TranscriptRoots {
        claude_root: Some(claude_root),
        agy_root: Some(agy_root),
        opencode_root: Some(oc_root),
    };
    let store = MemoryStore::open(&vault).unwrap();

    // Verify Claude enrichment + redaction + read-only non-interference
    let claude_res = store
        .read_session(
            &repo,
            &SessionReadOptions {
                session_id: Some("claude-fb-01".to_owned()),
                roots: roots.clone(),
                ..SessionReadOptions::default()
            },
        )
        .unwrap();
    assert!(claude_res.enriched_from_transcript);
    assert_eq!(claude_res.total_turns, 2);
    assert!(
        claude_res
            .rendered
            .contains("Found slow pipelining in src/cache.rs")
    );
    assert!(claude_res.rendered.contains("Connection pool implemented"));
    assert!(!claude_res.rendered.contains("SecretRedisTok999"));
    assert_eq!(fs::read_to_string(&claude_jsonl).unwrap(), claude_content);

    // Verify Antigravity read-only fallback
    let agy_res = store
        .read_session(
            &repo,
            &SessionReadOptions {
                session_id: Some("agy-fb-02".to_owned()),
                roots: roots.clone(),
                ..SessionReadOptions::default()
            },
        )
        .unwrap();
    assert!(agy_res.enriched_from_transcript);
    assert!(agy_res.rendered.contains("Refactor popup keybinding"));
    assert!(
        agy_res
            .rendered
            .contains("Refactored Esc handling in popup.")
    );
    assert!(agy_res.rendered.contains("src/popup.rs"));
    assert_eq!(fs::read_to_string(&agy_jsonl).unwrap(), agy_content);

    // Verify OpenCode read-only SQLite fallback + redaction
    let oc_res = store
        .read_session(
            &repo,
            &SessionReadOptions {
                session_id: Some("oc-fb-03".to_owned()),
                roots,
                ..SessionReadOptions::default()
            },
        )
        .unwrap();
    assert!(oc_res.enriched_from_transcript);
    assert_eq!(oc_res.agent, "opencode");
    assert!(
        oc_res
            .rendered
            .contains("Fixed histogram bucket labels in src/metrics.rs.")
    );
    assert!(oc_res.rendered.contains("src/metrics.rs"));
    assert!(!oc_res.rendered.contains("SecretPromKey123"));
    assert!(oc_res.rendered.contains("api_key=[REDACTED]"));
}

#[test]
fn routing_instructions_document_session_continuity_tools() {
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("8 tools"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("memory_sessions"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("memory_session_read"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("include_sessions"));
}
