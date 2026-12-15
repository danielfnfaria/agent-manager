//! Opt-in dynamic tmux footer pane auto-resizing (`tmux 3.5`).
//!
//! Strictly opt-in: activated only when `tmux_auto_resize` is enabled and a
//! target tmux pane ID is available. Standalone runs and `TestBackend` tests
//! never invoke `tmux`.
//!
//! Talks to tmux exclusively via `std::process::Command::new("tmux")` (no
//! sockets, no file writes) so all non-interference guardrails hold.

use std::process::Command;
use std::time::Duration;

/// Minimum rows reserved for the top agent pane (plus 1 row for the tmux border).
pub const MIN_AGENT_ROWS: u16 = 12;
/// Minimum total tmux window height below which auto-resizing is skipped.
pub const MIN_WINDOW_HEIGHT: u16 = 18;
/// Maximum share of the tmux window height the footer pane may claim (percent).
pub const MAX_HEIGHT_RATIO_PCT: u16 = 45;
/// Default lower bound on footer pane height.
pub const DEFAULT_MIN_ROWS: u16 = 4;
/// Default upper bound on footer pane height.
pub const DEFAULT_MAX_ROWS: u16 = 24;
/// Prompt debounce when growing the footer pane.
pub const GROW_DEBOUNCE: Duration = Duration::from_millis(150);
/// Lazy cooldown when shrinking the footer pane so subagent bursts do not bounce.
pub const SHRINK_DEBOUNCE: Duration = Duration::from_millis(1200);
/// TTL for matching a `SIGWINCH` back to our own `tmux resize-pane` call.
pub const SELF_RESIZE_TTL: Duration = Duration::from_millis(500);

/// Maximum characters for the dynamic session title written to `@am_session_title`.
pub const MAX_TMUX_SESSION_TITLE_CHARS: usize = 60;

/// Sanitizes a session title for tmux `@am_session_title` / terminal window titles.
pub fn sanitize_tmux_session_title(raw: &str, max_chars: usize) -> Option<String> {
    let mut cleaned = String::with_capacity(raw.len().min(max_chars + 4));
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if max_chars == 0 || trimmed.chars().count() <= max_chars {
        return Some(trimmed.to_owned());
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    Some(out)
}

/// Opt-in live session title synchronizer for `agent-manager launch` footer panes.
///
/// Updates the enclosing tmux session's `@am_session_title` option whenever the observed
/// agent session's title appears or changes (e.g. `/rename` or `/clear`), driving Ghostty
/// and xterm window/tab titles via `set-titles-string`. Deduplicated in memory so steady
/// state incurs zero subprocesses; completely inactive outside tmux or without `--tmux-agent-pane`.
#[derive(Debug, Clone)]
pub struct TmuxTitleSync {
    agent_pane: String,
    session_id: Option<String>,
    last_synced: Option<Option<String>>,
}

impl TmuxTitleSync {
    /// Activates title syncing only when `--tmux-agent-pane` is set and `$TMUX` is non-empty.
    pub fn from_env(agent_pane: Option<&str>) -> Option<Self> {
        let pane = agent_pane.map(str::trim).filter(|s| !s.is_empty())?;
        let has_tmux = std::env::var("TMUX")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
        if !has_tmux {
            return None;
        }
        Some(Self {
            agent_pane: pane.to_owned(),
            session_id: None,
            last_synced: None,
        })
    }

    /// Synchronizes `raw_title` to `@am_session_title` only when the sanitized value changes.
    pub fn sync(&mut self, raw_title: Option<&str>) {
        let desired =
            raw_title.and_then(|t| sanitize_tmux_session_title(t, MAX_TMUX_SESSION_TITLE_CHARS));
        if self.last_synced.as_ref() == Some(&desired) {
            return;
        }
        let session_id = match self.session_id.as_deref() {
            Some(id) => id.to_owned(),
            None => {
                let Ok(out) = Command::new("tmux")
                    .args([
                        "display-message",
                        "-p",
                        "-t",
                        &self.agent_pane,
                        "#{session_id}",
                    ])
                    .output()
                else {
                    return;
                };
                if !out.status.success() {
                    return;
                }
                let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if id.is_empty() {
                    return;
                }
                self.session_id = Some(id.clone());
                id
            }
        };
        let ok = match desired.as_deref() {
            Some(clean) => Command::new("tmux")
                .args(["set-option", "-t", &session_id, "@am_session_title", clean])
                .output()
                .is_ok_and(|o| o.status.success()),
            None => Command::new("tmux")
                .args(["set-option", "-u", "-t", &session_id, "@am_session_title"])
                .output()
                .is_ok_and(|o| o.status.success()),
        };
        if ok {
            let _ = Command::new("tmux").args(["refresh-client", "-S"]).output();
            self.last_synced = Some(desired);
        }
    }
}

/// Single-call tmux format string queried before any resize decision.
pub const GEOMETRY_FORMAT: &str = "#{window_height} #{pane_height} #{window_zoomed_flag} #{window_panes} #{pane_width} #{window_width} #{pane_at_bottom} #{window_id} #{pane_left} #{pane_top}";

/// Single-call tmux format string queried for the partner agent pane in multi-pane layouts.
pub const PARTNER_GEOMETRY_FORMAT: &str =
    "#{window_id} #{pane_height} #{pane_width} #{pane_left} #{pane_bottom}";

/// Snapshot of the target tmux pane and its enclosing window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneGeometry {
    pub window_id: String,
    pub window_height: u16,
    pub pane_height: u16,
    pub window_zoomed: bool,
    pub window_panes: u16,
    pub pane_width: u16,
    pub window_width: u16,
    pub pane_at_bottom: bool,
    pub pane_left: u16,
    pub pane_top: u16,
}

impl PaneGeometry {
    /// Returns `true` only when the pane is an unzoomed full-width bottom split
    /// in a 2-pane window (fast path: safe to auto-resize with 1 tmux query).
    pub fn can_auto_resize(&self) -> bool {
        !self.window_zoomed
            && self.window_panes == 2
            && self.pane_width == self.window_width
            && self.pane_at_bottom
    }
}

/// Snapshot of the partner agent pane directly above the monitor footer in a
/// multi-pane tmux window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartnerGeometry {
    pub window_id: String,
    pub pane_height: u16,
    pub pane_width: u16,
    pub pane_left: u16,
    pub pane_bottom: u16,
}

