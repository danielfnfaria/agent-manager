//! Terminal guard (alternate screen, raw mode, cursor, mouse capture) and
//! `panic hook` (D9, 13.3).
//!
//! Exiting without restoring leaves the user's terminal broken (no echo, no
//! cursor, stuck in the alternate screen, or spitting out an escape on every mouse
//! movement if the capture leaks), which is worse than any panel failure. Mouse
//! capture is turned on at entry and turned off in the same restore sequence
//! (the first thing in it), so it holds on all the paths below, not one more. That is why restoration holds on the handled paths: normal exit
//! (`Drop` of the [`Guard`]), propagated error (the same `Drop`), panic (the `panic
//! hook` restores **before** the message is printed, so it lands on the
//! normal terminal) and termination signals (`SIGINT`, `SIGTERM`, `SIGHUP`, which
//! the loop sees as a requested exit; `Ctrl+C` in raw mode already arrives as a key).
//! `SIGTSTP` and `SIGQUIT` sent from outside (`kill`) are **not** handled: with
//! raw mode `ISIG` is off and the keyboard does not generate them, so the risk is
//! residual, but the terminal can be left broken if someone sends them.
//!
//! The writer is injectable for the in-process test; the real terminal is
//! `stdout`, and only it turns on raw mode.

#[cfg(unix)]
use super::divider::Gesture;
use super::event_loop::Environment;
use super::keys::{Input, Key};
use chrono::{DateTime, Utc};
#[cfg(not(unix))]
use crossterm::event;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
#[cfg(unix)]
use std::collections::VecDeque;
use std::io::{self, Stdout, Write};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};

/// Turns mouse capture on: identical to `crossterm::event::EnableMouseCapture`'s
/// (a test checks), written by hand so the guard has a single sequence to emit.
pub const MOUSE_CAPTURE_ON_SEQUENCE: &str =
    "\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1015h\x1b[?1006h";

/// Turns mouse capture off: the inverse of the previous one, in reverse order (identical
/// to `DisableMouseCapture`'s).
pub const MOUSE_CAPTURE_OFF_SEQUENCE: &str =
    "\x1b[?1006l\x1b[?1015l\x1b[?1003l\x1b[?1002l\x1b[?1000l";

/// Alternate screen on, cursor hidden and mouse capture on.
pub const ENTER_SEQUENCE: &str = concat!(
    "\x1b[?1049h\x1b[?25l",
    "\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1015h\x1b[?1006h"
);

/// Mouse capture off, style reset, cursor back and normal screen.
/// The turn-off comes first: no active capture is ever left behind with the screen already normal.
pub const RESTORE_SEQUENCE: &str = concat!(
    "\x1b[?1006l\x1b[?1015l\x1b[?1003l\x1b[?1002l\x1b[?1000l",
    "\x1b[0m\x1b[?25h\x1b[?1049l"
);

pub fn write_restore(writer: &mut impl Write) -> io::Result<()> {
    writer.write_all(RESTORE_SEQUENCE.as_bytes())?;
    writer.flush()
}

/// The real terminal is in panel mode (alternate screen and raw) and has not been
/// restored yet. It is what the `panic hook` consults: it does not have the guard at hand.
static PANEL_ACTIVE: AtomicBool = AtomicBool::new(false);
/// True once Kitty Graphics Protocol images/placements have been emitted on the
/// real terminal so panic/signal cleanup deletes them before leaving alt-screen.
static KITTY_GFX_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Marks that Kitty Graphics Protocol images/placements have been emitted.
pub fn mark_kitty_gfx_active() {
    KITTY_GFX_ACTIVE.store(true, Ordering::SeqCst);
}

/// Clears the Kitty Graphics Protocol active flag after explicit cleanup.
pub fn clear_kitty_gfx_active() {
    KITTY_GFX_ACTIVE.store(false, Ordering::SeqCst);
}

/// Restores the **real** terminal if the panel took it; idempotent. Errors are
/// swallowed: here we only try our best, in a panic context.
pub fn restore_real_terminal() {
    if PANEL_ACTIVE.swap(false, Ordering::SeqCst) {
        let mut out = io::stdout();
        if KITTY_GFX_ACTIVE.swap(false, Ordering::SeqCst) {
            let _ = out.write_all(b"\x1b_Ga=d,d=A,q=2\x1b\\");
        }
        let _ = write_restore(&mut out);
        let _ = disable_raw_mode();
    }
}

