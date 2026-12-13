//! Antigravity Swarm TUI visuals: Queen Bee coordinator, tinted per-worker
//! pixel-art bees, lifecycle states (working / waiting / stopped / unknown),
//! hierarchical tree preservation (depth 2+), non-swarm non-regression, and
//! graceful degradation across narrow/short terminal sizes.

mod common;

use chrono::{DateTime, TimeDelta, Utc};
use monitor::tui::console::Console;
use monitor::tui::draw::{draw, draw_with_gfx};
use monitor::tui::frame::{Frame, Region, graphemes_with_width, width_by_grapheme};
use monitor::tui::graph::{FrameNode, Shape, Stage};
use monitor::tui::layout::{MainSession, Snapshot, View, layout, layout_with_stage};
use monitor::tui::swarm_art::{
    CLAUDE_LEAD_PALETTE, CROWN_BRIGHT, HORN_IVORY, MINI_BEE_WIDTH, MascotKind, PaletteKey,
    PaletteTone, QUEEN_PALETTE, SLEEP_MUTED, SPRITE_HEIGHT, SPRITE_WIDTH, STOPPED_COLOR, SpriteKey,
    SpriteVariant, WORKER_PALETTES, WORKING_GREEN, active_mascot, effective_worker_palette,
    is_swarm_session, monster_palette, rasterize_sprite_rgba, worker_palette,
};
use monitor::tui::term_gfx::kitty_image_id;
use monitor::tui::theme::{Role, Theme};
use monitor_domain::{
    AgentId, AgentMeta, AgentNode, LogEntry, LogKind, Origin, SessionPlatform, Tokens, Tree,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkerState {
    Working,
    Waiting,
    Stopped,
    Unknown,
}

struct NodeSpec<'a> {
    id: &'a str,
    parent: Option<&'a str>,
    kind: Option<&'a str>,
    description: Option<&'a str>,
    model: Option<&'a str>,
    state: WorkerState,
}

fn fixed_now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).expect("valid instant")
}

fn build_snapshot(
    platform: Option<SessionPlatform>,
    busy: bool,
    advisor: Option<&str>,
    specs: &[NodeSpec<'_>],
    logs: Vec<LogEntry>,
) -> Snapshot {
    let now = fixed_now();
    let nodes: Vec<AgentNode> = specs
        .iter()
        .map(|s| AgentNode {
            id: AgentId::new(s.id),
            meta: Some(AgentMeta {
                kind: s.kind.map(str::to_owned),
                description: s.description.map(str::to_owned),
                tool_use_id: None,
                depth: None,
                parent: s.parent.map(AgentId::new),
                model: s.model.map(str::to_owned),
                finished: (s.state == WorkerState::Waiting).then_some(true),
                stopped_by_user: (s.state == WorkerState::Stopped).then_some(true),
            }),
            meta_mtime: None,
            transcript_mtime: (s.state == WorkerState::Working)
                .then(|| now - TimeDelta::seconds(1)),
        })
        .collect();
    let tree = Tree::build(
        &nodes,
        &HashMap::new(),
        &HashMap::new(),
        now,
        TimeDelta::seconds(300),
    );
    Snapshot {
        session: MainSession {
            id: Some("swarm-session-1234".into()),
            title: None,
            directory: Some("/work/agent-monitor".into()),
            git_branch: Some("feat/swarm-ui".into()),
            version: Some("2.1.0".into()),
            platform,
            model: Some("gemini-4-neon-high".into()),
            effort: Some("high".into()),
            advisor: advisor.map(str::to_owned),
            busy,
        },
        counts: tree.counts(),
        tree,
        log_entries: logs,
        tokens: Tokens::ZERO,
        warnings: Vec::new(),
        config_warnings: Vec::new(),
        unrecognized: 0,
        malformed: 0,
        view: View::default(),
        theme: Theme::default(),
        now,
        cpu: Some(1.2),
        tick: 0,
        graph_height: None,
        session_color: None,
        console: Console::Closed,
    }
}

fn sample_swarm_snapshot() -> Snapshot {
    let now = fixed_now();
    let specs = [
        NodeSpec {
            id: "w-cli-dev",
            parent: None,
            kind: Some("swarm"),
            description: Some("cli-dev"),
            model: Some("gemini-4-neon-high"),
            state: WorkerState::Waiting,
        },
        NodeSpec {
            id: "w-discovery",
            parent: None,
            kind: Some("swarm"),
            description: Some("discovery-dev"),
            model: Some("gemini-4-neon-high"),
            state: WorkerState::Working,
        },
        NodeSpec {
            id: "w-monitor",
            parent: None,
            kind: Some("swarm"),
            description: Some("monitor"),
            model: Some("gemini-4-hydrogen-high"),
            state: WorkerState::Stopped,
        },
        NodeSpec {
            id: "w-tree-dev",
            parent: None,
            kind: Some("swarm"),
            description: Some("swarm-tree-dev"),
            model: Some("gemini-4-neon-high"),
            state: WorkerState::Working,
        },
        NodeSpec {
            id: "w-unknown",
            parent: None,
            kind: Some("swarm"),
            description: Some("scout"),
            model: None,
            state: WorkerState::Unknown,
        },
    ];
    let logs = vec![
        LogEntry {
            timestamp: now,
            seq: 1,
            origin: Origin::Main,
            kind: LogKind::Tool,
            text: "swarm add workers".into(),
        },
        LogEntry {
            timestamp: now,
            seq: 2,
            origin: Origin::Subagent(AgentId::new("w-discovery")),
            kind: LogKind::Tool,
            text: "read discovery.rs".into(),
        },
    ];
    build_snapshot(Some(SessionPlatform::Antigravity), true, None, &specs, logs)
}

fn drawn_buffer(frame: &Frame) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(frame.width, frame.height)).expect("term");
    terminal.draw(|f| draw(f, frame)).expect("draw");
    terminal.backend().buffer().clone()
}

fn slice_cells(line: &str, start_col: usize, width: usize) -> String {
    let mut out = String::new();
    let mut x = 0;
    for (g, w) in graphemes_with_width(line) {
        if x >= start_col + width {
            break;
        }
        if x >= start_col {
            out.push_str(g);
        }
        x += w;
    }
    out
}

fn node_text(frame: &Frame, node: &FrameNode) -> Vec<String> {
    let block = frame.block(Region::Graph).expect("graph");
    (0..node.area.height)
        .map(|r| {
            let line = &block.lines[(node.area.y - block.area.y + r) as usize];
            slice_cells(
                line,
                (node.area.x - block.area.x) as usize,
                node.area.width as usize,
            )
        })
        .collect()
}

fn root_text(frame: &Frame) -> Vec<String> {
    let block = frame.block(Region::Graph).expect("graph");
    let root = frame.graph.root.expect("root");
    (0..root.height)
        .map(|r| {
            let line = &block.lines[(root.y - block.area.y + r) as usize];
            slice_cells(line, (root.x - block.area.x) as usize, root.width as usize)
        })
        .collect()
}

fn assert_frame_geometry(frame: &Frame) {
    let (rx, ry): (u16, u16) = if frame.outline.is_some() {
        (2, 1)
    } else {
        (0, 0)
    };
    let mut y = ry;
    for b in &frame.blocks {
        assert_eq!(b.area.y, y, "{:?} y mismatch", b.region);
        assert_eq!(b.area.x, rx, "{:?} x mismatch", b.region);
        assert_eq!(b.area.width, frame.width - 2 * rx);
        assert!(b.lines.len() <= b.area.height as usize);
        for line in &b.lines {
            assert!(
                width_by_grapheme(line) <= b.area.width as usize,
                "{:?} overflow ({} > {}): {line:?}",
                b.region,
                width_by_grapheme(line),
                b.area.width
            );
        }
        y += b.area.height;
    }
    assert_eq!(y, frame.height - ry);
    for p in &frame.graph.pixel_cells {
        assert!(
            p.x < frame.width && p.y < frame.height,
            "pixel cell out of bounds: {p:?} for {}x{}",
            frame.width,
            frame.height
        );
    }
    for sp in &frame.graph.sprite_placements {
        assert!(
            sp.col + sp.cols <= frame.width && sp.row + sp.rows <= frame.height,
            "sprite placement out of bounds: {sp:?} for {}x{}",
            frame.width,
            frame.height
        );
    }
}

#[test]
fn swarm_visuals_activate_only_for_antigravity_with_swarm_kind() {
    let swarm_snap = sample_swarm_snapshot();
    assert!(is_swarm_session(&swarm_snap));
    let swarm_frame = layout(&swarm_snap, 140, 45);
    assert!(swarm_frame.text(Region::Graph).contains("coordinator"));
    assert!(swarm_frame.text(Region::Graph).contains('♛'));
    assert!(!swarm_frame.graph.pixel_cells.is_empty());

    // Claude Code session WITHOUT any agents renders `main session` + uncrowned Claude octopus.
    let claude_empty = build_snapshot(
        Some(SessionPlatform::ClaudeCode),
        true,
        None,
        &[],
        Vec::new(),
    );
    assert!(!is_swarm_session(&claude_empty));
    assert_eq!(active_mascot(&claude_empty), None);
    let claude_empty_frame = layout(&claude_empty, 140, 40);
    assert!(
        claude_empty_frame
            .text(Region::Graph)
            .contains("main session")
    );
    assert!(!claude_empty_frame.text(Region::Graph).contains('♛'));
    assert_eq!(claude_empty_frame.graph.sprite_placements.len(), 1);
    assert_eq!(
        claude_empty_frame.graph.sprite_placements[0].sprite.palette,
        PaletteKey::ClaudeLead
    );
    assert_eq!(
        claude_empty_frame.graph.sprite_placements[0].sprite.variant,
        SpriteVariant::OctopusAgentWorking0
    );

    // Claude Code session WITH agents activates Octopus unified tree (NOT Bee Swarm).
    let claude_snap = build_snapshot(
        Some(SessionPlatform::ClaudeCode),
        true,
        None,
        &[NodeSpec {
            id: "c1",
            parent: None,
            kind: Some("Explore"),
            description: Some("scan repo"),
            model: Some("claude-sonnet-4-5"),
            state: WorkerState::Working,
        }],
        Vec::new(),
    );
    assert!(!is_swarm_session(&claude_snap));
    assert_eq!(active_mascot(&claude_snap), Some(MascotKind::Octopus));
    let claude_frame = layout(&claude_snap, 140, 40);
    let claude_graph = claude_frame.text(Region::Graph);
    assert!(!claude_graph.contains("main session"), "{claude_graph}");
    assert!(claude_graph.contains("claude ♛"), "{claude_graph}");
    assert!(!claude_graph.contains("coordinator"), "{claude_graph}");
    assert_eq!(
        claude_frame.graph.root.expect("claude root").x,
        claude_frame.block(Region::Graph).expect("graph").area.x
    );
    assert!(!claude_frame.graph.pixel_cells.is_empty());
    assert!(!claude_frame.graph.sprite_placements.is_empty());

    // Regular Antigravity session without any kind == "swarm" node must NOT activate Swarm visuals
    // (it renders `main session` + blue chibi Monster without crown or bees, and tinted Monsters for regular subagents).
    let regular_ag = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        None,
        &[NodeSpec {
            id: "ag1",
            parent: None,
            kind: Some("Explore"),
            description: Some("scan repo"),
            model: Some("gemini-4-neon-high"),
            state: WorkerState::Working,
        }],
        Vec::new(),
    );
    assert!(!is_swarm_session(&regular_ag));
    let ag_frame = layout(&regular_ag, 140, 40);
    assert!(ag_frame.text(Region::Graph).contains("main session"));
    assert!(!ag_frame.text(Region::Graph).contains('♛'));
    assert_eq!(ag_frame.graph.sprite_placements.len(), 2);
    assert_eq!(
        ag_frame.graph.sprite_placements[0].sprite.palette,
        PaletteKey::Google
    );
    assert_eq!(
        ag_frame.graph.sprite_placements[0].sprite.variant,
        SpriteVariant::MonsterAgentWorking0
    );
    assert_eq!(
        ag_frame.graph.sprite_placements[1].sprite.palette,
        PaletteKey::for_worker("ag1", monitor_domain::AgentState::Running)
    );
    assert_eq!(
        ag_frame.graph.sprite_placements[1].sprite.variant,
        SpriteVariant::MonsterAgentWorking0
    );

    // Unknown platform with kind == "swarm" must NOT activate Swarm visuals.
    let unknown_plat = build_snapshot(
        None,
        true,
        None,
        &[NodeSpec {
            id: "u1",
            parent: None,
            kind: Some("swarm"),
            description: Some("worker"),
            model: None,
            state: WorkerState::Working,
        }],
        Vec::new(),
    );
    assert!(!is_swarm_session(&unknown_plat));
}

#[test]
fn coordinator_queen_bee_renders_crown_half_blocks_and_session_info() {
    let snap = sample_swarm_snapshot();
    let frame = layout(&snap, 140, 45);
    assert_frame_geometry(&frame);
    let root_lines = root_text(&frame);
    let joined = root_lines.join("\n");

    // Coordinator title + crown badge + busy glyph, model, effort graphic (no redundant 3rd status line).
    assert_eq!(root_lines.len(), 4, "coordinator must be 4 rows:\n{joined}");
    assert!(root_lines[0].contains("coordinator ♛"), "{joined}");
    assert!(root_lines[0].contains('⠋'), "{joined}");
    assert!(joined.contains("model:"), "{joined}");
    assert!(joined.contains("gem-4-neon"), "{joined}");
    assert!(joined.contains("effort:"), "{joined}");
    assert!(joined.contains("▮▮▮▯▯ high"), "{joined}");
    assert!(!joined.contains("● working"), "{joined}");
    assert!(!joined.contains("○ waiting"), "{joined}");
    // Pixel-art half-block bee silhouette present inside the coordinator card.
    assert!(
        joined.contains('▀') && joined.contains('▄') && joined.contains('█'),
        "queen bee half-blocks missing:\n{joined}"
    );

    // Drawn buffer paints gold coordinator border/crown and RGB half-block fg/bg cells.
    let buf = drawn_buffer(&frame);
    let root = frame.graph.root.expect("root");
    assert_eq!(buf[(root.x, root.y)].fg, QUEEN_PALETTE.accent);

    let mut saw_crown_rgb = false;
    let mut saw_half_block_fg_bg = false;
    for y in root.y..root.y + root.height {
        for x in root.x..root.x + root.width {
            let cell = &buf[(x, y)];
            if cell.fg == CROWN_BRIGHT {
                saw_crown_rgb = true;
            }
            if cell.symbol() == "▀"
                && matches!(cell.fg, Color::Rgb(_, _, _))
                && matches!(cell.bg, Color::Rgb(_, _, _))
            {
                saw_half_block_fg_bg = true;
            }
        }
    }
    assert!(saw_crown_rgb, "queen bee gold crown color missing");
    assert!(
        saw_half_block_fg_bg,
        "queen bee half-block dual fg/bg pixel cell missing"
    );

    // Idle coordinator shows `○` in the top border instead of a redundant body status line.
    let mut idle_snap = snap;
    idle_snap.session.busy = false;
    let idle_lines = root_text(&layout(&idle_snap, 140, 45));
    let idle_root = idle_lines.join("\n");
    assert_eq!(idle_lines.len(), 4, "{idle_root}");
    assert!(idle_lines[0].contains("coordinator ♛ ○"), "{idle_root}");
    assert!(!idle_root.contains("○ waiting"), "{idle_root}");
}

#[test]
fn alive_worker_bees_display_lifecycle_states_and_per_worker_colors_while_killed_are_excluded() {
    let snap = sample_swarm_snapshot();
    let frame = layout(&snap, 140, 50);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.stage, Stage::Full);
    // `w-monitor` is Interrupted (killed) with no alive descendants, so it is excluded from the live tree.
    assert_eq!(
        frame.graph.nodes.len(),
        4,
        "only the 4 alive swarm workers render in the live tree"
    );
    assert!(
        frame
            .graph
            .nodes
            .iter()
            .all(|n| n.id.as_str() != "w-monitor"),
        "killed worker w-monitor must not appear in live tree nodes"
    );
    let graph_text = frame.text(Region::Graph);
    assert!(!graph_text.contains("× stopped"), "{graph_text}");
    assert!(!graph_text.contains("monitor"), "{graph_text}");

    let buf = drawn_buffer(&frame);
    let by_id = |id: &str| {
        frame
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == id)
            .expect(id)
    };

    // 1. Running worker (`discovery-dev`): awake bee, solid border, animated spinner in title + `model:` / `status: working`, vibrant border+label.
    let running = by_id("w-discovery");
    let running_lines = node_text(&frame, running);
    let running_txt = running_lines.join("\n");
    assert!(
        running_lines[0].contains("discovery-dev ⠋"),
        "{running_txt}"
    );
    assert!(running_lines[1].contains("model:"), "{running_txt}");
    assert!(running_lines[1].contains("gem-4-neon"), "{running_txt}");
    assert!(
        running_lines[2].contains("status: working"),
        "{running_txt}"
    );
    assert!(running_txt.contains('▀') && running_txt.contains('█'));
    assert!(!running_txt.contains(" z "));
    assert_eq!(
        buf[(running.area.x, running.area.y)].fg,
        worker_palette("discovery-dev").accent
    );

    // 2. Waiting worker (`cli-dev`, Completed): sleeping `z` mark above head, `○` in title + `status: waiting`, vibrant border color.
    let waiting = by_id("w-cli-dev");
    let waiting_lines = node_text(&frame, waiting);
    let waiting_txt = waiting_lines.join("\n");
    assert!(waiting_lines[0].contains("cli-dev ○"), "{waiting_txt}");
    assert!(waiting_lines[1].contains("model:"), "{waiting_txt}");
    assert!(
        waiting_lines[2].contains("status: waiting"),
        "{waiting_txt}"
    );
    assert!(
        waiting_lines[1].contains('z'),
        "sleeping worker must show `z` above bee head:\n{waiting_txt}"
    );
    assert_eq!(
        buf[(waiting.area.x, waiting.area.y)].fg,
        worker_palette("cli-dev").accent
    );

    // 3. Unknown worker (`scout`, no model): muted bee, `?` in title, `role:   swarm`, `status: unknown`.
    let unknown = by_id("w-unknown");
    let unknown_lines = node_text(&frame, unknown);
    let unknown_txt = unknown_lines.join("\n");
    assert!(unknown_lines[0].contains("scout ?"), "{unknown_txt}");
    assert!(unknown_lines[1].contains("role:   swarm"), "{unknown_txt}");
    assert!(
        unknown_lines[2].contains("status: unknown"),
        "{unknown_txt}"
    );
    assert_eq!(
        buf[(unknown.area.x, unknown.area.y)].fg,
        effective_worker_palette("scout", monitor_domain::AgentState::Unknown).accent
    );

    // Legend & footer still count killed/stopped workers even when excluded from the live tree.
    let legend = frame.text(Region::Legend);
    assert!(legend.contains("♛ coordinator"), "{legend}");
    assert!(legend.contains("● 2 working"), "{legend}");
    assert!(legend.contains("○ 1 waiting"), "{legend}");
    assert!(legend.contains("× 1 stopped"), "{legend}");
    let footer = frame.text(Region::Footer);
    assert!(footer.contains("stopped 1"), "{footer}");

    // Log actors use coordinator gold and worker accent color.
    let log_text = frame.text(Region::Log);
    assert!(log_text.contains("coordinator"), "{log_text}");
    assert!(log_text.contains("discovery-dev"), "{log_text}");
    let log_block = frame.block(Region::Log).expect("log");
    let mut saw_coord_gold = false;
    let mut saw_worker_accent = false;
    let disc_accent = worker_palette("discovery-dev").accent;
    for y in log_block.area.y..log_block.area.y + log_block.area.height {
        for x in log_block.area.x..log_block.area.x + log_block.area.width {
            let fg = buf[(x, y)].fg;
            if fg == QUEEN_PALETTE.accent {
                saw_coord_gold = true;
            }
            if fg == disc_accent {
                saw_worker_accent = true;
            }
        }
    }
    assert!(saw_coord_gold, "coordinator log actor should be gold");
    assert!(saw_worker_accent, "worker log actor should match bee color");

    // Verify working/waiting status colors exist in graph highlights, and stopped color is in legend.
    assert!(
        frame
            .graph
            .highlights
            .iter()
            .any(|h| h.color == WORKING_GREEN)
    );
    assert!(
        frame
            .graph
            .highlights
            .iter()
            .any(|h| h.color == SLEEP_MUTED)
    );
    assert!(frame.highlights.iter().any(|h| h.color == STOPPED_COLOR));
}

