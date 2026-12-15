//! `draw` policy and the animation tick scheduler (D2, D3; 9.3).
//!
//! The **decision** to draw lives here, pure and with the clock injected
//! (`now` is a `Duration` since any monotonic origin). The real
//! loop (13.x) only calls it on each cycle, after reading keys and polling.
//!
//! Two sources of frames, with different rules (D3):
//! - **change** (new data, resize, key): draws **in the same
//!   cycle**, without waiting for a tick. The natural ceiling is the polling (200 ms);
//! - **animation**: the tick only exists when there is work — the session busy or
//!   some agent running —, at `1/N` s.
//!
//! The frame rate limits the animation, **not** the latency of a change.
//!
//! [`run`] is the single loop that owns the terminal (13.2, finding 14): it waits for a
//! key or resize with a deadline equal to the next due time (poll
//! or tick), polls, decides through the [`Policy`] and draws. There is no thread or
//! timer: nothing outlives the screen. Everything that is an outside effect comes in through the
//! [`Environment`] trait, so the loop runs without a TTY or a real clock.

use super::config::{Config, MAX_FRAME_RATE, MIN_FRAME_RATE};
use super::console::{self, Console, Effect};
use super::cpu_meter::{Meter, indicator_text};
use super::divider::{Divider, Geometry, Gesture, LIMITS};
use super::draw::draw_with_gfx;
use super::keys::{Action, Input as KeyInput, step};
use super::layout::{DEFAULT_TARGET_LOG_LINES, LogAnchor, Snapshot, View, desired_height, layout};
use super::term_gfx::GfxSession;
use super::theme::Theme;
use super::tmux_resize::{TmuxAutoResizer, TmuxBackend, TmuxTitleSync};
use crate::observer::Observer;
use crate::polling::Poller;
use chrono::{DateTime, Utc};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use monitor_domain::{Counts, SessionColor, SessionPlatform};
use ratatui::Terminal;
use ratatui::backend::Backend;
use std::io;
use std::time::Duration;

/// Pure policy: draws if any of the four things happened.
pub fn should_draw(changed: bool, resized: bool, key: bool, animation_tick: bool) -> bool {
    changed || resized || key || animation_tick
}

/// Is there work to show in motion? The session busy or at least one running
/// agent: whoever works moves on screen, be it the session or an agent. The
/// key is the same `(Counts, busy)` that the loop already reads each cycle.
pub fn has_work((counts, busy): (Counts, bool)) -> bool {
    busy || counts.running > 0
}

/// Scheduler of the animation tick. There is a tick only while there is work (see
/// [`has_work`]).
#[derive(Debug, Clone)]
pub struct Scheduler {
    period: Duration,
    rate: u32,
    /// Next due time; `None` while there is no work.
    next: Option<Duration>,
    /// Animation frame: it is the snapshot's `tick`.
    tick: u64,
}

impl Scheduler {
    /// `rate` in frames per second; outside `[MIN_FRAME_RATE, MAX_FRAME_RATE]` it is
    /// brought inside (the configuration already rejects the invalid with a warning,
    /// this is only the safety net).
    pub fn new(rate: u32) -> Self {
        let rate = rate.clamp(MIN_FRAME_RATE, MAX_FRAME_RATE);
        Self {
            period: Duration::from_nanos(1_000_000_000 / u64::from(rate)),
            rate,
            next: None,
            tick: 0,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn period(&self) -> Duration {
        self.period
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Is there an overdue animation tick? With work, the first falls due one period
    /// after it starts; without work, there is no tick and the scheduler forgets
    /// the deadline. A large delay does not fire a burst: the next deadline counts
    /// from `now`.
    pub fn advance(&mut self, now: Duration, work: bool) -> bool {
        if !work {
            self.next = None;
            return false;
        }
        let deadline = *self.next.get_or_insert(now + self.period);
        if now < deadline {
            return false;
        }
        self.tick += 1;
        let following = deadline + self.period;
        self.next = Some(if following > now {
            following
        } else {
            now + self.period
        });
        true
    }

    /// How long until the next tick: it is what the loop uses as the limit of the
    /// `poll`, together with the next polling. `None` = nothing animating.
    pub fn deadline(&self, now: Duration) -> Option<Duration> {
        self.next.map(|p| p.saturating_sub(now))
    }
}

/// Translates a `crossterm` mouse event: only the left button (press,
/// drag, release) matters; scrolling, movement and other buttons are ignored.
/// The column does not count: the divider is a whole line.
pub fn translate_mouse(m: MouseEvent) -> Option<KeyInput> {
    let gesture = match m.kind {
        MouseEventKind::Down(MouseButton::Left) => Gesture::Pressed,
        MouseEventKind::Drag(MouseButton::Left) => Gesture::Dragged,
        MouseEventKind::Up(MouseButton::Left) => Gesture::Released,
        _ => return None,
    };
    Some(KeyInput::Mouse {
        gesture,
        line: m.row,
    })
}

/// What the loop knows on each cycle.
#[derive(Debug, Clone, Copy)]
pub struct CycleInput<'a> {
    pub now: Duration,
    /// `Observer::revision()`.
    pub revision: u64,
    /// `Observer::time_key(now)`: what changes only with the clock.
    pub time_key: (Counts, bool),
    /// CPU indicator text: changing the displayed text counts as a change.
    pub cpu_text: &'a str,
    pub resized: bool,
    pub key: bool,
}

/// Decision of a cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub draw: bool,
    /// Something displayed changed (revision, time key or CPU text).
    pub changed: bool,
    /// An animation tick fell due in this cycle.
    pub animation: bool,
    /// Tick to pass to the snapshot.
    pub tick: u64,
}

/// The "changed" key plus the scheduler. Keeps what was seen in the last
/// cycle; assumes the caller draws when `draw` is true.
///
/// The "changed" key is **composite**: the `Observer` revision (log, tokens,
/// unrecognized, nodes, failures) plus `(Counts, busy)` (what changes only
/// with time) plus the CPU indicator text. The `Log` revision alone
/// would freeze the screen with tokens, counts or warnings changing (finding 8).
#[derive(Debug, Clone)]
pub struct Policy {
    scheduler: Scheduler,
    revision: Option<u64>,
    time_key: Option<(Counts, bool)>,
    cpu_text: Option<String>,
}

impl Policy {
    pub fn new(rate: u32) -> Self {
        Self {
            scheduler: Scheduler::new(rate),
            revision: None,
            time_key: None,
            cpu_text: None,
        }
    }

    pub fn scheduler(&self) -> &Scheduler {
        &self.scheduler
    }

    /// Clears cached session keys so the next cycle is guaranteed to treat the
    /// attached session as changed (e.g. after hot-swapping observers).
    pub fn invalidate(&mut self) {
        self.revision = None;
        self.time_key = None;
    }

    pub fn decide(&mut self, e: CycleInput<'_>) -> Decision {
        // The first cycle has not seen anything yet: draws.
        let changed = self.revision != Some(e.revision)
            || self.time_key != Some(e.time_key)
            || self.cpu_text.as_deref() != Some(e.cpu_text);
        self.revision = Some(e.revision);
        self.time_key = Some(e.time_key);
        if self.cpu_text.as_deref() != Some(e.cpu_text) {
            self.cpu_text = Some(e.cpu_text.to_owned());
        }
        let animation = self.scheduler.advance(e.now, has_work(e.time_key));
        Decision {
            draw: should_draw(changed, e.resized, e.key, animation),
            changed,
            animation,
            tick: self.scheduler.tick(),
        }
    }
}

/// The world outside the loop: clock and input. The real implementation lives in
/// `terminal`; the tests use a virtual clock.
pub trait Environment {
    /// Monotonic clock, as elapsed time since any origin.
    fn now(&self) -> Duration;
    /// The wall-clock instant that the snapshot displays.
    fn now_utc(&self) -> DateTime<Utc>;
    /// Waits up to `limit` for an input. `None` = the deadline expired (or the
    /// awaited event is of no interest to the panel).
    fn wait(&mut self, limit: Duration) -> io::Result<Option<KeyInput>>;
    /// Termination signal received (`SIGINT`, `SIGTERM`, `SIGHUP`), if any.
    fn signal(&self) -> Option<i32> {
        None
    }
}

/// What the loop needs to know besides the data.
#[derive(Debug, Clone)]
pub struct Parameters {
    pub frame_rate: u32,
    pub theme: Theme,
    /// Configuration messages to show in the footer.
    pub config_warnings: Vec<String>,
    /// Initial view state (defaults from `[view]` in `config.toml`).
    pub initial_view: View,
}

impl Parameters {
    /// Builds loop parameters from a resolved [`Config`].
    pub fn from_config(config: Config) -> Self {
        let initial_view = config.initial_view();
        Self {
            frame_rate: config.frame_rate,
            theme: config.theme,
            config_warnings: config.warnings.into_iter().map(|w| w.message).collect(),
            initial_view,
        }
    }
}

/// Polling interval while waiting for a newly launched session to appear on disk.
pub const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// Interval for checking whether a watched agent PID is still alive.
pub const WATCH_PID_INTERVAL: Duration = Duration::from_millis(250);
/// Polling interval for checking whether a newer session should be hot-swapped in (`--follow`).
pub const FOLLOW_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Optional runtime features for managed/tmux launches (auto-resize, PID watching).
///
/// Kept separate from [`Parameters`] so existing callers and integration tests
/// constructing `Parameters { ... }` literals stay 100% backwards-compatible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeOptions {
    pub tmux_auto_resize: bool,
    pub tmux_pane: Option<String>,
    pub tmux_agent_pane: Option<String>,
    pub target_log_lines: u16,
    pub watch_pid: Option<u32>,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            tmux_auto_resize: false,
            tmux_pane: None,
            tmux_agent_pane: None,
            target_log_lines: DEFAULT_TARGET_LOG_LINES,
            watch_pid: None,
        }
    }
}

