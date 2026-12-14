//! Pure layout `f(snapshot, width, height) -> Frame` (D4, D5).
//!
//! No `ratatui::Frame`, no disk, no clock, no terminal: the instant is an
//! injected value (`Snapshot::now`). The translation of the frame into widgets
//! belongs to `draw`.

use super::console::Console;
use super::cpu_meter::indicator_text;
use super::divider::{self, LIMITS};
use super::frame::{
    Band, Block, CornerLogo, Frame, Highlight, LineBuilder, OutlineText, Rectangle, Region,
    Segment, abbreviate, fixed_width, graphemes_with_width, width,
};
use super::graph::{Graph, Stage, sanitize};
use super::keys::SHORTCUTS;
use super::swarm_art::{
    CLAUDE_LEAD_PALETTE, CODEX_LEAD_PALETTE, GOOGLE_CREATURE_PALETTE, MascotKind,
    OPENCODE_LEAD_PALETTE, PaletteKey, PixelCell, QUEEN_PALETTE, SLEEP_MUTED, SPRITE_HEIGHT,
    SPRITE_WIDTH, STOPPED_COLOR, SpriteGlyph, SpriteKey, SpritePlacement, SpriteVariant,
    WORKING_GREEN, active_mascot, is_swarm_worker, monster_palette, octopus_palette,
    render_claude_corner_logo, render_codex_corner_logo, render_google_corner_logo,
    render_opencode_corner_logo, robot_palette, worker_label, worker_palette,
};
use super::theme::{self, Family, Role, Theme};
use crate::observer::Observer;
use crate::summary::split_omitted;
use chrono::{DateTime, Utc};
use monitor_domain::{
    AgentState, AgentView, Counts, LogEntry, LogKind, Origin, SessionColor, SessionPlatform,
    Tokens, Tree,
};
use ratatui::style::Color;
use std::collections::HashMap;
use unicode_segmentation::UnicodeSegmentation;

/// Floor of the log in the vertical contest (spec: "Altura disputada", contested height).
pub const LOG_FLOOR: u16 = 4;
/// Default number of visible log entry lines targeted by dynamic auto-resize.
pub const DEFAULT_TARGET_LOG_LINES: u16 = 5;
const TITLE_HEIGHT: u16 = 1;
const LEGEND_HEIGHT: u16 = 1;
/// Only the status bar: what separates the log from what comes above it is the
/// dotted ruler of the log itself (18.3).
const FOOTER_HEIGHT: u16 = 1;
/// Reading position in the log: the `(moment, seq)` key of the newest entry
/// that was in view when scrolling was paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogAnchor {
    pub moment: DateTime<Utc>,
    pub seq: u64,
}

/// Horizontal alignment of the graph boxes inside the available width (`a`, `s`, `d`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HorizontalAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl HorizontalAlign {
    /// Parses a configuration string (`"left"`, `"center"`, `"right"`, case-insensitive).
    pub fn from_name(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Self::Left),
            "center" => Some(Self::Center),
            "right" => Some(Self::Right),
            _ => None,
        }
    }

    /// Horizontal offset `dx` in cells for `content` width inside `available` width.
    /// Returns `0` when `content == 0` or `content >= available`.
    pub fn offset(self, available: u16, content: u16) -> u16 {
        if content == 0 {
            return 0;
        }
        let spare = available.saturating_sub(content);
        match self {
            Self::Left => 0,
            Self::Center => spare / 2,
            Self::Right => spare,
        }
    }
}

/// View state the user controls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct View {
    pub scroll_paused: bool,
    /// Only valid with scrolling paused; `None` while paused = the log was empty.
    pub log_anchor: Option<LogAnchor>,
    pub help: bool,
    /// Boxes-only mode (`b`): hides the top bar (title + legend) and bottom
    /// sections (log + footer), leaving only the graph boxes centered vertically.
    pub boxes_only: bool,
    /// Horizontal alignment of the graph boxes (`a` = left, `s` = center, `d` = right).
    pub align: HorizontalAlign,
    /// Corner metadata on the outer panel border (`l`), shown when the title bar is hidden.
    pub border_info: bool,
    /// Hide the top title bar and bottom status bar in log mode (`boxes_only == false`).
    /// Enabled by default via [`super::config::ViewConfig`] (`bars = false`); the transient
    /// `/` command console still opens on 1 line while active.
    pub hide_bars: bool,
}

impl View {
    /// Pauses scrolling at the point `anchor` (the newest entry in view).
    pub fn pause(self, anchor: Option<LogAnchor>) -> Self {
        Self {
            scroll_paused: true,
            log_anchor: anchor,
            ..self
        }
    }

    /// Resumes automatic scrolling: the log goes back to following the newest entry.
    pub fn resume(self) -> Self {
        Self {
            scroll_paused: false,
            log_anchor: None,
            ..self
        }
    }
}

/// What is known about the main session. Missing is `None`, never a default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MainSession {
    pub id: Option<String>,
    /// Real session or swarm title recorded in the transcript
    /// (`/rename` > `custom-title`/`agent-name` > `ai-title`/`swarm title`).
    pub title: Option<String>,
    pub directory: Option<String>,
    pub git_branch: Option<String>,
    /// Tool version; only shows up when the transcript records it.
    pub version: Option<String>,
    /// Platform that produced the observed session, when known.
    pub platform: Option<SessionPlatform>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub advisor: Option<String>,
    pub busy: bool,
}

/// Immutable snapshot that the layout consumes.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub session: MainSession,
    pub tree: Tree,
    pub log_entries: Vec<LogEntry>,
    pub counts: Counts,
    pub tokens: Tokens,
    pub warnings: Vec<String>,
    /// Configuration warnings (theme, rate): one line in the footer.
    pub config_warnings: Vec<String>,
    /// Transcript lines that the translator did not recognize.
    pub unrecognized: u64,
    /// Transcript lines that are not valid JSON or came in incomplete.
    pub malformed: u64,
    pub view: View,
    pub theme: Theme,
    /// Injected clock: the layout never looks at the system's.
    pub now: DateTime<Utc>,
    /// Own-process CPU, in % of one core; `None` = unavailable.
    pub cpu: Option<f64>,
    /// Animation frame: advances on every tick while the session is busy.
    pub tick: u64,
    /// Graph height chosen on the divider, as the user asked for it and
    /// unclamped; `None` = they never touched it, and the automatic vertical contest applies.
    pub graph_height: Option<u16>,
    /// **Effective** session color of this frame, already resolved between the two
    /// sources (transcript and console); `None` = nobody chose one.
    pub session_color: Option<SessionColor>,
    /// Command console (`/`): while it is open it takes over the status bar's line.
    pub console: Console,
}

impl Snapshot {
    /// The same snapshot at animation tick `tick`.
    pub fn with_tick(mut self, tick: u64) -> Self {
        self.tick = tick;
        self
    }

    /// The same snapshot with the graph height chosen on the divider.
    pub fn with_graph_height(mut self, height: Option<u16>) -> Self {
        self.graph_height = height;
        self
    }

    /// The same snapshot with the session color chosen in the panel's console.
    ///
    /// It is the **only** place where the precedence between the two sources lives:
    /// `Some(color)` replaces the effective color (the console overrides, for the
    /// current run, what the transcript's `/color` said), and `None` leaves the
    /// transcript's. `Some(SessionColor::Default)` is **not** the same as `None`: it
    /// is the choice of going back to the theme's color, while `None` is going back to
    /// following the transcript.
    pub fn with_color_override(mut self, color: Option<SessionColor>) -> Self {
        if color.is_some() {
            self.session_color = color;
        }
        self
    }

    /// The same snapshot with the state of the command console.
    pub fn with_console(mut self, console: Console) -> Self {
        self.console = console;
        self
    }

    /// Color of a role in this frame: what the theme says, except for `Role::Border`,
    /// which the session color overrides (`/color`).
    pub fn color(&self, role: Role) -> Color {
        match role {
            Role::Border => theme::outline_color(&self.theme, self.session_color.as_ref()),
            other => self.theme.color(other),
        }
    }

    /// The same snapshot with the configuration warnings to display.
    pub fn with_config_warnings(mut self, warnings: Vec<String>) -> Self {
        self.config_warnings = warnings;
        self
    }

    /// Key of the newest log entry: it is where `View::pause` anchors the reading.
    pub fn current_anchor(&self) -> Option<LogAnchor> {
        self.log_entries.last().map(|e| LogAnchor {
            moment: e.timestamp,
            seq: e.seq,
        })
    }

    /// Builds the snapshot from the observer. Does not touch the terminal or disk
    /// (the observer has already read what it had to read).
    pub fn from_observer(
        observer: &Observer,
        theme: Theme,
        view: View,
        now: DateTime<Utc>,
        cpu: Option<f64>,
    ) -> Self {
        let state = observer.state();
        let tree = observer.tree(now);
        Self {
            session: MainSession {
                id: state.session().map(|s| s.as_str().to_owned()),
                title: observer.session_title().map(str::to_owned),
                directory: state.directory().map(str::to_owned),
                git_branch: state.git_branch().map(str::to_owned),
                version: state.version().map(str::to_owned),
                platform: state.platform(),
                model: state.model().map(str::to_owned),
                effort: state.effort().map(str::to_owned),
                advisor: state.advisor().map(str::to_owned),
                busy: observer.busy(now),
            },
            counts: tree.counts(),
            tree,
            log_entries: state.log().entries().cloned().collect(),
            tokens: state.tokens(),
            warnings: observer.failures().to_vec(),
            config_warnings: Vec::new(),
            unrecognized: state.unrecognized(),
            malformed: observer.malformed(),
            view,
            theme,
            now,
            cpu,
            tick: 0,
            graph_height: None,
            session_color: state.session_color().cloned(),
            console: Console::Closed,
        }
    }

