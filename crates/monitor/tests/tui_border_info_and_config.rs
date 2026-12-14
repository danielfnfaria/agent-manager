//! Startup defaults (`[view]` in `config.toml`), minimalist top-left session-name border (`l`),
//! corner pixel-art logos (4-color Google "G" and Anthropic Octopus), animated idle `z..` beside
//! the logo (1 Hz rhythm), and read-only `/rename` support.

mod common;

use chrono::{DateTime, TimeDelta, Utc};
use common::*;
use monitor::discovery::{ChosenSession, Precedence, antigravity_parts_from_transcript};
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now, parse_pbtxt_title};
use monitor::translation::antigravity::{AntigravityContext, AntigravityTranslator};
use monitor::translation::{SourceKind, Translation, translate_line};
use monitor::tui::config::{Config, ViewConfig, resolve};
use monitor::tui::console::Console;
use monitor::tui::cpu_meter::Meter;
use monitor::tui::draw::{draw, draw_with_gfx};
use monitor::tui::event_loop::{Environment, Parameters, run};
use monitor::tui::frame::{Frame, width_by_grapheme};
use monitor::tui::keys::{Input as Touch, Key};
use monitor::tui::layout::{HorizontalAlign, MainSession, Snapshot, layout};
use monitor::tui::swarm_art::{
    CLAUDE_LEAD_PALETTE, GOOGLE_CREATURE_PALETTE, HD_PIXEL_HEIGHT, HD_PIXEL_WIDTH, PaletteKey,
    SLEEP_MUTED, SPRITE_HEIGHT, SPRITE_WIDTH, SpriteVariant, rasterize_sprite_rgba,
};
use monitor::tui::theme::{self, Theme};
use monitor_domain::{
    AgentId, AgentMeta, AgentNode, Event, LogEntry, LogKind, Origin, SessionColor, SessionId,
    SessionPlatform, SessionState, Tokens, Tree,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(200);

fn fixed_now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).expect("valid instant")
}

fn drawn(q: &Frame) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(q.width, q.height)).expect("test terminal");
    terminal.draw(|f| draw(f, q)).expect("draw");
    terminal.backend().buffer().clone()
}

fn buffer_lines(buf: &Buffer) -> Vec<String> {
    let width = buf.area.width as usize;
    buf.content()
        .chunks(width.max(1))
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect()
}

fn make_snapshot(
    platform: Option<SessionPlatform>,
    busy: bool,
    last_event_age_secs: Option<i64>,
    running_agents: usize,
    completed_agents: usize,
    interrupted_agents: usize,
    tokens: u64,
) -> Snapshot {
    let now = fixed_now();
    let mut nodes = Vec::new();
    for idx in 0..running_agents {
        nodes.push(AgentNode {
            id: AgentId::new(format!("r-{idx}")),
            meta: Some(AgentMeta {
                kind: Some("swarm".into()),
                description: Some(format!("worker-{idx}")),
                tool_use_id: None,
                depth: None,
                parent: None,
                model: Some("gemini-4-neon-high".into()),
                finished: None,
                stopped_by_user: None,
            }),
            meta_mtime: None,
            transcript_mtime: Some(now - TimeDelta::seconds(1)),
        });
    }
    for idx in 0..completed_agents {
        nodes.push(AgentNode {
            id: AgentId::new(format!("c-{idx}")),
            meta: Some(AgentMeta {
                kind: Some("swarm".into()),
                description: Some(format!("done-{idx}")),
                tool_use_id: None,
                depth: None,
                parent: None,
                model: Some("gemini-4-neon-high".into()),
                finished: Some(true),
                stopped_by_user: None,
            }),
            meta_mtime: None,
            transcript_mtime: None,
        });
    }
    for idx in 0..interrupted_agents {
        nodes.push(AgentNode {
            id: AgentId::new(format!("e-{idx}")),
            meta: Some(AgentMeta {
                kind: Some("swarm".into()),
                description: Some(format!("err-{idx}")),
                tool_use_id: None,
                depth: None,
                parent: None,
                model: Some("gemini-4-neon-high".into()),
                finished: None,
                stopped_by_user: Some(true),
            }),
            meta_mtime: None,
            transcript_mtime: None,
        });
    }
    let tree = Tree::build(
        &nodes,
        &HashMap::new(),
        &HashMap::new(),
        now,
        TimeDelta::seconds(300),
    );
    let log_entries = last_event_age_secs
        .map(|age| {
            vec![LogEntry {
                timestamp: now - TimeDelta::seconds(age),
                seq: 1,
                origin: Origin::Main,
                kind: LogKind::Tool,
                text: "Bash cargo test".into(),
            }]
        })
        .unwrap_or_default();
    Snapshot {
        session: MainSession {
            id: Some("sess-1234-5678".into()),
            title: Some("Boxes Polish".into()),
            directory: Some("/Users/dev/agent-monitor_rust".into()),
            git_branch: Some("main".into()),
            version: Some("2.1.0".into()),
            platform,
            model: Some("gemini-4-neon-high".into()),
            effort: Some("high".into()),
            advisor: None,
            busy,
        },
        counts: tree.counts(),
        tree,
        log_entries,
        tokens: Tokens {
            input: tokens,
            output: 0,
            cache_read: 0,
            cache_creation: 0,
        },
        warnings: Vec::new(),
        config_warnings: Vec::new(),
        unrecognized: 0,
        malformed: 0,
        view: ViewConfig::default().to_view(),
        theme: Theme::default(),
        now,
        cpu: Some(0.2),
        tick: 0,
        graph_height: None,
        session_color: None,
        console: Console::Closed,
    }
}