impl PartnerGeometry {
    /// Returns `true` when this partner pane sits directly above `footer` in the
    /// same window and column with matching width (`tmux 3.5` adjacency invariant).
    pub fn is_adjacent_above(&self, footer: &PaneGeometry) -> bool {
        self.window_id == footer.window_id
            && self.pane_left == footer.pane_left
            && self.pane_width == footer.pane_width
            && self.pane_bottom.checked_add(2) == Some(footer.pane_top)
    }
}

/// Parses the output of `tmux display-message -p -t <pane> GEOMETRY_FORMAT`.
pub fn parse_pane_geometry(output: &str) -> Option<PaneGeometry> {
    let mut parts = output.split_whitespace();
    let window_height = parts.next()?.parse::<u16>().ok()?;
    let pane_height = parts.next()?.parse::<u16>().ok()?;
    let window_zoomed = parts.next()?.parse::<u8>().ok()? != 0;
    let window_panes = parts.next()?.parse::<u16>().ok()?;
    let pane_width = parts.next()?.parse::<u16>().ok()?;
    let window_width = parts.next()?.parse::<u16>().ok()?;
    let pane_at_bottom = parts.next()?.parse::<u8>().ok()? == 1;
    let window_id = parts.next()?.to_owned();
    let pane_left = parts.next()?.parse::<u16>().ok()?;
    let pane_top = parts.next()?.parse::<u16>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(PaneGeometry {
        window_id,
        window_height,
        pane_height,
        window_zoomed,
        window_panes,
        pane_width,
        window_width,
        pane_at_bottom,
        pane_left,
        pane_top,
    })
}

/// Parses the output of `tmux display-message -p -t <agent_pane> PARTNER_GEOMETRY_FORMAT`.
pub fn parse_partner_geometry(output: &str) -> Option<PartnerGeometry> {
    let mut parts = output.split_whitespace();
    let window_id = parts.next()?.to_owned();
    let pane_height = parts.next()?.parse::<u16>().ok()?;
    let pane_width = parts.next()?.parse::<u16>().ok()?;
    let pane_left = parts.next()?.parse::<u16>().ok()?;
    let pane_bottom = parts.next()?.parse::<u16>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(PartnerGeometry {
        window_id,
        pane_height,
        pane_width,
        pane_left,
        pane_bottom,
    })
}

/// Computes the safely clamped footer height for a given tmux window height.
///
/// Accounts for 1 row consumed by tmux's horizontal pane border plus
/// [`MIN_AGENT_ROWS`] for the agent pane, caps at [`MAX_HEIGHT_RATIO_PCT`]%
/// of `window_height` and `max_rows`, and skips when the window is too short.
pub fn clamp_target_height(
    desired_rows: u16,
    window_height: u16,
    min_rows: u16,
    max_rows: u16,
) -> Option<u16> {
    if window_height < MIN_WINDOW_HEIGHT {
        return None;
    }
    let max_by_agent = window_height.saturating_sub(1 + MIN_AGENT_ROWS);
    let max_by_ratio = (u32::from(window_height) * u32::from(MAX_HEIGHT_RATIO_PCT) / 100) as u16;
    let hard_max = max_by_agent.min(max_by_ratio).min(max_rows);
    if hard_max < min_rows {
        return None;
    }
    Some(desired_rows.clamp(min_rows, hard_max))
}

/// Resolves the target tmux pane ID from an explicit override or `$TMUX` + `$TMUX_PANE`.
pub fn resolve_pane_id_with<F>(explicit: Option<&str>, mut env: F) -> Option<String>
where
    F: FnMut(&str) -> Option<String>,
{
    if let Some(id) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(id.to_owned());
    }
    let has_tmux = env("TMUX").is_some_and(|v| !v.trim().is_empty());
    if !has_tmux {
        return None;
    }
    env("TMUX_PANE")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Resolves the target tmux pane ID from an explicit override or process environment.
pub fn resolve_pane_id(explicit: Option<&str>) -> Option<String> {
    resolve_pane_id_with(explicit, |k| std::env::var(k).ok())
}

/// Injectable tmux command execution boundary so unit tests never spawn `tmux`.
pub trait TmuxBackend {
    fn query_geometry(&mut self, pane_id: &str) -> Option<PaneGeometry>;
    fn query_partner_geometry(&mut self, _pane_id: &str) -> Option<PartnerGeometry> {
        None
    }
    fn resize_pane_height(&mut self, pane_id: &str, rows: u16) -> bool;
}

/// Production tmux backend invoking the `tmux` CLI via `std::process::Command`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealTmuxBackend;

impl TmuxBackend for RealTmuxBackend {
    fn query_geometry(&mut self, pane_id: &str) -> Option<PaneGeometry> {
        let output = Command::new("tmux")
            .args(["display-message", "-p", "-t", pane_id, GEOMETRY_FORMAT])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = std::str::from_utf8(&output.stdout).ok()?;
        parse_pane_geometry(text)
    }

