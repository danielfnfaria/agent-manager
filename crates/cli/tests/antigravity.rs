//! Integration tests for Antigravity CLI (`agy`) discovery, incremental reading,
//! subagent tracking, and headless execution.

mod common;

use chrono::{DateTime, TimeDelta, Utc};
use common::*;
use monitor::auto_discovery::detect_with_root;
use monitor::discovery::{
    Precedence, Request, SourceChoice, antigravity_transcript_path, resolve_antigravity,
    resolve_multi, resolve_with_root,
};
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::reader::IncrementalReader;
use monitor::translation::antigravity::AntigravityContext;
use monitor::translation::{FormatTranslator, SourceKind};
use monitor_domain::{AgentId, AgentState, Parent, SessionId, SessionPlatform, Tokens};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime};

const AGY_BASIC_MAIN: &str = "11111111-1111-4111-8111-111111111111";
const AGY_BASIC_DONE: &str = "22222222-2222-4222-8222-222222222222";
const AGY_BASIC_RUN: &str = "33333333-3333-4333-8333-333333333333";

const AGY_NESTED_MAIN: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const AGY_NESTED_CHILD: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const AGY_NESTED_KILLED: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const AGY_NESTED_LEAF: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

const AGY_SWARM_MAIN: &str = "90000000-0000-4000-8000-000000000000";
const AGY_SWARM_KILLED: &str = "90000000-0000-4000-8000-000000000001";
const AGY_SWARM_MONITOR: &str = "90000000-0000-4000-8000-000000000002";
const AGY_SWARM_DEV: &str = "90000000-0000-4000-8000-000000000003";
const AGY_SWARM_HELPER: &str = "90000000-0000-4000-8000-000000000004";
const AGY_SWARM_SUB: &str = "90000000-0000-4000-8000-000000000005";

#[test]
fn discovery_resolves_antigravity_by_project_session_and_file() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    copy_dir(&fixture("agy_basic"), &root);

    // By current_dir matching history.jsonl workspace.
    let chosen = resolve_antigravity(
        &root,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-demo"),
            ..Request::default()
        },
    )
    .unwrap();
    assert_eq!(chosen.source, SourceKind::Antigravity);
    assert_eq!(chosen.session.as_str(), AGY_BASIC_MAIN);
    assert_eq!(chosen.precedence, Precedence::CurrentDirectory);
    assert_eq!(chosen.directory.as_deref(), Some("/Users/dev/proj-demo"));

    // By explicit --session ID.
    let by_id = resolve_antigravity(
        &root,
        &Request {
            session: Some(AGY_BASIC_MAIN.into()),
            current_dir: PathBuf::from("/unrelated"),
            ..Request::default()
        },
    )
    .unwrap();
    assert_eq!(by_id.source, SourceKind::Antigravity);
    assert_eq!(by_id.precedence, Precedence::SessionIdentifier);
    assert_eq!(by_id.directory.as_deref(), Some("/Users/dev/proj-demo"));

    // By explicit --file in Auto mode: auto-detects Antigravity format and extracts session ID.
    let by_file = resolve_multi(
        None,
        Some(&root),
        SourceChoice::Auto,
        &Request {
            file: Some(chosen.path.clone()),
            current_dir: PathBuf::from("/unrelated"),
            ..Request::default()
        },
    )
    .unwrap();
    assert_eq!(by_file.source, SourceKind::Antigravity);
    assert_eq!(by_file.session.as_str(), AGY_BASIC_MAIN);
    assert_eq!(by_file.directory.as_deref(), Some("/Users/dev/proj-demo"));
}

#[test]
fn discovery_correlates_first_turn_without_conversation_id() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    copy_dir(&fixture("agy_first_turn_no_id"), &root);

    let chosen = resolve_antigravity(
        &root,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-new"),
            ..Request::default()
        },
    )
    .unwrap();
    assert_eq!(chosen.source, SourceKind::Antigravity);
    assert_eq!(
        chosen.session.as_str(),
        "55555555-5555-4555-8555-555555555555"
    );
    assert_eq!(chosen.directory.as_deref(), Some("/Users/dev/proj-new"));
}

#[test]
fn discovery_auto_picks_most_recent_between_claude_and_antigravity() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let agy_root = tmp.path().join("agy");
    copy_dir(&fixture("session_basic"), &claude_root);
    copy_dir(&fixture("agy_basic"), &agy_root);

    let claude_transcript = claude_root
        .join("projects/-Users-dev-proj-demo")
        .join(format!("{SESSION}.jsonl"));
    let agy_transcript = antigravity_transcript_path(&agy_root, AGY_BASIC_MAIN);

    let req = Request {
        current_dir: PathBuf::from("/Users/dev/proj-demo"),
        ..Request::default()
    };

    // Antigravity newer -> Auto picks Antigravity.
    mtime_ago(&claude_transcript, 120);
    mtime_ago(&agy_transcript, 5);
    let chosen = resolve_multi(
        Some(&claude_root),
        Some(&agy_root),
        SourceChoice::Auto,
        &req,
    )
    .unwrap();
    assert_eq!(chosen.source, SourceKind::Antigravity);

    // Explicit --source claude still picks Claude even when Antigravity is newer.
    let forced_claude = resolve_multi(
        Some(&claude_root),
        Some(&agy_root),
        SourceChoice::Claude,
        &req,
    )
    .unwrap();
    assert_eq!(forced_claude.source, SourceKind::Claude);

    // Claude newer -> Auto picks Claude.
    mtime_ago(&agy_transcript, 300);
    mtime_ago(&claude_transcript, 2);
    let chosen = resolve_multi(
        Some(&claude_root),
        Some(&agy_root),
        SourceChoice::Auto,
        &req,
    )
    .unwrap();
    assert_eq!(chosen.source, SourceKind::Claude);

    // Explicit --source antigravity still picks Antigravity.
    let forced_agy = resolve_multi(
        Some(&claude_root),
        Some(&agy_root),
        SourceChoice::Antigravity,
        &req,
    )
    .unwrap();
    assert_eq!(forced_agy.source, SourceKind::Antigravity);
}