#[test]
fn all_waiting_swarm_workers_remain_visible_without_empty_placeholder() {
    let snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        false,
        None,
        &[
            NodeSpec {
                id: "w1",
                parent: None,
                kind: Some("swarm"),
                description: Some("alpha"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Waiting,
            },
            NodeSpec {
                id: "w2",
                parent: None,
                kind: Some("swarm"),
                description: None, // falls back to short id `w2`
                model: None,
                state: WorkerState::Waiting,
            },
        ],
        Vec::new(),
    );
    let frame = layout(&snap, 120, 30);
    assert_frame_geometry(&frame);
    let graph = frame.text(Region::Graph);
    assert_eq!(frame.graph.nodes.len(), 2);
    assert!(graph.contains("alpha"), "{graph}");
    assert!(graph.contains("w2"), "fallback to short id:\n{graph}");
    assert!(!graph.contains("(no agents running)"), "{graph}");
}

#[test]
fn hierarchical_swarm_tree_renders_depth_2_helpers_and_connectors() {
    let snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        Some("gemini-4-pro"),
        &[
            NodeSpec {
                id: "w-lead",
                parent: None,
                kind: Some("swarm"),
                description: Some("lead-dev"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "w-helper",
                parent: Some("w-lead"),
                kind: Some("swarm"),
                description: Some("helper-bee"),
                model: Some("gemini-4-hydrogen-high"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "sub-explore",
                parent: Some("w-lead"),
                kind: Some("Explore"),
                description: Some("inspect layout"),
                model: Some("gemini-4-flash"),
                state: WorkerState::Working,
            },
        ],
        Vec::new(),
    );

    let frame = layout(&snap, 160, 40);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.stage, Stage::Full);
    assert_eq!(frame.graph.total_columns, 2);
    assert_eq!(frame.graph.visible_columns, 2);
    assert_eq!(frame.graph.nodes.len(), 3);

    let lead = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "w-lead")
        .expect("lead");
    let helper = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "w-helper")
        .expect("helper");
    let explore = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "sub-explore")
        .expect("explore");

    assert_eq!(lead.column, 1);
    assert_eq!(helper.column, 2);
    assert_eq!(explore.column, 2);
    assert!(helper.area.x > lead.area.x + lead.area.width);
    assert!(explore.area.x == helper.area.x);

    // Verify tree connectors (`•`, branch trunk, `┈`, `▶`) arrive at every node's vertical center.
    let buf = drawn_buffer(&frame);
    for node in &frame.graph.nodes {
        let (ax, ay) = node.arrow;
        assert_eq!(ax, node.area.x - 1);
        assert_eq!(ay, node.area.vertical_center());
        assert_eq!(buf[(ax, ay)].symbol(), "▶");
        assert_eq!(buf[(ax - 1, ay)].symbol(), "┈");
    }

    // Both swarm helper and non-swarm nested subagent appear in the rendered graph.
    let graph_text = frame.text(Region::Graph);
    assert!(graph_text.contains("lead-dev"), "{graph_text}");
    assert!(graph_text.contains("helper-bee"), "{graph_text}");
    assert!(graph_text.contains("inspect layout"), "{graph_text}");
}

#[test]
fn swarm_degrades_gracefully_across_tight_heights_and_narrow_widths() {
    let snap = sample_swarm_snapshot();

    // Tall & wide -> Stage::Full (compact 4-line bee cards with 5x2 sprites).
    assert_eq!((SPRITE_WIDTH, SPRITE_HEIGHT), (5, 2));
    let full = layout(&snap, 140, 45);
    assert_eq!(full.graph.stage, Stage::Full);
    assert_eq!(full.graph.node_height, 4);
    assert_eq!(full.graph.hidden, 0);

    // Medium height on a wide terminal: 4 alive workers * 4 = 16 lines overflows 1 column,
    // so horizontal multi-column split (2+2 = 8 + 1 bus = 9 lines) keeps Stage::Full!
    let wrapped = layout(&snap, 120, 22);
    assert_frame_geometry(&wrapped);
    assert_eq!(wrapped.graph.stage, Stage::Full);
    assert_eq!(wrapped.graph.node_height, 4);
    assert_eq!(wrapped.graph.wrap_columns, 2);
    assert_eq!(wrapped.graph.hidden, 0);

    // Same medium height on a 1-column-only width (fit < 2 for Stage::Full):
    // 4 * 4 = 16 won't fit in 13 graph lines, so it degrades cleanly to Stage::NoName (4 * 3 = 12).
    let compact = layout(&snap, 70, 22);
    assert_frame_geometry(&compact);
    assert_eq!(compact.graph.stage, Stage::NoName);
    assert_eq!(compact.graph.node_height, 3);
    assert_eq!(compact.graph.wrap_columns, 1);
    assert_eq!(compact.graph.hidden, 0);
    assert!(
        !compact.graph.pixel_cells.is_empty(),
        "compact 3-line cards still render micro-bees"
    );

    // Explicitly test every forced stage renders cleanly without panicking.
    for stage in Stage::ALL {
        let f = layout_with_stage(&snap, 120, 40, Some(stage));
        assert_frame_geometry(&f);
        let _ = drawn_buffer(&f);
    }

    // Stress sweep over tiny, narrow, and wide dimensions with non-ASCII / CJK / emoji worker names.
    let unicode_snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        Some("gemini-4-pro"),
        &[
            NodeSpec {
                id: "u1",
                parent: None,
                kind: Some("swarm"),
                description: Some("日本語🐝ワーカー"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "u2",
                parent: Some("u1"),
                kind: Some("swarm"),
                description: Some("ação-worker-long-name-exceeds-card"),
                model: Some("gemini-4-hydrogen"),
                state: WorkerState::Waiting,
            },
            NodeSpec {
                id: "u3",
                parent: None,
                kind: Some("swarm"),
                description: Some("stopped-bee"),
                model: None,
                state: WorkerState::Stopped,
            },
        ],
        Vec::new(),
    );

    for width in [1u16, 4, 8, 12, 16, 20, 28, 40, 60, 80, 120, 180] {
        for height in [1u16, 4, 8, 12, 16, 24, 40] {
            let f = layout(&unicode_snap, width, height);
            assert_frame_geometry(&f);
            let _ = drawn_buffer(&f);
        }
    }
}

#[test]
fn working_bee_flutters_wing_across_ticks_while_waiting_bee_stays_still() {
    let snap = sample_swarm_snapshot();
    let f0 = layout(&snap.clone().with_tick(0), 140, 50);
    let f1 = layout(&snap.with_tick(1), 140, 50);

    let find = |f: &Frame, id: &str| {
        let n = f
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == id)
            .expect(id);
        node_text(f, n)
    };

    // Working bee (`discovery-dev`) flutters its wing on row 1 of the card across ticks.
    assert_ne!(find(&f0, "w-discovery")[1], find(&f1, "w-discovery")[1]);
    // Waiting bee (`cli-dev`) remains peacefully asleep across ticks.
    assert_eq!(find(&f0, "w-cli-dev"), find(&f1, "w-cli-dev"));
}

#[test]
fn agy_swarm_fixture_observer_renders_queen_and_workers_in_tui_buffer() {
    use common::{TempDir, copy_dir, fixture, mtime_ago};
    use monitor::auto_discovery::detect_with_root;
    use monitor::discovery::{SourceChoice, antigravity_transcript_path};
    use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
    use std::collections::HashSet;
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    const SWARM_IDS: [&str; 6] = [
        "90000000-0000-4000-8000-000000000000",
        "90000000-0000-4000-8000-000000000001",
        "90000000-0000-4000-8000-000000000002",
        "90000000-0000-4000-8000-000000000003",
        "90000000-0000-4000-8000-000000000004",
        "90000000-0000-4000-8000-000000000005",
    ];

    let tmp = TempDir::new();
    let root = tmp.path().join("agy");
    copy_dir(&fixture("agy_swarm"), &root);
    for id in SWARM_IDS {
        mtime_ago(&antigravity_transcript_path(&root, id), 2);
    }

    let staleness = STALENESS_INTERVAL
        .to_std()
        .unwrap_or(Duration::from_secs(300));
    let detection = detect_with_root(
        &root,
        SourceChoice::Auto,
        Path::new("/Users/dev/proj-swarm"),
        None,
        SystemTime::now(),
        staleness,
    )
    .expect("detect agy_swarm session");
    assert!(detection.active);
    assert_eq!(detection.chosen.session.as_str(), SWARM_IDS[0]);

    let (_poller, observer) = Observer::start_for_session(
        &detection.chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("start observer for agy_swarm");

    let snap = Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
    assert!(
        is_swarm_session(&snap),
        "agy_swarm fixture must activate Swarm visuals"
    );

    let frame = layout(&snap, 160, 50);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.stage, Stage::Full);
    // `code-scout` (Interrupted, no children) is excluded from the live tree; 4 alive nodes remain.
    assert_eq!(frame.graph.nodes.len(), 4);
    assert!(
        frame
            .graph
            .nodes
            .iter()
            .all(|n| n.id.as_str() != SWARM_IDS[1]),
        "killed worker code-scout must not be rendered in live tree"
    );

    let buf = drawn_buffer(&frame);
    let graph_block = frame.block(Region::Graph).expect("graph");
    let graph_text = frame.text(Region::Graph);
    assert!(!graph_text.contains("main session"), "{graph_text}");
    assert!(!graph_text.contains("code-scout"), "{graph_text}");
    assert!(!graph_text.contains("× stopped"), "{graph_text}");

    // Queen Bee (`coordinator ♛`) rendered directly at column 0 of the graph pane with gold border,
    // crown color, and pixel art, reclaiming full horizontal width.
    let root_area = frame.graph.root.expect("coordinator root");
    assert_eq!(
        root_area.x, graph_block.area.x,
        "coordinator root must start at column 0 of graph pane: {root_area:?}"
    );

    let root_joined = root_text(&frame).join("\n");
    assert!(root_joined.contains("coordinator ♛"), "{root_joined}");
    assert!(
        root_joined.contains('▀') && root_joined.contains('▄') && root_joined.contains('█'),
        "queen bee sprite missing:\n{root_joined}"
    );
    assert_eq!(buf[(root_area.x, root_area.y)].fg, QUEEN_PALETTE.accent);
    let mut saw_crown = false;
    let mut saw_pixel = false;
    for y in root_area.y..root_area.y + root_area.height {
        for x in root_area.x..root_area.x + root_area.width {
            let cell = &buf[(x, y)];
            if cell.fg == CROWN_BRIGHT {
                saw_crown = true;
            }
            if cell.symbol() == "▀"
                && matches!(cell.fg, Color::Rgb(_, _, _))
                && matches!(cell.bg, Color::Rgb(_, _, _))
            {
                saw_pixel = true;
            }
        }
    }
    assert!(saw_crown, "queen bee crown color missing from buffer");
    assert!(
        saw_pixel,
        "queen bee half-block RGB cell missing from buffer"
    );

    let node_by_id = |id: &str| {
        frame
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == id)
            .expect(id)
    };

    // Alive workers: `monitor` (waiting), `discovery-dev` (working), `helper-auditor` (working).
    let monitor = node_by_id(SWARM_IDS[2]);
    let monitor_lines = node_text(&frame, monitor);
    let monitor_txt = monitor_lines.join("\n");
    assert!(monitor_lines[0].contains("monitor ○"), "{monitor_txt}");
    assert!(monitor_lines[1].contains("model:"), "{monitor_txt}");
    assert!(
        monitor_lines[2].contains("status: waiting"),
        "{monitor_txt}"
    );
    assert!(
        monitor_lines[1].contains('z'),
        "waiting worker should display sleeping `z`:\n{monitor_txt}"
    );
    let monitor_fg = buf[(monitor.area.x, monitor.area.y)].fg;
    assert_eq!(monitor_fg, worker_palette("monitor").accent);

    let dev = node_by_id(SWARM_IDS[3]);
    let dev_lines = node_text(&frame, dev);
    let dev_txt = dev_lines.join("\n");
    assert!(dev_lines[0].contains("discovery-dev ⠋"), "{dev_txt}");
    assert!(dev_lines[2].contains("status: working"), "{dev_txt}");
    assert!(!dev_txt.contains(" z "));
    let dev_fg = buf[(dev.area.x, dev.area.y)].fg;
    assert_eq!(dev_fg, worker_palette("discovery-dev").accent);

    let helper = node_by_id(SWARM_IDS[4]);
    let helper_lines = node_text(&frame, helper);
    let helper_txt = helper_lines.join("\n");
    assert!(helper_lines[0].contains("helper-auditor ⠋"), "{helper_txt}");
    assert!(helper_lines[2].contains("status: working"), "{helper_txt}");
    let helper_fg = buf[(helper.area.x, helper.area.y)].fg;
    assert_eq!(helper_fg, worker_palette("helper-auditor").accent);

    // Non-swarm child (`Path Verifier`) under `discovery-dev` renders at depth 2 with spinner card.
    let verifier = node_by_id(SWARM_IDS[5]);
    assert_eq!(helper.column, 2);
    assert_eq!(verifier.column, 2);
    let verifier_txt = node_text(&frame, verifier).join("\n");
    assert!(verifier_txt.contains("research"), "{verifier_txt}");
    assert!(verifier_txt.contains("Path Verifier"), "{verifier_txt}");
    assert!(verifier_txt.contains('⠋'), "{verifier_txt}");

    // Distinct colors across worker cards and coordinator in the rendered buffer.
    let distinct_colors: HashSet<Color> = [
        buf[(root_area.x, root_area.y)].fg,
        monitor_fg,
        dev_fg,
        helper_fg,
    ]
    .into_iter()
    .collect();
    assert!(
        distinct_colors.len() >= 3,
        "expected distinct colors across coordinator and swarm workers, got {distinct_colors:?}"
    );

    let legend = frame.text(Region::Legend);
    assert!(legend.contains("♛ coordinator"), "{legend}");
    assert!(legend.contains("● 2 working"), "{legend}");
    assert!(legend.contains("○ 1 waiting"), "{legend}");
    assert!(legend.contains("× 1 stopped"), "{legend}");
    let footer = frame.text(Region::Footer);
    assert!(footer.contains("stopped 1"), "{footer}");
}

#[test]
fn unified_swarm_renders_coordinator_at_column_zero_without_duplicate_session_card() {
    let snap = sample_swarm_snapshot();
    let frame = layout(&snap, 120, 45);
    assert_frame_geometry(&frame);

    let graph_block = frame.block(Region::Graph).expect("graph");
    let buf = drawn_buffer(&frame);
    let coord_root = frame.graph.root.expect("coordinator root");
    let graph_text = frame.text(Region::Graph);

    assert!(!graph_text.contains("main session"), "{graph_text}");
    assert_eq!(coord_root.x, graph_block.area.x);
    assert_eq!(buf[(coord_root.x, coord_root.y)].fg, QUEEN_PALETTE.accent);

    let root_joined = root_text(&frame).join("\n");
    assert!(root_joined.contains("coordinator ♛"), "{root_joined}");
    assert!(root_joined.contains("gem-4-neon"), "{root_joined}");
    assert!(root_joined.contains("▮▮▮▯▯ high"), "{root_joined}");

    for node in &frame.graph.nodes {
        assert!(node.area.x > coord_root.x + coord_root.width);
    }
    assert!(!frame.graph.pixel_cells.is_empty());
}

