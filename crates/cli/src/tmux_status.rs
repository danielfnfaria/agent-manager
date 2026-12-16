//! Compact one-line agent flow, session token total, and detailed
//! curated memory widget for the tmux status bar (`agent-manager tmux-status`).
//!
//! Renders the live session root, its sub-agent tree, accumulated tokens, and
//! memory activity + vault inventory in a single line:
//! - `agy ◉` — main session busy, no sub-agents
//! - `agy ◉┈●●○` — main busy, 2 sub-agents running, 1 completed
//! - `agy ◉┈●○┈●` — multi-depth delegation (root → depth 1 → depth 2)
//! - `agy ◉┈●●○ · 42.3k tok │ mem ✓ · ↓3 ↑1 · 15 notes ⚑1`
//!
//! Shape and text always carry state (`◉` root busy, `●` running, `○` idle/done,
//! `✕` interrupted, `?` unknown, `mem ✓`/`mem ○`/`mem off`, `↓N` reads/searches,
//! `↑N` writes, `⚑N` pending handoffs); color reinforces it. Strictly read-only
//! on disk (never writes to agent data or creates vault directories / SQLite files).

use crate::cli::{StatusColorMode, TmuxStatusOptions};
use crate::launch;
use chrono::{DateTime, Utc};
use memory::{Vault, resolve_project_id, vault_dir_from_env};
use monitor::auto_discovery;
use monitor::discovery::{
    ChosenSession, Request, SourceChoice, WaitFilter, default_claude_root, resolve_all_sources,
    resolve_with_root, try_resolve_waiting_sources, try_resolve_waiting_with_root,
};
use monitor::nodes_codex::default_codex_root;
use monitor::observer::{Observer, STALENESS_INTERVAL, now};
use monitor::opencode::default_opencode_root;
use monitor::polling::POLL_INTERVAL;
use monitor::translation::SourceKind;
use monitor::tui::config::config_from_environment;
use monitor::tui::theme::Family;
use monitor_domain::{AgentState, AgentView, MemoryCallCounts, SessionPlatform};
use std::collections::{BTreeMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const ROOT_BUSY_GLYPH: char = '◉';
const ROOT_IDLE_GLYPH: char = '○';
const RUNNING_GLYPH: char = '●';
const COMPLETED_GLYPH: char = '○';
const INTERRUPTED_GLYPH: char = '✕';
const UNKNOWN_GLYPH: char = '?';
const CONNECTOR_GLYPH: char = '┈';
const HANDOFF_GLYPH: char = '⚑';

const DIM_CONNECTOR_COLOR: &str = "colour245";
const DIM_SEPARATOR_COLOR: &str = "colour240";
const DIM_IDLE_COLOR: &str = "colour250";
const MUTED_TEXT_COLOR: &str = "colour248";
const MEMORY_ACTIVE_COLOR: &str = "colour81";
const MEMORY_READ_COLOR: &str = "colour75";
const HANDOFF_ALERT_COLOR: &str = "colour221";

/// One sub-agent dot in the compact agent flow status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDot {
    pub state: AgentState,
    pub model: Option<String>,
}

/// Curated memory vault and live session memory-usage summary for the status bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryStatus {
    /// Launch injection state: `Some(true)` = `--memory` active, `Some(false)` = disabled,
    /// `None` = pane was not launched by `agent-manager launch` (state unknown).
    pub enabled: Option<bool>,
    /// Whether the configured memory vault root already exists on disk (read-only check).
    pub vault_exists: bool,
    /// Curated Markdown pages in the current project scope (`projects/<id>/`).
    pub project_pages: usize,
    /// Curated Markdown pages in the global scope (`_global/`).
    pub global_pages: usize,
    /// Pending inter-agent handoffs in the current project.
    pub pending_handoffs: usize,
    /// Per-tool `agent-memory` MCP invocations observed in the current live session.
    pub calls: MemoryCallCounts,
}

impl MemoryStatus {
    /// Returns `true` when there is any meaningful memory state or inventory to render.
    pub const fn should_display(&self) -> bool {
        self.enabled.is_some()
            || self.vault_exists
            || self.project_pages > 0
            || self.global_pages > 0
            || self.pending_handoffs > 0
            || self.calls.total() > 0
    }
}

/// Pure snapshot formatted into the tmux status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub platform: SessionPlatform,
    pub busy: bool,
    /// Main model name (used solely for `--color model` dot coloring).
    pub main_model: Option<String>,
    /// Sub-agent dots grouped by tree depth (`levels[0]` = depth 1, `levels[1]` = depth 2, ...).
    pub levels: Vec<Vec<AgentDot>>,
    /// Total tokens across the session (`0` means absent/unknown and is omitted).
    pub total_tokens: u64,
    /// Optional memory vault and session-usage summary.
    pub memory: Option<MemoryStatus>,
}

