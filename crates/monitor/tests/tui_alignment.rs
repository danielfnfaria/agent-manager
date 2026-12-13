//! Horizontal alignment of graph boxes (`a` = left, `s` = center, `d` = right)
//! across normal and boxes-only modes, standard/multi-level/Swarm trees, and all
//! rendering layers (text, highlights, half-block pixel cells, HD sprite placements).

mod common;

use chrono::{DateTime, TimeDelta, Utc};
use common::synthetic::{self, Spec};
use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::tui::console::Console;
use monitor::tui::cpu_meter::Meter;
use monitor::tui::draw::{draw, draw_with_gfx};
use monitor::tui::event_loop::{Environment, Parameters, run};
use monitor::tui::frame::{Frame, Region, width_by_grapheme};
use monitor::tui::keys::{Input as Touch, Key};
use monitor::tui::layout::{HorizontalAlign, MainSession, Snapshot, View, layout};
use monitor::tui::theme::{self, Theme};
use monitor_domain::{
    AgentId, AgentMeta, AgentNode, LogEntry, LogKind, Origin, SessionColor, SessionPlatform,
    Tokens, Tree,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(200);

fn drawn(q: &Frame) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(q.width, q.height)).expect("test terminal");
    terminal.draw(|f| draw(f, q)).expect("draw");
    terminal.backend().buffer().clone()
}

fn drawn_suppressed(q: &Frame) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(q.width, q.height)).expect("test terminal");
    terminal
        .draw(|f| draw_with_gfx(f, q, true))
        .expect("draw_with_gfx");
    terminal.backend().buffer().clone()
}

fn buffer_lines(buf: &Buffer) -> Vec<String> {
    let width = buf.area.width as usize;
    buf.content()
        .chunks(width.max(1))
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect()
}

fn max_graph_extent(q: &Frame) -> u16 {
    let block = q.block(Region::Graph).expect("graph");
    let rx = block.area.x;
    let mut max_x: u16 = 0;
    for l in &block.lines {
        max_x = max_x.max(width_by_grapheme(l) as u16);
    }
    if let Some(r) = q.graph.root {
        max_x = max_x.max((r.x - rx) + r.width);
    }
    for n in &q.graph.nodes {
        max_x = max_x.max((n.area.x - rx) + n.area.width);
        max_x = max_x.max((n.arrow.0 - rx) + 1);
    }
    for h in &q.graph.highlights {
        max_x = max_x.max((h.x - rx) + h.width);
    }
    for p in &q.graph.pixel_cells {
        max_x = max_x.max((p.x - rx) + 1);
    }
    for s in &q.graph.sprite_placements {
        max_x = max_x.max((s.col - rx) + s.cols);
    }
    max_x.min(block.area.width)
}