// ---------------------------------------------------------------- [view] config.toml

#[test]
fn config_view_defaults_overrides_and_warnings() {
    // 1) Empty config -> defaults (`boxes_only = true`, `align = Left`, `border_info = true`, `bars = false`).
    let empty = resolve("");
    assert!(empty.warnings.is_empty(), "{:?}", empty.warnings);
    assert_eq!(
        empty.view,
        ViewConfig {
            boxes_only: true,
            align: HorizontalAlign::Left,
            border_info: true,
            bars: false,
        }
    );
    let init = empty.initial_view();
    assert!(init.boxes_only && init.border_info && init.hide_bars);
    assert_eq!(init.align, HorizontalAlign::Left);
    assert!(!init.help && !init.scroll_paused);

    // 2) Valid overrides (including case-insensitive `align`).
    let custom = resolve(
        r#"
[view]
boxes_only = false
align = "Center"
border_info = false
bars = true
"#,
    );
    assert!(custom.warnings.is_empty(), "{:?}", custom.warnings);
    assert_eq!(
        custom.view,
        ViewConfig {
            boxes_only: false,
            align: HorizontalAlign::Center,
            border_info: false,
            bars: true,
        }
    );
    assert!(!custom.initial_view().hide_bars);

    let right = resolve("[view]\nalign = \"right\"\n");
    assert!(right.warnings.is_empty(), "{:?}", right.warnings);
    assert_eq!(right.view.align, HorizontalAlign::Right);
    assert!(right.view.boxes_only && right.view.border_info && !right.view.bars);

    // 3) Invalid values and unknown keys produce one-line warnings and keep defaults,
    //    while valid sibling keys still apply.
    let bad = resolve(
        r#"
[view]
boxes_only = "yes"
align = "diagonal"
border_info = 1
bars = "no"
extra_option = true
"#,
    );
    assert_eq!(bad.warnings.len(), 5, "{:?}", bad.warnings);
    for w in &bad.warnings {
        assert!(!w.message.contains('\n'), "one-line warning: {}", w.message);
    }
    assert_eq!(bad.view, ViewConfig::default());

    let non_table = resolve("view = true\n");
    assert_eq!(non_table.warnings.len(), 1);
    assert!(non_table.warnings[0].message.contains("field view"));
    assert_eq!(non_table.view, ViewConfig::default());

    // 4) `Parameters::from_config(Config::default())` carries the startup defaults.
    let params = Parameters::from_config(Config::default());
    assert!(params.initial_view.boxes_only);
    assert!(params.initial_view.border_info);
    assert!(params.initial_view.hide_bars);
    assert_eq!(params.initial_view.align, HorizontalAlign::Left);
}

// ---------------------------------------------------------------- transcript title parsing

#[test]
fn claude_custom_title_and_antigravity_swarm_title_populate_session_state() {
    // Claude `custom-title`
    let start = r#"{"type":"user","sessionId":"s-1","timestamp":"2026-11-20T12:00:00Z","message":{"role":"user","content":"hi"}}"#;
    let title_line = r#"{"type":"custom-title","customTitle":"Refactor TUI","sessionId":"s-1"}"#;
    let mut state = SessionState::default();
    let Translation::Recognized(e0) = translate_line(start) else {
        panic!("expected start prompt");
    };
    state.apply(
        &Origin::Main,
        &Event::SessionStart {
            timestamp: fixed_now(),
            session: SessionId::new("s-1"),
            directory: None,
            git_branch: None,
            version: None,
            platform: Some(SessionPlatform::ClaudeCode),
        },
    );
    state.apply(&Origin::Main, &e0);
    let Translation::Recognized(e_title) = translate_line(title_line) else {
        panic!("expected custom-title event");
    };
    state.apply(&Origin::Main, &e_title);
    assert_eq!(state.session_title(), Some("Refactor TUI"));

    // Antigravity `swarm { action: "title" }`
    let mut ag = AntigravityTranslator::new(AntigravityContext {
        session: Some(SessionId::new("ag-1")),
        directory: Some("/work/demo".into()),
        is_subagent: false,
    });
    let line = json!({
        "step_index": 2,
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "created_at": "2026-11-20T12:00:00Z",
        "model": "gemini-4-neon-high",
        "tool_calls": [
            {"name": "swarm", "args": {"action": "\"title\"", "title": "\"Boxes Swarm\""}}
        ]
    })
    .to_string();
    let out = ag.feed(&line);
    let mut ag_state = SessionState::default();
    for ev in &out.events {
        ag_state.apply(&Origin::Main, ev);
    }
    assert_eq!(ag_state.session_title(), Some("Boxes Swarm"));
}

// ---------------------------------------------------------------- /rename & pbtxt live polling