#[test]
fn observer_tracks_antigravity_basic_session_tokens_and_subagents() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    copy_dir(&fixture("agy_basic"), &root);
    // Keep live transcripts fresh relative to `now()` (the fixture mtime ages over time).
    mtime_ago(&antigravity_transcript_path(&root, AGY_BASIC_MAIN), 2);
    mtime_ago(&antigravity_transcript_path(&root, AGY_BASIC_RUN), 2);

    let chosen = resolve_with_root(
        &root,
        SourceChoice::Auto,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-demo"),
            ..Request::default()
        },
    )
    .unwrap();

    let (_poller, observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();

    let state = observer.state();
    assert_eq!(state.platform(), Some(SessionPlatform::Antigravity));
    assert_eq!(state.session().map(|s| s.as_str()), Some(AGY_BASIC_MAIN));
    assert_eq!(state.directory(), Some("/Users/dev/proj-demo"));
    assert_eq!(state.model(), Some("gemini-4-neon-high"));
    assert_eq!(state.effort(), Some("high"));
    assert_eq!(state.advisor(), None);
    assert!(observer.busy(now()), "turn 2 is still open");

    // Tokens: main (1000+500+600=2100 in, 120+80+140=340 out, 200+1100+1500=2800 cache)
    //       + done child (300+400=700 in, 50+60=110 out, 300 cache)
    //       + run child  (350 in, 45 out, 0 cache)
    assert_eq!(
        state.tokens(),
        Tokens {
            input: 3150,
            output: 495,
            cache_read: 3100,
            cache_creation: 0,
        }
    );

    let tree = observer.tree(now());
    let done = tree
        .agent(&AgentId::new(AGY_BASIC_DONE))
        .expect("done child");
    assert_eq!(done.state, AgentState::Completed);
    assert_eq!(done.kind.as_deref(), Some("research"));
    assert_eq!(done.description.as_deref(), Some("Theme Auditor"));
    assert_eq!(done.model.as_deref(), Some("gemini-4-hydrogen-tiered-high"));
    assert_eq!(done.parent, Parent::Session);
    assert!(!done.assumed_parent);

    let run = tree
        .agent(&AgentId::new(AGY_BASIC_RUN))
        .expect("running child");
    assert_eq!(run.state, AgentState::Running);
    assert_eq!(run.kind.as_deref(), Some("research"));
    assert_eq!(run.description.as_deref(), Some("Layout Auditor"));
    assert_eq!(run.model.as_deref(), Some("gemini-4-neon-high"));
    assert_eq!(run.parent, Parent::Session);
    assert!(!run.assumed_parent);

    // Staleness: when `now` advances past STALENESS_INTERVAL, open child becomes Unknown.
    let future = now() + STALENESS_INTERVAL + TimeDelta::seconds(10);
    let stale_tree = observer.tree(future);
    assert_eq!(
        stale_tree
            .agent(&AgentId::new(AGY_BASIC_RUN))
            .unwrap()
            .state,
        AgentState::Unknown
    );
    assert_eq!(
        stale_tree
            .agent(&AgentId::new(AGY_BASIC_DONE))
            .unwrap()
            .state,
        AgentState::Completed
    );
}

#[test]
fn observer_tracks_nested_killed_and_resumed_antigravity_subagents() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    copy_dir(&fixture("agy_nested"), &root);
    mtime_ago(&antigravity_transcript_path(&root, AGY_NESTED_MAIN), 2);
    mtime_ago(&antigravity_transcript_path(&root, AGY_NESTED_LEAF), 2);

    let chosen = resolve_antigravity(
        &root,
        &Request {
            session: Some(AGY_NESTED_MAIN.into()),
            current_dir: PathBuf::from("/Users/dev/proj-nested"),
            ..Request::default()
        },
    )
    .unwrap();

    let (mut poller, mut observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();

    let tree = observer.tree(now());
    let child = tree.agent(&AgentId::new(AGY_NESTED_CHILD)).expect("child");
    let killed = tree
        .agent(&AgentId::new(AGY_NESTED_KILLED))
        .expect("killed");
    let leaf = tree.agent(&AgentId::new(AGY_NESTED_LEAF)).expect("leaf");

    assert_eq!(child.state, AgentState::Completed);
    assert_eq!(child.depth, 1);
    assert!(
        tree.is_path(&child.id),
        "completed ancestor on path to live leaf"
    );

    assert_eq!(killed.state, AgentState::Interrupted);

    assert_eq!(leaf.state, AgentState::Running);
    assert_eq!(leaf.depth, 2);
    assert_eq!(leaf.parent, Parent::Agent(AgentId::new(AGY_NESTED_CHILD)));
    assert_eq!(leaf.model.as_deref(), Some("gemini-2.5-flash"));

    // Resume the completed child via a new SYSTEM_MESSAGE in its transcript!
    let child_path = antigravity_transcript_path(&root, AGY_NESTED_CHILD);
    append(
        &child_path,
        "{\"step_index\":4,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T08:57:00Z\",\"content\":\"Please continue with part 2\"}\n",
    );
    let round = poller.poll().unwrap();
    observer.update(round);

    let resumed_tree = observer.tree(now());
    assert_eq!(
        resumed_tree
            .agent(&AgentId::new(AGY_NESTED_CHILD))
            .unwrap()
            .state,
        AgentState::Running,
        "resumed child returns to Running without stale completion memory"
    );

    // `manage_subagents kill_all` on main kills both the resumed depth-1 child
    // AND its running depth-2 descendant.
    let main_path = antigravity_transcript_path(&root, AGY_NESTED_MAIN);
    append(
        &main_path,
        "{\"step_index\":6,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T08:57:05Z\",\"tool_calls\":[{\"name\":\"manage_subagents\",\"args\":{\"Action\":\"\\\"kill_all\\\"\"}}]}\n",
    );
    let round = poller.poll().unwrap();
    observer.update(round);

    let killed_tree = observer.tree(now());
    assert_eq!(
        killed_tree
            .agent(&AgentId::new(AGY_NESTED_CHILD))
            .unwrap()
            .state,
        AgentState::Interrupted
    );
    assert_eq!(
        killed_tree
            .agent(&AgentId::new(AGY_NESTED_LEAF))
            .unwrap()
            .state,
        AgentState::Interrupted,
        "kill_all propagates to active depth-2 descendants"
    );
}