    /// Builds a clean placeholder snapshot for waiting/late-attach mode before a
    /// transcript appears on disk. Keeps the same outer border title, provider
    /// root card, and (when logs are enabled) dotted divider + helpful log line
    /// so transitioning to live observation is seamless with no layout jump.
    pub fn waiting(
        label: impl Into<String>,
        platform: Option<SessionPlatform>,
        message: impl Into<String>,
        theme: Theme,
        view: View,
        now: DateTime<Utc>,
        cpu: Option<f64>,
    ) -> Self {
        let label = label.into();
        let message = message.into();
        let tree = Tree::build(
            &[],
            &HashMap::new(),
            &HashMap::new(),
            now,
            chrono::TimeDelta::seconds(300),
        );
        let log_entries = if message.trim().is_empty() {
            Vec::new()
        } else {
            vec![LogEntry {
                timestamp: now,
                seq: 0,
                origin: Origin::Main,
                kind: LogKind::Assistant,
                text: message,
            }]
        };
        Self {
            session: MainSession {
                title: Some(label),
                platform,
                busy: false,
                ..MainSession::default()
            },
            counts: tree.counts(),
            tree,
            log_entries,
            tokens: Tokens::ZERO,
            warnings: Vec::new(),
            config_warnings: Vec::new(),
            unrecognized: 0,
            malformed: 0,
            view,
            theme,
            now,
            cpu,
            tick: 0,
            graph_height: None,
            session_color: None,
            console: Console::Closed,
        }
    }
}

pub(super) fn or_unknown(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("unknown")
}

const MOTION_FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const STATIC_GLYPH: char = '○';

/// Motion indication (pure function). With the session busy, it advances with the
/// tick; idle, it is a single static glyph. The root and the running nodes use
/// this same function, so they move together.
pub fn indicator(tick: u64, busy: bool) -> char {
    if busy {
        MOTION_FRAMES[(tick % MOTION_FRAMES.len() as u64) as usize]
    } else {
        STATIC_GLYPH
    }
}

/// Model name for display:
/// - `claude-opus-5` becomes `opus-5`, `claude-sonnet-5-5` becomes `sonnet-5.5`
/// - `gemini-4-neon-high` becomes `gem-4-neon`, `gemini-4-hydrogen-tiered-high`
///   becomes `gem-4-hydrogen`, `gemini-2.5-pro` becomes `gem-2.5-pro`
///
/// Only matches known version + variant shapes; any other name (including one
/// with a date at the end, which is not a version) comes back **whole**, so
/// nothing looks like a known model without being one. The state keeps the full name.
pub fn abbreviate_model(name: &str) -> String {
    let short_num = |p: &str| (1..=2).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
    // Strip optional provider prefix (e.g. `anthropic/claude-sonnet-4-6`, `openai/gpt-5.6-sol`,
    // `google/gemini-2.5-pro`, `deepseek/deepseek-v4.1-flash`).
    let unprefixed = match name.rsplit_once('/') {
        Some((prov, rest)) if !prov.is_empty() && !rest.is_empty() => rest,
        _ => name,
    };
    if let Some(rest) = unprefixed.strip_prefix("claude-") {
        let (core, bracket_suffix) = match rest.find('[') {
            Some(idx) if rest.ends_with(']') => (&rest[..idx], &rest[idx..]),
            _ => (rest, ""),
        };
        let mut parts = core.split('-');
        let family = parts.next().unwrap_or("");
        let version: Vec<&str> = parts.collect();
        let valid_version = if version.len() == 1 && version[0].contains('.') {
            let dot_parts: Vec<&str> = version[0].split('.').collect();
            (1..=2).contains(&dot_parts.len()) && dot_parts.iter().all(|p| short_num(p))
        } else {
            (1..=2).contains(&version.len()) && version.iter().all(|p| short_num(p))
        };
        if ["opus", "sonnet", "haiku"].contains(&family) && valid_version {
            return format!("{family}-{}{bracket_suffix}", version.join("."));
        }
        return unprefixed.to_owned();
    }
    if let Some(rest) = unprefixed.strip_prefix("gemini-") {
        if let Some((ver, after_ver)) = rest.split_once('-') {
            let valid_ver = ver.split('.').count() <= 2 && ver.split('.').all(short_num);
            if valid_ver {
                let mut variant = after_ver;
                for suffix in ["-xhigh", "-high", "-medium", "-low", "-max"] {
                    if let Some(stripped) = variant.strip_suffix(suffix) {
                        variant = stripped;
                        break;
                    }
                }
                if let Some(stripped) = variant.strip_suffix("-tiered") {
                    variant = stripped;
                }
                if ["pro", "flash", "flash-lite", "ultra", "neon", "hydrogen"].contains(&variant) {
                    return format!("gem-{ver}-{variant}");
                }
            }
        }
    }
    // DeepSeek: preserve version + tier cleanly (`deepseek-v4.1-flash` -> `ds-v4.1-flash`,
    // `deepseek-v4-pro` -> `ds-v4-pro`, `deepseek-chat-v3.2` -> `ds-v3.2`, `deepseek-r1` -> `ds-r1`).
    if let Some(rest) = unprefixed.strip_prefix("deepseek-") {
        let cleaned = rest.strip_prefix("chat-").unwrap_or(rest);
        if !cleaned.is_empty() {
            return format!("ds-{cleaned}");
        }
    }
    // GPT: keep version + variant, stripping only trailing effort suffixes (`-xhigh`, `-high`, `-medium`, `-low`).
    if unprefixed.starts_with("gpt-") {
        let mut trimmed = unprefixed;
        for suffix in ["-xhigh", "-high", "-medium", "-low"] {
            if let Some(stripped) = trimmed.strip_suffix(suffix) {
                trimmed = stripped;
                break;
            }
        }
        return trimmed.to_owned();
    }
    // Qwen: preserve version and tier (`qwen3.8-max`, `qwen-2.5-coder-32b`), stripping verbose `-instruct`.
    if unprefixed.starts_with("qwen") {
        return unprefixed
            .strip_suffix("-instruct")
            .unwrap_or(unprefixed)
            .to_owned();
    }
    unprefixed.to_owned()
}

/// Family name in the legend (text equivalent to the color, finding 16).
fn family_name(f: Family) -> &'static str {
    match f {
        Family::Opus => "opus",
        Family::Sonnet => "sonnet",
        Family::Haiku => "haiku",
        Family::GeminiPro => "gemini-pro",
        Family::GeminiFlash => "gemini-flash",
        Family::Gemini => "gemini",
        Family::Unknown => "unknown",
    }
}

/// One entry per **present** family (agents of the tree and the session's
/// model), in fixed order. In Antigravity Swarm or Claude Code Octopus sessions,
/// shows the mascot lead & agent status legend instead.
fn legend_line(i: &Snapshot, cols: usize) -> (String, Vec<Segment>) {
    match active_mascot(i) {
        Some(MascotKind::Bee) => bee_legend_line(i, cols),
        Some(kind @ (MascotKind::Octopus | MascotKind::Robot | MascotKind::Codex)) => {
            mascot_lead_legend_line(i, kind, cols)
        }
        None => family_legend_line(i, cols),
    }
}

fn bee_legend_line(i: &Snapshot, cols: usize) -> (String, Vec<Segment>) {
    let mut working = 0usize;
    let mut waiting = 0usize;
    let mut stopped = 0usize;
    for a in i.tree.agents().filter(|a| is_swarm_worker(a)) {
        match a.state {
            AgentState::Running => working += 1,
            AgentState::Completed => waiting += 1,
            AgentState::Interrupted => stopped += 1,
            AgentState::Unknown => {}
        }
    }
    let mut l = LineBuilder::new();
    l.fixed_colored("♛ coordinator", Role::Session, QUEEN_PALETTE.accent)
        .fixed("   ")
        .fixed_colored(
            &format!("● {working} working"),
            if working > 0 {
                Role::Running
            } else {
                Role::Dim
            },
            if working > 0 {
                WORKING_GREEN
            } else {
                SLEEP_MUTED
            },
        )
        .fixed("   ")
        .fixed_colored(&format!("○ {waiting} waiting"), Role::Dim, SLEEP_MUTED);
    if stopped > 0 {
        l.fixed("   ")
            .fixed_colored(&format!("× {stopped} stopped"), Role::Error, STOPPED_COLOR);
    }
    l.up_to_with_segments(cols)
}

fn mascot_lead_legend_line(i: &Snapshot, kind: MascotKind, cols: usize) -> (String, Vec<Segment>) {
    let c = i.counts;
    let (lead_text, lead_color) = match kind {
        MascotKind::Robot => ("♛ opencode", OPENCODE_LEAD_PALETTE.accent),
        MascotKind::Codex => ("♛ codex", CODEX_LEAD_PALETTE.accent),
        _ => ("♛ claude", CLAUDE_LEAD_PALETTE.body),
    };
    let mut l = LineBuilder::new();
    l.fixed_colored(lead_text, Role::Session, lead_color)
        .fixed("   ")
        .fixed_colored(
            &format!("● {} working", c.running),
            if c.running > 0 {
                Role::Running
            } else {
                Role::Dim
            },
            if c.running > 0 {
                WORKING_GREEN
            } else {
                SLEEP_MUTED
            },
        )
        .fixed("   ")
        .fixed_colored(&format!("✓ {} done", c.completed), Role::Done, SLEEP_MUTED);
    if c.interrupted > 0 {
        l.fixed("   ").fixed_colored(
            &format!("× {} stopped", c.interrupted),
            Role::Error,
            STOPPED_COLOR,
        );
    }
    if c.unknown > 0 {
        l.fixed("   ")
            .fixed_colored(&format!("? {} unknown", c.unknown), Role::Dim, SLEEP_MUTED);
    }
    l.up_to_with_segments(cols)
}