#[test]
fn parse_pbtxt_title_handles_spaces_escapes_utf8_octal_and_malformed() {
    assert_eq!(
        parse_pbtxt_title("title: \"My Session\"\n"),
        Some("My Session".into())
    );
    assert_eq!(
        parse_pbtxt_title("title:\"Compact Name\""),
        Some("Compact Name".into())
    );
    assert_eq!(
        parse_pbtxt_title(
            "subtitle: \"ignore me\"\ntitle: \"Real \\\"Quoted\\\" \\\\ Path\\nLine2\""
        ),
        Some("Real \"Quoted\" \\ Path Line2".into())
    );
    // Protobuf TextFormat encodes UTF-8 accents as 3-digit octal bytes (`ã` = 0xC3 0xA3 = \303\243).
    assert_eq!(
        parse_pbtxt_title("title: \"Sess\\303\\243o Principal\""),
        Some("Sessão Principal".into())
    );
    assert_eq!(
        parse_pbtxt_title("title: \"Part 1\" \" Part 2\""),
        Some("Part 1 Part 2".into())
    );
    // Hex escape valid + malformed `\x` followed by multibyte UTF-8 must never panic.
    assert_eq!(
        parse_pbtxt_title("title: \"ok\\x41!\""),
        Some("okA!".into())
    );
    assert_eq!(
        parse_pbtxt_title("title: \"foo\\x—bar\""),
        Some("foox—bar".into())
    );
    assert_eq!(
        parse_pbtxt_title("title: \"foo\\xaã\""),
        Some("fooxaã".into())
    );
    assert_eq!(parse_pbtxt_title("title: \"   \""), None);
    assert_eq!(parse_pbtxt_title("title: \"unterminated"), None);
    assert_eq!(parse_pbtxt_title("other: \"value\""), None);
    assert_eq!(parse_pbtxt_title(""), None);
}

#[test]
fn antigravity_rename_pbtxt_overrides_swarm_title_and_updates_live_read_only() {
    let tmp = TempDir::new();
    let ag_root = tmp.path().join("agy");
    let conv_id = "conv-rename-1234";
    let transcript = ag_root
        .join("brain")
        .join(conv_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).expect("mkdir logs");
    let first_line = json!({
        "step_index": 0,
        "source": "USER",
        "type": "USER_INPUT",
        "status": "DONE",
        "created_at": "2026-11-20T12:00:00Z",
        "content": "<USER_REQUEST>hello</USER_REQUEST>"
    })
    .to_string();
    let swarm_title_line = json!({
        "step_index": 1,
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "created_at": "2026-11-20T12:00:01Z",
        "model": "gemini-4-neon-high",
        "tool_calls": [
            {"name": "swarm", "args": {"action": "\"title\"", "title": "\"Swarm Auto Title\""}}
        ]
    })
    .to_string();
    std::fs::write(&transcript, format!("{first_line}\n{swarm_title_line}\n")).expect("write");
    assert!(antigravity_parts_from_transcript(&transcript).is_some());

    let chosen = ChosenSession {
        source: SourceKind::Antigravity,
        path: transcript.clone(),
        session: SessionId::new(conv_id),
        precedence: Precedence::ExplicitFile,
        directory: Some("/work/demo".into()),
    };
    let (mut poller, mut observer) =
        Observer::start_for_session(&chosen, POLL, STALENESS_INTERVAL, DEFAULT_LOG_CAP)
            .expect("observer");

    // Without annotations/<id>.pbtxt, falls back to swarm title from transcript.
    assert_eq!(observer.session_title(), Some("Swarm Auto Title"));
    let rev_before = observer.revision();

    // User runs `/rename` -> Antigravity writes `annotations/<id>.pbtxt`.
    let ann_dir = ag_root.join("annotations");
    std::fs::create_dir_all(&ann_dir).expect("mkdir annotations");
    let ann_path = ann_dir.join(format!("{conv_id}.pbtxt"));
    std::fs::write(&ann_path, "title: \"User Renamed Session\"\n").expect("write pbtxt");

    observer.update_result(poller.poll());
    assert!(
        observer.revision() > rev_before,
        "creating .pbtxt must bump revision for live redraw"
    );
    assert_eq!(
        observer.session_title(),
        Some("User Renamed Session"),
        "/rename annotation must win over swarm title"
    );

    // Even if a later `swarm { action: "title" }` arrives, `/rename` STILL wins!
    let rev_after_rename = observer.revision();
    let later_swarm = json!({
        "step_index": 2,
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "created_at": "2026-11-20T12:00:02Z",
        "model": "gemini-4-neon-high",
        "tool_calls": [
            {"name": "swarm", "args": {"action": "\"title\"", "title": "\"Later Swarm Title\""}}
        ]
    })
    .to_string();
    append(&transcript, &format!("{later_swarm}\n"));
    observer.update_result(poller.poll());
    assert_eq!(
        observer.session_title(),
        Some("User Renamed Session"),
        "swarm title must NEVER overwrite /rename title"
    );

    // User renames again -> `.pbtxt` changes -> live update!
    let rev_before_second = observer.revision().max(rev_after_rename);
    std::fs::write(&ann_path, "title:\"Updated Rename Title\"\n").expect("rewrite pbtxt");
    observer.update_result(poller.poll());
    assert!(observer.revision() > rev_before_second);
    assert_eq!(observer.session_title(), Some("Updated Rename Title"));

    // Snapshot carries the live title directly into the top-left border (`outline.y == 0`).
    let snap = Snapshot::from_observer(
        &observer,
        Theme::default(),
        ViewConfig::default().to_view(),
        now(),
        None,
    );
    assert_eq!(snap.session.title.as_deref(), Some("Updated Rename Title"));
    let frame = layout(&snap, 120, 30);
    assert_eq!(frame.outline.unwrap().y, 0);
    let top = frame.outline_text.top.as_deref().expect("top border title");
    assert!(
        top.starts_with("╭─ Updated Rename Title ─"),
        "top border must embed /rename title: {top}"
    );
    assert!(frame.outline_text.bottom.is_none());
}