#[test]
fn incremental_reader_handles_antigravity_truncated_tail_and_restart() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    copy_dir(&fixture("agy_malformed_and_unknown"), &root);
    let path = antigravity_transcript_path(&root, "66666666-6666-4666-8666-666666666666");

    let mut reader = IncrementalReader::with_translator(
        &path,
        FormatTranslator::antigravity(AntigravityContext {
            session: Some(SessionId::new("66666666-6666-4666-8666-666666666666")),
            directory: None,
            is_subagent: false,
        }),
    );
    let r1 = reader.read_new().unwrap();
    // Line 0 (SessionStart + UserPrompt), line 3 (AssistantTurn + TurnEnd); truncated tail retained.
    assert_eq!(r1.malformed, 2, "invalid json + timestamp without timezone");
    assert_eq!(r1.unrecognized, 1, "FUTURE_UNKNOWN_EVENT");
    assert_eq!(r1.events.len(), 4);

    // Complete the truncated tail!
    append(
        &path,
        "\":false,\"status\":\"DONE\",\"created_at\":\"2026-11-30T08:53:17Z\",\"content\":\"finished tail\"}\n",
    );
    let r2 = reader.read_new().unwrap();
    assert!(!r2.restarted);
    assert_eq!(r2.events.len(), 1);
    assert_eq!(r2.malformed, 2);

    // Replace file with smaller content -> restarted!
    replace_file(
        &path,
        "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T08:53:13Z\",\"content\":\"<USER_REQUEST>\\nFresh\\n</USER_REQUEST>\"}\n",
    );
    let r3 = reader.read_new().unwrap();
    assert!(r3.restarted);
    assert_eq!(r3.malformed, 0);
    assert_eq!(r3.unrecognized, 0);
    assert_eq!(r3.events.len(), 2);
}

#[test]
fn headless_binary_runs_cleanly_on_antigravity_fixture() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    copy_dir(&fixture("agy_basic"), &root);
    mtime_ago(&antigravity_transcript_path(&root, AGY_BASIC_MAIN), 2);
    mtime_ago(&antigravity_transcript_path(&root, AGY_BASIC_RUN), 2);

    let output = Command::new(env!("CARGO_BIN_EXE_agent-manager"))
        .args([
            "--source",
            "antigravity",
            "--root",
            &root.to_string_lossy(),
            "--project",
            "/Users/dev/proj-demo",
            "--headless",
            "--duration",
            "0.1",
            "--interval",
            "50",
        ])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("agents running=1 completed=1 interrupted=0 unknown=0"),
        "{stdout}"
    );
    assert!(stdout.contains("session busy"), "{stdout}");
    assert!(stdout.contains("measurement:"), "{stdout}");
}