/// Asserts that `aligned` is an exact horizontal translation by `expected_dx` of `left`
/// across every single layer: lines, root, nodes, arrows, highlights, pixel cells,
/// HD sprite placements, and rendered TestBackend buffer cells.
fn assert_exact_horizontal_shift(left: &Frame, aligned: &Frame, expected_dx: u16) {
    let l_block = left.block(Region::Graph).expect("left graph");
    let a_block = aligned.block(Region::Graph).expect("aligned graph");
    assert_eq!(a_block.area, l_block.area, "graph block area unchanged");
    assert_eq!(a_block.lines.len(), l_block.lines.len());

    let pad = " ".repeat(usize::from(expected_dx));
    for (al, ll) in a_block.lines.iter().zip(&l_block.lines) {
        assert!(
            width_by_grapheme(al) <= a_block.area.width as usize,
            "aligned line overflows graph width: {al:?}"
        );
        if ll.is_empty() {
            assert!(al.is_empty(), "blank lines stay blank");
        } else {
            assert_eq!(al, &format!("{pad}{ll}"), "text line shifted by exact dx");
        }
    }

    // Root rectangle
    match (left.graph.root, aligned.graph.root) {
        (Some(lr), Some(ar)) => {
            assert_eq!((ar.y, ar.width, ar.height), (lr.y, lr.width, lr.height));
            assert_eq!(ar.x, lr.x + expected_dx, "root x shifted by dx");
        }
        (None, None) => {}
        other => panic!("root mismatch: {other:?}"),
    }

    // Nodes & arrows
    assert_eq!(aligned.graph.nodes.len(), left.graph.nodes.len());
    for (an, ln) in aligned.graph.nodes.iter().zip(&left.graph.nodes) {
        assert_eq!(an.id, ln.id);
        assert_eq!(an.shape, ln.shape);
        assert_eq!(an.column, ln.column);
        assert_eq!(
            (an.area.y, an.area.width, an.area.height),
            (ln.area.y, ln.area.width, ln.area.height)
        );
        assert_eq!(an.area.x, ln.area.x + expected_dx, "node x shifted by dx");
        assert_eq!(an.arrow.1, ln.arrow.1);
        assert_eq!(
            an.arrow.0,
            ln.arrow.0 + expected_dx,
            "arrow x shifted by dx"
        );
    }

    // Highlights
    assert_eq!(aligned.graph.highlights.len(), left.graph.highlights.len());
    for (ah, lh) in aligned.graph.highlights.iter().zip(&left.graph.highlights) {
        assert_eq!(
            (ah.y, ah.width, ah.role, ah.color, ah.bold),
            (lh.y, lh.width, lh.role, lh.color, lh.bold)
        );
        assert_eq!(ah.x, lh.x + expected_dx, "highlight x shifted by dx");
    }

    // Pixel cells (half-block sprites)
    assert_eq!(
        aligned.graph.pixel_cells.len(),
        left.graph.pixel_cells.len()
    );
    for (ap, lp) in aligned
        .graph
        .pixel_cells
        .iter()
        .zip(&left.graph.pixel_cells)
    {
        assert_eq!((ap.y, ap.fg, ap.bg), (lp.y, lp.fg, lp.bg));
        assert_eq!(ap.x, lp.x + expected_dx, "pixel_cell x shifted by dx");
    }

    // HD sprite placements (Kitty / iTerm2)
    assert_eq!(
        aligned.graph.sprite_placements.len(),
        left.graph.sprite_placements.len()
    );
    for (as_, ls) in aligned
        .graph
        .sprite_placements
        .iter()
        .zip(&left.graph.sprite_placements)
    {
        assert_eq!(
            (as_.row, as_.cols, as_.rows, as_.sprite),
            (ls.row, ls.cols, ls.rows, ls.sprite)
        );
        assert_eq!(
            as_.col,
            ls.col + expected_dx,
            "sprite_placement col shifted by dx"
        );
    }

    // Rendered TestBackend buffer cells inside root and every node box match cell-for-cell.
    let buf_l = drawn(left);
    let buf_a = drawn(aligned);
    let check_rect = |lr: monitor::tui::frame::Rectangle, ar: monitor::tui::frame::Rectangle| {
        for row in 0..lr.height {
            for col in 0..lr.width {
                let cl = &buf_l[(lr.x + col, lr.y + row)];
                let ca = &buf_a[(ar.x + col, ar.y + row)];
                assert_eq!(
                    (ca.symbol(), ca.fg, ca.bg, ca.modifier),
                    (cl.symbol(), cl.fg, cl.bg, cl.modifier),
                    "box cell ({col}, {row}) altered during alignment"
                );
            }
        }
    };
    if let (Some(lr), Some(ar)) = (left.graph.root, aligned.graph.root) {
        check_rect(lr, ar);
    }
    for (ln, an) in left.graph.nodes.iter().zip(&aligned.graph.nodes) {
        check_rect(ln.area, an.area);
    }

    // When HD sprites suppress pixel cells, the cleared blank area moves to the exact shifted col.
    if !aligned.graph.sprite_placements.is_empty() {
        let buf_sup = drawn_suppressed(aligned);
        for sp in &aligned.graph.sprite_placements {
            for r in 0..sp.rows {
                for c in 0..sp.cols {
                    let cell = &buf_sup[(sp.col + c, sp.row + r)];
                    assert_eq!(
                        cell.symbol(),
                        " ",
                        "HD sprite cell must be cleared at shifted col"
                    );
                }
            }
        }
    }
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
    Snapshot {
        session: MainSession {
            id: Some("swarm-align-1234".into()),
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
        log_entries: vec![LogEntry {
            timestamp: now,
            seq: 1,
            origin: Origin::Main,
            kind: LogKind::Prompt,
            text: "align boxes".into(),
        }],
        tokens: Tokens::ZERO,
        warnings: Vec::new(),
        config_warnings: Vec::new(),
        unrecognized: 0,
        malformed: 0,
        view: View::default(),
        theme: Theme::default(),
        now,
        cpu: Some(0.4),
        tick: 2,
        graph_height: None,
        session_color: None,
        console: Console::Closed,
    }
}

// ---------------------------------------------------------------- pure math & all layers

#[test]
fn horizontal_align_offset_math() {
    assert_eq!(HorizontalAlign::Left.offset(100, 40), 0);
    assert_eq!(HorizontalAlign::Center.offset(100, 40), 30);
    assert_eq!(HorizontalAlign::Right.offset(100, 40), 60);

    // Odd spare rounds down on Center.
    assert_eq!(HorizontalAlign::Center.offset(101, 40), 30);
    assert_eq!(HorizontalAlign::Right.offset(101, 40), 61);

    // Narrow or empty content never underflows and returns 0.
    for align in [
        HorizontalAlign::Left,
        HorizontalAlign::Center,
        HorizontalAlign::Right,
    ] {
        assert_eq!(align.offset(40, 40), 0);
        assert_eq!(align.offset(40, 60), 0);
        assert_eq!(align.offset(100, 0), 0);
        assert_eq!(align.offset(0, 0), 0);
    }
}

#[test]
fn alignment_shifts_all_layers_identically_across_solo_multilevel_and_swarm() {
    // 1) Solo Gemini session (root box with solo pixel-art sprite + empty-state message).
    let mut solo = synthetic::snapshot(&[]);
    solo.session.platform = Some(SessionPlatform::Antigravity);
    solo.session.model = Some("gemini-4-neon-high".into());

    // 2) Multi-level standard tree (3 columns: root -> agent 0 -> agent 1).
    let mut multilevel = synthetic::snapshot(&[
        Spec::live(None, 0),
        Spec::live(Some(0), 1),
        Spec::live(None, 2),
    ]);
    multilevel.session.platform = None;

    // 3) Antigravity Swarm (Queen Bee + 2 workers, with pixel_cells + sprite_placements).
    let swarm = swarm_snapshot();

    for (name, base_snap) in [("solo", solo), ("multilevel", multilevel), ("swarm", swarm)] {
        for boxes_only in [false, true] {
            let mut left_snap = base_snap.clone();
            left_snap.view.boxes_only = boxes_only;
            left_snap.view.align = HorizontalAlign::Left;
            let left = layout(&left_snap, 160, 30);
            let avail = left.block(Region::Graph).unwrap().area.width;
            let content_w = max_graph_extent(&left);
            assert!(
                content_w > 0 && content_w < avail,
                "{name} (boxes_only={boxes_only}): expected spare horizontal space (content={content_w}, avail={avail})"
            );

            for align in [HorizontalAlign::Center, HorizontalAlign::Right] {
                let mut snap = left_snap.clone();
                snap.view.align = align;
                let frame = layout(&snap, 160, 30);
                let expected_dx = align.offset(avail, content_w);
                assert!(expected_dx > 0, "{name} {align:?} should shift right");
                assert_exact_horizontal_shift(&left, &frame, expected_dx);
            }
        }
    }
}

#[test]
fn narrow_terminals_and_dynamic_resizing_recalculate_alignment_safely() {
    let mut snap = swarm_snapshot();

    // Very narrow terminals (content fills or reaches available width): dx == 0, no panic, no overflow.
    for boxes_only in [false, true] {
        snap.view.boxes_only = boxes_only;
        for width in [6u16, 14, 24, 40, 60, 100, 160] {
            for height in [1u16, 5, 10, 24] {
                snap.view.align = HorizontalAlign::Left;
                let left = layout(&snap, width, height);
                let avail = left.block(Region::Graph).unwrap().area.width;
                let content_w = max_graph_extent(&left);
                for align in [HorizontalAlign::Center, HorizontalAlign::Right] {
                    snap.view.align = align;
                    let aligned = layout(&snap, width, height);
                    let expected_dx = align.offset(avail, content_w);
                    assert_exact_horizontal_shift(&left, &aligned, expected_dx);
                }
            }
        }
    }

    // Dynamic tree growth: adding a deeper agent column reduces spare space and updates dx automatically.
    let mut small_tree = synthetic::snapshot(&[Spec::live(None, 0)]);
    small_tree.session.platform = None;
    small_tree.view.align = HorizontalAlign::Right;

    let mut deeper_tree = synthetic::snapshot(&[Spec::live(None, 0), Spec::live(Some(0), 1)]);
    deeper_tree.session.platform = None;
    deeper_tree.view.align = HorizontalAlign::Right;

    let f_small = layout(&small_tree, 160, 30);
    let f_deep = layout(&deeper_tree, 160, 30);
    assert!(
        f_small.graph.root.unwrap().x > f_deep.graph.root.unwrap().x,
        "wider tree should start further left when right-aligned so nothing clips"
    );
    // Both must touch the exact right edge of the inner graph area.
    let right_edge = |f: &Frame| {
        let b = f.block(Region::Graph).unwrap();
        let right_col = b
            .lines
            .iter()
            .map(|l| width_by_grapheme(l) as u16)
            .max()
            .unwrap_or(0);
        (right_col, b.area.width)
    };
    let (r_small, w_small) = right_edge(&f_small);
    let (r_deep, w_deep) = right_edge(&f_deep);
    assert_eq!(r_small, w_small, "small tree right-aligned to inner edge");
    assert_eq!(r_deep, w_deep, "deeper tree right-aligned to inner edge");
}

// ---------------------------------------------------------------- event loop integration

struct Virtual {
    now: Duration,
    base: DateTime<Utc>,
    script: VecDeque<(Duration, Touch)>,
}

impl Virtual {
    fn new(script: Vec<(u64, Touch)>) -> Self {
        Self {
            now: Duration::ZERO,
            base: now(),
            script: script
                .into_iter()
                .map(|(ms, t)| (Duration::from_millis(ms), t))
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
                let (when, touch) = self.script.pop_front().expect("step");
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
    let mut env = Virtual::new(script);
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

fn box_left_column(buf: &Buffer) -> usize {
    buffer_lines(buf)
        .iter()
        .filter_map(|line| {
            // Find the inner box top-left corner `╭` (ignoring outer outline at col 0).
            line.char_indices()
                .skip(1)
                .find(|&(_, c)| c == '╭')
                .map(|(byte_idx, _)| width_by_grapheme(&line[..byte_idx]))
        })
        .min()
        .expect("root box top-left corner present")
}

#[test]
fn a_s_d_align_in_event_loop_and_preserve_alignment_across_boxes_only_toggle() {
    let (_tmp, transcript) = copy_idle_session();

    let (_, buf_left) = run_script(&transcript, vec![(250, Touch::character('q'))]);
    let (_, buf_center) = run_script(
        &transcript,
        vec![(250, Touch::character('s')), (350, Touch::character('q'))],
    );
    let (_, buf_right) = run_script(
        &transcript,
        vec![(250, Touch::character('d')), (350, Touch::character('q'))],
    );

    let col_left = box_left_column(&buf_left);
    let col_center = box_left_column(&buf_center);
    let col_right = box_left_column(&buf_right);
    assert!(
        col_left < col_center && col_center < col_right,
        "expected left ({col_left}) < center ({col_center}) < right ({col_right})"
    );

    // Pressing `a` returns byte-for-byte to the original Left buffer.
    let (_, buf_back_left) = run_script(
        &transcript,
        vec![
            (250, Touch::character('d')),
            (300, Touch::character('a')),
            (350, Touch::character('q')),
        ],
    );
    assert_eq!(buf_back_left, buf_left);

    // Uppercase and Ctrl variants do not alter alignment.
    let (_, buf_ignored) = run_script(
        &transcript,
        vec![
            (250, Touch::character('s')),
            (280, Touch::character('A')),
            (290, Touch::character('D')),
            (300, Touch::ctrl('a')),
            (310, Touch::ctrl('d')),
            (350, Touch::character('q')),
        ],
    );
    assert_eq!(buf_ignored, buf_center);

    // Alignment works in boxes-only mode AND is preserved when toggling `b` on and off.
    let (_, buf_boxes_right) = run_script(
        &transcript,
        vec![
            (250, Touch::character('d')),
            (300, Touch::character('b')),
            (350, Touch::character('q')),
        ],
    );
    assert_eq!(
        box_left_column(&buf_boxes_right),
        col_right,
        "right alignment preserved when entering boxes-only"
    );
    let boxes_text = buffer_lines(&buf_boxes_right).join("\n");
    assert!(!boxes_text.contains("cwd "), "top bar hidden in boxes-only");
    assert!(
        !boxes_text.contains("tokens "),
        "footer hidden in boxes-only"
    );

    // Toggle `b` back off: stays right-aligned and matches `buf_right` verbatim.
    let (_, buf_roundtrip) = run_script(
        &transcript,
        vec![
            (250, Touch::character('d')),
            (300, Touch::character('b')),
            (350, Touch::character('b')),
            (400, Touch::character('q')),
        ],
    );
    assert_eq!(
        buf_roundtrip, buf_right,
        "toggling boxes-only on and off preserves alignment"
    );
}

#[test]
fn console_commands_with_a_s_d_do_not_change_alignment() {
    let (_tmp, transcript) = copy_idle_session();

    // Start centered (`s`), then run `/color default` (contains `d` and `a`) and `/color auto`
    // (contains `a`): alignment must remain centered, and outline color follows the command.
    let mut script = vec![(250, Touch::character('s')), (300, Touch::character('/'))];
    let mut t = 310;
    for c in "color default".chars() {
        script.push((t, Touch::character(c)));
        t += 5;
    }
    script.push((
        t,
        Touch::Key {
            key: Key::Enter,
            ctrl: false,
        },
    ));
    t += 20;
    script.push((t, Touch::character('/')));
    t += 10;
    for c in "color auto".chars() {
        script.push((t, Touch::character(c)));
        t += 5;
    }
    script.push((
        t,
        Touch::Key {
            key: Key::Enter,
            ctrl: false,
        },
    ));
    script.push((t + 30, Touch::character('q')));

    let (_, buf_center) = run_script(
        &transcript,
        vec![(250, Touch::character('s')), (350, Touch::character('q'))],
    );
    let (outcome, buf_after_console) = run_script(&transcript, script);
    assert_eq!(outcome.code, 0);
    assert_eq!(
        box_left_column(&buf_after_console),
        box_left_column(&buf_center),
        "typing `a`/`d` in console commands must not change box alignment"
    );
    assert_eq!(
        buf_after_console[(0, 0)].fg,
        theme::outline_color(&Theme::default(), None),
        "color auto restored theme outline"
    );

    // Same check with `color red` (contains `d`) while centered in boxes-only mode.
    let mut script2 = vec![
        (250, Touch::character('b')),
        (270, Touch::character('s')),
        (300, Touch::character('/')),
    ];
    let mut t2 = 310;
    for c in "color red".chars() {
        script2.push((t2, Touch::character(c)));
        t2 += 5;
    }
    script2.push((
        t2,
        Touch::Key {
            key: Key::Enter,
            ctrl: false,
        },
    ));
    script2.push((t2 + 30, Touch::character('q')));
    let (outcome2, buf2) = run_script(&transcript, script2);
    assert_eq!(outcome2.code, 0);
    assert_eq!(
        box_left_column(&buf2),
        box_left_column(&buf_center),
        "typing `d` in `/color red` inside boxes-only must keep Center alignment"
    );
    assert_eq!(
        buf2[(0, 0)].fg,
        theme::outline_color(&Theme::default(), Some(&SessionColor::Red)),
    );
}