fn family_legend_line(i: &Snapshot, cols: usize) -> (String, Vec<Segment>) {
    let mut present: Vec<Family> = i
        .tree
        .agents()
        .map(|a| Family::from_model(a.model.as_deref()))
        .chain(
            i.session
                .model
                .as_deref()
                .map(|m| Family::from_model(Some(m))),
        )
        .collect();
    let order = [
        Family::Opus,
        Family::Sonnet,
        Family::Haiku,
        Family::GeminiPro,
        Family::GeminiFlash,
        Family::Gemini,
        Family::Unknown,
    ];
    present.sort_by_key(|f| order.iter().position(|o| o == f));
    present.dedup();
    let mut l = LineBuilder::new();
    if present.is_empty() {
        l.fixed("no model in use");
    }
    for (n, f) in present.iter().enumerate() {
        if n > 0 {
            l.fixed("   ");
        }
        l.fixed_with("■", Some(Role::Family(*f)))
            .fixed(" ")
            .fixed(family_name(*f));
    }
    l.up_to_with_segments(cols)
}

/// Platform badge shown at the left of the title bar (logo + name), so the
/// observed platform is recognizable at a glance even without color.
fn platform_logo(platform: Option<SessionPlatform>) -> Option<&'static str> {
    match platform {
        Some(SessionPlatform::ClaudeCode) => Some("✻ Claude"),
        Some(SessionPlatform::Antigravity) => Some("✦ Gemini"),
        Some(SessionPlatform::OpenCode) => Some("◈ OpenCode"),
        Some(SessionPlatform::Codex) => Some("◎ Codex"),
        None => None,
    }
}

/// Title bar: `[<logo>  ]session <8 characters>  cwd …  branch …  <platform> [<version>]  cpu …`
/// Returns the rendered line and the width of the leading logo badge (for bold styling), if shown.
fn title_line(i: &Snapshot, cols: usize) -> (String, usize) {
    let s = &i.session;
    let short_id: String =
        s.id.as_deref()
            .map(|id| id.chars().take(8).collect())
            .unwrap_or_else(|| "unknown".to_owned());
    let logo = platform_logo(s.platform);
    let logo_width = logo.map(fixed_width).unwrap_or(0);
    let cwd = or_unknown(&s.directory);
    let source_badge: Option<String> = match (s.platform, s.version.as_deref()) {
        (Some(SessionPlatform::Antigravity), Some(v)) => Some(format!("Antigravity {v}")),
        (Some(SessionPlatform::Antigravity), None) => Some("Antigravity".to_owned()),
        (Some(SessionPlatform::OpenCode), Some(v)) => Some(format!("OpenCode {v}")),
        (Some(SessionPlatform::OpenCode), None) => Some("OpenCode".to_owned()),
        (Some(SessionPlatform::Codex), Some(v)) => Some(format!("Codex {v}")),
        (Some(SessionPlatform::Codex), None) => Some("Codex".to_owned()),
        (_, Some(v)) => Some(format!("Claude Code {v}")),
        (_, None) => None,
    };
    let branch = or_unknown(&s.git_branch);
    let cpu = indicator_text(i.cpu);
    // Text and width together: what is fixed interface text is measured by `fixed_width`
    // and what came from the session, by `width` (ASCII shortcut).
    let assemble = |with_logo: bool, with_version: bool, with_branch: bool, with_cwd: &str| {
        let mut t = String::new();
        let mut l = 0usize;
        if let (true, Some(badge)) = (with_logo, logo) {
            t.push_str(badge);
            t.push_str("  ");
            l += logo_width + 2;
        }
        t.push_str(&format!("session {short_id}  cwd {with_cwd}"));
        l += fixed_width("session   cwd ") + width(&short_id) + width(with_cwd);
        if with_branch {
            t.push_str(&format!("  branch {branch}"));
            l += fixed_width("  branch ") + width(branch);
        }
        if let (true, Some(badge)) = (with_version, source_badge.as_deref()) {
            t.push_str(&format!("  {badge}"));
            l += 2 + width(badge);
        }
        t.push_str(&format!("  {cpu}"));
        l += 2 + fixed_width(&cpu);
        (t, l)
    };
    for (v, r) in [(true, true), (false, true), (false, false)] {
        let (t, l) = assemble(true, v, r, cwd);
        if l <= cols {
            return (t, logo_width);
        }
    }
    // The cwd loses its beginning until it fits; if not even a useful stretch of it fits (the
    // ellipsis plus one character), the field drops entirely, label included.
    let prefix = assemble(true, false, false, "").1;
    let spare = cols.saturating_sub(prefix);
    if spare >= 2 {
        let (t, l) = assemble(true, false, false, &cut_from_left(cwd, spare));
        if l <= cols {
            return (t, logo_width);
        }
    }
    // Try without cwd: logo + session + cpu, then session + cpu, then only cpu.
    if let Some(badge) = logo {
        let with_logo = format!("{badge}  session {short_id}  {cpu}");
        if fixed_width(&with_logo) <= cols {
            return (with_logo, logo_width);
        }
    }
    let with_session = format!("session {short_id}  {cpu}");
    if fixed_width(&with_session) <= cols {
        return (with_session, 0);
    }
    (abbreviate(&cpu, cols), 0)
}

/// Keeps the end of the text: `…` at the start and the last cells that fit in `max`.
fn cut_from_left(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut end: Vec<&str> = Vec::new();
    let mut used = 1; // the ellipsis
    // Per grapheme: cutting per char splits the cluster (ZWJ emoji, skin tone).
    for c in text.graphemes(true).rev() {
        let l = fixed_width(c);
        if used + l > max {
            break;
        }
        used += l;
        end.push(c);
    }
    format!("…{}", end.into_iter().rev().collect::<String>())
}

/// Builds `m` cut to `cols` **preserving `suffix`** at the end: what gets
/// cut is the body, never the suffix (it carries the omitted size, finding 9, or
/// the warning counter). Only when not even the suffix fits is it abbreviated.
fn up_to_with_suffix(m: LineBuilder, suffix: &str, cols: usize) -> (String, Vec<Segment>) {
    if suffix.is_empty() {
        return m.up_to_with_segments(cols);
    }
    let reserve = fixed_width(suffix);
    if reserve >= cols {
        return (abbreviate(suffix.trim_start(), cols), Vec::new());
    }
    let (mut line, segments) = m.up_to_with_segments(cols - reserve);
    line.push_str(suffix);
    (line, segments)
}

/// Maximum width of the actor in the log, tiebreaker identifier included.
const ACTOR_WIDTH: usize = 24;
/// How many characters from the end of the `AgentId` form the short identifier.
const SHORT_ID_LEN: usize = 4;
/// Actor of the main session's entries.
const MAIN_ACTOR: &str = "session";

/// Short, stable identifier of the agent: the last characters of the `AgentId`
/// (it is where generated ids vary; the prefix tends to be fixed). It depends only on the id,
/// so it does not change between rounds or with discovery order.
pub fn short_id(id: &str) -> String {
    let total = id.chars().count();
    id.chars()
        .skip(total.saturating_sub(SHORT_ID_LEN))
        .collect()
}

/// Name of an agent in the log: the task description; without it, the kind; without a kind,
/// the short identifier. Never an invented value (18.4).
fn base_name(a: &AgentView) -> String {
    [a.description.as_deref(), a.kind.as_deref()]
        .into_iter()
        .flatten()
        .map(|t| sanitize(t).trim().to_owned())
        .find(|t| !t.is_empty())
        .unwrap_or_else(|| short_id(a.id.as_str()))
}

/// How many times each name appears among the tree's agents (the main
/// session counts as the owner of `session`). A name that repeats needs the
/// short identifier so the agents remain distinguishable in the log (6.4).
struct Names {
    uses: HashMap<String, usize>,
}

impl Names {
    fn da(tree: &Tree) -> Self {
        let mut uses: HashMap<String, usize> = HashMap::new();
        uses.insert(MAIN_ACTOR.to_owned(), 1);
        for a in tree.agents() {
            *uses.entry(base_name(a)).or_default() += 1;
        }
        Self { uses }
    }

    /// Actor of a subagent. What gets abbreviated, in cells, is the name; the
    /// tiebreaker identifier is never cut.
    fn of_agent(&self, a: &AgentView) -> String {
        let base = base_name(a);
        if self.uses.get(&base).copied().unwrap_or(0) <= 1 {
            return abbreviate(&base, ACTOR_WIDTH);
        }
        let short = short_id(a.id.as_str());
        let reserve = fixed_width(&short) + 1;
        format!(
            "{}#{short}",
            abbreviate(&base, ACTOR_WIDTH.saturating_sub(reserve))
        )
    }
}

/// Actor of the entry, its model family, and optional mascot RGB accent color:
/// `session` (or `coordinator` in Swarm mode) for the main session; for a
/// subagent, its task description / roster name.
fn actor(
    i: &Snapshot,
    names: &Names,
    origin: &Origin,
    mascot: Option<MascotKind>,
) -> (String, Family, Option<Color>) {
    match origin {
        Origin::Main => {
            let (label, color) = match (mascot, i.session.platform) {
                (Some(MascotKind::Bee), _) => ("coordinator", Some(QUEEN_PALETTE.accent)),
                (Some(MascotKind::Octopus), _) => (MAIN_ACTOR, Some(CLAUDE_LEAD_PALETTE.accent)),
                (Some(MascotKind::Robot), _) => (MAIN_ACTOR, Some(OPENCODE_LEAD_PALETTE.accent)),
                (Some(MascotKind::Codex), _) => (MAIN_ACTOR, Some(CODEX_LEAD_PALETTE.accent)),
                (None, Some(SessionPlatform::Antigravity)) => {
                    (MAIN_ACTOR, Some(GOOGLE_CREATURE_PALETTE.accent))
                }
                (None, Some(SessionPlatform::ClaudeCode)) => {
                    (MAIN_ACTOR, Some(CLAUDE_LEAD_PALETTE.accent))
                }
                (None, Some(SessionPlatform::OpenCode)) => {
                    (MAIN_ACTOR, Some(OPENCODE_LEAD_PALETTE.accent))
                }
                (None, Some(SessionPlatform::Codex)) => {
                    (MAIN_ACTOR, Some(CODEX_LEAD_PALETTE.accent))
                }
                (None, None) => (MAIN_ACTOR, None),
            };
            (
                label.to_owned(),
                Family::from_model(i.session.model.as_deref()),
                color,
            )
        }
        Origin::Subagent(id) => match i.tree.agent(id) {
            Some(a) => {
                let color = match (mascot, i.session.platform) {
                    (Some(MascotKind::Bee), _) if is_swarm_worker(a) => {
                        Some(worker_palette(&worker_label(a)).accent)
                    }
                    (Some(MascotKind::Bee), _) | (None, Some(SessionPlatform::Antigravity)) => {
                        Some(monster_palette(a).accent)
                    }
                    (Some(MascotKind::Octopus), _) => Some(octopus_palette(a).accent),
                    (Some(MascotKind::Robot | MascotKind::Codex), _)
                    | (None, Some(SessionPlatform::OpenCode | SessionPlatform::Codex)) => {
                        Some(robot_palette(a).accent)
                    }
                    _ => None,
                };
                (
                    names.of_agent(a),
                    Family::from_model(a.model.as_deref()),
                    color,
                )
            }
            None => (short_id(id.as_str()), Family::Unknown, None),
        },
    }
}