/// Display metadata shown while waiting for a newly launched session's
/// transcript to appear on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingInfo {
    /// Label embedded in the outer top border (`╭─ <label> ─╮`).
    pub label: String,
    /// Optional provider platform so the waiting root card shows the matching icon.
    pub platform: Option<SessionPlatform>,
    /// Helpful single-line waiting message shown in the log area.
    pub message: String,
}

impl WaitingInfo {
    pub fn new(
        label: impl Into<String>,
        platform: Option<SessionPlatform>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            platform,
            message: message.into(),
        }
    }
}

/// Returns `true` when `pid` still exists (`kill(pid, 0) == 0` or `EPERM`),
/// and `false` only when the OS reports `ESRCH` (process exited).
#[cfg(unix)]
pub fn is_pid_alive(pid: u32) -> bool {
    let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if raw_pid <= 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` sends no signal and only probes process existence.
    let rc = unsafe { libc::kill(raw_pid, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(not(unix))]
pub fn is_pid_alive(_pid: u32) -> bool {
    true
}

/// How the loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// Process exit code: 0 when quitting by shortcut.
    pub code: i32,
    /// How many times `draw` was called in this run.
    pub draws: u64,
    /// The same draws and the loop's clock time, split by the state of the
    /// session in the cycle in which they occurred (`--stats`, 15.1).
    pub busy: Regime,
    pub idle: Regime,
    /// Graph height chosen with the divider (mouse or keyboard); `None` if
    /// the user never moved it. Valid only for this run (D-f).
    pub graph_height: Option<u16>,
}

/// Draws and clock time spent in a regime (session busy or idle).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Regime {
    pub draws: u64,
    pub time: Duration,
}

impl Regime {
    /// Draws per second; `None` when the regime lasted no time.
    pub fn draws_per_second(&self) -> Option<f64> {
        (!self.time.is_zero()).then(|| self.draws as f64 / self.time.as_secs_f64())
    }
}

/// Charges to `busy` or to `idle` the time between `since` and `up_to`.
fn charge(busy: &mut Regime, idle: &mut Regime, was_busy: bool, since: Duration, up_to: Duration) {
    let r = if was_busy { busy } else { idle };
    r.time += up_to.saturating_sub(since);
}

fn log_anchor_of(observer: &Observer) -> Option<LogAnchor> {
    observer.state().log().entries().last().map(|e| LogAnchor {
        moment: e.timestamp,
        seq: e.seq,
    })
}

fn draw_error(e: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::other(e)
}

/// Result returned by wait/follow session probes.
pub type ProbeResult = io::Result<Option<(Poller, Observer)>>;

type NoWaitProbe = fn() -> ProbeResult;
type NoFollowProbe = fn(bool) -> ProbeResult;

fn no_wait_probe() -> ProbeResult {
    Ok(None)
}

fn no_follow_probe(_is_idle: bool) -> ProbeResult {
    Ok(None)
}

/// Builder-style entrypoint for running the TUI event loop with named options
/// instead of long positional argument lists.
pub struct SessionRunner<'a, B, A, L, W = io::Sink, F = NoWaitProbe, G = NoFollowProbe>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
    F: FnMut() -> ProbeResult,
    G: FnMut(bool) -> ProbeResult,
{
    terminal: &'a mut Terminal<B>,
    environment: &'a mut A,
    session: SessionSlot<'a>,
    meter: &'a mut Meter<L>,
    parameters: &'a Parameters,
    options: RuntimeOptions,
    gfx: Option<&'a mut GfxSession<W>>,
    wait_probe: F,
    follow_enabled: bool,
    follow_probe: G,
}

impl<'a, B, A, L> SessionRunner<'a, B, A, L>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
{
    /// Creates a runner for an already-attached session.
    pub fn attached(
        terminal: &'a mut Terminal<B>,
        environment: &'a mut A,
        poller: &'a mut Poller,
        observer: &'a mut Observer,
        meter: &'a mut Meter<L>,
        parameters: &'a Parameters,
    ) -> Self {
        Self {
            terminal,
            environment,
            session: SessionSlot::Borrowed { poller, observer },
            meter,
            parameters,
            options: RuntimeOptions::default(),
            gfx: None,
            wait_probe: no_wait_probe,
            follow_enabled: false,
            follow_probe: no_follow_probe,
        }
    }
}

impl<'a, B, A, L, F> SessionRunner<'a, B, A, L, io::Sink, F>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    F: FnMut() -> ProbeResult,
{
    /// Creates a runner that starts in waiting/late-attach mode before a
    /// transcript appears on disk, polling `wait_probe` every [`WAIT_POLL_INTERVAL`].
    pub fn waiting(
        terminal: &'a mut Terminal<B>,
        environment: &'a mut A,
        waiting: WaitingInfo,
        wait_probe: F,
        meter: &'a mut Meter<L>,
        parameters: &'a Parameters,
    ) -> Self {
        Self {
            terminal,
            environment,
            session: SessionSlot::Waiting(waiting),
            meter,
            parameters,
            options: RuntimeOptions::default(),
            gfx: None,
            wait_probe,
            follow_enabled: false,
            follow_probe: no_follow_probe,
        }
    }
}

impl<'a, B, A, L, W, F, G> SessionRunner<'a, B, A, L, W, F, G>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
    F: FnMut() -> ProbeResult,
    G: FnMut(bool) -> ProbeResult,
{
    /// Configures optional managed runtime features (tmux auto-resize, watched PID).
    pub fn with_options(mut self, options: RuntimeOptions) -> Self {
        self.options = options;
        self
    }

    /// Attaches an optional inline terminal graphics session (`Kitty` / `iTerm2`).
    pub fn with_gfx<W2: io::Write>(
        self,
        gfx: Option<&'a mut GfxSession<W2>>,
    ) -> SessionRunner<'a, B, A, L, W2, F, G> {
        SessionRunner {
            terminal: self.terminal,
            environment: self.environment,
            session: self.session,
            meter: self.meter,
            parameters: self.parameters,
            options: self.options,
            gfx,
            wait_probe: self.wait_probe,
            follow_enabled: self.follow_enabled,
            follow_probe: self.follow_probe,
        }
    }

    /// Configures live session hot-swap (`--follow`), polling `follow_probe`
    /// every [`FOLLOW_POLL_INTERVAL`] while `enabled` is true.
    pub fn with_follow<G2: FnMut(bool) -> ProbeResult>(
        self,
        enabled: bool,
        follow_probe: G2,
    ) -> SessionRunner<'a, B, A, L, W, F, G2> {
        SessionRunner {
            terminal: self.terminal,
            environment: self.environment,
            session: self.session,
            meter: self.meter,
            parameters: self.parameters,
            options: self.options,
            gfx: self.gfx,
            wait_probe: self.wait_probe,
            follow_enabled: enabled,
            follow_probe,
        }
    }

    /// Runs the configured panel loop until quit, watched PID exit, or termination signal.
    pub fn run(self) -> io::Result<Outcome> {
        let mut resizer = TmuxAutoResizer::from_env_with_agent(
            self.options.tmux_auto_resize,
            self.options.tmux_pane.as_deref(),
            self.options.tmux_agent_pane.as_deref(),
        );
        let mut event_loop = EventLoop::new(
            EventLoopDeps {
                terminal: self.terminal,
                environment: self.environment,
                session: self.session,
                wait_probe: self.wait_probe,
                follow_probe: self.follow_probe,
                meter: self.meter,
                parameters: self.parameters,
                options: self.options,
                gfx: self.gfx,
                resizer: resizer.as_mut(),
                pid_alive: is_pid_alive,
            },
            self.follow_enabled,
        );
        event_loop.run()
    }
}

/// Runs the panel until the user quits (code 0) or a termination signal
/// arrives (code `128 + signal`). A draw or wait error is propagated;
/// a transcript read error is **not**: it becomes a warning on screen (12.x).
pub fn run<B, A, L>(
    terminal: &mut Terminal<B>,
    environment: &mut A,
    poller: &mut Poller,
    observer: &mut Observer,
    meter: &mut Meter<L>,
    parameters: &Parameters,
) -> io::Result<Outcome>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
{
    SessionRunner::attached(terminal, environment, poller, observer, meter, parameters).run()
}

/// Runs the panel with an optional inline terminal graphics session (`Kitty` / `iTerm2`).
pub fn run_with_gfx<B, A, L, W>(
    terminal: &mut Terminal<B>,
    environment: &mut A,
    poller: &mut Poller,
    observer: &mut Observer,
    meter: &mut Meter<L>,
    parameters: &Parameters,
    gfx: Option<&mut GfxSession<W>>,
) -> io::Result<Outcome>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
{
    SessionRunner::attached(terminal, environment, poller, observer, meter, parameters)
        .with_gfx(gfx)
        .run()
}

/// Runs an already-attached panel with optional managed runtime features
/// (tmux pane auto-resizing and watched agent PID exit detection).
#[allow(clippy::too_many_arguments)]
pub fn run_with_options<B, A, L, W>(
    terminal: &mut Terminal<B>,
    environment: &mut A,
    poller: &mut Poller,
    observer: &mut Observer,
    meter: &mut Meter<L>,
    parameters: &Parameters,
    options: &RuntimeOptions,
    gfx: Option<&mut GfxSession<W>>,
) -> io::Result<Outcome>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
{
    SessionRunner::attached(terminal, environment, poller, observer, meter, parameters)
        .with_options(options.clone())
        .with_gfx(gfx)
        .run()
}

/// Runs an already-attached panel with optional managed runtime features and
/// live session hot-swap (`--follow`), polling `follow_probe` every
/// [`FOLLOW_POLL_INTERVAL`] while `follow_enabled` is true.
#[allow(clippy::too_many_arguments)]
pub fn run_with_options_and_follow<B, A, L, W, G>(
    terminal: &mut Terminal<B>,
    environment: &mut A,
    poller: &mut Poller,
    observer: &mut Observer,
    meter: &mut Meter<L>,
    parameters: &Parameters,
    options: &RuntimeOptions,
    gfx: Option<&mut GfxSession<W>>,
    follow_enabled: bool,
    follow_probe: G,
) -> io::Result<Outcome>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
    G: FnMut(bool) -> ProbeResult,
{
    SessionRunner::attached(terminal, environment, poller, observer, meter, parameters)
        .with_options(options.clone())
        .with_gfx(gfx)
        .with_follow(follow_enabled, follow_probe)
        .run()
}

/// Starts the panel in waiting/late-attach mode before a session transcript
/// exists, polling `probe` every [`WAIT_POLL_INTERVAL`] and transitioning
/// seamlessly in-place to live observation once `probe` returns `Ok(Some(...))`.
#[allow(clippy::too_many_arguments)]
pub fn run_waiting<B, A, L, W, F>(
    terminal: &mut Terminal<B>,
    environment: &mut A,
    waiting: WaitingInfo,
    probe: F,
    meter: &mut Meter<L>,
    parameters: &Parameters,
    options: &RuntimeOptions,
    gfx: Option<&mut GfxSession<W>>,
) -> io::Result<Outcome>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
    F: FnMut() -> ProbeResult,
{
    SessionRunner::waiting(terminal, environment, waiting, probe, meter, parameters)
        .with_options(options.clone())
        .with_gfx(gfx)
        .run()
}

/// Starts the panel in waiting/late-attach mode before a session transcript
/// exists, polling `wait_probe` every [`WAIT_POLL_INTERVAL`] to attach in-place,
/// and once attached polling `follow_probe` every [`FOLLOW_POLL_INTERVAL`] while
/// `follow_enabled` is true to hot-swap onto newer sessions seamlessly.
#[allow(clippy::too_many_arguments)]
pub fn run_waiting_with_follow<B, A, L, W, F, G>(
    terminal: &mut Terminal<B>,
    environment: &mut A,
    waiting: WaitingInfo,
    wait_probe: F,
    meter: &mut Meter<L>,
    parameters: &Parameters,
    options: &RuntimeOptions,
    gfx: Option<&mut GfxSession<W>>,
    follow_enabled: bool,
    follow_probe: G,
) -> io::Result<Outcome>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
    F: FnMut() -> ProbeResult,
    G: FnMut(bool) -> ProbeResult,
{
    SessionRunner::waiting(
        terminal,
        environment,
        waiting,
        wait_probe,
        meter,
        parameters,
    )
    .with_options(options.clone())
    .with_gfx(gfx)
    .with_follow(follow_enabled, follow_probe)
    .run()
}

enum SessionSlot<'a> {
    Borrowed {
        poller: &'a mut Poller,
        observer: &'a mut Observer,
    },
    Owned {
        poller: Box<Poller>,
        observer: Box<Observer>,
    },
    Waiting(WaitingInfo),
}

impl SessionSlot<'_> {
    fn observer(&self) -> Option<&Observer> {
        match self {
            Self::Borrowed { observer, .. } => Some(observer),
            Self::Owned { observer, .. } => Some(observer),
            Self::Waiting(_) => None,
        }
    }

    fn poll_interval(&self) -> Duration {
        match self {
            Self::Borrowed { poller, .. } => poller.interval(),
            Self::Owned { poller, .. } => poller.interval(),
            Self::Waiting(_) => WAIT_POLL_INTERVAL,
        }
    }

    fn waiting_platform(&self) -> Option<SessionPlatform> {
        match self {
            Self::Waiting(info) => info.platform,
            _ => None,
        }
    }

    fn replace(&mut self, new_poller: Poller, new_observer: Observer) {
        match self {
            Self::Borrowed { poller, observer } => {
                **poller = new_poller;
                **observer = new_observer;
            }
            Self::Owned { poller, observer } => {
                **poller = new_poller;
                **observer = new_observer;
            }
            Self::Waiting(_) => {
                *self = Self::Owned {
                    poller: Box::new(new_poller),
                    observer: Box::new(new_observer),
                };
            }
        }
    }
}

struct EventLoopDeps<'a, B, A, L, W, F, G, R, P>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
    F: FnMut() -> ProbeResult,
    G: FnMut(bool) -> ProbeResult,
    R: TmuxBackend,
    P: FnMut(u32) -> bool,
{
    terminal: &'a mut Terminal<B>,
    environment: &'a mut A,
    session: SessionSlot<'a>,
    wait_probe: F,
    follow_probe: G,
    meter: &'a mut Meter<L>,
    parameters: &'a Parameters,
    options: RuntimeOptions,
    gfx: Option<&'a mut GfxSession<W>>,
    resizer: Option<&'a mut TmuxAutoResizer<R>>,
    pid_alive: P,
}

struct LoopState {
    policy: Policy,
    /// Calm 2 Hz (every 500ms) ticker for the idle liveness indicator (`z  ` -> `z. ` -> `z..`)
    /// rendered beside the corner provider logo in `boxes_only` mode.
    idle_logo_scheduler: Scheduler,
    corner_logo_shown: bool,
    view: View,
    draws: u64,
    busy: Regime,
    idle: Regime,
    /// State and instant of the previous cycle: the time elapsed until the next
    /// cycle (or until exit) is charged to the regime the session was in.
    /// Before the first cycle only the instant is known; the state is the one from the
    /// first cycle.
    previous: (Duration, Option<bool>),
    next_poll: Duration,
    next_pid_check: Option<Duration>,
    follow_enabled: bool,
    next_follow_poll: Option<Duration>,
    resized: bool,
    pending_sigwinch: bool,
    key: bool,
    force_draw: bool,
    divider: Divider,
    geometry: Option<Geometry>,
    console: Console,
    /// Color chosen in the console: overrides the transcript's for this run only (D-f).
    color_override: Option<SessionColor>,
    /// Opt-in tmux `@am_session_title` sync driving Ghostty/terminal tab titles.
    title_sync: Option<TmuxTitleSync>,
}

impl LoopState {
    fn new(
        start: Duration,
        session: &SessionSlot<'_>,
        parameters: &Parameters,
        options: &RuntimeOptions,
        follow_enabled: bool,
    ) -> Self {
        let next_poll = if matches!(session, SessionSlot::Waiting(_)) {
            start
        } else {
            start + session.poll_interval()
        };
        let next_follow_poll = if follow_enabled && session.observer().is_some() {
            Some(start + FOLLOW_POLL_INTERVAL)
        } else {
            None
        };
        Self {
            policy: Policy::new(parameters.frame_rate),
            idle_logo_scheduler: Scheduler::new(2),
            corner_logo_shown: true,
            view: parameters.initial_view,
            draws: 0,
            busy: Regime::default(),
            idle: Regime::default(),
            previous: (start, None),
            next_poll,
            next_pid_check: options.watch_pid.map(|_| start + WATCH_PID_INTERVAL),
            follow_enabled,
            next_follow_poll,
            resized: false,
            pending_sigwinch: false,
            key: false,
            force_draw: false,
            divider: Divider::default(),
            geometry: None,
            console: Console::default(),
            color_override: None,
            title_sync: TmuxTitleSync::from_env(options.tmux_agent_pane.as_deref()),
        }
    }

    fn on_session_attached(&mut self, now: Duration, interval: Duration) {
        self.next_poll = now + interval;
        self.view = self.view.resume();
        self.divider.cancel_drag();
        self.policy.invalidate();
        self.corner_logo_shown = true;
        self.force_draw = true;
    }

    fn charge_until(&mut self, end_time: Duration, current_busy: Option<bool>) {
        let (since, was_busy) = self.previous;
        if let Some(was) = was_busy.or(current_busy) {
            charge(&mut self.busy, &mut self.idle, was, since, end_time);
        }
        if let Some(busy_now) = current_busy {
            self.previous = (end_time, Some(busy_now));
        }
    }

    fn record_draw(&mut self, busy_now: bool) {
        self.draws += 1;
        if busy_now {
            self.busy.draws += 1;
        } else {
            self.idle.draws += 1;
        }
    }

    fn outcome(&self, code: i32) -> Outcome {
        Outcome {
            code,
            draws: self.draws,
            busy: self.busy,
            idle: self.idle,
            graph_height: self.divider.chosen(),
        }
    }
}

#[derive(Default)]
struct DrawnFrame {
    viewport: (u16, u16),
    frame_style: Option<(ratatui::style::Color, ratatui::style::Color)>,
    sprite_placements: Vec<super::swarm_art::SpritePlacement>,
    corner_logo_shown: bool,
}

enum ExitCheck {
    Continue(Duration),
    Exit(Outcome),
}

struct EventLoop<'a, B, A, L, W, F, G, R, P>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
    F: FnMut() -> ProbeResult,
    G: FnMut(bool) -> ProbeResult,
    R: TmuxBackend,
    P: FnMut(u32) -> bool,
{
    deps: EventLoopDeps<'a, B, A, L, W, F, G, R, P>,
    state: LoopState,
}

impl<'a, B, A, L, W, F, G, R, P> EventLoop<'a, B, A, L, W, F, G, R, P>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    A: Environment,
    L: FnMut() -> Option<Duration>,
    W: io::Write,
    F: FnMut() -> ProbeResult,
    G: FnMut(bool) -> ProbeResult,
    R: TmuxBackend,
    P: FnMut(u32) -> bool,
{
    fn new(deps: EventLoopDeps<'a, B, A, L, W, F, G, R, P>, follow_enabled: bool) -> Self {
        let start = deps.environment.now();
        let state = LoopState::new(
            start,
            &deps.session,
            deps.parameters,
            &deps.options,
            follow_enabled,
        );
        Self { deps, state }
    }

    fn run(&mut self) -> io::Result<Outcome> {
        loop {
            let now = match self.check_exit_conditions() {
                ExitCheck::Exit(outcome) => return Ok(outcome),
                ExitCheck::Continue(now) => now,
            };
            self.poll_session(now)?;
            let utc = self.deps.environment.now_utc();
            self.poll_follow(now, utc);
            self.maybe_draw(now, utc)?;
            if let Some(outcome) = self.handle_input()? {
                return Ok(outcome);
            }
        }
    }

    fn finish(&mut self, code: i32, end_time: Duration) -> Outcome {
        if let Some(gfx_session) = self.deps.gfx.as_deref_mut() {
            let _ = gfx_session.clear_all();
        }
        self.state.charge_until(end_time, None);
        self.state.outcome(code)
    }

    fn check_exit_conditions(&mut self) -> ExitCheck {
        if let Some(signal) = self.deps.environment.signal() {
            let end_time = self.deps.environment.now();
            return ExitCheck::Exit(self.finish(128 + signal, end_time));
        }
        let now = self.deps.environment.now();
        if let (Some(pid), Some(check_at)) =
            (self.deps.options.watch_pid, self.state.next_pid_check)
        {
            if now >= check_at {
                if !(self.deps.pid_alive)(pid) {
                    return ExitCheck::Exit(self.finish(0, now));
                }
                self.state.next_pid_check = Some(now + WATCH_PID_INTERVAL);
            }
        }
        ExitCheck::Continue(now)
    }

    fn poll_session(&mut self, now: Duration) -> io::Result<()> {
        if now < self.state.next_poll {
            return Ok(());
        }
        match &mut self.deps.session {
            SessionSlot::Borrowed { poller, observer } => {
                observer.update_result(poller.poll());
                self.state.next_poll = now + poller.interval();
                Ok(())
            }
            SessionSlot::Owned { poller, observer } => {
                observer.update_result(poller.poll());
                self.state.next_poll = now + poller.interval();
                Ok(())
            }
            SessionSlot::Waiting(_) => self.poll_waiting(now),
        }
    }

    fn poll_waiting(&mut self, now: Duration) -> io::Result<()> {
        if let Some((poller, observer)) = (self.deps.wait_probe)()? {
            let interval = poller.interval();
            self.deps.session = SessionSlot::Owned {
                poller: Box::new(poller),
                observer: Box::new(observer),
            };
            self.state.on_session_attached(now, interval);
            self.state.next_follow_poll = self
                .state
                .follow_enabled
                .then_some(now + FOLLOW_POLL_INTERVAL);
        } else {
            self.state.next_poll = now + WAIT_POLL_INTERVAL;
        }
        Ok(())
    }

    fn poll_follow(&mut self, now: Duration, utc: DateTime<Utc>) {
        if !self.state.follow_enabled {
            return;
        }
        let Some(check_at) = self.state.next_follow_poll else {
            return;
        };
        if now < check_at {
            return;
        }
        let Some(observer) = self.deps.session.observer() else {
            return;
        };
        let current_is_idle = !has_work(observer.time_key(utc));
        // Transient follow probe errors are non-fatal and retried next interval.
        if let Ok(Some((new_poller, new_observer))) = (self.deps.follow_probe)(current_is_idle) {
            let interval = new_poller.interval();
            self.deps.session.replace(new_poller, new_observer);
            self.state.on_session_attached(now, interval);
        }
        self.state.next_follow_poll = Some(now + FOLLOW_POLL_INTERVAL);
    }

    fn session_metrics(&self, utc: DateTime<Utc>) -> (u64, (Counts, bool), bool) {
        match self.deps.session.observer() {
            Some(observer) => (
                observer.revision(),
                observer.time_key(utc),
                super::layout::has_provider_brand(
                    observer.state().platform(),
                    observer.state().model(),
                ),
            ),
            None => (
                0,
                (Counts::default(), false),
                super::layout::has_provider_brand(self.deps.session.waiting_platform(), None),
            ),
        }
    }

    fn maybe_draw(&mut self, now: Duration, utc: DateTime<Utc>) -> io::Result<()> {
        if let Some(r) = self.deps.resizer.as_deref_mut() {
            r.poll(now);
        }

        let cpu = self.deps.meter.sample(now);
        let cpu_text = indicator_text(cpu);
        let (revision, time_key, has_provider) = self.session_metrics(utc);
        let busy_now = time_key.1;
        let decision = self.state.policy.decide(CycleInput {
            now,
            revision,
            time_key,
            cpu_text: &cpu_text,
            resized: self.state.resized,
            key: self.state.key,
        });
        let idle_logo_active = self.state.view.boxes_only
            && !has_work(time_key)
            && has_provider
            && self.state.corner_logo_shown;
        let idle_logo_tick = self
            .state
            .idle_logo_scheduler
            .advance(now, idle_logo_active);
        self.state.resized = false;
        self.state.key = false;
        let should_render = decision.draw || idle_logo_tick || self.state.force_draw;
        self.state.force_draw = false;
        self.state.charge_until(now, Some(busy_now));

        if should_render {
            self.render_frame(now, utc, cpu, decision.tick, time_key)?;
        }
        Ok(())
    }

    fn build_snapshot(&self, utc: DateTime<Utc>, cpu: Option<f64>, tick: u64) -> Snapshot {
        let base = match &self.deps.session {
            SessionSlot::Waiting(info) => Snapshot::waiting(
                info.label.clone(),
                info.platform,
                info.message.clone(),
                self.deps.parameters.theme.clone(),
                self.state.view,
                utc,
                cpu,
            ),
            SessionSlot::Borrowed { observer, .. } => Snapshot::from_observer(
                observer,
                self.deps.parameters.theme.clone(),
                self.state.view,
                utc,
                cpu,
            ),
            SessionSlot::Owned { observer, .. } => Snapshot::from_observer(
                observer,
                self.deps.parameters.theme.clone(),
                self.state.view,
                utc,
                cpu,
            ),
        };
        base.with_tick(tick)
            .with_config_warnings(self.deps.parameters.config_warnings.clone())
            .with_graph_height(self.state.divider.chosen())
            .with_console(self.state.console.clone())
            .with_color_override(self.state.color_override.clone())
    }

    fn render_frame(
        &mut self,
        now: Duration,
        utc: DateTime<Utc>,
        cpu: Option<f64>,
        tick: u64,
        time_key: (Counts, bool),
    ) -> io::Result<()> {
        let snapshot = self.build_snapshot(utc, cpu, tick);
        let drawn = self.draw_frame(&snapshot)?;
        self.sync_after_draw(now, &snapshot, &drawn, time_key)?;
        self.state.record_draw(time_key.1);
        #[cfg(feature = "panic-test")]
        if std::env::var_os("AGENT_MONITOR_PANIC_TEST").is_some() {
            panic!("forced panic (feature panic-test)");
        }
        Ok(())
    }

    fn draw_frame(&mut self, snapshot: &Snapshot) -> io::Result<DrawnFrame> {
        let suppress_pixel_sprites = self.deps.gfx.as_deref().is_some_and(GfxSession::is_active);
        let mut drawn = DrawnFrame::default();
        let geometry = &mut self.state.geometry;
        self.deps
            .terminal
            .draw(|term_frame| {
                let area = term_frame.area();
                drawn.viewport = (area.width, area.height);
                let frame = layout(snapshot, area.width, area.height);
                *geometry = Geometry::from_frame(&frame);
                drawn.frame_style = Some((frame.text, frame.background));
                drawn.corner_logo_shown = frame.corner_logo.is_some();
                if suppress_pixel_sprites {
                    drawn.sprite_placements = frame.graph.sprite_placements.clone();
                    if let Some(logo) = &frame.corner_logo {
                        drawn.sprite_placements.push(logo.sprite_placement);
                    }
                }
                draw_with_gfx(term_frame, &frame, suppress_pixel_sprites);
            })
            .map_err(draw_error)?;
        Ok(drawn)
    }

    fn sync_after_draw(
        &mut self,
        now: Duration,
        snapshot: &Snapshot,
        drawn: &DrawnFrame,
        time_key: (Counts, bool),
    ) -> io::Result<()> {
        self.state.corner_logo_shown = drawn.corner_logo_shown;
        if !self.state.corner_logo_shown {
            self.state.idle_logo_scheduler.advance(now, false);
        } else if self.state.view.boxes_only
            && !has_work(time_key)
            && self.state.idle_logo_scheduler.deadline(now).is_none()
        {
            self.state.idle_logo_scheduler.advance(now, true);
        }
        if let Some(gfx_session) = self.deps.gfx.as_deref_mut() {
            let placements = if self.state.view.help {
                &[][..]
            } else {
                drawn.sprite_placements.as_slice()
            };
            gfx_session.sync_with_style(drawn.viewport, drawn.frame_style, placements)?;
        }
        if let Some(title_sync) = self.state.title_sync.as_mut() {
            let title = self.deps.session.observer().and_then(|o| o.session_title());
            title_sync.sync(title);
        }
        if let Some(r) = self.deps.resizer.as_deref_mut() {
            let desired = desired_height(
                snapshot,
                drawn.viewport.0,
                self.deps.options.target_log_lines,
                r.max_rows(),
            );
            if self.state.pending_sigwinch {
                self.state.pending_sigwinch = false;
                r.on_sigwinch(now, drawn.viewport.0, drawn.viewport.1, desired);
            } else {
                r.on_frame(now, drawn.viewport.0, drawn.viewport.1, desired);
            }
        } else {
            self.state.pending_sigwinch = false;
        }
        Ok(())
    }

    fn next_wait_limit(&self, now: Duration) -> Duration {
        // The deadline is the nearest between polling, animation ticks, PID watch, follow probe, and resize debounce.
        let mut limit = self.state.next_poll.saturating_sub(now);
        if let Some(tick) = self.state.policy.scheduler().deadline(now) {
            limit = limit.min(tick);
        }
        if let Some(tick) = self.state.idle_logo_scheduler.deadline(now) {
            limit = limit.min(tick);
        }
        if let Some(check_at) = self.state.next_pid_check {
            limit = limit.min(check_at.saturating_sub(now));
        }
        if self.state.follow_enabled && self.deps.session.observer().is_some() {
            if let Some(check_at) = self.state.next_follow_poll {
                limit = limit.min(check_at.saturating_sub(now));
            }
        }
        if let Some(r) = self.deps.resizer.as_deref() {
            if let Some(due) = r.next_deadline(now) {
                limit = limit.min(due);
            }
        }
        limit
    }

    fn handle_input(&mut self) -> io::Result<Option<Outcome>> {
        let now = self.deps.environment.now();
        let limit = self.next_wait_limit(now);
        let mut event = self.deps.environment.wait(limit)?;
        // Quitting by shortcut and quitting from inside the console (Ctrl+C) take the
        // same way out: one exit, one piece of regime accounting.
        while let Some(touch) = event {
            if matches!(touch, KeyInput::Resized { .. }) {
                self.state.resized = true;
                self.state.pending_sigwinch = true;
            }
            let quit = match (self.state.console.is_open(), touch) {
                // With the console open there is no shortcut: the key is text (`q`
                // types a q). The mouse and the resize follow the usual way, so the
                // divider goes on working.
                (true, KeyInput::Key { key: typed, ctrl }) => self.handle_console_key(typed, ctrl),
                _ => self.handle_normal_input(touch),
            };
            if quit {
                let end_time = self.deps.environment.now();
                return Ok(Some(self.finish(0, end_time)));
            }
            event = self.deps.environment.wait(Duration::ZERO)?;
        }
        Ok(None)
    }

    fn handle_console_key(&mut self, typed: super::keys::Key, ctrl: bool) -> bool {
        let (new, effect) = console::step(self.state.console.clone(), typed, ctrl);
        self.state.key |= new != self.state.console;
        self.state.console = new;
        match effect {
            Effect::SetColor(chosen) => {
                self.state.color_override = chosen;
                self.state.key = true;
                false
            }
            Effect::Fit => {
                if let Some(r) = self.deps.resizer.as_deref_mut() {
                    r.request_fit_on_next_frame();
                }
                self.state.key = true;
                false
            }
            Effect::SetFollow(choice) => {
                let new_follow = choice.unwrap_or(!self.state.follow_enabled);
                if new_follow != self.state.follow_enabled {
                    self.state.follow_enabled = new_follow;
                    self.state.next_follow_poll =
                        if self.state.follow_enabled && self.deps.session.observer().is_some() {
                            Some(self.deps.environment.now())
                        } else {
                            None
                        };
                }
                self.state.key = true;
                false
            }
            Effect::Quit => true,
            Effect::Nothing => false,
        }
    }

    fn handle_normal_input(&mut self, touch: KeyInput) -> bool {
        let anchor = self.deps.session.observer().and_then(log_anchor_of);
        let (new, action) = step(self.state.view, anchor, touch);
        let toggled_boxes = new.boxes_only != self.state.view.boxes_only;
        // A key with no shortcut does not change the view and therefore does not redraw.
        self.state.key |= new != self.state.view;
        self.state.view = new;
        if toggled_boxes {
            if let Some(r) = self.deps.resizer.as_deref_mut() {
                r.request_fit_on_next_frame();
            }
        }
        if action == Action::OpenConsole {
            self.state.console = Console::open();
            self.state.key = true;
        }
        // Divider (mouse or keyboard). Only a change of the effective height
        // asks for a frame, and the whole burst is drained in this `while` before
        // going back to the top: at most one draw per cycle (D-e). With no frame
        // drawn yet there is no geometry, and the input is ignored.
        // In boxes-only mode there is no graph/log divider on screen; preserve
        // the user's previous divider choice untouched for when they exit.
        if self.state.view.boxes_only {
            self.state.divider.cancel_drag();
        } else if let Some(geo) = self.state.geometry {
            self.state.key |= match (touch, action) {
                (KeyInput::Mouse { gesture, line }, _) => {
                    self.state.divider.gesture(gesture, line, geo, LIMITS)
                }
                (_, Action::MoveDivider(delta)) => self.state.divider.move_by(delta, geo, LIMITS),
                _ => false,
            };
        }
        action == Action::Quit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::tmux_resize::{GROW_DEBOUNCE, PaneGeometry};
    use ratatui::backend::TestBackend;
    use std::collections::VecDeque;

    struct ScriptEnv {
        now: Duration,
        base: DateTime<Utc>,
        events: VecDeque<(Duration, KeyInput)>,
    }

    impl ScriptEnv {
        fn new(events: Vec<(u64, KeyInput)>) -> Self {
            Self {
                now: Duration::ZERO,
                base: DateTime::from_timestamp(1_800_000_000, 0).expect("valid ts"),
                events: events
                    .into_iter()
                    .map(|(ms, e)| (Duration::from_millis(ms), e))
                    .collect(),
            }
        }
    }

    impl Environment for ScriptEnv {
        fn now(&self) -> Duration {
            self.now
        }

        fn now_utc(&self) -> DateTime<Utc> {
            self.base + self.now
        }

        fn wait(&mut self, limit: Duration) -> io::Result<Option<KeyInput>> {
            assert!(
                self.now < Duration::from_secs(600),
                "scripted loop did not terminate"
            );
            let deadline = self.now + limit;
            match self.events.front() {
                Some((when, _)) if *when <= deadline => {
                    let (when, input) = self.events.pop_front().expect("event");
                    self.now = self.now.max(when);
                    Ok(Some(input))
                }
                _ => {
                    self.now = deadline;
                    Ok(None)
                }
            }
        }
    }

    #[derive(Debug)]
    struct MockTmux {
        geo: PaneGeometry,
        resizes: Vec<(String, u16)>,
    }

    impl TmuxBackend for MockTmux {
        fn query_geometry(&mut self, _pane_id: &str) -> Option<PaneGeometry> {
            Some(self.geo.clone())
        }

        fn resize_pane_height(&mut self, pane_id: &str, rows: u16) -> bool {
            self.resizes.push((pane_id.to_owned(), rows));
            self.geo.pane_height = rows;
            true
        }
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let w = buf.area.width as usize;
        buf.content()
            .chunks(w.max(1))
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn barless_params() -> Parameters {
        Parameters {
            frame_rate: 4,
            theme: Theme::default(),
            config_warnings: Vec::new(),
            initial_view: View {
                boxes_only: false,
                hide_bars: true,
                border_info: true,
                ..View::default()
            },
        }
    }

    #[test]
    fn waiting_mode_renders_border_and_exits_on_q() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let mut env = ScriptEnv::new(vec![(300, KeyInput::character('q'))]);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let mut probes = 0u32;

        let outcome = run_waiting::<_, _, _, io::Sink, _>(
            &mut terminal,
            &mut env,
            WaitingInfo::new(
                "claude",
                Some(SessionPlatform::ClaudeCode),
                "waiting for claude session...",
            ),
            || {
                probes += 1;
                Ok(None)
            },
            &mut meter,
            &barless_params(),
            &RuntimeOptions::default(),
            None,
        )
        .expect("run_waiting");

        assert_eq!(outcome.code, 0);
        assert!(probes >= 2, "expected multiple probes, got {probes}");
        let screen = buffer_text(&terminal);
        assert!(screen.contains("claude"), "screen:\n{screen}");
        assert!(
            screen.contains("waiting for claude session..."),
            "screen:\n{screen}"
        );
        assert!(screen.contains('┈'), "expected divider:\n{screen}");
    }

    #[test]
    fn waiting_mode_transitions_seamlessly_to_attached_observer() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let mut env = ScriptEnv::new(vec![(700, KeyInput::character('q'))]);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let mut probes = 0u32;

        let outcome = run_waiting::<_, _, _, io::Sink, _>(
            &mut terminal,
            &mut env,
            WaitingInfo::new(
                "claude",
                Some(SessionPlatform::ClaudeCode),
                "waiting for claude session...",
            ),
            || {
                probes += 1;
                if probes == 2 {
                    let (poller, _) =
                        Poller::start_external("/nonexistent", Duration::from_millis(200));
                    let observer = Observer::new(
                        "/nonexistent",
                        crate::observer::STALENESS_INTERVAL,
                        crate::observer::DEFAULT_LOG_CAP,
                    );
                    Ok(Some((poller, observer)))
                } else {
                    Ok(None)
                }
            },
            &mut meter,
            &barless_params(),
            &RuntimeOptions::default(),
            None,
        )
        .expect("run_waiting");

        assert_eq!(outcome.code, 0);
        assert_eq!(probes, 2, "should stop probing once attached");
        assert!(outcome.draws >= 2, "expected redraw after attach");
        let screen = buffer_text(&terminal);
        assert!(
            !screen.contains("waiting for claude session..."),
            "attached frame should replace waiting message:\n{screen}"
        );
    }

    #[test]
    fn watch_pid_exits_cleanly_when_process_dies() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let mut env = ScriptEnv::new(vec![]);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let mut checks = 0u32;
        let options = RuntimeOptions {
            watch_pid: Some(4242),
            ..RuntimeOptions::default()
        };
        assert_eq!(WATCH_PID_INTERVAL, Duration::from_millis(250));
        assert_eq!(options.tmux_agent_pane, None);
        let params = barless_params();
        let outcome = EventLoop::new(
            EventLoopDeps::<_, _, _, io::Sink, _, _, MockTmux, _> {
                terminal: &mut terminal,
                environment: &mut env,
                session: SessionSlot::Waiting(WaitingInfo::new(
                    "agy",
                    Some(SessionPlatform::Antigravity),
                    "waiting for agy session...",
                )),
                wait_probe: || Ok(None),
                follow_probe: |_| Ok(None),
                meter: &mut meter,
                parameters: &params,
                options,
                gfx: None,
                resizer: None,
                pid_alive: |pid| {
                    assert_eq!(pid, 4242);
                    checks += 1;
                    checks < 2
                },
            },
            false,
        )
        .run()
        .expect("event loop");

        assert_eq!(outcome.code, 0);
        assert_eq!(checks, 2);
        assert!(
            env.now >= WATCH_PID_INTERVAL * 2,
            "exited after second PID check at {:?}",
            env.now
        );
    }

    #[test]
    fn auto_resizer_triggers_on_b_toggle_and_fit_console_command() {
        let mut terminal = Terminal::new(TestBackend::new(120, 14)).expect("terminal");
        let mut env = ScriptEnv::new(vec![
            // Manual pane resize simulation: external SIGWINCH while window unchanged.
            (
                50,
                KeyInput::Resized {
                    width: 120,
                    height: 18,
                },
            ),
            // Toggle `b` -> clears manual override & fits to boxes_only height immediately.
            (100, KeyInput::character('b')),
            // Open `/` console, type `fit`, press Enter -> re-fits.
            (200, KeyInput::character('/')),
            (210, KeyInput::character('f')),
            (220, KeyInput::character('i')),
            (230, KeyInput::character('t')),
            (
                240,
                KeyInput::Key {
                    key: super::super::keys::Key::Enter,
                    ctrl: false,
                },
            ),
            (500, KeyInput::character('q')),
        ]);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let options = RuntimeOptions {
            tmux_auto_resize: true,
            tmux_pane: Some("%9".to_owned()),
            tmux_agent_pane: None,
            target_log_lines: 5,
            watch_pid: None,
        };
        let mut resizer = TmuxAutoResizer::with_backend(
            "%9",
            MockTmux {
                geo: PaneGeometry {
                    window_id: "@1".to_owned(),
                    window_height: 50,
                    pane_height: 14,
                    window_zoomed: false,
                    window_panes: 2,
                    pane_width: 120,
                    window_width: 120,
                    pane_at_bottom: true,
                    pane_left: 0,
                    pane_top: 36,
                },
                resizes: Vec::new(),
            },
        );
        let params = barless_params();
        let outcome = EventLoop::new(
            EventLoopDeps::<_, _, _, io::Sink, _, _, _, _> {
                terminal: &mut terminal,
                environment: &mut env,
                session: SessionSlot::Waiting(WaitingInfo::new(
                    "claude",
                    Some(SessionPlatform::ClaudeCode),
                    "waiting for claude session...",
                )),
                wait_probe: || Ok(None),
                follow_probe: |_| Ok(None),
                meter: &mut meter,
                parameters: &params,
                options,
                gfx: None,
                resizer: Some(&mut resizer),
                pid_alive: |_| true,
            },
            false,
        )
        .run()
        .expect("event loop");

        assert_eq!(outcome.code, 0);
        // Pressing `b` switched to boxes_only (height < 14) and immediately called resize-pane.
        assert!(
            resizer
                .backend()
                .resizes
                .iter()
                .any(|(pane, h)| pane == "%9" && *h < 14),
            "expected resize to shorter boxes_only height: {:?}",
            resizer.backend().resizes
        );
        let _ = GROW_DEBOUNCE;
    }

    #[test]
    fn is_pid_alive_checks_current_process() {
        assert!(is_pid_alive(std::process::id()));
        assert!(!is_pid_alive(0));
    }

    fn synthetic_session(
        id: &str,
        title: &str,
        prompt: &str,
        base: DateTime<Utc>,
    ) -> (Poller, Observer) {
        let (poller, _) = Poller::start_external("/nonexistent", Duration::from_millis(200));
        let mut observer = Observer::new(
            "/nonexistent",
            crate::observer::STALENESS_INTERVAL,
            crate::observer::DEFAULT_LOG_CAP,
        );
        observer.update(crate::reader::Round {
            events: vec![
                monitor_domain::Event::SessionStart {
                    timestamp: base,
                    session: monitor_domain::SessionId::new(id),
                    directory: Some("/tmp/project".to_owned()),
                    git_branch: None,
                    version: None,
                    platform: Some(SessionPlatform::ClaudeCode),
                },
                monitor_domain::Event::SessionTitle {
                    session: monitor_domain::SessionId::new(id),
                    title: title.to_owned(),
                    explicit: true,
                },
                monitor_domain::Event::UserPrompt {
                    timestamp: base,
                    summary: prompt.to_owned(),
                },
                monitor_domain::Event::TurnEnd { timestamp: base },
            ],
            ..crate::reader::Round::default()
        });
        (poller, observer)
    }

    fn type_console_command(events: &mut Vec<(u64, KeyInput)>, start_ms: u64, command: &str) {
        events.push((start_ms, KeyInput::character('/')));
        let mut t = start_ms + 10;
        for c in command.chars() {
            events.push((t, KeyInput::character(c)));
            t += 10;
        }
        events.push((
            t,
            KeyInput::Key {
                key: super::super::keys::Key::Enter,
                ctrl: false,
            },
        ));
    }

    #[test]
    fn live_hot_swap_updates_screen_and_preserves_view_mode() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let base = DateTime::from_timestamp(1_800_000_000, 0).expect("valid ts");
        let (mut poller, mut observer) =
            synthetic_session("sess-a", "alpha-session", "alpha prompt", base);
        let mut env = ScriptEnv::new(vec![
            // Toggle boxes_only (`b`) before hot-swap to verify view mode is preserved across swaps.
            (200, KeyInput::character('b')),
            (1_500, KeyInput::character('q')),
        ]);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let mut swapped = false;
        let mut saw_idle = Vec::new();

        let outcome = run_with_options_and_follow::<_, _, _, io::Sink, _>(
            &mut terminal,
            &mut env,
            &mut poller,
            &mut observer,
            &mut meter,
            &barless_params(),
            &RuntimeOptions::default(),
            None,
            true,
            |is_idle| {
                saw_idle.push(is_idle);
                if !swapped {
                    swapped = true;
                    Ok(Some(synthetic_session(
                        "sess-b",
                        "beta-session",
                        "beta prompt",
                        base,
                    )))
                } else {
                    Ok(None)
                }
            },
        )
        .expect("run_with_options_and_follow");

        assert_eq!(outcome.code, 0);
        assert!(swapped, "expected follow_probe to trigger hot-swap");
        assert_eq!(saw_idle, vec![true]);
        assert_eq!(observer.session_title(), Some("beta-session"));

        let screen = buffer_text(&terminal);
        assert!(
            screen.contains("beta-session"),
            "expected new session title on screen:\n{screen}"
        );
        assert!(
            !screen.contains("alpha-session"),
            "old session title should be replaced:\n{screen}"
        );
        // `boxes_only` was enabled before the swap, so the log area and its divider stay hidden.
        assert!(
            !screen.contains('┈'),
            "boxes_only view should be preserved across hot-swap:\n{screen}"
        );
        assert!(
            !screen.contains("beta prompt"),
            "boxes_only should keep logs hidden after hot-swap:\n{screen}"
        );
    }

    #[test]
    fn live_hot_swap_resets_paused_log_scroll_and_switches_multiple_times() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let base = DateTime::from_timestamp(1_800_000_000, 0).expect("valid ts");
        let (mut poller, mut observer) =
            synthetic_session("sess-a", "session-a", "first prompt A", base);
        let mut env = ScriptEnv::new(vec![
            // Pause log scroll in session A; hot-swap should resume scrolling for B and C.
            (200, KeyInput::character('p')),
            (2_500, KeyInput::character('q')),
        ]);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let mut swap_count = 0u32;

        let outcome = run_with_options_and_follow::<_, _, _, io::Sink, _>(
            &mut terminal,
            &mut env,
            &mut poller,
            &mut observer,
            &mut meter,
            &barless_params(),
            &RuntimeOptions::default(),
            None,
            true,
            |_is_idle| {
                swap_count += 1;
                match swap_count {
                    1 => Ok(Some(synthetic_session(
                        "sess-b",
                        "session-b",
                        "second prompt B",
                        base + chrono::TimeDelta::seconds(1),
                    ))),
                    2 => Ok(Some(synthetic_session(
                        "sess-c",
                        "session-c",
                        "third prompt C",
                        base + chrono::TimeDelta::seconds(2),
                    ))),
                    _ => Ok(None),
                }
            },
        )
        .expect("run_with_options_and_follow");

        assert_eq!(outcome.code, 0);
        assert_eq!(swap_count, 2, "expected A -> B -> C swaps at 1s and 2s");
        assert_eq!(observer.session_title(), Some("session-c"));

        let screen = buffer_text(&terminal);
        assert!(screen.contains("session-c"), "screen:\n{screen}");
        assert!(
            screen.contains("third prompt C"),
            "expected resumed log of session C on screen:\n{screen}"
        );
        assert!(
            !screen.contains("session-a") && !screen.contains("session-b"),
            "stale session titles should be gone:\n{screen}"
        );
    }

    #[test]
    fn follow_console_command_stops_and_resumes_follow_polling() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let base = DateTime::from_timestamp(1_800_000_000, 0).expect("valid ts");
        let (mut poller, mut observer) =
            synthetic_session("sess-a", "initial-session", "initial prompt", base);

        let mut events = Vec::new();
        // Disable follow before the first 1s probe fires.
        type_console_command(&mut events, 200, "follow off");
        // Re-enable follow after 3s (while off, 0 probes should have occurred).
        type_console_command(&mut events, 3_000, "follow on");
        events.push((3_500, KeyInput::character('q')));

        let mut env = ScriptEnv::new(events);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let mut probe_times = Vec::new();
        let mut swapped = false;

        let outcome = run_with_options_and_follow::<_, _, _, io::Sink, _>(
            &mut terminal,
            &mut env,
            &mut poller,
            &mut observer,
            &mut meter,
            &barless_params(),
            &RuntimeOptions::default(),
            None,
            true,
            |_is_idle| {
                probe_times.push(1);
                if !swapped {
                    swapped = true;
                    Ok(Some(synthetic_session(
                        "sess-b",
                        "resumed-session",
                        "resumed prompt",
                        base,
                    )))
                } else {
                    Ok(None)
                }
            },
        )
        .expect("run_with_options_and_follow");

        assert_eq!(outcome.code, 0);
        assert_eq!(
            probe_times.len(),
            1,
            "should not probe while disabled, then probe once after `/follow on`"
        );
        assert_eq!(observer.session_title(), Some("resumed-session"));
        let screen = buffer_text(&terminal);
        assert!(screen.contains("resumed-session"), "screen:\n{screen}");
    }

    #[test]
    fn waiting_attach_then_live_hot_swap_works_end_to_end() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let base = DateTime::from_timestamp(1_800_000_000, 0).expect("valid ts");
        let mut env = ScriptEnv::new(vec![(2_000, KeyInput::character('q'))]);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let mut wait_probes = 0u32;
        let mut follow_probes = 0u32;

        let outcome = run_waiting_with_follow::<_, _, _, io::Sink, _, _>(
            &mut terminal,
            &mut env,
            WaitingInfo::new(
                "claude",
                Some(SessionPlatform::ClaudeCode),
                "waiting for claude session...",
            ),
            || {
                wait_probes += 1;
                if wait_probes == 2 {
                    Ok(Some(synthetic_session(
                        "sess-a",
                        "attached-a",
                        "prompt A",
                        base,
                    )))
                } else {
                    Ok(None)
                }
            },
            &mut meter,
            &barless_params(),
            &RuntimeOptions::default(),
            None,
            true,
            |_is_idle| {
                follow_probes += 1;
                if follow_probes == 1 {
                    Ok(Some(synthetic_session(
                        "sess-b",
                        "followed-b",
                        "prompt B",
                        base + chrono::TimeDelta::seconds(1),
                    )))
                } else {
                    Ok(None)
                }
            },
        )
        .expect("run_waiting_with_follow");

        assert_eq!(outcome.code, 0);
        assert_eq!(wait_probes, 2, "wait_probe stops once attached to A");
        assert!(follow_probes >= 1, "follow_probe runs after attach");
        let screen = buffer_text(&terminal);
        assert!(
            screen.contains("followed-b"),
            "screen should show hot-swapped session B:\n{screen}"
        );
        assert!(
            !screen.contains("waiting for claude session...") && !screen.contains("attached-a"),
            "waiting text and session A should be replaced:\n{screen}"
        );
    }

    #[test]
    fn follow_probe_error_is_non_fatal_and_retries_next_interval() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let base = DateTime::from_timestamp(1_800_000_000, 0).expect("valid ts");
        let (mut poller, mut observer) =
            synthetic_session("sess-a", "before-err", "before prompt", base);
        let mut env = ScriptEnv::new(vec![(2_500, KeyInput::character('q'))]);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let mut attempts = 0u32;

        let outcome = run_with_options_and_follow::<_, _, _, io::Sink, _>(
            &mut terminal,
            &mut env,
            &mut poller,
            &mut observer,
            &mut meter,
            &barless_params(),
            &RuntimeOptions::default(),
            None,
            true,
            |_is_idle| {
                attempts += 1;
                match attempts {
                    1 => Err(io::Error::other("transient read error")),
                    2 => Ok(Some(synthetic_session(
                        "sess-b",
                        "after-recovery",
                        "recovered prompt",
                        base,
                    ))),
                    _ => Ok(None),
                }
            },
        )
        .expect("transient follow_probe errors must not crash the loop");

        assert_eq!(outcome.code, 0);
        assert_eq!(attempts, 2);
        assert_eq!(observer.session_title(), Some("after-recovery"));
        let screen = buffer_text(&terminal);
        assert!(screen.contains("after-recovery"), "screen:\n{screen}");
    }

    #[test]
    fn follow_probe_receives_false_while_session_is_busy() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let existing_file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let file_mtime = DateTime::<Utc>::from(
            std::fs::metadata(&existing_file)
                .expect("Cargo.toml metadata")
                .modified()
                .expect("Cargo.toml mtime"),
        );
        let (mut poller, _) = Poller::start_external(&existing_file, Duration::from_millis(200));
        let mut observer = Observer::new(
            &existing_file,
            crate::observer::STALENESS_INTERVAL,
            crate::observer::DEFAULT_LOG_CAP,
        );
        // Open turn (UserPrompt without TurnEnd) + recent transcript mtime => busy!
        observer.update(crate::reader::Round {
            events: vec![
                monitor_domain::Event::SessionStart {
                    timestamp: file_mtime,
                    session: monitor_domain::SessionId::new("busy-sess"),
                    directory: Some("/tmp/project".to_owned()),
                    git_branch: None,
                    version: None,
                    platform: Some(SessionPlatform::ClaudeCode),
                },
                monitor_domain::Event::UserPrompt {
                    timestamp: file_mtime,
                    summary: "still working".to_owned(),
                },
            ],
            ..crate::reader::Round::default()
        });

        let mut env = ScriptEnv {
            now: Duration::ZERO,
            base: file_mtime,
            events: VecDeque::from([(Duration::from_millis(1_500), KeyInput::character('q'))]),
        };
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let mut idle_flags = Vec::new();

        let outcome = run_with_options_and_follow::<_, _, _, io::Sink, _>(
            &mut terminal,
            &mut env,
            &mut poller,
            &mut observer,
            &mut meter,
            &barless_params(),
            &RuntimeOptions::default(),
            None,
            true,
            |is_idle| {
                idle_flags.push(is_idle);
                Ok(None)
            },
        )
        .expect("run_with_options_and_follow");

        assert_eq!(outcome.code, 0);
        assert_eq!(idle_flags, vec![false]);
    }

    #[test]
    fn follow_toggle_without_args_flips_state_and_resizer_preserves_manual_override() {
        let mut terminal = Terminal::new(TestBackend::new(120, 14)).expect("terminal");
        let base = DateTime::from_timestamp(1_800_000_000, 0).expect("valid ts");
        let (mut poller, mut observer) = synthetic_session("sess-a", "session-a", "prompt a", base);

        let mut events = Vec::new();
        // Start with follow disabled, then toggle on with bare `/follow`.
        type_console_command(&mut events, 200, "follow");
        events.push((1_500, KeyInput::character('q')));

        let mut env = ScriptEnv::new(events);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let options = RuntimeOptions {
            tmux_auto_resize: true,
            tmux_pane: Some("%9".to_owned()),
            tmux_agent_pane: None,
            target_log_lines: 5,
            watch_pid: None,
        };
        let mut resizer = TmuxAutoResizer::with_backend(
            "%9",
            MockTmux {
                geo: PaneGeometry {
                    window_id: "@1".to_owned(),
                    window_height: 50,
                    pane_height: 14,
                    window_zoomed: false,
                    window_panes: 2,
                    pane_width: 120,
                    window_width: 120,
                    pane_at_bottom: true,
                    pane_left: 0,
                    pane_top: 36,
                },
                resizes: Vec::new(),
            },
        );
        // Simulate a user manual pane resize (pane height changed while outer window stayed 50).
        resizer.backend_mut().geo.pane_height = 18;
        resizer.backend_mut().geo.pane_top = 32;
        resizer.on_sigwinch(Duration::ZERO, 120, 18, 14);
        assert!(
            resizer.is_manual_override(),
            "expected manual_override before hot-swap"
        );

        let params = barless_params();
        let mut swapped = false;
        let outcome = EventLoop::new(
            EventLoopDeps::<_, _, _, io::Sink, _, _, _, _> {
                terminal: &mut terminal,
                environment: &mut env,
                session: SessionSlot::Borrowed {
                    poller: &mut poller,
                    observer: &mut observer,
                },
                wait_probe: || Ok(None),
                follow_probe: |_is_idle: bool| {
                    if !swapped {
                        swapped = true;
                        Ok(Some(synthetic_session(
                            "sess-b",
                            "session-b",
                            "prompt b",
                            base,
                        )))
                    } else {
                        Ok(None)
                    }
                },
                meter: &mut meter,
                parameters: &params,
                options,
                gfx: None,
                resizer: Some(&mut resizer),
                pid_alive: |_| true,
            },
            false,
        )
        .run()
        .expect("event loop");

        assert_eq!(outcome.code, 0);
        assert!(swapped, "bare `/follow` should enable follow polling");
        assert_eq!(observer.session_title(), Some("session-b"));
        assert!(
            resizer.is_manual_override(),
            "manual_override must remain active after hot-swap"
        );
        assert!(
            resizer.backend().resizes.is_empty(),
            "manual_override should prevent automatic resize across hot-swap: {:?}",
            resizer.backend().resizes
        );
    }

    #[test]
    fn session_runner_builder_supports_attached_and_waiting_with_follow() {
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).expect("terminal");
        let base = DateTime::from_timestamp(1_800_000_000, 0).expect("valid ts");
        let (mut poller, mut observer) = synthetic_session("sess-a", "runner-a", "prompt a", base);
        let mut env = ScriptEnv::new(vec![(1_500, KeyInput::character('q'))]);
        let mut meter = Meter::new(|| None, Duration::from_secs(1));
        let params = barless_params();
        let mut swapped = false;

        let outcome = SessionRunner::attached(
            &mut terminal,
            &mut env,
            &mut poller,
            &mut observer,
            &mut meter,
            &params,
        )
        .with_options(RuntimeOptions::default())
        .with_follow(true, |_| {
            if !swapped {
                swapped = true;
                Ok(Some(synthetic_session(
                    "sess-b", "runner-b", "prompt b", base,
                )))
            } else {
                Ok(None)
            }
        })
        .run()
        .expect("SessionRunner::attached");

        assert_eq!(outcome.code, 0);
        assert!(swapped);
        assert_eq!(observer.session_title(), Some("runner-b"));
    }
}
