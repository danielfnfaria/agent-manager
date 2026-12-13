//! Boxes-only view (`b`): hides the top bar (title + legend) and bottom sections
//! (log + footer), leaving only the graph boxes completely unchanged.

mod common;

use chrono::{DateTime, TimeDelta, Utc};
use common::synthetic::{self, Spec};
use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::tui::console::Console;
use monitor::tui::cpu_meter::Meter;
use monitor::tui::divider::{Geometry, Gesture};
use monitor::tui::draw::{draw, draw_with_gfx};
use monitor::tui::event_loop::{Environment, Parameters, run};
use monitor::tui::frame::{Frame, Region, width_by_grapheme};
use monitor::tui::graph::Stage;
use monitor::tui::keys::{Input as Touch, Key};
use monitor::tui::layout::{HorizontalAlign, MainSession, Snapshot, View, layout};
use monitor::tui::theme::{self, Role, Theme};
use monitor_domain::{
    AgentId, AgentMeta, AgentNode, LogEntry, LogKind, Origin, SessionColor, SessionPlatform,
    Tokens, Tree,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(200);

const REGIONS: [Region; 5] = [
    Region::Title,
    Region::Legend,
    Region::Graph,
    Region::Log,
    Region::Footer,
];

fn check_geometry(q: &Frame) {
    let order: Vec<Region> = q.blocks.iter().map(|b| b.region).collect();
    assert_eq!(order, REGIONS, "canonical vertical order of regions");
    let (rx, top_y, bottom_y): (u16, u16, u16) = match q.outline {
        Some(o) => (2, o.y + 1, o.y + o.height - 1),
        None => (0, 0, q.height),
    };
    let mut y = top_y;
    for b in &q.blocks {
        assert_eq!(b.area.y, y, "{:?} starts where previous ended", b.region);
        assert_eq!(b.area.x, rx, "{:?} x inset", b.region);
        assert_eq!(b.area.width, q.width.saturating_sub(2 * rx));
        assert!(b.lines.len() <= b.area.height as usize, "{:?}", b.region);
        for l in &b.lines {
            assert!(
                width_by_grapheme(l) <= b.area.width as usize,
                "{:?} overflows width: {l}",
                b.region
            );
        }
        y += b.area.height;
    }
    assert_eq!(y, bottom_y, "heights sum to inner height");
}

fn drawn(q: &Frame) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(q.width, q.height)).expect("test terminal");
    terminal.draw(|f| draw(f, q)).expect("draw");
    terminal.backend().buffer().clone()
}

fn buffer_lines(buf: &Buffer) -> Vec<String> {
    let width = buf.area.width as usize;
    buf.content()
        .chunks(width.max(1))
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect()
}

fn swarm_snapshot() -> Snapshot {
    let now = synthetic::fixed_now();
    let mk = |id: &str, desc: &str, model: &str, working: bool| AgentNode {
        id: AgentId::new(id),
        meta: Some(AgentMeta {
            kind: Some("swarm".into()),
            description: Some(desc.into()),
            tool_use_id: None,
            depth: None,
            parent: None,
            model: Some(model.into()),
            finished: (!working).then_some(true),
            stopped_by_user: None,
        }),
        meta_mtime: None,
        transcript_mtime: working.then(|| now - TimeDelta::seconds(1)),
    };
    let nodes = vec![
        mk("w-impl", "implementer", "gemini-4-neon-high", true),
        mk("w-ver", "verifier", "gemini-4-hydrogen-high", false),
    ];
    let tree = Tree::build(
        &nodes,
        &HashMap::new(),
        &HashMap::new(),
        now,
        TimeDelta::seconds(300),
    );
    let logs = vec![LogEntry {
        timestamp: now,
        seq: 1,
        origin: Origin::Main,
        kind: LogKind::Prompt,
        text: "implement boxes shortcut".into(),
    }];
    Snapshot {
        session: MainSession {
            id: Some("swarm-boxes-1234".into()),
            title: None,
            directory: Some("/work/agent-monitor".into()),
            git_branch: Some("main".into()),
            version: Some("2.1.0".into()),
            platform: Some(SessionPlatform::Antigravity),
            model: Some("gemini-4-neon-high".into()),
            effort: Some("high".into()),
            advisor: None,
            busy: true,
        },
        counts: tree.counts(),
        tree,
        log_entries: logs,
        tokens: Tokens {
            input: 12_345,
            output: 678,
            cache_read: 0,
            cache_creation: 0,
        },
        warnings: vec!["read warning".into()],
        config_warnings: vec!["config warning".into()],
        unrecognized: 0,
        malformed: 0,
        view: View::default(),
        theme: Theme::default(),
        now,
        cpu: Some(0.5),
        tick: 1,
        graph_height: None,
        session_color: None,
        console: Console::Closed,
    }
}