#[test]
fn unified_swarm_renders_regular_non_swarm_subagents_and_swarm_workers_under_coordinator() {
    let snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        Some("gemini-4-pro"),
        &[
            NodeSpec {
                id: "reg-1",
                parent: None,
                kind: Some("Explore"),
                description: Some("scan codebase"),
                model: Some("gemini-4-flash"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "reg-2",
                parent: Some("reg-1"),
                kind: Some("Plan"),
                description: Some("draft design"),
                model: Some("gemini-4-pro"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "sw-1",
                parent: None,
                kind: Some("swarm"),
                description: Some("swarm-worker"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Working,
            },
        ],
        Vec::new(),
    );

    let frame = layout(&snap, 180, 40);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.nodes.len(), 3);

    let graph_block = frame.block(Region::Graph).expect("graph");
    let buf = drawn_buffer(&frame);
    let coord_root = frame.graph.root.expect("coordinator root");
    let graph_text = frame.text(Region::Graph);

    assert!(!graph_text.contains("main session"), "{graph_text}");
    assert_eq!(coord_root.x, graph_block.area.x);

    let by_id = |id: &str| {
        frame
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == id)
            .expect(id)
    };
    let reg1 = by_id("reg-1");
    let reg2 = by_id("reg-2");
    let sw1 = by_id("sw-1");

    // Both regular non-swarm subagents and swarm workers sit in the unified tree under `coordinator ♛`.
    assert!(reg1.area.x > coord_root.x + coord_root.width);
    assert!(reg2.area.x > reg1.area.x + reg1.area.width);
    assert_eq!(reg1.column, 1);
    assert_eq!(reg2.column, 2);
    assert!(sw1.area.x > coord_root.x + coord_root.width);
    assert_eq!(sw1.column, 1);

    // Arrows point cleanly at every node in the unified tree.
    for node in [reg1, reg2, sw1] {
        let (ax, ay) = node.arrow;
        assert_eq!(ax, node.area.x - 1);
        assert_eq!(buf[(ax, ay)].symbol(), "▶");
    }

    // Regular subagents render as vibrant Monster cards (`task:`) while swarm workers stay Bees (`status:`).
    let reg1_txt = node_text(&frame, reg1).join("\n");
    let reg2_txt = node_text(&frame, reg2).join("\n");
    assert!(reg1_txt.contains("scan codebase"), "{reg1_txt}");
    assert!(reg2_txt.contains("draft design"), "{reg2_txt}");
    assert_eq!(
        buf[(reg1.area.x, reg1.area.y)].fg,
        worker_palette("reg-1").accent
    );
    assert_eq!(
        buf[(reg2.area.x, reg2.area.y)].fg,
        worker_palette("reg-2").accent
    );
    assert!(frame.graph.sprite_placements.iter().any(|p| {
        p.sprite.variant == SpriteVariant::MonsterAgentWorking0
            && p.sprite.palette
                == PaletteKey::for_worker("reg-1", monitor_domain::AgentState::Running)
    }));
    assert!(frame.graph.sprite_placements.iter().any(|p| {
        p.sprite.variant == SpriteVariant::MonsterAgentWorking0
            && p.sprite.palette
                == PaletteKey::for_worker("reg-2", monitor_domain::AgentState::Running)
    }));
    let sw1_lines = node_text(&frame, sw1);
    let sw1_txt = sw1_lines.join("\n");
    assert!(sw1_lines[0].contains("swarm-worker ⠋"), "{sw1_txt}");
    assert!(sw1_lines[2].contains("status: working"), "{sw1_txt}");
    assert_eq!(
        buf[(sw1.area.x, sw1.area.y)].fg,
        worker_palette("swarm-worker").accent
    );
    assert!(frame.graph.sprite_placements.iter().any(|p| {
        p.sprite.variant == SpriteVariant::WorkerWorking0
            && p.sprite.palette
                == PaletteKey::for_worker("swarm-worker", monitor_domain::AgentState::Running)
    }));
}

#[test]
fn killed_swarm_worker_excluded_unless_passthrough_for_alive_child() {
    let snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        None,
        &[
            NodeSpec {
                id: "w-dead-leaf",
                parent: None,
                kind: Some("swarm"),
                description: Some("dead-leaf"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Stopped,
            },
            NodeSpec {
                id: "w-dead-parent",
                parent: None,
                kind: Some("swarm"),
                description: Some("dead-lead"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Stopped,
            },
            NodeSpec {
                id: "w-alive-child",
                parent: Some("w-dead-parent"),
                kind: Some("swarm"),
                description: Some("alive-helper"),
                model: Some("gemini-4-hydrogen-high"),
                state: WorkerState::Working,
            },
        ],
        Vec::new(),
    );

    let frame = layout(&snap, 160, 40);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.stage, Stage::Full);
    assert_eq!(frame.graph.nodes.len(), 2);

    // Dead leaf is completely excluded from the live tree.
    assert!(
        frame
            .graph
            .nodes
            .iter()
            .all(|n| n.id.as_str() != "w-dead-leaf")
    );
    let graph_text = frame.text(Region::Graph);
    assert!(!graph_text.contains("dead-leaf"), "{graph_text}");

    // Dead parent with an alive child is kept ONLY as a standard dimmed dashed passthrough ancestor.
    let dead_parent = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "w-dead-parent")
        .expect("dead parent passthrough");
    assert_eq!(dead_parent.shape, Shape::Passthrough);
    assert_eq!(dead_parent.column, 1);
    let parent_txt = node_text(&frame, dead_parent).join("\n");
    assert!(parent_txt.contains('┆'), "{parent_txt}");
    assert!(parent_txt.contains("stopped · dead-lead"), "{parent_txt}");
    assert!(
        !parent_txt.contains('█'),
        "passthrough dead parent must not render a bee sprite:\n{parent_txt}"
    );
    let buf = drawn_buffer(&frame);
    assert_eq!(
        buf[(dead_parent.area.x, dead_parent.area.y)].fg,
        Theme::default().color(Role::Dim)
    );

    // Alive child remains connected at column 2 as a full working bee card.
    let alive_child = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "w-alive-child")
        .expect("alive child");
    assert_eq!(alive_child.shape, Shape::Active);
    assert_eq!(alive_child.column, 2);
    let child_lines = node_text(&frame, alive_child);
    let child_txt = child_lines.join("\n");
    assert!(child_lines[0].contains("alive-helper ⠋"), "{child_txt}");
    assert!(child_lines[2].contains("status: working"), "{child_txt}");

    // Legend and footer count both killed workers (`dead-leaf` and `dead-lead`).
    let legend = frame.text(Region::Legend);
    assert!(legend.contains("● 1 working"), "{legend}");
    assert!(legend.contains("× 2 stopped"), "{legend}");
    let footer = frame.text(Region::Footer);
    assert!(footer.contains("active 1"), "{footer}");
    assert!(footer.contains("stopped 2"), "{footer}");
}

#[test]
fn all_killed_swarm_workers_shows_coordinator_with_no_active_workers_note() {
    let snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        false,
        None,
        &[
            NodeSpec {
                id: "k1",
                parent: None,
                kind: Some("swarm"),
                description: Some("killed-1"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Stopped,
            },
            NodeSpec {
                id: "k2",
                parent: None,
                kind: Some("swarm"),
                description: Some("killed-2"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Stopped,
            },
        ],
        Vec::new(),
    );
    assert!(is_swarm_session(&snap));

    let frame = layout(&snap, 120, 30);
    assert_frame_geometry(&frame);
    assert!(frame.graph.nodes.is_empty());

    let graph = frame.text(Region::Graph);
    assert!(!graph.contains("main session"), "{graph}");
    assert!(graph.contains("coordinator ♛"), "{graph}");
    assert!(graph.contains("(no active workers)"), "{graph}");
    assert!(!graph.contains("killed-1"), "{graph}");
    assert!(!graph.contains("killed-2"), "{graph}");

    let legend = frame.text(Region::Legend);
    assert!(legend.contains("● 0 working"), "{legend}");
    assert!(legend.contains("○ 0 waiting"), "{legend}");
    assert!(legend.contains("× 2 stopped"), "{legend}");
}

#[test]
fn unified_swarm_degrades_gracefully_at_narrow_and_boundary_widths() {
    let with_regular_snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        None,
        &[
            NodeSpec {
                id: "reg",
                parent: None,
                kind: Some("Explore"),
                description: Some("scan"),
                model: Some("gemini-4-flash"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "sw",
                parent: None,
                kind: Some("swarm"),
                description: Some("bee-1"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Working,
            },
        ],
        Vec::new(),
    );

    // Narrow through wide widths all render cleanly as a single unified tree (no `main session` / ` │ `).
    for width in [1u16, 4, 8, 12, 16, 20, 28, 40, 55, 59] {
        for height in [1u16, 4, 8, 12, 24] {
            let f = layout(&with_regular_snap, width, height);
            assert_frame_geometry(&f);
            let _ = drawn_buffer(&f);
            if width >= 14 && height >= 10 {
                let g = f.text(Region::Graph);
                assert!(!g.contains("main session"), "{width}x{height}:\n{g}");
            }
        }
    }

    // At 60x24, unified tree renders `coordinator ♛` + both regular and swarm nodes.
    let boundary = layout(&with_regular_snap, 60, 24);
    assert_frame_geometry(&boundary);
    let _ = drawn_buffer(&boundary);
    let g = boundary.text(Region::Graph);
    assert!(!g.contains("main session"), "{g}");
    assert!(g.contains("♛"), "{g}");
    assert!(g.contains("bee-1"), "{g}");
    assert!(g.contains("scan"), "{g}");
    assert_eq!(boundary.graph.nodes.len(), 2);

    // At 90x24, unified tree renders Stage::Full nodes.
    let mid = layout(&with_regular_snap, 90, 24);
    assert_frame_geometry(&mid);
    let mg = mid.text(Region::Graph);
    assert!(!mg.contains("main session"), "{mg}");
    assert!(mg.contains("scan"), "{mg}");
    assert!(mg.contains("coord"), "{mg}");
    assert!(mg.contains("♛"), "{mg}");
    assert!(mg.contains("bee-1"), "{mg}");

    // At 150x24, full `coordinator ♛` title fits at column 0.
    let wide = layout(&with_regular_snap, 150, 24);
    assert_frame_geometry(&wide);
    let wg = wide.text(Region::Graph);
    assert!(!wg.contains("main session"), "{wg}");
    assert!(wg.contains("coordinator ♛"), "{wg}");
}

#[test]
fn single_worker_aligns_coordinator_and_worker_to_4_rows() {
    let snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        false,
        None,
        &[NodeSpec {
            id: "w-monitor",
            parent: None,
            kind: Some("swarm"),
            description: Some("monitor"),
            model: Some("gemini-4-hydrogen-high"),
            state: WorkerState::Waiting,
        }],
        Vec::new(),
    );

    let frame = layout(&snap, 140, 30);
    assert_frame_geometry(&frame);

    let graph_block = frame.block(Region::Graph).expect("graph");
    let coord_root = frame.graph.root.expect("coordinator root");
    let monitor = &frame.graph.nodes[0];
    let buf = drawn_buffer(&frame);

    // Exact 4-row alignment across coordinator ♛ (at column 0) and single worker (`monitor`).
    assert!(!frame.text(Region::Graph).contains("main session"));
    assert_eq!(graph_block.area.height, 4);
    assert_eq!(coord_root.x, graph_block.area.x);
    assert_eq!(coord_root.y, graph_block.area.y);
    assert_eq!(coord_root.height, 4);
    assert_eq!(monitor.area.y, graph_block.area.y);
    assert_eq!(monitor.area.height, 4);
    assert_eq!(buf[(graph_block.area.x, graph_block.area.y)].symbol(), "╭");
    assert_eq!(
        buf[(graph_block.area.x, graph_block.area.y + 3)].symbol(),
        "╰"
    );

    // Straight horizontal connector at the shared center row (`y + 1`).
    let (ax, ay) = monitor.arrow;
    assert_eq!(ay, graph_block.area.y + 1);
    assert_eq!(buf[(ax, ay)].symbol(), "▶");
    assert_eq!(buf[(ax - 1, ay)].symbol(), "┈");
    assert_eq!(buf[(ax - 2, ay)].symbol(), "┈");
    assert_eq!(buf[(ax - 3, ay)].symbol(), "•");

    // Coordinator mirrors `main session`'s 2 content lines (`model:` and `effort:`) with no 3rd status line.
    let coord_lines = root_text(&frame);
    let coord_joined = coord_lines.join("\n");
    assert_eq!(coord_lines.len(), 4, "{coord_joined}");
    assert!(coord_lines[0].contains("coordinator ♛ ○"), "{coord_joined}");
    assert!(coord_lines[1].contains("model:"), "{coord_joined}");
    assert!(coord_lines[1].contains("gem-4-neon"), "{coord_joined}");
    assert!(coord_lines[2].contains("effort:"), "{coord_joined}");
    assert!(coord_lines[2].contains("▮▮▮▯▯ high"), "{coord_joined}");
    assert!(!coord_joined.contains("○ waiting"), "{coord_joined}");

    // Worker card mirrors `main session`'s `label: value` rows and hugs its content tightly.
    let mon_lines = node_text(&frame, monitor);
    let mon_joined = mon_lines.join("\n");
    assert_eq!(mon_lines.len(), 4, "{mon_joined}");
    assert!(mon_lines[0].contains("monitor ○"), "{mon_joined}");
    assert!(
        mon_lines[1].contains("model:  gem-4-hydrogen"),
        "{mon_joined}"
    );
    assert!(mon_lines[2].contains("status: waiting"), "{mon_joined}");
    assert!(
        monitor.area.width <= 33,
        "worker card should hug its content tightly, got width {}:\n{mon_joined}",
        monitor.area.width
    );
    // At most 1 trailing space inside the right border on the longest content line.
    let trimmed_body = mon_lines[1].trim_end_matches(['│', '┆']);
    let trailing_spaces = trimmed_body.len() - trimmed_body.trim_end_matches(' ').len();
    assert_eq!(trailing_spaces, 1, "{mon_joined}");
}

#[test]
fn advisor_keeps_main_session_and_coordinator_at_identical_5_row_height() {
    let snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        Some("gemini-4-pro"),
        &[NodeSpec {
            id: "w1",
            parent: None,
            kind: Some("swarm"),
            description: Some("worker-1"),
            model: Some("gemini-4-neon-high"),
            state: WorkerState::Working,
        }],
        Vec::new(),
    );

    let frame = layout(&snap, 140, 30);
    assert_frame_geometry(&frame);
    let coord_root = frame.graph.root.expect("coordinator root");
    let graph_block = frame.block(Region::Graph).expect("graph");
    let buf = drawn_buffer(&frame);

    assert_eq!(coord_root.height, 5);
    assert_eq!(coord_root.y, graph_block.area.y);
    assert_eq!(buf[(graph_block.area.x, graph_block.area.y)].symbol(), "╭");
    assert_eq!(
        buf[(graph_block.area.x, graph_block.area.y + 4)].symbol(),
        "╰"
    );

    let coord_joined = root_text(&frame).join("\n");
    assert!(coord_joined.contains("model:"), "{coord_joined}");
    assert!(coord_joined.contains("advisor:"), "{coord_joined}");
    assert!(coord_joined.contains("gem-4-pro"), "{coord_joined}");
    assert!(coord_joined.contains("effort:"), "{coord_joined}");
}