    fn query_partner_geometry(&mut self, pane_id: &str) -> Option<PartnerGeometry> {
        let output = Command::new("tmux")
            .args([
                "display-message",
                "-p",
                "-t",
                pane_id,
                PARTNER_GEOMETRY_FORMAT,
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = std::str::from_utf8(&output.stdout).ok()?;
        parse_partner_geometry(text)
    }

    fn resize_pane_height(&mut self, pane_id: &str, rows: u16) -> bool {
        let rows_str = rows.to_string();
        Command::new("tmux")
            .args(["resize-pane", "-t", pane_id, "-y", &rows_str])
            .output()
            .is_ok_and(|o| o.status.success())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingResize {
    desired_rows: u16,
    width: u16,
    due_at: Duration,
    force: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContainerSize {
    window_width: u16,
    window_height: u16,
    pane_width: u16,
    available_height: u16,
}

/// Stateful controller for dynamic tmux footer pane auto-resizing.
///
/// Guarantees:
/// - Never invokes `tmux` on ordinary poll/animation frames when desired height is unchanged.
/// - Debounces grows (~150 ms) and shrinks (~1200 ms) asymmetrically.
/// - Tracks self-triggered resizes (500 ms TTL + `(available_height, width, desired)` dedup)
///   so `SIGWINCH` never oscillates.
/// - Uses 1 tmux query on the 2-pane full-width fast path, and scopes resizes strictly
///   to the adjacent agent+footer column in multi-pane windows when `agent_pane` is known.
/// - Detects manual user footer divider drags (unchanged enclosing container, changed pane
///   height) and pauses auto-resizing until `request_fit` (triggered by `b` or `/fit`).
#[derive(Debug)]
pub struct TmuxAutoResizer<B: TmuxBackend = RealTmuxBackend> {
    backend: B,
    pane_id: String,
    agent_pane: Option<String>,
    min_rows: u16,
    max_rows: u16,
    last_container_size: Option<ContainerSize>,
    last_pane_height: Option<u16>,
    pending_self_resize: Option<(u16, Duration)>,
    last_applied: Option<(u16, u16, u16)>,
    manual_override: bool,
    force_next_frame: bool,
    pending_request: Option<PendingResize>,
}

impl TmuxAutoResizer<RealTmuxBackend> {
    /// Creates an opt-in resizer targeting `explicit_pane` or `$TMUX` + `$TMUX_PANE`.
    /// Returns `None` when disabled or not attached to a tmux pane.
    pub fn from_env(enabled: bool, explicit_pane: Option<&str>) -> Option<Self> {
        Self::from_env_with_agent(enabled, explicit_pane, None)
    }

    /// Creates an opt-in resizer with an optional partner `agent_pane` ID so
    /// multi-pane tmux windows can auto-resize strictly within the agent+footer column.
    pub fn from_env_with_agent(
        enabled: bool,
        explicit_pane: Option<&str>,
        agent_pane: Option<&str>,
    ) -> Option<Self> {
        if !enabled {
            return None;
        }
        let pane_id = resolve_pane_id(explicit_pane)?;
        Some(Self::with_backend_and_agent(
            pane_id,
            agent_pane,
            RealTmuxBackend,
        ))
    }
}

impl<B: TmuxBackend> TmuxAutoResizer<B> {
    /// Creates a resizer with a custom backend and default min/max bounds,
    /// seeding initial window/pane geometry via a single query.
    pub fn with_backend(pane_id: impl Into<String>, backend: B) -> Self {
        Self::with_backend_and_agent(pane_id, None, backend)
    }

    /// Creates a resizer with a custom backend and an optional partner `agent_pane` ID,
    /// seeding initial enclosing container and pane geometry.
    pub fn with_backend_and_agent(
        pane_id: impl Into<String>,
        agent_pane: Option<&str>,
        backend: B,
    ) -> Self {
        let agent_pane = agent_pane
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut resizer = Self {
            backend,
            pane_id: pane_id.into(),
            agent_pane,
            min_rows: DEFAULT_MIN_ROWS,
            max_rows: DEFAULT_MAX_ROWS,
            last_container_size: None,
            last_pane_height: None,
            pending_self_resize: None,
            last_applied: None,
            manual_override: false,
            force_next_frame: false,
            pending_request: None,
        };
        if let Some(geo) = resizer.backend.query_geometry(&resizer.pane_id) {
            resizer.last_pane_height = Some(geo.pane_height);
            if let Some(available_height) = resizer.resolve_available_height(&geo) {
                resizer.last_container_size = Some(ContainerSize {
                    window_width: geo.window_width,
                    window_height: geo.window_height,
                    pane_width: geo.pane_width,
                    available_height,
                });
            }
        }
        resizer
    }

    /// Configures custom min/max footer row bounds.
    pub fn with_bounds(mut self, min_rows: u16, max_rows: u16) -> Self {
        self.min_rows = min_rows;
        self.max_rows = max_rows;
        self
    }

    pub fn pane_id(&self) -> &str {
        &self.pane_id
    }

    pub fn agent_pane(&self) -> Option<&str> {
        self.agent_pane.as_deref()
    }

    pub fn max_rows(&self) -> u16 {
        self.max_rows
    }

    pub fn is_manual_override(&self) -> bool {
        self.manual_override
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// Re-enables auto-resizing (clearing manual override) and schedules an
    /// immediate fit on the next drawn frame (called on `b` toggle or `/fit`).
    pub fn request_fit_on_next_frame(&mut self) {
        self.manual_override = false;
        self.last_applied = None;
        self.pending_request = None;
        self.force_next_frame = true;
    }

    /// Immediately re-enables auto-resizing and fits to `desired_rows`.
    pub fn fit_now(&mut self, now: Duration, width: u16, desired_rows: u16) -> bool {
        self.manual_override = false;
        self.last_applied = None;
        self.pending_request = None;
        self.force_next_frame = false;
        self.apply_now(now, width, desired_rows, true)
    }

    /// Observes the desired height computed for the frame just drawn.
    ///
    /// Schedules a debounced resize (150 ms grow, 1200 ms shrink) without
    /// spawning `tmux` synchronously unless `request_fit_on_next_frame` was armed.
    pub fn on_frame(
        &mut self,
        now: Duration,
        width: u16,
        current_pane_height: u16,
        desired_rows: u16,
    ) -> bool {
        self.last_pane_height.get_or_insert(current_pane_height);

        if self.force_next_frame {
            self.force_next_frame = false;
            return self.apply_now(now, width, desired_rows, true);
        }

        if self.manual_override {
            self.pending_request = None;
            return false;
        }

        if let Some((avail_h, last_w, last_d)) = self.last_applied {
            if self
                .last_container_size
                .is_some_and(|c| c.available_height == avail_h)
                && last_w == width
                && last_d == desired_rows
            {
                self.pending_request = None;
                return false;
            }
        }

        if desired_rows == current_pane_height {
            self.pending_request = None;
            return false;
        }

        // Keep an already-scheduled timer for the exact same target so animation
        // frames never reset the debounce deadline.
        if let Some(existing) = self.pending_request {
            if existing.desired_rows == desired_rows && existing.width == width {
                return false;
            }
        }

        let delay = if desired_rows > current_pane_height {
            GROW_DEBOUNCE
        } else {
            SHRINK_DEBOUNCE
        };
        self.pending_request = Some(PendingResize {
            desired_rows,
            width,
            due_at: now + delay,
            force: false,
        });
        false
    }

    /// Time remaining until a debounced resize falls due, if any.
    pub fn next_deadline(&self, now: Duration) -> Option<Duration> {
        if self.manual_override {
            return None;
        }
        self.pending_request
            .map(|req| req.due_at.saturating_sub(now))
    }

    /// Executes a debounced resize once its deadline arrives. Never calls `tmux`
    /// when no resize is pending or due.
    pub fn poll(&mut self, now: Duration) -> bool {
        if self.manual_override {
            self.pending_request = None;
            return false;
        }
        let Some(req) = self.pending_request else {
            return false;
        };
        if now < req.due_at {
            return false;
        }
        self.pending_request = None;
        self.apply_now(now, req.width, req.desired_rows, req.force)
    }

    /// Handles an incoming `SIGWINCH` / resize event after the new frame's
    /// `(width, pane_height, desired_rows)` are known.
    ///
    /// Distinguishes three cases:
    /// 1. Matches our own `pending_self_resize` within `SELF_RESIZE_TTL` -> consume and stop.
    /// 2. Enclosing container `(window_width, window_height, pane_width, available_height)`
    ///    changed -> re-apply clamped `desired_rows` if not in `manual_override`.
    /// 3. Enclosing container unchanged but `pane_height` changed -> user manually dragged
    ///    the footer divider; enter `manual_override = true` and pause background auto-resizing.
    pub fn on_sigwinch(
        &mut self,
        now: Duration,
        width: u16,
        pane_height: u16,
        desired_rows: u16,
    ) -> bool {
        if let Some((expected, sent_at)) = self.pending_self_resize {
            if now.saturating_sub(sent_at) <= SELF_RESIZE_TTL {
                if pane_height == expected {
                    self.pending_self_resize = None;
                    self.last_pane_height = Some(pane_height);
                    return false;
                }
            } else {
                self.pending_self_resize = None;
            }
        }

        let Some(geo) = self.backend.query_geometry(&self.pane_id) else {
            self.last_pane_height = Some(pane_height);
            return false;
        };

        // Handle slight timing skew where `ioctl` saw an intermediate height while
        // tmux already settled at the expected self-resized height.
        if let Some((expected, sent_at)) = self.pending_self_resize {
            if now.saturating_sub(sent_at) <= SELF_RESIZE_TTL && geo.pane_height == expected {
                self.pending_self_resize = None;
                if let Some(available_height) = self.resolve_available_height(&geo) {
                    self.last_container_size = Some(ContainerSize {
                        window_width: geo.window_width,
                        window_height: geo.window_height,
                        pane_width: geo.pane_width,
                        available_height,
                    });
                }
                self.last_pane_height = Some(geo.pane_height);
                return false;
            }
        }

        let Some(available_height) = self.resolve_available_height(&geo) else {
            return false;
        };

        let current_container = ContainerSize {
            window_width: geo.window_width,
            window_height: geo.window_height,
            pane_width: geo.pane_width,
            available_height,
        };
        match self.last_container_size {
            None => {
                self.last_container_size = Some(current_container);
                self.last_pane_height = Some(geo.pane_height);
                if self.manual_override {
                    false
                } else {
                    self.apply_with_geo(now, width, desired_rows, &geo, available_height, false)
                }
            }
            Some(prev) if prev != current_container => {
                // Outer terminal window, side split width, or stacked column height changed.
                self.last_container_size = Some(current_container);
                self.last_pane_height = Some(geo.pane_height);
                self.last_applied = None;
                self.pending_request = None;
                if self.manual_override {
                    false
                } else {
                    self.apply_with_geo(now, width, desired_rows, &geo, available_height, true)
                }
            }
            Some(_) => {
                // Enclosing container unchanged; check if the user manually resized this pane.
                if self
                    .last_pane_height
                    .is_some_and(|prev_h| prev_h != geo.pane_height)
                {
                    self.manual_override = true;
                    self.pending_request = None;
                }
                self.last_pane_height = Some(geo.pane_height);
                false
            }
        }
    }

    fn resolve_available_height(&mut self, geo: &PaneGeometry) -> Option<u16> {
        if geo.window_zoomed || !geo.pane_at_bottom {
            return None;
        }
        if geo.window_panes == 2 && geo.pane_width == geo.window_width {
            return Some(geo.window_height);
        }
        if geo.window_panes > 2 || geo.pane_width < geo.window_width {
            let agent_id = self.agent_pane.as_deref()?;
            if agent_id == self.pane_id {
                return None;
            }
            let partner = self.backend.query_partner_geometry(agent_id)?;
            if partner.is_adjacent_above(geo) {
                return Some(
                    partner
                        .pane_height
                        .saturating_add(1)
                        .saturating_add(geo.pane_height),
                );
            }
        }
        None
    }

    fn apply_now(&mut self, now: Duration, width: u16, desired_rows: u16, force: bool) -> bool {
        let Some(geo) = self.backend.query_geometry(&self.pane_id) else {
            return false;
        };
        let Some(available_height) = self.resolve_available_height(&geo) else {
            return false;
        };
        self.apply_with_geo(now, width, desired_rows, &geo, available_height, force)
    }

    fn apply_with_geo(
        &mut self,
        now: Duration,
        width: u16,
        desired_rows: u16,
        geo: &PaneGeometry,
        available_height: u16,
        force: bool,
    ) -> bool {
        self.last_container_size = Some(ContainerSize {
            window_width: geo.window_width,
            window_height: geo.window_height,
            pane_width: geo.pane_width,
            available_height,
        });
        self.last_pane_height = Some(geo.pane_height);

        let key = (available_height, width, desired_rows);
        if !force && self.last_applied == Some(key) {
            return false;
        }

        let Some(target) =
            clamp_target_height(desired_rows, available_height, self.min_rows, self.max_rows)
        else {
            return false;
        };

        self.last_applied = Some(key);
        if target == geo.pane_height {
            return false;
        }

        self.pending_self_resize = Some((target, now));
        if self.backend.resize_pane_height(&self.pane_id, target) {
            true
        } else {
            self.pending_self_resize = None;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Debug, Default)]
    struct MockTmux {
        geometry: Option<PaneGeometry>,
        partner: Option<PartnerGeometry>,
        queries: usize,
        partner_queries: Vec<String>,
        resizes: Vec<(String, u16)>,
        resize_succeeds: bool,
        auto_update_pane_height: bool,
    }

    impl MockTmux {
        fn with_geo(geo: PaneGeometry) -> Self {
            Self {
                geometry: Some(geo),
                partner: None,
                queries: 0,
                partner_queries: Vec::new(),
                resizes: Vec::new(),
                resize_succeeds: true,
                auto_update_pane_height: true,
            }
        }

        fn with_geo_and_partner(geo: PaneGeometry, partner: PartnerGeometry) -> Self {
            Self {
                partner: Some(partner),
                ..Self::with_geo(geo)
            }
        }
    }

    impl TmuxBackend for MockTmux {
        fn query_geometry(&mut self, _pane_id: &str) -> Option<PaneGeometry> {
            self.queries += 1;
            self.geometry.clone()
        }

        fn query_partner_geometry(&mut self, pane_id: &str) -> Option<PartnerGeometry> {
            self.partner_queries.push(pane_id.to_owned());
            self.partner.clone()
        }

        fn resize_pane_height(&mut self, pane_id: &str, rows: u16) -> bool {
            self.resizes.push((pane_id.to_owned(), rows));
            if self.resize_succeeds && self.auto_update_pane_height {
                if let Some(g) = self.geometry.as_mut() {
                    let old_height = g.pane_height;
                    let delta = i32::from(rows) - i32::from(old_height);
                    g.pane_height = rows;
                    g.pane_top = (i32::from(g.pane_top) - delta).max(0) as u16;
                    if let Some(p) = self.partner.as_mut() {
                        p.pane_height = (i32::from(p.pane_height) - delta).max(0) as u16;
                        p.pane_bottom = (i32::from(p.pane_bottom) - delta).max(0) as u16;
                    }
                }
            }
            self.resize_succeeds
        }
    }

    fn standard_geo(window_height: u16, pane_height: u16) -> PaneGeometry {
        PaneGeometry {
            window_id: "@1".to_owned(),
            window_height,
            pane_height,
            window_zoomed: false,
            window_panes: 2,
            pane_width: 120,
            window_width: 120,
            pane_at_bottom: true,
            pane_left: 0,
            pane_top: window_height.saturating_sub(pane_height),
        }
    }

    /// 3-pane 2-column layout: left editor (80x50), top-right agent (79x35),
    /// bottom-right footer (79x14) inside a 160x50 window (`@1`).
    fn three_pane_two_col() -> (PaneGeometry, PartnerGeometry) {
        let footer = PaneGeometry {
            window_id: "@1".to_owned(),
            window_height: 50,
            pane_height: 14,
            window_zoomed: false,
            window_panes: 3,
            pane_width: 79,
            window_width: 160,
            pane_at_bottom: true,
            pane_left: 81,
            pane_top: 36,
        };
        let agent = PartnerGeometry {
            window_id: "@1".to_owned(),
            pane_height: 35,
            pane_width: 79,
            pane_left: 81,
            pane_bottom: 34,
        };
        (footer, agent)
    }

    /// 4-pane stacked-column layout: left editor (80x50), top-right shell (79x15),
    /// middle-right agent (79x19, rows 16..=34), bottom-right footer (79x14, rows 36..=49)
    /// inside a 160x50 window (`@1`). Combined agent+footer column height = 19 + 1 + 14 = 34.
    fn four_pane_stacked_col() -> (PaneGeometry, PartnerGeometry) {
        let footer = PaneGeometry {
            window_id: "@1".to_owned(),
            window_height: 50,
            pane_height: 14,
            window_zoomed: false,
            window_panes: 4,
            pane_width: 79,
            window_width: 160,
            pane_at_bottom: true,
            pane_left: 81,
            pane_top: 36,
        };
        let agent = PartnerGeometry {
            window_id: "@1".to_owned(),
            pane_height: 19,
            pane_width: 79,
            pane_left: 81,
            pane_bottom: 34,
        };
        (footer, agent)
    }

    #[test]
    fn parse_pane_geometry_parses_valid_and_rejects_malformed() {
        let g = parse_pane_geometry("50 14 0 2 160 160 1 @1 0 36\n").expect("valid geometry");
        assert_eq!(
            g,
            PaneGeometry {
                window_id: "@1".to_owned(),
                window_height: 50,
                pane_height: 14,
                window_zoomed: false,
                window_panes: 2,
                pane_width: 160,
                window_width: 160,
                pane_at_bottom: true,
                pane_left: 0,
                pane_top: 36,
            }
        );
        assert!(g.can_auto_resize());

        assert!(parse_pane_geometry("").is_none());
        assert!(parse_pane_geometry("50 14 0 2 160 160 1").is_none());
        assert!(parse_pane_geometry("50 14 0 2 160 160 1 @1 0").is_none());
        assert!(parse_pane_geometry("50 14 0 2 160 160 1 @1 0 36 extra").is_none());
        assert!(parse_pane_geometry("50 nope 0 2 160 160 1 @1 0 36").is_none());
        assert!(parse_pane_geometry("50 14 0 2 160 160 1 @1 nope 36").is_none());
        assert!(parse_pane_geometry("50 14 0 2 160 160 1 @1 0 nope").is_none());
    }

    #[test]
    fn parse_partner_geometry_parses_valid_and_rejects_malformed() {
        let p = parse_partner_geometry("@3 35 79 81 34\n").expect("valid partner geometry");
        assert_eq!(
            p,
            PartnerGeometry {
                window_id: "@3".to_owned(),
                pane_height: 35,
                pane_width: 79,
                pane_left: 81,
                pane_bottom: 34,
            }
        );

        assert!(parse_partner_geometry("").is_none());
        assert!(parse_partner_geometry("@3 35 79 81").is_none());
        assert!(parse_partner_geometry("@3 35 79 81 34 extra").is_none());
        assert!(parse_partner_geometry("@3 nope 79 81 34").is_none());
        assert!(parse_partner_geometry("@3 35 79 81 nope").is_none());
    }

    #[test]
    fn skip_guards_reject_zoomed_multi_pane_side_split_and_non_bottom() {
        let base = standard_geo(50, 14);
        assert!(base.can_auto_resize());

        assert!(
            !PaneGeometry {
                window_zoomed: true,
                ..base.clone()
            }
            .can_auto_resize()
        );
        assert!(
            !PaneGeometry {
                window_panes: 3,
                ..base.clone()
            }
            .can_auto_resize()
        );
        assert!(
            !PaneGeometry {
                window_panes: 1,
                ..base.clone()
            }
            .can_auto_resize()
        );
        assert!(
            !PaneGeometry {
                pane_width: 60,
                window_width: 120,
                ..base.clone()
            }
            .can_auto_resize()
        );
        assert!(
            !PaneGeometry {
                pane_at_bottom: false,
                ..base
            }
            .can_auto_resize()
        );
    }

    #[test]
    fn clamp_target_height_respects_min_agent_ratio_max_and_tiny_window() {
        // Too short (< 18): skipped.
        assert_eq!(clamp_target_height(14, 17, 4, 24), None);

        // Window 20: max_by_agent = 20 - 13 = 7, max_by_ratio = 9 -> hard_max = 7.
        assert_eq!(clamp_target_height(14, 20, 4, 24), Some(7));
        assert_eq!(clamp_target_height(3, 20, 4, 24), Some(4));

        // Window 40: max_by_agent = 27, max_by_ratio = 18 -> hard_max = 18.
        assert_eq!(clamp_target_height(15, 40, 4, 24), Some(15));
        assert_eq!(clamp_target_height(22, 40, 4, 24), Some(18));

        // Window 80: max_by_agent = 67, max_by_ratio = 36, max_rows = 24 -> hard_max = 24.
        assert_eq!(clamp_target_height(30, 80, 4, 24), Some(24));

        // hard_max < min_rows -> None.
        assert_eq!(clamp_target_height(10, 18, 8, 24), None);
    }

    #[test]
    fn resolve_pane_id_prefers_explicit_then_tmux_env() {
        let mut env = HashMap::new();
        assert_eq!(resolve_pane_id_with(None, |k| env.get(k).cloned()), None);

        env.insert("TMUX_PANE", "%7".to_owned());
        // Without $TMUX set, ignore stray $TMUX_PANE.
        assert_eq!(resolve_pane_id_with(None, |k| env.get(k).cloned()), None);

        env.insert("TMUX", "/tmp/tmux-501/default,123,0".to_owned());
        assert_eq!(
            resolve_pane_id_with(None, |k| env.get(k).cloned()),
            Some("%7".to_owned())
        );

        // Explicit pane overrides env even when $TMUX is absent.
        assert_eq!(
            resolve_pane_id_with(Some("%42"), |_| None),
            Some("%42".to_owned())
        );
    }

    #[test]
    fn fast_path_two_pane_uses_single_query_without_querying_partner() {
        let mut r = TmuxAutoResizer::with_backend_and_agent(
            "%5",
            Some("%4"),
            MockTmux::with_geo(standard_geo(50, 14)),
        );
        assert_eq!(r.agent_pane(), Some("%4"));
        assert!(r.backend().partner_queries.is_empty());

        assert!(r.fit_now(Duration::from_secs(1), 120, 18));
        assert_eq!(r.backend().resizes, vec![("%5".to_owned(), 18)]);
        assert!(
            r.backend().partner_queries.is_empty(),
            "2-pane full-width fast path must not query partner geometry"
        );
    }

    #[test]
    fn three_pane_two_column_layout_resizes_using_column_height() {
        let (footer, agent) = three_pane_two_col();
        let mut r = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(footer, agent),
        );
        let t0 = Duration::from_secs(1);

        // Grow footer in the right column from 14 -> 20 (column height = 35 + 1 + 14 = 50;
        // 45% of 50 = 22, so 20 fits and leaves 29 >= 12 rows for the agent pane).
        assert!(!r.on_frame(t0, 79, 14, 20));
        assert!(r.poll(t0 + GROW_DEBOUNCE));
        assert_eq!(r.backend().resizes, vec![("%2".to_owned(), 20)]);
        assert!(
            r.backend().partner_queries.iter().all(|id| id == "%1"),
            "expected partner queries only for agent pane %1: {:?}",
            r.backend().partner_queries
        );
        assert!(!r.backend().partner_queries.is_empty());

        // Desired height above 45% of column (22) clamps strictly to 22.
        assert!(r.fit_now(t0 + Duration::from_secs(1), 79, 24));
        assert_eq!(
            r.backend().resizes,
            vec![("%2".to_owned(), 20), ("%2".to_owned(), 22)]
        );
    }

    #[test]
    fn four_pane_stacked_column_layout_resizes_using_combined_partner_and_footer_height() {
        let (footer, agent) = four_pane_stacked_col();
        // Column budget = 19 + 1 + 14 = 34 (NOT window_height = 50).
        // 45% of 34 = 15 (while 45% of 50 would have been 22!).
        let mut r = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(footer, agent),
        );

        assert!(r.fit_now(Duration::from_secs(1), 79, 20));
        assert_eq!(r.backend().resizes, vec![("%2".to_owned(), 15)]);

        // Tighter stacked column: agent = 12, footer = 7 -> available = 20.
        // max_by_agent = 20 - 13 = 7, max_by_ratio = 9 -> clamps to 7 (protects >= 12 rows for agent).
        r.backend_mut().geometry = Some(PaneGeometry {
            window_id: "@1".to_owned(),
            window_height: 50,
            pane_height: 6,
            window_zoomed: false,
            window_panes: 4,
            pane_width: 79,
            window_width: 160,
            pane_at_bottom: true,
            pane_left: 81,
            pane_top: 44,
        });
        r.backend_mut().partner = Some(PartnerGeometry {
            window_id: "@1".to_owned(),
            pane_height: 13,
            pane_width: 79,
            pane_left: 81,
            pane_bottom: 42,
        });
        assert!(r.fit_now(Duration::from_secs(2), 79, 14));
        assert_eq!(
            r.backend().resizes,
            vec![("%2".to_owned(), 15), ("%2".to_owned(), 7)]
        );
    }

    #[test]
    fn multi_pane_skips_when_partner_missing_or_not_adjacent() {
        let (footer, agent) = three_pane_two_col();

        // 1. No agent_pane configured -> skips in multi-pane window.
        let mut no_agent = TmuxAutoResizer::with_backend("%2", MockTmux::with_geo(footer.clone()));
        assert!(!no_agent.fit_now(Duration::from_secs(1), 79, 18));
        assert!(no_agent.backend().resizes.is_empty());

        // 2. Partner query returns None -> skips.
        let mut missing_partner = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo(footer.clone()),
        );
        assert!(!missing_partner.fit_now(Duration::from_secs(1), 79, 18));
        assert!(missing_partner.backend().resizes.is_empty());

        // 3. Different window_id -> skips.
        let mut diff_window = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(
                footer.clone(),
                PartnerGeometry {
                    window_id: "@2".to_owned(),
                    ..agent.clone()
                },
            ),
        );
        assert!(!diff_window.fit_now(Duration::from_secs(1), 79, 18));
        assert!(diff_window.backend().resizes.is_empty());

        // 4. Different pane_left (partner in another column) -> skips.
        let mut diff_left = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(
                footer.clone(),
                PartnerGeometry {
                    pane_left: 0,
                    ..agent.clone()
                },
            ),
        );
        assert!(!diff_left.fit_now(Duration::from_secs(1), 79, 18));
        assert!(diff_left.backend().resizes.is_empty());

        // 5. Different pane_width -> skips.
        let mut diff_width = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(
                footer.clone(),
                PartnerGeometry {
                    pane_width: 160,
                    ..agent.clone()
                },
            ),
        );
        assert!(!diff_width.fit_now(Duration::from_secs(1), 79, 18));
        assert!(diff_width.backend().resizes.is_empty());

        // 6. Non-adjacent vertically (pane inserted between agent & footer, or swapped) -> skips.
        let mut non_adjacent = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(
                footer.clone(),
                PartnerGeometry {
                    pane_bottom: 24,
                    ..agent.clone()
                },
            ),
        );
        assert!(!non_adjacent.fit_now(Duration::from_secs(1), 79, 18));
        assert!(non_adjacent.backend().resizes.is_empty());