fn non_blank_lines(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .cloned()
        .collect()
}

// ---------------------------------------------------------------- layout & unchanged boxes

#[test]
fn boxes_only_hides_top_and_bottom_bars_and_gives_full_inner_height_to_graph() {
    let mut snap = synthetic::snapshot(&[Spec::live(None, 1), Spec::live(None, 2)]);
    snap.session.directory = Some("/work/demo".into());
    snap.session.git_branch = Some("main".into());
    snap.session.version = Some("2.1.0".into());
    snap.session.platform = Some(SessionPlatform::ClaudeCode);
    snap.log_entries.push(LogEntry {
        timestamp: snap.now,
        seq: 1,
        origin: Origin::Main,
        kind: LogKind::Prompt,
        text: "should stay hidden in boxes-only".into(),
    });
    snap.warnings.push("read failure".into());
    snap.config_warnings.push("bad theme".into());

    let normal = layout(&snap, 120, 30);
    check_geometry(&normal);
    assert!(normal.block(Region::Title).unwrap().area.height == 1);
    assert!(normal.block(Region::Legend).unwrap().area.height == 1);
    assert!(normal.block(Region::Log).unwrap().area.height > 0);
    assert!(normal.block(Region::Footer).unwrap().area.height >= 1);
    assert_eq!(
        normal.bands.len(),
        2,
        "normal mode has title and status bands"
    );

    let mut boxes_snap = snap.clone();
    boxes_snap.view.boxes_only = true;
    let boxes = layout(&boxes_snap, 120, 30);
    check_geometry(&boxes);

    for hidden in [Region::Title, Region::Legend, Region::Log, Region::Footer] {
        let b = boxes.block(hidden).expect("region exists");
        assert_eq!(b.area.height, 0, "{hidden:?} must be hidden");
        assert!(b.lines.is_empty(), "{hidden:?} must have no lines");
    }
    assert!(
        boxes.bands.is_empty(),
        "no title/status bands in boxes-only mode"
    );
    assert!(
        Geometry::from_frame(&boxes).is_none(),
        "no divider geometry when log is hidden"
    );

    let graph = boxes.block(Region::Graph).expect("graph");
    assert_eq!(
        boxes.outline.unwrap().y,
        0,
        "outline starts at row 0 occupying full terminal height"
    );
    assert_eq!(graph.area.y, 1, "graph starts immediately inside outline");
    assert_eq!(
        graph.area.height, 28,
        "graph takes full inner height (30 - 2 outline)"
    );

    // Screen buffer must contain no text from title, legend, log, warnings, or footer.
    let screen = buffer_lines(&drawn(&boxes)).join("\n");
    for absent in [
        "session syntheti",
        "cwd /work/demo",
        "should stay hidden",
        "┈┈┈┈",
        "tokens ",
        "active ",
        "read failure",
        "bad theme",
        "♛ claude   ●",
    ] {
        assert!(!screen.contains(absent), "found {absent:?} in:\n{screen}");
    }
    // No highlights from hidden title/legend/log/footer leaked into inner graph rows:
    // outside `q.graph.highlights`, only outline border (`Role::Border`) exists when `border_info` is off.
    assert!(
        boxes.highlights.iter().all(|h| h.role == Role::Border),
        "unexpected non-border highlights outside graph: {:?}",
        boxes.highlights
    );
}