/// Entries that the log window shows: with scrolling paused, the ones that do not
/// go past the anchor (the new ones keep accumulating, out of view); otherwise, the end.
/// Returns the window and how many new entries were left after it.
pub fn log_window(i: &Snapshot, height: usize) -> (&[LogEntry], usize) {
    let all = &i.log_entries[..];
    let end = if i.view.scroll_paused {
        match i.view.log_anchor {
            Some(a) => all.partition_point(|e| (e.timestamp, e.seq) <= (a.moment, a.seq)),
            None => 0,
        }
    } else {
        all.len()
    };
    (&all[end.saturating_sub(height)..end], all.len() - end)
}

/// Log columns: widths of the actor and the tool name, common to all the
/// visible lines so they stay aligned.
#[derive(Clone, Copy, Default)]
struct Columns {
    actor: usize,
    tool: usize,
}

/// Maximum width of the tool name (MCP names are long).
const TOOL_WIDTH: usize = 20;

/// Separates the tool name from the rest, in tool entries. The name is
/// the first term of the text and never empty; the other entries have no such field.
fn tool_and_rest<'a>(e: &LogEntry, body: &'a str) -> (Option<String>, &'a str) {
    if e.kind != LogKind::Tool {
        return (None, body);
    }
    let (name, rest) = body.split_once(' ').unwrap_or((body, ""));
    if name.is_empty() {
        return (None, body);
    }
    (Some(abbreviate(name, TOOL_WIDTH)), rest)
}

/// `time  actor  Tool  rest (+N chars)`, with actor and tool in columns;
/// the omitted size survives the cut.
fn log_line(
    i: &Snapshot,
    names: &Names,
    columns: Columns,
    e: &LogEntry,
    cols: usize,
    mascot: Option<MascotKind>,
) -> (String, Vec<Segment>) {
    let (name, family, color_override) = actor(i, names, &e.origin, mascot);
    let (body, omitted) = split_omitted(&e.text);
    let (tool, rest) = tool_and_rest(e, body);
    let mut l = LineBuilder::new();
    // Every entry shows time and actor, even repeated: one line per entry.
    l.fixed_with(&e.timestamp.format("%H:%M:%S").to_string(), Some(Role::Dim))
        .fixed("  ");
    match color_override {
        Some(rgb) => l.data_colored(&name, Role::Family(family), rgb),
        None => l.data_with(&name, Some(Role::Family(family))),
    };
    l.fixed(&" ".repeat(columns.actor.saturating_sub(width(&name)) + 2));
    if let Some(f) = &tool {
        l.data_with(f, Some(Role::Arrow));
        if !rest.is_empty() {
            l.fixed(&" ".repeat(columns.tool.saturating_sub(width(f)) + 2));
        }
    }
    l.data(rest);
    let suffix = omitted
        .map(|n| format!(" (+{n} chars)"))
        .unwrap_or_default();
    up_to_with_suffix(l, &suffix, cols)
}

fn log_lines(i: &Snapshot, cols: usize, height: usize) -> Vec<(String, Vec<Segment>)> {
    if i.view.help {
        return help_lines(cols, height);
    }
    let mascot = active_mascot(i);
    let names = Names::da(&i.tree);
    let window = log_window(i, height).0;
    let mut columns = Columns::default();
    for e in window {
        columns.actor = columns
            .actor
            .max(width(&actor(i, &names, &e.origin, mascot).0));
        let (body, _) = split_omitted(&e.text);
        if let (Some(f), _) = tool_and_rest(e, body) {
            columns.tool = columns.tool.max(width(&f));
        }
    }
    window
        .iter()
        .map(|e| log_line(i, &names, columns, e, cols, mascot))
        .collect()
}

/// Log scrollbar: one cell per visible line, `▓` on the thumb (the reading
/// window) and `░` on the rest. It only exists when the log has more entries
/// than lines (otherwise everything fits and it disappears).
///
/// The reference is the **whole log**, not the end of the window: the length of the
/// thumb is the proportion of the log that is in view, and its top is the position of
/// that window inside the log — 0 at the first entry, bottom of the travel when the
/// window ends at the last one. Stuck to the end (automatic scrolling) the thumb stays
/// always against the bottom; with scrolling paused (6.3) it indicates the frozen
/// reading position, and as the log keeps growing below it the thumb
/// **rises** as new entries pile up outside the window (the footer
/// says how many). It does not measure progress of anything.
fn scrollbar(i: &Snapshot, lines: usize) -> Option<Vec<char>> {
    let total = i.log_entries.len();
    if i.view.help || lines == 0 || total <= lines {
        return None;
    }
    // End of the reading window within the whole log: `total` when stuck to the end,
    // where the anchor pinned the reading with scrolling paused.
    let end = total - log_window(i, 0).1;
    let length = (lines * lines / total).clamp(1, lines);
    let travel = lines - length;
    // How much of the scrollable part has already passed: the window covers `[end - lines, end)`.
    let top = travel * end.saturating_sub(lines) / (total - lines);
    Some(
        (0..lines)
            .map(|k| {
                if (top..top + length).contains(&k) {
                    '▓'
                } else {
                    '░'
                }
            })
            .collect(),
    )
}

/// Dotted ruler between the graph and the log (18.3).
const LOG_RULER: &str = "┈";