impl StatusSnapshot {
    pub fn from_observer(
        platform: SessionPlatform,
        observer: &Observer,
        now: DateTime<Utc>,
    ) -> Self {
        let state = observer.state();
        let busy = observer.busy(now);
        let main_model = state.model().map(str::to_owned);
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
            total_tokens: state.tokens().total(),
            memory: None,
        }
    }

    /// Strips optional session metadata fields (used when `--no-session` is set).
    pub fn without_session_details(mut self) -> Self {
        self.total_tokens = 0;
        self
    }
}

/// Session correlation hints extracted from a launched pane's `@am_monitor_argv`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionHint {
    pub source: Option<SourceChoice>,
    pub root: Option<PathBuf>,
    pub session: Option<String>,
    pub project: Option<PathBuf>,
    pub wait_new: bool,
    pub after_ms: Option<i64>,
    pub exclude_sessions: Vec<String>,
}

/// Parses `--source`, `--root`, `--session`, `--project`, `--wait-new`, `--after`, and `--exclude-session`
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
                        "codex" => Some(SourceChoice::Codex),
                        _ => hint.source,
                    };
                }
            }
            "--root" => {
                if let Some(val) = iter.next() {
                    if !val.trim().is_empty() {
                        hint.root = Some(PathBuf::from(val));
                    }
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
        SessionPlatform::Codex => "codex",
    }
}

const fn platform_color(platform: SessionPlatform) -> &'static str {
    match platform {
        SessionPlatform::ClaudeCode => "magenta",
        SessionPlatform::Antigravity => "cyan",
        SessionPlatform::OpenCode => "green",
        SessionPlatform::Codex => "colour75",
    }
}

const fn platform_from_source_choice(source: SourceChoice) -> Option<SessionPlatform> {
    match source {
        SourceChoice::Claude => Some(SessionPlatform::ClaudeCode),
        SourceChoice::Antigravity => Some(SessionPlatform::Antigravity),
        SourceChoice::OpenCode => Some(SessionPlatform::OpenCode),
        SourceChoice::Codex => Some(SessionPlatform::Codex),
        SourceChoice::Auto => None,
    }
}

const fn platform_from_source_kind(source: SourceKind) -> SessionPlatform {
    match source {
        SourceKind::Claude => SessionPlatform::ClaudeCode,
        SourceKind::Antigravity => SessionPlatform::Antigravity,
        SourceKind::OpenCode => SessionPlatform::OpenCode,
        SourceKind::Codex => SessionPlatform::Codex,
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
        Family::Sonnet | Family::Gemini => "cyan",
        Family::Haiku => "green",
        Family::GeminiPro => "colour75",
        Family::GeminiFlash => "yellow",
        Family::Unknown => DIM_IDLE_COLOR,
    }
}