#[test]
fn tui_renders_antigravity_title_gemini_families_abbreviation_and_theme() {
    use monitor::tui::config::resolve_theme;
    use monitor::tui::layout::{Snapshot, View, abbreviate_model, layout};
    use monitor::tui::theme::{Family, Role, Theme};
    use ratatui::style::Color;

    // 1. Model family classification
    assert_eq!(
        Family::from_model(Some("gemini-4-neon-high")),
        Family::GeminiPro
    );
    assert_eq!(
        Family::from_model(Some("gemini-2.5-pro")),
        Family::GeminiPro
    );
    assert_eq!(
        Family::from_model(Some("gemini-4-hydrogen-tiered-high")),
        Family::GeminiFlash
    );
    assert_eq!(
        Family::from_model(Some("gemini-2.5-flash")),
        Family::GeminiFlash
    );
    assert_eq!(
        Family::from_model(Some("gemini-2.5-flash-lite")),
        Family::GeminiFlash
    );
    assert_eq!(Family::from_model(Some("gemini-5-helium")), Family::Gemini);
    assert_eq!(Family::from_model(Some("claude-opus-4-6")), Family::Opus);

    // 2. Conservative model abbreviation
    assert_eq!(abbreviate_model("gemini-4-neon-high"), "gem-4-neon");
    assert_eq!(
        abbreviate_model("gemini-4-hydrogen-tiered-high"),
        "gem-4-hydrogen"
    );
    assert_eq!(abbreviate_model("gemini-2.5-pro"), "gem-2.5-pro");
    assert_eq!(
        abbreviate_model("gemini-2.5-flash-lite"),
        "gem-2.5-flash-lite"
    );
    assert_eq!(
        abbreviate_model("gemini-2.5-pro-20260101"),
        "gemini-2.5-pro-20260101"
    );

    // 3. Partial theme with Gemini color keys (no warnings; unspecified keys inherit defaults)
    let (theme, warnings) = resolve_theme(
        r##"
theme = "mine"
[themes.mine]
gemini_pro = "#ff00aa"
gemini_flash = "green"
"##,
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        theme.color(Role::Family(Family::GeminiPro)),
        Color::Rgb(0xff, 0x00, 0xaa)
    );
    assert_eq!(theme.color(Role::Family(Family::GeminiFlash)), Color::Green);
    assert_eq!(
        theme.color(Role::Family(Family::Gemini)),
        Theme::default().gemini
    );
    assert_eq!(
        theme.color(Role::Family(Family::Opus)),
        Theme::default().opus
    );

    // 4. Full rendered TUI frame over agy_basic
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    copy_dir(&fixture("agy_basic"), &root);
    mtime_ago(&antigravity_transcript_path(&root, AGY_BASIC_MAIN), 2);
    mtime_ago(&antigravity_transcript_path(&root, AGY_BASIC_RUN), 2);
    let chosen = resolve_antigravity(
        &root,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-demo"),
            ..Request::default()
        },
    )
    .unwrap();
    let (_poller, observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    let snap = Snapshot::from_observer(&observer, theme, View::default(), now(), Some(0.2));
    let frame = layout(&snap, 120, 30);
    let full_text = frame.total_text();

    assert!(
        full_text.contains("Antigravity"),
        "title bar identifies Antigravity:\n{full_text}"
    );
    assert!(
        !full_text.contains("Claude Code"),
        "never mislabels Antigravity as Claude Code"
    );
    assert!(
        full_text.contains("gemini-pro"),
        "legend lists gemini-pro:\n{full_text}"
    );
    assert!(
        full_text.contains("gemini-flash"),
        "legend lists gemini-flash:\n{full_text}"
    );
    assert!(
        !full_text.contains("opus"),
        "legend omits absent Claude families"
    );
    assert!(
        full_text.contains("gem-4-neon"),
        "abbreviated Gemini model shown:\n{full_text}"
    );
    assert!(
        full_text.contains("high") && full_text.contains("▮▮▮▯▯"),
        "effort extracted from model suffix renders with graphic:\n{full_text}"
    );
    assert!(
        full_text.contains("✦ Gemini  session "),
        "top bar starts with Gemini logo badge:\n{full_text}"
    );

    // 5. Distinct top bar colors & logos for Claude Code vs Antigravity (default + custom theme)
    let claude_tmp = TempDir::new();
    let claude_transcript = copy_session(&claude_tmp, "session_basic");
    let (_p, claude_obs) = Observer::start(
        &claude_transcript,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    let claude_snap =
        Snapshot::from_observer(&claude_obs, Theme::default(), View::default(), now(), None);
    let claude_frame = layout(&claude_snap, 120, 30);
    assert!(
        claude_frame.total_text().contains("✻ Claude  session "),
        "Claude top bar starts with Claude logo badge:\n{}",
        claude_frame.total_text()
    );
    assert_eq!(claude_frame.bands[0].background, Color::Magenta);
    assert_eq!(claude_frame.bands[0].foreground, Color::Black);

    let agy_default_snap =
        Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
    let agy_default_frame = layout(&agy_default_snap, 120, 30);
    assert_eq!(agy_default_frame.bands[0].background, Color::Blue);
    assert_eq!(agy_default_frame.bands[0].foreground, Color::Black);
    // Bottom status bar keeps the neutral bar_background (Black).
    assert_eq!(agy_default_frame.bands[1].background, Color::Black);
}

#[test]
fn observer_tracks_antigravity_swarm_workers_lifecycle_and_nesting() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    copy_dir(&fixture("agy_swarm"), &root);
    for id in [
        AGY_SWARM_MAIN,
        AGY_SWARM_KILLED,
        AGY_SWARM_MONITOR,
        AGY_SWARM_DEV,
        AGY_SWARM_HELPER,
        AGY_SWARM_SUB,
    ] {
        mtime_ago(&antigravity_transcript_path(&root, id), 2);
    }

    let chosen = resolve_antigravity(
        &root,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-swarm"),
            ..Request::default()
        },
    )
    .unwrap();

    let (mut poller, mut observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();

    // `[board] the latest message is #4` SYSTEM_MESSAGE is recognized cleanly.
    assert_eq!(observer.state().unrecognized(), 0);
    assert_eq!(observer.malformed(), 0);

    let tree = observer.tree(now());
    assert_eq!(tree.len(), 5, "3 depth-1 workers + 2 depth-2 children");

    // 1. Killed worker (`code-scout`) transitions to Interrupted even though it had called `swarm_wait`.
    let scout = tree
        .agent(&AgentId::new(AGY_SWARM_KILLED))
        .expect("code-scout");
    assert_eq!(scout.state, AgentState::Interrupted);
    assert_eq!(scout.kind.as_deref(), Some("swarm"));
    assert_eq!(scout.description.as_deref(), Some("code-scout"));
    assert_eq!(scout.model.as_deref(), Some("gemini-4-neon-high"));
    assert_eq!(scout.parent, Parent::Session);
    assert!(!scout.assumed_parent);
    assert_eq!(scout.depth, 1);

    // 2. Waiting worker (`monitor`, parked on `swarm_wait` even with a daemon cron) is Completed.
    let monitor = tree
        .agent(&AgentId::new(AGY_SWARM_MONITOR))
        .expect("monitor");
    assert_eq!(monitor.state, AgentState::Completed);
    assert_eq!(monitor.kind.as_deref(), Some("swarm"));
    assert_eq!(monitor.description.as_deref(), Some("monitor"));
    assert_eq!(
        monitor.model.as_deref(),
        Some("gemini-4-hydrogen-tiered-high")
    );
    assert_eq!(monitor.parent, Parent::Session);
    assert!(!monitor.assumed_parent);

    // 3. Actively working worker (`discovery-dev`) is Running at depth 1.
    let dev = tree
        .agent(&AgentId::new(AGY_SWARM_DEV))
        .expect("discovery-dev");
    assert_eq!(dev.state, AgentState::Running);
    assert_eq!(dev.kind.as_deref(), Some("swarm"));
    assert_eq!(dev.description.as_deref(), Some("discovery-dev"));
    assert_eq!(dev.model.as_deref(), Some("gemini-4-neon-high"));
    assert_eq!(dev.parent, Parent::Session);
    assert!(!dev.assumed_parent);
    assert_eq!(dev.depth, 1);

    // 4. Nested swarm helper (`helper-auditor`) spawned by `discovery-dev` appears at depth 2.
    let helper = tree
        .agent(&AgentId::new(AGY_SWARM_HELPER))
        .expect("helper-auditor");
    assert_eq!(helper.state, AgentState::Running);
    assert_eq!(helper.kind.as_deref(), Some("swarm"));
    assert_eq!(helper.description.as_deref(), Some("helper-auditor"));
    assert_eq!(
        helper.model.as_deref(),
        Some("gemini-4-hydrogen-tiered-high")
    );
    assert_eq!(helper.parent, Parent::Agent(AgentId::new(AGY_SWARM_DEV)));
    assert!(!helper.assumed_parent);
    assert_eq!(helper.depth, 2);

    // 5. Nested `invoke_subagent` child (`Path Verifier`) spawned by `discovery-dev` appears at depth 2.
    let sub = tree
        .agent(&AgentId::new(AGY_SWARM_SUB))
        .expect("sub-verifier");
    assert_eq!(sub.state, AgentState::Running);
    assert_eq!(sub.kind.as_deref(), Some("research"));
    assert_eq!(sub.description.as_deref(), Some("Path Verifier"));
    assert_eq!(sub.model.as_deref(), Some("gemini-2.5-flash"));
    assert_eq!(sub.parent, Parent::Agent(AgentId::new(AGY_SWARM_DEV)));
    assert!(!sub.assumed_parent);
    assert_eq!(sub.depth, 2);

    // Counts: running=3 (dev, helper, sub), completed=1 (monitor), interrupted=1 (code-scout).
    let counts = tree.counts();
    assert_eq!(
        (
            counts.running,
            counts.completed,
            counts.interrupted,
            counts.unknown
        ),
        (3, 1, 1, 0)
    );

    // 6. TUI renders the active swarm tree with roster names and zero unrecognized lines.
    {
        use monitor::tui::layout::{Snapshot, View, layout};
        use monitor::tui::theme::Theme;
        let snap =
            Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
        let frame = layout(&snap, 140, 30);
        let text = frame.total_text();
        assert!(
            !text.contains("(no agents running)"),
            "active swarm workers must render in tree:\n{text}"
        );
        assert!(
            text.contains("discovery-dev"),
            "tree shows discovery-dev:\n{text}"
        );
        assert!(
            text.contains("helper-auditor"),
            "tree shows nested helper-auditor:\n{text}"
        );
        assert!(
            text.contains("active 3 · done 1 · stopped 1"),
            "footer reflects swarm counts:\n{text}"
        );
        assert!(
            text.contains("unrecognized lines 0"),
            "footer reports zero unrecognized lines:\n{text}"
        );
    }

    // 7. Waking `monitor` with a cron tick transitions it back to Running; next `swarm_wait` returns it to Completed.
    let monitor_path = antigravity_transcript_path(&root, AGY_SWARM_MONITOR);
    append(
        &monitor_path,
        "{\"step_index\":5,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:19:00Z\",\"content\":\"<SYSTEM_MESSAGE>\\n[Message] timestamp=2026-11-30T11:19:00Z sender=90000000-0000-4000-8000-000000000002/task-2 content=[monitor] tick\\n</SYSTEM_MESSAGE>\"}\n",
    );
    observer.update(poller.poll().unwrap());
    assert_eq!(
        observer
            .tree(now())
            .agent(&AgentId::new(AGY_SWARM_MONITOR))
            .unwrap()
            .state,
        AgentState::Running,
        "woken swarm worker transitions back to Running"
    );

    append(
        &monitor_path,
        "{\"step_index\":6,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:19:02Z\",\"model\":\"gemini-4-hydrogen-tiered-high\",\"tool_calls\":[{\"name\":\"swarm_wait\",\"args\":{\"mentions_only\":\"true\",\"since\":\"8\"}}]}\n",
    );
    observer.update(poller.poll().unwrap());
    assert_eq!(
        observer
            .tree(now())
            .agent(&AgentId::new(AGY_SWARM_MONITOR))
            .unwrap()
            .state,
        AgentState::Completed,
        "worker calling swarm_wait returns to Completed"
    );

    // 8. Killing `discovery-dev` marks it Interrupted and interrupts its non-swarm subagent,
    //    while its swarm helper (`helper-auditor`) stays Running (making `discovery-dev` a passthrough path).
    let main_path = antigravity_transcript_path(&root, AGY_SWARM_MAIN);
    append(
        &main_path,
        "{\"step_index\":10,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:19:10Z\",\"content\":\"Created At: 2026-11-30T08:19:10-03:00\\n{\\\"status\\\":\\\"killed\\\",\\\"name\\\":\\\"discovery-dev\\\"}\"}\n",
    );
    observer.update(poller.poll().unwrap());
    let after_kill = observer.tree(now());
    assert_eq!(
        after_kill
            .agent(&AgentId::new(AGY_SWARM_DEV))
            .unwrap()
            .state,
        AgentState::Interrupted
    );
    assert_eq!(
        after_kill
            .agent(&AgentId::new(AGY_SWARM_SUB))
            .unwrap()
            .state,
        AgentState::Interrupted,
        "non-swarm subagent of killed worker is interrupted"
    );
    assert_eq!(
        after_kill
            .agent(&AgentId::new(AGY_SWARM_HELPER))
            .unwrap()
            .state,
        AgentState::Running,
        "swarm helper survives killing its adder"
    );
    assert!(
        after_kill.is_path(&AgentId::new(AGY_SWARM_DEV)),
        "stopped discovery-dev stays on path to live swarm helper"
    );
}