/// Owner of the terminal's global state: enters in the constructor, restores in `Drop`.
pub struct Guard<W: Write> {
    writer: W,
    /// Controls raw mode (the real terminal only).
    raw: bool,
    /// Real terminal: restoration goes through the global flag.
    real: bool,
    active: bool,
}

impl<W: Write> Guard<W> {
    /// Guard with an injected writer, with no raw mode and no global state: it serves the
    /// in-process test.
    pub fn with_writer(mut writer: W) -> io::Result<Self> {
        writer.write_all(ENTER_SEQUENCE.as_bytes())?;
        writer.flush()?;
        Ok(Self {
            writer,
            raw: false,
            real: false,
            active: true,
        })
    }

    /// Restores now (idempotent): it is what `Drop` calls.
    pub fn restore(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if self.real {
            restore_real_terminal();
            return;
        }
        let _ = write_restore(&mut self.writer);
        if self.raw {
            let _ = disable_raw_mode();
        }
    }
}

impl Guard<Stdout> {
    /// Takes the real terminal: raw mode, alternate screen, cursor hidden.
    pub fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        PANEL_ACTIVE.store(true, Ordering::SeqCst);
        let mut out = io::stdout();
        let input = out
            .write_all(ENTER_SEQUENCE.as_bytes())
            .and_then(|()| out.flush());
        let guard = Self {
            writer: out,
            raw: true,
            real: true,
            active: true,
        };
        // With the guard already built, a failure here also restores (in `Drop`).
        input?;
        Ok(guard)
    }
}

impl<W: Write> Drop for Guard<W> {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Installs a `panic hook` that calls `restorer` and only then `message`
/// (by default, the previous hook, which prints the message and the backtrace).
/// Both are parameters so the test can observe the order.
pub fn install_hook_with<R, M>(restorer: R, message: M)
where
    R: Fn() + Send + Sync + 'static,
    M: Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync + 'static,
{
    std::panic::set_hook(Box::new(move |info| {
        restorer();
        message(info);
    }));
}

/// The production hook: restores the real terminal and then lets the previous hook
/// print the message.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    install_hook_with(restore_real_terminal, move |info| previous(info));
}

// ---------------------------------------------------------------- signals

static SIGNAL_RECEIVED: AtomicI32 = AtomicI32::new(0);
#[cfg(unix)]
static RESIZE_RECEIVED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(signal: libc::c_int) {
    // Only an atomic store: it is what a signal handler can safely do.
    SIGNAL_RECEIVED.store(signal, Ordering::SeqCst);
}

#[cfg(unix)]
extern "C" fn on_sigwinch(_signal: libc::c_int) {
    // Only an atomic store: it is what a signal handler can safely do.
    RESIZE_RECEIVED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_handler(signal: libc::c_int, handler: extern "C" fn(libc::c_int)) {
    // SAFETY: `handler` is `extern "C"` and async-signal-safe; `sigaction` is zero-initialized
    // with an empty mask and `sa_flags = 0` (no `SA_RESTART`) so `poll(2)` wakes up
    // immediately with `EINTR` instead of waiting out the timeout.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler as *const () as usize;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = 0;
        libc::sigaction(signal, &action, std::ptr::null_mut());
    }
}

/// Termination signals become a flag that the loop reads every cycle; this way the
/// exit goes through the guard's `Drop` instead of killing the process midway.
pub fn install_signal_handlers() {
    #[cfg(unix)]
    {
        RESIZE_RECEIVED.store(false, Ordering::SeqCst);
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            install_handler(signal, on_signal);
        }
        install_handler(libc::SIGWINCH, on_sigwinch);
    }
    #[cfg(not(unix))]
    {
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: `on_signal` is `extern "C"` and async-signal-safe.
            unsafe {
                libc::signal(signal, on_signal as *const () as libc::sighandler_t);
            }
        }
    }
}

// ---------------------------------------------------------------- real environment