/// Formats a non-zero token count into a compact human-readable label (e.g. `42.3k tok`, `1.2M tok`).
pub fn format_compact_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        format!("{tokens} tok")
    } else if tokens < 99_950 {
        let tenths = tokens.saturating_add(50) / 100;
        let whole = tenths / 10;
        let frac = tenths % 10;
        if frac == 0 {
            format!("{whole}k tok")
        } else {
            format!("{whole}.{frac}k tok")
        }
    } else if tokens < 999_500 {
        let k = tokens.saturating_add(500) / 1_000;
        format!("{k}k tok")
    } else {
        let tenths = tokens.saturating_add(50_000) / 100_000;
        let whole = tenths / 10;
        let frac = tenths % 10;
        if frac == 0 {
            format!("{whole}M tok")
        } else {
            format!("{whole}.{frac}M tok")
        }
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

fn push_dot_sep(out: &mut String, use_color: bool) {
    push_styled(out, " · ", use_color.then_some(DIM_SEPARATOR_COLOR), false);
}

fn push_pipe_sep(out: &mut String, use_color: bool) {
    push_styled(out, " │ ", use_color.then_some(DIM_SEPARATOR_COLOR), false);
}

fn format_memory_notes(mem: &MemoryStatus) -> Option<String> {
    let total = mem.project_pages.saturating_add(mem.global_pages);
    match total {
        1 => Some("1 note".to_owned()),
        n if n > 1 => Some(format!("{n} notes")),
        0 if mem.enabled == Some(true) || mem.vault_exists => Some("0 notes".to_owned()),
        _ => None,
    }
}

fn append_memory_segment(out: &mut String, mem: &MemoryStatus, use_color: bool) {
    if !mem.should_display() {
        return;
    }

    push_pipe_sep(out, use_color);

    let notes = format_memory_notes(mem);

    if mem.enabled == Some(false) {
        push_styled(
            out,
            "mem off",
            use_color.then_some(DIM_CONNECTOR_COLOR),
            false,
        );
        if notes.is_some() || mem.pending_handoffs > 0 {
            push_dot_sep(out, use_color);
            if let Some(ref n) = notes {
                push_styled(out, n, use_color.then_some(DIM_CONNECTOR_COLOR), false);
            }
            if mem.pending_handoffs > 0 {
                if notes.is_some() {
                    out.push(' ');
                }
                let badge = format!("{HANDOFF_GLYPH}{}", mem.pending_handoffs);
                push_styled(
                    out,
                    &badge,
                    use_color.then_some(HANDOFF_ALERT_COLOR),
                    use_color,
                );
            }
        }
        return;
    }

    let has_activity = mem.calls.total() > 0;
    let label_color = if mem.enabled == Some(true) || has_activity {
        Some(MEMORY_ACTIVE_COLOR)
    } else {
        Some(MUTED_TEXT_COLOR)
    };
    push_styled(
        out,
        "mem",
        if use_color { label_color } else { None },
        has_activity && use_color,
    );

    out.push(' ');
    if mem.calls.brief > 0 {
        push_styled(out, "✓", use_color.then_some("green"), use_color);
    } else {
        push_styled(out, "○", use_color.then_some(DIM_CONNECTOR_COLOR), false);
    }

    let reads = mem.calls.search.saturating_add(mem.calls.read);
    let writes = mem.calls.write;
    if reads > 0 || writes > 0 {
        push_dot_sep(out, use_color);
        if reads > 0 {
            let token = format!("↓{reads}");
            push_styled(out, &token, use_color.then_some(MEMORY_READ_COLOR), false);
        }
        if writes > 0 {
            if reads > 0 {
                out.push(' ');
            }
            let token = format!("↑{writes}");
            push_styled(out, &token, use_color.then_some("green"), use_color);
        }
    }

    if notes.is_some() || mem.pending_handoffs > 0 {
        push_dot_sep(out, use_color);
        if let Some(ref n) = notes {
            push_styled(out, n, use_color.then_some(DIM_IDLE_COLOR), false);
        }
        if mem.pending_handoffs > 0 {
            if notes.is_some() {
                out.push(' ');
            }
            let badge = format!("{HANDOFF_GLYPH}{}", mem.pending_handoffs);
            push_styled(
                out,
                &badge,
                use_color.then_some(HANDOFF_ALERT_COLOR),
                use_color,
            );
        }
    }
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

/// Formats `snapshot` into the compact agent flow + session + memory tmux status string.
///
/// Uses `#[fg=...]` / `#[fg=default]` so the user's tmux status bar background is
/// never overwritten. When `color_mode == StatusColorMode::None`, emits plain text.
pub fn format_status(
    snapshot: &StatusSnapshot,
    color_mode: StatusColorMode,
    max_dots: usize,
) -> String {
    let use_color = color_mode != StatusColorMode::None;
    let mut out = String::with_capacity(128);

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

    if snapshot.total_tokens > 0 {
        push_dot_sep(&mut out, use_color);
        let tok = format_compact_tokens(snapshot.total_tokens);
        push_styled(&mut out, &tok, use_color.then_some(DIM_IDLE_COLOR), false);
    }

    if let Some(mem) = snapshot.memory.as_ref() {
        append_memory_segment(&mut out, mem, use_color);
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

struct ResolvedStatusContext {
    target: StatusTarget,
    target_dir: PathBuf,
    memory_enabled: Option<bool>,
    vault_dir: Option<PathBuf>,
}

struct StatusResolveEnv<'a> {
    home: Option<PathBuf>,
    claude_config_dir: Option<PathBuf>,
    xdg_data_home: Option<String>,
    codex_home: Option<PathBuf>,
    root: Option<&'a Path>,
    source: SourceChoice,
    target_dir: &'a Path,
}

impl StatusResolveEnv<'_> {
    fn resolve_pinned(&self, session_id: String) -> Option<StatusTarget> {
        let req = Request {
            session: Some(session_id),
            project: Some(self.target_dir.to_path_buf()),
            current_dir: self.target_dir.to_path_buf(),
            file: None,
        };
        let resolved = if let Some(root) = self.root {
            resolve_with_root(root, self.source, &req).ok()
        } else {
            let claude_root =
                default_claude_root(self.home.as_deref(), self.claude_config_dir.as_deref());
            let agy_root = self
                .home
                .as_deref()
                .map(|h| h.join(".gemini").join("antigravity-cli"));
            let opencode_root =
                default_opencode_root(self.xdg_data_home.as_deref(), self.home.as_deref());
            let codex_root = default_codex_root(self.home.as_deref(), self.codex_home.as_deref());
            if claude_root.is_some()
                || agy_root.is_some()
                || opencode_root.is_some()
                || codex_root.is_some()
            {
                resolve_all_sources(
                    claude_root.as_deref(),
                    agy_root.as_deref(),
                    opencode_root.as_deref(),
                    codex_root.as_deref(),
                    self.source,
                    &req,
                )
                .ok()
            } else {
                None
            }
        };
        if let Some(chosen) = resolved {
            return Some(StatusTarget::Session(chosen));
        }
        platform_from_source_choice(self.source).map(StatusTarget::Waiting)
    }

    fn resolve_waiting(&self, hint: SessionHint) -> Option<StatusTarget> {
        let req = Request {
            session: None,
            project: Some(self.target_dir.to_path_buf()),
            current_dir: self.target_dir.to_path_buf(),
            file: None,
        };
        let filter = WaitFilter {
            wait_new: true,
            after_ms: hint.after_ms,
            exclude_sessions: hint.exclude_sessions.into_iter().collect(),
        };
        let resolved = if let Some(root) = self.root {
            try_resolve_waiting_with_root(root, self.source, &req, &filter)
                .ok()
                .flatten()
        } else {
            let claude_root =
                default_claude_root(self.home.as_deref(), self.claude_config_dir.as_deref());
            let agy_root = self
                .home
                .as_deref()
                .map(|h| h.join(".gemini").join("antigravity-cli"));
            let opencode_root =
                default_opencode_root(self.xdg_data_home.as_deref(), self.home.as_deref());
            let codex_root = default_codex_root(self.home.as_deref(), self.codex_home.as_deref());
            if claude_root.is_some()
                || agy_root.is_some()
                || opencode_root.is_some()
                || codex_root.is_some()
            {
                try_resolve_waiting_sources(
                    claude_root.as_deref(),
                    agy_root.as_deref(),
                    opencode_root.as_deref(),
                    codex_root.as_deref(),
                    self.source,
                    &req,
                    &filter,
                )
                .ok()
                .flatten()
            } else {
                None
            }
        };
        if let Some(chosen) = resolved {
            return Some(StatusTarget::Session(chosen));
        }
        platform_from_source_choice(self.source).map(StatusTarget::Waiting)
    }

    fn resolve_auto(&self) -> Option<StatusTarget> {
        let staleness = STALENESS_INTERVAL
            .to_std()
            .unwrap_or(Duration::from_secs(300));
        let detection = if let Some(root) = self.root {
            auto_discovery::detect_with_root(
                root,
                self.source,
                self.target_dir,
                self.home.as_deref(),
                SystemTime::now(),
                staleness,
            )
            .ok()?
        } else {
            let claude_root =
                default_claude_root(self.home.as_deref(), self.claude_config_dir.as_deref());
            let agy_root = self
                .home
                .as_deref()
                .map(|h| h.join(".gemini").join("antigravity-cli"));
            let opencode_root =
                default_opencode_root(self.xdg_data_home.as_deref(), self.home.as_deref());
            let codex_root = default_codex_root(self.home.as_deref(), self.codex_home.as_deref());
            if claude_root.is_none()
                && agy_root.is_none()
                && opencode_root.is_none()
                && codex_root.is_none()
            {
                return None;
            }
            auto_discovery::detect_all_sources(
                claude_root.as_deref(),
                agy_root.as_deref(),
                opencode_root.as_deref(),
                codex_root.as_deref(),
                self.source,
                self.target_dir,
                self.home.as_deref(),
                SystemTime::now(),
                staleness,
            )
            .ok()?
        };
        Some(StatusTarget::Session(detection.chosen))
    }
}

fn resolve_status_context(opts: &TmuxStatusOptions) -> Option<ResolvedStatusContext> {
    let pane_ctx = opts
        .pane_id
        .as_deref()
        .and_then(launch::query_pane_status_context);
    let hint = pane_ctx
        .as_ref()
        .and_then(|ctx| ctx.monitor_argv.as_deref())
        .map(extract_session_hint)
        .unwrap_or_default();
    let memory_enabled = pane_ctx.as_ref().and_then(|ctx| ctx.memory_enabled);
    let pane_vault_dir = pane_ctx.as_ref().and_then(|ctx| ctx.vault_dir.clone());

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
        .unwrap_or(&opts.current_dir)
        .to_path_buf();

    let hint_root = hint.root.clone();
    let effective_root = opts.root.as_deref().or(hint_root.as_deref());
    let env = StatusResolveEnv {
        home: std::env::var_os("HOME").map(PathBuf::from),
        claude_config_dir: std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from),
        xdg_data_home: std::env::var("XDG_DATA_HOME").ok(),
        codex_home: std::env::var_os("CODEX_HOME").map(PathBuf::from),
        root: effective_root,
        source: effective_source,
        target_dir: &target_dir,
    };

    // If the pane has an explicit or pinned session binding (`@am_session_id` or
    // `claude --session-id`), resolve that exact session first so sibling sessions
    // in the same repo never collide.
    let pinned_session = pane_ctx
        .as_ref()
        .and_then(|ctx| ctx.session_id.clone())
        .or_else(|| hint.session.clone());
    let target = if let Some(session_id) = pinned_session {
        env.resolve_pinned(session_id)?
    } else if hint.wait_new {
        // If the launched pane is waiting for a newly created session (`--wait-new`),
        // filter out pre-launch sessions instead of grabbing an unrelated older session.
        env.resolve_waiting(hint)?
    } else {
        env.resolve_auto()?
    };

    Some(ResolvedStatusContext {
        target,
        target_dir,
        memory_enabled,
        vault_dir: pane_vault_dir,
    })
}

fn resolve_read_only_vault_dir(
    explicit_vault: Option<&Path>,
    pane_vault: Option<&Path>,
) -> PathBuf {
    if let Some(dir) = explicit_vault {
        return dir.to_path_buf();
    }
    if let Some(dir) = pane_vault {
        return dir.to_path_buf();
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let cfg = config_from_environment(xdg_config_home.as_deref(), home.as_deref());
    if let Some(dir) = cfg.memory.vault_dir {
        return dir;
    }
    let xdg_data_home = std::env::var("XDG_DATA_HOME").ok();
    let home_str = std::env::var("HOME").ok();
    vault_dir_from_env(xdg_data_home.as_deref(), home_str.as_deref())
}

/// Inspects the memory vault strictly read-only for `project_dir` (never creates
/// directories or SQLite databases) and combines it with pane & session counts.
pub fn read_only_memory_status(
    vault_dir: &Path,
    project_dir: &Path,
    memory_enabled: Option<bool>,
    calls: MemoryCallCounts,
) -> MemoryStatus {
    let vault_exists = vault_dir.is_dir();
    let project_id = resolve_project_id(project_dir);
    let vault = Vault::new(vault_dir.to_path_buf());
    let summary = vault.project_summary(&project_id);
    MemoryStatus {
        enabled: memory_enabled,
        vault_exists,
        project_pages: summary.project_pages,
        global_pages: summary.global_pages,
        pending_handoffs: summary.pending_handoffs,
        calls,
    }
}

/// Computes the one-line status string for a resolved session.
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

/// Entrypoint for `agent-manager tmux-status`: prints one status line to `out`
/// (or nothing when no session exists for the target directory).
pub fn run(opts: &TmuxStatusOptions, out: &mut impl Write) -> io::Result<u8> {
    let Some(ctx) = resolve_status_context(opts) else {
        return Ok(0);
    };
    let color_mode = effective_color_mode(opts.color);
    let vault_dir = opts
        .show_memory
        .then(|| resolve_read_only_vault_dir(opts.vault.as_deref(), ctx.vault_dir.as_deref()));

    let snapshot = match ctx.target {
        StatusTarget::Session(chosen) => {
            let Ok((_poller, observer)) =
                Observer::start_for_session(&chosen, POLL_INTERVAL, STALENESS_INTERVAL, 0)
            else {
                return Ok(0);
            };
            let platform = platform_from_source_kind(chosen.source);
            if let Some(pane_id) = opts.pane_id.as_deref() {
                launch::sync_pane_session_title(pane_id, observer.session_title());
            }
            let session_mem_calls = observer.state().memory_calls();
            let mut snap = StatusSnapshot::from_observer(platform, &observer, now());
            if !opts.show_session {
                snap = snap.without_session_details();
            }
            if let Some(ref vdir) = vault_dir {
                let mem = read_only_memory_status(
                    vdir,
                    &ctx.target_dir,
                    ctx.memory_enabled,
                    session_mem_calls,
                );
                if mem.should_display() {
                    snap.memory = Some(mem);
                }
            }
            snap
        }
        StatusTarget::Waiting(platform) => {
            let mut snap = StatusSnapshot {
                platform,
                busy: false,
                main_model: None,
                levels: Vec::new(),
                total_tokens: 0,
                memory: None,
            };
            if let Some(ref vdir) = vault_dir {
                let mem = read_only_memory_status(
                    vdir,
                    &ctx.target_dir,
                    ctx.memory_enabled,
                    MemoryCallCounts::ZERO,
                );
                if mem.should_display() {
                    snap.memory = Some(mem);
                }
            }
            snap
        }
    };

    let line = format_status(&snapshot, color_mode, opts.max_dots);
    if !line.is_empty() {
        writeln!(out, "{line}")?;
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

    fn base_snap(
        platform: SessionPlatform,
        busy: bool,
        main_model: Option<&str>,
        levels: Vec<Vec<AgentDot>>,
    ) -> StatusSnapshot {
        StatusSnapshot {
            platform,
            busy,
            main_model: main_model.map(str::to_owned),
            levels,
            total_tokens: 0,
            memory: None,
        }
    }

    #[test]
    fn fluxo_b_plain_formatting_covers_solo_single_and_multi_depth() {
        // Solo busy (without extra session metadata).
        let snap = base_snap(SessionPlatform::Antigravity, true, None, vec![]);
        assert_eq!(format_status(&snap, StatusColorMode::None, 8), "agy ◉");

        // Solo idle.
        let snap_idle = StatusSnapshot {
            busy: false,
            ..snap.clone()
        };
        assert_eq!(format_status(&snap_idle, StatusColorMode::None, 8), "agy ○");

        // Root busy + 2 running + 1 completed.
        let snap_tree = base_snap(
            SessionPlatform::Antigravity,
            true,
            None,
            vec![vec![
                dot(AgentState::Running, Some("gemini-4-neon")),
                dot(AgentState::Running, Some("gemini-4-hydrogen")),
                dot(AgentState::Completed, Some("gemini-4-hydrogen")),
            ]],
        );
        assert_eq!(
            format_status(&snap_tree, StatusColorMode::None, 8),
            "agy ◉┈●●○"
        );

        // Multi-depth delegation (root -> depth 1 -> depth 2); model is not printed as text.
        let snap_deep = base_snap(
            SessionPlatform::ClaudeCode,
            true,
            Some("claude-opus-4-6"),
            vec![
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
        );
        assert_eq!(
            format_status(&snap_deep, StatusColorMode::None, 8),
            "claude ◉┈●✕○┈●?"
        );

        // OpenCode idle with all completed.
        let snap_oc = base_snap(
            SessionPlatform::OpenCode,
            false,
            None,
            vec![vec![
                dot(AgentState::Completed, None),
                dot(AgentState::Completed, None),
            ]],
        );
        assert_eq!(
            format_status(&snap_oc, StatusColorMode::None, 8),
            "opencode ○┈○○"
        );

        // Codex busy with depth-1 and depth-2 subagents.
        let snap_codex = base_snap(
            SessionPlatform::Codex,
            true,
            Some("gpt-6.3-astra"),
            vec![
                vec![dot(AgentState::Completed, Some("gpt-6.3-astra"))],
                vec![dot(AgentState::Running, Some("gpt-6.3-astra"))],
            ],
        );
        assert_eq!(
            format_status(&snap_codex, StatusColorMode::None, 8),
            "codex ◉┈○┈●"
        );
        let styled_codex = format_status(&snap_codex, StatusColorMode::State, 8);
        assert!(
            styled_codex.contains("#[fg=colour75]codex#[fg=default]"),
            "{styled_codex}"
        );
    }

    #[test]
    fn overflow_prioritizes_running_and_interrupted_preserving_depth_order() {
        let snap = base_snap(
            SessionPlatform::Antigravity,
            true,
            None,
            vec![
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
        );
        // Cap at 3 dots out of 6: keeps both Running + the Interrupted dot, hiding 3 Completed.
        assert_eq!(
            format_status(&snap, StatusColorMode::None, 3),
            "agy ◉┈✕●┈●+3"
        );
    }

    #[test]
    fn formats_tokens_and_detailed_memory_states_plain_and_colored() {
        let snap = StatusSnapshot {
            platform: SessionPlatform::Antigravity,
            busy: true,
            main_model: Some("gemini-4-neon-high".to_owned()),
            levels: vec![vec![
                dot(AgentState::Running, Some("gemini-4-neon")),
                dot(AgentState::Completed, Some("gemini-4-hydrogen")),
            ]],
            total_tokens: 42_340,
            memory: Some(MemoryStatus {
                enabled: Some(true),
                vault_exists: true,
                project_pages: 12,
                global_pages: 3,
                pending_handoffs: 1,
                calls: MemoryCallCounts {
                    brief: 1,
                    search: 2,
                    read: 1,
                    write: 1,
                    handoff: 0,
                },
            }),
        };

        // Plain mode: agent + agents + tokens + memory (brief check, read/write arrows, notes, handoff).
        assert_eq!(
            format_status(&snap, StatusColorMode::None, 8),
            "agy ◉┈●○ · 42.3k tok │ mem ✓ · ↓3 ↑1 · 15 notes ⚑1"
        );

        // Colored mode: brief ✓ green bold, ↓ sky-blue, ↑ green bold, notes neutral, ⚑ yellow bold, zero `#[default]`.
        let colored = format_status(&snap, StatusColorMode::State, 8);
        assert!(colored.contains("#[fg=colour81,bold]mem#[fg=default,nobold]"));
        assert!(colored.contains("#[fg=green,bold]✓#[fg=default,nobold]"));
        assert!(colored.contains("#[fg=colour75]↓3#[fg=default]"));
        assert!(colored.contains("#[fg=green,bold]↑1#[fg=default,nobold]"));
        assert!(colored.contains("#[fg=colour250]15 notes#[fg=default]"));
        assert!(colored.contains("#[fg=colour221,bold]⚑1#[fg=default,nobold]"));
        assert!(!colored.contains("#[default]"), "{colored}");

        // Memory off with existing project pages.
        let off_snap = StatusSnapshot {
            platform: SessionPlatform::ClaudeCode,
            busy: false,
            main_model: Some("claude-opus-4-6".to_owned()),
            levels: vec![],
            total_tokens: 1_240_000,
            memory: Some(MemoryStatus {
                enabled: Some(false),
                vault_exists: true,
                project_pages: 5,
                global_pages: 0,
                pending_handoffs: 0,
                calls: MemoryCallCounts::ZERO,
            }),
        };
        assert_eq!(
            format_status(&off_snap, StatusColorMode::None, 8),
            "claude ○ · 1.2M tok │ mem off · 5 notes"
        );

        // Memory enabled with brief done and empty vault omits arrows.
        let brief_only = StatusSnapshot {
            platform: SessionPlatform::OpenCode,
            busy: false,
            main_model: None,
            levels: vec![],
            total_tokens: 0,
            memory: Some(MemoryStatus {
                enabled: Some(true),
                vault_exists: false,
                project_pages: 0,
                global_pages: 0,
                pending_handoffs: 0,
                calls: MemoryCallCounts {
                    brief: 1,
                    ..MemoryCallCounts::ZERO
                },
            }),
        };
        assert_eq!(
            format_status(&brief_only, StatusColorMode::None, 8),
            "opencode ○ │ mem ✓ · 0 notes"
        );

        // Singular note uses `1 note`, missing brief shows `mem ○`.
        let no_brief = StatusSnapshot {
            memory: Some(MemoryStatus {
                vault_exists: true,
                project_pages: 1,
                pending_handoffs: 1,
                calls: MemoryCallCounts {
                    search: 1,
                    ..MemoryCallCounts::ZERO
                },
                ..MemoryStatus::default()
            }),
            ..brief_only.clone()
        };
        assert_eq!(
            format_status(&no_brief, StatusColorMode::None, 8),
            "opencode ○ │ mem ○ · ↓1 · 1 note ⚑1"
        );

        // Existing empty vault without explicit launch flag still displays `mem ○ · 0 notes`.
        let empty_existing = StatusSnapshot {
            memory: Some(MemoryStatus {
                vault_exists: true,
                ..MemoryStatus::default()
            }),
            ..brief_only.clone()
        };
        assert_eq!(
            format_status(&empty_existing, StatusColorMode::None, 8),
            "opencode ○ │ mem ○ · 0 notes"
        );

        // Unknown launch flag + missing vault + 0 calls: memory segment omitted completely.
        let hidden_mem = StatusSnapshot {
            memory: Some(MemoryStatus::default()),
            ..brief_only.clone()
        };
        assert_eq!(
            format_status(&hidden_mem, StatusColorMode::None, 8),
            "opencode ○"
        );
    }

    #[test]
    fn compact_tokens_format_cleanly() {
        assert_eq!(format_compact_tokens(850), "850 tok");
        assert_eq!(format_compact_tokens(1_000), "1k tok");
        assert_eq!(format_compact_tokens(1_240), "1.2k tok");
        assert_eq!(format_compact_tokens(42_340), "42.3k tok");
        assert_eq!(format_compact_tokens(99_950), "100k tok");
        assert_eq!(format_compact_tokens(128_400), "128k tok");
        assert_eq!(format_compact_tokens(999_500), "1M tok");
        assert_eq!(format_compact_tokens(1_240_000), "1.2M tok");
    }

    #[test]
    fn state_and_model_color_modes_preserve_background_without_resetting_all_styles() {
        let snap = base_snap(
            SessionPlatform::ClaudeCode,
            true,
            Some("claude-opus-4-6"),
            vec![vec![
                dot(AgentState::Running, Some("claude-sonnet-4-6")),
                dot(AgentState::Interrupted, Some("claude-haiku-4-5")),
            ]],
        );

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
        let snap = base_snap(
            SessionPlatform::Antigravity,
            false,
            None,
            vec![vec![dot(AgentState::Completed, None)]],
        );
        let styled = format_status(&snap, StatusColorMode::State, 8);
        assert!(styled.contains("#[fg=cyan]agy#[fg=default]"), "{styled}");
        assert!(styled.contains("#[fg=colour250]○#[fg=default]"), "{styled}");
        assert!(styled.contains("#[fg=colour245]┈#[fg=default]"), "{styled}");
        assert!(!styled.contains("#[default]"), "{styled}");
    }

    #[test]
    fn status_for_fixture_session_reads_hierarchy_and_session_metadata_read_only() {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/session_deep/projects/-Users-dev-proj-demo/5e55105e-0000-4000-8000-000000000001.jsonl");
        let chosen = ChosenSession {
            path: fixture,
            session: SessionId::new("5e55105e-0000-4000-8000-000000000001"),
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

    #[test]
    fn read_only_memory_status_inspects_vault_without_creating_missing_directories() {
        use memory::{CreateHandoffInput, Kind, MemoryStore, Scope, WritePageInput};

        let base = std::env::temp_dir().join(format!(
            "agent-manager-tmux-status-mem-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let project = base.join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let missing_vault = base.join("missing-vault");

        // Missing vault must not be created on disk.
        let missing_status =
            read_only_memory_status(&missing_vault, &project, Some(true), MemoryCallCounts::ZERO);
        assert!(!missing_vault.exists());
        assert_eq!(
            missing_status,
            MemoryStatus {
                enabled: Some(true),
                vault_exists: false,
                project_pages: 0,
                global_pages: 0,
                pending_handoffs: 0,
                calls: MemoryCallCounts::ZERO,
            }
        );

        // Real vault with 1 project page, 1 global rule, and 1 pending handoff.
        let vault_dir = base.join("vault");
        let store = MemoryStore::open(&vault_dir).unwrap();
        let pid = resolve_project_id(&project);
        store
            .write_page(
                &pid,
                WritePageInput {
                    scope: Scope::Project,
                    kind: Kind::Note,
                    slug: "arch".to_owned(),
                    title: "Arch".to_owned(),
                    summary: "Summary".to_owned(),
                    body: "Body".to_owned(),
                    tags: vec![],
                    links: vec![],
                    expires_at: None,
                    pinned: false,
                },
            )
            .unwrap();
        store
            .write_page(
                &pid,
                WritePageInput {
                    scope: Scope::Global,
                    kind: Kind::Rule,
                    slug: "pref".to_owned(),
                    title: "Pref".to_owned(),
                    summary: "Summary".to_owned(),
                    body: "Body".to_owned(),
                    tags: vec![],
                    links: vec![],
                    expires_at: None,
                    pinned: false,
                },
            )
            .unwrap();
        store
            .create_handoff(
                &pid,
                CreateHandoffInput {
                    title: "Continue".to_owned(),
                    summary: "Finish tests".to_owned(),
                    next_steps: vec![],
                    files: vec![],
                    from_agent: Some("agy".to_owned()),
                },
            )
            .unwrap();

        let calls = MemoryCallCounts {
            brief: 1,
            search: 1,
            ..MemoryCallCounts::ZERO
        };
        let status = read_only_memory_status(&vault_dir, &project, Some(true), calls);
        assert_eq!(
            status,
            MemoryStatus {
                enabled: Some(true),
                vault_exists: true,
                project_pages: 1,
                global_pages: 1,
                pending_handoffs: 1,
                calls,
            }
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_session_hint_preserves_pinned_root() {
        let argv = vec![
            "--source".to_owned(),
            "claude".to_owned(),
            "--root".to_owned(),
            "/Users/dev/.claude-work".to_owned(),
            "--project".to_owned(),
            "/Users/dev/work".to_owned(),
            "--session".to_owned(),
            "22e2e736-a903-4ba9-a545-ea146cebb7cc".to_owned(),
            "--wait".to_owned(),
        ];
        let hint = extract_session_hint(&argv);
        assert_eq!(hint.source, Some(SourceChoice::Claude));
        assert_eq!(hint.root, Some(PathBuf::from("/Users/dev/.claude-work")));
        assert_eq!(
            hint.session.as_deref(),
            Some("22e2e736-a903-4ba9-a545-ea146cebb7cc")
        );
    }
}