#[test]
fn boxes_rendering_and_structure_are_unchanged_in_standard_and_swarm_sessions() {
    // 1) Standard session with agents (no mascot).
    let mut std_snap = synthetic::snapshot(&[Spec::live(None, 1), Spec::live(Some(0), 2)]);
    std_snap.session.platform = None;
    let normal_std = layout(&std_snap, 120, 30);
    let mut std_boxes_snap = std_snap.clone();
    std_boxes_snap.view.boxes_only = true;
    let boxes_std = layout(&std_boxes_snap, 120, 30);

    // Non-blank lines of the graph (boxes + connectors) must be 100% identical!
    assert_eq!(
        non_blank_lines(&boxes_std.block(Region::Graph).unwrap().lines),
        non_blank_lines(&normal_std.block(Region::Graph).unwrap().lines),
        "standard boxes text and borders must not change"
    );
    assert_eq!(boxes_std.graph.stage, normal_std.graph.stage);
    assert_eq!(boxes_std.graph.node_width, normal_std.graph.node_width);
    assert_eq!(boxes_std.graph.node_height, normal_std.graph.node_height);
    assert_eq!(boxes_std.graph.nodes.len(), normal_std.graph.nodes.len());

    let normal_root = normal_std.graph.root.expect("normal root");
    let boxes_root = boxes_std.graph.root.expect("boxes root");
    assert_eq!(boxes_root.x, normal_root.x, "root x unchanged");
    assert_eq!(boxes_root.width, normal_root.width, "root width unchanged");
    assert_eq!(
        boxes_root.height, normal_root.height,
        "root height unchanged"
    );
    let dy = boxes_root.y as i32 - normal_root.y as i32;

    for (b_node, n_node) in boxes_std.graph.nodes.iter().zip(&normal_std.graph.nodes) {
        assert_eq!(b_node.id, n_node.id);
        assert_eq!(b_node.shape, n_node.shape);
        assert_eq!(b_node.column, n_node.column);
        assert_eq!(b_node.area.x, n_node.area.x);
        assert_eq!(b_node.area.width, n_node.area.width);
        assert_eq!(b_node.area.height, n_node.area.height);
        assert_eq!(b_node.area.y as i32 - n_node.area.y as i32, dy);
        assert_eq!(b_node.arrow.0, n_node.arrow.0);
        assert_eq!(b_node.arrow.1 as i32 - n_node.arrow.1 as i32, dy);
    }

    // Drawn cells of the root box and every agent box must have identical symbols, fg, bg, modifiers.
    let buf_normal = drawn(&normal_std);
    let buf_boxes = drawn(&boxes_std);
    let assert_rect_identical =
        |n_rect: monitor::tui::frame::Rectangle, b_rect: monitor::tui::frame::Rectangle| {
            assert_eq!(
                (n_rect.x, n_rect.width, n_rect.height),
                (b_rect.x, b_rect.width, b_rect.height)
            );
            for row in 0..n_rect.height {
                for col in 0..n_rect.width {
                    let cn = &buf_normal[(n_rect.x + col, n_rect.y + row)];
                    let cb = &buf_boxes[(b_rect.x + col, b_rect.y + row)];
                    assert_eq!(
                        (cb.symbol(), cb.fg, cb.bg, cb.modifier),
                        (cn.symbol(), cn.fg, cn.bg, cn.modifier),
                        "cell ({col}, {row}) inside box changed"
                    );
                }
            }
        };
    assert_rect_identical(normal_root, boxes_root);
    for (n_node, b_node) in normal_std.graph.nodes.iter().zip(&boxes_std.graph.nodes) {
        assert_rect_identical(n_node.area, b_node.area);
    }

    // 2) Antigravity Swarm session (mascot bees + pixel cells + sprite placements).
    let swarm = swarm_snapshot();
    let normal_swarm = layout(&swarm, 120, 30);
    let mut swarm_boxes_snap = swarm.clone();
    swarm_boxes_snap.view.boxes_only = true;
    let boxes_swarm = layout(&swarm_boxes_snap, 120, 30);

    assert_eq!(
        non_blank_lines(&boxes_swarm.block(Region::Graph).unwrap().lines),
        non_blank_lines(&normal_swarm.block(Region::Graph).unwrap().lines),
        "swarm boxes text and borders must not change"
    );
    let n_sroot = normal_swarm.graph.root.expect("swarm normal root");
    let b_sroot = boxes_swarm.graph.root.expect("swarm boxes root");
    let sdy = b_sroot.y as i32 - n_sroot.y as i32;
    assert_eq!(
        boxes_swarm.graph.pixel_cells.len(),
        normal_swarm.graph.pixel_cells.len(),
        "pixel-art sprite cells count unchanged"
    );
    for (bp, np) in boxes_swarm
        .graph
        .pixel_cells
        .iter()
        .zip(&normal_swarm.graph.pixel_cells)
    {
        assert_eq!((bp.x, bp.fg, bp.bg), (np.x, np.fg, np.bg));
        assert_eq!(bp.y as i32 - np.y as i32, sdy);
    }
    assert_eq!(
        boxes_swarm.graph.sprite_placements.len(),
        normal_swarm.graph.sprite_placements.len(),
        "HD sprite placements count unchanged"
    );
    for (bs, ns) in boxes_swarm
        .graph
        .sprite_placements
        .iter()
        .zip(&normal_swarm.graph.sprite_placements)
    {
        assert_eq!(
            (bs.col, bs.cols, bs.rows, bs.sprite),
            (ns.col, ns.cols, ns.rows, ns.sprite)
        );
        assert_eq!(bs.row as i32 - ns.row as i32, sdy);
    }
}