#[test]
fn sprite_placements_track_variants_dual_pane_offsets_stages_and_gfx_suppression() {
    // 1. Unknown-platform sessions emit zero sprite placements; solo platform sessions emit their root icon.
    let unknown_plain = build_snapshot(None, true, None, &[], Vec::new());
    assert!(
        layout(&unknown_plain, 120, 30)
            .graph
            .sprite_placements
            .is_empty()
    );

    let claude_no_agents = build_snapshot(
        Some(SessionPlatform::ClaudeCode),
        true,
        None,
        &[],
        Vec::new(),
    );
    let claude_solo_placements = layout(&claude_no_agents, 120, 30).graph.sprite_placements;
    assert_eq!(claude_solo_placements.len(), 1);
    assert_eq!(
        claude_solo_placements[0].sprite.palette,
        PaletteKey::ClaudeLead
    );
    assert_eq!(
        claude_solo_placements[0].sprite.variant,
        SpriteVariant::OctopusAgentWorking0
    );

    let ag_non_swarm = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        None,
        &[NodeSpec {
            id: "a2",
            parent: None,
            kind: Some("Explore"),
            description: Some("scan"),
            model: Some("gemini-4-neon"),
            state: WorkerState::Working,
        }],
        Vec::new(),
    );
    let ag_solo_placements = layout(&ag_non_swarm, 120, 30).graph.sprite_placements;
    assert_eq!(ag_solo_placements.len(), 2);
    assert_eq!(ag_solo_placements[0].sprite.palette, PaletteKey::Google);
    assert_eq!(
        ag_solo_placements[0].sprite.variant,
        SpriteVariant::MonsterAgentWorking0
    );
    assert_eq!(
        ag_solo_placements[1].sprite.palette,
        PaletteKey::for_worker("a2", monitor_domain::AgentState::Running)
    );
    assert_eq!(
        ag_solo_placements[1].sprite.variant,
        SpriteVariant::MonsterAgentWorking0
    );

    // Claude Code WITH active subagents emits OctopusLead + OctopusAgent sprite placements.
    let claude_with_agents = build_snapshot(
        Some(SessionPlatform::ClaudeCode),
        true,
        None,
        &[NodeSpec {
            id: "a1",
            parent: None,
            kind: Some("Explore"),
            description: Some("scan"),
            model: Some("claude-sonnet-4-6"),
            state: WorkerState::Working,
        }],
        Vec::new(),
    );
    let claude_f0 = layout(&claude_with_agents, 120, 30);
    assert_frame_geometry(&claude_f0);
    assert!(
        claude_f0
            .graph
            .sprite_placements
            .iter()
            .any(|p| p.sprite.palette == PaletteKey::ClaudeLead
                && p.sprite.variant == SpriteVariant::OctopusLeadWorking0)
    );
    assert!(
        claude_f0
            .graph
            .sprite_placements
            .iter()
            .any(|p| p.sprite.palette
                == PaletteKey::for_worker("a1", monitor_domain::AgentState::Running)
                && p.sprite.variant == SpriteVariant::OctopusAgentWorking0)
    );
    let claude_f1 = layout(&claude_with_agents.with_tick(1), 120, 30);
    assert!(
        claude_f1
            .graph
            .sprite_placements
            .iter()
            .any(|p| p.sprite.variant == SpriteVariant::OctopusLeadWorking1)
    );
    assert!(
        claude_f1
            .graph
            .sprite_placements
            .iter()
            .any(|p| p.sprite.variant == SpriteVariant::OctopusAgentWorking1)
    );

    // 2. Swarm dual-pane: QueenWorking0 / QueenWorking1 vs QueenWaiting + worker variants + exact offsets.
    let busy_snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        None,
        &[
            NodeSpec {
                id: "w-work",
                parent: None,
                kind: Some("swarm"),
                description: Some("swarm-align-dev"),
                model: Some("gemini-4-hydrogen-high"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "w-wait",
                parent: None,
                kind: Some("swarm"),
                description: Some("monitor"),
                model: Some("gemini-4-hydrogen-high"),
                state: WorkerState::Waiting,
            },
        ],
        Vec::new(),
    );
    let f_tick0 = layout(&busy_snap, 140, 30);
    assert_frame_geometry(&f_tick0);
    let root = f_tick0.graph.root.expect("root");
    let queen_p = f_tick0
        .graph
        .sprite_placements
        .iter()
        .find(|p| p.sprite.palette == PaletteKey::Queen)
        .expect("queen placement");
    assert_eq!(queen_p.col, root.x + 2);
    assert_eq!(queen_p.row, root.y + 1);
    assert_eq!(queen_p.cols, SPRITE_WIDTH as u16);
    assert_eq!(queen_p.rows, SPRITE_HEIGHT as u16);
    assert_eq!(queen_p.sprite.variant, SpriteVariant::QueenWorking0);

    let f_tick1 = layout(&busy_snap.clone().with_tick(1), 140, 30);
    let queen_p1 = f_tick1
        .graph
        .sprite_placements
        .iter()
        .find(|p| p.sprite.palette == PaletteKey::Queen)
        .expect("queen placement tick 1");
    assert_eq!(queen_p1.sprite.variant, SpriteVariant::QueenWorking1);

    let worker_working = f_tick0
        .graph
        .sprite_placements
        .iter()
        .find(|p| p.sprite.variant == SpriteVariant::WorkerWorking0)
        .expect("working worker placement");
    assert_eq!(
        worker_working.sprite.palette,
        PaletteKey::for_worker("swarm-align-dev", monitor_domain::AgentState::Running)
    );
    let working_node = f_tick0
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "w-work")
        .expect("working node");
    assert_eq!(worker_working.col, working_node.area.x + 2);
    assert_eq!(worker_working.row, working_node.area.y + 1);

    // Idle coordinator emits QueenWaiting.
    let idle_snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        false,
        None,
        &[NodeSpec {
            id: "w-wait",
            parent: None,
            kind: Some("swarm"),
            description: Some("monitor"),
            model: Some("gemini-4-hydrogen-high"),
            state: WorkerState::Waiting,
        }],
        Vec::new(),
    );
    let idle_frame = layout(&idle_snap, 140, 30);
    assert_frame_geometry(&idle_frame);
    let idle_queen = idle_frame
        .graph
        .sprite_placements
        .iter()
        .find(|p| p.sprite.palette == PaletteKey::Queen)
        .expect("idle queen placement");
    assert_eq!(idle_queen.sprite.variant, SpriteVariant::QueenWaiting);
    let idle_worker = idle_frame
        .graph
        .sprite_placements
        .iter()
        .find(|p| p.sprite.palette != PaletteKey::Queen)
        .expect("idle worker placement");
    assert_eq!(idle_worker.sprite.variant, SpriteVariant::WorkerWaiting);

    // 3. Degradation stages: NoName uses 2x1 mini sprites; DescriptionOnly/Mark omit worker sprites.
    let f_noname = layout_with_stage(&idle_snap, 140, 30, Some(Stage::NoName));
    assert_frame_geometry(&f_noname);
    let mini_worker = f_noname
        .graph
        .sprite_placements
        .iter()
        .find(|p| p.sprite.palette != PaletteKey::Queen)
        .expect("mini worker in NoName");
    assert_eq!(mini_worker.cols, MINI_BEE_WIDTH as u16);
    assert_eq!(mini_worker.rows, 1);
    assert_eq!(mini_worker.sprite.variant, SpriteVariant::MiniWorkerWaiting);

    let f_desc = layout_with_stage(&idle_snap, 140, 30, Some(Stage::DescriptionOnly));
    assert!(
        f_desc
            .graph
            .sprite_placements
            .iter()
            .all(|p| p.sprite.palette == PaletteKey::Queen)
    );
    let f_mark = layout_with_stage(&idle_snap, 140, 30, Some(Stage::Mark));
    // Mascot-mode marks carry a 2x1 mini worker sprite each (rich 1-row marks).
    assert!(
        f_mark
            .graph
            .sprite_placements
            .iter()
            .filter(|p| p.sprite.palette != PaletteKey::Queen)
            .all(|p| p.cols == MINI_BEE_WIDTH as u16 && p.rows == 1 && p.sprite.variant.is_mini())
    );

    // 4. draw_with_gfx(..., true) clears placement cells to space `' '` so half-blocks never bleed.
    let mut term = Terminal::new(TestBackend::new(f_tick0.width, f_tick0.height)).expect("term");
    term.draw(|tf| draw_with_gfx(tf, &f_tick0, true))
        .expect("draw_with_gfx");
    let buf = term.backend().buffer();
    for sp in &f_tick0.graph.sprite_placements {
        for r in 0..sp.rows {
            for c in 0..sp.cols {
                assert_eq!(
                    buf[(sp.col + c, sp.row + r)].symbol(),
                    " ",
                    "expected space under suppressed sprite cell at ({}, {})",
                    sp.col + c,
                    sp.row + r
                );
            }
        }
    }
}

fn claude_snapshot(
    busy: bool,
    advisor: Option<&str>,
    specs: &[NodeSpec<'_>],
    logs: Vec<LogEntry>,
) -> Snapshot {
    let mut snap = build_snapshot(
        Some(SessionPlatform::ClaudeCode),
        busy,
        advisor,
        specs,
        logs,
    );
    snap.session.model = Some("claude-opus-4-5".into());
    snap.session.effort = Some("high".into());
    snap
}

#[test]
fn claude_octopus_unified_view_renders_crowned_lead_and_colored_subagents_aligned_at_4_rows() {
    let now = fixed_now();
    let specs = [
        NodeSpec {
            id: "cc-explore",
            parent: None,
            kind: Some("Explore"),
            description: Some("scan auth flow"),
            model: Some("claude-haiku-4-5"),
            state: WorkerState::Working,
        },
        NodeSpec {
            id: "cc-plan",
            parent: Some("cc-explore"),
            kind: None,
            description: Some("draft architecture"),
            model: None,
            state: WorkerState::Working,
        },
        NodeSpec {
            id: "cc-unknown",
            parent: None,
            kind: None,
            description: None,
            model: None,
            state: WorkerState::Unknown,
        },
    ];
    let logs = vec![LogEntry {
        timestamp: now,
        seq: 1,
        origin: Origin::Subagent(AgentId::new("cc-explore")),
        kind: LogKind::Tool,
        text: "rg auth".into(),
    }];
    let snap = claude_snapshot(true, None, &specs, logs);
    assert_eq!(active_mascot(&snap), Some(MascotKind::Octopus));

    let frame = layout(&snap, 160, 45);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.stage, Stage::Full);
    // Only the two Running agents appear in the live Octopus tree; standalone `cc-unknown` is excluded.
    assert_eq!(frame.graph.nodes.len(), 2);

    let graph_block = frame.block(Region::Graph).expect("graph");
    let claude_root = frame.graph.root.expect("claude root");
    let buf = drawn_buffer(&frame);

    // Unified tree: `claude ♛` starts at column 0 aligned at 4 rows (no `main session` or divider).
    let graph_text = frame.text(Region::Graph);
    assert!(!graph_text.contains("main session"), "{graph_text}");
    assert_eq!(claude_root.height, 4);
    assert_eq!(claude_root.x, graph_block.area.x);

    let root_lines = root_text(&frame);
    let root_joined = root_lines.join("\n");
    assert!(root_lines[0].contains("claude ♛ ⠋"), "{root_joined}");
    assert!(root_joined.contains("model:"), "{root_joined}");
    assert!(root_joined.contains("opus-4.5"), "{root_joined}");
    assert!(root_joined.contains("effort:"), "{root_joined}");
    assert!(root_joined.contains("▮▮▮▯▯ high"), "{root_joined}");
    assert!(root_joined.contains('▀') && root_joined.contains('▄'));
    assert_eq!(
        buf[(claude_root.x, claude_root.y)].fg,
        CLAUDE_LEAD_PALETTE.accent
    );

    // Crown bright RGB color appears on the pixel octopus.
    assert!(
        (claude_root.y..claude_root.y + claude_root.height).any(|y| {
            (claude_root.x..claude_root.x + claude_root.width)
                .any(|x| buf[(x, y)].fg == CROWN_BRIGHT)
        })
    );

    let by_id = |id: &str| {
        frame
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == id)
            .expect(id)
    };

    // 1. Explore agent (kind + distinct description -> `model:` + `task:`).
    let explore = by_id("cc-explore");
    assert_eq!(explore.column, 1);
    assert_eq!(explore.area.height, 4);
    let explore_lines = node_text(&frame, explore);
    let explore_txt = explore_lines.join("\n");
    assert!(explore_lines[0].contains("Explore ⠋"), "{explore_txt}");
    assert!(
        explore_lines[1].contains("model:  haiku-4.5"),
        "{explore_txt}"
    );
    assert!(
        explore_lines[2].contains("task:   scan auth flow"),
        "{explore_txt}"
    );
    assert_eq!(
        buf[(explore.area.x, explore.area.y)].fg,
        worker_palette("cc-explore").accent
    );

    // 2. Nested depth-2 agent (no model, description used as title -> `kind:   agent` + `status: working`).
    let plan = by_id("cc-plan");
    assert_eq!(plan.column, 2);
    assert!(plan.area.x > explore.area.x + explore.area.width);
    let plan_lines = node_text(&frame, plan);
    let plan_txt = plan_lines.join("\n");
    assert!(plan_lines[0].contains("draft architecture ⠋"), "{plan_txt}");
    assert!(plan_lines[1].contains("kind:   agent"), "{plan_txt}");
    assert!(plan_lines[2].contains("status: working"), "{plan_txt}");
    let (ax, ay) = plan.arrow;
    assert_eq!(buf[(ax, ay)].symbol(), "▶");
    assert_eq!(buf[(ax - 1, ay)].symbol(), "┈");

    // 3. Standalone Unknown agent is excluded from the live Octopus tree and counted in the legend.
    assert!(
        frame
            .graph
            .nodes
            .iter()
            .all(|n| n.id.as_str() != "cc-unknown"),
        "standalone Unknown agent must not appear in Claude Octopus live tree"
    );
    assert!(!graph_text.contains("cc-unknown"), "{graph_text}");
    let legend = frame.text(Region::Legend);
    assert!(legend.contains("? 1 unknown"), "{legend}");

    // Log actor for `cc-explore` uses its matching Octopus palette accent color.
    let log_block = frame.block(Region::Log).expect("log");
    let explore_accent = worker_palette("cc-explore").accent;
    let saw_log_actor = (log_block.area.y..log_block.area.y + log_block.area.height).any(|y| {
        (log_block.area.x..log_block.area.x + log_block.area.width)
            .any(|x| buf[(x, y)].fg == explore_accent)
    });
    assert!(
        saw_log_actor,
        "Claude subagent log actor must match Octopus palette"
    );

    // Advisor keeps both `main session` and `claude ♛` aligned at 5 rows.
    let advisor_snap = claude_snapshot(true, Some("claude-opus-4-6"), &specs[..1], Vec::new());
    let advisor_frame = layout(&advisor_snap, 160, 40);
    assert_eq!(advisor_frame.graph.root.expect("root").height, 5);
    assert!(root_text(&advisor_frame).join("\n").contains("advisor:"));
}

#[test]
fn claude_octopus_excludes_finished_and_stopped_unless_passthrough_and_counts_in_legend() {
    let snap = claude_snapshot(
        false,
        None,
        &[
            NodeSpec {
                id: "done-leaf",
                parent: None,
                kind: Some("Explore"),
                description: Some("finished-leaf"),
                model: Some("claude-haiku-4-5"),
                state: WorkerState::Waiting,
            },
            NodeSpec {
                id: "stopped-leaf",
                parent: None,
                kind: Some("Plan"),
                description: Some("killed-leaf"),
                model: Some("claude-sonnet-4-5"),
                state: WorkerState::Stopped,
            },
            NodeSpec {
                id: "done-parent",
                parent: None,
                kind: Some("general-purpose"),
                description: Some("parent-done"),
                model: Some("claude-sonnet-4-5"),
                state: WorkerState::Waiting,
            },
            NodeSpec {
                id: "active-child",
                parent: Some("done-parent"),
                kind: Some("Explore"),
                description: Some("live-child"),
                model: Some("claude-haiku-4-5"),
                state: WorkerState::Working,
            },
        ],
        Vec::new(),
    );

    let frame = layout(&snap, 160, 40);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.stage, Stage::Full);
    // Only `done-parent` (passthrough) + `active-child` (active) remain in the live tree.
    assert_eq!(frame.graph.nodes.len(), 2);
    let graph_text = frame.text(Region::Graph);
    assert!(!graph_text.contains("finished-leaf"), "{graph_text}");
    assert!(!graph_text.contains("killed-leaf"), "{graph_text}");

    let parent = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "done-parent")
        .expect("passthrough parent");
    assert_eq!(parent.shape, Shape::Passthrough);
    assert_eq!(parent.area.height, 4);
    let parent_txt = node_text(&frame, parent).join("\n");
    assert!(parent_txt.contains('┆'), "{parent_txt}");
    assert!(parent_txt.contains("done · parent-done"), "{parent_txt}");

    let child = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "active-child")
        .expect("active child");
    assert_eq!(child.shape, Shape::Active);
    assert_eq!(child.column, 2);
    assert_eq!(child.area.height, 4);

    // Legend & footer count all active (1), done (2), and stopped (1).
    let legend = frame.text(Region::Legend);
    assert!(legend.contains("♛ claude"), "{legend}");
    assert!(legend.contains("● 1 working"), "{legend}");
    assert!(legend.contains("✓ 2 done"), "{legend}");
    assert!(legend.contains("× 1 stopped"), "{legend}");
    let legend_block = frame.block(Region::Legend).expect("legend");
    let buf = drawn_buffer(&frame);
    assert_eq!(
        buf[(legend_block.area.x, legend_block.area.y)].fg,
        CLAUDE_LEAD_PALETTE.body
    );

    let footer = frame.text(Region::Footer);
    assert!(footer.contains("active 1"), "{footer}");
    assert!(footer.contains("done 2"), "{footer}");
    assert!(footer.contains("stopped 1"), "{footer}");
}

#[test]
fn claude_octopus_excludes_unknown_unless_passthrough_and_does_not_degrade_to_mark() {
    // Part 1: standalone unknown leaf is excluded; unknown parent with a Running child
    // remains strictly as a dimmed dashed passthrough.
    let snap = claude_snapshot(
        true,
        None,
        &[
            NodeSpec {
                id: "unknown-leaf",
                parent: None,
                kind: Some("Explore"),
                description: Some("stale-leaf"),
                model: Some("claude-haiku-4-5"),
                state: WorkerState::Unknown,
            },
            NodeSpec {
                id: "unknown-parent",
                parent: None,
                kind: Some("Plan"),
                description: Some("parent-unknown"),
                model: Some("claude-sonnet-4-5"),
                state: WorkerState::Unknown,
            },
            NodeSpec {
                id: "live-child",
                parent: Some("unknown-parent"),
                kind: Some("Explore"),
                description: Some("active-child"),
                model: Some("claude-haiku-4-5"),
                state: WorkerState::Working,
            },
        ],
        Vec::new(),
    );

    let frame = layout(&snap, 160, 40);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.stage, Stage::Full);
    assert_eq!(frame.graph.nodes.len(), 2);
    assert_eq!(frame.graph.hidden, 0);

    let graph_text = frame.text(Region::Graph);
    assert!(!graph_text.contains("stale-leaf"), "{graph_text}");

    let parent = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "unknown-parent")
        .expect("unknown passthrough parent");
    assert_eq!(parent.shape, Shape::Passthrough);
    let parent_txt = node_text(&frame, parent).join("\n");
    assert!(parent_txt.contains('┆'), "{parent_txt}");
    assert!(
        parent_txt.contains("unknown · parent-unknown"),
        "{parent_txt}"
    );

    let child = frame
        .graph
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "live-child")
        .expect("active child");
    assert_eq!(child.shape, Shape::Active);

    let legend = frame.text(Region::Legend);
    assert!(legend.contains("● 1 working"), "{legend}");
    assert!(legend.contains("? 2 unknown"), "{legend}");

    // Part 2: 10 Unknown agents + 2 Running agents must render ONLY the 2 Running agents
    // in Stage::Full with zero hidden agents (no degradation to Stage::Mark, no `+N active not shown`).
    let mut many_specs: Vec<NodeSpec> = (0..10)
        .map(|i| NodeSpec {
            id: Box::leak(format!("stale-{i}").into_boxed_str()),
            parent: None,
            kind: Some("Explore"),
            description: Some("old dead agent"),
            model: Some("claude-haiku-4-5"),
            state: WorkerState::Unknown,
        })
        .collect();
    many_specs.push(NodeSpec {
        id: "live-a",
        parent: None,
        kind: Some("Explore"),
        description: Some("scan repo"),
        model: Some("claude-haiku-4-5"),
        state: WorkerState::Working,
    });
    many_specs.push(NodeSpec {
        id: "live-b",
        parent: None,
        kind: Some("Plan"),
        description: Some("write plan"),
        model: Some("claude-sonnet-4-5"),
        state: WorkerState::Working,
    });

    let many_snap = claude_snapshot(true, None, &many_specs, Vec::new());
    let many_frame = layout(&many_snap, 160, 40);
    assert_frame_geometry(&many_frame);
    assert_eq!(many_frame.graph.stage, Stage::Full);
    assert_eq!(many_frame.graph.nodes.len(), 2);
    assert_eq!(many_frame.graph.hidden, 0);
    let many_graph_text = many_frame.text(Region::Graph);
    assert!(
        !many_graph_text.contains("active not shown"),
        "{many_graph_text}"
    );
    assert!(
        !many_graph_text.contains("old dead agent"),
        "{many_graph_text}"
    );
    assert!(many_graph_text.contains("scan repo"), "{many_graph_text}");
    assert!(many_graph_text.contains("write plan"), "{many_graph_text}");
    let many_legend = many_frame.text(Region::Legend);
    assert!(many_legend.contains("● 2 working"), "{many_legend}");
    assert!(many_legend.contains("? 10 unknown"), "{many_legend}");
}

