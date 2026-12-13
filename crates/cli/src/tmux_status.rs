//! Compact one-line Fluxo B agent flow widget for the tmux status bar
//! (`agent-manager tmux-status`).
//!
//! Renders the live session root and its sub-agent tree in a single line:
//! - `agy ◉` — main session busy, no sub-agents
//! - `agy ◉┈●●○` — main busy, 2 sub-agents running, 1 completed
//! - `agy ◉┈●○┈●` — multi-depth delegation (root → depth 1 → depth 2)
//! - `claude ◉┈●✕○` — one sub-agent interrupted
//! - `agy ○┈○○○` — main idle, all sub-agents completed
//!
//! Shape always carries state (`◉` root busy, `●` running, `○` idle/done,
//! `✕` interrupted, `?` unknown); color reinforces it (either by state or by
//! model family). Strictly read-only on disk.

use crate::cli::{StatusColorMode, TmuxStatusOptions};
use crate::launch;
use chrono::{DateTime, Utc};
use monitor::auto_discovery;
use monitor::discovery::{
    ChosenSession, Request, SourceChoice, WaitFilter, resolve_all, resolve_with_root,
    try_resolve_waiting_all, try_resolve_waiting_with_root,
};
use monitor::observer::{Observer, STALENESS_INTERVAL, now};
use monitor::opencode::default_opencode_root;
use monitor::polling::POLL_INTERVAL;
use monitor::translation::SourceKind;
use monitor::tui::theme::Family;
use monitor_domain::{AgentState, AgentView, SessionPlatform};
use std::collections::{BTreeMap, HashSet};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

const ROOT_BUSY_GLYPH: char = '◉';
const ROOT_IDLE_GLYPH: char = '○';
const RUNNING_GLYPH: char = '●';
const COMPLETED_GLYPH: char = '○';
const INTERRUPTED_GLYPH: char = '✕';
const UNKNOWN_GLYPH: char = '?';
const CONNECTOR_GLYPH: char = '┈';

const DIM_CONNECTOR_COLOR: &str = "colour245";
const DIM_IDLE_COLOR: &str = "colour250";

/// One sub-agent dot in the Fluxo B status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDot {
    pub state: AgentState,
    pub model: Option<String>,
}

/// Pure snapshot formatted into the Fluxo B tmux status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub platform: SessionPlatform,
    pub busy: bool,
    pub main_model: Option<String>,
    /// Sub-agent dots grouped by tree depth (`levels[0]` = depth 1, `levels[1]` = depth 2, ...).
    pub levels: Vec<Vec<AgentDot>>,
}

impl StatusSnapshot {
    pub fn from_observer(
        platform: SessionPlatform,
        observer: &Observer,
        now: DateTime<Utc>,
    ) -> Self {
        let busy = observer.busy(now);
        let main_model = observer.state().model().map(str::to_owned);
        let tree = observer.tree(now);

        let mut by_depth: BTreeMap<u32, Vec<&AgentView>> = BTreeMap::new();
        for agent in tree.agents() {
            by_depth.entry(agent.depth).or_default().push(agent);
        }
        let levels = by_depth
            .into_values()
            .map(|mut group| {
                group.sort_by(|a, b| (a.start, &a.id).cmp(&(b.start, &b.id)));
                group
                    .into_iter()
                    .map(|a| AgentDot {
                        state: a.state,
                        model: a.model.clone(),
                    })
                    .collect()
            })
            .collect();

        Self {
            platform,
            busy,
            main_model,
            levels,
        }
    }
}

/// Session correlation hints extracted from a launched pane's `@am_monitor_argv`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionHint {
    pub source: Option<SourceChoice>,
    pub session: Option<String>,
    pub project: Option<PathBuf>,
    pub wait_new: bool,
    pub after_ms: Option<i64>,
    pub exclude_sessions: Vec<String>,
}