#[test]
fn small_terminals_in_boxes_only_never_panic_and_reclaim_vertical_space() {
    let mut snap = swarm_snapshot();
    snap.view.boxes_only = true;

    for height in [1u16, 2, 3, 5, 7, 9, 10, 15, 24] {
        for width in [6u16, 14, 40, 80, 120] {
            let q = layout(&snap, width, height);
            check_geometry(&q);
            let _ = drawn(&q);
        }
    }

    // On a compact 7-row pane, normal mode squeezes the graph to 1 line (Mark stage),
    // while boxes-only mode gives all 7 rows to the graph so full boxed nodes fit
    // (less degraded), and at 12 rows (10 inner) full mascot boxes fit where normal mode
    // only gets 3 rows.
    let normal_short = layout(&swarm_snapshot(), 120, 7);
    let boxes_short = layout(&snap, 120, 7);
    assert_eq!(normal_short.block(Region::Graph).unwrap().area.height, 1);
    assert_eq!(boxes_short.block(Region::Graph).unwrap().area.height, 7);
    assert!(
        boxes_short.graph.stage < normal_short.graph.stage,
        "boxes-only should degrade less: {:?} vs {:?}",
        boxes_short.graph.stage,
        normal_short.graph.stage
    );

    let normal_12 = layout(&swarm_snapshot(), 120, 12);
    let boxes_12 = layout(&snap, 120, 12);
    assert_eq!(normal_12.block(Region::Graph).unwrap().area.height, 1);
    assert_eq!(boxes_12.block(Region::Graph).unwrap().area.height, 10);
    assert_eq!(boxes_12.graph.stage, Stage::Full);
    assert_eq!(boxes_12.graph.hidden, 0);
}

#[test]
fn help_and_console_remain_accessible_while_in_boxes_only_mode() {
    let mut snap = swarm_snapshot();
    snap.view.boxes_only = true;

    // 1) `?` help opens cleanly inside boxes-only and lists the `b` shortcut.
    snap.view.help = true;
    let with_help = layout(&snap, 120, 30);
    check_geometry(&with_help);
    assert_eq!(with_help.block(Region::Title).unwrap().area.height, 0);
    assert_eq!(with_help.block(Region::Legend).unwrap().area.height, 0);
    assert_eq!(with_help.block(Region::Footer).unwrap().area.height, 0);
    let help_text = with_help.text(Region::Log);
    assert!(help_text.contains("shortcuts (read-only)"), "{help_text}");
    assert!(help_text.contains("boxes-only"), "{help_text}");

    // Closing help returns immediately to pure boxes-only.
    snap.view.help = false;
    let closed_help = layout(&snap, 120, 30);
    assert_eq!(closed_help.block(Region::Log).unwrap().area.height, 0);

    // 2) `/` console claims 1 bottom line while open, then disappears when closed.
    snap.console = Console::Open {
        input: "color blue".into(),
        message: None,
    };
    let with_console = layout(&snap, 120, 30);
    check_geometry(&with_console);
    assert_eq!(with_console.block(Region::Title).unwrap().area.height, 0);
    assert_eq!(with_console.block(Region::Log).unwrap().area.height, 0);
    assert_eq!(with_console.block(Region::Footer).unwrap().area.height, 1);
    assert!(with_console.text(Region::Footer).contains("/color blue"));
    assert_eq!(with_console.bands.len(), 1);

    snap.console = Console::Closed;
    let closed_console = layout(&snap, 120, 30);
    assert_eq!(closed_console.block(Region::Footer).unwrap().area.height, 0);
    assert!(closed_console.bands.is_empty());
}

// ---------------------------------------------------------------- event loop integration

enum Step {
    Touch(Touch),
}

struct Virtual {
    now: Duration,
    base: DateTime<Utc>,
    script: VecDeque<(Duration, Step)>,
}

impl Virtual {
    fn new(script: Vec<(u64, Step)>) -> Self {
        Self {
            now: Duration::ZERO,
            base: now(),
            script: script
                .into_iter()
                .map(|(ms, s)| (Duration::from_millis(ms), s))
                .collect(),
        }
    }
}

impl Environment for Virtual {
    fn now(&self) -> Duration {
        self.now
    }