/// Translates a `crossterm` event; whatever the panel does not use becomes `None`.
pub fn translate(event: Event) -> Option<Input> {
    match event {
        Event::Key(k) if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
            let key = match k.code {
                KeyCode::Char(c) => Key::Char(c),
                KeyCode::Esc => Key::Esc,
                // The console reads these two; outside it they are keys with no shortcut.
                KeyCode::Enter => Key::Enter,
                KeyCode::Backspace => Key::Backspace,
                _ => Key::Other,
            };
            Some(Input::Key {
                key,
                ctrl: k.modifiers.contains(KeyModifiers::CONTROL),
            })
        }
        Event::Resize(width, height) => Some(Input::Resized { width, height }),
        // Mouse capture is turned on by the guard; the gesture on the divider
        // comes in through here. Without this arm the event would be discarded and the
        // divider would only respond to the keyboard.
        Event::Mouse(m) => super::event_loop::translate_mouse(m),
        _ => None,
    }
}

/// Maximum time to wait for continuation bytes after a lone `0x1b` before treating
/// it as a standalone `Esc` keypress.
#[cfg(unix)]
const ESC_DISAMBIGUATION_TIMEOUT: Duration = Duration::from_millis(25);

/// Safety cap for malformed/unterminated escape sequences so untrusted bytes cannot
/// grow the input buffer without bound.
#[cfg(unix)]
const MAX_ESCAPE_SEQ_BYTES: usize = 4096;

/// Incremental ANSI/UTF-8 terminal byte-stream parser for Unix raw mode.
///
/// Replaces `crossterm`'s `mio` reader on Unix because `crossterm 0.29`'s
/// `UnixInternalEventSource::try_read` loops forever at 100% CPU when `read()`
/// returns `Ok(0)` (EOF) or `EIO` after the PTY/terminal disconnects — even blocking
/// termination signals (`SIGHUP`/`SIGTERM`/`SIGINT`).
#[cfg(unix)]
#[derive(Debug, Default)]
struct ByteParser {
    buf: Vec<u8>,
    events: VecDeque<Input>,
}

#[cfg(unix)]
impl ByteParser {
    fn feed(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        self.parse_available();
    }

    fn next_event(&mut self) -> Option<Input> {
        self.events.pop_front()
    }

    fn has_pending_esc(&self) -> bool {
        self.buf.as_slice() == [0x1b]
    }

    /// Emits a buffered standalone `Esc` once no continuation bytes arrived in time.
    fn flush_pending_esc(&mut self) -> Option<Input> {
        if self.buf.as_slice() == [0x1b] {
            self.buf.clear();
            return Some(Input::esc());
        }
        None
    }

    fn parse_available(&mut self) {
        let mut idx = 0;
        while idx < self.buf.len() {
            let slice = &self.buf[idx..];
            match parse_one(slice) {
                ParseStep::Consumed(consumed, maybe_input) => {
                    idx += consumed;
                    if let Some(input) = maybe_input {
                        self.events.push_back(input);
                    }
                }
                ParseStep::Incomplete => break,
            }
        }
        if idx > 0 {
            self.buf.drain(..idx);
        }
    }
}

#[cfg(unix)]
enum ParseStep {
    Consumed(usize, Option<Input>),
    Incomplete,
}

#[cfg(unix)]
fn parse_one(buf: &[u8]) -> ParseStep {
    let b = buf[0];
    match b {
        0x1b => parse_escape(buf),
        0x03 => ParseStep::Consumed(
            1,
            Some(Input::Key {
                key: Key::Char('c'),
                ctrl: true,
            }),
        ),
        0x08 | 0x7f => ParseStep::Consumed(
            1,
            Some(Input::Key {
                key: Key::Backspace,
                ctrl: false,
            }),
        ),
        0x0d | 0x0a => ParseStep::Consumed(
            1,
            Some(Input::Key {
                key: Key::Enter,
                ctrl: false,
            }),
        ),
        0x09 => ParseStep::Consumed(
            1,
            Some(Input::Key {
                key: Key::Other,
                ctrl: false,
            }),
        ),
        0x01..=0x1a => ParseStep::Consumed(
            1,
            Some(Input::Key {
                key: Key::Char((b - 1 + b'a') as char),
                ctrl: true,
            }),
        ),
        0x00 | 0x1c..=0x1f => ParseStep::Consumed(1, None),
        0x20..=0x7e => ParseStep::Consumed(
            1,
            Some(Input::Key {
                key: Key::Char(b as char),
                ctrl: false,
            }),
        ),
        _ => parse_utf8(buf),
    }
}