#[test]
fn claude_rename_custom_title_updates_live_last_wins() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let (mut poller, mut observer) =
        Observer::start(&transcript, POLL, STALENESS_INTERVAL, DEFAULT_LOG_CAP).expect("observer");
    // `session_basic` carries an `ai-title` line (`"<elided>"`), recognized immediately as the auto title.
    assert_eq!(observer.session_title(), Some("<elided>"));

    let session_id = observer
        .state()
        .session()
        .expect("session")
        .as_str()
        .to_owned();
    let rev0 = observer.revision();
    append(
        &transcript,
        &format!(
            "{{\"type\":\"custom-title\",\"customTitle\":\"First Name\",\"sessionId\":\"{session_id}\"}}\n"
        ),
    );
    observer.update_result(poller.poll());
    assert!(observer.revision() > rev0);
    assert_eq!(observer.session_title(), Some("First Name"));

    // Subsequent `ai-title` emitted on later turns must NOT overwrite explicit `custom-title`.
    append(
        &transcript,
        &format!(
            "{{\"type\":\"ai-title\",\"aiTitle\":\"Auto Later Turn\",\"sessionId\":\"{session_id}\"}}\n"
        ),
    );
    observer.update_result(poller.poll());
    assert_eq!(observer.session_title(), Some("First Name"));

    let rev1 = observer.revision();
    append(
        &transcript,
        &format!(
            "{{\"type\":\"custom-title\",\"customTitle\":\"Second Name\",\"sessionId\":\"{session_id}\"}}\n"
        ),
    );
    observer.update_result(poller.poll());
    assert!(observer.revision() > rev1);
    assert_eq!(observer.session_title(), Some("Second Name"));

    // Explicit `agent-name` also overrides as last-wins and beats subsequent `ai-title`.
    append(
        &transcript,
        &format!(
            "{{\"type\":\"agent-name\",\"agentName\":\"Agent Rename\",\"sessionId\":\"{session_id}\"}}\n"
        ),
    );
    observer.update_result(poller.poll());
    assert_eq!(observer.session_title(), Some("Agent Rename"));

    append(
        &transcript,
        &format!(
            "{{\"type\":\"ai-title\",\"aiTitle\":\"Auto Even Later\",\"sessionId\":\"{session_id}\"}}\n"
        ),
    );
    observer.update_result(poller.poll());
    assert_eq!(observer.session_title(), Some("Agent Rename"));
}

#[test]
fn claude_ai_title_renders_on_border_and_explicit_rename_always_beats_subsequent_ai_title() {
    use monitor::tui::layout::View;

    let tmp = TempDir::new();
    let session_id = "6538567e-47f4-4670-9c6c-1df0fb2ab2ce";
    let dir = tmp.path().join("projects").join("-Users-dev-pravawiki");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let transcript = dir.join(format!("{session_id}.jsonl"));

    // Fresh Claude session with no title yet: border falls back to directory basename (`pravawiki`), NOT the 36-char UUID!
    std::fs::write(
        &transcript,
        format!(
            "{{\"type\":\"user\",\"sessionId\":\"{session_id}\",\"cwd\":\"/Users/dev/pravawiki\",\"timestamp\":\"2026-11-20T12:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"hi\"}}}}\n"
        ),
    )
    .expect("write start");
    let (mut poller, mut observer) =
        Observer::start(&transcript, POLL, STALENESS_INTERVAL, DEFAULT_LOG_CAP).expect("observer");
    assert_eq!(observer.session_title(), None);
    let snap0 = Snapshot::from_observer(
        &observer,
        Theme::default(),
        View {
            boxes_only: true,
            border_info: true,
            ..View::default()
        },
        fixed_now(),
        None,
    );
    let f0 = layout(&snap0, 120, 24);
    assert!(
        f0.outline_text
            .top
            .as_deref()
            .unwrap()
            .starts_with("╭─ pravawiki ─"),
        "without title, directory basename must beat UUID: {:?}",
        f0.outline_text.top
    );

    // Claude emits `ai-title` -> displayed on top-left border; newer `ai-title` updates via last-wins.
    append(
        &transcript,
        &format!(
            "{{\"type\":\"ai-title\",\"sessionId\":\"{session_id}\",\"aiTitle\":\"Ferramentas MCP do pravawiki\"}}\n"
        ),
    );
    observer.update_result(poller.poll());
    assert_eq!(
        observer.session_title(),
        Some("Ferramentas MCP do pravawiki")
    );
    let snap1 = Snapshot::from_observer(
        &observer,
        Theme::default(),
        View {
            boxes_only: true,
            border_info: true,
            ..View::default()
        },
        fixed_now(),
        None,
    );
    let f1 = layout(&snap1, 120, 24);
    assert!(
        f1.outline_text
            .top
            .as_deref()
            .unwrap()
            .starts_with("╭─ Ferramentas MCP do pravawiki ─"),
        "ai-title must render on border: {:?}",
        f1.outline_text.top
    );

    append(
        &transcript,
        &format!(
            "{{\"type\":\"ai-title\",\"sessionId\":\"{session_id}\",\"aiTitle\":\"MCP Refinado\"}}\n"
        ),
    );
    observer.update_result(poller.poll());
    assert_eq!(observer.session_title(), Some("MCP Refinado"));

    // User runs `/rename` (`custom-title`) -> overrides `ai-title`, and later `ai-title` NEVER overwrites it.
    append(
        &transcript,
        &format!(
            "{{\"type\":\"custom-title\",\"sessionId\":\"{session_id}\",\"customTitle\":\"Meu Nome Manual\"}}\n"
        ),
    );
    observer.update_result(poller.poll());
    assert_eq!(observer.session_title(), Some("Meu Nome Manual"));

    append(
        &transcript,
        &format!(
            "{{\"type\":\"ai-title\",\"sessionId\":\"{session_id}\",\"aiTitle\":\"Auto Repetido No Proximo Turno\"}}\n"
        ),
    );
    observer.update_result(poller.poll());
    assert_eq!(observer.session_title(), Some("Meu Nome Manual"));
    let snap2 = Snapshot::from_observer(
        &observer,
        Theme::default(),
        View {
            boxes_only: true,
            border_info: true,
            ..View::default()
        },
        fixed_now(),
        None,
    );
    let f2 = layout(&snap2, 120, 24);
    assert!(
        f2.outline_text
            .top
            .as_deref()
            .unwrap()
            .starts_with("╭─ Meu Nome Manual ─"),
        "explicit rename must survive subsequent ai-title: {:?}",
        f2.outline_text.top
    );
}