    fn now_utc(&self) -> DateTime<Utc> {
        self.base + self.now
    }

    fn wait(&mut self, limit: Duration) -> io::Result<Option<Touch>> {
        assert!(self.now < Duration::from_secs(3_600), "script never quit");
        let deadline = self.now + limit;
        match self.script.front() {
            Some((when, _)) if *when <= deadline => {
                let (when, Step::Touch(t)) = self.script.pop_front().expect("step");
                self.now = self.now.max(when);
                Ok(Some(t))
            }
            _ => {
                self.now = deadline;
                Ok(None)
            }
        }
    }
}

fn copy_idle_session() -> (TempDir, PathBuf) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    mtime_ago(&transcript, 9_000);
    (tmp, transcript)
}

fn run_script(
    transcript: &Path,
    script: Vec<(u64, Touch)>,
) -> (monitor::tui::event_loop::Outcome, Buffer) {
    let (mut poller, mut observer) =
        Observer::start(transcript, POLL, STALENESS_INTERVAL, DEFAULT_LOG_CAP).expect("observer");
    let mut terminal = Terminal::new(TestBackend::new(140, 30)).expect("test terminal");
    let mut env = Virtual::new(
        script
            .into_iter()
            .map(|(t, k)| (t, Step::Touch(k)))
            .collect(),
    );
    let mut meter = Meter::new(|| Some(Duration::ZERO), Duration::from_secs(1));
    let params = Parameters {
        frame_rate: 4,
        theme: Theme::default(),
        config_warnings: Vec::new(),
        initial_view: View::default(),
    };
    let outcome = run(
        &mut terminal,
        &mut env,
        &mut poller,
        &mut observer,
        &mut meter,
        &params,
    )
    .expect("loop run");
    (outcome, terminal.backend().buffer().clone())
}

#[test]
fn pressing_b_toggles_boxes_only_on_and_off_in_event_loop() {
    let (_tmp, transcript) = copy_idle_session();

    // Baseline normal screen.
    let (out_normal, buf_normal) = run_script(&transcript, vec![(250, Touch::character('q'))]);
    assert_eq!(out_normal.code, 0);
    let normal_text = buffer_lines(&buf_normal).join("\n");
    assert!(normal_text.contains("session "), "baseline has title bar");
    assert!(normal_text.contains("tokens "), "baseline has footer");
    assert!(normal_text.contains("┈┈┈┈"), "baseline has log ruler");

    // Toggle ON with `b` (and verify uppercase `B` and `Ctrl+b` do not toggle it off).
    let (out_boxes, buf_boxes) = run_script(
        &transcript,
        vec![
            (250, Touch::character('b')),
            (300, Touch::character('B')),
            (350, Touch::ctrl('b')),
            (400, Touch::character('q')),
        ],
    );
    assert_eq!(out_boxes.code, 0);
    let boxes_text = buffer_lines(&buf_boxes).join("\n");
    assert!(
        !boxes_text.contains("cwd "),
        "title bar hidden:\n{boxes_text}"
    );
    assert!(
        !boxes_text.contains("tokens "),
        "footer hidden:\n{boxes_text}"
    );
    assert!(
        !boxes_text.contains("┈┈┈┈"),
        "log ruler hidden:\n{boxes_text}"
    );
    assert!(
        boxes_text.contains("main session") || boxes_text.contains("model:"),
        "root box stays visible:\n{boxes_text}"
    );
    // Title row (y=1) must not have a colored title bar background band.
    assert_eq!(
        buf_boxes[(2, 1)].bg,
        Color::Reset,
        "no top bar band in boxes-only mode"
    );
    // Bottom inner row (y=28) must not have a colored status bar background band.
    assert_eq!(
        buf_boxes[(2, 28)].bg,
        Color::Reset,
        "no bottom bar band in boxes-only mode"
    );

    // Toggle ON then OFF (`b`, `b`): screen returns byte-for-byte identical to baseline!
    let (out_restored, buf_restored) = run_script(
        &transcript,
        vec![
            (250, Touch::character('b')),
            (350, Touch::character('b')),
            (450, Touch::character('q')),
        ],
    );
    assert_eq!(out_restored.code, 0);
    assert_eq!(
        buf_restored, buf_normal,
        "toggling `b` twice must restore the exact original screen"
    );
}