/// Parses `--source`, `--session`, `--project`, `--wait-new`, `--after`, and `--exclude-session`
/// from saved `@am_monitor_argv`.
pub fn extract_session_hint(argv: &[String]) -> SessionHint {
    let mut hint = SessionHint::default();
    let mut iter = argv.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--source" => {
                if let Some(val) = iter.next() {
                    hint.source = match val.as_str() {
                        "auto" => Some(SourceChoice::Auto),
                        "claude" => Some(SourceChoice::Claude),
                        "antigravity" | "agy" => Some(SourceChoice::Antigravity),
                        "opencode" => Some(SourceChoice::OpenCode),
                        _ => hint.source,
                    };
                }
            }
            "--session" => {
                if let Some(val) = iter.next() {
                    if !val.trim().is_empty() {
                        hint.session = Some(val.clone());
                    }
                }
            }
            "--project" => {
                if let Some(val) = iter.next() {
                    if !val.trim().is_empty() {
                        hint.project = Some(PathBuf::from(val));
                    }
                }
            }
            "--wait-new" => {
                hint.wait_new = true;
            }
            "--after" => {
                if let Some(val) = iter.next() {
                    if let Ok(ms) = val.parse::<i64>() {
                        hint.after_ms = Some(ms);
                    }
                }
            }
            "--exclude-session" => {
                if let Some(val) = iter.next() {
                    if !val.trim().is_empty() {
                        hint.exclude_sessions.push(val.clone());
                    }
                }
            }
            _ => {}
        }
    }
    hint
}

const fn platform_label(platform: SessionPlatform) -> &'static str {
    match platform {
        SessionPlatform::ClaudeCode => "claude",
        SessionPlatform::Antigravity => "agy",
        SessionPlatform::OpenCode => "opencode",
    }
}

const fn platform_color(platform: SessionPlatform) -> &'static str {
    match platform {
        SessionPlatform::ClaudeCode => "magenta",
        SessionPlatform::Antigravity => "cyan",
        SessionPlatform::OpenCode => "green",
    }
}

const fn platform_from_source_choice(source: SourceChoice) -> Option<SessionPlatform> {
    match source {
        SourceChoice::Claude => Some(SessionPlatform::ClaudeCode),
        SourceChoice::Antigravity => Some(SessionPlatform::Antigravity),
        SourceChoice::OpenCode => Some(SessionPlatform::OpenCode),
        SourceChoice::Auto => None,
    }
}

const fn platform_from_source_kind(source: SourceKind) -> SessionPlatform {
    match source {
        SourceKind::Claude => SessionPlatform::ClaudeCode,
        SourceKind::Antigravity => SessionPlatform::Antigravity,
        SourceKind::OpenCode => SessionPlatform::OpenCode,
    }
}

const fn agent_glyph(state: AgentState) -> char {
    match state {
        AgentState::Running => RUNNING_GLYPH,
        AgentState::Completed => COMPLETED_GLYPH,
        AgentState::Interrupted => INTERRUPTED_GLYPH,
        AgentState::Unknown => UNKNOWN_GLYPH,
    }
}

const fn state_priority(state: AgentState) -> u8 {
    match state {
        AgentState::Running => 0,
        AgentState::Interrupted => 1,
        AgentState::Unknown => 2,
        AgentState::Completed => 3,
    }
}

const fn state_color(state: AgentState) -> &'static str {
    match state {
        AgentState::Running => "green",
        AgentState::Completed => DIM_IDLE_COLOR,
        AgentState::Interrupted => "red",
        AgentState::Unknown => "yellow",
    }
}

fn model_color(model: Option<&str>) -> &'static str {
    match Family::from_model(model) {
        Family::Opus => "magenta",
        Family::Sonnet => "cyan",
        Family::Haiku => "green",
        Family::GeminiPro => "colour75",
        Family::GeminiFlash => "yellow",
        Family::Gemini => "cyan",
        Family::Unknown => DIM_IDLE_COLOR,
    }
}

fn push_styled(out: &mut String, text: &str, color: Option<&str>, bold: bool) {
    match (color, bold) {
        (Some(c), true) => {
            out.push_str("#[fg=");
            out.push_str(c);
            out.push_str(",bold]");
            out.push_str(text);
            out.push_str("#[fg=default,nobold]");
        }
        (Some(c), false) => {
            out.push_str("#[fg=");
            out.push_str(c);
            out.push(']');
            out.push_str(text);
            out.push_str("#[fg=default]");
        }
        (None, _) => out.push_str(text),
    }
}

fn push_styled_char(out: &mut String, ch: char, color: Option<&str>, bold: bool) {
    let mut buf = [0u8; 4];
    let text = ch.encode_utf8(&mut buf);
    push_styled(out, text, color, bold);
}

