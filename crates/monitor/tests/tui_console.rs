//! The command console (`/`) and the session color on the screen: what the console
//! decides, what the transcript's `/color` decides, and who wins. Fixture always copied
//! to a temporary directory; nothing touches `~/.claude`.
//!
//! The real routing of the keys (with the console open, `q` is text and Ctrl+C
//! quits) is tested over the loop, in `tui_loop.rs`. Here the pure pieces are put
//! together in the loop's order: console -> override -> `Snapshot` -> `layout` -> `draw`.

mod common;

use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::tui::console::{self, Console, Effect};
use monitor::tui::draw::draw;
use monitor::tui::frame::{Frame, Region};
use monitor::tui::keys::Key;
use monitor::tui::layout::{Snapshot, View, layout};
use monitor::tui::theme::{Role, Theme};
use monitor_domain::SessionColor;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use std::time::Duration;

const WIDTH: u16 = 140;
const HEIGHT: u16 = 30;
/// The RGB values of `theme::rgb_of_session_color` (Claude Code's).
const PINK: Color = Color::Rgb(0xC4, 0x66, 0x86);
const GREEN: Color = Color::Rgb(0x16, 0xA3, 0x4A);
/// Outline color of the default theme (named, from the terminal's palette).
const THEME_BORDER: Color = Color::Green;

/// `agent-color` line, as `/color` writes it in the observed session's transcript.
fn color_line(name: &str) -> String {
    format!("{{\"type\":\"agent-color\",\"agentColor\":\"{name}\",\"sessionId\":\"{SESSION}\"}}\n")
}

/// Snapshot of `session_basic`, with the color the transcript's `/color` chose
/// (`None` = the transcript says nothing about color).
fn session(transcript_color: Option<&str>) -> (TempDir, Snapshot) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    if let Some(name) = transcript_color {
        append(&transcript, &color_line(name));
    }
    let (_, observer) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer");
    let i = Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
    (tmp, i)
}

/// Types `line` into an open console and presses Enter, as the loop does.
fn run_line(line: &str) -> (Console, Effect) {
    let mut console = Console::open();
    for c in line.chars() {
        (console, _) = console::step(console, Key::Char(c), false);
    }
    console::step(console, Key::Enter, false)
}

/// Override after the command, kept the way the loop keeps it: `SetColor` writes
/// (including `None`, which goes back to following the transcript) and anything else
/// leaves what was there.
fn after(line: &str, previous: Option<SessionColor>) -> (Console, Option<SessionColor>) {
    let (console, effect) = run_line(line);
    match effect {
        Effect::SetColor(chosen) => (console, chosen),
        _ => (console, previous),
    }
}

fn frame_of(i: &Snapshot, override_: Option<SessionColor>, console: Console) -> Frame {
    let i = i
        .clone()
        .with_color_override(override_)
        .with_console(console);
    layout(&i, WIDTH, HEIGHT)
}

fn drawn(q: &Frame) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(q.width, q.height)).expect("test terminal");
    terminal.draw(|f| draw(f, q)).expect("draw");
    terminal.backend().buffer().clone()
}

/// The single color of the `Role::Border` strokes on line `y` of the frame.
fn border_color_at(q: &Frame, y: u16) -> Color {
    let colors: Vec<Color> = q
        .all_highlights()
        .filter(|d| d.role == Role::Border && d.y == y)
        .map(|d| d.color)
        .collect();
    assert!(!colors.is_empty(), "no outline stroke on line {y}");
    assert!(
        colors.iter().all(|c| *c == colors[0]),
        "line {y} with more than one outline color: {colors:?}"
    );
    colors[0]
}

/// Color of the outer outline (first line of the frame).
fn outline(q: &Frame) -> Color {
    border_color_at(q, 0)
}