#[test]
fn divider_choice_is_preserved_across_boxes_only_and_ignored_while_active() {
    let (_tmp, transcript) = copy_idle_session();

    // Adjust divider up by 1, then enter boxes-only, try moving divider & dragging mouse,
    // then exit boxes-only and quit. The chosen divider height must stay unchanged.
    let (out_before, _) = run_script(
        &transcript,
        vec![(250, Touch::character(']')), (350, Touch::character('q'))],
    );
    let chosen_before = out_before.graph_height.expect("divider adjusted");

    let (out_after, _) = run_script(
        &transcript,
        vec![
            (250, Touch::character(']')),
            (300, Touch::character('b')),
            (350, Touch::character('}')),
            (360, Touch::character('[')),
            (
                370,
                Touch::Mouse {
                    gesture: Gesture::Pressed,
                    line: 29,
                },
            ),
            (
                380,
                Touch::Mouse {
                    gesture: Gesture::Dragged,
                    line: 10,
                },
            ),
            (
                390,
                Touch::Mouse {
                    gesture: Gesture::Released,
                    line: 10,
                },
            ),
            (450, Touch::character('b')),
            (500, Touch::character('q')),
        ],
    );
    assert_eq!(
        out_after.graph_height,
        Some(chosen_before),
        "divider must not be altered while in boxes-only mode"
    );
}

#[test]
fn console_command_with_letter_b_works_inside_boxes_only_without_toggling_mode() {
    let (_tmp, transcript) = copy_idle_session();

    let mut script = vec![(250, Touch::character('b')), (300, Touch::character('/'))];
    for (idx, c) in "color blue".chars().enumerate() {
        script.push((310 + idx as u64 * 5, Touch::character(c)));
    }
    script.push((
        400,
        Touch::Key {
            key: Key::Enter,
            ctrl: false,
        },
    ));
    script.push((450, Touch::character('q')));

    let (outcome, buf) = run_script(&transcript, script);
    assert_eq!(outcome.code, 0);

    // Still in boxes-only mode (no title/footer/log), and outline is now blue!
    let text = buffer_lines(&buf).join("\n");
    assert!(!text.contains("cwd "), "still in boxes-only:\n{text}");
    assert!(!text.contains("tokens "), "footer still hidden:\n{text}");
    assert_eq!(
        buf[(0, 0)].fg,
        theme::outline_color(&Theme::default(), Some(&SessionColor::Blue)),
        "console `color blue` applied to outline"
    );
}

