//! The divider **on the screen**: moving the divider must change the drawn frame
//! (ruler on another line and tree repositioned by the real placer), and the
//! chosen height must survive a squeeze from a small screen.
//!
//! Here the cycle of a frame is assembled by hand (gesture -> `Divider` -> layout ->
//! `draw` on the `TestBackend`), which is the same order as the loop. Fixture always
//! copied to a temporary directory; nothing touches `~/.claude`.

mod common;

use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::tui::divider::{Divider, Geometry, Gesture, LIMITS};
use monitor::tui::draw::draw;
use monitor::tui::frame::{Frame, Region};
use monitor::tui::layout::{Snapshot, View, layout};
use monitor::tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::path::{Path, PathBuf};
use std::time::Duration;

const WIDTH: u16 = 140;
const HEIGHT: u16 = 30;

const DEEP_AGENTS: [&str; 5] = [
    "a0000000000000001",
    "a0000000000000002",
    "a0000000000000003",
    "a0000000000000004",
    "a0000000000000005",
];

/// A drawn frame: the text that went to the terminal and the frame that generated it.
struct Screen {
    lines: Vec<String>,
    frame: Frame,
}

impl Screen {
    /// Line of the screen where the divider's dotted ruler is.
    fn ruler(&self) -> u16 {
        self.lines
            .iter()
            .position(|l| l.contains("┈┈┈┈"))
            .expect("the divider's ruler is on the screen") as u16
    }

    /// What the terminal shows in the graph region, line by line.
    fn graph(&self) -> Vec<String> {
        let area = self
            .frame
            .blocks
            .iter()
            .find(|b| b.region == Region::Graph)
            .expect("graph block")
            .area;
        (area.y..area.y + area.height)
            .map(|y| self.lines[y as usize].trim_end().to_owned())
            .collect()
    }
}

fn draw_frame(i: &Snapshot, width: u16, height: u16) -> Screen {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    let mut captured = None;
    terminal
        .draw(|frame| {
            let area = frame.area();
            let q = layout(i, area.width, area.height);
            draw(frame, &q);
            captured = Some(q);
        })
        .expect("drawing without error");
    let b = terminal.backend().buffer();
    let wide = b.area.width as usize;
    let lines = b
        .content()
        .chunks(wide)
        .map(|l| l.iter().map(|c| c.symbol()).collect::<String>())
        .collect();
    Screen {
        lines,
        frame: captured.expect("frame"),
    }
}

fn snapshot(transcript: &Path) -> Snapshot {
    let (_, observer) = Observer::start(
        transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer");
    Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None)
}

/// Session with five active agents: the tree asks for more than the screen gives, so
/// changing the graph height changes what the placer manages to show.
fn scene() -> (TempDir, PathBuf, Snapshot) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_deep");
    for id in DEEP_AGENTS {
        rewrite_meta(&transcript, id, |m| {
            m.as_object_mut().expect("object").remove("finished");
        });
        cool_agent(&transcript, id);
        mtime_ago(&agent_transcript(&transcript, id), 2);
    }
    mtime_ago(&transcript, 2);
    let i = snapshot(&transcript);
    (tmp, transcript, i)
}