#[cfg(unix)]
fn parse_utf8(buf: &[u8]) -> ParseStep {
    let expected = match buf[0] {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => return ParseStep::Consumed(1, None),
    };
    if buf.len() < expected {
        return ParseStep::Incomplete;
    }
    match std::str::from_utf8(&buf[..expected]) {
        Ok(s) => {
            let input = s.chars().next().map(|c| Input::Key {
                key: Key::Char(c),
                ctrl: false,
            });
            ParseStep::Consumed(expected, input)
        }
        Err(_) => ParseStep::Consumed(1, None),
    }
}

#[cfg(unix)]
fn parse_escape(buf: &[u8]) -> ParseStep {
    if buf.len() == 1 {
        return ParseStep::Incomplete;
    }
    match buf[1] {
        0x1b => ParseStep::Consumed(1, Some(Input::esc())),
        b'[' => parse_csi(buf),
        b'O' => {
            if buf.len() < 3 {
                ParseStep::Incomplete
            } else {
                ParseStep::Consumed(3, None)
            }
        }
        // OSC (`]`), APC (`_`, e.g. Kitty graphics responses), DCS (`P`), PM (`^`), SOS (`X`).
        b']' | b'_' | b'P' | b'^' | b'X' => parse_string_escape(buf),
        // Alt+key: panel has no Alt shortcuts, consume both bytes.
        _ => ParseStep::Consumed(2, None),
    }
}

#[cfg(unix)]
fn parse_string_escape(buf: &[u8]) -> ParseStep {
    let mut i = 2;
    while i < buf.len() {
        if buf[i] == 0x07 {
            return ParseStep::Consumed(i + 1, None);
        }
        if buf[i] == 0x1b {
            if i + 1 >= buf.len() {
                return ParseStep::Incomplete;
            }
            if buf[i + 1] == b'\\' {
                return ParseStep::Consumed(i + 2, None);
            }
        }
        i += 1;
        if i >= MAX_ESCAPE_SEQ_BYTES {
            return ParseStep::Consumed(i, None);
        }
    }
    ParseStep::Incomplete
}

#[cfg(unix)]
fn parse_csi(buf: &[u8]) -> ParseStep {
    if buf.len() < 3 {
        return ParseStep::Incomplete;
    }
    // Legacy X10/normal mouse: `ESC [ M <cb> <cx> <cy>`.
    if buf[2] == b'M' {
        if buf.len() < 6 {
            return ParseStep::Incomplete;
        }
        return ParseStep::Consumed(6, parse_x10_mouse(buf[3], buf[5]));
    }

    let mut i = 2;
    while i < buf.len() {
        let b = buf[i];
        if (0x40..=0x7e).contains(&b) {
            let params = &buf[2..i];
            let input = match b {
                b'M' | b'm' => parse_csi_mouse(params, b == b'm'),
                b'u' => parse_csi_u_key(params),
                _ => None,
            };
            return ParseStep::Consumed(i + 1, input);
        }
        if !(0x20..=0x3f).contains(&b) {
            // Unexpected byte inside CSI: drop up to here.
            return ParseStep::Consumed(i + 1, None);
        }
        i += 1;
        if i >= 64 {
            return ParseStep::Consumed(i, None);
        }
    }
    ParseStep::Incomplete
}

#[cfg(unix)]
fn parse_csi_mouse(params: &[u8], released_terminator: bool) -> Option<Input> {
    if let Some(sgr) = params.strip_prefix(b"<") {
        let text = std::str::from_utf8(sgr).ok()?;
        let mut parts = text.split(';');
        let cb: u16 = parts.next()?.parse().ok()?;
        let _cx: u16 = parts.next()?.parse().ok()?;
        let cy: u16 = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        return mouse_from_code(cb, cy.saturating_sub(1), released_terminator, true);
    }

    // URXVT mouse (`?1015h`): `ESC [ Cb ; Cx ; Cy M`.
    if !released_terminator {
        let text = std::str::from_utf8(params).ok()?;
        let mut parts = text.split(';');
        let cb_raw: u16 = parts.next()?.parse().ok()?;
        let _cx: u16 = parts.next()?.parse().ok()?;
        let cy: u16 = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        return mouse_from_code(
            cb_raw.saturating_sub(32),
            cy.saturating_sub(1),
            false,
            false,
        );
    }

    None
}