#[test]
fn boxes_only_centers_vertically_across_all_layers_and_composes_with_horizontal_alignment() {
    let occupied_row_bounds = |q: &Frame| -> (u16, u16) {
        let g = q.block(Region::Graph).expect("graph");
        let first = g
            .lines
            .iter()
            .position(|l| !l.is_empty())
            .expect("non-empty graph") as u16;
        let last = g
            .lines
            .iter()
            .rposition(|l| !l.is_empty())
            .expect("non-empty graph") as u16;
        (g.area.y + first, g.area.y + last + 1)
    };

    // 1) Swarm session on medium (30) and tall (40) terminals:
    //    - normal mode stays top-aligned within Region::Graph
    //    - boxes-only mode centers vertically within the terminal/graph height
    //    - all layers (lines, root, nodes, arrows, highlights, pixel_cells, sprite_placements)
    //      move by the exact same vertical delta.
    for height in [30u16, 40] {
        let base = swarm_snapshot();
        let normal = layout(&base, 140, height);
        let normal_g = normal.block(Region::Graph).expect("normal graph");
        let (n_top, n_bot) = occupied_row_bounds(&normal);
        let content_h = n_bot - n_top;
        assert_eq!(
            n_top, normal_g.area.y,
            "normal mode keeps boxes top-aligned inside Region::Graph"
        );

        let mut boxes_snap = base.clone();
        boxes_snap.view.boxes_only = true;
        let boxes = layout(&boxes_snap, 140, height);
        check_geometry(&boxes);
        let boxes_g = boxes.block(Region::Graph).expect("boxes graph");
        let (b_top, b_bot) = occupied_row_bounds(&boxes);
        assert_eq!(b_bot - b_top, content_h, "content height unchanged");

        let expected_local_top = (boxes_g.area.height - content_h) / 2;
        assert_eq!(
            b_top,
            boxes_g.area.y + expected_local_top,
            "boxes vertically centered at height={height}"
        );
        // Symmetric margins inside the outline.
        let outline = boxes.outline.expect("outline");
        let margin_top = b_top - (outline.y + 1);
        let margin_bot = (outline.y + outline.height - 1) - b_bot;
        assert!(
            margin_bot == margin_top || margin_bot == margin_top + 1,
            "outline vertical margins balanced: top={margin_top}, bot={margin_bot}"
        );

        // Verify exact vertical delta across every layer against normal mode.
        let dy = b_top as i32 - n_top as i32;
        assert_eq!(
            boxes.graph.root.unwrap().y as i32 - normal.graph.root.unwrap().y as i32,
            dy
        );
        for (bn, nn) in boxes.graph.nodes.iter().zip(&normal.graph.nodes) {
            assert_eq!(bn.area.y as i32 - nn.area.y as i32, dy);
            assert_eq!(bn.arrow.1 as i32 - nn.arrow.1 as i32, dy);
        }
        assert_eq!(boxes.graph.highlights.len(), normal.graph.highlights.len());
        for (bh, nh) in boxes.graph.highlights.iter().zip(&normal.graph.highlights) {
            assert_eq!(
                (bh.x, bh.width, bh.role, bh.color, bh.bold),
                (nh.x, nh.width, nh.role, nh.color, nh.bold)
            );
            assert_eq!(bh.y as i32 - nh.y as i32, dy);
        }
        for (bp, np) in boxes
            .graph
            .pixel_cells
            .iter()
            .zip(&normal.graph.pixel_cells)
        {
            assert_eq!((bp.x, bp.fg, bp.bg), (np.x, np.fg, np.bg));
            assert_eq!(bp.y as i32 - np.y as i32, dy);
        }
        for (bs, ns) in boxes
            .graph
            .sprite_placements
            .iter()
            .zip(&normal.graph.sprite_placements)
        {
            assert_eq!(
                (bs.col, bs.cols, bs.rows, bs.sprite),
                (ns.col, ns.cols, ns.rows, ns.sprite)
            );
            assert_eq!(bs.row as i32 - ns.row as i32, dy);
        }

        // HD graphics suppression clears the shifted sprite area accurately.
        let mut terminal =
            Terminal::new(TestBackend::new(boxes.width, boxes.height)).expect("test terminal");
        terminal
            .draw(|f| draw_with_gfx(f, &boxes, true))
            .expect("draw_with_gfx");
        let buf = terminal.backend().buffer();
        for sp in &boxes.graph.sprite_placements {
            for r in 0..sp.rows {
                for c in 0..sp.cols {
                    assert_eq!(buf[(sp.col + c, sp.row + r)].symbol(), " ");
                }
            }
        }
    }

    // 2) Short terminal without outline (`height = 9`, solo 5-line root): centered at rows 2..7.
    let mut solo = synthetic::snapshot(&[]);
    solo.session.platform = Some(SessionPlatform::Antigravity);
    solo.view.boxes_only = true;
    let short_solo = layout(&solo, 100, 9);
    check_geometry(&short_solo);
    assert!(short_solo.outline.is_none());
    let (s_top, s_bot) = occupied_row_bounds(&short_solo);
    let solo_h = s_bot - s_top;
    assert_eq!(
        s_top,
        (9 - solo_h) / 2,
        "short terminal without outline centered"
    );

    // 3) Tight terminal (`content_height == avail_height`): dy == 0, starts at top of graph area.
    let mut tight_snap = swarm_snapshot();
    tight_snap.view.boxes_only = true;
    let tight = layout(&tight_snap, 120, 10);
    check_geometry(&tight);
    let (t_top, t_bot) = occupied_row_bounds(&tight);
    let tight_g = tight.block(Region::Graph).unwrap();
    assert_eq!(t_top, tight_g.area.y);
    assert_eq!(t_bot - t_top, tight_g.area.height);

    // 4) Console `/` open in boxes-only: centers inside remaining height without overlapping prompt.
    let mut console_snap = swarm_snapshot();
    console_snap.view.boxes_only = true;
    console_snap.console = Console::Open {
        input: "color pink".into(),
        message: None,
    };
    let with_console = layout(&console_snap, 120, 30);
    check_geometry(&with_console);
    let (c_top, c_bot) = occupied_row_bounds(&with_console);
    let console_y = with_console.block(Region::Footer).unwrap().area.y;
    assert!(c_bot <= console_y, "boxes must not overlap console prompt");
    let g_h = with_console.block(Region::Graph).unwrap().area.height;
    assert_eq!(
        c_top,
        with_console.block(Region::Graph).unwrap().area.y + (g_h - (c_bot - c_top)) / 2
    );

    // 5) Composes cleanly with horizontal alignment (`a`, `s`, `d`): `b` + `s` centers both axes!
    let mut both = swarm_snapshot();
    both.view.boxes_only = true;
    both.view.align = HorizontalAlign::Center;
    let centered_both = layout(&both, 160, 36);
    check_geometry(&centered_both);
    let (y0, y1) = occupied_row_bounds(&centered_both);
    let o = centered_both.outline.expect("outline");
    let v_top = y0 - (o.y + 1);
    let v_bot = (o.y + o.height - 1) - y1;
    assert!(v_bot == v_top || v_bot == v_top + 1, "vertically centered");

    let g = centered_both.block(Region::Graph).unwrap();
    let min_x = centered_both.graph.root.unwrap().x;
    let max_x = g
        .lines
        .iter()
        .map(|l| g.area.x + width_by_grapheme(l) as u16)
        .max()
        .unwrap();
    let h_left = min_x;
    let h_right = 160 - max_x;
    assert!(
        h_right == h_left || h_right == h_left + 1,
        "horizontally centered: left={h_left}, right={h_right}"
    );
}