/// Applies the `max_dots` cap while prioritizing active/interrupted agents over
/// completed ones and preserving depth grouping and relative order.
fn cap_levels(levels: &[Vec<AgentDot>], max_dots: usize) -> (Vec<Vec<&AgentDot>>, usize) {
    let total: usize = levels.iter().map(Vec::len).sum();
    if total == 0 {
        return (Vec::new(), 0);
    }
    if total <= max_dots {
        let kept = levels
            .iter()
            .filter(|g| !g.is_empty())
            .map(|g| g.iter().collect())
            .collect();
        return (kept, 0);
    }

    let mut ranked: Vec<(u8, usize, usize)> = Vec::with_capacity(total);
    for (li, group) in levels.iter().enumerate() {
        for (di, dot) in group.iter().enumerate() {
            ranked.push((state_priority(dot.state), li, di));
        }
    }
    ranked.sort_unstable();
    let keep: HashSet<(usize, usize)> = ranked
        .into_iter()
        .take(max_dots)
        .map(|(_, li, di)| (li, di))
        .collect();

    let mut kept_levels = Vec::new();
    for (li, group) in levels.iter().enumerate() {
        let row: Vec<&AgentDot> = group
            .iter()
            .enumerate()
            .filter(|(di, _)| keep.contains(&(li, *di)))
            .map(|(_, dot)| dot)
            .collect();
        if !row.is_empty() {
            kept_levels.push(row);
        }
    }
    (kept_levels, total - max_dots)
}

/// Formats `snapshot` into the Fluxo B tmux status string (e.g. `agy ◉┈●●○`).
///
/// Uses `#[fg=...]` / `#[fg=default]` so the user's tmux status bar background is
/// never overwritten. When `color_mode == StatusColorMode::None`, emits plain text.
pub fn format_status(
    snapshot: &StatusSnapshot,
    color_mode: StatusColorMode,
    max_dots: usize,
) -> String {
    let use_color = color_mode != StatusColorMode::None;
    let mut out = String::with_capacity(64);

    let label = platform_label(snapshot.platform);
    push_styled(
        &mut out,
        label,
        use_color.then_some(platform_color(snapshot.platform)),
        false,
    );
    out.push(' ');

    let root_glyph = if snapshot.busy {
        ROOT_BUSY_GLYPH
    } else {
        ROOT_IDLE_GLYPH
    };
    let root_color = match color_mode {
        StatusColorMode::None => None,
        StatusColorMode::State => Some(if snapshot.busy {
            "green"
        } else {
            DIM_IDLE_COLOR
        }),
        StatusColorMode::Model => Some(model_color(snapshot.main_model.as_deref())),
    };
    push_styled_char(&mut out, root_glyph, root_color, snapshot.busy && use_color);

    let (levels, hidden) = cap_levels(&snapshot.levels, max_dots.max(1));
    let connector_color = use_color.then_some(DIM_CONNECTOR_COLOR);

    for level in levels {
        push_styled_char(&mut out, CONNECTOR_GLYPH, connector_color, false);
        for dot in level {
            let glyph = agent_glyph(dot.state);
            let dot_color = match color_mode {
                StatusColorMode::None => None,
                StatusColorMode::State => Some(state_color(dot.state)),
                StatusColorMode::Model => Some(model_color(dot.model.as_deref())),
            };
            push_styled_char(&mut out, glyph, dot_color, false);
        }
    }

    if hidden > 0 {
        let suffix = format!("+{hidden}");
        push_styled(&mut out, &suffix, connector_color, false);
    }

    out
}

fn effective_color_mode(requested: StatusColorMode) -> StatusColorMode {
    if requested == StatusColorMode::None || std::env::var_os("NO_COLOR").is_some() {
        StatusColorMode::None
    } else {
        requested
    }
}

enum StatusTarget {
    Session(ChosenSession),
    Waiting(SessionPlatform),
}