/// Color of the log's dotted ruler (first line of the log region).
fn ruler(q: &Frame) -> Color {
    let log = q.block(Region::Log).expect("log region");
    assert!(
        log.lines.first().is_some_and(|l| l.starts_with('┈')),
        "the first line of the log is the ruler: {:?}",
        log.lines.first()
    );
    border_color_at(q, log.area.y)
}

fn footer(q: &Frame) -> String {
    q.text(Region::Footer)
}

// ------------------------------------------------- the color on the drawn frame

#[test]
fn color_pink_paints_the_outer_outline_and_the_log_ruler() {
    let (_tmp, i) = session(None);
    let before = frame_of(&i, None, Console::Closed);
    assert_eq!(
        outline(&before),
        THEME_BORDER,
        "theme color before the command"
    );
    assert_eq!(ruler(&before), THEME_BORDER);

    let (console, chosen) = after("color pink", None);
    assert_eq!(console, Console::Closed, "the command closes the console");
    let after_frame = frame_of(&i, chosen, Console::Closed);
    assert_eq!(outline(&after_frame), PINK);
    assert_eq!(
        ruler(&after_frame),
        PINK,
        "the ruler goes with the outline: no green ruler inside a pink outline"
    );
    // And on the screen, not only in the frame: the top stroke of the outline and the
    // whole ruler line come out pink (the ruler line ends at the outline's sides).
    let screen = drawn(&after_frame);
    let ruler_y = after_frame.block(Region::Log).expect("log").area.y;
    for (name, y) in [("outline", 0), ("ruler", ruler_y)] {
        // The breathing room between the outline and the content is blank and has no
        // color of its own; what carries a stroke on this line comes out pink.
        let strokes: Vec<(String, Color)> = (0..after_frame.width)
            .map(|x| (screen[(x, y)].symbol().to_owned(), screen[(x, y)].fg))
            .filter(|(symbol, _)| symbol.trim() != "")
            .collect();
        assert!(strokes.len() > 2, "{name} with no stroke: {strokes:?}");
        assert!(
            strokes.iter().all(|(_, c)| *c == PINK),
            "{name} drawn in {strokes:?}"
        );
    }
}

#[test]
fn color_default_goes_back_to_the_theme_without_being_the_absence_of_a_choice() {
    let (_tmp, i) = session(None);
    let (_, chosen) = after("color default", Some(SessionColor::Pink));
    assert_eq!(
        chosen,
        Some(SessionColor::Default),
        "`default` is a choice, not the absence of one"
    );
    let q = frame_of(&i, chosen, Console::Closed);
    assert_eq!(outline(&q), THEME_BORDER);
    assert_eq!(ruler(&q), THEME_BORDER);
}

#[test]
fn the_console_overrides_the_transcript_and_auto_gives_it_back() {
    let (_tmp, i) = session(Some("green"));
    let transcript = frame_of(&i, None, Console::Closed);
    assert_eq!(
        outline(&transcript),
        GREEN,
        "the transcript's /color decides"
    );

    let (_, chosen) = after("color pink", None);
    let overridden = frame_of(&i, chosen.clone(), Console::Closed);
    assert_eq!(outline(&overridden), PINK, "the console overrides");
    assert_eq!(ruler(&overridden), PINK);

    let (_, chosen) = after("color auto", chosen);
    assert_eq!(chosen, None, "`auto` undoes the override");
    let back = frame_of(&i, chosen, Console::Closed);
    assert_eq!(outline(&back), GREEN, "back to following the transcript");
}

#[test]
fn a_refused_name_keeps_the_console_open_and_does_not_change_the_color() {
    let (_tmp, i) = session(Some("green"));
    let (console, chosen) = after("color chartreuse", None);
    assert!(console.is_open(), "the console stays open: {console:?}");
    assert_eq!(chosen, None, "nothing was chosen");
    let q = frame_of(&i, chosen, console);
    assert_eq!(outline(&q), GREEN, "the color on the screen did not change");
    let line = footer(&q).lines().last().expect("footer line").to_owned();
    assert!(
        line.contains("unknown color: chartreuse"),
        "the refused name is on the screen: {line}"
    );
}