#[test]
fn resize_and_exit_shortcuts_work_in_boxes_only_mode() {
    let (_tmp, transcript) = copy_idle_session();

    for quit in [Touch::character('q'), Touch::esc(), Touch::ctrl('c')] {
        let (outcome, buf) = run_script(
            &transcript,
            vec![
                (250, Touch::character('b')),
                (
                    300,
                    Touch::Resized {
                        width: 100,
                        height: 20,
                    },
                ),
                (350, Touch::character('p')),
                (400, quit),
            ],
        );
        assert_eq!(outcome.code, 0, "quit via {quit:?} works in boxes-only");
        let text = buffer_lines(&buf).join("\n");
        assert!(
            !text.contains("cwd "),
            "stays in boxes-only after resize & p"
        );
        assert!(
            !text.contains("tokens "),
            "footer stays hidden after resize & p"
        );
    }
}

#[test]
fn barless_log_mode_removes_title_and_footer_bars_while_preserving_logs_divider_and_console() {
    let mut snap = swarm_snapshot();
    snap.session.title = Some("Swarm Logs".into());
    snap.view = monitor::tui::config::Config::default().initial_view();
    // Pressing `b` from startup toggles `boxes_only` off while keeping `hide_bars = true`.
    snap.view.boxes_only = false;
    assert!(snap.view.hide_bars);

    let frame = layout(&snap, 120, 30);
    check_geometry(&frame);
    assert_eq!(frame.block(Region::Title).unwrap().area.height, 0);
    assert!(frame.block(Region::Title).unwrap().lines.is_empty());
    assert_eq!(frame.block(Region::Footer).unwrap().area.height, 0);
    assert!(frame.block(Region::Footer).unwrap().lines.is_empty());
    assert!(
        frame.bands.is_empty(),
        "barless log mode must have zero colored bars"
    );
    assert_eq!(frame.block(Region::Legend).unwrap().area.height, 1);
    assert!(frame.block(Region::Graph).unwrap().area.height >= 3);
    assert!(frame.block(Region::Log).unwrap().area.height > 4);
    assert!(
        Geometry::from_frame(&frame).is_some(),
        "divider geometry stays active in barless log mode"
    );
    assert!(
        frame
            .outline_text
            .top
            .as_deref()
            .unwrap()
            .starts_with("╭─ Swarm Logs ─"),
        "top border displays session name when title bar is hidden: {:?}",
        frame.outline_text.top
    );

    let screen = buffer_lines(&drawn(&frame)).join("\n");
    assert!(
        screen.contains("implement boxes shortcut"),
        "log entry visible"
    );
    assert!(screen.contains("┈┈┈┈"), "log divider ruler visible");
    assert!(
        !screen.contains("cwd /work/agent-monitor"),
        "title bar absent"
    );
    assert!(
        !screen.contains("tokens 13,023"),
        "status footer bar absent"
    );

    // Opening `/` console claims 1 transient line at the bottom and restores to 0 on close.
    let mut console_snap = snap.clone();
    console_snap.console = Console::Open {
        input: "color blue".into(),
        message: None,
    };
    let with_console = layout(&console_snap, 120, 30);
    check_geometry(&with_console);
    assert_eq!(with_console.block(Region::Title).unwrap().area.height, 0);
    assert_eq!(with_console.block(Region::Footer).unwrap().area.height, 1);
    assert!(with_console.text(Region::Footer).contains("/color blue"));
    assert_eq!(with_console.bands.len(), 1);
}