#[test]
fn observer_tracks_batch_swarm_add_workers() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    let main_id = "91000000-0000-4000-8000-000000000000";
    let w1_id = "91000000-0000-4000-8000-000000000001";
    let w2_id = "91000000-0000-4000-8000-000000000002";

    let main_path = antigravity_transcript_path(&root, main_id);
    std::fs::create_dir_all(main_path.parent().unwrap()).unwrap();
    std::fs::write(
        root.join("history.jsonl"),
        format!("{{\"display\":\"/swarm shard\",\"timestamp\":1796037200000,\"workspace\":\"/Users/dev/proj-batch\",\"conversationId\":\"{main_id}\"}}\n"),
    )
    .unwrap();
    std::fs::write(
        &main_path,
        format!(
            "{{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:20:00Z\",\"content\":\"<USER_REQUEST>\\n/swarm shard\\n</USER_REQUEST>\"}}\n\
             {{\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:20:01Z\",\"model\":\"gemini-4-neon-high\",\"tool_calls\":[{{\"name\":\"swarm\",\"args\":{{\"action\":\"\\\"add\\\"\",\"name\":\"\\\"shard\\\"\",\"tasks\":\"[\\\"a\\\",\\\"b\\\"]\"}}}}]}}\n\
             {{\"step_index\":2,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:20:02Z\",\"content\":\"Created At: 2026-11-30T08:20:02-03:00\\n{{\\\"status\\\":\\\"added\\\",\\\"model\\\":\\\"gemini-4-neon-high\\\",\\\"workers\\\":[{{\\\"name\\\":\\\"shard-1\\\",\\\"conversation_id\\\":\\\"{w1_id}\\\"}},{{\\\"name\\\":\\\"shard-2\\\",\\\"conversation_id\\\":\\\"{w2_id}\\\"}}]}}\"}}\n"
        ),
    )
    .unwrap();
    for wid in [w1_id, w2_id] {
        let p = antigravity_transcript_path(&root, wid);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            "{\"step_index\":0,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:20:03Z\",\"content\":\"Start shard\"}\n",
        )
        .unwrap();
        mtime_ago(&p, 2);
    }
    mtime_ago(&main_path, 2);

    let chosen = resolve_antigravity(
        &root,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-batch"),
            ..Request::default()
        },
    )
    .unwrap();
    let (_poller, observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    let tree = observer.tree(now());
    assert_eq!(tree.len(), 2);
    for (wid, expected_name) in [(w1_id, "shard-1"), (w2_id, "shard-2")] {
        let node = tree.agent(&AgentId::new(wid)).expect(expected_name);
        assert_eq!(node.state, AgentState::Running);
        assert_eq!(node.kind.as_deref(), Some("swarm"));
        assert_eq!(node.description.as_deref(), Some(expected_name));
        assert_eq!(node.model.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(node.parent, Parent::Session);
        assert!(!node.assumed_parent);
    }
}

fn swarm_members_path(root: &std::path::Path, main_id: &str) -> PathBuf {
    root.join("brain")
        .join(main_id)
        .join(".system_generated")
        .join("swarm")
        .join("members.json")
}

#[test]
fn observer_discovers_errored_swarm_add_workers_from_members_json() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    let main_id = "92000000-0000-4000-8000-000000000000";
    let tui_id = "92000000-0000-4000-8000-000000000001";
    let launch_id = "92000000-0000-4000-8000-000000000002";

    let main_path = antigravity_transcript_path(&root, main_id);
    std::fs::create_dir_all(main_path.parent().unwrap()).unwrap();
    std::fs::write(
        root.join("history.jsonl"),
        format!("{{\"display\":\"/swarm build\",\"timestamp\":1796037200000,\"workspace\":\"/Users/dev/proj-roster\",\"conversationId\":\"{main_id}\"}}\n"),
    )
    .unwrap();

    // Both `swarm add` tool responses have status=ERROR so `SwarmWorkerAdded` is never emitted.
    // The main turn closes at step 5 so `auto_discovery` can only treat the session as active
    // if it discovers the running workers via `members.json`.
    std::fs::write(
        &main_path,
        "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:25:00Z\",\"content\":\"<USER_REQUEST>\\n/swarm build\\n</USER_REQUEST>\"}\n\
         {\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:25:01Z\",\"model\":\"gemini-4-neon-high\",\"tool_calls\":[{\"name\":\"swarm\",\"args\":{\"action\":\"\\\"add\\\"\",\"name\":\"\\\"tui-author\\\"\"}}]}\n\
         {\"step_index\":2,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"ERROR\",\"created_at\":\"2026-11-30T11:25:02Z\",\"error\":\"transient worktree warning\"}\n\
         {\"step_index\":3,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:25:03Z\",\"model\":\"gemini-4-neon-high\",\"tool_calls\":[{\"name\":\"swarm\",\"args\":{\"action\":\"\\\"add\\\"\",\"name\":\"\\\"launch-author\\\"\"}}]}\n\
         {\"step_index\":4,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"ERROR\",\"created_at\":\"2026-11-30T11:25:04Z\",\"error\":\"transient worktree warning\"}\n\
         {\"step_index\":5,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:25:05Z\",\"model\":\"gemini-4-neon-high\",\"response\":\"Waiting on workers.\"}\n",
    )
    .unwrap();

    let members_file = swarm_members_path(&root, main_id);
    std::fs::create_dir_all(members_file.parent().unwrap()).unwrap();
    std::fs::write(
        &members_file,
        format!(
            r#"{{
  "title": "tmux launch integration",
  "members": {{
    "coordinator": {{
      "conversation_id": "{main_id}",
      "role": "coordinator",
      "killed": false,
      "phase": "RUNNING"
    }},
    "tui-author": {{
      "conversation_id": "{tui_id}",
      "role": "worker",
      "killed": false,
      "phase": "RUNNING",
      "desired_state": "RUNNING",
      "applied_model": "gemini-4-neon-high",
      "model": "gemini-fallback",
      "desired_model": "gemini-desired"
    }},
    "launch-author": {{
      "conversation_id": "{launch_id}",
      "role": "worker",
      "killed": false,
      "phase": "RUNNING",
      "desired_state": "RUNNING",
      "applied_model": "",
      "model": "",
      "desired_model": "gemini-4-hydrogen-tiered-high"
    }}
  }}
}}"#
        ),
    )
    .unwrap();

    let tui_path = antigravity_transcript_path(&root, tui_id);
    std::fs::create_dir_all(tui_path.parent().unwrap()).unwrap();
    std::fs::write(
        &tui_path,
        "{\"step_index\":0,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:25:06Z\",\"content\":\"Build TUI\"}\n\
         {\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:25:07Z\",\"model\":\"gemini-4-neon-high\",\"input_tokens\":420,\"output_tokens\":80,\"cache_read_tokens\":100,\"tool_calls\":[{\"name\":\"read_file\",\"args\":{\"Path\":\"\\\"app/src/lib.rs\\\"\"}}]}\n",
    )
    .unwrap();

    let launch_path = antigravity_transcript_path(&root, launch_id);
    std::fs::create_dir_all(launch_path.parent().unwrap()).unwrap();
    std::fs::write(
        &launch_path,
        "{\"step_index\":0,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:25:06Z\",\"content\":\"Build launcher\"}\n",
    )
    .unwrap();

    mtime_ago(&main_path, 2);
    mtime_ago(&tui_path, 2);
    mtime_ago(&launch_path, 2);

    let chosen = resolve_antigravity(
        &root,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-roster"),
            ..Request::default()
        },
    )
    .unwrap();
    let (_poller, observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();

    let tree = observer.tree(now());
    assert_eq!(
        tree.len(),
        2,
        "coordinator skipped; both errored-add workers discovered"
    );

    let tui = tree.agent(&AgentId::new(tui_id)).expect("tui-author");
    assert_eq!(tui.state, AgentState::Running);
    assert_eq!(tui.kind.as_deref(), Some("swarm"));
    assert_eq!(tui.description.as_deref(), Some("tui-author"));
    assert_eq!(tui.model.as_deref(), Some("gemini-4-neon-high"));
    assert_eq!(tui.parent, Parent::Session);
    assert!(!tui.assumed_parent);
    assert_eq!(tui.depth, 1);
    assert_eq!(
        tui.start,
        Some("2026-11-30T11:25:01Z".parse::<DateTime<Utc>>().unwrap()),
        "start linked from earlier SwarmAddRequested"
    );
    assert!(tui.activity > 0, "worker transcript activity counted");

    let launch = tree.agent(&AgentId::new(launch_id)).expect("launch-author");
    assert_eq!(launch.state, AgentState::Running);
    assert_eq!(launch.kind.as_deref(), Some("swarm"));
    assert_eq!(launch.description.as_deref(), Some("launch-author"));
    assert_eq!(
        launch.model.as_deref(),
        Some("gemini-4-hydrogen-tiered-high"),
        "falls back applied_model -> model -> desired_model"
    );
    assert_eq!(launch.parent, Parent::Session);
    assert!(!launch.assumed_parent);
    assert_eq!(
        launch.start,
        Some("2026-11-30T11:25:03Z".parse::<DateTime<Utc>>().unwrap())
    );

    assert_eq!(
        observer.state().tokens(),
        Tokens {
            input: 420,
            output: 80,
            cache_read: 100,
            cache_creation: 0,
        },
        "tokens from errored-add worker transcript are accumulated"
    );

    // `--auto` also treats the session as active via the running errored-add worker.
    let detected = detect_with_root(
        &root,
        SourceChoice::Antigravity,
        &PathBuf::from("/Users/dev/proj-roster"),
        None,
        SystemTime::now(),
        Duration::from_secs(300),
    )
    .unwrap();
    assert_eq!(detected.chosen.session.as_str(), main_id);
    assert!(
        detected.active,
        "auto_discovery must count running errored-add swarm workers as active"
    );
}