#[cfg(unix)]
fn parse_x10_mouse(cb_raw: u8, cy_raw: u8) -> Option<Input> {
    mouse_from_code(
        u16::from(cb_raw.saturating_sub(32)),
        u16::from(cy_raw.saturating_sub(33)),
        false,
        false,
    )
}

#[cfg(unix)]
fn mouse_from_code(cb: u16, line: u16, released_terminator: bool, is_sgr: bool) -> Option<Input> {
    // Ignore scroll wheel (bit 6 = 64) and extra buttons (bit 7 = 128).
    if cb & 0b1100_0000 != 0 {
        return None;
    }
    let button = cb & 0b11;
    let is_motion = (cb & 32) != 0;
    let gesture = match (button, is_motion, released_terminator, is_sgr) {
        (0, _, true, true) => Gesture::Released,
        (0, true, false, _) => Gesture::Dragged,
        (0, false, false, _) => Gesture::Pressed,
        // Legacy X10/URXVT encodes release of any button as button code 3 without motion.
        (3, false, false, false) => Gesture::Released,
        _ => return None,
    };
    Some(Input::Mouse { gesture, line })
}

#[cfg(unix)]
fn parse_csi_u_key(params: &[u8]) -> Option<Input> {
    let text = std::str::from_utf8(params).ok()?;
    let mut parts = text.split(';');
    let code_part = parts.next()?.split(':').next()?;
    let code: u32 = code_part.parse().ok()?;

    let mut ctrl = false;
    let mut alt = false;
    if let Some(mod_part) = parts.next() {
        let mut sub = mod_part.split(':');
        if let Some(m_str) = sub.next() {
            if !m_str.is_empty() {
                if let Ok(m) = m_str.parse::<u32>() {
                    let bits = m.saturating_sub(1);
                    alt = (bits & 2) != 0;
                    ctrl = (bits & 4) != 0;
                }
            }
        }
        // Kitty event types: 1 = Press, 2 = Repeat, 3 = Release.
        if sub.next() == Some("3") {
            return None;
        }
    }
    if alt {
        return None;
    }
    let key = match code {
        27 => Key::Esc,
        13 => Key::Enter,
        8 | 127 => Key::Backspace,
        _ => Key::Char(char::from_u32(code)?),
    };
    Some(Input::Key { key, ctrl })
}

#[cfg(unix)]
fn terminal_size() -> io::Result<(u16, u16)> {
    // SAFETY: `TIOCGWINSZ` writes a `libc::winsize` struct for `STDOUT_FILENO`.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0
            && ws.ws_col > 0
            && ws.ws_row > 0
        {
            return Ok((ws.ws_col, ws.ws_row));
        }
    }
    crossterm::terminal::size()
}

#[cfg(unix)]
fn poll_timeout_ms(wait_for: Duration) -> libc::c_int {
    if wait_for.is_zero() {
        return 0;
    }
    // Round sub-millisecond remainders up to 1 ms so `poll(2)` does not return early
    // and spin for the remaining microseconds.
    let ms = wait_for.as_millis();
    let rounded = if wait_for.subsec_nanos() % 1_000_000 != 0 {
        ms.saturating_add(1)
    } else {
        ms
    };
    rounded.max(1).min(libc::c_int::MAX as u128) as libc::c_int
}

#[cfg(unix)]
enum PollStdin {
    Ready(libc::c_short),
    Timeout,
    Interrupted,
}

#[cfg(unix)]
enum ReadOutcome {
    Ready(Option<Input>),
    Continue,
}

#[cfg(unix)]
fn has_terminal_hangup(revents: libc::c_short) -> bool {
    revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
}

#[cfg(unix)]
fn take_pending_resize() -> io::Result<Option<Input>> {
    if RESIZE_RECEIVED.swap(false, Ordering::SeqCst) {
        let (width, height) = terminal_size()?;
        return Ok(Some(Input::Resized { width, height }));
    }
    Ok(None)
}

#[cfg(unix)]
fn poll_stdin(timeout_ms: libc::c_int) -> io::Result<PollStdin> {
    let mut pfd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `pfd` is a valid pointer to 1 `pollfd` struct.
    let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    if ready < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(PollStdin::Interrupted);
        }
        return Err(err);
    }
    if ready == 0 {
        return Ok(PollStdin::Timeout);
    }
    Ok(PollStdin::Ready(pfd.revents))
}