fn resolve_status_target(opts: &TmuxStatusOptions) -> Option<StatusTarget> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg_data_home = std::env::var("XDG_DATA_HOME").ok();

    let pane_ctx = opts
        .pane_id
        .as_deref()
        .and_then(launch::query_pane_status_context);
    let hint = pane_ctx
        .as_ref()
        .and_then(|ctx| ctx.monitor_argv.as_deref())
        .map(extract_session_hint)
        .unwrap_or_default();

    let effective_source = if opts.source != SourceChoice::Auto {
        opts.source
    } else {
        hint.source.unwrap_or(SourceChoice::Auto)
    };

    let target_dir = opts
        .project
        .as_deref()
        .or_else(|| pane_ctx.as_ref().and_then(|c| c.cwd.as_deref()))
        .or(hint.project.as_deref())
        .unwrap_or(&opts.current_dir);

    // If the pane has an explicit or pinned session binding (`@am_session_id` or
    // `claude --session-id`), resolve that exact session first so sibling sessions
    // in the same repo never collide.
    let pinned_session = pane_ctx
        .as_ref()
        .and_then(|ctx| ctx.session_id.clone())
        .or(hint.session);
    if let Some(session_id) = pinned_session {
        let req = Request {
            session: Some(session_id),
            project: Some(target_dir.to_path_buf()),
            current_dir: target_dir.to_path_buf(),
            file: None,
        };
        let resolved = if let Some(root) = &opts.root {
            resolve_with_root(root, effective_source, &req).ok()
        } else if let Some(ref home_dir) = home {
            let claude_root = home_dir.join(".claude");
            let agy_root = home_dir.join(".gemini").join("antigravity-cli");
            let opencode_root = default_opencode_root(xdg_data_home.as_deref(), Some(home_dir));
            resolve_all(
                Some(&claude_root),
                Some(&agy_root),
                opencode_root.as_deref(),
                effective_source,
                &req,
            )
            .ok()
        } else {
            None
        };
        if let Some(chosen) = resolved {
            return Some(StatusTarget::Session(chosen));
        }
        return platform_from_source_choice(effective_source).map(StatusTarget::Waiting);
    }

    // If the launched pane is waiting for a newly created session (`--wait-new`),
    // filter out pre-launch sessions instead of grabbing an unrelated older session.
    if hint.wait_new {
        let req = Request {
            session: None,
            project: Some(target_dir.to_path_buf()),
            current_dir: target_dir.to_path_buf(),
            file: None,
        };
        let filter = WaitFilter {
            wait_new: true,
            after_ms: hint.after_ms,
            exclude_sessions: hint.exclude_sessions.into_iter().collect(),
        };
        let resolved = if let Some(root) = &opts.root {
            try_resolve_waiting_with_root(root, effective_source, &req, &filter)
                .ok()
                .flatten()
        } else if let Some(ref home_dir) = home {
            let claude_root = home_dir.join(".claude");
            let agy_root = home_dir.join(".gemini").join("antigravity-cli");
            let opencode_root = default_opencode_root(xdg_data_home.as_deref(), Some(home_dir));
            try_resolve_waiting_all(
                Some(&claude_root),
                Some(&agy_root),
                opencode_root.as_deref(),
                effective_source,
                &req,
                &filter,
            )
            .ok()
            .flatten()
        } else {
            None
        };
        if let Some(chosen) = resolved {
            return Some(StatusTarget::Session(chosen));
        }
        return platform_from_source_choice(effective_source).map(StatusTarget::Waiting);
    }

    let staleness = STALENESS_INTERVAL
        .to_std()
        .unwrap_or(Duration::from_secs(300));
    let detection = if let Some(root) = &opts.root {
        auto_discovery::detect_with_root(
            root,
            effective_source,
            target_dir,
            home.as_deref(),
            SystemTime::now(),
            staleness,
        )
        .ok()?
    } else {
        let home_dir = home?;
        let claude_root = home_dir.join(".claude");
        let agy_root = home_dir.join(".gemini").join("antigravity-cli");
        let opencode_root = default_opencode_root(xdg_data_home.as_deref(), Some(&home_dir));
        auto_discovery::detect_all(
            Some(&claude_root),
            Some(&agy_root),
            opencode_root.as_deref(),
            effective_source,
            target_dir,
            Some(&home_dir),
            SystemTime::now(),
            staleness,
        )
        .ok()?
    };

    Some(StatusTarget::Session(detection.chosen))
}

/// Computes the one-line Fluxo B status string for a resolved session.
pub fn status_for_session(
    chosen: &ChosenSession,
    color_mode: StatusColorMode,
    max_dots: usize,
) -> io::Result<String> {
    let (_poller, observer) =
        Observer::start_for_session(chosen, POLL_INTERVAL, STALENESS_INTERVAL, 0)?;
    let platform = platform_from_source_kind(chosen.source);
    let snapshot = StatusSnapshot::from_observer(platform, &observer, now());
    Ok(format_status(&snapshot, color_mode, max_dots))
}