#[test]
fn observer_places_nested_added_by_swarm_helper_at_depth_2() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    let main_id = "93000000-0000-4000-8000-000000000000";
    let worker_id = "93000000-0000-4000-8000-000000000001";
    let helper_id = "93000000-0000-4000-8000-000000000002";

    let main_path = antigravity_transcript_path(&root, main_id);
    std::fs::create_dir_all(main_path.parent().unwrap()).unwrap();
    std::fs::write(
        root.join("history.jsonl"),
        format!("{{\"display\":\"/swarm nested\",\"timestamp\":1796037200000,\"workspace\":\"/Users/dev/proj-nested-roster\",\"conversationId\":\"{main_id}\"}}\n"),
    )
    .unwrap();
    std::fs::write(
        &main_path,
        "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:30:00Z\",\"content\":\"<USER_REQUEST>\\n/swarm nested\\n</USER_REQUEST>\"}\n\
         {\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:30:01Z\",\"model\":\"gemini-4-neon-high\",\"tool_calls\":[{\"name\":\"swarm\",\"args\":{\"action\":\"\\\"add\\\"\",\"name\":\"\\\"parent-worker\\\"\"}}]}\n\
         {\"step_index\":2,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"ERROR\",\"created_at\":\"2026-11-30T11:30:02Z\",\"error\":\"add error\"}\n",
    )
    .unwrap();

    let worker_path = antigravity_transcript_path(&root, worker_id);
    std::fs::create_dir_all(worker_path.parent().unwrap()).unwrap();
    std::fs::write(
        &worker_path,
        "{\"step_index\":0,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:30:03Z\",\"content\":\"Work\"}\n\
         {\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:30:04Z\",\"model\":\"gemini-4-neon-high\",\"tool_calls\":[{\"name\":\"swarm\",\"args\":{\"action\":\"\\\"add\\\"\",\"name\":\"\\\"sub-helper\\\"\"}}]}\n\
         {\"step_index\":2,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"ERROR\",\"created_at\":\"2026-11-30T11:30:05Z\",\"error\":\"helper add error\"}\n",
    )
    .unwrap();

    let helper_path = antigravity_transcript_path(&root, helper_id);
    std::fs::create_dir_all(helper_path.parent().unwrap()).unwrap();
    std::fs::write(
        &helper_path,
        "{\"step_index\":0,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:30:06Z\",\"content\":\"Assist\"}\n",
    )
    .unwrap();

    let members_file = swarm_members_path(&root, main_id);
    std::fs::create_dir_all(members_file.parent().unwrap()).unwrap();
    std::fs::write(
        &members_file,
        format!(
            r#"{{
  "members": {{
    "sub-helper": {{
      "conversation_id": "{helper_id}",
      "role": "worker",
      "added_by": "parent-worker",
      "killed": false,
      "phase": "RUNNING",
      "model": "gemini-4-hydrogen-tiered-high"
    }},
    "parent-worker": {{
      "conversation_id": "{worker_id}",
      "role": "worker",
      "added_by": "coordinator",
      "killed": false,
      "phase": "RUNNING",
      "model": "gemini-4-neon-high"
    }}
  }}
}}"#
        ),
    )
    .unwrap();

    mtime_ago(&main_path, 2);
    mtime_ago(&worker_path, 2);
    mtime_ago(&helper_path, 2);

    let chosen = resolve_antigravity(
        &root,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-nested-roster"),
            ..Request::default()
        },
    )
    .unwrap();
    let (_poller, observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();

    let tree = observer.tree(now());
    assert_eq!(tree.len(), 2);

    let worker = tree.agent(&AgentId::new(worker_id)).expect("parent-worker");
    assert_eq!(worker.depth, 1);
    assert_eq!(worker.parent, Parent::Session);
    assert!(!worker.assumed_parent);
    assert_eq!(worker.state, AgentState::Running);

    let helper = tree.agent(&AgentId::new(helper_id)).expect("sub-helper");
    assert_eq!(helper.depth, 2);
    assert_eq!(helper.parent, Parent::Agent(AgentId::new(worker_id)));
    assert!(!helper.assumed_parent);
    assert_eq!(helper.state, AgentState::Running);
    assert_eq!(
        helper.model.as_deref(),
        Some("gemini-4-hydrogen-tiered-high")
    );
    assert_eq!(
        helper.start,
        Some("2026-11-30T11:30:04Z".parse::<DateTime<Utc>>().unwrap())
    );
}

