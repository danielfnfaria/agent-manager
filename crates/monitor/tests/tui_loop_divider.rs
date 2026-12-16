//! Divider in the loop (front 3): burst mouse coalesced into one draw per
//! frame (D-e) and the keyboard path (D-d). Virtual clock, `TestBackend`
//! and fixture always copied to a temporary directory.

mod common;

use chrono::{DateTime, Utc};
use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL};
use monitor::tui::cpu_meter::Meter;
use monitor::tui::divider::{Gesture, LIMITS};
use monitor::tui::event_loop::{Environment, Outcome, Parameters, run};
use monitor::tui::keys::Input as Touch;
use monitor::tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(200);
const SCREEN_HEIGHT: u16 = 30;

/// Virtual clock: delivers the script's touches at the scheduled instant; several
/// touches at the same instant form a burst.
struct Virtual {
    now: Duration,
    base: DateTime<Utc>,
    script: VecDeque<(Duration, Touch)>,
}

impl Environment for Virtual {
    fn now(&self) -> Duration {
        self.now
    }

    fn now_utc(&self) -> DateTime<Utc> {
        self.base + self.now
    }

    fn wait(&mut self, limit: Duration) -> io::Result<Option<Touch>> {
        assert!(self.now < Duration::from_secs(60), "the script did not end");
        let deadline = self.now + limit;
        match self.script.front() {
            Some((when, _)) if *when <= deadline => {
                let (when, touch) = self.script.pop_front().expect("there is a touch");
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

fn run_loop(script: Vec<(u64, Touch)>) -> (Outcome, String) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    mtime_ago(&transcript, 9_000);
    run_in(&transcript, script)
}

/// The whole loop over `transcript`: virtual clock, `TestBackend` and the
/// touch script. Returns the output and the last screen drawn.
fn run_in(transcript: &Path, script: Vec<(u64, Touch)>) -> (Outcome, String) {
    let (mut poller, mut observer) =
        Observer::start(transcript, POLL, STALENESS_INTERVAL, DEFAULT_LOG_CAP).expect("observer");
    let mut terminal = Terminal::new(TestBackend::new(140, SCREEN_HEIGHT)).expect("test terminal");
    let mut environment = Virtual {
        now: Duration::ZERO,
        base: monitor::observer::now(),
        script: script
            .into_iter()
            .map(|(ms, t)| (Duration::from_millis(ms), t))
            .collect(),
    };
    let mut meter = Meter::new(|| None, Duration::from_secs(1));
    let output = run(
        &mut terminal,
        &mut environment,
        &mut poller,
        &mut observer,
        &mut meter,
        &Parameters {
            frame_rate: 4,
            theme: Theme::default(),
            config_warnings: Vec::new(),
            initial_view: monitor::tui::layout::View::default(),
        },
    )
    .expect("loop without error");
    let b = terminal.backend().buffer();
    let width = b.area.width as usize;
    let screen = b
        .content()
        .chunks(width)
        .map(|l| l.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    (output, screen)
}

fn mouse(gesture: Gesture, line: u16) -> Touch {
    Touch::Mouse { gesture, line }
}

/// Line of the screen where the divider's ruler is, measured in the opening
/// frame (without any movement).
fn divider_line() -> u16 {
    let (_, screen) = run_loop(vec![(50, Touch::esc())]);
    screen
        .lines()
        .position(|l| l.contains("┈┈┈┈"))
        .expect("the divider's ruler is on the screen") as u16
}

#[test]
fn drag_burst_within_one_frame_draws_at_most_once() {
    let y = divider_line();
    let base = run_loop(vec![(100, Touch::esc())]).0.draws;

    // Presses on the ruler and drags up in 40 events at the SAME instant.
    let mut script = vec![(100, mouse(Gesture::Pressed, y))];
    for k in 0..40u16 {
        script.push((100, mouse(Gesture::Dragged, y.saturating_sub(k + 1))));
    }
    script.push((100, mouse(Gesture::Released, 0)));
    script.push((150, Touch::esc()));
    let (output, _) = run_loop(script);

    assert_eq!(
        output.graph_height,
        Some(LIMITS.min_graph),
        "the drag must take the graph to the minimum"
    );
    let extras = output.draws - base;
    println!("burst of 40 drags: {extras} draw(s) besides the {base} of the opening");
    assert_eq!(extras, 1, "the burst must cost exactly one draw");
}

/// Guard with a control: the same script, changing only the target line of the
/// drag. For the ruler's own line there is no draw at all; one line
/// above there is exactly one. Without the control, a divider that ignored every
/// drag would pass through the negative half.
#[test]
fn drag_that_does_not_change_the_height_does_not_redraw() {
    let y = divider_line();
    let base = run_loop(vec![(100, Touch::esc())]).0.draws;
    let drag_to = |destination: u16| {
        run_loop(vec![
            (100, mouse(Gesture::Pressed, y)),
            (100, mouse(Gesture::Dragged, destination)),
            (100, mouse(Gesture::Released, destination)),
            (150, Touch::esc()),
        ])
        .0
    };
    let still = drag_to(y);
    assert_eq!(
        still.draws, base,
        "drag on the ruler itself: nothing changes"
    );
    let moved = drag_to(y - 1);
    assert_eq!(
        moved.draws - base,
        1,
        "control: one line above must cost one draw"
    );
    assert!(
        moved.graph_height.is_some() && still.graph_height != moved.graph_height,
        "control: only the drag of one line above changes the height"
    );
}

/// Guard with a control: the same drag, changing only where the button went down.
#[test]
fn dragging_outside_the_divider_moves_nothing() {
    let y = divider_line();
    let base = run_loop(vec![(100, Touch::esc())]).0.draws;
    let press_at = |line: u16| {
        run_loop(vec![
            (100, mouse(Gesture::Pressed, line)),
            (100, mouse(Gesture::Dragged, y - 3)),
            (100, mouse(Gesture::Released, y - 3)),
            (150, Touch::esc()),
        ])
        .0
    };
    let outside = press_at(y + 2);
    assert_eq!(outside.graph_height, None, "pressed outside the ruler");
    assert_eq!(outside.draws, base);
    let on_ruler = press_at(y);
    assert!(
        on_ruler.graph_height.is_some(),
        "control: pressing on the ruler, the same drag moves"
    );
    assert_eq!(
        on_ruler.draws - base,
        1,
        "control: the drag that moves costs one draw"
    );
}

#[test]
fn keyboard_moves_the_divider_with_one_draw_per_key() {
    let base = run_loop(vec![(100, Touch::esc())]).0.draws;
    let (output, _) = run_loop(vec![(100, Touch::character('}')), (150, Touch::esc())]);
    assert!(output.graph_height.is_some(), "'}}' must move the divider");
    assert_eq!(output.draws - base, 1);
}

/// The seam between mouse capture and the loop: the `crossterm` event has to
/// come out of `terminal::translate` as a touch. Without the `Event::Mouse` arm
/// capture stays on and the gesture is discarded — the divider would only respond to the
/// keyboard, which is the bug this seam closes.
#[test]
fn terminal_mouse_event_arrives_as_a_touch() {
    use crossterm::event::{Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use monitor::tui::terminal::translate;
    let ev = |kind| {
        Event::Mouse(MouseEvent {
            kind,
            column: 3,
            row: 11,
            modifiers: KeyModifiers::NONE,
        })
    };
    let touch = |gesture| Some(Touch::Mouse { gesture, line: 11 });
    let cases = [
        (
            MouseEventKind::Down(MouseButton::Left),
            touch(Gesture::Pressed),
        ),
        (
            MouseEventKind::Drag(MouseButton::Left),
            touch(Gesture::Dragged),
        ),
        (
            MouseEventKind::Up(MouseButton::Left),
            touch(Gesture::Released),
        ),
        (MouseEventKind::ScrollDown, None),
    ];
    for (kind, expected) in cases {
        assert_eq!(translate(ev(kind)), expected, "{kind:?}");
    }
}

#[test]
fn mouse_translation_only_accepts_the_left_button() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use monitor::tui::event_loop::translate_mouse;
    let ev = |kind| MouseEvent {
        kind,
        column: 9,
        row: 7,
        modifiers: KeyModifiers::NONE,
    };
    let cases = [
        (
            MouseEventKind::Down(MouseButton::Left),
            Some(Gesture::Pressed),
        ),
        (
            MouseEventKind::Drag(MouseButton::Left),
            Some(Gesture::Dragged),
        ),
        (
            MouseEventKind::Up(MouseButton::Left),
            Some(Gesture::Released),
        ),
        (MouseEventKind::Down(MouseButton::Right), None),
        (MouseEventKind::Moved, None),
        (MouseEventKind::ScrollUp, None),
    ];
    for (kind, gesture) in cases {
        let expected = gesture.map(|gesture| Touch::Mouse { gesture, line: 7 });
        assert_eq!(translate_mouse(ev(kind)), expected, "{kind:?}");
    }
}

// --- the end-to-end seam: dragging in the loop changes the screen ---

const DEEP_AGENTS: [&str; 5] = [
    "a0000000000000001",
    "a0000000000000002",
    "a0000000000000003",
    "a0000000000000004",
    "a0000000000000005",
];

/// Session with five active agents: the tree asks for more than the screen gives, so
/// changing the graph height changes what the placer manages to show.
fn deep_scene(tmp: &TempDir) -> PathBuf {
    let transcript = copy_session(tmp, "session_deep");
    for id in DEEP_AGENTS {
        rewrite_meta(&transcript, id, |m| {
            m.as_object_mut().expect("object").remove("finished");
        });
        cool_agent(&transcript, id);
        mtime_ago(&agent_transcript(&transcript, id), 2);
    }
    mtime_ago(&transcript, 2);
    transcript
}

/// Line of the dotted ruler on the screen; `None` when it is not drawn.
fn ruler_at(screen: &str) -> Option<u16> {
    screen
        .lines()
        .position(|l| l.contains("┈┈┈┈"))
        .map(|y| y as u16)
}

/// Lines of the graph region: between the title + legend and the log ruler.
fn graph_on_screen(screen: &str, ruler: u16) -> Vec<String> {
    const GRAPH_Y: usize = 2; // title (1) + legend (1)
    screen
        .lines()
        .take(ruler as usize)
        .skip(GRAPH_Y)
        .map(|l| l.trim_end().to_owned())
        .collect()
}

/// End-to-end proof **through the real loop** (`run`): pressing on the ruler,
/// dragging and releasing must change the frame that goes to the terminal. It is not enough for the
/// chosen height to change in `Output` — without carrying it to the `Snapshot` the loop
/// draws the same screen as before. It demands (i) the ruler on another line and (ii) the
/// tree repositioned by the real placer.
#[test]
fn dragging_the_divider_through_the_loop_changes_the_screen() {
    let tmp = TempDir::new();
    let transcript = deep_scene(&tmp);

    let (output_before, before) = run_in(&transcript, vec![(50, Touch::esc())]);
    assert_eq!(
        output_before.graph_height, None,
        "opening without adjustment"
    );
    let y = ruler_at(&before).expect("the divider's ruler is on the opening screen");

    const STEPS: u16 = 6;
    let destination = y - STEPS;
    let (output, after) = run_in(
        &transcript,
        vec![
            (100, mouse(Gesture::Pressed, y)),
            (100, mouse(Gesture::Dragged, destination)),
            (100, mouse(Gesture::Released, destination)),
            (150, Touch::esc()),
        ],
    );
    assert!(
        output.graph_height.is_some(),
        "the drag must choose a height"
    );

    // (i) the ruler went up exactly the dragged steps.
    let y_after = ruler_at(&after).expect("the ruler stays on the screen");
    assert_eq!(
        y_after,
        y - STEPS,
        "the ruler must go up {STEPS} lines on the screen drawn by the loop\nscreen after:\n{after}"
    );

    // (ii) the tree came out repositioned: the graph region shrank and what it
    // shows is not the previous one cut at the end — the real placer chose
    // another composition (the group boxes disappear).
    let g_before = graph_on_screen(&before, y);
    let g_after = graph_on_screen(&after, y_after);
    assert_eq!(
        g_after.len() + usize::from(STEPS),
        g_before.len(),
        "the graph region must shrink by the {STEPS} steps"
    );
    assert_ne!(
        g_after,
        g_before[..g_after.len()].to_vec(),
        "the tree must come out repositioned, not just cut at the end\ngraph before:\n{}\ngraph after:\n{}",
        g_before.join("\n"),
        g_after.join("\n")
    );
    let with_boxes = |g: &[String]| g.iter().any(|l| l.contains("╭ general"));
    assert!(
        with_boxes(&g_before) && !with_boxes(&g_after),
        "with the graph lower the placer must choose another step\ngraph after:\n{}",
        g_after.join("\n")
    );
}

/// The mouse handle must not get lost: the layout only draws the ruler with
/// `h_log > LOG_FLOOR`, so `min_log` is derived from that floor (`LOG_FLOOR + 1`).
/// Dragging to the lower limit must leave the ruler **on the screen**, otherwise the
/// user drags down and has no way to drag back.
#[test]
fn at_the_lower_limit_the_ruler_stays_on_screen() {
    let tmp = TempDir::new();
    let transcript = deep_scene(&tmp);
    let (_, before) = run_in(&transcript, vec![(50, Touch::esc())]);
    let y = ruler_at(&before).expect("the ruler is on the opening screen");

    // Drags down far beyond the limit: the height is clamped to the cap.
    let destination = SCREEN_HEIGHT - 1;
    let (output, after) = run_in(
        &transcript,
        vec![
            (100, mouse(Gesture::Pressed, y)),
            (100, mouse(Gesture::Dragged, destination)),
            (100, mouse(Gesture::Released, destination)),
            (150, Touch::esc()),
        ],
    );
    assert!(
        output.graph_height.is_some(),
        "the drag down must choose a height"
    );
    assert!(
        ruler_at(&after).is_some(),
        "at the lower limit the ruler must stay on the screen, otherwise the \
         mouse handle is lost\nscreen:\n{after}"
    );
}