/// Entrypoint for `agent-manager tmux-status`: prints one Fluxo B line to `out`
/// (or nothing when no session exists for the target directory).
pub fn run(opts: &TmuxStatusOptions, out: &mut impl Write) -> io::Result<u8> {
    let Some(target) = resolve_status_target(opts) else {
        return Ok(0);
    };
    let color_mode = effective_color_mode(opts.color);
    let line = match target {
        StatusTarget::Session(chosen) => {
            status_for_session(&chosen, color_mode, opts.max_dots).ok()
        }
        StatusTarget::Waiting(platform) => Some(format_status(
            &StatusSnapshot {
                platform,
                busy: false,
                main_model: None,
                levels: Vec::new(),
            },
            color_mode,
            opts.max_dots,
        )),
    };
    if let Some(line) = line {
        if !line.is_empty() {
            writeln!(out, "{line}")?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use monitor::discovery::Precedence;
    use monitor_domain::SessionId;

    fn dot(state: AgentState, model: Option<&str>) -> AgentDot {
        AgentDot {
            state,
            model: model.map(str::to_owned),
        }
    }

    #[test]
    fn fluxo_b_plain_formatting_covers_solo_single_and_multi_depth() {
        // Solo busy.
        let snap = StatusSnapshot {
            platform: SessionPlatform::Antigravity,
            busy: true,
            main_model: Some("gemini-4-neon-high".to_owned()),
            levels: vec![],
        };
        assert_eq!(format_status(&snap, StatusColorMode::None, 8), "agy ◉");

        // Solo idle.
        let snap_idle = StatusSnapshot {
            busy: false,
            ..snap.clone()
        };
        assert_eq!(format_status(&snap_idle, StatusColorMode::None, 8), "agy ○");

        // Root busy + 2 running + 1 completed.
        let snap_tree = StatusSnapshot {
            platform: SessionPlatform::Antigravity,
            busy: true,
            main_model: None,
            levels: vec![vec![
                dot(AgentState::Running, Some("gemini-4-neon")),
                dot(AgentState::Running, Some("gemini-4-hydrogen")),
                dot(AgentState::Completed, Some("gemini-4-hydrogen")),
            ]],
        };
        assert_eq!(
            format_status(&snap_tree, StatusColorMode::None, 8),
            "agy ◉┈●●○"
        );

        // Multi-depth delegation (root -> depth 1 -> depth 2).
        let snap_deep = StatusSnapshot {
            platform: SessionPlatform::ClaudeCode,
            busy: true,
            main_model: Some("claude-opus-4-6".to_owned()),
            levels: vec![
                vec![
                    dot(AgentState::Running, Some("claude-sonnet-4-6")),
                    dot(AgentState::Interrupted, Some("claude-haiku-4-5")),
                    dot(AgentState::Completed, Some("claude-haiku-4-5")),
                ],
                vec![
                    dot(AgentState::Running, Some("claude-haiku-4-5")),
                    dot(AgentState::Unknown, None),
                ],
            ],
        };
        assert_eq!(
            format_status(&snap_deep, StatusColorMode::None, 8),
            "claude ◉┈●✕○┈●?"
        );

        // OpenCode idle with all completed.
        let snap_oc = StatusSnapshot {
            platform: SessionPlatform::OpenCode,
            busy: false,
            main_model: None,
            levels: vec![vec![
                dot(AgentState::Completed, None),
                dot(AgentState::Completed, None),
            ]],
        };
        assert_eq!(
            format_status(&snap_oc, StatusColorMode::None, 8),
            "opencode ○┈○○"
        );
    }

    #[test]
    fn overflow_prioritizes_running_and_interrupted_preserving_depth_order() {
        let snap = StatusSnapshot {
            platform: SessionPlatform::Antigravity,
            busy: true,
            main_model: None,
            levels: vec![
                vec![
                    dot(AgentState::Completed, None),
                    dot(AgentState::Completed, None),
                    dot(AgentState::Interrupted, None),
                    dot(AgentState::Running, None),
                ],
                vec![
                    dot(AgentState::Completed, None),
                    dot(AgentState::Running, None),
                ],
            ],
        };
        // Cap at 3 dots out of 6: keeps both Running + the Interrupted dot, hiding 3 Completed.
        assert_eq!(
            format_status(&snap, StatusColorMode::None, 3),
            "agy ◉┈✕●┈●+3"
        );
    }

    #[test]
    fn state_and_model_color_modes_preserve_background_without_resetting_all_styles() {
        let snap = StatusSnapshot {
            platform: SessionPlatform::ClaudeCode,
            busy: true,
            main_model: Some("claude-opus-4-6".to_owned()),
            levels: vec![vec![
                dot(AgentState::Running, Some("claude-sonnet-4-6")),
                dot(AgentState::Interrupted, Some("claude-haiku-4-5")),
            ]],
        };

        let by_state = format_status(&snap, StatusColorMode::State, 8);
        assert!(by_state.contains("#[fg=magenta]claude#[fg=default]"));
        assert!(by_state.contains("#[fg=green,bold]◉#[fg=default,nobold]"));
        assert!(by_state.contains("#[fg=green]●#[fg=default]"));
        assert!(by_state.contains("#[fg=red]✕#[fg=default]"));
        assert!(
            !by_state.contains("#[default]"),
            "must not emit #[default] which resets user status-bar bg: {by_state}"
        );

        let by_model = format_status(&snap, StatusColorMode::Model, 8);
        assert!(by_model.contains("#[fg=magenta,bold]◉#[fg=default,nobold]"));
        assert!(by_model.contains("#[fg=cyan]●#[fg=default]"));
        assert!(by_model.contains("#[fg=green]✕#[fg=default]"));
        assert!(!by_model.contains("#[default]"));
    }

    #[test]
    fn extract_session_hint_parses_saved_monitor_argv() {
        let argv: Vec<String> = [
            "--source",
            "claude",
            "--project",
            "/tmp/repo",
            "--session",
            "11111111-2222-4333-8444-555555555555",
            "--logs",
            "--follow",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let hint = extract_session_hint(&argv);
        assert_eq!(hint.source, Some(SourceChoice::Claude));
        assert_eq!(
            hint.session.as_deref(),
            Some("11111111-2222-4333-8444-555555555555")
        );
        assert_eq!(hint.project, Some(PathBuf::from("/tmp/repo")));
        assert!(!hint.wait_new);
        assert_eq!(hint.after_ms, None);
        assert!(hint.exclude_sessions.is_empty());

        let agy_argv: Vec<String> = [
            "--source",
            "antigravity",
            "--project",
            "/tmp/repo",
            "--wait-new",
            "--after",
            "1797163089960",
            "--exclude-session",
            "old-1",
            "--exclude-session",
            "old-2",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let agy_hint = extract_session_hint(&agy_argv);
        assert_eq!(agy_hint.source, Some(SourceChoice::Antigravity));
        assert!(agy_hint.wait_new);
        assert_eq!(agy_hint.after_ms, Some(1_797_163_089_960));
        assert_eq!(agy_hint.exclude_sessions, vec!["old-1", "old-2"]);
    }

    #[test]
    fn antigravity_and_idle_colors_use_high_contrast_palette() {
        let snap = StatusSnapshot {
            platform: SessionPlatform::Antigravity,
            busy: false,
            main_model: None,
            levels: vec![vec![dot(AgentState::Completed, None)]],
        };
        let styled = format_status(&snap, StatusColorMode::State, 8);
        assert!(styled.contains("#[fg=cyan]agy#[fg=default]"), "{styled}");
        assert!(styled.contains("#[fg=colour250]○#[fg=default]"), "{styled}");
        assert!(styled.contains("#[fg=colour245]┈#[fg=default]"), "{styled}");
        assert!(!styled.contains("#[default]"), "{styled}");
    }

    #[test]
    fn status_for_fixture_session_reads_hierarchy_read_only() {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/session_deep/projects/-Users-dev-proj-demo/5e55105e-0000-4000-8000-000000000001.jsonl");
        let chosen = ChosenSession {
            path: fixture,
            session: SessionId::new("fixture"),
            precedence: Precedence::ExplicitFile,
            source: SourceKind::Claude,
            directory: None,
        };
        let line = status_for_session(&chosen, StatusColorMode::None, 8).unwrap();
        assert!(
            line.starts_with("claude "),
            "unexpected status line: {line}"
        );
        assert!(line.contains('┈'), "expected hierarchy connector: {line}");
    }
}