#[test]
fn observer_marks_swarm_worker_interrupted_from_members_json_killed_fields() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    let main_id = "94000000-0000-4000-8000-000000000000";
    let w1_id = "94000000-0000-4000-8000-000000000001";
    let w2_id = "94000000-0000-4000-8000-000000000002";
    let w3_id = "94000000-0000-4000-8000-000000000003";

    let main_path = antigravity_transcript_path(&root, main_id);
    std::fs::create_dir_all(main_path.parent().unwrap()).unwrap();
    std::fs::write(
        root.join("history.jsonl"),
        format!("{{\"display\":\"/swarm kill\",\"timestamp\":1796037200000,\"workspace\":\"/Users/dev/proj-killed-roster\",\"conversationId\":\"{main_id}\"}}\n"),
    )
    .unwrap();
    std::fs::write(
        &main_path,
        "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:35:00Z\",\"content\":\"<USER_REQUEST>\\n/swarm kill\\n</USER_REQUEST>\"}\n",
    )
    .unwrap();

    for wid in [w1_id, w2_id, w3_id] {
        let p = antigravity_transcript_path(&root, wid);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            "{\"step_index\":0,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:35:01Z\",\"content\":\"Running\"}\n",
        )
        .unwrap();
        mtime_ago(&p, 2);
    }
    mtime_ago(&main_path, 2);

    let members_file = swarm_members_path(&root, main_id);
    std::fs::create_dir_all(members_file.parent().unwrap()).unwrap();
    std::fs::write(
        &members_file,
        format!(
            r#"{{
  "members": {{
    "live-then-killed": {{
      "conversation_id": "{w1_id}",
      "role": "worker",
      "killed": false,
      "phase": "RUNNING",
      "desired_state": "RUNNING",
      "model": "gemini-4-neon-high"
    }},
    "killed-by-phase": {{
      "conversation_id": "{w2_id}",
      "role": "worker",
      "killed": false,
      "phase": "KILLED",
      "desired_state": "RUNNING",
      "model": "gemini-4-neon-high"
    }},
    "killed-by-desired": {{
      "conversation_id": "{w3_id}",
      "role": "worker",
      "killed": false,
      "phase": "RUNNING",
      "desired_state": "KILLED",
      "model": "gemini-4-neon-high"
    }}
  }}
}}"#
        ),
    )
    .unwrap();
    mtime_ago(&members_file, 10);

    let chosen = resolve_antigravity(
        &root,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-killed-roster"),
            ..Request::default()
        },
    )
    .unwrap();
    let (mut poller, mut observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();

    let tree = observer.tree(now());
    assert_eq!(
        tree.agent(&AgentId::new(w1_id)).unwrap().state,
        AgentState::Running
    );
    assert_eq!(
        tree.agent(&AgentId::new(w2_id)).unwrap().state,
        AgentState::Interrupted
    );
    assert_eq!(
        tree.agent(&AgentId::new(w3_id)).unwrap().state,
        AgentState::Interrupted
    );

    // Update `members.json` to mark `live-then-killed` as `killed: true` with no transcript changes.
    let rev_before = observer.revision();
    replace_file(
        &members_file,
        &format!(
            r#"{{
  "members": {{
    "live-then-killed": {{
      "conversation_id": "{w1_id}",
      "role": "worker",
      "killed": true,
      "phase": "KILLED",
      "desired_state": "KILLED",
      "model": "gemini-4-neon-high"
    }},
    "killed-by-phase": {{
      "conversation_id": "{w2_id}",
      "role": "worker",
      "killed": false,
      "phase": "KILLED",
      "desired_state": "RUNNING",
      "model": "gemini-4-neon-high"
    }},
    "killed-by-desired": {{
      "conversation_id": "{w3_id}",
      "role": "worker",
      "killed": false,
      "phase": "RUNNING",
      "desired_state": "KILLED",
      "model": "gemini-4-neon-high"
    }}
  }}
}}"#
        ),
    );
    mtime_ago(&members_file, 1);

    observer.update(poller.poll().unwrap());
    assert!(
        observer.revision() > rev_before,
        "roster kill update must advance observer revision"
    );
    assert_eq!(
        observer
            .tree(now())
            .agent(&AgentId::new(w1_id))
            .unwrap()
            .state,
        AgentState::Interrupted,
        "killed: true in members.json marks worker Interrupted without kill transcript line"
    );
}