// ------------------------------------------------- the console's line

#[test]
fn the_console_line_replaces_the_status_bar_without_changing_the_heights() {
    let (_tmp, i) = session(None);
    let closed = frame_of(&i, None, Console::Closed);
    let mut console = Console::open();
    for c in "color pi".chars() {
        (console, _) = console::step(console, Key::Char(c), false);
    }
    let open = frame_of(&i, None, console);

    let geometry = |q: &Frame| -> Vec<(Region, u16, u16)> {
        q.blocks
            .iter()
            .map(|b| (b.region, b.area.y, b.area.height))
            .collect()
    };
    assert_eq!(
        geometry(&open),
        geometry(&closed),
        "the console takes the bar's line and does not move a region"
    );
    assert_eq!(open.height, closed.height);
    assert_eq!(
        open.bands, closed.bands,
        "the bar's band stays where it was"
    );

    let bar = footer(&closed).lines().last().expect("bar").to_owned();
    let line = footer(&open).lines().last().expect("console").to_owned();
    assert!(bar.contains("tokens "), "the bar states the tokens: {bar}");
    assert!(
        line.starts_with("/color pi▌"),
        "the console shows what was typed and the cursor: {line}"
    );
    assert!(
        !line.contains("tokens "),
        "the bar gave up its line: {line}"
    );
    // The lines above the bar (warning and failure) are not the console's business.
    assert_eq!(
        footer(&open).lines().count(),
        footer(&closed).lines().count()
    );
}

#[test]
fn the_message_is_dim_and_is_the_first_to_give_way_in_the_cut() {
    let (_tmp, i) = session(None);
    let (console, _) = run_line("color");
    let q = frame_of(&i, None, console.clone());
    let line = footer(&q).lines().last().expect("console").to_owned();
    assert!(line.starts_with("/color▌  usage: color <"), "{line}");
    for name in SessionColor::NAMES {
        assert!(line.contains(name), "{line} omits {name}");
    }
    let dim = q
        .all_highlights()
        .any(|d| d.role == Role::Dim && d.y + 1 == q.height - 1);
    assert!(dim, "the message is painted with Role::Dim");

    // Narrow: the message gives way before what the user typed.
    let i = i.with_console(console);
    let narrow = layout(&i, 20, HEIGHT);
    let tight = narrow
        .text(Region::Footer)
        .lines()
        .last()
        .expect("console")
        .to_owned();
    assert!(tight.starts_with("/color▌"), "the typing survives: {tight}");
    assert!(
        !tight.contains("cyan"),
        "the message gave way before the typing: {tight}"
    );
}

// ------------------------------------------------- the color in text (finding 16)

#[test]
fn the_status_bar_states_the_color_only_when_there_is_one_in_effect() {
    let (_tmp, without) = session(None);
    let bar = footer(&frame_of(&without, None, Console::Closed));
    assert!(
        !bar.contains(" color "),
        "without a color in effect the field does not show up: {bar}"
    );

    let cases = [
        (Some(SessionColor::Pink), "│ color pink", true),
        (
            Some(SessionColor::Default),
            "│ color default (theme)",
            false,
        ),
        (
            Some(SessionColor::Unknown("chartreuse".into())),
            "│ color chartreuse (theme)",
            false,
        ),
    ];
    for (chosen, expected, painted) in cases {
        let q = frame_of(&without, chosen.clone(), Console::Closed);
        let bar = footer(&q);
        assert!(bar.contains(expected), "{chosen:?}: {bar}");
        assert_eq!(
            outline(&q) != THEME_BORDER,
            painted,
            "{chosen:?}: what the bar says and what the outline paints agree"
        );
    }

    // The transcript's color also states itself, with no console involved.
    let (_tmp, green) = session(Some("green"));
    assert!(
        footer(&frame_of(&green, None, Console::Closed)).contains("│ color green"),
        "the transcript's color is in the bar"
    );
}
