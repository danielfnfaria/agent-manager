//! Integration tests for OpenCode SQLite discovery, auto-detection,
//! read-only incremental observation, version-preserving model abbreviations,
//! and Robot mascot / Terminal corner TUI rendering.

mod common;

use common::TempDir;
use monitor::auto_discovery::{detect_all, detect_with_root};
use monitor::discovery::{Request, SourceChoice, detect_format_of_file, resolve_with_root};
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::translation::SourceKind;
use monitor::tui::draw::draw;
use monitor::tui::frame::Region;
use monitor::tui::layout::{Snapshot, View, abbreviate_model, layout};
use monitor::tui::swarm_art::{
    MascotKind, OPENCODE_LEAD_PALETTE, PaletteKey, SoloRootIcon, SpriteVariant, active_mascot,
    robot_palette, solo_root_icon,
};
use monitor::tui::theme::Theme;
use monitor_domain::{AgentId, AgentState, SessionPlatform};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn run_sql(db_path: &Path, sql: &str) {
    let status = Command::new("sqlite3")
        .arg(db_path)
        .arg(sql)
        .status()
        .expect("invoke sqlite3 CLI to build test fixture");
    assert!(status.success(), "sqlite3 fixture setup failed");
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_millis() as i64
}

fn create_opencode_schema(db_path: &Path) {
    run_sql(
        db_path,
        r#"
        CREATE TABLE session (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            parent_id TEXT,
            slug TEXT NOT NULL,
            directory TEXT NOT NULL,
            title TEXT NOT NULL,
            version TEXT NOT NULL,
            time_created INTEGER NOT NULL,
            time_updated INTEGER NOT NULL,
            time_archived INTEGER,
            agent TEXT,
            model TEXT
        );
        CREATE TABLE message (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            time_created INTEGER NOT NULL,
            time_updated INTEGER NOT NULL,
            data TEXT NOT NULL
        );
        CREATE TABLE part (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            time_created INTEGER NOT NULL,
            time_updated INTEGER NOT NULL,
            data TEXT NOT NULL
        );
        "#,
    );
}