// ---------------------------------------------------------------- clean border & corner pixel-art logos (Google G + Anthropic Octopus) + idle z

#[test]
fn clean_top_left_session_border_and_corner_logos_with_idle_z_and_anti_collision() {
    // 1) Outline starts at y=0 (full height); top-left embeds ONLY session name; bottom is smooth.
    //    Antigravity/Gemini shows the 4-color Google "G" logo at (2, 1) with NO `z` while active.
    let mut gem = make_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        Some(4),
        1,
        1,
        1,
        48_200,
    );
    gem.warnings.push("read err".into());
    let f_gem = layout(&gem, 120, 30);
    assert_eq!(f_gem.outline.unwrap().y, 0, "outline starts at y=0");
    assert_eq!(f_gem.outline.unwrap().height, 30);
    let top_gem = f_gem.outline_text.top.as_deref().expect("top border");
    assert_eq!(width_by_grapheme(top_gem), 120);
    assert!(
        top_gem.starts_with("╭─ Boxes Polish ──") && top_gem.ends_with("──╮"),
        "top border has ONLY session name: {top_gem}"
    );
    for forbidden in [
        "Gemini", "Claude", "✦", "✻", "active", "idle", "quiet", "tok", "err", "last:", "(main)",
    ] {
        assert!(
            !top_gem.contains(forbidden),
            "no {forbidden:?} in top border: {top_gem}"
        );
    }
    assert!(
        f_gem.outline_text.bottom.is_none(),
        "bottom border must stay clean"
    );

    let gem_logo = f_gem
        .corner_logo
        .as_ref()
        .expect("Google chibi blue horned creature corner logo");
    assert_eq!((gem_logo.x, gem_logo.y), (2, 1), "sits right below ╭");
    assert_eq!(gem_logo.lines.len(), SPRITE_HEIGHT);
    assert!(gem_logo.idle_z.is_none(), "no idle z while session active");
    // Pixel Rocket colors (Google blue nose/fins + sky-blue porthole) appear in half-block!
    let gem_colors: Vec<_> = gem_logo
        .pixel_cells
        .iter()
        .flat_map(|p| std::iter::once(p.fg).chain(p.bg))
        .collect();
    assert!(
        gem_colors.contains(&GOOGLE_CREATURE_PALETTE.body),
        "Google Pixel Rocket missing body blue"
    );
    assert!(
        gem_colors.contains(&GOOGLE_CREATURE_PALETTE.light),
        "Google Pixel Rocket missing sky-blue porthole"
    );
    assert_eq!(gem_logo.sprite_placement.sprite.palette, PaletteKey::Google);
    assert!(matches!(
        gem_logo.sprite_placement.sprite.variant,
        SpriteVariant::CornerGoogleWorking0 | SpriteVariant::CornerGoogleWorking1
    ));
    assert_eq!(
        (gem_logo.sprite_placement.col, gem_logo.sprite_placement.row),
        (2, 1)
    );
    assert_eq!(
        (
            gem_logo.sprite_placement.cols,
            gem_logo.sprite_placement.rows
        ),
        (SPRITE_WIDTH as u16, SPRITE_HEIGHT as u16)
    );
    let gem_hd = rasterize_sprite_rgba(gem_logo.sprite_placement.sprite);
    assert_eq!(
        (gem_hd.width, gem_hd.height),
        (HD_PIXEL_WIDTH, HD_PIXEL_HEIGHT)
    );

    // 2) Claude detected via model fallback (`claude-opus-5`) -> Chibi Claude Octopus (C-B) corner logo!
    let mut claude = make_snapshot(None, true, Some(4), 1, 0, 0, 0);
    claude.session.model = Some("claude-opus-5".into());
    let f_claude = layout(&claude, 120, 30);
    let claude_logo = f_claude
        .corner_logo
        .as_ref()
        .expect("Claude Chibi Octopus corner logo");
    assert_eq!((claude_logo.x, claude_logo.y), (2, 1));
    assert!(claude_logo.idle_z.is_none(), "no idle z while active");
    assert!(
        claude_logo
            .pixel_cells
            .iter()
            .any(|p| p.fg == CLAUDE_LEAD_PALETTE.body || p.fg == CLAUDE_LEAD_PALETTE.light),
        "Claude Chibi Octopus corner logo uses CLAUDE_LEAD_PALETTE"
    );
    assert_eq!(
        claude_logo.sprite_placement.sprite.palette,
        PaletteKey::ClaudeLead
    );
    assert!(matches!(
        claude_logo.sprite_placement.sprite.variant,
        SpriteVariant::CornerClaudeWorking0 | SpriteVariant::CornerClaudeWorking1
    ));
    let claude_hd = rasterize_sprite_rgba(claude_logo.sprite_placement.sprite);
    assert_eq!(
        (claude_hd.width, claude_hd.height),
        (HD_PIXEL_WIDTH, HD_PIXEL_HEIGHT)
    );
    assert_ne!(claude_hd.rgba, gem_hd.rgba);
    assert_ne!(claude_logo.lines, gem_logo.lines);

    // Claude idle -> sleeping Chibi Octopus (no duplicate z inside sprite) + animated `z..` beside it!
    let mut claude_idle = make_snapshot(
        Some(SessionPlatform::ClaudeCode),
        false,
        Some(60),
        0,
        1,
        0,
        0,
    );
    let f_claude_idle = layout(&claude_idle, 120, 30);
    let ci_logo = f_claude_idle
        .corner_logo
        .as_ref()
        .expect("idle claude logo");
    assert_eq!(
        ci_logo.sprite_placement.sprite.variant,
        SpriteVariant::CornerClaudeIdle
    );
    assert!(
        ci_logo
            .lines
            .iter()
            .all(|l| !l.contains('z') && !l.contains('Z'))
    );
    assert_eq!(ci_logo.idle_z, Some("z  "));

    // Verify animated `z  ` -> `z. ` -> `z..` cycle at 2 Hz (every 500ms, fixed 3-cell width),
    // rendered at (logo.x + SPRITE_WIDTH + 1, logo.y) in SLEEP_MUTED — both in half-block AND HD modes!
    let mut z_frames = Vec::new();
    for step in 0..3i64 {
        claude_idle.now = fixed_now() + TimeDelta::milliseconds(step * 500);
        let q = layout(&claude_idle, 120, 30);
        let logo = q.corner_logo.as_ref().expect("idle logo");
        let z = logo.idle_z.expect("idle z");
        assert_eq!(width_by_grapheme(z), 3, "fixed 3-cell width");
        z_frames.push(z);
        // Check rendered cells in BOTH normal half-block and HD-suppressed buffers.
        for suppress in [false, true] {
            let mut term = Terminal::new(TestBackend::new(q.width, q.height)).expect("terminal");
            term.draw(|f| draw_with_gfx(f, &q, suppress))
                .expect("draw_with_gfx");
            let buf = term.backend().buffer();
            let zx = logo.x + SPRITE_WIDTH as u16 + 1;
            let zy = logo.y;
            let rendered_z: String = (0..3).map(|dx| buf[(zx + dx, zy)].symbol()).collect();
            assert_eq!(rendered_z, z, "suppress={suppress}");
            assert_eq!(buf[(zx, zy)].fg, SLEEP_MUTED);
            if suppress {
                let sp = logo.sprite_placement;
                for r in 0..sp.rows {
                    for c in 0..sp.cols {
                        assert_eq!(buf[(sp.col + c, sp.row + r)].symbol(), " ");
                    }
                }
            }
        }
    }
    assert_eq!(z_frames, vec!["z  ", "z. ", "z.."]);

    // Running subagent with idle main session is still ACTIVE -> no `z`!
    let subagent_running = make_snapshot(
        Some(SessionPlatform::ClaudeCode),
        false,
        Some(4),
        1,
        0,
        0,
        0,
    );
    let f_sub = layout(&subagent_running, 120, 30);
    assert!(
        f_sub.corner_logo.as_ref().expect("logo").idle_z.is_none(),
        "running subagent means session is active, so no idle z"
    );

    // Unknown platform + unknown model -> no invented corner logo; session name still shown on border.
    let mut unknown = make_snapshot(None, false, None, 0, 0, 0, 0);
    unknown.session.model = Some("custom-llm".into());
    let f_unk = layout(&unknown, 120, 30);
    assert!(
        f_unk
            .outline_text
            .top
            .as_deref()
            .unwrap()
            .starts_with("╭─ Boxes Polish ─")
    );
    assert!(f_unk.corner_logo.is_none(), "no invented provider logo");

    // 3) Anti-collision: guard covers sprite + `" z.."` + 1 breathing cell (10 cols x 2 rows).
    //    On tight height=10 with align=Left, root occupies rows 1..6 starting at x=2 -> collides!
    let mut colliding = make_snapshot(
        Some(SessionPlatform::Antigravity),
        false,
        Some(4),
        0,
        0,
        0,
        0,
    );
    colliding.session.advisor = Some("gemini-4-pro".into());
    let tight = layout(&colliding, 120, 10);
    assert!(
        tight.corner_logo.is_none(),
        "corner logo omitted when box overlaps top-left guard"
    );
    assert_eq!(tight.outline.unwrap().y, 0);

    // Same height=10 with right-aligned boxes (`d`): top-left corner + z.. slot is free -> logo renders!
    let mut tight_right = colliding.clone();
    tight_right.view.align = HorizontalAlign::Right;
    let f_tight_right = layout(&tight_right, 120, 10);
    let tr_logo = f_tight_right
        .corner_logo
        .as_ref()
        .expect("when boxes shift right, top-left corner + z.. slot is free");
    assert_eq!(tr_logo.idle_z, Some("z  "));

    // Verify guard width protects `" z.."` + 1 breathing cell (cols 2..12, beyond the 5-col sprite 2..7):
    // find the exact centered width where `root.x` lands strictly inside `7..12` (past the sprite,
    // inside the `" z.."` + breathing zone) and verify the corner logo is still omitted!
    let mut z_zone_collide = colliding.clone();
    z_zone_collide.view.align = HorizontalAlign::Center;
    let f_z_collide = (40u16..=80)
        .map(|w| layout(&z_zone_collide, w, 10))
        .find(|q| q.graph.root.is_some_and(|r| r.x >= 7 && r.x < 12))
        .expect("a terminal width where centered root lands in the z.. guard zone (7..12)");
    assert!(
        f_z_collide.corner_logo.is_none(),
        "anti-collision guard must cover logo + z.. + 1 breathing cell (root at x={})",
        f_z_collide.graph.root.unwrap().x
    );

    // 4) Session name priority on top-left border: title -> directory basename -> session.id.
    gem.session.title = None;
    let f_dir = layout(&gem, 120, 30);
    assert!(
        f_dir
            .outline_text
            .top
            .as_deref()
            .unwrap()
            .starts_with("╭─ agent-monitor_rust ─"),
        "directory basename must take precedence over raw session id: {:?}",
        f_dir.outline_text.top
    );
    gem.session.directory = None;
    let f_id = layout(&gem, 120, 30);
    assert!(
        f_id.outline_text
            .top
            .as_deref()
            .unwrap()
            .starts_with("╭─ sess-1234-5678 ─"),
        "session id is used only when both title and directory are absent: {:?}",
        f_id.outline_text.top
    );

    // 5) `l` (`border_info = false`) hides the top-left session name (100% smooth border)
    //    while keeping the corner logo and idle `z` intact, and boxes are cell-for-cell identical!
    let mut no_border_info = make_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        Some(4),
        1,
        1,
        0,
        48_200,
    );
    let f_on = layout(&no_border_info, 120, 30);
    no_border_info.view.border_info = false;
    let f_off = layout(&no_border_info, 120, 30);
    assert!(
        f_off.corner_logo.is_some(),
        "corner logo persists after `l`"
    );
    assert!(f_off.outline_text.top.is_none());
    assert!(f_off.outline_text.bottom.is_none());
    assert_eq!(f_on.graph, f_off.graph, "GraphInfo 100% identical");
    let buf_on = drawn(&f_on);
    let buf_off = drawn(&f_off);
    let check_rect = |r: monitor::tui::frame::Rectangle| {
        for row in 0..r.height {
            for col in 0..r.width {
                let a = &buf_on[(r.x + col, r.y + row)];
                let b = &buf_off[(r.x + col, r.y + row)];
                assert_eq!(
                    (a.symbol(), a.fg, a.bg, a.modifier),
                    (b.symbol(), b.fg, b.bg, b.modifier),
                    "box cell ({col},{row}) altered by border_info"
                );
            }
        }
    };
    check_rect(f_on.graph.root.unwrap());
    for n in &f_on.graph.nodes {
        check_rect(n.area);
    }
    let clean_lines = buffer_lines(&buf_off);
    assert!(clean_lines[0].starts_with("╭───") && clean_lines[0].ends_with("───╮"));
    assert!(clean_lines[29].starts_with("╰───") && clean_lines[29].ends_with("───╯"));

    // 6) Log mode (`boxes_only = false`):
    //    - With default `hide_bars = true`: no top/bottom colored bars, session name stays on top border, no corner logo.
    //    - With `hide_bars = false` (`bars = true`): smooth border, no corner logo, both bars shown.
    let mut full = make_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        Some(4),
        1,
        0,
        0,
        0,
    );
    full.view.boxes_only = false;
    let f_full_barless = layout(&full, 120, 30);
    assert!(f_full_barless.corner_logo.is_none());
    assert_eq!(f_full_barless.outline.unwrap().y, 0);
    assert!(
        f_full_barless
            .outline_text
            .top
            .as_deref()
            .unwrap()
            .starts_with("╭─ Boxes Polish ─"),
        "barless log mode keeps session name on top border: {:?}",
        f_full_barless.outline_text.top
    );
    assert!(f_full_barless.outline_text.bottom.is_none());
    assert!(f_full_barless.bands.is_empty());

    full.view.hide_bars = false;
    let f_full = layout(&full, 120, 30);
    assert!(f_full.corner_logo.is_none());
    assert_eq!(f_full.outline.unwrap().y, 0);
    assert!(f_full.outline_text.top.is_none());
    assert!(f_full.outline_text.bottom.is_none());
    assert_eq!(f_full.bands.len(), 2);

    // 7) Narrow terminals: truncate session name with `…` preserving exact border width, never panic.
    let mut long_title = make_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        Some(4),
        1,
        0,
        0,
        0,
    );
    long_title.session.title = Some("Very Long Session Title That Must Truncate".into());
    for width in [6u16, 14, 18, 22, 32, 45, 70] {
        for height in [1u16, 5, 10, 11, 20] {
            let q = layout(&long_title, width, height);
            let _ = drawn(&q);
            if let Some(top) = &q.outline_text.top {
                assert_eq!(width_by_grapheme(top), usize::from(width), "w={width}");
                assert!(top.starts_with('╭') && top.ends_with('╮'), "{top}");
            }
            assert!(q.outline_text.bottom.is_none());
        }
    }
    let narrow = layout(&long_title, 18, 20);
    let ntop = narrow
        .outline_text
        .top
        .as_deref()
        .expect("top border at w=18");
    assert_eq!(width_by_grapheme(ntop), 18);
    assert!(ntop.contains('…'), "truncated with ellipsis: {ntop:?}");
}