/// The loop's environment over the real terminal and the real clock.
pub struct RealEnvironment {
    start: Instant,
    #[cfg(unix)]
    parser: ByteParser,
}

impl RealEnvironment {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            #[cfg(unix)]
            parser: ByteParser::default(),
        }
    }

    #[cfg(unix)]
    fn on_terminal_eof(&self) -> io::Result<Option<Input>> {
        if self.signal().is_some() {
            return Ok(None);
        }
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "terminal input closed",
        ))
    }

    #[cfg(unix)]
    fn read_stdin_input(
        &mut self,
        revents: libc::c_short,
        limit: Duration,
        deadline: Instant,
    ) -> io::Result<ReadOutcome> {
        let mut buf = [0u8; 1024];
        // SAFETY: `buf` is valid writable memory of length `buf.len()`.
        let n = unsafe {
            libc::read(
                libc::STDIN_FILENO,
                buf.as_mut_ptr().cast::<libc::c_void>(),
                buf.len(),
            )
        };
        if n > 0 {
            self.parser.feed(&buf[..n as usize]);
            if let Some(input) = self.parser.next_event() {
                return Ok(ReadOutcome::Ready(Some(input)));
            }
            if limit.is_zero() {
                return Ok(ReadOutcome::Ready(self.parser.flush_pending_esc()));
            }
            return Ok(ReadOutcome::Continue);
        }
        if n == 0 {
            return self.on_terminal_eof().map(ReadOutcome::Ready);
        }
        let err = io::Error::last_os_error();
        match err.kind() {
            io::ErrorKind::Interrupted => Ok(ReadOutcome::Continue),
            io::ErrorKind::WouldBlock => {
                if has_terminal_hangup(revents) {
                    return self.on_terminal_eof().map(ReadOutcome::Ready);
                }
                if Instant::now() >= deadline {
                    return Ok(ReadOutcome::Ready(None));
                }
                Ok(ReadOutcome::Continue)
            }
            _ => {
                if self.signal().is_some() {
                    return Ok(ReadOutcome::Ready(None));
                }
                Err(err)
            }
        }
    }
}

impl Default for RealEnvironment {
    fn default() -> Self {
        Self::new()
    }
}

impl Environment for RealEnvironment {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn now_utc(&self) -> DateTime<Utc> {
        crate::observer::now()
    }

    #[cfg(unix)]
    fn wait(&mut self, limit: Duration) -> io::Result<Option<Input>> {
        if self.signal().is_some() {
            return Ok(None);
        }
        if let Some(input) = self.parser.next_event() {
            return Ok(Some(input));
        }
        if let Some(resize) = take_pending_resize()? {
            return Ok(Some(resize));
        }

        let deadline = Instant::now() + limit;
        let mut first_attempt = true;
        loop {
            if self.signal().is_some() {
                return Ok(None);
            }
            if let Some(resize) = take_pending_resize()? {
                return Ok(Some(resize));
            }

            let remaining = deadline.saturating_duration_since(Instant::now());
            if !first_attempt && remaining.is_zero() {
                return Ok(self.parser.flush_pending_esc());
            }
            first_attempt = false;

            let wait_for = if self.parser.has_pending_esc() {
                remaining.min(ESC_DISAMBIGUATION_TIMEOUT)
            } else {
                remaining
            };
            let revents = match poll_stdin(poll_timeout_ms(wait_for))? {
                PollStdin::Interrupted => continue,
                PollStdin::Timeout => {
                    if let Some(input) = self.parser.flush_pending_esc() {
                        return Ok(Some(input));
                    }
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                    continue;
                }
                PollStdin::Ready(revents) => revents,
            };

            if revents & libc::POLLIN != 0 {
                match self.read_stdin_input(revents, limit, deadline)? {
                    ReadOutcome::Ready(input) => return Ok(input),
                    ReadOutcome::Continue => continue,
                }
            }
            if has_terminal_hangup(revents) {
                return self.on_terminal_eof();
            }
        }
    }

    #[cfg(not(unix))]
    fn wait(&mut self, limit: Duration) -> io::Result<Option<Input>> {
        if event::poll(limit)? {
            Ok(translate(event::read()?))
        } else {
            Ok(None)
        }
    }