/// Number with a thousands separator: `346,395,342`.
pub fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (k, c) in digits.chars().enumerate() {
        if k > 0 && (digits.len() - k) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Help (`?`): takes up the log area and lists the shortcuts of `keys::SHORTCUTS`.
fn help_lines(cols: usize, height: usize) -> Vec<(String, Vec<Segment>)> {
    let mut lines = vec![("shortcuts (read-only)".to_owned(), Vec::new())];
    let column = SHORTCUTS.iter().map(|(t, _)| width(t)).max().unwrap_or(0);
    for (keys, effect) in SHORTCUTS {
        let padding = " ".repeat(column - width(keys));
        let mut l = LineBuilder::new();
        l.fixed(&format!("  {keys}{padding}  {effect}"));
        lines.push((l.up_to(cols), Vec::new()));
    }
    lines.truncate(height);
    lines
}

/// `active N · done N · stopped N │ ● busy │ tokens N │ …`.
/// Only numbers and fixed text: nothing here comes from the session as text.
fn status_line(i: &Snapshot, cols: usize) -> (String, Vec<Segment>) {
    let t = i.tokens;
    let total = t
        .input
        .saturating_add(t.output)
        .saturating_add(t.cache_read)
        .saturating_add(t.cache_creation);
    let c = i.counts;
    // Color is a signal: it only paints when there is something to signal. Zero counts use the
    // neutral text color (red on `stopped 0` would say "something went wrong").
    let only_if_positive = |n: usize, role: Role| (n > 0).then_some(role);
    let mut l = LineBuilder::new();
    l.fixed_with(
        &format!("active {}", c.running),
        only_if_positive(c.running, Role::Running),
    )
    .fixed(" · ")
    .fixed_with(
        &format!("done {}", c.completed),
        only_if_positive(c.completed, Role::Done),
    )
    .fixed(" · ")
    .fixed_with(
        &format!("stopped {}", c.interrupted),
        only_if_positive(c.interrupted, Role::Error),
    )
    .fixed(" │ ");
    if i.session.busy {
        l.fixed_with("●", Some(Role::Running)).fixed(" busy");
    } else {
        l.fixed("○ idle");
    }
    if i.view.scroll_paused {
        let fresh = log_window(i, 0).1;
        l.fixed(&format!(" │ scroll paused (+{fresh} new)"));
    }
    l.fixed(&format!(" │ tokens {}", group_thousands(total)));
    // Text equivalent of the outline's color: color is never the only carrier of
    // information (finding 16). The field only shows up when there is a color in
    // effect, so the common case pays nothing for it, and it is the last piece of the
    // body: it is the first to give way in the cut, before the bad-line counter, which
    // survives it. `default` and an unknown name leave the outline in the theme's
    // color, and saying only the name would lie about what is on the screen.
    if let Some(color) = &i.session_color {
        l.fixed(" │ color ").data(color.name());
        if !theme::paints_outline(color) {
            l.fixed(" (theme)");
        }
    }
    // The counter of bad lines survives the cut when there is any: it is the body
    // that shortens (12.2). With zero bad lines it is the first to give way, like
    // any line ending. The malformed ones only show up when there is any.
    let mut counter = format!(" │ unrecognized lines {}", i.unrecognized);
    if i.malformed > 0 {
        counter.push_str(&format!(" · malformed {}", i.malformed));
    }
    if i.unrecognized == 0 && i.malformed == 0 {
        l.fixed(&counter);
        return l.up_to_with_segments(cols);
    }
    up_to_with_suffix(l, &counter, cols)
}

/// Cursor at the end of the console's line.
const CONSOLE_CURSOR: &str = "\u{258c}";

/// Console line: `/`, what was typed and the cursor; with a message, two spaces and it
/// in `Role::Dim`. It sits on the status bar's line and inherits its band.
///
/// The cut gives way from the end, so the message gives way before what the user
/// typed, which is what they need to see.
fn console_line(input: &str, message: Option<&str>, cols: usize) -> (String, Vec<Segment>) {
    let mut l = LineBuilder::new();
    // The typing is the user's own, not data from the observed session: it is measured
    // per grapheme without entering the counter of strings on the expensive path.
    l.fixed("/").fixed(input).fixed(CONSOLE_CURSOR);
    if let Some(message) = message {
        l.fixed("  ").fixed_with(message, Some(Role::Dim));
    }
    l.up_to_with_segments(cols)
}

/// Readable read failure, on one line: the first and the counter of the others.
/// Control characters become spaces and no backtrace: the text is what the `Observer`
/// built (12.1, 12.3).
fn failure_line(failures: &[String], cols: usize) -> String {
    let Some(first) = failures.first() else {
        return String::new();
    };
    let cleaned: String = first
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut l = LineBuilder::new();
    l.data(&cleaned);
    let suffix = match failures.len() {
        1 => String::new(),
        n => format!(" (+{} failures)", n - 1),
    };
    up_to_with_suffix(l, &suffix, cols).0
}

/// First configuration warning plus the counter of the others (the counter
/// survives the cut, it is the warning text that shortens).
fn warning_line(warnings: &[String], cols: usize) -> String {
    let Some(first) = warnings.first() else {
        return String::new();
    };
    let mut l = LineBuilder::new();
    l.fixed("warning: ").data(first);
    let suffix = match warnings.len() {
        1 => String::new(),
        n => format!(" (+{} warnings)", n - 1),
    };
    up_to_with_suffix(l, &suffix, cols).0
}

fn block(region: Region, y: u16, width: u16, height: u16, mut lines: Vec<String>) -> Block {
    lines.truncate(height as usize);
    Block {
        region,
        area: Rectangle {
            x: 0,
            y,
            width,
            height,
        },
        lines,
    }
}

/// Pure layout: five regions from top to bottom, the sum of the heights is `height`.
///
/// Vertical contest: title, footer and legend first (fixed); then the tree
/// gets what its positioning asks for, leaving the log at least
/// [`LOG_FLOOR`] lines; the log takes the rest.
pub fn layout(i: &Snapshot, width: u16, height: u16) -> Frame {
    layout_with_stage(i, width, height, None)
}

/// Like [`layout`], but with the degradation stage imposed. It serves the tests,
/// which compare the chosen stage with the others.
pub fn layout_with_stage(i: &Snapshot, width: u16, height: u16, stage: Option<Stage>) -> Frame {
    if !outline_fits(width, height) {
        return inner_layout(i, width, height, stage);
    }
    // The outline takes two columns and two lines, plus one column of breathing room on
    // each side between it and the content (four columns in all): the whole layout, the degradation
    // positioner included, runs in the inner space that is left, so each candidate
    // stage is positioned already without them (no estimates). Then the whole frame
    // steps back inside the outline.
    let mut q = inner_layout(i, width - 4, height - 2, stage);
    q.shift(2, 1);
    q.width = width;
    q.height = height;
    let outline_rect = Rectangle {
        x: 0,
        y: 0,
        width,
        height,
    };
    q.outline = Some(outline_rect);
    let border = |x, y, l| Highlight {
        x,
        y,
        width: l,
        role: Role::Border,
        color: i.color(Role::Border),
        bold: false,
    };
    let bottom_y = height - 1;
    q.highlights.push(border(0, 0, width));
    q.highlights.push(border(0, bottom_y, width));
    for y in 1..bottom_y {
        q.highlights.push(border(0, y, 1));
        q.highlights.push(border(width - 1, y, 1));
    }
    if i.view.border_info && (i.view.boxes_only || i.view.hide_bars) {
        populate_outline_info(i, width, 0, &mut q);
    }
    if i.view.boxes_only {
        q.corner_logo = build_corner_logo(i, outline_rect, &q);
    }
    q
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderBrand {
    Claude,
    Gemini,
    OpenCode,
    Codex,
}

fn detect_provider_fields(
    platform: Option<SessionPlatform>,
    model: Option<&str>,
) -> Option<ProviderBrand> {
    match platform {
        Some(SessionPlatform::ClaudeCode) => return Some(ProviderBrand::Claude),
        Some(SessionPlatform::Antigravity) => return Some(ProviderBrand::Gemini),
        Some(SessionPlatform::OpenCode) => return Some(ProviderBrand::OpenCode),
        Some(SessionPlatform::Codex) => return Some(ProviderBrand::Codex),
        None => {}
    }
    let model = model?.trim().to_ascii_lowercase();
    if model.starts_with("claude") {
        Some(ProviderBrand::Claude)
    } else if model.starts_with("gemini") {
        Some(ProviderBrand::Gemini)
    } else if model.starts_with("gpt-")
        || model.starts_with("codex")
        || model.starts_with("o1")
        || model.starts_with("o3")
        || model.starts_with("o4")
    {
        Some(ProviderBrand::Codex)
    } else {
        None
    }
}

fn detect_provider(session: &MainSession) -> Option<ProviderBrand> {
    detect_provider_fields(session.platform, session.model.as_deref())
}

/// Whether the observed session maps to a known corner provider logo (Claude or Google/Antigravity).
pub fn has_provider_brand(platform: Option<SessionPlatform>, model: Option<&str>) -> bool {
    detect_provider_fields(platform, model).is_some()
}

fn directory_basename(session: &MainSession) -> Option<String> {
    session
        .directory
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| {
            std::path::Path::new(d)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
                .unwrap_or(d)
        })
        .map(|d| sanitize(d).trim().to_owned())
        .filter(|d| !d.is_empty())
}

/// Session display name embedded on the top-left of the outer border in `boxes_only` mode.
///
/// Priority: (1) explicit `/rename` title > automatic title (`ai-title` / `swarm title`),
/// (2) `session.directory` basename, (3) `session.id`.
fn session_display_name(s: &MainSession) -> Option<String> {
    if let Some(title) = s
        .title
        .as_deref()
        .map(|t| sanitize(t).trim().to_owned())
        .filter(|t| !t.is_empty())
    {
        return Some(title);
    }
    if let Some(dir) = directory_basename(s) {
        return Some(dir);
    }
    s.id.as_deref()
        .map(|id| sanitize(id).trim().to_owned())
        .filter(|id| !id.is_empty())
}

fn rects_overlap(a: Rectangle, b: Rectangle) -> bool {
    if a.width == 0 || a.height == 0 || b.width == 0 || b.height == 0 {
        return false;
    }
    a.x < b.x.saturating_add(b.width)
        && b.x < a.x.saturating_add(a.width)
        && a.y < b.y.saturating_add(b.height)
        && b.y < a.y.saturating_add(a.height)
}

fn point_in_rect(x: u16, y: u16, r: Rectangle) -> bool {
    x >= r.x && x < r.x.saturating_add(r.width) && y >= r.y && y < r.y.saturating_add(r.height)
}

/// Fixed-width idle liveness frames (3 cells each) rendered beside the corner logo
/// when the entire session is idle, avoiding horizontal jitter.
const IDLE_Z_FRAMES: [&str; 3] = ["z  ", "z. ", "z.."];
/// Cells reserved to the right of the corner logo sprite for `" " + "z.."` (4 cells).
const IDLE_Z_SLOT_WIDTH: u16 = 4;

/// Builds the pixel-art provider logo inside the top-left corner of `outline`
/// (just below `╭`) in `boxes_only` mode, omitting it gracefully on any collision
/// with the graph boxes, connectors, sprites, or modal overlays.
///
/// The anti-collision guard covers the 5x2 logo sprite plus the `" z.."` idle
/// indicator slot and 1 extra cell of horizontal breathing room.
fn build_corner_logo(i: &Snapshot, outline: Rectangle, q: &Frame) -> Option<CornerLogo> {
    let provider = detect_provider(&i.session)?;
    let logo_x = outline.x.saturating_add(2);
    let logo_y = outline.y.saturating_add(1);
    let logo_w = SPRITE_WIDTH as u16;
    let logo_h = SPRITE_HEIGHT as u16;
    let total_w = logo_w.saturating_add(IDLE_Z_SLOT_WIDTH);

    // Logo + `" z.."` slot must fit strictly inside the outline's inner area.
    if logo_x.saturating_add(total_w) > outline.x.saturating_add(outline.width).saturating_sub(2)
        || logo_y.saturating_add(logo_h)
            > outline.y.saturating_add(outline.height).saturating_sub(1)
    {
        return None;
    }

    // Reserve logo + `" z.."` + 1 cell of horizontal breathing room so neither the
    // sprite nor the idle indicator ever collides with a box, connector, or overlay.
    let guard = Rectangle {
        x: logo_x,
        y: logo_y,
        width: total_w.saturating_add(1),
        height: logo_h,
    };
    if corner_logo_collides(guard, q) {
        return None;
    }

    let busy = i.session.busy || i.counts.running > 0;
    let (grid, variant, palette) = corner_logo_sprite(provider, busy, i.tick);
    let idle_z = idle_z_frame(i.now, busy);
    let (lines, pixel_cells) = corner_logo_cells(&grid, logo_x, logo_y);

    Some(CornerLogo {
        x: logo_x,
        y: logo_y,
        lines,
        pixel_cells,
        sprite_placement: SpritePlacement {
            col: logo_x,
            row: logo_y,
            cols: logo_w,
            rows: logo_h,
            sprite: SpriteKey { variant, palette },
        },
        idle_z,
    })
}

fn corner_logo_collides(guard: Rectangle, q: &Frame) -> bool {
    if q.graph.root.is_some_and(|r| rects_overlap(guard, r)) {
        return true;
    }
    if q.graph
        .nodes
        .iter()
        .any(|n| rects_overlap(guard, n.area) || point_in_rect(n.arrow.0, n.arrow.1, guard))
    {
        return true;
    }
    if q.graph
        .pixel_cells
        .iter()
        .any(|p| point_in_rect(p.x, p.y, guard))
    {
        return true;
    }
    if q.graph.sprite_placements.iter().any(|sp| {
        let r = Rectangle {
            x: sp.col,
            y: sp.row,
            width: sp.cols,
            height: sp.rows,
        };
        rects_overlap(guard, r)
    }) {
        return true;
    }
    q.blocks.iter().any(|blk| {
        blk.area.height > 0
            && rects_overlap(guard, blk.area)
            && (blk.region != Region::Graph || graph_block_collides(guard, blk))
    })
}

fn graph_block_collides(guard: Rectangle, blk: &Block) -> bool {
    for (k, line) in blk.lines.iter().enumerate() {
        let y = blk.area.y.saturating_add(k as u16);
        if y < guard.y || y >= guard.y.saturating_add(guard.height) {
            continue;
        }
        let mut x = blk.area.x;
        for (g, w) in graphemes_with_width(line) {
            if w == 0 {
                continue;
            }
            let cell_rect = Rectangle {
                x,
                y,
                width: w as u16,
                height: 1,
            };
            if !g.trim().is_empty() && rects_overlap(guard, cell_rect) {
                return true;
            }
            x = x.saturating_add(w as u16);
            if x >= guard.x.saturating_add(guard.width) {
                break;
            }
        }
    }
    false
}

fn corner_logo_sprite(
    provider: ProviderBrand,
    busy: bool,
    tick: u64,
) -> (
    [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT],
    SpriteVariant,
    PaletteKey,
) {
    let even_tick = tick % 2 == 0;
    match provider {
        ProviderBrand::Gemini => {
            let v = if !busy {
                SpriteVariant::CornerGoogleIdle
            } else if even_tick {
                SpriteVariant::CornerGoogleWorking0
            } else {
                SpriteVariant::CornerGoogleWorking1
            };
            (render_google_corner_logo(busy, tick), v, PaletteKey::Google)
        }
        ProviderBrand::Claude => {
            let v = if !busy {
                SpriteVariant::CornerClaudeIdle
            } else if even_tick {
                SpriteVariant::CornerClaudeWorking0
            } else {
                SpriteVariant::CornerClaudeWorking1
            };
            (
                render_claude_corner_logo(busy, tick),
                v,
                PaletteKey::ClaudeLead,
            )
        }
        ProviderBrand::OpenCode => {
            let v = if !busy {
                SpriteVariant::CornerOpenCodeIdle
            } else if even_tick {
                SpriteVariant::CornerOpenCodeWorking0
            } else {
                SpriteVariant::CornerOpenCodeWorking1
            };
            (
                render_opencode_corner_logo(busy, tick),
                v,
                PaletteKey::OpenCodeLead,
            )
        }
        ProviderBrand::Codex => {
            let v = if !busy {
                SpriteVariant::CornerCodexIdle
            } else if tick % 2 == 0 {
                SpriteVariant::CornerCodexWorking0
            } else {
                SpriteVariant::CornerCodexWorking1
            };
            (
                render_codex_corner_logo(busy, tick),
                v,
                PaletteKey::CodexLead,
            )
        }
    }
}

fn idle_z_frame(now: DateTime<Utc>, busy: bool) -> Option<&'static str> {
    if busy {
        return None;
    }
    let z_idx = now
        .timestamp_millis()
        .div_euclid(500)
        .rem_euclid(IDLE_Z_FRAMES.len() as i64) as usize;
    Some(IDLE_Z_FRAMES[z_idx])
}