// ---------------------------------------------------------------- event loop: default startup, 1 Hz idle, `l` toggle

struct Virtual {
    now: Duration,
    base: DateTime<Utc>,
    script: VecDeque<(Duration, Touch)>,
}

impl Virtual {
    fn new(base: DateTime<Utc>, script: Vec<(u64, Touch)>) -> Self {
        Self {
            now: Duration::ZERO,
            base,
            script: script
                .into_iter()
                .map(|(ms, t)| (Duration::from_millis(ms), t))
                .collect(),
        }
    }
}

impl Environment for Virtual {
    fn now(&self) -> Duration {
        self.now
    }

    fn now_utc(&self) -> DateTime<Utc> {
        self.base + self.now
    }

    fn wait(&mut self, limit: Duration) -> io::Result<Option<Touch>> {
        assert!(self.now < Duration::from_secs(3_600), "script never quit");
        let deadline = self.now + limit;
        match self.script.front() {
            Some((when, _)) if *when <= deadline => {
                let (when, touch) = self.script.pop_front().expect("step");
                self.now = self.now.max(when);
                Ok(Some(touch))
            }
            _ => {
                self.now = deadline;
                Ok(None)
            }
        }
    }
}

fn copy_idle_session() -> (TempDir, PathBuf) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    mtime_ago(&transcript, 9_000);
    (tmp, transcript)
}