#[test]
fn opencode_discovery_observer_subagent_tree_and_robot_tui_end_to_end() {
    let tmp = TempDir::new();
    let oc_root = tmp.path().join("opencode");
    std::fs::create_dir_all(&oc_root).unwrap();
    let db_path = oc_root.join("opencode.db");
    create_opencode_schema(&db_path);

    let proj_dir = tmp.path().join("my-repo");
    let sub_dir = proj_dir.join("src");
    std::fs::create_dir_all(&sub_dir).unwrap();
    std::fs::create_dir_all(proj_dir.join(".git")).unwrap();
    let proj_str = proj_dir.to_string_lossy().replace('\'', "''");

    let t0 = now_ms() - 4_000;
    let t1 = now_ms() - 2_000;
    let t2 = now_ms() - 1_000;

    run_sql(
        &db_path,
        &format!(
            r#"
            INSERT INTO session VALUES
                ('ses_root_001', 'proj_1', NULL, 's1', '{proj_str}', 'Refactor monitor', '1.19.3', {t0}, {t2}, NULL, 'general', '{{"id":"deepseek-v4.1-flash","providerID":"opencode-go"}}'),
                ('ses_child_coder', 'proj_1', 'ses_root_001', 's2', '{proj_str}', 'Fix setup hint (@coder subagent)', '1.19.3', {t1}, {t2}, NULL, 'coder', '{{"id":"deepseek-v4-pro","providerID":"opencode-go"}}'),
                ('ses_child_devops', 'proj_1', 'ses_root_001', 's3', '{proj_str}', 'Verify build (@devops subagent)', '1.19.3', {t1}, {t1}, NULL, 'devops', '{{"id":"qwen3.8-max","providerID":"opencode-go"}}'),
                ('ses_grandchild', 'proj_1', 'ses_child_coder', 's4', '{proj_str}', 'Audit theme (@review subagent)', '1.19.3', {t2}, {t2}, NULL, 'review', '{{"id":"anthropic/claude-sonnet-4-6","providerID":"anthropic"}}');

            INSERT INTO message VALUES
                ('msg_u1', 'ses_root_001', {t0}, {t0}, '{{"role":"user","agent":"general","variant":"high"}}'),
                ('msg_a1', 'ses_root_001', {t1}, {t2}, '{{"role":"assistant","agent":"general","modelID":"deepseek-v4.1-flash","finish":"tool-calls","tokens":{{"input":1200,"output":300,"reasoning":50,"cache":{{"read":400,"write":100}}}}}}'),
                ('msg_c1', 'ses_child_coder', {t1}, {t2}, '{{"role":"assistant","agent":"coder","modelID":"deepseek-v4-pro","tokens":{{"input":500,"output":80,"reasoning":0,"cache":{{"read":0,"write":0}}}}}}'),
                ('msg_d1', 'ses_child_devops', {t1}, {t1}, '{{"role":"assistant","agent":"devops","modelID":"qwen3.8-max","finish":"stop","time":{{"created":{t1},"completed":{t1}}},"tokens":{{"input":200,"output":40,"reasoning":0,"cache":{{"read":0,"write":0}}}}}}'),
                ('msg_g1', 'ses_grandchild', {t2}, {t2}, '{{"role":"assistant","agent":"review","modelID":"anthropic/claude-sonnet-4-6","tokens":{{"input":100,"output":20,"reasoning":0,"cache":{{"read":0,"write":0}}}}}}');

            INSERT INTO part VALUES
                ('prt_u1', 'msg_u1', 'ses_root_001', {t0}, {t0}, '{{"type":"text","text":"Add OpenCode support"}}'),
                ('prt_t1', 'msg_a1', 'ses_root_001', {t1}, {t2}, '{{"type":"tool","tool":"task","callID":"call_coder","state":{{"status":"running","input":{{"subagent_type":"coder","description":"Fix setup hint"}},"metadata":{{"sessionId":"ses_child_coder"}}}}}}'),
                ('prt_c1', 'msg_c1', 'ses_child_coder', {t1}, {t2}, '{{"type":"tool","tool":"bash","callID":"call_bash","state":{{"status":"running","input":{{"command":"cargo test"}}}}}}'),
                ('prt_g1', 'msg_g1', 'ses_grandchild', {t2}, {t2}, '{{"type":"tool","tool":"read","callID":"call_read","state":{{"status":"running","input":{{"filePath":"theme.rs"}}}}}}');
            "#
        ),
    );

    // 1. Format detection recognizes SQLite `opencode.db`.
    assert_eq!(detect_format_of_file(&db_path), SourceKind::OpenCode);

    // 2. Explicit resolution by project, session prefix, and explicit `--file`.
    let by_project = resolve_with_root(
        &oc_root,
        SourceChoice::Auto,
        &Request {
            project: Some(proj_dir.clone()),
            current_dir: proj_dir.clone(),
            ..Request::default()
        },
    )
    .expect("resolve OpenCode by project");
    assert_eq!(by_project.source, SourceKind::OpenCode);
    assert_eq!(by_project.session.as_str(), "ses_root_001");

    let by_prefix = resolve_with_root(
        &oc_root,
        SourceChoice::OpenCode,
        &Request {
            session: Some("ses_root".into()),
            current_dir: proj_dir.clone(),
            ..Request::default()
        },
    )
    .expect("resolve OpenCode by prefix");
    assert_eq!(by_prefix.session.as_str(), "ses_root_001");

    let by_file = resolve_with_root(
        &oc_root,
        SourceChoice::Auto,
        &Request {
            file: Some(db_path.clone()),
            current_dir: proj_dir.clone(),
            ..Request::default()
        },
    )
    .expect("resolve OpenCode by explicit db file");
    assert_eq!(by_file.source, SourceKind::OpenCode);
    assert_eq!(by_file.session.as_str(), "ses_root_001");

    // 3. Auto-discovery from subdirectory walks up to `.git` root and marks active.
    let staleness = STALENESS_INTERVAL
        .to_std()
        .unwrap_or(Duration::from_secs(300));
    let detected = detect_with_root(
        &oc_root,
        SourceChoice::Auto,
        &sub_dir,
        None,
        SystemTime::now(),
        staleness,
    )
    .expect("auto-detect OpenCode from subdirectory");
    assert!(detected.active);
    assert_eq!(detected.chosen.source, SourceKind::OpenCode);
    assert_eq!(detected.chosen.session.as_str(), "ses_root_001");
    assert_eq!(detected.ancestor_depth, 1);

    let detected_all = detect_all(
        None,
        None,
        Some(&oc_root),
        SourceChoice::Auto,
        &sub_dir,
        None,
        SystemTime::now(),
        staleness,
    )
    .expect("detect_all finds OpenCode");
    assert_eq!(detected_all.chosen.session.as_str(), "ses_root_001");

    // 4. Observer loads session metadata, tokens, multi-level subagent tree, and live updates.
    let (mut poller, mut observer) = Observer::start_for_session(
        &by_project,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("start OpenCode observer");

    let t = now();
    assert_eq!(observer.state().platform(), Some(SessionPlatform::OpenCode));
    assert_eq!(observer.state().version(), Some("1.19.3"));
    assert_eq!(observer.session_title(), Some("Refactor monitor"));
    assert_eq!(observer.state().model(), Some("deepseek-v4.1-flash"));
    assert_eq!(observer.state().effort(), Some("high"));
    assert!(observer.busy(t));
    assert_eq!(observer.state().tokens().input, 2000);
    assert_eq!(observer.state().tokens().output, 490);
    assert_eq!(observer.state().tokens().cache_read, 400);
    assert_eq!(observer.state().tokens().cache_creation, 100);

    let tree = observer.tree(t);
    assert_eq!(tree.counts().running, 2); // coder + grandchild
    assert_eq!(tree.counts().completed, 1); // devops
    let coder = tree
        .agent(&AgentId::new("ses_child_coder"))
        .expect("coder agent");
    assert_eq!(coder.state, AgentState::Running);
    assert_eq!(coder.kind.as_deref(), Some("coder"));
    assert_eq!(coder.description.as_deref(), Some("Fix setup hint"));
    assert_eq!(coder.model.as_deref(), Some("deepseek-v4-pro"));
    let grandchild = tree
        .agent(&AgentId::new("ses_grandchild"))
        .expect("grandchild agent");
    assert_eq!(grandchild.state, AgentState::Running);
    assert_eq!(grandchild.kind.as_deref(), Some("review"));
    assert_eq!(
        grandchild.model.as_deref(),
        Some("anthropic/claude-sonnet-4-6")
    );

    // 5. Full TUI & boxes-only TUI render Robot lead (`opencode ♛`), vibrant tinted Robot children,
    //    abbreviated models with versions (`ds-v4.1-flash`, `ds-v4-pro`, `sonnet-4.6`), green bar,
    //    and distinct Terminal corner logo.
    let snap = Snapshot::from_observer(&observer, Theme::default(), View::default(), t, Some(1.0));
    assert_eq!(active_mascot(&snap), Some(MascotKind::Robot));
    assert_eq!(solo_root_icon(&snap), None);

    let frame = layout(&snap, 160, 40);
    let title = frame.text(Region::Title);
    assert!(title.contains("◈ OpenCode"), "{title}");
    assert!(title.contains("OpenCode 1.19.3"), "{title}");
    let legend = frame.text(Region::Legend);
    assert!(legend.contains("♛ opencode"), "{legend}");
    assert!(legend.contains("● 2 working"), "{legend}");
    assert!(legend.contains("✓ 1 done"), "{legend}");

    let graph = frame.text(Region::Graph);
    assert!(graph.contains("opencode ♛"), "{graph}");
    assert!(graph.contains("ds-v4.1-flash"), "{graph}");
    assert!(graph.contains("ds-v4-pro"), "{graph}");
    assert!(graph.contains("sonnet-4.6"), "{graph}");
    assert!(graph.contains("Fix setup hint"), "{graph}");
    assert!(graph.contains("Audit theme"), "{graph}");

    // Verify HD sprite placements: RobotLead + RobotAgent children with vibrant palettes.
    assert!(frame.graph.sprite_placements.iter().any(|p| {
        p.sprite.variant == SpriteVariant::RobotLeadWorking0
            && p.sprite.palette == PaletteKey::OpenCodeLead
    }));
    assert!(frame.graph.sprite_placements.iter().any(|p| {
        p.sprite.variant == SpriteVariant::RobotAgentWorking0
            && p.sprite.palette == PaletteKey::for_worker("ses_child_coder", AgentState::Running)
    }));

    // Verify rendered buffer colors (emerald lead border + vibrant robot child border).
    let mut term = Terminal::new(TestBackend::new(frame.width, frame.height)).unwrap();
    term.draw(|f| draw(f, &frame)).unwrap();
    let buf = term.backend().buffer();
    let root = frame.graph.root.expect("root");
    assert_eq!(buf[(root.x, root.y)].fg, OPENCODE_LEAD_PALETTE.accent);
    let coder_node = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "ses_child_coder")
        .expect("coder node");
    assert_eq!(
        buf[(coder_node.area.x, coder_node.area.y)].fg,
        robot_palette(coder).accent
    );

    // Boxes-only mode renders the distinct OpenCode terminal corner logo (`CornerOpenCodeWorking0`).
    let mut boxes_snap = snap.clone();
    boxes_snap.view.boxes_only = true;
    let boxes_frame = layout(&boxes_snap, 160, 40);
    let corner = boxes_frame
        .corner_logo
        .as_ref()
        .expect("OpenCode corner logo");
    assert_eq!(
        corner.sprite_placement.sprite.variant,
        SpriteVariant::CornerOpenCodeWorking0
    );
    assert_eq!(
        corner.sprite_placement.sprite.palette,
        PaletteKey::OpenCodeLead
    );

    // 6. Live incremental update: completing the root assistant message turns session idle.
    let t3 = now_ms() + 100;
    run_sql(
        &db_path,
        &format!(
            r#"
            UPDATE part SET time_updated = {t3}, data = '{{"type":"tool","tool":"task","callID":"call_coder","state":{{"status":"completed","output":"done","input":{{"subagent_type":"coder","description":"Fix setup hint"}},"metadata":{{"sessionId":"ses_child_coder"}}}}}}' WHERE id = 'prt_t1';
            UPDATE message SET time_updated = {t3}, data = '{{"role":"assistant","agent":"general","modelID":"deepseek-v4.1-flash","finish":"stop","time":{{"created":{t1},"completed":{t3}}},"tokens":{{"input":1200,"output":300,"reasoning":50,"cache":{{"read":400,"write":100}}}}}}' WHERE id = 'msg_a1';
            UPDATE session SET time_updated = {t3}, title = 'Monitor OpenCode Ready' WHERE id = 'ses_root_001';
            "#
        ),
    );
    let round = poller.poll().expect("poll");
    observer.update(round);
    assert!(!observer.busy(now()));
    assert_eq!(observer.session_title(), Some("Monitor OpenCode Ready"));
}