fn corner_logo_cells(
    grid: &[[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT],
    logo_x: u16,
    logo_y: u16,
) -> (Vec<String>, Vec<PixelCell>) {
    let mut lines = Vec::with_capacity(SPRITE_HEIGHT);
    let mut pixel_cells = Vec::new();
    for (r, row_glyphs) in grid.iter().enumerate() {
        let mut line = String::with_capacity(SPRITE_WIDTH * 3);
        let y = logo_y.saturating_add(r as u16);
        for (c, g) in row_glyphs.iter().enumerate() {
            line.push(g.ch);
            if let Some(fg) = g.fg {
                pixel_cells.push(PixelCell {
                    x: logo_x.saturating_add(c as u16),
                    y,
                    fg,
                    bg: g.bg,
                });
            }
        }
        lines.push(line);
    }
    (lines, pixel_cells)
}

/// Embeds only the session display name into the top-left of the outer border
/// (`╭─ <name> ───...───╮`), leaving the remaining border strokes clean.
fn populate_outline_info(i: &Snapshot, width: u16, top_y: u16, q: &mut Frame) {
    let inner = usize::from(width).saturating_sub(2);
    let max_cols = inner.saturating_sub(4);
    if max_cols < 3 {
        return;
    }
    let Some(name) = session_display_name(&i.session) else {
        return;
    };
    let mut l = LineBuilder::new();
    l.data(&name);
    let text = l.up_to(max_cols);
    let w = fixed_width(&text);
    if w == 0 {
        return;
    }
    let trailing = inner.saturating_sub(w + 3);
    q.highlights.push(Highlight {
        x: 3,
        y: top_y,
        width: w as u16,
        role: Role::Dim,
        color: i.theme.text,
        bold: false,
    });
    q.outline_text.top = Some(format!("╭─ {text} {}╮", "─".repeat(trailing)));
}

/// Minimum height and width for the outer outline. It only shows up when the
/// interior still holds the five regions (title, legend, at least one tree line,
/// log at the floor and status): below that it is the first to give way, and the
/// small terminal keeps the lines and columns for what carries information. This way,
/// as the height falls, a region is only ever lost, never gained back.
pub const MIN_OUTLINE_HEIGHT: u16 =
    2 + TITLE_HEIGHT + LEGEND_HEIGHT + 1 + LOG_FLOOR + FOOTER_HEIGHT;
pub const MIN_OUTLINE_WIDTH: u16 = 14;

fn outline_fits(width: u16, height: u16) -> bool {
    width >= MIN_OUTLINE_WIDTH && height >= MIN_OUTLINE_HEIGHT
}

/// Pure desired pane height for `snapshot` at `width` columns, targeting
/// `target_log_lines` visible log entries and capped by `max_height`.
///
/// Depends strictly on `(snapshot, width, target_log_lines, max_height)` —
/// never on the terminal's current height — so tmux auto-resizing converges in
/// one step without `SIGWINCH` oscillation loops.
pub fn desired_height(
    snapshot: &Snapshot,
    width: u16,
    target_log_lines: u16,
    max_height: u16,
) -> u16 {
    if max_height == 0 {
        return 0;
    }

    let has_outline = width >= MIN_OUTLINE_WIDTH;
    let outline_rows: u16 = if has_outline { 2 } else { 0 };
    let inner_w = if has_outline {
        width.saturating_sub(4)
    } else {
        width
    };
    let tree = Graph::new(snapshot);

    let total = if snapshot.view.boxes_only {
        let console_h = u16::from(snapshot.console.is_open());
        let help_h = if snapshot.view.help {
            (2 + SHORTCUTS.len()) as u16
        } else {
            0
        };
        let chrome = outline_rows
            .saturating_add(console_h)
            .saturating_add(help_h);
        let avail_graph_h = max_height.saturating_sub(chrome).max(1);
        let graph_h = tree.requested_height_in(inner_w, avail_graph_h).max(1);
        chrome.saturating_add(graph_h)
    } else {
        let has_warning = !snapshot.config_warnings.is_empty();
        let has_failure = !snapshot.warnings.is_empty();
        let full_footer = FOOTER_HEIGHT + u16::from(has_warning) + u16::from(has_failure);
        let bars_h = if snapshot.view.hide_bars {
            u16::from(snapshot.console.is_open())
        } else {
            TITLE_HEIGHT.saturating_add(full_footer)
        };
        let log_block_h = if target_log_lines >= LOG_FLOOR {
            // Includes the 1-row dotted ruler (`┈┈┈`) drawn when `log_h > LOG_FLOOR`.
            target_log_lines.saturating_add(1)
        } else {
            target_log_lines
        };
        let chrome = outline_rows
            .saturating_add(bars_h)
            .saturating_add(LEGEND_HEIGHT)
            .saturating_add(log_block_h);
        let avail_graph_h = max_height.saturating_sub(chrome).max(1);
        let graph_h = match snapshot.graph_height {
            Some(chosen) => chosen.max(1),
            None => tree.requested_height_in(inner_w, avail_graph_h).max(1),
        };
        chrome.saturating_add(graph_h)
    };

    let total = if has_outline && max_height >= MIN_OUTLINE_HEIGHT {
        total.max(MIN_OUTLINE_HEIGHT)
    } else {
        total
    };

    total.min(max_height).max(1)
}

#[derive(Clone, Copy)]
struct VerticalHeights {
    title: u16,
    legend: u16,
    graph: u16,
    log: u16,
    footer: u16,
}

fn contest_graph_and_log(
    i: &Snapshot,
    tree: &Graph<'_>,
    width: u16,
    graph_min_h: u16,
    log_floor_h: u16,
    mut remaining: u16,
) -> (u16, u16) {
    let avail_graph_h = graph_min_h.saturating_add(remaining);
    let needed = tree.requested_height_in(width, avail_graph_h);
    let extra = needed.saturating_sub(graph_min_h).min(remaining);
    remaining -= extra;
    let graph_h = graph_min_h + extra;
    let log_h = log_floor_h + remaining;
    // Divider (D-b, D-c): with a chosen height, it overrides the automatic
    // contest in the space the two regions share, clamped to the minimums of the
    // moment. With space smaller than the sum of the minimums the divider
    // steps aside and the usual degradation rules apply — it does not create a new
    // small-screen case. The choice is not rewritten here: shrinking the
    // window and going back gives the adjustment back.
    let available = graph_h + log_h;
    match i.graph_height {
        Some(requested) if available >= LIMITS.min_graph + LIMITS.min_log => {
            let a = divider::heights(available, requested, LIMITS);
            (a.graph, a.log)
        }
        _ => (graph_h, log_h),
    }
}

fn allocate_vertical_heights(
    i: &Snapshot,
    tree: &Graph<'_>,
    width: u16,
    height: u16,
    full_footer: u16,
) -> VerticalHeights {
    // Vertical contest (11.1), from highest priority to lowest. The tree
    // is never hidden by height: it takes one line before anything else. Then the
    // status bar (it is where errors show up), the title and the rest of the
    // footer; the log up to the floor of four lines; the legend; and finally whatever the
    // tree still asks for beyond the first line. The order of reduction, with the
    // screen shrinking, is the inverse: legend, log (below the floor only if the
    // tree still needs it), title and footer.
    let mut remaining = height;
    let mut claim = |amount: u16| {
        let t = amount.min(remaining);
        remaining -= t;
        t
    };

    if i.view.boxes_only {
        // Boxes-only mode (`b`): hide the top bar (title + legend) and bottom
        // sections (log + footer) so the graph boxes keep their exact rendering
        // across the freed height. Modal overlays (`/` console and `?` help)
        // still claim space while open so the user is never trapped in an
        // invisible prompt or blank help screen.
        let graph_min_h = claim(1);
        let footer = if i.console.is_open() { claim(1) } else { 0 };
        let log = if i.view.help {
            // Dotted ruler + header line + every shortcut entry.
            claim((2 + SHORTCUTS.len()) as u16)
        } else {
            0
        };
        return VerticalHeights {
            title: 0,
            legend: 0,
            graph: graph_min_h + remaining,
            log,
            footer,
        };
    }

    if i.view.hide_bars {
        // Barless log mode: omit the top title bar and bottom status bar, giving
        // their rows to the graph/log contest. The modal `/` console still claims
        // 1 line while open so the prompt remains visible and usable.
        let graph_min_h = claim(1);
        let footer = if i.console.is_open() { claim(1) } else { 0 };
        let log_floor_h = claim(LOG_FLOOR);
        let legend = claim(LEGEND_HEIGHT);
        let (graph, log) =
            contest_graph_and_log(i, tree, width, graph_min_h, log_floor_h, remaining);
        return VerticalHeights {
            title: 0,
            legend,
            graph,
            log,
            footer,
        };
    }

    let graph_min_h = claim(1);
    let status_h = claim(1);
    let title = claim(TITLE_HEIGHT);
    let footer = status_h + claim(full_footer - 1);
    let log_floor_h = claim(LOG_FLOOR);
    let legend = claim(LEGEND_HEIGHT);
    let (graph, log) = contest_graph_and_log(i, tree, width, graph_min_h, log_floor_h, remaining);
    VerticalHeights {
        title,
        legend,
        graph,
        log,
        footer,
    }
}

fn push_segment_highlights(
    i: &Snapshot,
    highlights: &mut Vec<Highlight>,
    y: u16,
    segments: &[Segment],
) {
    for t in segments {
        highlights.push(Highlight {
            x: t.x as u16,
            y,
            width: t.width as u16,
            role: t.role,
            color: t.color.unwrap_or_else(|| i.color(t.role)),
            bold: false,
        });
    }
}

fn build_log_block_lines(
    i: &Snapshot,
    cols: usize,
    log_y: u16,
    log_h: u16,
    highlights: &mut Vec<Highlight>,
) -> Vec<String> {
    if log_h == 0 {
        return Vec::new();
    }
    // The log: dotted ruler at the top, only when there is a line left beyond the floor (the
    // log's floor is for entries, never yielded to the ruler), and on the right the
    // scrollbar, which takes a column from the text instead of invading it.
    let mut lines = Vec::new();
    let log_ruler = log_h > LOG_FLOOR;
    let text_lines = (log_h as usize).saturating_sub(usize::from(log_ruler));
    let bar = scrollbar(i, text_lines).filter(|_| cols >= 4);
    let text_cols = cols - usize::from(bar.is_some());
    let border = |x: usize, width: usize| Segment {
        x,
        width,
        role: Role::Border,
        color: None,
    };
    let mut current_y = log_y;
    if log_ruler {
        lines.push(LOG_RULER.repeat(cols));
        push_segment_highlights(i, highlights, current_y, &[border(0, cols)]);
        current_y += 1;
    }
    let mut entries = log_lines(i, text_cols, text_lines);
    if bar.is_some() {
        entries.resize(text_lines, (String::new(), Vec::new()));
    }
    for (k, (line, segments)) in entries.into_iter().enumerate() {
        push_segment_highlights(i, highlights, current_y + k as u16, &segments);
        match &bar {
            Some(b) => {
                let missing = text_cols.saturating_sub(fixed_width(&line));
                lines.push(format!("{line}{}{}", " ".repeat(missing), b[k]));
                push_segment_highlights(
                    i,
                    highlights,
                    current_y + k as u16,
                    &[border(text_cols, 1)],
                );
            }
            None => lines.push(line),
        }
    }
    lines
}

fn build_footer_lines(
    i: &Snapshot,
    cols: usize,
    footer_y: u16,
    footer_h: u16,
    highlights: &mut Vec<Highlight>,
) -> Vec<String> {
    if footer_h == 0 {
        return Vec::new();
    }
    // With the console open, its line **replaces** the status bar's: no new line is
    // created, so the vertical contest and the degradation stay as they are (the console is
    // modal and passing). The configuration-warning and failure lines, above, stay as they are.
    let mut footer_lines = Vec::new();
    let (status, segments) = match &i.console {
        Console::Open { input, message } => console_line(input, message.as_deref(), cols),
        Console::Closed => status_line(i, cols),
    };
    if !i.config_warnings.is_empty() {
        footer_lines.push(warning_line(&i.config_warnings, cols));
    }
    if !i.warnings.is_empty() {
        footer_lines.push(failure_line(&i.warnings, cols));
    }
    footer_lines.push(status);
    // With the footer squeezed, the warnings go first, from top to bottom: the status bar, the last line, is the one that stays.
    let discarded = footer_lines.len().saturating_sub(footer_h as usize);
    footer_lines.drain(..discarded);
    push_segment_highlights(i, highlights, footer_y + footer_h - 1, &segments);
    footer_lines
}

fn build_bands(
    i: &Snapshot,
    width: u16,
    title_bar_colors: Option<(Color, Color, usize)>,
    footer_y: u16,
    footer_h: u16,
) -> Vec<Band> {
    // Bars: the title line and the status line (the last of the footer).
    let mut bands = Vec::new();
    if let Some((title_bg, title_fg, _)) = title_bar_colors {
        bands.push(Band {
            area: Rectangle {
                x: 0,
                y: 0,
                width,
                height: 1,
            },
            background: title_bg,
            foreground: title_fg,
        });
    }
    if footer_h > 0 {
        bands.push(Band {
            area: Rectangle {
                x: 0,
                y: footer_y + footer_h - 1,
                width,
                height: 1,
            },
            background: i.theme.bar_background,
            foreground: i.theme.bar_text,
        });
    }
    bands
}

fn inner_layout(i: &Snapshot, width: u16, height: u16, stage: Option<Stage>) -> Frame {
    let cols = width as usize;
    // Configuration warnings, read failure and the status bar.
    let full_footer = FOOTER_HEIGHT
        + u16::from(!i.config_warnings.is_empty())
        + u16::from(!i.warnings.is_empty());

    let tree = Graph::new(i);
    let heights = allocate_vertical_heights(i, &tree, width, height, full_footer);

    let legend_y = heights.title;
    let graph_y = legend_y + heights.legend;
    let log_y = graph_y + heights.graph;
    let footer_y = log_y + heights.log;

    // The degradation stage comes out of positioning in the space that is left (D6).
    let composition = tree.compose(width, heights.graph, graph_y, stage);

    let (title_lines, title_bar_colors) = if heights.title > 0 {
        let (title, title_logo_width) = title_line(i, cols);
        let (title_bg, title_fg) = i.theme.title_bar_colors(i.session.platform);
        (vec![title], Some((title_bg, title_fg, title_logo_width)))
    } else {
        (Vec::new(), None)
    };

    let mut highlights: Vec<Highlight> = Vec::new();
    if let Some((_, title_fg, title_logo_width)) = title_bar_colors {
        if title_logo_width > 0 {
            highlights.push(Highlight {
                x: 0,
                y: 0,
                width: title_logo_width as u16,
                role: Role::Session,
                color: title_fg,
                bold: true,
            });
        }
    }
    let legend_lines = if heights.legend > 0 {
        let (legend, segments) = legend_line(i, cols);
        push_segment_highlights(i, &mut highlights, legend_y, &segments);
        vec![legend]
    } else {
        Vec::new()
    };
    let log_block_lines = build_log_block_lines(i, cols, log_y, heights.log, &mut highlights);
    let footer_lines = build_footer_lines(i, cols, footer_y, heights.footer, &mut highlights);

    let blocks = vec![
        block(Region::Title, 0, width, heights.title, title_lines),
        block(
            Region::Legend,
            legend_y,
            width,
            heights.legend,
            legend_lines,
        ),
        block(
            Region::Graph,
            graph_y,
            width,
            heights.graph,
            composition.lines,
        ),
        block(Region::Log, log_y, width, heights.log, log_block_lines),
        block(
            Region::Footer,
            footer_y,
            width,
            heights.footer,
            footer_lines,
        ),
    ];
    // A highlight on a line that the block did not hold (short height) does not exist.
    let present: std::collections::HashSet<u16> = blocks
        .iter()
        .flat_map(|b| (0..b.lines.len() as u16).map(move |k| b.area.y + k))
        .collect();
    highlights.retain(|d| present.contains(&d.y));

    Frame {
        width,
        height,
        blocks,
        bands: build_bands(i, width, title_bar_colors, footer_y, heights.footer),
        graph: composition.info,
        highlights,
        outline: None,
        outline_text: OutlineText::default(),
        corner_logo: None,
        text: i.theme.text,
        background: i.theme.background,
    }
}

#[cfg(test)]
mod desired_height_tests {
    use super::*;
    use chrono::TimeDelta;
    use monitor_domain::{AgentId, AgentMeta, AgentNode};

    fn fixed_now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).expect("valid timestamp")
    }

    fn barless_log_view() -> View {
        View {
            boxes_only: false,
            hide_bars: true,
            border_info: true,
            ..View::default()
        }
    }

    fn full_bars_view() -> View {
        View {
            boxes_only: false,
            hide_bars: false,
            border_info: true,
            ..View::default()
        }
    }

    fn boxes_only_view() -> View {
        View {
            boxes_only: true,
            hide_bars: true,
            border_info: true,
            ..View::default()
        }
    }

    fn make_agent(id: &str, desc: &str, now: DateTime<Utc>) -> AgentNode {
        AgentNode {
            id: AgentId::new(id),
            meta: Some(AgentMeta {
                kind: Some("worker".into()),
                description: Some(desc.into()),
                tool_use_id: None,
                depth: Some(1),
                parent: None,
                model: Some("claude-sonnet-4-6".into()),
                finished: None,
                stopped_by_user: None,
            }),
            meta_mtime: Some(now),
            transcript_mtime: Some(now - TimeDelta::seconds(1)),
        }
    }

    fn snapshot_with_agents(
        view: View,
        platform: Option<SessionPlatform>,
        nodes: &[AgentNode],
    ) -> Snapshot {
        let now = fixed_now();
        let tree = Tree::build(
            nodes,
            &HashMap::new(),
            &HashMap::new(),
            now,
            TimeDelta::seconds(300),
        );
        Snapshot {
            session: MainSession {
                id: Some("sess-1".into()),
                title: Some("demo".into()),
                platform,
                model: Some("claude-opus-4-6".into()),
                effort: Some("high".into()),
                busy: true,
                ..MainSession::default()
            },
            counts: tree.counts(),
            tree,
            log_entries: Vec::new(),
            tokens: Tokens::ZERO,
            warnings: Vec::new(),
            config_warnings: Vec::new(),
            unrecognized: 0,
            malformed: 0,
            view,
            theme: Theme::default(),
            now,
            cpu: None,
            tick: 0,
            graph_height: None,
            session_color: None,
            console: Console::Closed,
        }
    }

    #[test]
    fn single_agent_barless_log_mode_accounts_for_outline_legend_graph_and_ruler() {
        let snap = snapshot_with_agents(barless_log_view(), Some(SessionPlatform::ClaudeCode), &[]);
        let inner_w = 120u16 - 4;
        let graph_h = Graph::new(&snap).requested_height_in(inner_w, 24);

        // target_log_lines = 5 (>= LOG_FLOOR=4) => 6 rows (1 ruler + 5 entries)
        // total = 2 (outline) + 1 (legend) + 6 (log) + graph_h
        assert_eq!(desired_height(&snap, 120, 5, 24), 2 + 1 + 6 + graph_h);

        // target_log_lines = 4 (== LOG_FLOOR) => 5 rows (1 ruler + 4 entries)
        assert_eq!(desired_height(&snap, 120, 4, 24), 2 + 1 + 5 + graph_h);

        // target_log_lines = 3 (< LOG_FLOOR) => 3 rows (no ruler)
        assert_eq!(desired_height(&snap, 120, 3, 24), 2 + 1 + 3 + graph_h);

        // Rendered layout at desired_height includes outer border and dotted log ruler.
        let h = desired_height(&snap, 120, 5, 24);
        let frame = layout(&snap, 120, h);
        assert!(frame.outline.is_some());
        let log_block = frame.block(Region::Log).expect("log block");
        assert_eq!(log_block.area.height, 6);
        assert!(log_block.lines.first().is_none_or(|l| l.starts_with('┈')));
    }

    #[test]
    fn full_bars_mode_adds_title_and_footer_over_barless_mode() {
        let barless =
            snapshot_with_agents(barless_log_view(), Some(SessionPlatform::ClaudeCode), &[]);
        let full = snapshot_with_agents(full_bars_view(), Some(SessionPlatform::ClaudeCode), &[]);
        assert_eq!(
            desired_height(&full, 120, 5, 30),
            desired_height(&barless, 120, 5, 30) + 2
        );
    }

    #[test]
    fn boxes_only_toggle_shrinks_height_while_preserving_outer_border() {
        let with_logs =
            snapshot_with_agents(barless_log_view(), Some(SessionPlatform::ClaudeCode), &[]);
        let boxes_only =
            snapshot_with_agents(boxes_only_view(), Some(SessionPlatform::ClaudeCode), &[]);
        let h_logs = desired_height(&with_logs, 120, 5, 24);
        let h_boxes = desired_height(&boxes_only, 120, 5, 24);
        assert!(
            h_boxes < h_logs,
            "boxes={h_boxes} should be < logs={h_logs}"
        );
        // Clamped to MIN_OUTLINE_HEIGHT so boxes-only solo retains its outer border + corner logo.
        assert_eq!(h_boxes, MIN_OUTLINE_HEIGHT);
        let frame = layout(&boxes_only, 120, h_boxes);
        assert!(
            frame.outline.is_some(),
            "boxes_only at desired_height ({h_boxes}) must retain outer border"
        );
        assert!(
            frame.corner_logo.is_some(),
            "boxes_only at desired_height ({h_boxes}) must retain corner logo"
        );
    }

    #[test]
    fn open_console_adds_one_row_in_barless_and_tall_boxes_only_but_not_full_bars() {
        let barless =
            snapshot_with_agents(barless_log_view(), Some(SessionPlatform::ClaudeCode), &[]);
        let barless_console = barless.clone().with_console(Console::open());
        assert_eq!(
            desired_height(&barless_console, 120, 5, 30),
            desired_height(&barless, 120, 5, 30) + 1
        );

        // Solo boxes-only stays at MIN_OUTLINE_HEIGHT (inner height 8 already fits 4-row card + 1-row console).
        let boxes_solo =
            snapshot_with_agents(boxes_only_view(), Some(SessionPlatform::ClaudeCode), &[]);
        let boxes_solo_console = boxes_solo.clone().with_console(Console::open());
        assert_eq!(
            desired_height(&boxes_solo_console, 120, 5, 30),
            MIN_OUTLINE_HEIGHT
        );

        // Multi-subagent boxes-only above MIN_OUTLINE_HEIGHT grows by 1 row for the console.
        let now = fixed_now();
        let nodes = vec![
            make_agent("a1", "task one", now),
            make_agent("a2", "task two", now),
        ];
        let boxes_multi =
            snapshot_with_agents(boxes_only_view(), Some(SessionPlatform::ClaudeCode), &nodes);
        let boxes_multi_console = boxes_multi.clone().with_console(Console::open());
        assert_eq!(
            desired_height(&boxes_multi_console, 120, 5, 30),
            desired_height(&boxes_multi, 120, 5, 30) + 1
        );

        // Full bars mode: console replaces the existing status bar line.
        let full = snapshot_with_agents(full_bars_view(), Some(SessionPlatform::ClaudeCode), &[]);
        let full_console = full.clone().with_console(Console::open());
        assert_eq!(
            desired_height(&full_console, 120, 5, 30),
            desired_height(&full, 120, 5, 30)
        );
    }

    #[test]
    fn multi_subagent_grows_and_wraps_within_max_height() {
        let now = fixed_now();
        let single =
            snapshot_with_agents(barless_log_view(), Some(SessionPlatform::ClaudeCode), &[]);
        let three_nodes = vec![
            make_agent("a1", "task one", now),
            make_agent("a2", "task two", now),
            make_agent("a3", "task three", now),
        ];
        let multi = snapshot_with_agents(
            barless_log_view(),
            Some(SessionPlatform::ClaudeCode),
            &three_nodes,
        );

        let h_single = desired_height(&single, 160, 5, 30);
        let h_multi = desired_height(&multi, 160, 5, 30);
        assert!(
            h_multi > h_single,
            "3 subagents ({h_multi}) should request more rows than solo ({h_single})"
        );

        // When bounded by a tighter max_height (e.g. 20), 1-level fan-out wraps across
        // columns in wide terminals instead of blindly hitting the ceiling.
        let six_nodes: Vec<AgentNode> = (0..6)
            .map(|i| make_agent(&format!("w{i}"), &format!("worker {i}"), now))
            .collect();
        let crowded = snapshot_with_agents(
            barless_log_view(),
            Some(SessionPlatform::ClaudeCode),
            &six_nodes,
        );
        let h_capped = desired_height(&crowded, 180, 5, 22);
        assert!(h_capped <= 22);
        assert!(h_capped >= h_single);
    }

    #[test]
    fn narrow_width_omits_outline_and_zero_max_returns_zero() {
        let snap = snapshot_with_agents(barless_log_view(), Some(SessionPlatform::ClaudeCode), &[]);
        assert_eq!(desired_height(&snap, 120, 5, 0), 0);

        let narrow_w = MIN_OUTLINE_WIDTH - 1;
        let graph_h = Graph::new(&snap).requested_height_in(narrow_w, 24);
        assert_eq!(desired_height(&snap, narrow_w, 5, 24), 1 + 6 + graph_h);
    }

    #[test]
    fn waiting_snapshot_renders_clean_border_divider_and_message() {
        let now = fixed_now();
        let snap = Snapshot::waiting(
            "claude",
            Some(SessionPlatform::ClaudeCode),
            "waiting for claude session...",
            Theme::default(),
            barless_log_view(),
            now,
            None,
        );
        let h = desired_height(&snap, 100, 5, 24);
        assert!(h >= MIN_OUTLINE_HEIGHT);
        let frame = layout(&snap, 100, h);
        assert!(frame.outline.is_some());
        assert!(
            frame
                .outline_text
                .top
                .as_deref()
                .is_some_and(|t| t.contains("claude")),
            "top border should display label: {:?}",
            frame.outline_text.top
        );
        let log_text = frame.text(Region::Log);
        assert!(
            log_text.contains('┈'),
            "expected dotted divider:\n{log_text}"
        );
        assert!(
            log_text.contains("waiting for claude session..."),
            "expected waiting message:\n{log_text}"
        );
    }
}