        // 7. Footer swapped above agent (pane_at_bottom = false) -> skips even if partner exists.
        let mut not_bottom = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(
                PaneGeometry {
                    pane_at_bottom: false,
                    ..footer.clone()
                },
                agent.clone(),
            ),
        );
        assert!(!not_bottom.fit_now(Duration::from_secs(1), 79, 18));
        assert!(not_bottom.backend().resizes.is_empty());

        // 8. Window zoomed -> skips even with valid partner.
        let mut zoomed = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(
                PaneGeometry {
                    window_zoomed: true,
                    ..footer
                },
                agent,
            ),
        );
        assert!(!zoomed.fit_now(Duration::from_secs(1), 79, 18));
        assert!(zoomed.backend().resizes.is_empty());
    }

    #[test]
    fn side_split_width_change_refits_without_tripping_manual_override() {
        let (footer, agent) = three_pane_two_col();
        let mut r = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(footer, agent),
        );
        let t0 = Duration::from_secs(2);

        // User widens the left editor (80 -> 100), narrowing the right agent+footer column (79 -> 59).
        // Outer window stays 160x50 and column height stays 50, while narrower width increases desired rows 14 -> 18.
        r.backend_mut().geometry = Some(PaneGeometry {
            window_id: "@1".to_owned(),
            window_height: 50,
            pane_height: 14,
            window_zoomed: false,
            window_panes: 3,
            pane_width: 59,
            window_width: 160,
            pane_at_bottom: true,
            pane_left: 101,
            pane_top: 36,
        });
        r.backend_mut().partner = Some(PartnerGeometry {
            window_id: "@1".to_owned(),
            pane_height: 35,
            pane_width: 59,
            pane_left: 101,
            pane_bottom: 34,
        });

        assert!(r.on_sigwinch(t0, 59, 14, 18));
        assert!(!r.is_manual_override());
        assert_eq!(r.backend().resizes, vec![("%2".to_owned(), 18)]);
    }

    #[test]
    fn stacked_pane_height_change_refits_without_tripping_manual_override() {
        let (footer, agent) = four_pane_stacked_col();
        let mut r = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(footer, agent),
        );
        let t0 = Duration::from_secs(2);

        // User grows the top-right stacked shell pane (15 -> 25), shrinking the agent+footer
        // column from 34 to 24 (agent 19 -> 12, footer 14 -> 11) while outer window stays 160x50.
        // Clamped target for available_height = 24 is 45% of 24 = 10 (leaving 13 >= 12 for agent).
        r.backend_mut().geometry = Some(PaneGeometry {
            window_id: "@1".to_owned(),
            window_height: 50,
            pane_height: 11,
            window_zoomed: false,
            window_panes: 4,
            pane_width: 79,
            window_width: 160,
            pane_at_bottom: true,
            pane_left: 81,
            pane_top: 39,
        });
        r.backend_mut().partner = Some(PartnerGeometry {
            window_id: "@1".to_owned(),
            pane_height: 12,
            pane_width: 79,
            pane_left: 81,
            pane_bottom: 37,
        });

        assert!(r.on_sigwinch(t0, 79, 11, 14));
        assert!(!r.is_manual_override());
        assert_eq!(r.backend().resizes, vec![("%2".to_owned(), 10)]);
    }

    #[test]
    fn manual_footer_divider_drag_in_multi_pane_column_trips_manual_override() {
        let (footer, agent) = four_pane_stacked_col();
        let mut r = TmuxAutoResizer::with_backend_and_agent(
            "%2",
            Some("%1"),
            MockTmux::with_geo_and_partner(footer, agent),
        );
        let t0 = Duration::from_secs(2);

        // User manually drags the horizontal divider between agent and footer UP by 4 rows:
        // agent shrinks 19 -> 15 (bottom 34 -> 30), footer grows 14 -> 18 (top 36 -> 32).
        // Window (160x50), pane_width (79), AND available_height (15 + 1 + 18 = 34) are all unchanged!
        r.backend_mut().geometry = Some(PaneGeometry {
            window_id: "@1".to_owned(),
            window_height: 50,
            pane_height: 18,
            window_zoomed: false,
            window_panes: 4,
            pane_width: 79,
            window_width: 160,
            pane_at_bottom: true,
            pane_left: 81,
            pane_top: 32,
        });
        r.backend_mut().partner = Some(PartnerGeometry {
            window_id: "@1".to_owned(),
            pane_height: 15,
            pane_width: 79,
            pane_left: 81,
            pane_bottom: 30,
        });

        assert!(!r.on_sigwinch(t0, 79, 18, 14));
        assert!(r.is_manual_override());
        assert!(r.backend().resizes.is_empty());

        // Auto-resize stays paused until explicit fit is requested.
        assert!(!r.on_frame(t0 + Duration::from_secs(1), 79, 18, 12));
        assert!(!r.poll(t0 + Duration::from_secs(5)));
        assert!(r.backend().resizes.is_empty());

        r.request_fit_on_next_frame();
        assert!(r.on_frame(t0 + Duration::from_secs(6), 79, 18, 12));
        assert_eq!(r.backend().resizes, vec![("%2".to_owned(), 12)]);
    }

    #[test]
    fn asymmetric_debounce_grows_at_150ms_and_shrinks_at_1200ms() {
        let mut r = TmuxAutoResizer::with_backend("%5", MockTmux::with_geo(standard_geo(50, 14)));
        let t0 = Duration::from_secs(1);

        // Grow from 14 -> 18.
        assert!(!r.on_frame(t0, 120, 14, 18));
        assert_eq!(r.next_deadline(t0), Some(GROW_DEBOUNCE));
        // Repeated frame at +50 ms with same target must NOT reset deadline.
        assert!(!r.on_frame(t0 + Duration::from_millis(50), 120, 14, 18));
        assert!(!r.poll(t0 + Duration::from_millis(149)));
        assert!(r.backend().resizes.is_empty());

        // Fires at 150 ms.
        assert!(r.poll(t0 + GROW_DEBOUNCE));
        assert_eq!(r.backend().resizes, vec![("%5".to_owned(), 18)]);

        // Consume self-resize SIGWINCH.
        assert!(!r.on_sigwinch(t0 + Duration::from_millis(200), 120, 18, 18));

        // Shrink from 18 -> 14: waits full 1200 ms.
        let t1 = Duration::from_secs(3);
        assert!(!r.on_frame(t1, 120, 18, 14));
        assert_eq!(r.next_deadline(t1), Some(SHRINK_DEBOUNCE));
        assert!(!r.poll(t1 + Duration::from_millis(1199)));
        assert_eq!(r.backend().resizes.len(), 1);
        assert!(r.poll(t1 + SHRINK_DEBOUNCE));
        assert_eq!(
            r.backend().resizes,
            vec![("%5".to_owned(), 18), ("%5".to_owned(), 14)]
        );
    }

    #[test]
    fn self_resize_sigwinch_and_dedup_prevent_oscillation_loops() {
        // Simulate tmux settling 1 row off (requested 18, stays 17).
        let mut mock = MockTmux::with_geo(standard_geo(50, 14));
        mock.auto_update_pane_height = false;
        let mut r = TmuxAutoResizer::with_backend("%5", mock);

        let t0 = Duration::from_secs(1);
        r.on_frame(t0, 120, 14, 18);
        assert!(r.poll(t0 + GROW_DEBOUNCE));
        assert_eq!(r.backend().resizes, vec![("%5".to_owned(), 18)]);

        // Matching SIGWINCH within TTL is consumed with ZERO extra tmux queries.
        let queries_before = r.backend().queries;
        assert!(!r.on_sigwinch(t0 + Duration::from_millis(200), 120, 18, 18));
        assert_eq!(r.backend().queries, queries_before);

        // Even if current pane height reports 17 on the next frame for the same
        // (available_height=50, width=120, desired=18), dedup blocks re-sending.
        assert!(!r.on_frame(t0 + Duration::from_millis(400), 120, 17, 18));
        assert!(r.next_deadline(t0 + Duration::from_millis(400)).is_none());
        assert_eq!(r.backend().resizes.len(), 1);
    }

    #[test]
    fn manual_pane_resize_pauses_auto_resize_until_fit_is_requested() {
        let mut r = TmuxAutoResizer::with_backend("%5", MockTmux::with_geo(standard_geo(50, 14)));
        let t0 = Duration::from_secs(2);

        // User manually drags pane from 14 -> 20 while window stays 120x50.
        r.backend_mut().geometry = Some(standard_geo(50, 20));
        assert!(!r.on_sigwinch(t0, 120, 20, 14));
        assert!(r.is_manual_override());
        assert!(r.backend().resizes.is_empty());

        // Subsequent content growth is ignored while manual_override is active.
        assert!(!r.on_frame(t0 + Duration::from_secs(1), 120, 20, 18));
        assert!(r.next_deadline(t0 + Duration::from_secs(1)).is_none());
        assert!(!r.poll(t0 + Duration::from_secs(5)));
        assert!(r.backend().resizes.is_empty());

        // User toggles `b` or runs `/fit` -> clears override and resizes immediately on next frame.
        r.request_fit_on_next_frame();
        assert!(!r.is_manual_override());
        assert!(r.on_frame(t0 + Duration::from_secs(6), 120, 20, 14));
        assert_eq!(r.backend().resizes, vec![("%5".to_owned(), 14)]);
    }

    #[test]
    fn outer_window_resize_reapplies_clamped_desired_height() {
        let mut r = TmuxAutoResizer::with_backend("%5", MockTmux::with_geo(standard_geo(50, 14)));
        let t0 = Duration::from_secs(2);

        // Outer terminal grows to 140x70; tmux proportionally grew footer pane to 22.
        r.backend_mut().geometry = Some(PaneGeometry {
            window_id: "@1".to_owned(),
            window_height: 70,
            pane_height: 22,
            window_zoomed: false,
            window_panes: 2,
            pane_width: 140,
            window_width: 140,
            pane_at_bottom: true,
            pane_left: 0,
            pane_top: 48,
        });
        assert!(r.on_sigwinch(t0, 140, 22, 14));
        assert!(!r.is_manual_override());
        assert_eq!(r.backend().resizes, vec![("%5".to_owned(), 14)]);
    }

    #[test]
    fn skips_resize_when_target_already_equals_pane_height_or_guard_fails() {
        // Short-circuit no-op when target == pane_height.
        let mut r = TmuxAutoResizer::with_backend("%5", MockTmux::with_geo(standard_geo(40, 18)));
        // Desired 22 clamps to 18 (45% of 40), which already equals pane_height (18).
        assert!(!r.fit_now(Duration::from_secs(1), 120, 22));
        assert!(r.backend().resizes.is_empty());

        // Guard fails when zoomed.
        let mut zoomed = standard_geo(50, 14);
        zoomed.window_zoomed = true;
        let mut r_zoomed = TmuxAutoResizer::with_backend("%5", MockTmux::with_geo(zoomed));
        assert!(!r_zoomed.fit_now(Duration::from_secs(1), 120, 18));
        assert!(r_zoomed.backend().resizes.is_empty());
    }
}