fn run_with_params(
    transcript: &Path,
    params: &Parameters,
    script: Vec<(u64, Touch)>,
) -> (monitor::tui::event_loop::Outcome, Buffer) {
    let (mut poller, mut observer) =
        Observer::start(transcript, POLL, STALENESS_INTERVAL, DEFAULT_LOG_CAP).expect("observer");
    let mut terminal = Terminal::new(TestBackend::new(140, 30)).expect("test terminal");
    let mut env = Virtual::new(now(), script);
    let mut meter = Meter::new(|| Some(Duration::ZERO), Duration::from_secs(1));
    let outcome = run(
        &mut terminal,
        &mut env,
        &mut poller,
        &mut observer,
        &mut meter,
        params,
    )
    .expect("loop run");
    (outcome, terminal.backend().buffer().clone())
}

#[test]
fn default_startup_opens_boxes_only_with_session_border_animates_logo_idle_z_at_2hz_and_stops_in_full_mode()
 {
    let (_tmp, transcript) = copy_idle_session();
    let params = Parameters::from_config(Config::default());

    // 1) Default startup over 5.1s in idle: opens in boxes-only with session name on row 0 border
    //    and corner logo + animated `z` on row 1, drawing at ~2 Hz (10..=13 draws vs 21 at 4 fps).
    let (out_5s, buf_5s) =
        run_with_params(&transcript, &params, vec![(5_100, Touch::character('q'))]);
    assert_eq!(out_5s.code, 0);
    assert!(
        (10..=13).contains(&out_5s.draws),
        "expected ~2 Hz idle draws over 5.1s, got {}",
        out_5s.draws
    );
    let lines = buffer_lines(&buf_5s);
    // `session_basic` records an `ai-title` (`"<elided>"`), which now renders on row 0 instead of the raw UUID.
    assert!(
        lines[0].starts_with("╭─ <elided> ─") && lines[0].ends_with("─╮"),
        "row 0 border embeds only session name: {}",
        lines[0]
    );
    assert!(
        lines[29].starts_with("╰───") && lines[29].ends_with("───╯"),
        "bottom border is smooth: {}",
        lines[29]
    );
    assert!(
        lines[1].contains("z"),
        "row 1 corner logo shows animated idle z: {}",
        lines[1]
    );
    assert!(
        !lines.join("\n").contains("┈┈┈┈"),
        "log hidden in default boxes-only"
    );

    // 2) Pressing `l` hides the session name on row 0 border (smooth `╭───...───╮`),
    //    while keeping the corner logo + animated idle `z` running at 2 Hz!
    let (out_l_5s, buf_l_5s) = run_with_params(
        &transcript,
        &params,
        vec![
            (100, Touch::character('l')),
            (200, Touch::character('L')),
            (250, Touch::ctrl('l')),
            (5_200, Touch::character('q')),
        ],
    );
    assert!(
        (11..=15).contains(&out_l_5s.draws),
        "corner logo idle z still animates at ~2 Hz after `l`, got {}",
        out_l_5s.draws
    );
    let l_lines = buffer_lines(&buf_l_5s);
    assert!(
        l_lines[0].starts_with("╭───")
            && !l_lines[0].contains("<elided>")
            && !l_lines[0].contains(SESSION),
        "row 0 border is smooth after `l`: {}",
        l_lines[0]
    );
    assert!(
        l_lines[1].contains("z"),
        "corner logo idle z persists after `l`: {}",
        l_lines[1]
    );

    // 3) Pressing `b` (full mode, `boxes_only = false`) hides the corner logo -> 0 extra redraws
    //    over 5 full seconds in idle!
    let (out_b_1s, _) = run_with_params(
        &transcript,
        &params,
        vec![(100, Touch::character('b')), (1_200, Touch::character('q'))],
    );
    let (out_b_6s, _) = run_with_params(
        &transcript,
        &params,
        vec![(100, Touch::character('b')), (6_200, Touch::character('q'))],
    );
    assert_eq!(
        out_b_6s.draws, out_b_1s.draws,
        "in full mode (`boxes_only = false`), idle must cause 0 extra redraws over 5s"
    );

    // 4) Console `/color blue` (contains `l`) does NOT toggle `border_info` and paints outline at (0, 0)!
    let mut script = vec![(100, Touch::character('/'))];
    let mut t = 110;
    for c in "color blue".chars() {
        script.push((t, Touch::character(c)));
        t += 5;
    }
    script.push((
        t,
        Touch::Key {
            key: Key::Enter,
            ctrl: false,
        },
    ));
    script.push((t + 50, Touch::character('q')));
    let (_, buf_console) = run_with_params(&transcript, &params, script);
    let c_lines = buffer_lines(&buf_console);
    assert!(
        c_lines[0].starts_with("╭─ <elided> ─"),
        "typing `l` inside `/color blue` must keep session name on row 0 border: {}",
        c_lines[0]
    );
    assert_eq!(
        buf_console[(0, 0)].fg,
        theme::outline_color(&Theme::default(), Some(&SessionColor::Blue)),
    );
}