#[test]
fn claude_octopus_zero_active_shows_lead_and_no_active_agents_note() {
    let snap = claude_snapshot(
        false,
        None,
        &[NodeSpec {
            id: "done-only",
            parent: None,
            kind: Some("Explore"),
            description: Some("finished-task"),
            model: Some("claude-haiku-4-5"),
            state: WorkerState::Waiting,
        }],
        Vec::new(),
    );
    assert_eq!(active_mascot(&snap), Some(MascotKind::Octopus));

    let frame = layout(&snap, 120, 30);
    assert_frame_geometry(&frame);
    assert!(frame.graph.nodes.is_empty());

    let graph = frame.text(Region::Graph);
    assert!(!graph.contains("main session"), "{graph}");
    assert!(graph.contains("claude ♛ ○"), "{graph}");
    assert!(graph.contains("(no active agents)"), "{graph}");
    assert!(!graph.contains("finished-task"), "{graph}");
    // Idle lead octopus shows sleeping `z` in half-block sprite and emits OctopusLeadWaiting.
    assert!(root_text(&frame)[1].contains('z'));
    assert!(frame.graph.sprite_placements.iter().any(|p| {
        p.sprite.palette == PaletteKey::ClaudeLead
            && p.sprite.variant == SpriteVariant::OctopusLeadWaiting
    }));

    let legend = frame.text(Region::Legend);
    assert!(legend.contains("♛ claude"), "{legend}");
    assert!(legend.contains("● 0 working"), "{legend}");
    assert!(legend.contains("✓ 1 done"), "{legend}");
    assert!(!legend.contains("stopped"), "{legend}");
}

#[test]
fn claude_octopus_sprites_have_unique_kitty_ids_and_clean_narrow_degradation() {
    // 1. Every Bee + Octopus sprite & palette combination produces a unique Kitty ID >= 100_000.
    let all_variants = [
        SpriteVariant::QueenWorking0,
        SpriteVariant::QueenWorking1,
        SpriteVariant::QueenWaiting,
        SpriteVariant::WorkerWorking0,
        SpriteVariant::WorkerWorking1,
        SpriteVariant::WorkerWaiting,
        SpriteVariant::WorkerStopped,
        SpriteVariant::MiniQueen,
        SpriteVariant::MiniWorkerWorking0,
        SpriteVariant::MiniWorkerWorking1,
        SpriteVariant::MiniWorkerWaiting,
        SpriteVariant::MiniWorkerStopped,
        SpriteVariant::OctopusLeadWorking0,
        SpriteVariant::OctopusLeadWorking1,
        SpriteVariant::OctopusLeadWaiting,
        SpriteVariant::OctopusAgentWorking0,
        SpriteVariant::OctopusAgentWorking1,
        SpriteVariant::OctopusAgentWaiting,
        SpriteVariant::OctopusAgentStopped,
        SpriteVariant::MiniOctopusLead,
        SpriteVariant::MiniOctopusWorking0,
        SpriteVariant::MiniOctopusWorking1,
        SpriteVariant::MiniOctopusWaiting,
        SpriteVariant::MiniOctopusStopped,
        SpriteVariant::MonsterAgentWorking0,
        SpriteVariant::MonsterAgentWorking1,
        SpriteVariant::MonsterAgentWaiting,
        SpriteVariant::MonsterAgentStopped,
        SpriteVariant::MiniMonsterWorking0,
        SpriteVariant::MiniMonsterWorking1,
        SpriteVariant::MiniMonsterWaiting,
        SpriteVariant::MiniMonsterStopped,
    ];
    let mut palettes = vec![PaletteKey::Queen, PaletteKey::ClaudeLead];
    for idx in 0..WORKER_PALETTES.len() as u8 {
        for tone in [
            PaletteTone::Vibrant,
            PaletteTone::Muted,
            PaletteTone::Dimmed,
        ] {
            palettes.push(PaletteKey::Worker { index: idx, tone });
        }
    }
    let mut ids = std::collections::HashSet::new();
    for p in palettes {
        for v in all_variants {
            let id = kitty_image_id(SpriteKey {
                variant: v,
                palette: p,
            });
            assert!(id >= 100_000);
            assert!(ids.insert(id), "collision on Kitty image ID {id}");
        }
    }
    for v in [
        SpriteVariant::OctopusLeadWorking0,
        SpriteVariant::OctopusLeadWorking1,
        SpriteVariant::OctopusLeadWaiting,
        SpriteVariant::OctopusAgentWorking0,
        SpriteVariant::OctopusAgentWorking1,
        SpriteVariant::OctopusAgentWaiting,
        SpriteVariant::OctopusAgentStopped,
    ] {
        let rgba = rasterize_sprite_rgba(SpriteKey {
            variant: v,
            palette: PaletteKey::ClaudeLead,
        });
        assert_eq!((rgba.width, rgba.height), (80, 64));
        assert!(rgba.rgba.iter().any(|&b| b != 0));
    }

    // 2. Narrow terminal degradation (< 56 cols down to 1x1) and forced stages never panic or overflow.
    let snap = claude_snapshot(
        true,
        None,
        &[
            NodeSpec {
                id: "cc-1",
                parent: None,
                kind: Some("Explore"),
                description: Some("日本語🐙タスク"),
                model: Some("claude-sonnet-4-5"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "cc-2",
                parent: Some("cc-1"),
                kind: Some("Plan"),
                description: Some("long-subagent-name-that-abbreviates"),
                model: Some("claude-opus-4-5"),
                state: WorkerState::Working,
            },
        ],
        Vec::new(),
    );
    for stage in Stage::ALL {
        let f = layout_with_stage(&snap, 120, 40, Some(stage));
        assert_frame_geometry(&f);
        let _ = drawn_buffer(&f);
    }
    for width in [1u16, 4, 8, 12, 20, 28, 40, 55, 59, 60, 100] {
        for height in [1u16, 4, 8, 12, 20, 30] {
            let f = layout(&snap, width, height);
            assert_frame_geometry(&f);
            let _ = drawn_buffer(&f);
        }
    }

    // draw_with_gfx(..., true) clears Octopus sprite placement cells cleanly.
    let wide = layout(&snap, 140, 30);
    assert!(!wide.graph.sprite_placements.is_empty());
    let mut term = Terminal::new(TestBackend::new(wide.width, wide.height)).expect("term");
    term.draw(|tf| draw_with_gfx(tf, &wide, true))
        .expect("draw_with_gfx");
    let buf = term.backend().buffer();
    for sp in &wide.graph.sprite_placements {
        for r in 0..sp.rows {
            for c in 0..sp.cols {
                assert_eq!(buf[(sp.col + c, sp.row + r)].symbol(), " ");
            }
        }
    }
}

const MARK_NAMES: [&str; 9] = [
    "cli-dev",
    "discovery-dev",
    "monitor",
    "tree-dev",
    "ui-dev",
    "align-dev",
    "docs-dev",
    "qa-dev",
    "scout",
];

fn nine_worker_snapshot(claude: bool, tick: u64) -> Snapshot {
    let specs: Vec<NodeSpec<'_>> = MARK_NAMES
        .iter()
        .enumerate()
        .map(|(k, name)| NodeSpec {
            id: ["w0", "w1", "w2", "w3", "w4", "w5", "w6", "w7", "w8"][k],
            parent: None,
            kind: Some(if claude { name } else { "swarm" }),
            description: Some(name),
            model: Some(if claude {
                "claude-opus-4-5"
            } else {
                "gemini-4-neon-high"
            }),
            state: if claude || k == 1 || k == 3 {
                WorkerState::Working
            } else {
                WorkerState::Waiting
            },
        })
        .collect();
    let mut snap = if claude {
        claude_snapshot(true, None, &specs, Vec::new())
    } else {
        build_snapshot(
            Some(SessionPlatform::Antigravity),
            true,
            None,
            &specs,
            Vec::new(),
        )
    };
    snap.tick = tick;
    snap
}

fn assert_rich_marks(claude: bool) {
    let working = if claude {
        [
            SpriteVariant::MiniOctopusWorking0,
            SpriteVariant::MiniOctopusWorking1,
        ]
    } else {
        [
            SpriteVariant::MiniWorkerWorking0,
            SpriteVariant::MiniWorkerWorking1,
        ]
    };
    let waiting = if claude {
        SpriteVariant::MiniOctopusWaiting
    } else {
        SpriteVariant::MiniWorkerWaiting
    };
    for tick in [0u64, 1] {
        let snap = nine_worker_snapshot(claude, tick);
        let frame = layout_with_stage(&snap, 100, 30, Some(Stage::Mark));
        assert_frame_geometry(&frame);
        let block = frame.block(Region::Graph).expect("graph");
        let mut running = 0;
        let mut sleeping = 0;
        for name in MARK_NAMES {
            let (idx, line) = block
                .lines
                .iter()
                .enumerate()
                .find(|(_, l)| l.contains(name))
                .unwrap_or_else(|| panic!("{name} missing:\n{}", block.lines.join("\n")));
            let row = block.area.y + idx as u16;
            let sp = frame
                .graph
                .sprite_placements
                .iter()
                .find(|p| {
                    p.row == row
                        && !matches!(p.sprite.palette, PaletteKey::Queen | PaletteKey::ClaudeLead)
                })
                .unwrap_or_else(|| panic!("no sprite for {name}"));
            assert_eq!((sp.cols, sp.rows), (2, 1));
            let sx = (sp.col - block.area.x) as usize;
            let after = slice_cells(line, sx + 2, 40);
            assert!(
                after.trim_start().starts_with(name),
                "name clipped/overlapped: {after:?}"
            );
            let is_working = claude || name == "discovery-dev" || name == "tree-dev";
            if is_working {
                assert_eq!(sp.sprite.variant, working[tick as usize % 2]);
                assert!(line.contains("working"), "{line:?}");
                running += 1;
            } else {
                assert_eq!(sp.sprite.variant, waiting);
                assert!(line.contains("waiting"), "{line:?}");
                sleeping += 1;
            }
        }
        assert_eq!((running, sleeping), if claude { (9, 0) } else { (2, 7) });
    }
}

#[test]
fn nine_antigravity_workers_render_rich_one_row_marks() {
    assert_rich_marks(false);
}

#[test]
fn nine_claude_agents_render_rich_one_row_octopus_marks() {
    assert_rich_marks(true);
}

#[test]
fn rich_mark_never_overflows_at_any_width() {
    for claude in [false, true] {
        for w in 1..=60u16 {
            for h in [1u16, 3, 10] {
                let snap = nine_worker_snapshot(claude, 1);
                let frame = layout_with_stage(&snap, w, h, Some(Stage::Mark));
                assert_frame_geometry(&frame);
                let _ = drawn_buffer(&frame);
            }
        }
    }
}

#[test]
fn real_claude_code_fixture_end_to_end_octopus_unified_view_and_dense_marks() {
    use common::{
        TempDir, agent_meta, agent_transcript, agents_dir, copy_session, mtime_ago, rewrite_meta,
    };
    use monitor::auto_discovery::detect_with_root;
    use monitor::discovery::SourceChoice;
    use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
    use monitor::translation::SourceKind;
    use monitor::tui::term_gfx::{GfxSession, GraphicsProtocol};
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let root = tmp.path().join("claude");
    // Grow the fixture to 9 subagents (copies of the real one), 2 running + 7 finished.
    let template = "a1b2c3d4e5f607182";
    let names = MARK_NAMES;
    for (k, name) in names.iter().enumerate() {
        let id = if k == 0 {
            template.to_owned()
        } else {
            format!("a0000000000000{k:03}")
        };
        if k != 0 {
            std::fs::copy(
                agent_transcript(&transcript, template),
                agent_transcript(&transcript, &id),
            )
            .expect("copy agent transcript");
            std::fs::copy(
                agent_meta(&transcript, template),
                agent_meta(&transcript, &id),
            )
            .expect("copy agent meta");
        }
        let running = k == 1 || k == 3;
        rewrite_meta(&transcript, &id, |v| {
            v["description"] = (*name).into();
            v["agentType"] = (*name).into();
            v["finished"] = (!running).into();
        });
        mtime_ago(
            &agent_transcript(&transcript, &id),
            if running { 1 } else { 2 },
        );
    }
    let _ = agents_dir(&transcript);
    mtime_ago(&transcript, 1);

    let staleness = STALENESS_INTERVAL
        .to_std()
        .unwrap_or(Duration::from_secs(300));
    let detection = detect_with_root(
        &root,
        SourceChoice::Auto,
        Path::new("/Users/dev/proj-demo"),
        None,
        SystemTime::now(),
        staleness,
    )
    .expect("detect claude session");
    assert!(detection.active);
    assert_eq!(detection.chosen.source, SourceKind::Claude);

    let (_poller, observer) = Observer::start_for_session(
        &detection.chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("start observer");
    let mut snap =
        Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
    assert_eq!(snap.session.platform, Some(SessionPlatform::ClaudeCode));
    assert_eq!(active_mascot(&snap), Some(MascotKind::Octopus));
    assert!(snap.tree.agents().count() >= 2);

    // Unified tree: `claude ♛` at column 0 + Octopus subagent cards with sprites.
    let frame = layout(&snap, 160, 50);
    assert_frame_geometry(&frame);
    let text = frame.text(Region::Graph);
    assert!(!text.contains("main session"), "{text}");
    assert!(text.contains("claude ♛"), "{text}");
    assert_eq!(
        frame.graph.root.expect("claude root").x,
        frame.block(Region::Graph).expect("graph").area.x
    );
    let variants: Vec<SpriteVariant> = frame
        .graph
        .sprite_placements
        .iter()
        .map(|p| p.sprite.variant)
        .collect();
    assert!(variants.iter().any(|v| matches!(
        v,
        SpriteVariant::OctopusLeadWorking0
            | SpriteVariant::OctopusLeadWorking1
            | SpriteVariant::OctopusLeadWaiting
    )));
    assert!(variants.iter().any(|v| matches!(
        v,
        SpriteVariant::OctopusAgentWorking0 | SpriteVariant::OctopusAgentWorking1
    )));

    // Dense 1-row marks on the real pipeline, both animation frames.
    for tick in [0u64, 1] {
        snap.tick = tick;
        let dense = layout_with_stage(&snap, 100, 30, Some(Stage::Mark));
        assert_frame_geometry(&dense);
        let want = if tick == 0 {
            SpriteVariant::MiniOctopusWorking0
        } else {
            SpriteVariant::MiniOctopusWorking1
        };
        assert!(
            dense
                .graph
                .sprite_placements
                .iter()
                .any(|p| p.sprite.variant == want),
            "tick {tick}: {:?}",
            dense.graph.sprite_placements
        );
        let gtext = dense.text(Region::Graph);
        assert!(
            gtext.contains("discovery-dev") && gtext.contains("tree-dev"),
            "{gtext}"
        );
        assert!(gtext.contains("working"), "{gtext}");
    }

    // Both graphics protocols accept the frame placements.
    for protocol in [GraphicsProtocol::Kitty, GraphicsProtocol::ITerm2] {
        let mut gfx = GfxSession::with_protocol(Vec::<u8>::new(), Some(protocol));
        gfx.sync((frame.width, frame.height), &frame.graph.sprite_placements)
            .expect("sync");
        assert!(!gfx.writer().is_empty());
        let mut term = Terminal::new(TestBackend::new(frame.width, frame.height)).expect("term");
        term.draw(|tf| draw_with_gfx(tf, &frame, true))
            .expect("draw");
        for sp in &frame.graph.sprite_placements {
            for c in 0..sp.cols {
                assert_eq!(term.backend().buffer()[(sp.col + c, sp.row)].symbol(), " ");
            }
        }
    }
}

#[test]
fn stage_noname_animates_spinner_and_mini_sprites_for_bee_and_octopus() {
    let cases = [
        (
            Some(SessionPlatform::Antigravity),
            Some("swarm"),
            "iam-scout",
            SpriteVariant::MiniWorkerWorking0,
            SpriteVariant::MiniWorkerWorking1,
            SpriteVariant::MiniWorkerWaiting,
        ),
        (
            Some(SessionPlatform::ClaudeCode),
            Some("Explore"),
            "scan auth",
            SpriteVariant::MiniOctopusWorking0,
            SpriteVariant::MiniOctopusWorking1,
            SpriteVariant::MiniOctopusWaiting,
        ),
    ];

    for (platform, kind, desc, work0, work1, wait_var) in cases {
        let specs = [
            NodeSpec {
                id: "w-run",
                parent: None,
                kind,
                description: Some(desc),
                model: Some("gemini-4-neon"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "w-wait",
                parent: None,
                kind,
                description: Some("idle-worker"),
                model: Some("gemini-4-neon"),
                state: WorkerState::Waiting,
            },
        ];

        let snap0 = build_snapshot(platform, true, None, &specs, Vec::new()).with_tick(0);
        let snap1 = build_snapshot(platform, true, None, &specs, Vec::new()).with_tick(1);
        let f0 = layout_with_stage(&snap0, 80, 28, Some(Stage::NoName));
        let f1 = layout_with_stage(&snap1, 80, 28, Some(Stage::NoName));

        let run0 = f0
            .graph
            .nodes
            .iter()
            .find(|n| n.id == AgentId::new("w-run"))
            .expect("w-run tick 0");
        let run1 = f1
            .graph
            .nodes
            .iter()
            .find(|n| n.id == AgentId::new("w-run"))
            .expect("w-run tick 1");

        let run0_txt = node_text(&f0, run0).join("\n");
        let run1_txt = node_text(&f1, run1).join("\n");

        // Running worker animates braille spinner across ticks.
        assert!(run0_txt.contains('⠋'), "tick 0 should show ⠋: {run0_txt}");
        assert!(run1_txt.contains('⠙'), "tick 1 should show ⠙: {run1_txt}");
        assert!(
            !run0_txt.contains('●'),
            "must not show static ●: {run0_txt}"
        );

        // Running worker animates 2-frame mini sprite placement across tick=0 and tick=1.
        let placement_variant = |f: &Frame, node: &FrameNode| -> SpriteVariant {
            f.graph
                .sprite_placements
                .iter()
                .find(|p| {
                    p.row == node.area.y + 1
                        && p.col >= node.area.x
                        && p.col < node.area.x + node.area.width
                })
                .expect("sprite placement inside node")
                .sprite
                .variant
        };
        assert_eq!(placement_variant(&f0, run0), work0);
        assert_eq!(placement_variant(&f1, run1), work1);

        // In Antigravity swarm mode, waiting worker stays visible with static ○ and waiting sprite.
        if let Some(wait0) = f0
            .graph
            .nodes
            .iter()
            .find(|n| n.id == AgentId::new("w-wait"))
        {
            let wait0_txt = node_text(&f0, wait0).join("\n");
            assert!(
                wait0_txt.contains('○'),
                "waiting should show ○: {wait0_txt}"
            );
            assert_eq!(placement_variant(&f0, wait0), wait_var);
        }
    }
}

#[test]
fn solo_antigravity_session_renders_gemini_sparkle_without_crown_and_keeps_regular_subagents() {
    use monitor::tui::swarm_art::{GOOGLE_CREATURE_PALETTE, SoloRootIcon, solo_root_icon};

    let busy0 = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        None,
        &[],
        Vec::new(),
    );
    let busy1 = busy0.clone().with_tick(1);
    let idle = build_snapshot(
        Some(SessionPlatform::Antigravity),
        false,
        None,
        &[],
        Vec::new(),
    );

    assert_eq!(active_mascot(&busy0), None);
    assert_eq!(solo_root_icon(&busy0), Some(SoloRootIcon::Gemini));

    let f0 = layout(&busy0, 120, 30);
    let f1 = layout(&busy1, 120, 30);
    let fi = layout(&idle, 120, 30);
    assert_frame_geometry(&f0);
    assert_frame_geometry(&f1);
    assert_frame_geometry(&fi);

    let g0 = f0.text(Region::Graph);
    assert!(g0.contains("main session"), "{g0}");
    assert!(!g0.contains('♛'), "solo gemini must not show crown:\n{g0}");
    assert!(!g0.contains("coordinator"), "{g0}");
    assert_eq!(f0.graph.root.expect("root").height, 4);
    assert_eq!(
        drawn_buffer(&f0)[(f0.graph.root.unwrap().x, f0.graph.root.unwrap().y)].fg,
        GOOGLE_CREATURE_PALETTE.accent
    );
    assert!(!f0.graph.pixel_cells.is_empty());

    let p0 = &f0.graph.sprite_placements[0];
    let p1 = &f1.graph.sprite_placements[0];
    let pi = &fi.graph.sprite_placements[0];
    assert_eq!(p0.sprite.palette, PaletteKey::Google);
    assert_eq!(p0.sprite.variant, SpriteVariant::MonsterAgentWorking0);
    assert_eq!(p1.sprite.variant, SpriteVariant::MonsterAgentWorking1);
    assert_eq!(pi.sprite.variant, SpriteVariant::MonsterAgentWaiting);
    assert!(root_text(&fi)[1].contains('z'));

    // Non-swarm Antigravity session with a regular subagent keeps `main session` + blue chibi Monster
    // on the left and renders the regular subagent as a tinted Monster to the right.
    let with_reg = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        None,
        &[NodeSpec {
            id: "ag-reg",
            parent: None,
            kind: Some("Explore"),
            description: Some("scan repo"),
            model: Some("gemini-4-neon-high"),
            state: WorkerState::Working,
        }],
        Vec::new(),
    );
    assert_eq!(active_mascot(&with_reg), None);
    assert_eq!(solo_root_icon(&with_reg), Some(SoloRootIcon::Gemini));
    let fr = layout(&with_reg, 120, 30);
    assert_frame_geometry(&fr);
    let gr = fr.text(Region::Graph);
    assert!(gr.contains("main session"), "{gr}");
    assert!(!gr.contains('♛'), "{gr}");
    assert!(gr.contains("scan repo"), "{gr}");
    assert_eq!(fr.graph.nodes.len(), 1);
    assert!(fr.graph.nodes[0].area.x > fr.graph.root.unwrap().x + fr.graph.root.unwrap().width);
    assert_eq!(
        fr.graph.sprite_placements[0].sprite.variant,
        SpriteVariant::MonsterAgentWorking0
    );

    // Narrow degradation: mini Monster badge on 16-col width and plain text on < MIN_ROOT_BOX_WIDTH.
    let narrow = layout(&busy0, 18, 12);
    assert_frame_geometry(&narrow);
    assert_eq!(
        narrow.graph.sprite_placements[0].sprite.variant,
        SpriteVariant::MiniMonsterWorking0
    );
    let tiny = layout(&busy0, 5, 12);
    assert_frame_geometry(&tiny);
    assert!(tiny.text(Region::Graph).contains('✦'));
}

#[test]
fn solo_claude_session_renders_uncrowned_octopus_and_unknown_platform_stays_plain() {
    use monitor::tui::swarm_art::{SoloRootIcon, solo_root_icon};

    let busy0 = build_snapshot(
        Some(SessionPlatform::ClaudeCode),
        true,
        None,
        &[],
        Vec::new(),
    );
    let busy1 = busy0.clone().with_tick(1);
    let idle = build_snapshot(
        Some(SessionPlatform::ClaudeCode),
        false,
        None,
        &[],
        Vec::new(),
    );

    assert_eq!(active_mascot(&busy0), None);
    assert_eq!(solo_root_icon(&busy0), Some(SoloRootIcon::Claude));

    let f0 = layout(&busy0, 120, 30);
    let f1 = layout(&busy1, 120, 30);
    let fi = layout(&idle, 120, 30);
    assert_frame_geometry(&f0);
    assert_frame_geometry(&f1);
    assert_frame_geometry(&fi);

    let g0 = f0.text(Region::Graph);
    assert!(g0.contains("main session"), "{g0}");
    assert!(!g0.contains('♛'), "solo claude must not show crown:\n{g0}");
    assert!(!g0.contains("claude ♛"), "{g0}");
    assert_eq!(f0.graph.root.expect("root").height, 4);
    assert_eq!(
        drawn_buffer(&f0)[(f0.graph.root.unwrap().x, f0.graph.root.unwrap().y)].fg,
        CLAUDE_LEAD_PALETTE.accent
    );
    assert!(!f0.graph.pixel_cells.is_empty());

    let p0 = &f0.graph.sprite_placements[0];
    let p1 = &f1.graph.sprite_placements[0];
    let pi = &fi.graph.sprite_placements[0];
    assert_eq!(p0.sprite.palette, PaletteKey::ClaudeLead);
    assert_eq!(p0.sprite.variant, SpriteVariant::OctopusAgentWorking0);
    assert_eq!(p1.sprite.variant, SpriteVariant::OctopusAgentWorking1);
    assert_eq!(pi.sprite.variant, SpriteVariant::OctopusAgentWaiting);
    assert!(root_text(&fi)[1].contains('z'));

    // Unknown platform (`None`) stays 100% plain with zero sprites.
    let plain = build_snapshot(None, true, None, &[], Vec::new());
    assert_eq!(active_mascot(&plain), None);
    assert_eq!(solo_root_icon(&plain), None);
    let fp = layout(&plain, 120, 30);
    assert_frame_geometry(&fp);
    assert!(fp.text(Region::Graph).contains("main session"));
    assert!(fp.graph.pixel_cells.is_empty());
    assert!(fp.graph.sprite_placements.is_empty());
}

#[test]
fn claude_code_subagent_end_resolves_cold_subagents_out_of_octopus_tree() {
    use chrono::TimeDelta;
    use common::TempDir;
    use monitor::discovery::{ChosenSession, Precedence};
    use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
    use monitor::translation::SourceKind;
    use monitor_domain::{AgentState, SessionId};
    use serde_json::json;
    use std::fs;
    use std::time::{Duration, SystemTime};

    let tmp = TempDir::new();
    let proj_dir = tmp.path().join("projects").join("-Users-dev-proj");
    let session_id = "11111111-2222-4333-8444-555555555555";
    let transcript = proj_dir.join(format!("{session_id}.jsonl"));
    let subagents_dir = proj_dir.join(session_id).join("subagents");
    fs::create_dir_all(&subagents_dir).expect("create subagents dir");

    let current = now();
    let ts_ago = |secs: i64| (current - TimeDelta::seconds(secs)).to_rfc3339();
    let set_mtime_ago = |path: &std::path::Path, secs: u64| {
        let t = SystemTime::now()
            .checked_sub(Duration::from_secs(secs))
            .expect("valid past mtime");
        fs::File::options()
            .write(true)
            .open(path)
            .expect("open for mtime")
            .set_modified(t)
            .expect("set mtime");
    };

    let notif_bg_done = "<task-notification>\n<task-id>a_bg_done</task-id>\n<tool-use-id>toolu_bg_done</tool-use-id>\n<status>completed</status>\n<summary>bg done</summary>\n</task-notification>";
    let notif_bg_fail = "<task-notification>\n<task-id>a_bg_fail</task-id>\n<status>failed</status>\n<summary>bg failed</summary>\n</task-notification>";
    let notif_resumed_old = "<task-notification>\n<task-id>a_resumed</task-id>\n<status>completed</status>\n<summary>first run done</summary>\n</task-notification>";

    let main_lines = [
        json!({
            "type": "user",
            "timestamp": ts_ago(700),
            "sessionId": session_id,
            "cwd": "/Users/dev/proj",
            "gitBranch": "main",
            "message": {"role": "user", "content": "run checks"}
        }),
        json!({
            "type": "assistant",
            "timestamp": ts_ago(690),
            "sessionId": session_id,
            "message": {
                "model": "claude-opus-4-5",
                "content": [{"type": "tool_use", "id": "toolu_sync", "name": "Agent", "input": {"subagent_type": "Explore", "description": "sync scan"}}]
            }
        }),
        json!({
            "type": "user",
            "timestamp": ts_ago(590),
            "sessionId": session_id,
            "toolUseResult": {"agentId": "a_sync_done", "status": "completed"},
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_sync", "content": "ok"}]}
        }),
        json!({
            "type": "assistant",
            "timestamp": ts_ago(680),
            "sessionId": session_id,
            "message": {
                "model": "claude-opus-4-5",
                "content": [{"type": "tool_use", "id": "toolu_bg_done", "name": "Agent", "input": {"subagent_type": "Plan", "description": "bg plan"}}]
            }
        }),
        json!({
            "type": "user",
            "timestamp": ts_ago(675),
            "sessionId": session_id,
            "toolUseResult": {"isAsync": true, "status": "async_launched", "agentId": "a_bg_done"},
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_bg_done", "content": "launched"}]}
        }),
        json!({
            "type": "queue-operation",
            "operation": "enqueue",
            "timestamp": ts_ago(580),
            "sessionId": session_id,
            "content": notif_bg_done
        }),
        json!({
            "type": "user",
            "timestamp": ts_ago(570),
            "sessionId": session_id,
            "message": {"role": "user", "content": notif_bg_fail}
        }),
        json!({
            "type": "queue-operation",
            "operation": "enqueue",
            "timestamp": ts_ago(560),
            "sessionId": session_id,
            "content": notif_resumed_old
        }),
        json!({
            "type": "assistant",
            "timestamp": ts_ago(10),
            "sessionId": session_id,
            "message": {
                "model": "claude-opus-4-5",
                "content": [{"type": "tool_use", "id": "toolu_live", "name": "Agent", "input": {"subagent_type": "Explore", "description": "live task"}}]
            }
        }),
    ];
    let main_body = main_lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&transcript, main_body).expect("write main transcript");
    set_mtime_ago(&transcript, 5);

    // Create subagent files WITHOUT `finished: true` in meta.json (real Claude Code behavior).
    let agents: &[(&str, &str, Option<&str>, u64)] = &[
        ("a_sync_done", "sync scan", Some("toolu_sync"), 600),
        ("a_bg_done", "bg plan", Some("toolu_bg_done"), 590),
        ("a_bg_fail", "bg fail", None, 580),
        ("a_resumed", "resumed worker", None, 5),
        ("a_live", "live task", Some("toolu_live"), 5),
    ];
    for &(id, desc, tool_use_id, age_secs) in agents {
        let jsonl = subagents_dir.join(format!("agent-{id}.jsonl"));
        let meta = subagents_dir.join(format!("agent-{id}.meta.json"));
        let sub_line = json!({
            "type": "assistant",
            "timestamp": ts_ago(age_secs as i64),
            "sessionId": session_id,
            "message": {"model": "claude-haiku-4-5", "content": [{"type": "text", "text": desc}]}
        });
        fs::write(&jsonl, format!("{sub_line}\n")).expect("write subagent jsonl");
        let mut meta_obj = json!({
            "agentType": "Explore",
            "description": desc,
        });
        if let Some(tu) = tool_use_id {
            meta_obj["toolUseId"] = json!(tu);
        }
        fs::write(&meta, meta_obj.to_string()).expect("write subagent meta");
        set_mtime_ago(&jsonl, age_secs);
        set_mtime_ago(&meta, age_secs);
    }

    let chosen = ChosenSession {
        path: transcript.clone(),
        session: SessionId::new(session_id),
        precedence: Precedence::ExplicitFile,
        source: SourceKind::Claude,
        directory: Some("/Users/dev/proj".into()),
    };
    let (_poller, observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("start observer");

    let snap = Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
    assert_eq!(
        snap.tree
            .agent(&AgentId::new("a_sync_done"))
            .map(|a| a.state),
        Some(AgentState::Completed)
    );
    assert_eq!(
        snap.tree.agent(&AgentId::new("a_bg_done")).map(|a| a.state),
        Some(AgentState::Completed)
    );
    assert_eq!(
        snap.tree.agent(&AgentId::new("a_bg_fail")).map(|a| a.state),
        Some(AgentState::Interrupted)
    );
    assert_eq!(
        snap.tree.agent(&AgentId::new("a_resumed")).map(|a| a.state),
        Some(AgentState::Running)
    );
    assert_eq!(
        snap.tree.agent(&AgentId::new("a_live")).map(|a| a.state),
        Some(AgentState::Running)
    );
    assert_eq!(
        snap.counts,
        monitor_domain::Counts {
            running: 2,
            completed: 2,
            interrupted: 1,
            unknown: 0,
        }
    );

    let frame = layout(&snap, 160, 40);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.stage, Stage::Full);
    assert_eq!(frame.graph.nodes.len(), 2);
    assert_eq!(frame.graph.hidden, 0);
    let rendered_ids: Vec<&str> = frame.graph.nodes.iter().map(|n| n.id.as_str()).collect();
    assert!(rendered_ids.contains(&"a_live"), "{rendered_ids:?}");
    assert!(rendered_ids.contains(&"a_resumed"), "{rendered_ids:?}");
    let legend = frame.text(Region::Legend);
    assert!(legend.contains("● 2 working"), "{legend}");
    assert!(legend.contains("✓ 2 done"), "{legend}");
    assert!(legend.contains("× 1 stopped"), "{legend}");
    assert!(!legend.contains("unknown"), "{legend}");
}