    fn signal(&self) -> Option<i32> {
        match SIGNAL_RECEIVED.load(Ordering::SeqCst) {
            0 => None,
            s => Some(s),
        }
    }
}

#[cfg(all(test, unix))]
mod parser_tests {
    use super::*;

    fn drain(p: &mut ByteParser) -> Vec<Input> {
        let mut out = Vec::new();
        while let Some(ev) = p.next_event() {
            out.push(ev);
        }
        out
    }

    #[test]
    fn parses_ascii_ctrl_enter_backspace_and_utf8() {
        let mut p = ByteParser::default();
        p.feed(b"q/\r\n\x7f\x08\x03");
        assert_eq!(
            drain(&mut p),
            vec![
                Input::character('q'),
                Input::character('/'),
                Input::Key {
                    key: Key::Enter,
                    ctrl: false,
                },
                Input::Key {
                    key: Key::Enter,
                    ctrl: false,
                },
                Input::Key {
                    key: Key::Backspace,
                    ctrl: false,
                },
                Input::Key {
                    key: Key::Backspace,
                    ctrl: false,
                },
                Input::ctrl('c'),
            ]
        );

        // Multi-byte UTF-8 split across two reads.
        let bytes = "é".as_bytes();
        p.feed(&bytes[..1]);
        assert_eq!(drain(&mut p), vec![]);
        p.feed(&bytes[1..]);
        assert_eq!(drain(&mut p), vec![Input::character('é')]);
    }

    #[test]
    fn bare_esc_flushes_and_split_csi_does_not_leak_bytes() {
        let mut p = ByteParser::default();
        p.feed(b"\x1b");
        assert!(p.has_pending_esc());
        assert_eq!(p.next_event(), None);
        assert_eq!(p.flush_pending_esc(), Some(Input::esc()));
        assert!(!p.has_pending_esc());

        // Arrow key split across reads must not leak `[` or `A`.
        p.feed(b"\x1b");
        p.feed(b"[A");
        assert_eq!(drain(&mut p), vec![]);
        assert!(!p.has_pending_esc());
    }

    #[test]
    fn parses_sgr_x10_and_urxvt_mouse_and_ignores_hover_and_scroll() {
        let mut p = ByteParser::default();
        p.feed(b"\x1b[<0;12;6M\x1b[<32;12;8M\x1b[<0;12;8m");
        // Hover (35), scroll up (64), right button (2): all ignored.
        p.feed(b"\x1b[<35;12;8M\x1b[<64;12;8M\x1b[<2;12;8M");
        // X10 left press at row 5 (5 + 33 = 38 = '&').
        p.feed(&[0x1b, b'[', b'M', 32, 40, 38]);
        // URXVT left drag at row 7 (cb = 64 -> 64-32 = 32 = left + motion, cy = 8 -> line 7).
        p.feed(b"\x1b[64;10;8M");
        assert_eq!(
            drain(&mut p),
            vec![
                Input::Mouse {
                    gesture: Gesture::Pressed,
                    line: 5,
                },
                Input::Mouse {
                    gesture: Gesture::Dragged,
                    line: 7,
                },
                Input::Mouse {
                    gesture: Gesture::Released,
                    line: 7,
                },
                Input::Mouse {
                    gesture: Gesture::Pressed,
                    line: 5,
                },
                Input::Mouse {
                    gesture: Gesture::Dragged,
                    line: 7,
                },
            ]
        );
    }

    #[test]
    fn parses_csi_u_and_ignores_kitty_apc_responses() {
        let mut p = ByteParser::default();
        p.feed(b"\x1b_Gi=100000;OK\x1b\\");
        p.feed(b"\x1b[27u\x1b[99;5u\x1b[99;5:3u");
        assert_eq!(drain(&mut p), vec![Input::esc(), Input::ctrl('c')]);
    }

    #[test]
    fn poll_timeout_rounds_submillisecond_up() {
        assert_eq!(poll_timeout_ms(Duration::ZERO), 0);
        assert_eq!(poll_timeout_ms(Duration::from_micros(1)), 1);
        assert_eq!(poll_timeout_ms(Duration::from_micros(999)), 1);
        assert_eq!(poll_timeout_ms(Duration::from_millis(200)), 200);
        assert_eq!(poll_timeout_ms(Duration::from_micros(200_100)), 201);
    }
}