#[test]
fn observer_ignores_missing_and_malformed_swarm_members_json() {
    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    let main_id = "95000000-0000-4000-8000-000000000000";
    let w1_id = "95000000-0000-4000-8000-000000000001";

    let main_path = antigravity_transcript_path(&root, main_id);
    std::fs::create_dir_all(main_path.parent().unwrap()).unwrap();
    std::fs::write(
        root.join("history.jsonl"),
        format!("{{\"display\":\"/swarm partial\",\"timestamp\":1796037200000,\"workspace\":\"/Users/dev/proj-malformed-roster\",\"conversationId\":\"{main_id}\"}}\n"),
    )
    .unwrap();
    std::fs::write(
        &main_path,
        "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:40:00Z\",\"content\":\"<USER_REQUEST>\\n/swarm partial\\n</USER_REQUEST>\"}\n",
    )
    .unwrap();
    mtime_ago(&main_path, 2);

    let chosen = resolve_antigravity(
        &root,
        &Request {
            current_dir: PathBuf::from("/Users/dev/proj-malformed-roster"),
            ..Request::default()
        },
    )
    .unwrap();

    // 1. Missing `members.json` is gracefully ignored.
    let (mut poller, mut observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    assert_eq!(observer.tree(now()).len(), 0);
    assert!(observer.failures().is_empty());
    assert_eq!(observer.malformed(), 0);

    // 2. Malformed/partial `members.json` is gracefully ignored and does not cache the stamp.
    let members_file = swarm_members_path(&root, main_id);
    std::fs::create_dir_all(members_file.parent().unwrap()).unwrap();
    let valid_json = format!(
        r#"{{"members":{{"recovered":{{"conversation_id":"{w1_id}","role":"worker","killed":false,"model":"gemini-4-neon-high"}}}}}}"#
    );
    // Write a malformed payload with the exact same byte length and mtime to prove
    // parse failure never caches `(mtime, len)`.
    let malformed_json = "{".repeat(valid_json.len());
    std::fs::write(&members_file, &malformed_json).unwrap();
    mtime_ago(&members_file, 5);

    observer.update(poller.poll().unwrap());
    assert_eq!(observer.tree(now()).len(), 0);
    assert!(observer.failures().is_empty());
    assert_eq!(observer.malformed(), 0);

    // 3. Once valid JSON lands (even with identical length & mtime), the next poll recovers.
    let worker_path = antigravity_transcript_path(&root, w1_id);
    std::fs::create_dir_all(worker_path.parent().unwrap()).unwrap();
    std::fs::write(
        &worker_path,
        "{\"step_index\":0,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-11-30T11:40:02Z\",\"content\":\"Recovered\"}\n",
    )
    .unwrap();
    mtime_ago(&worker_path, 2);

    replace_file(&members_file, &valid_json);
    mtime_ago(&members_file, 5);

    observer.update(poller.poll().unwrap());
    let tree = observer.tree(now());
    let recovered = tree
        .agent(&AgentId::new(w1_id))
        .expect("worker recovered after valid members.json");
    assert_eq!(recovered.state, AgentState::Running);
    assert_eq!(recovered.description.as_deref(), Some("recovered"));
    assert_eq!(recovered.model.as_deref(), Some("gemini-4-neon-high"));
}