#[test]
fn claude_subagent_resolves_transcript_model_and_hides_duplicate_advisor_aligning_arrow_and_boxes()
{
    use chrono::TimeDelta;
    use common::TempDir;
    use monitor::discovery::{ChosenSession, Precedence};
    use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
    use monitor::translation::SourceKind;
    use monitor_domain::SessionId;
    use serde_json::json;
    use std::fs;
    use std::time::{Duration, SystemTime};

    let tmp = TempDir::new();
    let proj_dir = tmp.path().join("projects").join("-Users-dev-proj");
    let session_id = "22222222-3333-4444-8555-666666666666";
    let transcript = proj_dir.join(format!("{session_id}.jsonl"));
    let subagents_dir = proj_dir.join(session_id).join("subagents");
    fs::create_dir_all(&subagents_dir).expect("create subagents dir");

    let current = now();
    let ts_ago = |secs: i64| (current - TimeDelta::seconds(secs)).to_rfc3339();
    let set_mtime_ago = |path: &std::path::Path, secs: u64| {
        let t = SystemTime::now()
            .checked_sub(Duration::from_secs(secs))
            .expect("valid past mtime");
        fs::File::options()
            .write(true)
            .open(path)
            .expect("open")
            .set_modified(t)
            .expect("set mtime");
    };

    // Main transcript has identical `model` and `advisorModel` (`claude-opus-5-5`),
    // and spawns `executor` with bare alias `model: "opus"`.
    let main_lines = [
        json!({
            "type": "user",
            "timestamp": ts_ago(20),
            "sessionId": session_id,
            "cwd": "/Users/dev/proj",
            "gitBranch": "main",
            "message": {"role": "user", "content": "implement PR1"}
        }),
        json!({
            "type": "assistant",
            "timestamp": ts_ago(15),
            "sessionId": session_id,
            "advisorModel": "claude-opus-5-5",
            "effort": "medium",
            "message": {
                "model": "claude-opus-5-5",
                "content": [{"type": "text", "text": "spawning executor"}]
            }
        }),
        json!({
            "type": "assistant",
            "timestamp": ts_ago(14),
            "sessionId": session_id,
            "message": {
                "model": "claude-opus-5-5",
                "content": [{
                    "type": "tool_use",
                    "id": "toolu_exec",
                    "name": "Agent",
                    "input": {
                        "subagent_type": "executor",
                        "description": "PR1: browser detect",
                        "model": "opus"
                    }
                }]
            }
        }),
    ];
    let main_body = main_lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&transcript, main_body).expect("write main transcript");
    set_mtime_ago(&transcript, 5);

    // Subagent meta has NO concrete model (only spawn alias `opus` or absent), while its own
    // transcript `agent-exec1.jsonl` records the real API model `claude-opus-5-5` on tool_use!
    let sub_jsonl = subagents_dir.join("agent-exec1.jsonl");
    let sub_meta = subagents_dir.join("agent-exec1.meta.json");
    let sub_line = json!({
        "type": "assistant",
        "timestamp": ts_ago(5),
        "sessionId": session_id,
        "message": {
            "model": "claude-opus-5-5",
            "content": [{"type": "tool_use", "id": "toolu_read", "name": "Read", "input": {"file_path": "src/lib.rs"}}]
        }
    });
    fs::write(&sub_jsonl, format!("{sub_line}\n")).expect("write subagent jsonl");
    fs::write(
        &sub_meta,
        json!({
            "agentType": "executor",
            "description": "PR1: browser detect",
            "toolUseId": "toolu_exec"
        })
        .to_string(),
    )
    .expect("write subagent meta");
    set_mtime_ago(&sub_jsonl, 2);
    set_mtime_ago(&sub_meta, 2);

    let chosen = ChosenSession {
        path: transcript,
        session: SessionId::new(session_id),
        precedence: Precedence::ExplicitFile,
        source: SourceKind::Claude,
        directory: Some("/Users/dev/proj".into()),
    };
    let (_poller, observer) = Observer::start_for_session(
        &chosen,
        Duration::from_millis(50),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("start observer");

    let snap = Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
    // Domain still preserves raw advisor, while subagent resolved real API model from its transcript.
    assert_eq!(snap.session.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(snap.session.advisor.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(
        snap.tree
            .agent(&AgentId::new("exec1"))
            .and_then(|a| a.model.as_deref()),
        Some("claude-opus-5-5")
    );

    let frame = layout(&snap, 160, 40);
    assert_frame_geometry(&frame);
    assert_eq!(frame.graph.stage, Stage::Full);
    assert_eq!(frame.graph.nodes.len(), 1);

    let root = frame.graph.root.expect("root");
    let child = &frame.graph.nodes[0];
    // Duplicate advisor is omitted -> root and child have identical 4-row height and flush alignment!
    let root_joined = root_text(&frame).join("\n");
    assert!(root_joined.contains("model:    opus-5.5"), "{root_joined}");
    assert!(
        !root_joined.contains("advisor:"),
        "redundant advisor matching model must be omitted:\n{root_joined}"
    );
    assert_eq!(
        root.height, 4,
        "root aligned at 4 rows without duplicate advisor"
    );
    assert_eq!(child.area.height, 4);
    assert_eq!(
        root.y, child.area.y,
        "root and single child align flush top & bottom when heights match"
    );
    assert_eq!(root.vertical_center(), child.area.vertical_center());
    assert_eq!(child.arrow.1, root.vertical_center());

    let child_joined = node_text(&frame, child).join("\n");
    assert!(
        child_joined.contains("model:  opus-5.5"),
        "child must display resolved transcript model, not bare alias:\n{child_joined}"
    );

    // Distinct advisor (`claude-sonnet-5-5` main + `claude-opus-5-5` advisor) IS shown at 5 rows
    // and the single-child connector remains straight (`root.vertical_center() == child.arrow.1`).
    let mut distinct = snap.clone();
    distinct.session.model = Some("claude-sonnet-5-5".into());
    let f_distinct = layout(&distinct, 160, 40);
    assert_frame_geometry(&f_distinct);
    let d_root = f_distinct.graph.root.expect("root");
    let d_child = &f_distinct.graph.nodes[0];
    assert_eq!(d_root.height, 5);
    assert!(
        root_text(&f_distinct)
            .join("\n")
            .contains("advisor:  opus-5.5")
    );
    assert_eq!(d_child.arrow.1, d_root.vertical_center());
}

fn swarm_fan_snapshot(
    platform: SessionPlatform,
    swarm: bool,
    specs: &[(&str, WorkerState)],
) -> Snapshot {
    let nodes: Vec<NodeSpec<'_>> = specs
        .iter()
        .map(|&(name, state)| NodeSpec {
            id: name,
            parent: None,
            kind: if swarm {
                Some("swarm")
            } else {
                Some("executor")
            },
            description: Some(name),
            model: Some(if swarm {
                "gemini-4-pro"
            } else {
                "claude-sonnet-4-6"
            }),
            state,
        })
        .collect();
    build_snapshot(
        Some(platform),
        swarm,
        Some(if swarm {
            "gemini-4-pro"
        } else {
            "claude-opus-4-6"
        }),
        &nodes,
        Vec::new(),
    )
}

fn assert_wrapped_bus_and_boxes(frame: &Frame, expected_col_counts: &[usize]) {
    assert_frame_geometry(frame);
    let buf = drawn_buffer(frame);
    let root = frame.graph.root.expect("root");
    assert_eq!(frame.graph.wrap_columns, expected_col_counts.len());

    // Group nodes by their x column (sorted left-to-right).
    let mut xs: Vec<u16> = frame.graph.nodes.iter().map(|n| n.area.x).collect();
    xs.sort_unstable();
    xs.dedup();
    assert_eq!(
        xs.len(),
        expected_col_counts.len(),
        "expected {} visual columns, got xs={xs:?}",
        expected_col_counts.len()
    );

    let mut cols: Vec<Vec<&FrameNode>> = Vec::new();
    for &x in &xs {
        let mut col: Vec<&FrameNode> = frame.graph.nodes.iter().filter(|n| n.area.x == x).collect();
        col.sort_by_key(|n| n.area.y);
        cols.push(col);
    }
    let actual_counts: Vec<usize> = cols.iter().map(Vec::len).collect();
    assert_eq!(actual_counts, expected_col_counts);

    let rects_overlap = |a: monitor::tui::frame::Rectangle,
                         b: monitor::tui::frame::Rectangle|
     -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    };
    let rect_bottom = |r: monitor::tui::frame::Rectangle| -> u16 { r.y + r.height };

    // Every box is strictly disjoint from root and every other box, and has `┈▶` at its arrow.
    for (i, a) in frame.graph.nodes.iter().enumerate() {
        assert!(!rects_overlap(a.area, root), "node overlaps root");
        for b in frame.graph.nodes.iter().skip(i + 1) {
            assert!(
                !rects_overlap(a.area, b.area),
                "nodes overlap: {a:?} vs {b:?}"
            );
        }
        assert_eq!(a.arrow, (a.area.x - 1, a.area.vertical_center()));
        assert_eq!(buf[(a.arrow.0, a.arrow.1)].symbol(), "▶");
        assert_eq!(buf[(a.arrow.0 - 1, a.arrow.1)].symbol(), "┈");
    }

    // Top rows across wrapped columns align cleanly.
    let top_y = cols[0][0].area.y;
    for col in &cols {
        assert_eq!(col[0].area.y, top_y, "top box of every column aligns");
    }

    // Bottom horizontal bus sits immediately below the tallest column (col 0) and spans all trunks.
    let bus_y = rect_bottom(cols[0].last().expect("col0 non-empty").area);
    let trunk_xs: Vec<u16> = xs.iter().map(|&x| x - 3).collect();
    let first_tx = trunk_xs[0];
    let last_tx = *trunk_xs.last().expect("last trunk");

    // Bus row must not collide with any node box or sprite cell.
    for n in &frame.graph.nodes {
        assert!(
            bus_y >= rect_bottom(n.area),
            "bus_y={bus_y} must sit strictly below every box (node bottom={})",
            rect_bottom(n.area)
        );
    }
    for sp in &frame.graph.sprite_placements {
        assert!(
            bus_y < sp.row || bus_y >= sp.row + sp.rows,
            "bus_y={bus_y} overlaps sprite {sp:?}"
        );
    }

    // Verify bus corner/tee glyphs and continuous `─` strokes.
    assert!(
        matches!(buf[(first_tx, bus_y)].symbol(), "└" | "┴" | "├" | "┼"),
        "col 0 bus corner at ({first_tx},{bus_y}): {:?}",
        buf[(first_tx, bus_y)].symbol()
    );
    assert_eq!(
        buf[(last_tx, bus_y)].symbol(),
        "┘",
        "last column bus corner at ({last_tx},{bus_y})"
    );
    for &mid_tx in &trunk_xs[1..trunk_xs.len() - 1] {
        assert_eq!(
            buf[(mid_tx, bus_y)].symbol(),
            "┴",
            "middle column bus tee at ({mid_tx},{bus_y})"
        );
    }
    for x in (first_tx + 1)..last_tx {
        if !trunk_xs.contains(&x) {
            assert_eq!(
                buf[(x, bus_y)].symbol(),
                "─",
                "bus stroke broken at ({x},{bus_y})"
            );
        }
    }

    // Extra columns rise from `bus_y` up through `│`/`├`/`┌` to their boxes.
    for (c, col) in cols.iter().enumerate().skip(1) {
        let tx = trunk_xs[c];
        let first_center = col[0].area.vertical_center();
        assert_eq!(buf[(tx, first_center)].symbol(), "┌");
        for y in (first_center + 1)..bus_y {
            let sym = buf[(tx, y)].symbol();
            let expected = if col.iter().any(|n| n.area.vertical_center() == y) {
                "├"
            } else {
                "│"
            };
            assert_eq!(sym, expected, "extra trunk mismatch at ({tx},{y})");
        }
    }
}

#[test]
fn horizontal_multi_column_split_keeps_full_boxes_with_bottom_bus_for_swarm_and_octopus() {
    use monitor::tui::layout::{HorizontalAlign, LOG_FLOOR};

    // 6 Antigravity Swarm workers (mixed Running & Waiting) in wide boxes-only terminal (140x20):
    // 1 column needs 24 rows > 18, so 2 columns (3+3 = 12 + 1 bus = 13 <= 18) keeps Stage::Full
    // and places Running workers before Waiting workers in column 1.
    let swarm6 = swarm_fan_snapshot(
        SessionPlatform::Antigravity,
        true,
        &[
            ("wait-a", WorkerState::Waiting),
            ("run-1", WorkerState::Working),
            ("wait-b", WorkerState::Waiting),
            ("run-2", WorkerState::Working),
            ("run-3", WorkerState::Working),
            ("wait-c", WorkerState::Waiting),
        ],
    );
    let mut boxes6 = swarm6.clone();
    boxes6.view = View {
        boxes_only: true,
        ..View::default()
    };
    let f6 = layout(&boxes6, 140, 20);
    assert_eq!(f6.graph.stage, Stage::Full);
    assert_eq!(f6.graph.node_height, 4);
    assert_eq!(f6.graph.hidden, 0);
    assert_wrapped_bus_and_boxes(&f6, &[3, 3]);
    let min_x = f6.graph.nodes.iter().map(|n| n.area.x).min().unwrap();
    let col0_ids: Vec<&str> = f6
        .graph
        .nodes
        .iter()
        .filter(|n| n.area.x == min_x)
        .map(|n| n.id.as_str())
        .collect();
    assert_eq!(
        col0_ids,
        vec!["run-1", "run-2", "run-3"],
        "Running workers prioritized into column 1 before Waiting workers"
    );

    // 7 workers -> balanced 4+3 across 2 columns; 8 workers -> 4+4 across 2 columns (140x20 boxes-only).
    let swarm7 = swarm_fan_snapshot(
        SessionPlatform::Antigravity,
        true,
        &[
            ("w1", WorkerState::Working),
            ("w2", WorkerState::Working),
            ("w3", WorkerState::Working),
            ("w4", WorkerState::Working),
            ("w5", WorkerState::Waiting),
            ("w6", WorkerState::Waiting),
            ("w7", WorkerState::Waiting),
        ],
    );
    let mut b7 = swarm7.clone();
    b7.view.boxes_only = true;
    let f7 = layout(&b7, 140, 20);
    assert_eq!((f7.graph.stage, f7.graph.hidden), (Stage::Full, 0));
    assert_wrapped_bus_and_boxes(&f7, &[4, 3]);

    let swarm8 = swarm_fan_snapshot(
        SessionPlatform::Antigravity,
        true,
        &[
            ("w1", WorkerState::Working),
            ("w2", WorkerState::Working),
            ("w3", WorkerState::Working),
            ("w4", WorkerState::Working),
            ("w5", WorkerState::Working),
            ("w6", WorkerState::Working),
            ("w7", WorkerState::Waiting),
            ("w8", WorkerState::Waiting),
        ],
    );
    let mut b8 = swarm8.clone();
    b8.view.boxes_only = true;
    let f8 = layout(&b8, 140, 20);
    assert_eq!((f8.graph.stage, f8.graph.hidden), (Stage::Full, 0));
    assert_wrapped_bus_and_boxes(&f8, &[4, 4]);

    // 6 Claude Octopus subagents in wide boxes-only terminal (140x20) -> 3+3 Stage::Full with clean bus.
    let mut octo6 = swarm_fan_snapshot(
        SessionPlatform::ClaudeCode,
        false,
        &[
            ("a1", WorkerState::Working),
            ("a2", WorkerState::Working),
            ("a3", WorkerState::Working),
            ("a4", WorkerState::Working),
            ("a5", WorkerState::Working),
            ("a6", WorkerState::Working),
        ],
    );
    octo6.view.boxes_only = true;
    let fo6 = layout(&octo6, 140, 20);
    assert_eq!((fo6.graph.stage, fo6.graph.hidden), (Stage::Full, 0));
    assert_wrapped_bus_and_boxes(&fo6, &[3, 3]);

    // 9 and 10 agents in extra-wide terminal (180x20 boxes-only) -> 3 columns (3+3+3 and 4+3+3) with `└`, `┴`, `┘`.
    let mut swarm9 = swarm_fan_snapshot(
        SessionPlatform::Antigravity,
        true,
        &[
            ("w1", WorkerState::Working),
            ("w2", WorkerState::Working),
            ("w3", WorkerState::Working),
            ("w4", WorkerState::Working),
            ("w5", WorkerState::Working),
            ("w6", WorkerState::Working),
            ("w7", WorkerState::Working),
            ("w8", WorkerState::Working),
            ("w9", WorkerState::Working),
        ],
    );
    swarm9.view.boxes_only = true;
    let f9 = layout(&swarm9, 180, 20);
    assert_eq!((f9.graph.stage, f9.graph.hidden), (Stage::Full, 0));
    assert_wrapped_bus_and_boxes(&f9, &[3, 3, 3]);

    let mut swarm10 = swarm_fan_snapshot(
        SessionPlatform::Antigravity,
        true,
        &[
            ("w1", WorkerState::Working),
            ("w2", WorkerState::Working),
            ("w3", WorkerState::Working),
            ("w4", WorkerState::Working),
            ("w5", WorkerState::Working),
            ("w6", WorkerState::Working),
            ("w7", WorkerState::Working),
            ("w8", WorkerState::Working),
            ("w9", WorkerState::Working),
            ("w10", WorkerState::Working),
        ],
    );
    swarm10.view.boxes_only = true;
    let f10 = layout(&swarm10, 180, 20);
    assert_eq!((f10.graph.stage, f10.graph.hidden), (Stage::Full, 0));
    assert_wrapped_bus_and_boxes(&f10, &[4, 3, 3]);

    // Tall terminal where 1 column fits all 6 agents -> NEVER splits (`wrap_columns == 1`).
    let f_tall = layout(&boxes6, 140, 40);
    assert_eq!((f_tall.graph.stage, f_tall.graph.hidden), (Stage::Full, 0));
    assert_eq!(f_tall.graph.wrap_columns, 1);

    // Narrow terminal where only 1 Full column fits (`fit < 2`) -> does NOT split at Stage::Full.
    let f_narrow = layout(&boxes6, 65, 22);
    assert_frame_geometry(&f_narrow);
    assert!(
        f_narrow.graph.stage != Stage::Full || f_narrow.graph.wrap_columns == 1,
        "cannot split Stage::Full when fit < 2"
    );

    // Full mode (boxes_only = false): requested_height_in returns surplus rows to the log panel.
    let f_full_mode = layout(&swarm6, 140, 30);
    assert_eq!(
        (f_full_mode.graph.stage, f_full_mode.graph.hidden),
        (Stage::Full, 0)
    );
    assert_wrapped_bus_and_boxes(&f_full_mode, &[3, 3]);
    let log_h = f_full_mode.block(Region::Log).expect("log").area.height;
    assert!(
        log_h > LOG_FLOOR,
        "wrapped graph height (13) returns surplus rows to log panel (got log height {log_h})"
    );

    // Composition with HorizontalAlign (Left / Center / Right) in boxes_only mode.
    let mut x_by_align = Vec::new();
    for align in [
        HorizontalAlign::Left,
        HorizontalAlign::Center,
        HorizontalAlign::Right,
    ] {
        let mut s = boxes6.clone();
        s.view.align = align;
        let f = layout(&s, 160, 20);
        assert_eq!((f.graph.stage, f.graph.hidden), (Stage::Full, 0));
        assert_wrapped_bus_and_boxes(&f, &[3, 3]);
        x_by_align.push(f.graph.root.expect("root").x);
    }
    assert!(
        x_by_align[0] < x_by_align[1] && x_by_align[1] < x_by_align[2],
        "Left < Center < Right alignment shifts wrapped graph cleanly: {x_by_align:?}"
    );
}

#[test]
fn horizontal_split_never_triggers_with_grandchildren_and_stays_safe_at_tight_heights() {
    // Tree with depth 2 (grandchildren, max_column == 2): NEVER splits direct siblings horizontally.
    let deep = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        Some("gemini-4-pro"),
        &[
            NodeSpec {
                id: "w1",
                parent: None,
                kind: Some("swarm"),
                description: Some("worker-1"),
                model: Some("gemini-4-pro"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "w1-helper",
                parent: Some("w1"),
                kind: Some("swarm"),
                description: Some("helper"),
                model: Some("gemini-4-flash"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "w2",
                parent: None,
                kind: Some("swarm"),
                description: Some("worker-2"),
                model: Some("gemini-4-pro"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "w3",
                parent: None,
                kind: Some("swarm"),
                description: Some("worker-3"),
                model: Some("gemini-4-pro"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "w4",
                parent: None,
                kind: Some("swarm"),
                description: Some("worker-4"),
                model: Some("gemini-4-pro"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "w5",
                parent: None,
                kind: Some("swarm"),
                description: Some("worker-5"),
                model: Some("gemini-4-pro"),
                state: WorkerState::Working,
            },
        ],
        Vec::new(),
    );
    for height in [14u16, 18, 22, 30] {
        let f = layout(&deep, 160, height);
        assert_frame_geometry(&f);
        assert_eq!(
            f.graph.wrap_columns, 1,
            "trees with grandchildren (max_column >= 2) must never split horizontally (h={height})"
        );
    }

    // Tight heights and +N overflow indicator with 12 agents: never panics and indicator never collides with bus.
    let mut swarm12 = swarm_fan_snapshot(
        SessionPlatform::Antigravity,
        true,
        &[
            ("w1", WorkerState::Working),
            ("w2", WorkerState::Working),
            ("w3", WorkerState::Working),
            ("w4", WorkerState::Working),
            ("w5", WorkerState::Working),
            ("w6", WorkerState::Working),
            ("w7", WorkerState::Working),
            ("w8", WorkerState::Working),
            ("w9", WorkerState::Working),
            ("w10", WorkerState::Working),
            ("w11", WorkerState::Working),
            ("w12", WorkerState::Working),
        ],
    );
    swarm12.view.boxes_only = true;
    for height in [4u16, 5, 6, 7, 8, 10, 12, 16, 20] {
        for width in [40u16, 80, 120, 160] {
            let f = layout(&swarm12, width, height);
            assert_frame_geometry(&f);
            let buf = drawn_buffer(&f);
            if f.graph.indicator {
                let g = f.block(Region::Graph).expect("graph").area;
                let ind_y = g.y + g.height - 1;
                for n in &f.graph.nodes {
                    assert!(
                        n.area.y + n.area.height <= ind_y,
                        "node overlaps indicator row at {width}x{height}"
                    );
                }
                let ind_line: String = (g.x..g.x + g.width)
                    .map(|x| buf[(x, ind_y)].symbol())
                    .collect();
                assert!(
                    ind_line.contains('+'),
                    "indicator row must contain '+N' without bus collision at {width}x{height}: {ind_line:?}"
                );
            }
        }
    }
}

#[test]
fn antigravity_regular_subagents_render_tinted_monsters_across_stages_and_logs() {
    let now = fixed_now();
    // Scenario: Antigravity Swarm session (`coordinator ♛`) whose visible running children
    // are regular `invoke_subagent` nodes (while a killed swarm worker kept Swarm mode active).
    let snap = build_snapshot(
        Some(SessionPlatform::Antigravity),
        true,
        None,
        &[
            NodeSpec {
                id: "dead-swarm",
                parent: None,
                kind: Some("swarm"),
                description: Some("old-bee"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Stopped,
            },
            NodeSpec {
                id: "sub-health",
                parent: None,
                kind: Some("migration-health-monitor"),
                description: Some("Post-Migration Health Monitor"),
                model: Some("gemini-4-hydrogen-high"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "sub-self",
                parent: None,
                kind: Some("self"),
                description: Some("AI Wave Cutover Agent"),
                model: Some("gemini-4-neon-high"),
                state: WorkerState::Working,
            },
        ],
        vec![
            LogEntry {
                timestamp: now,
                seq: 1,
                origin: Origin::Subagent(AgentId::new("sub-health")),
                kind: LogKind::Tool,
                text: "check readiness".into(),
            },
            LogEntry {
                timestamp: now,
                seq: 2,
                origin: Origin::Subagent(AgentId::new("sub-self")),
                kind: LogKind::Tool,
                text: "cutover wave".into(),
            },
        ],
    );

    let f0 = layout(&snap.clone().with_tick(0), 140, 40);
    let f1 = layout(&snap.clone().with_tick(1), 140, 40);
    assert_frame_geometry(&f0);
    assert_frame_geometry(&f1);
    assert_eq!(f0.graph.stage, Stage::Full);
    assert_eq!(f0.graph.nodes.len(), 2);

    let buf0 = drawn_buffer(&f0);
    for (id, expected_title, expected_task) in [
        ("sub-health", "migration-health-monitor", "Post-Migration"),
        ("sub-self", "self", "AI Wave Cutover"),
    ] {
        let node = f0
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == id)
            .expect(id);
        let agent = snap.tree.agent(&AgentId::new(id)).expect("agent view");
        let pal = monster_palette(agent);
        let lines = node_text(&f0, node);
        let txt = lines.join("\n");

        assert_eq!(lines.len(), 4, "{txt}");
        assert!(lines[0].contains(expected_title), "{txt}");
        assert!(lines[1].contains("model:"), "{txt}");
        assert!(lines[2].contains("task:"), "{txt}");
        assert!(lines[2].contains(expected_task), "{txt}");
        // Monster half-block sprite with ivory horns and vibrant RGB border + arrow.
        assert_eq!(buf0[(node.area.x, node.area.y)].fg, pal.accent);
        assert_eq!(buf0[node.arrow].fg, pal.accent);
        assert!(
            (node.area.x..node.area.x + node.area.width).any(|x| {
                (node.area.y..node.area.y + node.area.height).any(|y| buf0[(x, y)].fg == HORN_IVORY)
            }),
            "expected HORN_IVORY monster horns inside card for {id}:\n{txt}"
        );

        // HD sprite placements use MonsterAgentWorking0 on tick 0 and MonsterAgentWorking1 on tick 1.
        let p0 = f0
            .graph
            .sprite_placements
            .iter()
            .find(|p| p.col == node.area.x + 2 && p.row == node.area.y + 1)
            .expect("monster placement tick 0");
        assert_eq!(p0.sprite.variant, SpriteVariant::MonsterAgentWorking0);
        assert_eq!(
            p0.sprite.palette,
            PaletteKey::for_worker(id, monitor_domain::AgentState::Running)
        );
        let p1 = f1
            .graph
            .sprite_placements
            .iter()
            .find(|p| p.col == node.area.x + 2 && p.row == node.area.y + 1)
            .expect("monster placement tick 1");
        assert_eq!(p1.sprite.variant, SpriteVariant::MonsterAgentWorking1);

        // Log actor matches the monster card's vibrant RGB accent.
        let log_block = f0.block(Region::Log).expect("log");
        let saw_log_color = (log_block.area.y..log_block.area.y + log_block.area.height).any(|y| {
            (log_block.area.x..log_block.area.x + log_block.area.width)
                .any(|x| buf0[(x, y)].fg == pal.accent)
        });
        assert!(
            saw_log_color,
            "log actor for {id} should use monster RGB accent"
        );
    }

    // Degraded NoName & Mark stages emit MiniMonsterWorking0 / MiniMonsterWorking1 cleanly.
    for stage in [Stage::NoName, Stage::Mark] {
        let s0 = layout_with_stage(&snap.clone().with_tick(0), 100, 30, Some(stage));
        let s1 = layout_with_stage(&snap.clone().with_tick(1), 100, 30, Some(stage));
        assert_frame_geometry(&s0);
        assert_frame_geometry(&s1);
        assert!(
            s0.graph
                .sprite_placements
                .iter()
                .any(|p| p.sprite.variant == SpriteVariant::MiniMonsterWorking0),
            "stage {stage:?} tick 0 should emit MiniMonsterWorking0"
        );
        assert!(
            s1.graph
                .sprite_placements
                .iter()
                .any(|p| p.sprite.variant == SpriteVariant::MiniMonsterWorking1),
            "stage {stage:?} tick 1 should emit MiniMonsterWorking1"
        );
    }
}

/// Asserts that on `parent_node`'s row in `Stage::Mark`, there is NO floating whitespace
/// gap between the parent's rendered content and the vertical trunk entering `child_col_x`.
fn assert_continuous_mark_connector(
    frame: &Frame,
    parent: &FrameNode,
    child_col_x: u16,
    context: &str,
) {
    let buf = drawn_buffer(frame);
    let y = parent.area.vertical_center();
    let trunk_x = child_col_x - 3;
    let gap_start = parent.area.x + parent.area.width;

    // Locate `•` between `parent.area.x + 1` and `gap_start`.
    let dot_x = (parent.area.x + 1..=gap_start)
        .find(|&x| buf[(x, y)].symbol() == "•")
        .unwrap_or_else(|| {
            let row: String = (0..frame.width).map(|x| buf[(x, y)].symbol()).collect();
            panic!(
                "{context}: missing exit dot `•` between {}..={gap_start} on row {y}:\n{row}",
                parent.area.x + 1
            );
        });

    // Cell immediately before `•` must be non-blank (the end of the parent's glyph/text).
    assert_ne!(
        buf[(dot_x - 1, y)].symbol().trim(),
        "",
        "{context}: floating whitespace before `•` at ({dot_x},{y}): row={:?}",
        (0..frame.width)
            .map(|x| buf[(x, y)].symbol())
            .collect::<String>()
    );

    // Every cell strictly between `dot_x` and `trunk_x` must be a continuous `┈` bridge.
    for x in (dot_x + 1)..trunk_x {
        assert_eq!(
            buf[(x, y)].symbol(),
            "┈",
            "{context}: broken connector bridge at ({x},{y}) between dot_x={dot_x} and trunk_x={trunk_x}"
        );
    }

    // Trunk cell must connect horizontally from the left.
    let trunk_sym = buf[(trunk_x, y)].symbol();
    assert!(
        matches!(trunk_sym, "┼" | "┬" | "┴" | "┤" | "┐" | "┘" | "┈"),
        "{context}: unexpected trunk glyph {trunk_sym:?} at ({trunk_x},{y})"
    );
}

#[test]
fn depth_two_mascot_mark_passthrough_and_active_parents_never_leave_floating_connector_gap() {
    use monitor::tui::layout::HorizontalAlign;

    // Reproduce the exact dense Claude Code Octopus layout:
    // 1 completed passthrough parent + 5 running `executor` children (+ extra done agents)
    // constrained to 13 graph rows -> degrades cleanly to `Stage::Mark`.
    for (parent_kind, parent_desc, expect_text) in [
        (Some("orchestrator"), Some("deploy wave"), "deploy wave"),
        (None, None, "done"),
    ] {
        let mut specs = vec![NodeSpec {
            id: "parent-done",
            parent: None,
            kind: parent_kind,
            description: parent_desc,
            model: Some("claude-opus-5-5"),
            state: WorkerState::Waiting,
        }];
        let exec_ids = ["ex1", "ex2", "ex3", "ex4", "ex5"];
        for id in exec_ids {
            specs.push(NodeSpec {
                id,
                parent: Some("parent-done"),
                kind: Some("executor"),
                description: Some("Helm PR ops-stage"),
                model: Some("claude-sonnet-4-6"),
                state: WorkerState::Working,
            });
        }
        let mut snap = claude_snapshot(false, None, &specs, Vec::new()).with_graph_height(Some(13));
        snap.view.hide_bars = true;
        snap.view.align = HorizontalAlign::Center;

        let f0 = layout(&snap.clone().with_tick(0), 126, 27);
        let f1 = layout(&snap.clone().with_tick(1), 126, 27);
        assert_frame_geometry(&f0);
        assert_frame_geometry(&f1);
        assert_eq!((f0.graph.stage, f0.graph.hidden), (Stage::Mark, 0));

        let parent = f0
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == "parent-done")
            .expect("passthrough parent");
        let child = f0
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == "ex1")
            .expect("child executor");
        assert_eq!(parent.shape, Shape::Passthrough);
        assert_eq!(parent.column, 1);
        assert_eq!(child.column, 2);

        // Passthrough renders a dimmed static 1-row `□ …` mark with NO mascot sprite.
        let ptxt0 = node_text(&f0, parent);
        let ptxt1 = node_text(
            &f1,
            f1.graph
                .nodes
                .iter()
                .find(|n| n.id.as_str() == "parent-done")
                .unwrap(),
        );
        assert_eq!(
            ptxt0, ptxt1,
            "passthrough mark must stay static across ticks"
        );
        assert!(ptxt0[0].starts_with('□'), "expected □ prefix: {ptxt0:?}");
        assert!(
            ptxt0[0].contains(expect_text),
            "expected {expect_text:?} in passthrough mark: {ptxt0:?}"
        );
        assert!(
            !f0.graph
                .sprite_placements
                .iter()
                .any(|sp| sp.row == parent.area.y
                    && sp.col >= parent.area.x
                    && sp.col < parent.area.x + parent.area.width),
            "passthrough mark must not render a mascot sprite"
        );

        // Tight per-column width: passthrough column does NOT bloat to 28 cells.
        if parent_desc.is_none() {
            assert_eq!(
                parent.area.width, 6,
                "`□ done` hugs its 6-cell natural width"
            );
        }
        assert!(
            child.area.width < 28,
            "executor column hugs its tight natural width (got {})",
            child.area.width
        );

        // Zero floating whitespace gap between passthrough parent and column 2 trunk.
        assert_continuous_mark_connector(&f0, parent, child.area.x, "claude passthrough");

        // Width sweep across narrow and wide terminals never overflows or breaks the connector.
        for width in [40u16, 55, 70, 90, 126, 160] {
            let fw = layout_with_stage(&snap, width, 27, Some(Stage::Mark));
            assert_frame_geometry(&fw);
            if let (Some(p), Some(c)) = (
                fw.graph
                    .nodes
                    .iter()
                    .find(|n| n.id.as_str() == "parent-done"),
                fw.graph.nodes.iter().find(|n| n.id.as_str() == "ex1"),
            ) {
                assert_continuous_mark_connector(&fw, p, c.area.x, &format!("width={width}"));
            }
        }
    }

    // Mixed-width siblings in column 1 (short passthrough + long active mascot parent),
    // both having running children in column 2 -> shorter parent bridges continuously to trunk.
    let mixed = claude_snapshot(
        true,
        None,
        &[
            NodeSpec {
                id: "short-pass",
                parent: None,
                kind: None,
                description: None,
                model: None,
                state: WorkerState::Waiting,
            },
            NodeSpec {
                id: "sp-child-1",
                parent: Some("short-pass"),
                kind: Some("executor"),
                description: Some("task 1"),
                model: Some("claude-sonnet-4-6"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "sp-child-2",
                parent: Some("short-pass"),
                kind: Some("executor"),
                description: Some("task 2"),
                model: Some("claude-sonnet-4-6"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "long-active",
                parent: None,
                kind: Some("orchestrator-lead"),
                description: Some("main coordinator"),
                model: Some("claude-opus-5-5"),
                state: WorkerState::Working,
            },
            NodeSpec {
                id: "la-child-1",
                parent: Some("long-active"),
                kind: Some("executor"),
                description: Some("task 3"),
                model: Some("claude-sonnet-4-6"),
                state: WorkerState::Working,
            },
        ],
        Vec::new(),
    );
    for width in [50u16, 80, 120, 160] {
        let fm = layout_with_stage(&mixed, width, 24, Some(Stage::Mark));
        assert_frame_geometry(&fm);
        if let (Some(p1), Some(c1), Some(p2), Some(c2)) = (
            fm.graph
                .nodes
                .iter()
                .find(|n| n.id.as_str() == "short-pass"),
            fm.graph
                .nodes
                .iter()
                .find(|n| n.id.as_str() == "sp-child-1"),
            fm.graph
                .nodes
                .iter()
                .find(|n| n.id.as_str() == "long-active"),
            fm.graph
                .nodes
                .iter()
                .find(|n| n.id.as_str() == "la-child-1"),
        ) {
            assert_continuous_mark_connector(
                &fm,
                p1,
                c1.area.x,
                &format!("short sibling w={width}"),
            );
            assert_continuous_mark_connector(
                &fm,
                p2,
                c2.area.x,
                &format!("long sibling w={width}"),
            );
        }
    }
}

#[test]
fn main_session_log_actor_matches_root_session_card_color_for_every_platform() {
    use monitor::tui::swarm_art::{GOOGLE_CREATURE_PALETTE, OPENCODE_LEAD_PALETTE};

    let now = fixed_now();
    let main_log = || {
        vec![LogEntry {
            timestamp: now,
            seq: 1,
            origin: Origin::Main,
            kind: LogKind::Tool,
            text: "Bash echo hello".into(),
        }]
    };
    let one_subagent = |kind: &'static str, model: &'static str| {
        vec![NodeSpec {
            id: "sub-1",
            parent: None,
            kind: Some(kind),
            description: Some("worker task"),
            model: Some(model),
            state: WorkerState::Working,
        }]
    };

    let cases: [(&str, Snapshot, ratatui::style::Color); 6] = [
        (
            "antigravity solo",
            build_snapshot(
                Some(SessionPlatform::Antigravity),
                true,
                Some("gemini-4-neon-high"),
                &[],
                main_log(),
            ),
            GOOGLE_CREATURE_PALETTE.accent,
        ),
        (
            "antigravity with regular subagent",
            build_snapshot(
                Some(SessionPlatform::Antigravity),
                true,
                Some("gemini-4-neon-high"),
                &one_subagent("self", "gemini-4-neon-high"),
                main_log(),
            ),
            GOOGLE_CREATURE_PALETTE.accent,
        ),
        (
            "antigravity swarm",
            build_snapshot(
                Some(SessionPlatform::Antigravity),
                true,
                Some("gemini-4-neon-high"),
                &one_subagent("swarm", "gemini-4-neon-high"),
                main_log(),
            ),
            QUEEN_PALETTE.accent,
        ),
        (
            "claude solo",
            build_snapshot(
                Some(SessionPlatform::ClaudeCode),
                true,
                Some("claude-opus-5-5"),
                &[],
                main_log(),
            ),
            CLAUDE_LEAD_PALETTE.accent,
        ),
        (
            "claude octopus",
            build_snapshot(
                Some(SessionPlatform::ClaudeCode),
                true,
                Some("claude-opus-5-5"),
                &one_subagent("executor", "claude-sonnet-4-6"),
                main_log(),
            ),
            CLAUDE_LEAD_PALETTE.accent,
        ),
        (
            "opencode robot",
            build_snapshot(
                Some(SessionPlatform::OpenCode),
                true,
                Some("openai/gpt-5"),
                &one_subagent("explore", "openai/gpt-5"),
                main_log(),
            ),
            OPENCODE_LEAD_PALETTE.accent,
        ),
    ];

    for (label, snap, expected_accent) in cases {
        let frame = layout(&snap, 120, 30);
        assert_frame_geometry(&frame);
        let buf = drawn_buffer(&frame);

        let root = frame.graph.root.expect("root card");
        assert_eq!(
            buf[(root.x, root.y)].fg,
            expected_accent,
            "{label}: root card color mismatch"
        );

        let log_block = frame.block(Region::Log).expect("log block");
        let saw_session_color =
            (log_block.area.y..log_block.area.y + log_block.area.height).any(|y| {
                (log_block.area.x..log_block.area.x + log_block.area.width)
                    .any(|x| buf[(x, y)].fg == expected_accent)
            });
        assert!(
            saw_session_color,
            "{label}: main session log actor must match root card accent {expected_accent:?}"
        );
    }
}