/// End-to-end proof: pressing on the ruler, dragging and releasing changes what the
/// terminal shows. It is not enough for the chosen height to change in the state — the ruler has
/// to appear on another line and the tree has to come out repositioned.
#[test]
fn dragging_the_divider_changes_the_drawn_frame() {
    let (_tmp, _t, i) = scene();
    let before = draw_frame(&i, WIDTH, HEIGHT);
    let geo = Geometry::from_frame(&before.frame).expect("frame geometry");
    assert_eq!(
        before.ruler(),
        geo.divider_y(),
        "the ruler marks the first line of the log"
    );

    const STEPS: u16 = 6;
    let destination = geo.divider_y() - STEPS;
    let mut d = Divider::default();
    assert!(
        !d.gesture(Gesture::Pressed, geo.divider_y(), geo, LIMITS),
        "pressing does not change the height"
    );
    assert!(
        d.gesture(Gesture::Dragged, destination, geo, LIMITS),
        "dragging the ruler must change the effective height"
    );
    d.gesture(Gesture::Released, destination, geo, LIMITS);

    let after = draw_frame(&i.clone().with_graph_height(d.chosen()), WIDTH, HEIGHT);

    // (i) the ruler changed line, and exactly the dragged steps.
    assert_eq!(
        after.ruler(),
        before.ruler() - STEPS,
        "the ruler must go up {STEPS} lines"
    );
    // (ii) the tree was repositioned: the graph region shrank and what it
    // shows is not what it was before (the placer chose another composition).
    let (g_before, g_after) = (before.graph(), after.graph());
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
    // And the degradation came from the usual placer (`Graph::compose`): with
    // less height it falls to a more compact step, instead of the height
    // being estimated outside it.
    let with_boxes = |g: &[String]| g.iter().any(|l| l.contains("╭ general"));
    assert!(
        with_boxes(&g_before) && !with_boxes(&g_after),
        "with the graph lower the placer must choose another step\ngraph after:\n{}",
        g_after.join("\n")
    );

    // And the log gained the lines that the graph lost.
    let log = |t: &Screen| {
        t.frame
            .blocks
            .iter()
            .find(|b| b.region == Region::Log)
            .expect("log block")
            .area
            .height
    };
    assert_eq!(log(&after), log(&before) + STEPS);
}

/// "Squeeze and forget": the screen shrinks below what the choice supports, grows
/// back, and the chosen height has to come back with it — both in the state and
/// in the drawing.
#[test]
fn chosen_height_comes_back_after_the_screen_shrinks() {
    let (_tmp, _t, i) = scene();
    let large = draw_frame(&i, WIDTH, HEIGHT);
    let geo = Geometry::from_frame(&large.frame).expect("frame geometry");

    let mut d = Divider::default();
    // Downwards: the graph gets tall enough not to fit on a short screen.
    assert!(d.move_by(8, geo, LIMITS), "the key must move the divider");
    let chosen = d.chosen().expect("there is a choice");
    let chosen_i = i.clone().with_graph_height(Some(chosen));
    let adjusted = draw_frame(&chosen_i, WIDTH, HEIGHT);
    let graph_height = |t: &Screen| {
        t.frame
            .blocks
            .iter()
            .find(|b| b.region == Region::Graph)
            .expect("graph block")
            .area
            .height
    };
    assert_eq!(
        graph_height(&adjusted),
        chosen,
        "the drawn graph must have the chosen height"
    );
    let adjusted_ruler = adjusted.ruler();
    assert_ne!(adjusted_ruler, large.ruler(), "the adjustment must show");

    // The screen shrinks so much that the two minimums do not fit: the usual
    // degradation rules apply, and the choice is kept without being rewritten.
    for height in [12, 10, 8] {
        let small = draw_frame(&chosen_i, WIDTH, height);
        assert!(
            graph_height(&small) < chosen,
            "at {height} lines the graph cannot have {chosen}"
        );
        assert_eq!(d.chosen(), Some(chosen), "the squeeze does not rewrite");
    }

    // Back to the earlier size: the adjustment comes back whole, in the state and on the screen.
    let returned_value = draw_frame(&i.clone().with_graph_height(d.chosen()), WIDTH, HEIGHT);
    assert_eq!(d.chosen(), Some(chosen));
    assert_eq!(graph_height(&returned_value), chosen);
    assert_eq!(
        returned_value.ruler(),
        adjusted_ruler,
        "the ruler goes back to the adjustment"
    );
    assert_eq!(
        returned_value.lines, adjusted.lines,
        "the returned screen must be the same as when the adjustment was made"
    );
}