#[test]
fn opencode_solo_session_renders_uncrowned_robot_and_terminal_corner() {
    let tmp = TempDir::new();
    let oc_root = tmp.path().join("opencode");
    std::fs::create_dir_all(&oc_root).unwrap();
    let db_path = oc_root.join("opencode.db");
    create_opencode_schema(&db_path);

    let proj = tmp.path().join("solo-proj");
    std::fs::create_dir_all(&proj).unwrap();
    let proj_str = proj.to_string_lossy().replace('\'', "''");
    let t0 = now_ms() - 1_000;

    run_sql(
        &db_path,
        &format!(
            r#"
            INSERT INTO session VALUES
                ('ses_solo', 'p1', NULL, 's1', '{proj_str}', 'Quick chat', '1.19.3', {t0}, {t0}, NULL, 'general', '{{"id":"gpt-5.6-sol"}}');
            INSERT INTO message VALUES
                ('m1', 'ses_solo', {t0}, {t0}, '{{"role":"assistant","modelID":"gpt-5.6-sol","finish":"stop","time":{{"created":{t0},"completed":{t0}}}}}');
            "#
        ),
    );

    let chosen = resolve_with_root(
        &oc_root,
        SourceChoice::OpenCode,
        &Request {
            project: Some(proj.clone()),
            current_dir: proj,
            ..Request::default()
        },
    )
    .expect("resolve solo");
    let (_poller, observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("start solo");

    let snap = Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
    assert_eq!(active_mascot(&snap), None);
    assert_eq!(solo_root_icon(&snap), Some(SoloRootIcon::OpenCode));

    let frame = layout(&snap, 120, 30);
    let g = frame.text(Region::Graph);
    assert!(g.contains("main session"), "{g}");
    assert!(!g.contains('♛'), "{g}");
    assert!(g.contains("gpt-5.6-sol"), "{g}");
    assert_eq!(frame.graph.sprite_placements.len(), 1);
    assert_eq!(
        frame.graph.sprite_placements[0].sprite.variant,
        SpriteVariant::RobotAgentWaiting
    );
    assert_eq!(
        frame.graph.sprite_placements[0].sprite.palette,
        PaletteKey::OpenCodeLead
    );
}

#[test]
fn model_abbreviations_stay_clean_and_preserve_versions_across_providers() {
    for (raw, expected) in [
        ("anthropic/claude-sonnet-4-6", "sonnet-4.6"),
        ("anthropic/claude-sonnet-4.6", "sonnet-4.6"),
        ("anthropic/claude-opus-4-7[1m]", "opus-4.7[1m]"),
        ("google/gemini-2.5-pro", "gem-2.5-pro"),
        ("gemini-4-neon-high", "gem-4-neon"),
        ("deepseek-v4.1-flash", "ds-v4.1-flash"),
        ("deepseek-v4-pro", "ds-v4-pro"),
        ("deepseek-v4-flash", "ds-v4-flash"),
        ("deepseek/deepseek-chat-v3.2", "ds-v3.2"),
        ("deepseek-r1", "ds-r1"),
        ("openai/gpt-5.6-sol", "gpt-5.6-sol"),
        ("gpt-5.6-luna", "gpt-5.6-luna"),
        ("gpt-5.4-codex-high", "gpt-5.4-codex"),
        ("qwen3.8-max", "qwen3.8-max"),
        ("qwen/qwen-2.5-coder-32b-instruct", "qwen-2.5-coder-32b"),
    ] {
        assert_eq!(abbreviate_model(raw), expected, "{raw:?}");
    }
}
