//! Integration tests for the loopback-only `memory-web` HTTP/1.1 server and APIs.

use memory::{
    CreateHandoffInput, Kind, MemoryStore, Scope, UsageEventInput, UsageSource, WritePageInput,
    resolve_project_id,
};
use memory_web::{WebConfig, start_background};
use serde_json::Value;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static WEB_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = WEB_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-web-{label}-{}-{id}",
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

fn http_request(port: u16, method: &str, target: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    let raw = format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(raw.as_bytes()).expect("write request");
    let mut buf = String::new();
    stream.read_to_string(&mut buf).expect("read response");
    let (head, body) = buf.split_once("\r\n\r\n").expect("http header/body split");
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, head.to_owned(), body.to_owned())
}

#[test]
fn loopback_web_server_serves_dashboard_and_read_only_apis() {
    let tmp = TempDir::new("e2e");
    let project_dir = tmp.path().join("repo");
    let vault_dir = tmp.path().join("vault");
    fs::create_dir_all(project_dir.join(".git")).unwrap();
    fs::write(
        project_dir.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/acme/webdemo.git\n",
    )
    .unwrap();
    let project_id = resolve_project_id(&project_dir);

    let store = MemoryStore::open(&vault_dir).unwrap();
    store
        .write_page(
            &project_id,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Decision,
                slug: "loopback-only".to_owned(),
                title: "Loopback Only Web UI".to_owned(),
                summary: "Bind strictly to 127.0.0.1 with zero external network crates.".to_owned(),
                body: "See [[global:patterns/offline-spa.md]] for asset embedding.".to_owned(),
                tags: vec!["web".to_owned(), "security".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();
    store
        .write_page(
            &project_id,
            WritePageInput {
                scope: Scope::Global,
                kind: Kind::Pattern,
                slug: "offline-spa".to_owned(),
                title: "Offline SPA Pattern".to_owned(),
                summary: "Embed HTML/CSS/JS via include_str! with zero CDN calls.".to_owned(),
                body: "No external scripts or fonts.".to_owned(),
                tags: vec!["spa".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();
    store
        .create_handoff(
            &project_id,
            CreateHandoffInput {
                title: "Verify UI polish".to_owned(),
                summary: "Server routes wired.".to_owned(),
                next_steps: vec!["Run full cargo test".to_owned()],
                files: vec!["crates/memory-web/src/lib.rs".to_owned()],
                from_agent: Some("agy".to_owned()),
            },
        )
        .unwrap();
    store
        .record_usage(&UsageEventInput {
            ts: None,
            source: UsageSource::Mcp,
            agent: "agy".to_owned(),
            session_key: Some("sess-1".to_owned()),
            project_id: project_id.clone(),
            tool: "memory_read".to_owned(),
            action: None,
            scope: Some("project".to_owned()),
            page_ref: Some("project:decisions/loopback-only.md".to_owned()),
            query: None,
            hit_count: None,
            top_refs: vec![],
            chars_returned: Some(120),
            budget_chars: None,
            truncated: None,
            duration_ms: Some(2),
            ok: true,
        })
        .unwrap();
    store
        .record_usage(&UsageEventInput {
            ts: None,
            source: UsageSource::Mcp,
            agent: "agy".to_owned(),
            session_key: Some("sess-1".to_owned()),
            project_id: project_id.clone(),
            tool: "memory_search".to_owned(),
            action: None,
            scope: Some("all".to_owned()),
            page_ref: None,
            query: Some("nonexistent topic".to_owned()),
            hit_count: Some(0),
            top_refs: vec![],
            chars_returned: Some(40),
            budget_chars: None,
            truncated: None,
            duration_ms: Some(3),
            ok: true,
        })
        .unwrap();
    drop(store);

    let handle = start_background(WebConfig {
        vault_dir: vault_dir.clone(),
        project_dir: project_dir.clone(),
        port: 0,
        open_browser: false,
        default_days: 30,
        claude_root: Some(tmp.path().join("no-claude")),
        agy_root: Some(tmp.path().join("no-agy")),
        opencode_root: Some(tmp.path().join("no-opencode")),
        codex_root: Some(tmp.path().join("no-codex")),
    })
    .expect("start loopback server");
    let port = handle.port();

    // 1. Root SPA HTML + security headers + offline sidebar UI structure.
    let (status, head, body) = http_request(port, "GET", "/");
    assert_eq!(status, 200);
    assert!(head.contains("Content-Security-Policy:"));
    assert!(head.contains("Cache-Control: no-store"));
    assert!(body.contains("agent-manager"));
    assert!(body.contains("href=\"/favicon.svg\""));
    assert!(body.contains("Daily Memory Activity"));
    assert!(body.contains("data-tab=\"dashboard\""));
    assert!(body.contains("data-tab=\"memories\""));
    assert!(body.contains("data-tab=\"graph\""));
    assert!(body.contains("data-tab=\"sessions\""));
    assert!(body.contains("graphDrawer"));
    assert!(
        !body.contains("https://") && !body.contains("http://"),
        "embedded SPA must remain 100% offline with zero external URLs"
    );

    // 1b. Embedded SVG favicon route.
    let (status, head, body) = http_request(port, "GET", "/favicon.svg");
    assert_eq!(status, 200);
    assert!(head.contains("Content-Type: image/svg+xml; charset=utf-8"));
    assert!(body.contains("<svg"));
    assert!(body.contains("#ffd43b"));

    // 2. Write methods are rejected (read-only guarantee).
    let (status, _, _) = http_request(port, "POST", "/api/overview");
    assert_eq!(status, 405);
    let (status, _, _) = http_request(
        port,
        "DELETE",
        "/api/page?ref=project:decisions/loopback-only.md",
    );
    assert_eq!(status, 405);

    // 3. Health endpoint.
    let (status, _, body) = http_request(port, "GET", "/api/health");
    assert_eq!(status, 200);
    let health: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(health["status"], "ok");
    assert_eq!(health["default_project_id"], "acme--webdemo");

    // 4. Overview analytics endpoint.
    let (status, _, body) =
        http_request(port, "GET", "/api/overview?project=acme--webdemo&days=14");
    assert_eq!(status, 200);
    let ov: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ov["analytics"]["inventory"]["total_pages"], 2);
    assert_eq!(ov["analytics"]["effective_usage"]["total_ops"], 2);
    assert_eq!(
        ov["analytics"]["zero_result_queries"][0]["query"],
        "nonexistent topic"
    );

    // 5. Filtered pages endpoint.
    let (status, _, body) =
        http_request(port, "GET", "/api/pages?project=acme--webdemo&health=read");
    assert_eq!(status, 200);
    let pages: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(pages["count"], 1);
    assert_eq!(
        pages["pages"][0]["page_ref"],
        "project:decisions/loopback-only.md"
    );

    // 6. Page detail endpoint (must not inflate read_count).
    let (status, _, body) = http_request(
        port,
        "GET",
        "/api/page?project=acme--webdemo&ref=project%3Adecisions%2Floopback-only.md",
    );
    assert_eq!(status, 200);
    let detail: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(detail["read_count"], 1);
    assert_eq!(detail["outgoing_links"][0]["exists"], true);
    assert_eq!(
        detail["outgoing_links"][0]["resolved_ref"],
        "global:patterns/offline-spa.md"
    );

    // 7. Live hybrid RRF search endpoint (must not inflate usage telemetry).
    // Returns top match `loopback-only` plus its 1-hop linked neighbor `offline-spa`.
    let (status, _, body) = http_request(
        port,
        "GET",
        "/api/search?project=acme--webdemo&q=loopback+127.0.0.1",
    );
    assert_eq!(status, 200);
    let search: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(search["count"], 2);
    assert_eq!(
        search["hits"][0]["page_ref"],
        "project:decisions/loopback-only.md"
    );
    assert_eq!(
        search["hits"][1]["page_ref"],
        "global:patterns/offline-spa.md"
    );

    // 8. Briefing inspection endpoint.
    let (status, _, body) = http_request(
        port,
        "GET",
        "/api/brief?project=acme--webdemo&max_chars=4000",
    );
    assert_eq!(status, 200);
    let brief: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(brief["briefing"]["stats"]["pending_handoffs"], 1);
    assert!(
        brief["briefing"]["rendered"]
            .as_str()
            .unwrap()
            .contains("Verify UI polish")
    );

    // 9. Knowledge graph endpoint.
    let (status, _, body) = http_request(port, "GET", "/api/graph?project=acme--webdemo");
    assert_eq!(status, 200);
    let graph: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(graph["edges"].as_array().unwrap().len(), 1);
    assert_eq!(graph["edges"][0]["resolved"], true);

    // 10. Handoffs & adoption endpoints.
    let (status, _, body) = http_request(port, "GET", "/api/handoffs?project=acme--webdemo");
    assert_eq!(status, 200);
    let handoffs: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(handoffs["pending"], 1);

    let (status, _, body) = http_request(port, "GET", "/api/adoption?days=30");
    assert_eq!(status, 200);
    let adoption: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(adoption["sessions_scanned"], 0);
    assert!(adoption["adoption_rate_pct"].is_null());

    // 11. Confirm web browsing did NOT inflate usage telemetry.
    let (status, _, body) =
        http_request(port, "GET", "/api/overview?project=acme--webdemo&days=14");
    assert_eq!(status, 200);
    let ov_after: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ov_after["analytics"]["effective_usage"]["total_ops"], 2);

    // 12. 404 on unknown route.
    let (status, _, _) = http_request(port, "GET", "/api/does-not-exist");
    assert_eq!(status, 404);

    handle.shutdown();
}

#[test]
fn adoption_endpoint_detects_real_agy_cli_calls_and_maps_agy_bundle_workspace() {
    let tmp = TempDir::new("agy-adoption");
    let vault_dir = tmp.path().join("vault");
    let project_dir = tmp.path().join("repo");
    fs::create_dir_all(project_dir.join(".git")).unwrap();
    fs::write(
        project_dir.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:acme/webdemo.git\n",
    )
    .unwrap();
    let project_id = resolve_project_id(&project_dir);
    assert_eq!(project_id, "acme--webdemo");

    let agy_root = tmp.path().join("agy");
    let conv_id = "d5b8ddd4-04bc-49a1-869e-21204a546eb8";
    fs::create_dir_all(agy_root.join(format!("brain/{conv_id}/.system_generated/logs"))).unwrap();
    let bundle_workspace = tmp.path().join("agy-bundle").join(&project_id);
    fs::create_dir_all(&bundle_workspace).unwrap();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    fs::write(
        agy_root.join("history.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "workspace": bundle_workspace.to_string_lossy(),
                "conversationId": conv_id,
                "timestamp": now_ms,
            })
        ),
    )
    .unwrap();
    fs::write(
        agy_root.join(format!(
            "brain/{conv_id}/.system_generated/logs/transcript.jsonl"
        )),
        serde_json::json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "tool_calls": [{
                "name": "call_mcp_tool",
                "args": {
                    "Arguments": "{}",
                    "ServerName": "\"agent-memory\"",
                    "ToolName": "\"memory_brief\""
                }
            }]
        })
        .to_string(),
    )
    .unwrap();

    let handle = start_background(WebConfig {
        vault_dir,
        project_dir,
        port: 0,
        open_browser: false,
        default_days: 30,
        claude_root: Some(tmp.path().join("no-claude")),
        agy_root: Some(agy_root),
        opencode_root: Some(tmp.path().join("no-opencode")),
        codex_root: Some(tmp.path().join("no-codex")),
    })
    .expect("start loopback server");
    let port = handle.port();

    let (status, _, body) =
        http_request(port, "GET", "/api/adoption?project=acme--webdemo&days=30");
    assert_eq!(status, 200);
    let adoption: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(adoption["sessions_scanned"], 1);
    assert_eq!(adoption["sessions_using_memory"], 1);
    assert_eq!(adoption["adoption_rate_pct"], 100.0);
    assert_eq!(adoption["sessions"][0]["project_id"], "acme--webdemo");
    assert_eq!(adoption["sessions"][0]["used_memory"], true);
    assert_eq!(adoption["sessions"][0]["memory_calls"]["brief"], 1);

    handle.shutdown();
}
