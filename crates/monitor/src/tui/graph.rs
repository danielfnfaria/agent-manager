//! Horizontal agent tree: positioning, degradation and connectors (D6, D7).
//!
//! Pure, like the rest of the layout: no terminal, disk or clock. The degradation
//! **really positions** each candidate stage and counts the hidden ones (finding 10);
//! it never picks the stage by a height calculation that the positioning contradicts.
//!
//! Geometry: the main session is the node in column 0; each delegation level
//! sits in a column to the right, separated by a gap of [`GAP`] cells where
//! the connectors run (`•┬┈▶`). The nodes of a column stack without overlapping;
//! the parent is centered in the gap of its children.

use super::frame::{
    Highlight, LineBuilder, Rectangle, abbreviate, fixed_width, graphemes_with_width,
};
use super::layout::{MainSession, Snapshot, abbreviate_model, indicator};
use super::swarm_art::{
    BeeKind, BeePalette, CLAUDE_LEAD_PALETTE, CODEX_LEAD_PALETTE, CROWN_BRIGHT,
    GOOGLE_CREATURE_PALETTE, MINI_BEE_WIDTH, MascotKind, MonsterKind, OPENCODE_LEAD_PALETTE,
    OctopusKind, PaletteKey, PixelCell, QUEEN_PALETTE, RobotKind, SLEEP_MUTED, SPRITE_HEIGHT,
    SPRITE_WIDTH, SoloRootIcon, SpriteGlyph, SpriteKey, SpritePlacement, SpriteVariant,
    WORKING_GREEN, active_mascot, effective_monster_palette, effective_octopus_palette,
    effective_robot_palette, effective_worker_palette, is_swarm_worker, monster_palette_key,
    octopus_label, octopus_palette_key, render_bee, render_mini_bee, render_mini_monster,
    render_mini_octopus, render_mini_robot, render_monster, render_octopus, render_robot,
    robot_palette_key, solo_root_icon, worker_label, worker_status_badge,
};
use super::theme::{Family, Role};
use monitor_domain::{AgentId, AgentState, AgentView, Parent, Tree};
use ratatui::style::Color;
use std::collections::BTreeSet;
use unicode_segmentation::UnicodeSegmentation;

/// Gap cells through which the pulse cycles: trunk, dash and arrow. Only the first
/// two are painted — the arrow is the third tick, off, which gives the
/// interval between one walk and the next.
const PULSE_CELLS: usize = 3;

/// Position of the pulse in the gap for the given tick: advances one cell per tick and
/// goes back to the start on reaching the end. Pure function of the tick.
pub fn pulse_position(tick: u64) -> usize {
    (tick % PULSE_CELLS as u64) as usize
}

/// Painted run of the root: line, column, width and role.
type Mark = (usize, usize, usize, Role);

/// Gap between columns: trunks, dash and arrow.
pub const GAP: usize = 4;
const MAX_NODE_WIDTH: usize = 34;
const MAX_SWARM_NODE_WIDTH: usize = 36;
const MAX_ROOT_WIDTH: usize = 30;
/// Widest 1-row mascot mark (`[mini] name ● working`).
const MAX_MARK_MASCOT_WIDTH: usize = 28;
const MAX_SWARM_ROOT_WIDTH: usize = 34;
const MIN_ROOT_WIDTH: usize = 12;
const ARROW: &str = "▶";
/// Dotted dash of the connector, between the trunk and the arrow (18.6).
/// Dot that touches the border of the source box, on the exit line.
const EXIT_DOT: &str = "•";
const DOTTED_DASH: &str = "┈";
/// Lines that the border of a box consumes (top and bottom). The two columns
/// (sides) are already inside [`Stage::min_width`] and the node width.
pub const BORDER_LINES: u16 = 2;
/// Minimum width of the root column for it to have a box; below that, text only.
const MIN_ROOT_BOX_WIDTH: usize = 6;

/// Degradation steps, from the most complete to the most reduced. The derived order
/// is the degradation order: `Full < NoName < DescriptionOnly < Mark`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    /// One content line (indicator and description) and, in the border title, the
    /// agent kind with the square and the model.
    #[default]
    Full,
    /// The border title drops (kind and model).
    NoName,
    /// Only the abbreviated description.
    DescriptionOnly,
    /// A mark in the family color, with no box and no text.
    Mark,
}

impl Stage {
    pub const ALL: [Stage; 4] = [
        Stage::Full,
        Stage::NoName,
        Stage::DescriptionOnly,
        Stage::Mark,
    ];

    /// **Content** lines of the node (without the border).
    pub fn content_lines(self) -> u16 {
        1
    }

    /// Height the node actually takes and that the positioner reserves: the content
    /// plus the two border lines (4.6). The mark has no box.
    pub fn node_height(self) -> u16 {
        if self == Stage::Mark {
            1
        } else {
            self.content_lines() + BORDER_LINES
        }
    }

    /// Extra width the passthrough node asks for to carry the state as text
    /// (`stopped` is the longest).
    fn passthrough_extra(self) -> usize {
        match self {
            Stage::Full => 4,
            Stage::NoName => 8,
            Stage::DescriptionOnly => 12,
            Stage::Mark => 0,
        }
    }

    /// Minimum width of an active node in this stage, in cells.
    pub fn min_width(self) -> usize {
        match self {
            Stage::Full => 14,
            Stage::NoName => 12,
            Stage::DescriptionOnly => 8,
            Stage::Mark => 1,
        }
    }
}

/// Active node (running) or passthrough (closed ancestor that is still a path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Active,
    Passthrough,
}

/// A positioned node, in screen coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameNode {
    pub id: AgentId,
    pub shape: Shape,
    /// 1 = children of the main session.
    pub column: usize,
    pub area: Rectangle,
    /// Position `(x, y)` of the arrow that reaches the node.
    pub arrow: (u16, u16),
}

/// What the positioner decided for the graph region.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphInfo {
    pub stage: Stage,
    /// Running agents (hidden or not).
    pub live_count: usize,
    /// Running agents that were not displayed.
    pub hidden: usize,
    /// Of the hidden ones, those that fell beyond the last column that fits.
    pub hidden_by_width: usize,
    /// Lines left over for nodes (the indicator's already discounted).
    pub free_lines: u16,
    /// What one more column costs in the stage (gap plus the node's minimum width).
    pub min_column: u16,
    pub node_height: u16,
    pub node_width: u16,
    pub visible_columns: usize,
    pub total_columns: usize,
    /// Horizontal wrap columns (`1` = normal layout; `>= 2` when a 1-level fan-out
    /// splits direct root children across parallel columns connected by a bottom bus).
    pub wrap_columns: usize,
    pub root: Option<Rectangle>,
    pub nodes: Vec<FrameNode>,
    pub highlights: Vec<Highlight>,
    /// Per-cell RGB foreground/background pairs for half-block pixel-art sprites
    /// (populated only in Antigravity Swarm sessions).
    pub pixel_cells: Vec<PixelCell>,
    /// Screen-space bounding boxes and sprite keys for HD terminal graphics
    /// (populated only in Antigravity Swarm sessions; rasterized lazily).
    pub sprite_placements: Vec<SpritePlacement>,
    /// `(stage, hidden)` of each positioned stage: the chosen one is the one with the fewest
    /// hidden and, on a tie, the least degraded.
    pub candidates: Vec<(Stage, usize)>,
    /// The `+N` indicator was drawn.
    pub indicator: bool,
}

/// Graph text lines (already with the block's height) and what was decided.
pub struct Composition {
    pub lines: Vec<String>,
    pub info: GraphInfo,
}

impl Composition {
    /// Shifts the entire rendered graph right by `dx` cells across every layer
    /// (text lines, root/node geometry, arrows, highlights, pixel-art cells, and
    /// HD sprite placements) without altering box shapes or content.
    fn shift_x(&mut self, dx: u16) {
        if dx == 0 {
            return;
        }
        let pad = " ".repeat(usize::from(dx));
        for line in &mut self.lines {
            if !line.is_empty() {
                line.insert_str(0, &pad);
            }
        }
        if let Some(r) = self.info.root.as_mut() {
            r.x = r.x.saturating_add(dx);
        }
        for n in &mut self.info.nodes {
            n.area.x = n.area.x.saturating_add(dx);
            n.arrow.0 = n.arrow.0.saturating_add(dx);
        }
        for h in &mut self.info.highlights {
            h.x = h.x.saturating_add(dx);
        }
        for p in &mut self.info.pixel_cells {
            p.x = p.x.saturating_add(dx);
        }
        for s in &mut self.info.sprite_placements {
            s.col = s.col.saturating_add(dx);
        }
    }

    /// Shifts the entire rendered graph vertically by `delta` rows across every
    /// layer (text lines, root/node geometry, arrows, highlights, pixel-art cells,
    /// and HD sprite placements) without altering box shapes or content.
    fn shift_y(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        let total = self.lines.len();
        if delta > 0 {
            let shift = delta as usize;
            if shift < total {
                self.lines.truncate(total - shift);
                self.lines
                    .splice(0..0, std::iter::repeat_n(String::new(), shift));
            }
        } else {
            let shift = (-delta) as usize;
            if shift < total {
                self.lines.drain(0..shift);
                self.lines.resize_with(total, String::new);
            }
        }
        let apply = |y: u16| (i32::from(y) + delta).clamp(0, i32::from(u16::MAX)) as u16;
        if let Some(r) = self.info.root.as_mut() {
            r.y = apply(r.y);
        }
        for n in &mut self.info.nodes {
            n.area.y = apply(n.area.y);
            n.arrow.1 = apply(n.arrow.1);
        }
        for h in &mut self.info.highlights {
            h.y = apply(h.y);
        }
        for p in &mut self.info.pixel_cells {
            p.y = apply(p.y);
        }
        for s in &mut self.info.sprite_placements {
            s.row = apply(s.row);
        }
    }
}

/// Real vertical bounds `[min_y, max_y)` (local to the graph region) across
/// non-empty lines, boxes, arrows, highlights, half-block pixel cells, and HD
/// sprite placements. Returns `None` when the graph has no occupied rows.
fn graph_vertical_bounds(
    lines: &[String],
    info: &GraphInfo,
    screen_y: u16,
    avail_height: u16,
) -> Option<(u16, u16)> {
    if avail_height == 0 {
        return None;
    }
    let mut min_y = u16::MAX;
    let mut max_y = 0u16;
    let mut include = |y0: u16, y1: u16| {
        if y1 > y0 {
            min_y = min_y.min(y0);
            max_y = max_y.max(y1);
        }
    };
    for (y, line) in lines.iter().enumerate() {
        if !line.is_empty() {
            let row = y.min(u16::MAX as usize) as u16;
            include(row, row.saturating_add(1));
        }
    }
    if let Some(r) = info.root {
        let y0 = r.y.saturating_sub(screen_y);
        include(y0, y0.saturating_add(r.height));
    }
    for n in &info.nodes {
        let y0 = n.area.y.saturating_sub(screen_y);
        include(y0, y0.saturating_add(n.area.height));
        let ay = n.arrow.1.saturating_sub(screen_y);
        include(ay, ay.saturating_add(1));
    }
    for h in &info.highlights {
        let hy = h.y.saturating_sub(screen_y);
        include(hy, hy.saturating_add(1));
    }
    for p in &info.pixel_cells {
        let py = p.y.saturating_sub(screen_y);
        include(py, py.saturating_add(1));
    }
    for s in &info.sprite_placements {
        let sy = s.row.saturating_sub(screen_y);
        include(sy, sy.saturating_add(s.rows));
    }
    let max_y = max_y.min(avail_height);
    (min_y < max_y).then_some((min_y, max_y))
}

/// Vertical delta needed to center `[min_y, max_y)` inside `avail_height`.
/// Returns `0` when the content already fills `avail_height` or there is no content.
fn vertical_center_delta(bounds: Option<(u16, u16)>, avail_height: u16) -> i32 {
    let Some((min_y, max_y)) = bounds else {
        return 0;
    };
    let content_height = max_y.saturating_sub(min_y);
    if content_height >= avail_height {
        return 0;
    }
    let target_top = (avail_height - content_height) / 2;
    i32::from(target_top) - i32::from(min_y)
}

/// Real horizontal extent of the rendered graph across text, boxes, arrows,
/// highlights, half-block pixel cells, and HD sprite placements.
fn graph_content_width(grid_width: u16, info: &GraphInfo, avail_width: u16) -> u16 {
    let mut max_x = grid_width;
    if let Some(r) = info.root {
        max_x = max_x.max(r.x.saturating_add(r.width));
    }
    for n in &info.nodes {
        max_x = max_x.max(n.area.x.saturating_add(n.area.width));
        max_x = max_x.max(n.arrow.0.saturating_add(1));
    }
    for h in &info.highlights {
        max_x = max_x.max(h.x.saturating_add(h.width));
    }
    for p in &info.pixel_cells {
        max_x = max_x.max(p.x.saturating_add(1));
    }
    for s in &info.sprite_placements {
        max_x = max_x.max(s.col.saturating_add(s.cols));
    }
    max_x.min(avail_width)
}

struct Node<'a> {
    v: &'a AgentView,
    parent: Option<usize>,
    children: Vec<usize>,
    /// 1 = child of the main session.
    column: usize,
    live: bool,
    /// Whether this node is a display target (running agents; in Swarm mode,
    /// also alive swarm workers: working, waiting, or unknown).
    target: bool,
}

/// The horizontal tree to draw: standard `main session` or mascot-rooted
/// (`coordinator ♛` / `claude ♛`).
pub struct Graph<'a> {
    pane: PaneGraph<'a>,
}

/// Single-pane tree to draw: running agents (plus alive mascot agents in mascot mode)
/// and passthrough ancestors, in pre-order.
struct PaneGraph<'a> {
    i: &'a Snapshot,
    nodes: Vec<Node<'a>>,
    max_column: usize,
    live_count: usize,
    has_passthrough: bool,
    mascot: Option<MascotKind>,
    solo_icon: Option<SoloRootIcon>,
}

#[derive(Clone, Copy)]
enum RootStyle {
    Mascot(MascotKind),
    Solo(SoloRootIcon),
}

/// Per-node mascot sprite style rendered inside child agent cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardMascot {
    Bee,
    Octopus,
    Monster,
    Robot,
}

/// Result of positioning one stage.
struct Plan {
    stage: Stage,
    node_width: usize,
    /// Per-visual-column widths (`col_widths[c - 1]` for column `c`).
    /// Uniform (`vec![node_width; visual_cols]`) except in non-wrapped mascot
    /// `Stage::Mark`, where each column hugs its own nodes tightly.
    col_widths: Vec<usize>,
    /// Minimum width of a node in this stage (with the passthrough node's extra).
    min_width: usize,
    columns: usize,
    /// Horizontal wrap columns (`1` = normal, `2..=fit` = 1-level fan-out split).
    wrap_cols: usize,
    admitted: Vec<bool>,
    hidden: usize,
    hidden_by_width: usize,
    /// Lines the nodes can use (the indicator's, if any, already discounted).
    tree_lines: usize,
    indicator: bool,
}

impl<'a> Graph<'a> {
    pub fn new(i: &'a Snapshot) -> Self {
        let pane = match active_mascot(i) {
            None => PaneGraph::new_standard(i),
            Some(MascotKind::Bee) => PaneGraph::new_swarm(i),
            Some(MascotKind::Octopus) => PaneGraph::new_octopus(i),
            Some(MascotKind::Robot) => PaneGraph::new_robot(i),
            Some(MascotKind::Codex) => PaneGraph::new_codex(i),
        };
        Self { pane }
    }

    pub fn requested_height(&self, width: u16) -> u16 {
        self.pane.requested_height(width)
    }

    pub fn requested_height_in(&self, width: u16, avail_height: u16) -> u16 {
        self.pane.requested_height_in(width, avail_height)
    }

    pub fn compose(
        &self,
        width: u16,
        height: u16,
        screen_y: u16,
        force: Option<Stage>,
    ) -> Composition {
        self.pane.compose(width, height, screen_y, force)
    }
}

impl<'a> PaneGraph<'a> {
    fn new_standard(i: &'a Snapshot) -> Self {
        let keep = i.tree.closed_ancestors_on_path();
        let mut nodes = Vec::new();
        descend(&i.tree, &Parent::Session, None, 1, &keep, None, &mut nodes);
        Self::from_nodes(i, nodes, None, solo_root_icon(i))
    }

    fn new_swarm(i: &'a Snapshot) -> Self {
        let keep = swarm_keep_set(&i.tree);
        let mut nodes = Vec::new();
        descend(
            &i.tree,
            &Parent::Session,
            None,
            1,
            &keep,
            Some(MascotKind::Bee),
            &mut nodes,
        );
        Self::from_nodes(i, nodes, Some(MascotKind::Bee), None)
    }

    fn new_octopus(i: &'a Snapshot) -> Self {
        let keep = octopus_keep_set(&i.tree);
        let mut nodes = Vec::new();
        descend(
            &i.tree,
            &Parent::Session,
            None,
            1,
            &keep,
            Some(MascotKind::Octopus),
            &mut nodes,
        );
        Self::from_nodes(i, nodes, Some(MascotKind::Octopus), None)
    }

    fn new_robot(i: &'a Snapshot) -> Self {
        let keep = octopus_keep_set(&i.tree);
        let mut nodes = Vec::new();
        descend(
            &i.tree,
            &Parent::Session,
            None,
            1,
            &keep,
            Some(MascotKind::Robot),
            &mut nodes,
        );
        Self::from_nodes(i, nodes, Some(MascotKind::Robot), None)
    }

    fn new_codex(i: &'a Snapshot) -> Self {
        let keep = octopus_keep_set(&i.tree);
        let mut nodes = Vec::new();
        descend(
            &i.tree,
            &Parent::Session,
            None,
            1,
            &keep,
            Some(MascotKind::Codex),
            &mut nodes,
        );
        Self::from_nodes(i, nodes, Some(MascotKind::Codex), None)
    }

    fn from_nodes(
        i: &'a Snapshot,
        nodes: Vec<Node<'a>>,
        mascot: Option<MascotKind>,
        solo_icon: Option<SoloRootIcon>,
    ) -> Self {
        let max_column = nodes.iter().map(|n| n.column).max().unwrap_or(0);
        let live_count = nodes.iter().filter(|n| n.live).count();
        let has_passthrough = nodes.iter().any(|n| !n.live);
        Self {
            i,
            nodes,
            max_column,
            live_count,
            has_passthrough,
            mascot,
            solo_icon,
        }
    }

    fn root_style(&self) -> Option<RootStyle> {
        self.mascot
            .map(RootStyle::Mascot)
            .or_else(|| self.solo_icon.map(RootStyle::Solo))
    }

    /// Whether child agent cards in this graph use 4-line mascot cards
    /// (Bees/Monsters in Antigravity Swarm, Monsters in regular Antigravity,
    /// or Octopuses in Claude Code).
    fn uses_mascot_cards(&self) -> bool {
        self.mascot.is_some() || self.solo_icon == Some(SoloRootIcon::Gemini)
    }

    fn card_mascot(&self, agent: &AgentView) -> Option<CardMascot> {
        match self.mascot {
            Some(MascotKind::Bee) => {
                if is_alive_swarm_worker(agent) {
                    Some(CardMascot::Bee)
                } else if agent.state == AgentState::Running {
                    Some(CardMascot::Monster)
                } else {
                    None
                }
            }
            Some(MascotKind::Octopus) => {
                is_active_octopus_agent(agent).then_some(CardMascot::Octopus)
            }
            Some(MascotKind::Robot | MascotKind::Codex) => {
                is_active_octopus_agent(agent).then_some(CardMascot::Robot)
            }
            None if self.solo_icon == Some(SoloRootIcon::Gemini) => {
                (agent.state == AgentState::Running).then_some(CardMascot::Monster)
            }
            None => None,
        }
    }

    fn effective_root_width(&self, cols: usize) -> usize {
        let Some(style) = self.root_style() else {
            return root_width(cols);
        };
        if cols < 8 {
            return cols;
        }
        let natural = natural_root_style_width(&self.i.session, style);
        MAX_SWARM_ROOT_WIDTH
            .min(natural)
            .min((cols / 3).max(MIN_ROOT_WIDTH))
            .min(cols - 4)
    }

    fn stage_node_height(&self, stage: Stage) -> u16 {
        if !self.uses_mascot_cards() {
            return stage.node_height();
        }
        match stage {
            Stage::Full => SPRITE_HEIGHT as u16 + BORDER_LINES,
            Stage::NoName | Stage::DescriptionOnly => 1 + BORDER_LINES,
            Stage::Mark => 1,
        }
    }

    fn stage_min_width(&self, stage: Stage) -> usize {
        if !self.uses_mascot_cards() {
            return stage.min_width()
                + if self.has_passthrough {
                    stage.passthrough_extra()
                } else {
                    0
                };
        }
        match stage {
            Stage::Full => 20,
            Stage::NoName => 16,
            Stage::DescriptionOnly => 10,
            Stage::Mark => 1,
        }
    }

    fn max_node_width(&self, stage: Stage) -> usize {
        if self.uses_mascot_cards() && stage == Stage::Full {
            MAX_SWARM_NODE_WIDTH
        } else {
            MAX_NODE_WIDTH
        }
    }

    // ------------------------------------------------------------ root

    /// Lines of the root, already with the box when the column has room, and where the
    /// running glyph falls `(line, column)`. The box has the title
    /// `main session ⠿` on the top border (4.6); without width for it
    /// (column below [`MIN_ROOT_BOX_WIDTH`]) plain text is left.
    fn root_lines(&self, width: usize) -> (Vec<String>, Option<(usize, usize)>, Vec<Mark>) {
        let s = &self.i.session;
        let glyph = indicator(self.i.tick, s.busy).to_string();
        let framed = width >= MIN_ROOT_BOX_WIDTH;
        let mut body: Vec<LineBuilder> = Vec::with_capacity(5);
        // With a box, each line starts with a margin cell.
        let new = || {
            let mut m = LineBuilder::new();
            if framed {
                m.fixed(" ");
            }
            m
        };

        // Without a box there is no title for the glyph: it goes on the state line, as
        // text. With a box, the state as text goes in the footer and the glyph in the title.
        if !framed {
            let mut m = new();
            let state = if s.busy { "busy" } else { "idle" };
            m.fixed(&glyph).fixed(" ").fixed(state);
            body.push(m);
        }

        // A name too long for the column is cut with `…` (explicit cut), and the
        // height of the box does not depend on the content.
        let mut m = new();
        field(&mut m, "model:");
        root_value(&mut m, s.model.as_deref());
        body.push(m);
        if let Some(a) = displayed_advisor(s) {
            let mut m = new();
            field(&mut m, "advisor:");
            root_value(&mut m, Some(a));
            body.push(m);
        }

        let mut m = new();
        field(&mut m, "effort:");
        if let Some((filled, empty)) = s.effort.as_deref().and_then(effort_graphic) {
            m.fixed_with(&"▮".repeat(filled), Some(Role::Effort))
                .fixed_with(&"▯".repeat(empty), Some(Role::Dim))
                .fixed(" ");
        }
        match &s.effort {
            Some(e) => m.data(e),
            None => m.data_with("unknown", Some(Role::Dim)),
        };
        body.push(m);

        if !framed {
            let mut lines = Vec::new();
            let mut marks = Vec::new();
            for (k, m) in body.into_iter().enumerate() {
                let (l, segments) = m.up_to_with_segments(width);
                lines.push(l);
                marks.extend(segments.iter().map(|t| (k, t.x, t.width, t.role)));
            }
            return (lines, Some((0, 0)), marks);
        }
        let interior = width - 2;
        let (top, col) = top_border(width, &["main session", "session"], Some(&glyph), false);
        let mut lines = vec![top];
        let mut marks = Vec::new();
        for (k, m) in body.into_iter().enumerate() {
            let (l, segments) = m.up_to_with_segments(interior);
            // The left side of the box shifts the content by one cell.
            marks.extend(segments.iter().map(|t| (k + 1, t.x + 1, t.width, t.role)));
            lines.push(finished_box_line(l, interior, "│"));
        }
        lines.push(bottom_border(width, false));
        (lines, col.map(|c| (0, c)), marks)
    }

    /// Lines of the root: content plus the two border lines (if there is a box).
    fn root_height(&self, root_w: usize) -> usize {
        if self.root_style().is_some() {
            self.swarm_root_height(root_w)
        } else {
            self.root_lines(root_w).0.len()
        }
    }

    /// Lead mascot root card height in dual mode: matches `main session`
    /// identically (2 content lines + optional `advisor` + 2 borders).
    fn swarm_root_height(&self, width: usize) -> usize {
        let body = 2 + usize::from(displayed_advisor(&self.i.session).is_some());
        if width < MIN_ROOT_BOX_WIDTH {
            body + 1
        } else {
            body + BORDER_LINES as usize
        }
    }

    /// Tight natural width of a single 1-row mark node in mascot mode
    /// (active mascot mark or dimmed passthrough/non-mascot mark).
    fn natural_mark_width(&self, n: &Node<'_>) -> usize {
        if let Some(card) = self.card_mascot(n.v) {
            let label = card_mascot_label(card, n.v);
            let label_w = fixed_width(&label);
            let badge_w = 2 + fixed_width(worker_status_badge(n.v.state).1);
            (MINI_BEE_WIDTH + 1 + label_w + 1 + badge_w).min(MAX_MARK_MASCOT_WIDTH)
        } else if !n.live {
            let state_w = fixed_width(state_text(n.v.state));
            match passthrough_mark_label(n.v) {
                Some(lbl) => (2 + fixed_width(&lbl) + 3 + state_w).min(MAX_MARK_MASCOT_WIDTH),
                None => (2 + state_w).min(MAX_MARK_MASCOT_WIDTH),
            }
        } else {
            let lbl_w =
                passthrough_mark_label(n.v).map_or(fixed_width("agent"), |l| fixed_width(&l));
            (2 + lbl_w).min(MAX_MARK_MASCOT_WIDTH)
        }
    }

    /// Tight natural width of mascot node cards so cards hug their content cleanly
    /// without stretching into empty trailing whitespace.
    fn natural_mascot_node_width(&self, stage: Stage, columns: usize) -> usize {
        if stage == Stage::Mark {
            let mut best = 1usize;
            for n in &self.nodes {
                if n.column <= columns {
                    best = best.max(self.natural_mark_width(n));
                }
            }
            return best.min(MAX_MARK_MASCOT_WIDTH);
        }
        let mut best = self.stage_min_width(stage);
        for n in &self.nodes {
            if n.column > columns {
                continue;
            }
            let w = if let Some(card) = self.card_mascot(n.v) {
                let label = card_mascot_label(card, n.v);
                let label_w = fixed_width(&label);
                match stage {
                    Stage::Full => {
                        let (line1_val_w, line2_val_w) = match card {
                            CardMascot::Bee => {
                                let l1 = match n.v.model.as_deref() {
                                    Some(m) if !m.trim().is_empty() => {
                                        fixed_width(&present_model(Some(m)))
                                    }
                                    _ => fixed_width("swarm"),
                                };
                                let l2 = fixed_width(worker_status_badge(n.v.state).1);
                                (l1, l2)
                            }
                            CardMascot::Octopus | CardMascot::Monster | CardMascot::Robot => {
                                let l1 = match n.v.model.as_deref() {
                                    Some(m) if !m.trim().is_empty() => {
                                        fixed_width(&present_model(Some(m)))
                                    }
                                    _ => fixed_width(&octopus_kind_fallback(n.v)),
                                };
                                let l2 = match octopus_task_value(n.v, &label) {
                                    Some(task) => fixed_width(&task),
                                    None => fixed_width(worker_status_badge(n.v.state).1),
                                };
                                (l1, l2)
                            }
                        };
                        let text_w = WORKER_VALUE_COLUMN + line1_val_w.max(line2_val_w);
                        let body_w = 11 + text_w;
                        let title_w = label_w + 7;
                        body_w.max(title_w)
                    }
                    Stage::NoName => label_w + 9,
                    Stage::DescriptionOnly => label_w + 6,
                    Stage::Mark => 1,
                }
            } else {
                let desc = sanitize(n.v.description.as_deref().unwrap_or(""));
                let desc_w = if desc.is_empty() {
                    fixed_width("(no description)")
                } else {
                    fixed_width(&desc)
                };
                if !n.live {
                    fixed_width(state_text(n.v.state)) + desc_w + 7
                } else if stage == Stage::Full {
                    let kind = sanitize(n.v.kind.as_deref().unwrap_or("agent"));
                    let model = present_model(n.v.model.as_deref());
                    let title_w = fixed_width(&kind) + 3 + fixed_width(&model) + 5;
                    let body_w = desc_w + 6;
                    title_w.max(body_w)
                } else {
                    desc_w + 6
                }
            };
            best = best.max(w);
        }
        best.min(self.max_node_width(stage))
    }

    // ------------------------------------------------------------ planning

    /// Height the tree asks for: the one that **all** running agents
    /// take in the least degraded stage in which all the columns fit the width
    /// (real positioning, no height limit). If not even the mark holds the
    /// columns, what fits plus the indicator line.
    pub fn requested_height(&self, width: u16) -> u16 {
        self.requested_height_in(width, u16::MAX)
    }

    /// Height the tree asks for when bounded by `avail_height` in full mode:
    /// if the natural single-column height fits in `avail_height`, returns it
    /// unchanged (preserving 1-column layout); if it overflows `avail_height` and
    /// a 1-level fan-out wraps cleanly across multiple horizontal columns at
    /// `Stage::Full` with zero hidden agents, returns the compact wrapped height
    /// (`max_col_h + 1` for the bus row, at least `root_h`) so surplus rows return
    /// to the log panel.
    pub fn requested_height_in(&self, width: u16, avail_height: u16) -> u16 {
        let cols = width as usize;
        let root_w = self.effective_root_width(cols);
        let root_h = self.root_height(root_w);
        let mut requested = root_h;
        for stage in Stage::ALL {
            let plan = self.plan(stage, root_w, cols, usize::MAX / 4);
            let children = children_height(
                &self.nodes,
                &plan.admitted,
                self.stage_node_height(stage) as usize,
            );
            if plan.hidden_by_width == 0 || stage == Stage::Mark {
                requested = requested.max(children + usize::from(plan.hidden > 0));
                break;
            }
        }
        let avail = usize::from(avail_height);
        if requested > avail && self.max_column == 1 {
            let plans: Vec<Plan> = Stage::ALL
                .iter()
                .map(|&s| self.plan(s, root_w, cols, avail))
                .collect();
            let chosen = choose(plans).expect("all four stages exist");
            if chosen.wrap_cols >= 2 && chosen.hidden == 0 {
                let node_h = self.stage_node_height(chosen.stage) as usize;
                let admitted_count = chosen.admitted.iter().filter(|&&a| a).count();
                let max_col_count = admitted_count.div_ceil(chosen.wrap_cols);
                let wrapped_h = (max_col_count * node_h + 1).max(root_h);
                if wrapped_h < avail {
                    requested = wrapped_h;
                }
            }
        }
        u16::try_from(requested).unwrap_or(u16::MAX)
    }

    /// Evaluates single-column admission and, for a 1-level fan-out (`max_column == 1`)
    /// that overflows vertically when `fit >= 2`, chooses the smallest `wrap_cols` in
    /// `2..=fit` that strictly increases admitted targets (reserving 1 bottom row for
    /// the horizontal bus connecting the parallel columns).
    fn admit_with_wrap(
        &self,
        columns: usize,
        fit: usize,
        node_h: usize,
        lines: usize,
    ) -> (usize, Vec<bool>) {
        let single = admit(
            &self.nodes,
            columns,
            node_h,
            lines,
            self.uses_mascot_cards(),
        );
        let single_hidden = self.hidden_of(&single);
        if single_hidden == 0 || self.max_column != 1 || fit < 2 || lines < node_h + 1 {
            return (1, single);
        }
        let box_budget = lines - 1;
        let per_col = box_budget / node_h;
        if per_col == 0 {
            return (1, single);
        }
        let mut order: Vec<usize> = (0..self.nodes.len())
            .filter(|&u| self.nodes[u].target)
            .collect();
        if self.uses_mascot_cards() {
            order.sort_by_key(|&u| (swarm_priority(self.nodes[u].v.state), u));
        }
        let total_targets = order.len();
        let single_admitted = total_targets.saturating_sub(single_hidden);

        let mut best_wrap = 1usize;
        let mut best_admitted = single_admitted;
        for w_cols in 2..=fit {
            let cap = w_cols.saturating_mul(per_col).min(total_targets);
            if cap > best_admitted {
                best_admitted = cap;
                best_wrap = w_cols;
                if best_admitted == total_targets {
                    break;
                }
            }
        }
        if best_wrap <= 1 {
            return (1, single);
        }
        let mut admitted = vec![false; self.nodes.len()];
        for &u in order.iter().take(best_admitted) {
            admitted[u] = true;
        }
        (best_wrap, admitted)
    }

    /// Positions the stage for real: how many columns fit, which nodes fit and
    /// how many running agents are left out.
    fn plan(&self, stage: Stage, root_w: usize, width: usize, height: usize) -> Plan {
        let node_h = self.stage_node_height(stage) as usize;
        let min_width = self.stage_min_width(stage);
        let available = width.saturating_sub(root_w);
        let fit = available / (GAP + min_width);
        let columns = fit.min(self.max_column);

        let (mut wrap_cols, mut admitted) = self.admit_with_wrap(columns, fit, node_h, height);
        let mut hidden = self.hidden_of(&admitted);
        let mut tree_lines = height;
        let mut indicator = false;
        if hidden > 0 {
            // The indicator takes the last line of the tree region, but only if
            // there is somewhere to write it: a reserved, blank line would hide an
            // agent without warning. With no width for even `+N`, the line is left to
            // the tree (explicit case: nothing reasonable fits).
            let least = height.saturating_sub(1);
            let (wrap_cols2, admitted2) = self.admit_with_wrap(columns, fit, node_h, least);
            let hidden2 = self.hidden_of(&admitted2);
            if indicator_fits(width, root_w, hidden2) {
                tree_lines = least;
                wrap_cols = wrap_cols2;
                admitted = admitted2;
                hidden = hidden2;
                indicator = true;
            }
        }
        let visual_cols = if columns == 0 {
            0
        } else {
            columns.max(wrap_cols)
        };
        let (node_width, col_widths) = if stage == Stage::Mark
            && self.uses_mascot_cards()
            && visual_cols > 0
            && wrap_cols <= 1
        {
            let natural_cols: Vec<usize> = (1..=columns)
                .map(|c| {
                    let admitted_max = self
                        .nodes
                        .iter()
                        .enumerate()
                        .filter(|&(u, n)| admitted[u] && n.column == c)
                        .map(|(_, n)| self.natural_mark_width(n))
                        .max();
                    admitted_max
                        .or_else(|| {
                            self.nodes
                                .iter()
                                .filter(|n| n.column == c)
                                .map(|n| self.natural_mark_width(n))
                                .max()
                        })
                        .unwrap_or(1)
                })
                .collect();
            let budget = available.saturating_sub(columns * GAP);
            let widths = distribute_mark_column_widths(&natural_cols, budget);
            let max_w = widths.iter().copied().max().unwrap_or(min_width);
            (max_w, widths)
        } else {
            let cap = if self.uses_mascot_cards() {
                self.natural_mascot_node_width(stage, columns)
            } else {
                self.max_node_width(stage)
            };
            let w = if stage == Stage::Mark && !self.uses_mascot_cards() {
                1
            } else {
                (available - visual_cols * GAP)
                    .checked_div(visual_cols)
                    .map_or(min_width, |per_col| per_col.min(cap).max(min_width))
            };
            (w, vec![w; visual_cols])
        };
        let hidden_by_width = self
            .nodes
            .iter()
            .filter(|n| n.target && n.column > columns)
            .count();
        Plan {
            stage,
            node_width,
            col_widths,
            min_width,
            columns,
            wrap_cols,
            admitted,
            hidden,
            hidden_by_width,
            tree_lines,
            indicator,
        }
    }

    fn hidden_of(&self, admitted: &[bool]) -> usize {
        self.nodes
            .iter()
            .zip(admitted)
            .filter(|(n, a)| n.target && !**a)
            .count()
    }

    // ------------------------------------------------------------ composition

    /// Positions the four stages in the space, picks the one that hides the fewest
    /// (tie: the least degraded) and draws. `force` only serves the tests.
    pub fn compose(
        &self,
        width: u16,
        height: u16,
        screen_y: u16,
        force: Option<Stage>,
    ) -> Composition {
        let cols = width as usize;
        let rows = height as usize;
        let root_w = self.effective_root_width(cols);
        let plans: Vec<Plan> = Stage::ALL
            .iter()
            .map(|&e| self.plan(e, root_w, cols, rows))
            .collect();
        let candidates: Vec<(Stage, usize)> = plans.iter().map(|p| (p.stage, p.hidden)).collect();
        let plan = match force {
            Some(e) => plans.into_iter().find(|p| p.stage == e),
            None => choose(plans),
        }
        .expect("as quatro etapas existem");
        self.draw(&plan, candidates, cols, rows, root_w, screen_y)
    }

    fn draw(
        &self,
        plan: &Plan,
        candidates: Vec<(Stage, usize)>,
        cols: usize,
        rows: usize,
        root_w: usize,
        screen_y: u16,
    ) -> Composition {
        let stage = plan.stage;
        let node_h = self.stage_node_height(stage) as usize;
        let w = plan.node_width;
        let theme = &self.i.theme;

        let mut grid = Grid::new(cols, rows);
        let mut highlights: Vec<Highlight> = Vec::new();
        let mut pixel_cells: Vec<PixelCell> = Vec::new();
        let mut sprite_placements: Vec<SpritePlacement> = Vec::new();

        // Compute root height up front so `positions` places children relative to it.
        let (standard_root, rh) = if self.root_style().is_some() {
            (None, self.swarm_root_height(root_w).min(rows))
        } else {
            let (mut lines, glyph, marks) = self.root_lines(root_w);
            lines.truncate(rows);
            let h = lines.len();
            (Some((lines, glyph, marks)), h)
        };
        let wrapped_buckets: Option<Vec<Vec<usize>>> = if plan.wrap_cols > 1 {
            let buckets = partition_wrapped_columns(
                &self.nodes,
                &plan.admitted,
                plan.wrap_cols,
                self.uses_mascot_cards(),
            );
            (buckets.len() > 1).then_some(buckets)
        } else {
            None
        };
        let mut visual_col = vec![0usize; self.nodes.len()];
        let (pos, bus_y, actual_wrap_cols) = if let Some(buckets) = &wrapped_buckets {
            let mut y = vec![0usize; self.nodes.len()];
            for (c, bucket) in buckets.iter().enumerate() {
                for (k, &u) in bucket.iter().enumerate() {
                    y[u] = k * node_h;
                    visual_col[u] = c + 1;
                }
            }
            let col0 = &buckets[0];
            let max_col_h = col0.len() * node_h;
            let first_center = (node_h - 1) / 2;
            let last_center = col0.len().saturating_sub(1) * node_h + (node_h - 1) / 2;
            let mid = (first_center + last_center) / 2;
            let root_y = mid
                .saturating_sub(rh.saturating_sub(1) / 2)
                .min(plan.tree_lines.saturating_sub(rh));
            (Positions { y, root_y }, Some(max_col_h), buckets.len())
        } else {
            for (u, n) in self.nodes.iter().enumerate() {
                visual_col[u] = n.column;
            }
            (
                positions(
                    &self.nodes,
                    &plan.admitted,
                    node_h,
                    rh,
                    plan.tree_lines,
                    rows,
                ),
                None,
                1,
            )
        };

        // Root.
        if let Some(style) = self.root_style() {
            self.draw_mascot_root(
                style,
                &mut grid,
                &mut highlights,
                &mut pixel_cells,
                &mut sprite_placements,
                root_w,
                pos.root_y,
                rh,
                screen_y,
            );
        } else if let Some((root_lines, root_glyph, root_marks)) = standard_root {
            for (k, l) in root_lines.iter().enumerate() {
                grid.write(0, pos.root_y + k, l);
            }
            // The whole session box in magenta; on top of it, whatever has a role of its own.
            // Only the structure: the title on the top border and the box strokes; the
            // labels and values inside stay in the terminal default.
            for (k, l) in root_lines.iter().enumerate() {
                if k == 0 {
                    push_highlight(
                        &mut highlights,
                        screen_y,
                        0,
                        pos.root_y,
                        root_w,
                        Role::Session,
                        theme.color(Role::Session),
                        false,
                    );
                    continue;
                }
                for (c, lw) in stroke_runs(l) {
                    push_highlight(
                        &mut highlights,
                        screen_y,
                        c,
                        pos.root_y + k,
                        lw,
                        Role::Session,
                        theme.color(Role::Session),
                        false,
                    );
                }
            }
            for (l, c, lw, role) in root_marks.into_iter().filter(|m| m.0 < rh) {
                push_highlight(
                    &mut highlights,
                    screen_y,
                    c,
                    pos.root_y + l,
                    lw,
                    role,
                    theme.color(role),
                    false,
                );
            }
            if let Some((l, c)) = root_glyph.filter(|&(l, _)| l < rh) {
                if self.i.session.busy {
                    push_highlight(
                        &mut highlights,
                        screen_y,
                        c,
                        pos.root_y + l,
                        1,
                        Role::Running,
                        theme.color(Role::Running),
                        false,
                    );
                }
            }
        }
        let root_area = (rh > 0).then(|| Rectangle {
            x: 0,
            y: screen_y + pos.root_y as u16,
            width: root_w as u16,
            height: rh as u16,
        });

        let mut col_x = Vec::with_capacity(plan.col_widths.len());
        let mut cursor_x = root_w + GAP;
        for &cw in &plan.col_widths {
            col_x.push(cursor_x);
            cursor_x += cw + GAP;
        }
        let admitted_children = |parent: Option<usize>| -> Vec<usize> {
            (0..self.nodes.len())
                .filter(|&k| plan.admitted[k] && self.nodes[k].parent == parent)
                .collect()
        };

        // Nodes.
        let mut drawn_w = vec![0usize; self.nodes.len()];
        let mut nodes_info = Vec::new();
        for (u, n) in self.nodes.iter().enumerate() {
            if !plan.admitted[u] {
                continue;
            }
            let vc = visual_col[u];
            let x = col_x[vc - 1];
            let cw = plan.col_widths[vc - 1];
            let y = pos.y[u];
            if let Some(card) = self.card_mascot(n.v) {
                drawn_w[u] = self.draw_mascot_agent_node(
                    card,
                    n,
                    stage,
                    x,
                    y,
                    cw,
                    screen_y,
                    &mut grid,
                    &mut highlights,
                    &mut pixel_cells,
                    &mut sprite_placements,
                );
            } else if self.uses_mascot_cards() && stage == Stage::Full {
                self.draw_swarm_helper_full_node(n, x, y, cw, screen_y, &mut grid, &mut highlights);
                drawn_w[u] = cw;
            } else if self.uses_mascot_cards() && stage == Stage::Mark {
                drawn_w[u] =
                    self.draw_non_mascot_mark(n, x, y, cw, screen_y, &mut grid, &mut highlights);
            } else {
                let family = Role::Family(Family::from_model(n.v.model.as_deref()));
                let (lines, marks) = self.node_lines(n, stage, cw);
                for (k, l) in lines.iter().enumerate() {
                    grid.write(x, y + k, l);
                }
                // Active node: only the border in the family color; title and description stay
                // in the terminal default (color marks structure, not content). Passthrough
                // node: dimmed as a whole (the state comes as text). The model
                // remains written in the title, so the color is never the only carrier.
                if n.live {
                    for (k, l) in lines.iter().enumerate() {
                        for (c, lw) in stroke_runs(l) {
                            push_highlight(
                                &mut highlights,
                                screen_y,
                                x + c,
                                y + k,
                                lw,
                                family,
                                theme.color(family),
                                false,
                            );
                        }
                    }
                } else {
                    for k in 0..lines.len() {
                        push_highlight(
                            &mut highlights,
                            screen_y,
                            x,
                            y + k,
                            cw,
                            Role::Dim,
                            theme.color(Role::Dim),
                            false,
                        );
                    }
                }
                for (k, c, lw, role) in marks {
                    let p = role.unwrap_or(family);
                    push_highlight(
                        &mut highlights,
                        screen_y,
                        x + c,
                        y + k,
                        lw,
                        p,
                        theme.color(p),
                        false,
                    );
                }
                drawn_w[u] = if stage == Stage::Mark { 1 } else { cw };
            }
            let area = Rectangle {
                x: x as u16,
                y: screen_y + y as u16,
                width: cw as u16,
                height: node_h as u16,
            };
            nodes_info.push(FrameNode {
                id: n.v.id.clone(),
                shape: if n.live {
                    Shape::Active
                } else {
                    Shape::Passthrough
                },
                column: n.column,
                arrow: (x as u16 - 1, area.vertical_center()),
                area,
            });
        }

        // Connectors: wrapped horizontal bus (`└────┴────┘`) when 1-level fan-out
        // splits across multiple columns, or normal hierarchical parent -> children connectors.
        let draw_branch_tip = |grid: &mut Grid,
                               highlights: &mut Vec<Highlight>,
                               gap_x: usize,
                               line: usize,
                               destination: Option<usize>| {
            grid.write(gap_x + 2, line, DOTTED_DASH);
            grid.write(gap_x + 3, line, ARROW);
            let (arrow_color, arrow_bold, pulse_color) = match destination {
                Some(d) if self.card_mascot(self.nodes[d].v).is_some() => {
                    let card = self.card_mascot(self.nodes[d].v).expect("checked");
                    let p = card_mascot_palette(card, self.nodes[d].v);
                    (p.accent, self.nodes[d].live, WORKING_GREEN)
                }
                _ => (theme.color(Role::Arrow), true, theme.color(Role::Running)),
            };
            push_highlight(
                highlights,
                screen_y,
                gap_x + 3,
                line,
                1,
                Role::Arrow,
                arrow_color,
                arrow_bold,
            );
            let pulse_x = gap_x + 1 + pulse_position(self.i.tick);
            let movable = pulse_x < gap_x + 3;
            if destination.is_some_and(|d| self.nodes[d].live) && movable {
                push_highlight(
                    highlights,
                    screen_y,
                    pulse_x,
                    line,
                    1,
                    Role::Running,
                    pulse_color,
                    true,
                );
            }
        };

        if let (Some(buckets), Some(bus_row)) = (&wrapped_buckets, bus_y) {
            let parent_line = pos.root_y + rh.saturating_sub(1) / 2;
            let trunk_xs: Vec<usize> = (0..buckets.len()).map(|c| col_x[c] - GAP + 1).collect();

            // Column 0: normal trunk from `top` down to `bus_row`, exiting root with `•`.
            {
                let gap_x = root_w;
                let tx = trunk_xs[0];
                let col0 = &buckets[0];
                let centers: Vec<usize> =
                    col0.iter().map(|&f| pos.y[f] + (node_h - 1) / 2).collect();
                let top = centers
                    .iter()
                    .copied()
                    .min()
                    .unwrap_or(parent_line)
                    .min(parent_line);
                for line in top..bus_row {
                    let child = centers.contains(&line);
                    let above = line > top;
                    let below = true;
                    let left = line == parent_line;
                    if left {
                        grid.write(gap_x, line, EXIT_DOT);
                    }
                    grid.write(tx, line, trunk(above, below, left, child));
                    if child {
                        let dest = centers.iter().position(|&c| c == line).map(|k| col0[k]);
                        draw_branch_tip(&mut grid, &mut highlights, gap_x, line, dest);
                    }
                }
                let left_at_bus = bus_row == parent_line;
                if left_at_bus {
                    grid.write(gap_x, bus_row, EXIT_DOT);
                }
                let below_bus = parent_line > bus_row;
                grid.write(
                    tx,
                    bus_row,
                    trunk(bus_row > top, below_bus, left_at_bus, true),
                );
                if below_bus {
                    for line in (bus_row + 1)..=parent_line {
                        let left = line == parent_line;
                        if left {
                            grid.write(gap_x, line, EXIT_DOT);
                        }
                        grid.write(tx, line, trunk(true, line < parent_line, left, false));
                    }
                }
            }

            // Extra columns `1..buckets.len()`: trunk rises from `bus_row` up to each column's boxes.
            for (c, bucket) in buckets.iter().enumerate().skip(1) {
                let gap_x = col_x[c] - GAP;
                let tx = trunk_xs[c];
                let centers: Vec<usize> = bucket
                    .iter()
                    .map(|&f| pos.y[f] + (node_h - 1) / 2)
                    .collect();
                let Some(&top) = centers.iter().min() else {
                    continue;
                };
                for line in top..bus_row {
                    let child = centers.contains(&line);
                    let above = line > top;
                    let below = true;
                    grid.write(tx, line, trunk(above, below, false, child));
                    if child {
                        let dest = centers.iter().position(|&k| k == line).map(|k| bucket[k]);
                        draw_branch_tip(&mut grid, &mut highlights, gap_x, line, dest);
                    }
                }
                let is_last = c + 1 == buckets.len();
                grid.write(tx, bus_row, if is_last { "┘" } else { "┴" });
            }

            // Horizontal bus strokes connecting `trunk_xs[0]` .. `trunk_xs[last]` on `bus_row`.
            if let (Some(&first_tx), Some(&last_tx)) = (trunk_xs.first(), trunk_xs.last()) {
                for x in (first_tx + 1)..last_tx {
                    if !trunk_xs.contains(&x) {
                        grid.write(x, bus_row, "─");
                    }
                }
            }
        } else {
            let mut parents: Vec<Option<usize>> = vec![None];
            parents.extend(
                (0..self.nodes.len())
                    .filter(|&u| plan.admitted[u])
                    .map(Some),
            );
            for parent in parents {
                let children = admitted_children(parent);
                if children.is_empty() {
                    continue;
                }
                let (gap_x, dot_x, parent_line) = match parent {
                    None => (root_w, root_w, pos.root_y + rh.saturating_sub(1) / 2),
                    Some(p) => {
                        let pc = self.nodes[p].column;
                        let px = col_x[pc - 1];
                        let pcw = plan.col_widths[pc - 1];
                        let gx = px + pcw;
                        let dx = if stage == Stage::Mark && drawn_w[p] > 0 && drawn_w[p] < pcw {
                            px + drawn_w[p]
                        } else {
                            gx
                        };
                        (gx, dx, pos.y[p] + (node_h - 1) / 2)
                    }
                };
                let centers: Vec<usize> = children
                    .iter()
                    .map(|&f| pos.y[f] + (node_h - 1) / 2)
                    .collect();
                let top = centers
                    .iter()
                    .copied()
                    .min()
                    .unwrap_or(parent_line)
                    .min(parent_line);
                let base = centers
                    .iter()
                    .copied()
                    .max()
                    .unwrap_or(parent_line)
                    .max(parent_line);
                for line in top..=base {
                    let child = centers.contains(&line);
                    let above = line > top;
                    let below = line < base;
                    let left = line == parent_line;
                    // Four-cell gap: dot at the parent's exit, trunk, dash, arrow.
                    // In `Stage::Mark`, bridge continuously from `dot_x` to the trunk
                    // when a shorter sibling leaves trailing space inside its column.
                    if left {
                        grid.write(dot_x, line, EXIT_DOT);
                        for bx in (dot_x + 1)..=gap_x {
                            grid.write(bx, line, DOTTED_DASH);
                        }
                    }
                    grid.write(gap_x + 1, line, trunk(above, below, left, child));
                    if child {
                        let destination =
                            centers.iter().position(|&c| c == line).map(|k| children[k]);
                        draw_branch_tip(&mut grid, &mut highlights, gap_x, line, destination);
                    }
                }
            }
        }

        // Empty state and indicator of hidden ones.
        if self.nodes.is_empty() {
            let msg = match self.mascot {
                Some(MascotKind::Bee) => "(no active workers)",
                Some(MascotKind::Octopus | MascotKind::Robot | MascotKind::Codex) => {
                    "(no active agents)"
                }
                None => "(no agents running)",
            };
            let mut m = LineBuilder::new();
            m.fixed(msg);
            let x = root_w + GAP;
            let line = m.up_to(cols.saturating_sub(x));
            grid.write(x, pos.root_y + rh.saturating_sub(1) / 2, &line);
        }
        let mut drew_indicator = false;
        if plan.indicator && rows > 0 {
            let x = root_w + 1;
            let remaining = cols.saturating_sub(x);
            let n = plan.hidden;
            let text = [
                format!("+{n} active not shown"),
                format!("+{n} hidden"),
                format!("+{n}"),
            ]
            .into_iter()
            .find(|t| fixed_width(t) <= remaining);
            if let Some(t) = text {
                grid.write(x, rows - 1, &t);
                drew_indicator = true;
            }
        }

        let used_rows = match bus_y {
            Some(bus_row) => bus_row + 1,
            None => children_height(&self.nodes, &plan.admitted, node_h),
        };
        let free = plan.tree_lines.saturating_sub(used_rows);
        let info = GraphInfo {
            stage,
            live_count: self.live_count,
            hidden: plan.hidden,
            hidden_by_width: plan.hidden_by_width,
            free_lines: free as u16,
            min_column: (GAP + plan.min_width) as u16,
            node_height: node_h as u16,
            node_width: w as u16,
            visible_columns: plan.columns,
            total_columns: self.max_column,
            wrap_columns: actual_wrap_cols,
            root: root_area,
            nodes: nodes_info,
            highlights,
            pixel_cells,
            sprite_placements,
            candidates,
            indicator: drew_indicator,
        };
        let content_width = graph_content_width(grid.content_width(), &info, cols as u16);
        let dx = self.i.view.align.offset(cols as u16, content_width);
        let mut composition = Composition {
            lines: grid.lines(),
            info,
        };
        composition.shift_x(dx);
        if self.i.view.boxes_only {
            let bounds =
                graph_vertical_bounds(&composition.lines, &composition.info, screen_y, rows as u16);
            let dy = vertical_center_delta(bounds, rows as u16);
            composition.shift_y(dy);
        }
        composition
    }

    /// Root card with pixel-art sprite:
    /// - `coordinator ♛` Queen Bee or `claude ♛` Crowned Octopus (multi-agent mascot mode)
    /// - `main session` Gemini Sparkle ✦ or uncrowned Claude Octopus (solo/standard platform mode)
    #[allow(clippy::too_many_arguments)]
    fn draw_mascot_root(
        &self,
        style: RootStyle,
        grid: &mut Grid,
        highlights: &mut Vec<Highlight>,
        pixel_cells: &mut Vec<PixelCell>,
        sprite_placements: &mut Vec<SpritePlacement>,
        width: usize,
        root_y: usize,
        rh: usize,
        screen_y: u16,
    ) {
        if rh == 0 || width == 0 {
            return;
        }
        let s = &self.i.session;
        let theme = &self.i.theme;
        let (palette, palette_key, titles, narrow_prefix): (BeePalette, PaletteKey, &[&str], &str) =
            match style {
                RootStyle::Mascot(MascotKind::Bee) => (
                    QUEEN_PALETTE,
                    PaletteKey::Queen,
                    &["coordinator ♛", "coord ♛", "♛"],
                    "♛ ",
                ),
                RootStyle::Mascot(MascotKind::Octopus) => (
                    CLAUDE_LEAD_PALETTE,
                    PaletteKey::ClaudeLead,
                    &["claude ♛", "♛"],
                    "♛ ",
                ),
                RootStyle::Mascot(MascotKind::Robot) => (
                    OPENCODE_LEAD_PALETTE,
                    PaletteKey::OpenCodeLead,
                    &["opencode ♛", "oc ♛", "♛"],
                    "♛ ",
                ),
                RootStyle::Mascot(MascotKind::Codex) => (
                    CODEX_LEAD_PALETTE,
                    PaletteKey::CodexLead,
                    &["codex ♛", "cx ♛", "♛"],
                    "♛ ",
                ),
                RootStyle::Solo(SoloRootIcon::Gemini) => (
                    GOOGLE_CREATURE_PALETTE,
                    PaletteKey::Google,
                    &["main session", "main"],
                    "✦ ",
                ),
                RootStyle::Solo(SoloRootIcon::Claude) => (
                    CLAUDE_LEAD_PALETTE,
                    PaletteKey::ClaudeLead,
                    &["main session", "main"],
                    "● ",
                ),
                RootStyle::Solo(SoloRootIcon::OpenCode) => (
                    OPENCODE_LEAD_PALETTE,
                    PaletteKey::OpenCodeLead,
                    &["main session", "main"],
                    "◈ ",
                ),
                RootStyle::Solo(SoloRootIcon::Codex) => (
                    CODEX_LEAD_PALETTE,
                    PaletteKey::CodexLead,
                    &["main session", "main"],
                    "◎ ",
                ),
            };
        let gold = palette.accent;
        let status_color = if s.busy { WORKING_GREEN } else { SLEEP_MUTED };
        let status_glyph = if s.busy { "●" } else { "○" };
        let glyph = indicator(self.i.tick, s.busy).to_string();

        // Unframed plain-text fallback on ultra-narrow terminals.
        if width < MIN_ROOT_BOX_WIDTH {
            let mut plain: Vec<(String, bool)> = Vec::new();
            let mut m = LineBuilder::new();
            m.fixed(narrow_prefix).fixed(status_glyph);
            plain.push((m.up_to(width), true));
            let mut m = LineBuilder::new();
            root_value(&mut m, s.model.as_deref());
            plain.push((m.up_to(width), false));
            if let Some(a) = displayed_advisor(s) {
                let mut m = LineBuilder::new();
                root_value(&mut m, Some(a));
                plain.push((m.up_to(width), false));
            }
            let mut m = LineBuilder::new();
            match &s.effort {
                Some(e) => m.data(e),
                None => m.data_with("unknown", Some(Role::Dim)),
            };
            plain.push((m.up_to(width), false));
            for (k, (line, accent_gold)) in plain.into_iter().take(rh).enumerate() {
                grid.write(0, root_y + k, &line);
                if accent_gold {
                    push_highlight(
                        highlights,
                        screen_y,
                        0,
                        root_y + k,
                        width,
                        Role::Session,
                        gold,
                        true,
                    );
                }
            }
            return;
        }

        let interior = width - 2;
        let (top, glyph_col) = top_border(width, titles, Some(&glyph), false);
        let mut lines: Vec<String> = Vec::with_capacity(rh);
        let mut extra_hl: Vec<(usize, usize, usize, Role, Color, bool)> = Vec::new();
        lines.push(top.clone());

        let with_full_sprite = width >= 18;
        let mut sprite_start_col: Option<usize> = None;

        if with_full_sprite {
            // Layout inside box: `│ [5-col queen bee] [gap] [info text...] │`
            let gap = if interior >= SPRITE_WIDTH + 18 { 2 } else { 1 };
            let prefix_len = 1 + SPRITE_WIDTH + gap;
            let text_w = interior.saturating_sub(prefix_len);
            let label_col = if text_w >= 20 {
                Some(VALUE_COLUMN)
            } else if text_w >= 17 {
                Some(9)
            } else {
                None
            };
            sprite_start_col = Some(2);

            // Row 0: model
            let mut r0 = LineBuilder::new();
            if let Some(col) = label_col {
                field_at(&mut r0, "model:", col);
            }
            root_value(&mut r0, s.model.as_deref());

            // Optional advisor row (present iff `session.advisor` is set and distinct from `model`)
            let advisor_row = displayed_advisor(s).map(|a| {
                let mut ra = LineBuilder::new();
                if let Some(col) = label_col {
                    field_at(&mut ra, "advisor:", col);
                }
                root_value(&mut ra, Some(a));
                ra
            });

            // Last row: effort (with bar when space allows)
            let mut r_effort = LineBuilder::new();
            if let Some(col) = label_col {
                field_at(&mut r_effort, "effort:", col);
            }
            let effort_room = match label_col {
                Some(col) => text_w.saturating_sub(col),
                None => text_w,
            };
            let effort_need = 6 + s.effort.as_deref().map_or(7, fixed_width).min(6);
            if effort_room >= effort_need {
                if let Some((filled, empty)) = s.effort.as_deref().and_then(effort_graphic) {
                    r_effort
                        .fixed_with(&"▮".repeat(filled), Some(Role::Effort))
                        .fixed_with(&"▯".repeat(empty), Some(Role::Dim))
                        .fixed(" ");
                }
            }
            match &s.effort {
                Some(e) => r_effort.data(e),
                None => r_effort.data_with("unknown", Some(Role::Dim)),
            };

            let mut rows_builders = vec![r0];
            if let Some(ra) = advisor_row {
                rows_builders.push(ra);
            }
            rows_builders.push(r_effort);

            let pad = " ".repeat(prefix_len);
            for (k, builder) in rows_builders.into_iter().enumerate() {
                let (text, segments) = builder.up_to_with_segments(text_w);
                let row_idx = k + 1;
                for seg in segments {
                    let c = seg.color.unwrap_or_else(|| theme.color(seg.role));
                    extra_hl.push((
                        row_idx,
                        1 + prefix_len + seg.x,
                        seg.width,
                        seg.role,
                        c,
                        false,
                    ));
                }
                lines.push(finished_box_line(format!("{pad}{text}"), interior, "│"));
            }
        } else {
            // Compact framed coordinator card (6 <= width < 18): 2-cell mini-queen + model/effort.
            let prefix_len = 1 + MINI_BEE_WIDTH + 1;
            let text_w = interior.saturating_sub(prefix_len);
            let pad = " ".repeat(prefix_len);

            let mut r0 = LineBuilder::new();
            root_value(&mut r0, s.model.as_deref());
            let (t0, s0) = r0.up_to_with_segments(text_w);
            for seg in s0 {
                let c = seg.color.unwrap_or_else(|| theme.color(seg.role));
                extra_hl.push((1, 1 + prefix_len + seg.x, seg.width, seg.role, c, false));
            }
            lines.push(finished_box_line(format!("{pad}{t0}"), interior, "│"));

            if let Some(a) = displayed_advisor(s) {
                let mut ra = LineBuilder::new();
                root_value(&mut ra, Some(a));
                let (ta, sa) = ra.up_to_with_segments(interior.saturating_sub(1));
                let row_idx = lines.len();
                for seg in sa {
                    let c = seg.color.unwrap_or_else(|| theme.color(seg.role));
                    extra_hl.push((row_idx, 2 + seg.x, seg.width, seg.role, c, false));
                }
                lines.push(finished_box_line(format!(" {ta}"), interior, "│"));
            }

            let mut r_effort = LineBuilder::new();
            let compact_w = interior.saturating_sub(1);
            let effort_need = 6 + s.effort.as_deref().map_or(7, fixed_width).min(6);
            if compact_w >= effort_need {
                if let Some((filled, empty)) = s.effort.as_deref().and_then(effort_graphic) {
                    r_effort
                        .fixed_with(&"▮".repeat(filled), Some(Role::Effort))
                        .fixed_with(&"▯".repeat(empty), Some(Role::Dim))
                        .fixed(" ");
                }
            }
            match &s.effort {
                Some(e) => r_effort.data(e),
                None => r_effort.data_with("unknown", Some(Role::Dim)),
            };
            let (te, se) = r_effort.up_to_with_segments(compact_w);
            let row_idx = lines.len();
            for seg in se {
                let c = seg.color.unwrap_or_else(|| theme.color(seg.role));
                extra_hl.push((row_idx, 2 + seg.x, seg.width, seg.role, c, false));
            }
            lines.push(finished_box_line(format!(" {te}"), interior, "│"));
        }

        lines.push(bottom_border(width, false));
        lines.truncate(rh);

        // Write box lines and warm gold coordinator highlights.
        for (k, l) in lines.iter().enumerate() {
            grid.write(0, root_y + k, l);
            if k == 0 {
                push_highlight(
                    highlights,
                    screen_y,
                    0,
                    root_y,
                    width,
                    Role::Session,
                    gold,
                    false,
                );
                // Bold coordinator title & gleaming crown badge `♛`.
                if let Some(crown_col) = cell_of_char(l, '♛') {
                    if crown_col > 2 {
                        push_highlight(
                            highlights,
                            screen_y,
                            2,
                            root_y,
                            crown_col - 2,
                            Role::Session,
                            gold,
                            true,
                        );
                    }
                    push_highlight(
                        highlights,
                        screen_y,
                        crown_col,
                        root_y,
                        1,
                        Role::Session,
                        CROWN_BRIGHT,
                        true,
                    );
                }
                if let Some(c) = glyph_col {
                    push_highlight(
                        highlights,
                        screen_y,
                        c,
                        root_y,
                        1,
                        if s.busy { Role::Running } else { Role::Dim },
                        status_color,
                        s.busy,
                    );
                }
            } else {
                for (c, lw) in stroke_runs(l) {
                    push_highlight(
                        highlights,
                        screen_y,
                        c,
                        root_y + k,
                        lw,
                        Role::Session,
                        gold,
                        false,
                    );
                }
            }
        }
        for (row_idx, col, lw, role, color, bold) in extra_hl {
            if row_idx < rh {
                push_highlight(
                    highlights,
                    screen_y,
                    col,
                    root_y + row_idx,
                    lw,
                    role,
                    color,
                    bold,
                );
            }
        }

        // Overlay pixel-art root sprite (full 5x2 or compact 2-cell mini).
        let solo_state = if s.busy {
            AgentState::Running
        } else {
            AgentState::Completed
        };
        if let Some(col0) = sprite_start_col {
            let sprite = match style {
                RootStyle::Mascot(MascotKind::Bee) => render_bee(
                    BeeKind::Queen {
                        busy: s.busy,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Mascot(MascotKind::Octopus) => render_octopus(
                    OctopusKind::Lead {
                        busy: s.busy,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex) => render_robot(
                    RobotKind::Lead {
                        busy: s.busy,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Solo(SoloRootIcon::Gemini) => render_monster(
                    MonsterKind::Agent {
                        state: solo_state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Solo(SoloRootIcon::Claude) => render_octopus(
                    OctopusKind::Agent {
                        state: solo_state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex) => render_robot(
                    RobotKind::Agent {
                        state: solo_state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
            };
            for (r, row_glyphs) in sprite.iter().enumerate() {
                if 1 + r < rh {
                    write_sprite_row(
                        grid,
                        pixel_cells,
                        screen_y,
                        col0,
                        root_y + 1 + r,
                        row_glyphs,
                    );
                }
            }
            if rh >= 3
                && col0 + SPRITE_WIDTH <= grid.cols
                && root_y + 1 + SPRITE_HEIGHT <= grid.rows
            {
                let variant = match (style, s.busy) {
                    (RootStyle::Mascot(MascotKind::Bee), true) if self.i.tick % 2 == 0 => {
                        SpriteVariant::QueenWorking0
                    }
                    (RootStyle::Mascot(MascotKind::Bee), true) => SpriteVariant::QueenWorking1,
                    (RootStyle::Mascot(MascotKind::Bee), false) => SpriteVariant::QueenWaiting,
                    (RootStyle::Mascot(MascotKind::Octopus), true) if self.i.tick % 2 == 0 => {
                        SpriteVariant::OctopusLeadWorking0
                    }
                    (RootStyle::Mascot(MascotKind::Octopus), true) => {
                        SpriteVariant::OctopusLeadWorking1
                    }
                    (RootStyle::Mascot(MascotKind::Octopus), false) => {
                        SpriteVariant::OctopusLeadWaiting
                    }
                    (RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex), true)
                        if self.i.tick % 2 == 0 =>
                    {
                        SpriteVariant::RobotLeadWorking0
                    }
                    (RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex), true) => {
                        SpriteVariant::RobotLeadWorking1
                    }
                    (RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex), false) => {
                        SpriteVariant::RobotLeadWaiting
                    }
                    (RootStyle::Solo(SoloRootIcon::Gemini), true) if self.i.tick % 2 == 0 => {
                        SpriteVariant::MonsterAgentWorking0
                    }
                    (RootStyle::Solo(SoloRootIcon::Gemini), true) => {
                        SpriteVariant::MonsterAgentWorking1
                    }
                    (RootStyle::Solo(SoloRootIcon::Gemini), false) => {
                        SpriteVariant::MonsterAgentWaiting
                    }
                    (RootStyle::Solo(SoloRootIcon::Claude), true) if self.i.tick % 2 == 0 => {
                        SpriteVariant::OctopusAgentWorking0
                    }
                    (RootStyle::Solo(SoloRootIcon::Claude), true) => {
                        SpriteVariant::OctopusAgentWorking1
                    }
                    (RootStyle::Solo(SoloRootIcon::Claude), false) => {
                        SpriteVariant::OctopusAgentWaiting
                    }
                    (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), true)
                        if self.i.tick % 2 == 0 =>
                    {
                        SpriteVariant::RobotAgentWorking0
                    }
                    (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), true) => {
                        SpriteVariant::RobotAgentWorking1
                    }
                    (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), false) => {
                        SpriteVariant::RobotAgentWaiting
                    }
                };
                sprite_placements.push(SpritePlacement {
                    col: col0 as u16,
                    row: screen_y + (root_y + 1) as u16,
                    cols: SPRITE_WIDTH as u16,
                    rows: SPRITE_HEIGHT as u16,
                    sprite: SpriteKey {
                        variant,
                        palette: palette_key,
                    },
                });
            } else if rh == 2 && col0 + MINI_BEE_WIDTH <= grid.cols && root_y + 2 <= grid.rows {
                let variant = root_mini_variant(style, s.busy, self.i.tick);
                sprite_placements.push(SpritePlacement {
                    col: col0 as u16,
                    row: screen_y + (root_y + 1) as u16,
                    cols: MINI_BEE_WIDTH as u16,
                    rows: 1,
                    sprite: SpriteKey {
                        variant,
                        palette: palette_key,
                    },
                });
            }
        } else if rh > 1 {
            let mini = match style {
                RootStyle::Mascot(MascotKind::Bee) => render_mini_bee(
                    BeeKind::Queen {
                        busy: s.busy,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Mascot(MascotKind::Octopus) => render_mini_octopus(
                    OctopusKind::Lead {
                        busy: s.busy,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex) => render_mini_robot(
                    RobotKind::Lead {
                        busy: s.busy,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Solo(SoloRootIcon::Gemini) => render_mini_monster(
                    MonsterKind::Agent {
                        state: solo_state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Solo(SoloRootIcon::Claude) => render_mini_octopus(
                    OctopusKind::Agent {
                        state: solo_state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex) => render_mini_robot(
                    RobotKind::Agent {
                        state: solo_state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
            };
            write_sprite_row(grid, pixel_cells, screen_y, 2, root_y + 1, &mini);
            if 2 + MINI_BEE_WIDTH <= grid.cols && root_y + 2 <= grid.rows {
                let variant = root_mini_variant(style, s.busy, self.i.tick);
                sprite_placements.push(SpritePlacement {
                    col: 2,
                    row: screen_y + (root_y + 1) as u16,
                    cols: MINI_BEE_WIDTH as u16,
                    rows: 1,
                    sprite: SpriteKey {
                        variant,
                        palette: palette_key,
                    },
                });
            }
        }
    }

    /// Rich 1-row mascot mark: `[2-cell mini-mascot] name ● status`, degrading
    /// with the available width down to the bare mini-mascot. Returns the exact
    /// drawn width in cells (`<= w`).
    #[allow(clippy::too_many_arguments)]
    fn draw_mascot_mark(
        &self,
        card: CardMascot,
        n: &Node<'_>,
        label: &str,
        palette_key: &str,
        palette: BeePalette,
        (x, y, w): (usize, usize, usize),
        screen_y: u16,
        grid: &mut Grid,
        highlights: &mut Vec<Highlight>,
        pixel_cells: &mut Vec<PixelCell>,
        sprite_placements: &mut Vec<SpritePlacement>,
    ) -> usize {
        let v = n.v;
        let tick = self.i.tick;
        let running = v.state == AgentState::Running;
        let (status_glyph, status_word, status_color) = worker_status_badge(v.state);
        let mini = match card {
            CardMascot::Bee => render_mini_bee(
                BeeKind::Worker {
                    state: v.state,
                    tick,
                },
                palette,
            ),
            CardMascot::Octopus => render_mini_octopus(
                OctopusKind::Agent {
                    state: v.state,
                    tick,
                },
                palette,
            ),
            CardMascot::Monster => render_mini_monster(
                MonsterKind::Agent {
                    state: v.state,
                    tick,
                },
                palette,
            ),
            CardMascot::Robot => render_mini_robot(
                RobotKind::Agent {
                    state: v.state,
                    tick,
                },
                palette,
            ),
        };
        write_sprite_row(grid, pixel_cells, screen_y, x, y, &mini);
        if x + MINI_BEE_WIDTH <= grid.cols && y < grid.rows {
            let frame = tick % 2;
            let variant = match (card, v.state) {
                (CardMascot::Bee, AgentState::Running) if frame == 0 => {
                    SpriteVariant::MiniWorkerWorking0
                }
                (CardMascot::Bee, AgentState::Running) => SpriteVariant::MiniWorkerWorking1,
                (CardMascot::Bee, AgentState::Completed) => SpriteVariant::MiniWorkerWaiting,
                (CardMascot::Bee, AgentState::Interrupted | AgentState::Unknown) => {
                    SpriteVariant::MiniWorkerStopped
                }
                (CardMascot::Octopus, AgentState::Running) if frame == 0 => {
                    SpriteVariant::MiniOctopusWorking0
                }
                (CardMascot::Octopus, AgentState::Running) => SpriteVariant::MiniOctopusWorking1,
                (CardMascot::Octopus, AgentState::Completed) => SpriteVariant::MiniOctopusWaiting,
                (CardMascot::Octopus, AgentState::Interrupted | AgentState::Unknown) => {
                    SpriteVariant::MiniOctopusStopped
                }
                (CardMascot::Monster, AgentState::Running) if frame == 0 => {
                    SpriteVariant::MiniMonsterWorking0
                }
                (CardMascot::Monster, AgentState::Running) => SpriteVariant::MiniMonsterWorking1,
                (CardMascot::Monster, AgentState::Completed) => SpriteVariant::MiniMonsterWaiting,
                (CardMascot::Monster, AgentState::Interrupted | AgentState::Unknown) => {
                    SpriteVariant::MiniMonsterStopped
                }
                (CardMascot::Robot, AgentState::Running) if frame == 0 => {
                    SpriteVariant::MiniRobotWorking0
                }
                (CardMascot::Robot, AgentState::Running) => SpriteVariant::MiniRobotWorking1,
                (CardMascot::Robot, AgentState::Completed) => SpriteVariant::MiniRobotWaiting,
                (CardMascot::Robot, AgentState::Interrupted | AgentState::Unknown) => {
                    SpriteVariant::MiniRobotStopped
                }
            };
            sprite_placements.push(SpritePlacement {
                col: x as u16,
                row: screen_y + y as u16,
                cols: MINI_BEE_WIDTH as u16,
                rows: 1,
                sprite: SpriteKey {
                    variant,
                    palette: PaletteKey::for_worker(palette_key, v.state),
                },
            });
        }
        let accent = palette.accent;
        let name_role = if n.live {
            Role::Family(Family::from_model(v.model.as_deref()))
        } else {
            Role::Dim
        };
        let badge_role = if n.live { Role::Running } else { Role::Dim };
        let spinner_glyph;
        let glyph: &str = if running {
            spinner_glyph = indicator(tick, true).to_string();
            &spinner_glyph
        } else {
            status_glyph
        };
        let text_x = x + MINI_BEE_WIDTH + 1;
        if w >= 14 {
            let badge_w = 2 + fixed_width(status_word);
            let name_w = w.saturating_sub(MINI_BEE_WIDTH + 1 + 1 + badge_w);
            let name = abbreviate(label, name_w);
            grid.write(text_x, y, &name);
            let nw = fixed_width(&name);
            push_highlight(
                highlights, screen_y, text_x, y, nw, name_role, accent, running,
            );
            let bx = text_x + nw + 1;
            grid.write(bx, y, &format!("{glyph} {status_word}"));
            push_highlight(
                highlights,
                screen_y,
                bx,
                y,
                badge_w,
                badge_role,
                status_color,
                running,
            );
            MINI_BEE_WIDTH + 1 + nw + 1 + badge_w
        } else if w >= 6 {
            let reserve = if w >= 8 { 2 } else { 0 };
            let name = abbreviate(label, w - MINI_BEE_WIDTH - 1 - reserve);
            grid.write(text_x, y, &name);
            let nw = fixed_width(&name);
            push_highlight(
                highlights, screen_y, text_x, y, nw, name_role, accent, running,
            );
            if reserve > 0 {
                let bx = text_x + nw + 1;
                grid.write(bx, y, glyph);
                push_highlight(
                    highlights,
                    screen_y,
                    bx,
                    y,
                    1,
                    badge_role,
                    status_color,
                    running,
                );
            }
            MINI_BEE_WIDTH + 1 + nw + reserve
        } else if w >= 4 {
            let bx = x + MINI_BEE_WIDTH + 1;
            grid.write(bx, y, glyph);
            push_highlight(
                highlights,
                screen_y,
                bx,
                y,
                1,
                badge_role,
                status_color,
                running,
            );
            MINI_BEE_WIDTH + 2
        } else {
            MINI_BEE_WIDTH.min(w)
        }
    }

    /// Renders a 1-row non-mascot / passthrough mark in mascot-card sessions
    /// (`□ <label> · <state>` dimmed, degrading cleanly with `w` down to `□`),
    /// without a mascot sprite or animation. Returns the exact drawn width (`<= w`).
    #[allow(clippy::too_many_arguments)]
    fn draw_non_mascot_mark(
        &self,
        n: &Node<'_>,
        x: usize,
        y: usize,
        w: usize,
        screen_y: u16,
        grid: &mut Grid,
        highlights: &mut Vec<Highlight>,
    ) -> usize {
        let theme = &self.i.theme;
        let (role, glyph) = if n.live {
            (Role::Family(Family::from_model(n.v.model.as_deref())), "■")
        } else {
            (Role::Dim, "□")
        };
        let color = theme.color(role);
        let label = passthrough_mark_label(n.v);
        let text = if w < 4 {
            glyph.to_owned()
        } else if n.live {
            let name = abbreviate(label.as_deref().unwrap_or("agent"), w - 2);
            format!("{glyph} {name}")
        } else {
            let state = state_text(n.v.state);
            match label.as_deref() {
                Some(lbl) => {
                    let suffix = format!(" · {state}");
                    let suffix_w = fixed_width(&suffix);
                    if w >= 2 + 2 + suffix_w {
                        let name = abbreviate(lbl, w - 2 - suffix_w);
                        format!("{glyph} {name}{suffix}")
                    } else {
                        let name = abbreviate(lbl, w - 2);
                        format!("{glyph} {name}")
                    }
                }
                None => {
                    if w >= 2 + fixed_width(state) {
                        format!("{glyph} {state}")
                    } else {
                        glyph.to_owned()
                    }
                }
            }
        };
        let drawn = fixed_width(&text).min(w);
        grid.write(x, y, &text);
        push_highlight(highlights, screen_y, x, y, drawn, role, color, false);
        drawn
    }

    /// Renders a single mascot agent node card (Swarm Bee worker, Antigravity
    /// Monster regular subagent, or Claude Octopus subagent), or degraded
    /// compact/mark form, with its deterministic vibrant palette, pixel-art
    /// sprite, and lifecycle state indicators. Returns the exact drawn width (`<= w`).
    #[allow(clippy::too_many_arguments)]
    fn draw_mascot_agent_node(
        &self,
        card: CardMascot,
        n: &Node<'_>,
        stage: Stage,
        x: usize,
        y: usize,
        w: usize,
        screen_y: u16,
        grid: &mut Grid,
        highlights: &mut Vec<Highlight>,
        pixel_cells: &mut Vec<PixelCell>,
        sprite_placements: &mut Vec<SpritePlacement>,
    ) -> usize {
        let v = n.v;
        let label = card_mascot_label(card, v);
        let palette_key = card_mascot_palette_key(card, v, &label);
        let palette = card_mascot_palette(card, v);
        let accent = palette.accent;
        let (status_glyph, status_word, status_color) = worker_status_badge(v.state);
        let spinner_glyph;
        let active_glyph: &str = if v.state == AgentState::Running {
            spinner_glyph = indicator(self.i.tick, true).to_string();
            &spinner_glyph
        } else {
            status_glyph
        };
        let dashed = !n.live;
        let side = if n.live { "│" } else { "┆" };
        let interior = w.saturating_sub(2);
        let role_for_node = Role::Family(Family::from_model(v.model.as_deref()));

        if stage == Stage::Mark {
            if w < MINI_BEE_WIDTH {
                let glyph = match v.state {
                    AgentState::Running => "■",
                    AgentState::Completed | AgentState::Unknown => "□",
                    AgentState::Interrupted => "×",
                };
                grid.write(x, y, glyph);
                push_highlight(highlights, screen_y, x, y, 1, role_for_node, accent, n.live);
                return 1;
            }
            return self.draw_mascot_mark(
                card,
                n,
                &label,
                palette_key,
                palette,
                (x, y, w),
                screen_y,
                grid,
                highlights,
                pixel_cells,
                sprite_placements,
            );
        }

        if stage == Stage::DescriptionOnly {
            let (top, _) = top_border(w, &[], None, dashed);
            let bottom = bottom_border(w, dashed);
            let text_w = interior.saturating_sub(3);
            let short_name = abbreviate(&label, text_w);
            let mut m = LineBuilder::new();
            m.fixed(" ").fixed(active_glyph).fixed(" ");
            abbreviated_data(&mut m, &short_name);
            let mid = box_line(m, interior, side);
            let lines = [top, mid, bottom];
            for (k, l) in lines.iter().enumerate() {
                grid.write(x, y + k, l);
                for (c, lw) in stroke_runs(l) {
                    push_highlight(
                        highlights,
                        screen_y,
                        x + c,
                        y + k,
                        lw,
                        role_for_node,
                        accent,
                        false,
                    );
                }
            }
            push_highlight(
                highlights,
                screen_y,
                x + 2,
                y + 1,
                1,
                if n.live { Role::Running } else { Role::Dim },
                status_color,
                n.live,
            );
            let name_w = fixed_width(&short_name);
            push_highlight(
                highlights,
                screen_y,
                x + 4,
                y + 1,
                name_w,
                role_for_node,
                accent,
                n.live,
            );
            return w;
        }

        if stage == Stage::NoName {
            // Compact 3-line card: `│ [2-cell mini-bee] ● name │`
            let (top, _) = top_border(w, &[], None, dashed);
            let bottom = bottom_border(w, dashed);
            let prefix_len = 1 + MINI_BEE_WIDTH + 1;
            let text_w = interior.saturating_sub(prefix_len + 2);
            let short_name = abbreviate(&label, text_w);
            let pad = " ".repeat(prefix_len);
            let mut m = LineBuilder::new();
            m.fixed(&pad).fixed(active_glyph).fixed(" ");
            abbreviated_data(&mut m, &short_name);
            let mid = box_line(m, interior, side);
            let lines = [top, mid, bottom];
            for (k, l) in lines.iter().enumerate() {
                grid.write(x, y + k, l);
                for (c, lw) in stroke_runs(l) {
                    push_highlight(
                        highlights,
                        screen_y,
                        x + c,
                        y + k,
                        lw,
                        role_for_node,
                        accent,
                        false,
                    );
                }
            }
            let mini = match card {
                CardMascot::Bee => render_mini_bee(
                    BeeKind::Worker {
                        state: v.state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                CardMascot::Octopus => render_mini_octopus(
                    OctopusKind::Agent {
                        state: v.state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                CardMascot::Monster => render_mini_monster(
                    MonsterKind::Agent {
                        state: v.state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
                CardMascot::Robot => render_mini_robot(
                    RobotKind::Agent {
                        state: v.state,
                        tick: self.i.tick,
                    },
                    palette,
                ),
            };
            write_sprite_row(grid, pixel_cells, screen_y, x + 2, y + 1, &mini);
            if x + 2 + MINI_BEE_WIDTH <= grid.cols && y + 2 <= grid.rows {
                let frame = self.i.tick % 2;
                let variant = match (card, v.state) {
                    (CardMascot::Bee, AgentState::Running) if frame == 0 => {
                        SpriteVariant::MiniWorkerWorking0
                    }
                    (CardMascot::Bee, AgentState::Running) => SpriteVariant::MiniWorkerWorking1,
                    (CardMascot::Bee, AgentState::Completed) => SpriteVariant::MiniWorkerWaiting,
                    (CardMascot::Bee, AgentState::Interrupted | AgentState::Unknown) => {
                        SpriteVariant::MiniWorkerStopped
                    }
                    (CardMascot::Octopus, AgentState::Running) if frame == 0 => {
                        SpriteVariant::MiniOctopusWorking0
                    }
                    (CardMascot::Octopus, AgentState::Running) => {
                        SpriteVariant::MiniOctopusWorking1
                    }
                    (CardMascot::Octopus, AgentState::Completed) => {
                        SpriteVariant::MiniOctopusWaiting
                    }
                    (CardMascot::Octopus, AgentState::Interrupted | AgentState::Unknown) => {
                        SpriteVariant::MiniOctopusStopped
                    }
                    (CardMascot::Monster, AgentState::Running) if frame == 0 => {
                        SpriteVariant::MiniMonsterWorking0
                    }
                    (CardMascot::Monster, AgentState::Running) => {
                        SpriteVariant::MiniMonsterWorking1
                    }
                    (CardMascot::Monster, AgentState::Completed) => {
                        SpriteVariant::MiniMonsterWaiting
                    }
                    (CardMascot::Monster, AgentState::Interrupted | AgentState::Unknown) => {
                        SpriteVariant::MiniMonsterStopped
                    }
                    (CardMascot::Robot, AgentState::Running) if frame == 0 => {
                        SpriteVariant::MiniRobotWorking0
                    }
                    (CardMascot::Robot, AgentState::Running) => SpriteVariant::MiniRobotWorking1,
                    (CardMascot::Robot, AgentState::Completed) => SpriteVariant::MiniRobotWaiting,
                    (CardMascot::Robot, AgentState::Interrupted | AgentState::Unknown) => {
                        SpriteVariant::MiniRobotStopped
                    }
                };
                sprite_placements.push(SpritePlacement {
                    col: (x + 2) as u16,
                    row: screen_y + (y + 1) as u16,
                    cols: MINI_BEE_WIDTH as u16,
                    rows: 1,
                    sprite: SpriteKey {
                        variant,
                        palette: PaletteKey::for_worker(palette_key, v.state),
                    },
                });
            }
            let status_col = x + 1 + prefix_len;
            push_highlight(
                highlights,
                screen_y,
                status_col,
                y + 1,
                1,
                if n.live { Role::Running } else { Role::Dim },
                status_color,
                n.live,
            );
            let name_w = fixed_width(&short_name);
            push_highlight(
                highlights,
                screen_y,
                status_col + 2,
                y + 1,
                name_w,
                role_for_node,
                accent,
                n.live,
            );
            return w;
        }

        // Stage::Full — 4-line Swarm Worker Bee Card mirroring `main session` style.
        let title = abbreviate(&label, interior.saturating_sub(4));
        let titles: [&str; 1] = [&title];
        let (top, glyph_col) = top_border(
            w,
            if title.is_empty() { &[] } else { &titles },
            Some(active_glyph),
            dashed,
        );
        let bottom = bottom_border(w, dashed);
        let gap = if interior >= SPRITE_WIDTH + 17 { 2 } else { 1 };
        let prefix_len = 1 + SPRITE_WIDTH + gap;
        let text_w = interior.saturating_sub(prefix_len);
        let show_labels = text_w >= 15;
        let value_w = if show_labels {
            text_w.saturating_sub(WORKER_VALUE_COLUMN)
        } else {
            text_w
        };
        let pad = " ".repeat(prefix_len);

        // Interior row 0: `model:  <abbreviated-model>` (or `role:   swarm` / `kind:   <kind>`).
        let (row0_label, row0_val) = match (card, v.model.as_deref()) {
            (_, Some(m)) if !m.trim().is_empty() => ("model:", present_model(Some(m))),
            (CardMascot::Bee, _) => ("role:", "swarm".to_owned()),
            (CardMascot::Octopus | CardMascot::Monster | CardMascot::Robot, _) => {
                ("kind:", octopus_kind_fallback(v))
            }
        };
        let mut r0 = LineBuilder::new();
        r0.fixed(&pad);
        if show_labels {
            field_at(&mut r0, row0_label, WORKER_VALUE_COLUMN);
        }
        let val0_text = abbreviate(&row0_val, value_w);
        abbreviated_data(&mut r0, &val0_text);
        let line0 = box_line(r0, interior, side);

        // Interior row 1: for Octopus / Monster / Robot subagents, `task:   <description>` if distinct from title;
        // otherwise `status: <working|waiting|unknown>`.
        let task_val = if matches!(
            card,
            CardMascot::Octopus | CardMascot::Monster | CardMascot::Robot
        ) {
            octopus_task_value(v, &label)
        } else {
            None
        };
        let (row1_label, row1_val, is_status_row) = match task_val {
            Some(task) => ("task:", abbreviate(&task, value_w), false),
            None => ("status:", abbreviate(status_word, value_w), true),
        };
        let mut r1 = LineBuilder::new();
        r1.fixed(&pad);
        if show_labels {
            field_at(&mut r1, row1_label, WORKER_VALUE_COLUMN);
        }
        if is_status_row {
            r1.fixed(&row1_val);
        } else {
            abbreviated_data(&mut r1, &row1_val);
        }
        let line1 = box_line(r1, interior, side);

        let lines = [top, line0, line1, bottom];
        for (k, l) in lines.iter().enumerate() {
            grid.write(x, y + k, l);
            for (c, lw) in stroke_runs(l) {
                push_highlight(
                    highlights,
                    screen_y,
                    x + c,
                    y + k,
                    lw,
                    role_for_node,
                    accent,
                    false,
                );
            }
        }

        // Top border title: agent label in vibrant palette color + status glyph.
        let title_w = fixed_width(&title);
        if title_w > 0 && interior >= title_w + 4 {
            push_highlight(
                highlights,
                screen_y,
                x + 2,
                y,
                title_w,
                role_for_node,
                accent,
                v.state != AgentState::Interrupted,
            );
        }
        if let Some(c) = glyph_col {
            push_highlight(
                highlights,
                screen_y,
                x + c,
                y,
                1,
                if n.live { Role::Running } else { Role::Dim },
                status_color,
                n.live,
            );
        }

        // Interior row 1: status value (`working` / `waiting` / `unknown`) in lifecycle color.
        if is_status_row {
            let status_val_col =
                x + 1 + prefix_len + if show_labels { WORKER_VALUE_COLUMN } else { 0 };
            let status_w = fixed_width(&row1_val);
            push_highlight(
                highlights,
                screen_y,
                status_val_col,
                y + 2,
                status_w,
                if n.live { Role::Running } else { Role::Dim },
                status_color,
                false,
            );
        }

        // Overlay 5x2 half-block pixel-art sprite!
        let sprite = match card {
            CardMascot::Bee => render_bee(
                BeeKind::Worker {
                    state: v.state,
                    tick: self.i.tick,
                },
                palette,
            ),
            CardMascot::Octopus => render_octopus(
                OctopusKind::Agent {
                    state: v.state,
                    tick: self.i.tick,
                },
                palette,
            ),
            CardMascot::Monster => render_monster(
                MonsterKind::Agent {
                    state: v.state,
                    tick: self.i.tick,
                },
                palette,
            ),
            CardMascot::Robot => render_robot(
                RobotKind::Agent {
                    state: v.state,
                    tick: self.i.tick,
                },
                palette,
            ),
        };
        for (r, row_glyphs) in sprite.iter().enumerate() {
            write_sprite_row(grid, pixel_cells, screen_y, x + 2, y + 1 + r, row_glyphs);
        }
        if x + 2 + SPRITE_WIDTH <= grid.cols && y + 1 + SPRITE_HEIGHT <= grid.rows {
            let variant = match (card, v.state) {
                (CardMascot::Bee, AgentState::Running) if self.i.tick % 2 == 0 => {
                    SpriteVariant::WorkerWorking0
                }
                (CardMascot::Bee, AgentState::Running) => SpriteVariant::WorkerWorking1,
                (CardMascot::Bee, AgentState::Completed) => SpriteVariant::WorkerWaiting,
                (CardMascot::Bee, AgentState::Interrupted | AgentState::Unknown) => {
                    SpriteVariant::WorkerStopped
                }
                (CardMascot::Octopus, AgentState::Running) if self.i.tick % 2 == 0 => {
                    SpriteVariant::OctopusAgentWorking0
                }
                (CardMascot::Octopus, AgentState::Running) => SpriteVariant::OctopusAgentWorking1,
                (CardMascot::Octopus, AgentState::Completed) => SpriteVariant::OctopusAgentWaiting,
                (CardMascot::Octopus, AgentState::Interrupted | AgentState::Unknown) => {
                    SpriteVariant::OctopusAgentStopped
                }
                (CardMascot::Monster, AgentState::Running) if self.i.tick % 2 == 0 => {
                    SpriteVariant::MonsterAgentWorking0
                }
                (CardMascot::Monster, AgentState::Running) => SpriteVariant::MonsterAgentWorking1,
                (CardMascot::Monster, AgentState::Completed) => SpriteVariant::MonsterAgentWaiting,
                (CardMascot::Monster, AgentState::Interrupted | AgentState::Unknown) => {
                    SpriteVariant::MonsterAgentStopped
                }
                (CardMascot::Robot, AgentState::Running) if self.i.tick % 2 == 0 => {
                    SpriteVariant::RobotAgentWorking0
                }
                (CardMascot::Robot, AgentState::Running) => SpriteVariant::RobotAgentWorking1,
                (CardMascot::Robot, AgentState::Completed) => SpriteVariant::RobotAgentWaiting,
                (CardMascot::Robot, AgentState::Interrupted | AgentState::Unknown) => {
                    SpriteVariant::RobotAgentStopped
                }
            };
            sprite_placements.push(SpritePlacement {
                col: (x + 2) as u16,
                row: screen_y + (y + 1) as u16,
                cols: SPRITE_WIDTH as u16,
                rows: SPRITE_HEIGHT as u16,
                sprite: SpriteKey {
                    variant,
                    palette: PaletteKey::for_worker(palette_key, v.state),
                },
            });
        }
        w
    }

    /// Renders a non-swarm helper subagent inside a Swarm session at `Stage::Full`
    /// (4 lines tall so it aligns with sibling/parent Swarm worker bee cards).
    #[allow(clippy::too_many_arguments)]
    fn draw_swarm_helper_full_node(
        &self,
        n: &Node<'_>,
        x: usize,
        y: usize,
        w: usize,
        screen_y: u16,
        grid: &mut Grid,
        highlights: &mut Vec<Highlight>,
    ) {
        let theme = &self.i.theme;
        let family = Role::Family(Family::from_model(n.v.model.as_deref()));
        let (base_lines, marks) = self.node_lines(n, Stage::Full, w);
        let side = if n.live { "│" } else { "┆" };
        let interior = w.saturating_sub(2);
        let blank = finished_box_line(String::new(), interior, side);
        let mut lines = Vec::with_capacity(SPRITE_HEIGHT + BORDER_LINES as usize);
        if let Some(top) = base_lines.first() {
            lines.push(top.clone());
        }
        if let Some(mid) = base_lines.get(1) {
            lines.push(mid.clone());
        }
        lines.push(blank);
        if let Some(bot) = base_lines.last() {
            lines.push(bot.clone());
        }

        for (k, l) in lines.iter().enumerate() {
            grid.write(x, y + k, l);
        }
        if n.live {
            for (k, l) in lines.iter().enumerate() {
                for (c, lw) in stroke_runs(l) {
                    push_highlight(
                        highlights,
                        screen_y,
                        x + c,
                        y + k,
                        lw,
                        family,
                        theme.color(family),
                        false,
                    );
                }
            }
        } else {
            for k in 0..lines.len() {
                push_highlight(
                    highlights,
                    screen_y,
                    x,
                    y + k,
                    w,
                    Role::Dim,
                    theme.color(Role::Dim),
                    false,
                );
            }
        }
        for (k, c, lw, role) in marks {
            let mapped_k = if k >= 2 { k + 1 } else { k };
            let p = role.unwrap_or(family);
            push_highlight(
                highlights,
                screen_y,
                x + c,
                y + mapped_k,
                lw,
                p,
                theme.color(p),
                false,
            );
        }
    }

    /// Lines of a node (box with border), already with the exact width `w` and the
    /// height [`Stage::node_height`], and the runs to color: `(line, column,
    /// width, role)`; role `None` = the node's family color.
    ///
    /// The border comes from `Stage::node_height` and from the two sides inside `w`: the
    /// positioner reserved exactly this rectangle. Active has a plain border;
    /// the passthrough node, dotted, and the shape already tells them apart without color (4.4).
    /// The running glyph sits in the title, on the top border.
    #[allow(clippy::type_complexity)]
    fn node_lines(
        &self,
        n: &Node<'_>,
        stage: Stage,
        w: usize,
    ) -> (Vec<String>, Vec<(usize, usize, usize, Option<Role>)>) {
        let v = n.v;
        if stage == Stage::Mark {
            let glyph = if n.live { "■" } else { "□" };
            return (vec![glyph.to_owned()], vec![(0, 0, 1, None)]);
        }
        let side = if n.live { "│" } else { "┆" };
        let interior = w.saturating_sub(2);
        let description = sanitize(v.description.as_deref().unwrap_or(""));
        // The glyph belongs to the node, not the session: whoever moves is whoever works, and the node
        // running works even with the main session idle.
        let glyph = indicator(self.i.tick, n.live).to_string();
        let mut marks = Vec::new();

        let framed = |fill: &mut dyn FnMut(&mut LineBuilder)| {
            let mut m = LineBuilder::new();
            fill(&mut m);
            box_line(m, interior, side)
        };
        // Description abbreviated to what is left after the text that comes before it (D7).
        let description_within = |before: usize| {
            let d = if description.is_empty() {
                "(no description)".to_owned()
            } else {
                description.clone()
            };
            abbreviate(&d, interior.saturating_sub(before))
        };
        let state = state_text(v.state);

        // Border title (only in the full step): `kind ■ model`, the square in the
        // family color and the model as text beside it (color is never the only
        // carrier). If it does not fit, the kind shortens; finally the model drops.
        let mut title: Option<(String, usize)> = None;
        if stage == Stage::Full {
            let kind = sanitize(v.kind.as_deref().unwrap_or("agent"));
            let model = present_model(v.model.as_deref());
            // ` title `: two margins inside the corners.
            let fits = interior.saturating_sub(2);
            // The model needs at least `MIN_MODEL` cells to be worth it.
            const MIN_MODEL: usize = 6;
            let t = fixed_width(&kind);
            let (name, after) = if t + 3 + fixed_width(&model) <= fits {
                (kind, format!(" ■ {model}"))
            } else if fits >= t + 3 + MIN_MODEL {
                // The kind fits whole; the model is cut with `…` (explicit cut).
                (kind, format!(" ■ {}", abbreviate(&model, fits - t - 3)))
            } else if fits >= 2 + 3 + MIN_MODEL {
                let room = fits - 3 - MIN_MODEL;
                (
                    abbreviate(&kind, room),
                    format!(" ■ {}", abbreviate(&model, MIN_MODEL)),
                )
            } else {
                (abbreviate(&kind, fits.saturating_sub(2)), " ■".to_owned())
            };
            let col = 2 + fixed_width(&name) + 1;
            title = Some((format!("{name}{after}"), col));
        }
        let mut lines: Vec<String> = Vec::new();
        let titles: Vec<&str> = title.iter().map(|(t, _)| t.as_str()).collect();
        let (top, _) = top_border(w, &titles, None, !n.live);
        lines.push(top);
        if let Some((t, col)) = &title {
            // Only mark the square if the title fit on the border.
            if lines[0].contains(t.as_str()) {
                marks.push((0, *col, 1, None));
            }
        }

        // Content: one line. The active one carries the running glyph before the
        // description (only the full step paints it); the passthrough, the state as text.
        let with_glyph = n.live && stage != Stage::DescriptionOnly;
        let l = if n.live {
            if with_glyph {
                let d = description_within(3);
                let role = (stage == Stage::Full).then_some(Role::Running);
                marks.push((1, 2, 1, role));
                framed(&mut |m| {
                    m.fixed(" ").fixed(&glyph).fixed(" ");
                    abbreviated_data(m, &d);
                })
            } else {
                let d = description_within(0);
                marks.push((1, 1, interior, None));
                framed(&mut |m| abbreviated_data(m, &d))
            }
        } else if stage == Stage::DescriptionOnly {
            let d = description_within(fixed_width(state) + 3);
            framed(&mut |m| {
                m.fixed(state).fixed(" · ");
                abbreviated_data(m, &d);
            })
        } else {
            let d = description_within(fixed_width(state) + 5);
            framed(&mut |m| {
                m.fixed(" ").fixed(state).fixed(" · ");
                abbreviated_data(m, &d);
            })
        };
        lines.push(l);
        lines.push(bottom_border(w, !n.live));
        (lines, marks)
    }
}

/// The stage that hides the fewest wins and, on a tie, the least degraded. If even
/// so some agent is left out, the stage is the mark: the spec only stops displaying
/// agents after the last step, so a node with text never coexists with the
/// hidden indicator (finding 10).
fn choose(plans: Vec<Plan>) -> Option<Plan> {
    let least = plans.iter().map(|p| p.hidden).min()?;
    let mark_ties = plans
        .iter()
        .any(|p| p.stage == Stage::Mark && p.hidden == least);
    let target = if least > 0 && mark_ties {
        Stage::Mark
    } else {
        plans.iter().find(|p| p.hidden == least)?.stage
    };
    plans.into_iter().find(|p| p.stage == target)
}

#[allow(clippy::too_many_arguments)]
fn push_highlight(
    highlights: &mut Vec<Highlight>,
    screen_y: u16,
    x: usize,
    y: usize,
    width: usize,
    role: Role,
    color: Color,
    bold: bool,
) {
    if width == 0 {
        return;
    }
    highlights.push(Highlight {
        x: x as u16,
        y: screen_y + y as u16,
        width: width as u16,
        role,
        color,
        bold,
    });
}

fn write_sprite_row(
    grid: &mut Grid,
    pixel_cells: &mut Vec<PixelCell>,
    screen_y: u16,
    x0: usize,
    y: usize,
    glyphs: &[SpriteGlyph],
) {
    if y >= grid.rows {
        return;
    }
    for (dx, g) in glyphs.iter().enumerate() {
        let x = x0 + dx;
        if x >= grid.cols {
            break;
        }
        grid.write_char(x, y, g.ch);
        if let Some(fg) = g.fg {
            pixel_cells.push(PixelCell {
                x: x as u16,
                y: screen_y + y as u16,
                fg,
                bg: g.bg,
            });
        }
    }
}

/// Cell column of the first occurrence of `target` in `line`.
fn cell_of_char(line: &str, target: char) -> Option<usize> {
    let mut x = 0;
    for (g, w) in graphemes_with_width(line) {
        if g.chars().count() == 1 && g.starts_with(target) {
            return Some(x);
        }
        x += w;
    }
    None
}

/// Alive swarm workers: working (`Running`), waiting (`Completed`), or `Unknown`.
/// Killed/dead workers (`Interrupted`) are excluded from the live tree unless
/// needed as a passthrough ancestor for an alive descendant.
fn is_alive_swarm_worker(agent: &AgentView) -> bool {
    is_swarm_worker(agent) && agent.state != AgentState::Interrupted
}

/// Active Claude Code subagents displayed as Octopus cards: strictly `Running`.
/// Finished (`Completed`), stopped (`Interrupted`), and stale/unknown (`Unknown`)
/// agents stay out of the live tree unless needed as a dimmed dashed passthrough
/// ancestor for a `Running` descendant.
fn is_active_octopus_agent(agent: &AgentView) -> bool {
    agent.state == AgentState::Running
}

fn card_mascot_label(card: CardMascot, agent: &AgentView) -> String {
    match card {
        CardMascot::Bee => worker_label(agent),
        CardMascot::Octopus | CardMascot::Monster | CardMascot::Robot => octopus_label(agent),
    }
}

fn card_mascot_palette_key<'a>(card: CardMascot, agent: &'a AgentView, label: &'a str) -> &'a str {
    match card {
        CardMascot::Bee => label,
        CardMascot::Octopus => octopus_palette_key(agent),
        CardMascot::Monster => monster_palette_key(agent),
        CardMascot::Robot => robot_palette_key(agent),
    }
}

fn card_mascot_palette(card: CardMascot, agent: &AgentView) -> BeePalette {
    match card {
        CardMascot::Bee => effective_worker_palette(&worker_label(agent), agent.state),
        CardMascot::Octopus => effective_octopus_palette(agent),
        CardMascot::Monster => effective_monster_palette(agent),
        CardMascot::Robot => effective_robot_palette(agent),
    }
}

fn octopus_kind_fallback(agent: &AgentView) -> String {
    agent
        .kind
        .as_deref()
        .map(|k| sanitize(k).trim().to_owned())
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| "agent".to_owned())
}

fn octopus_task_value(agent: &AgentView, title: &str) -> Option<String> {
    agent
        .description
        .as_deref()
        .map(|d| sanitize(d).trim().to_owned())
        .filter(|d| !d.is_empty() && d != title)
}

/// Human-readable label for a non-mascot / passthrough 1-row mark in mascot mode:
/// sanitized description, falling back to kind (ignoring blank strings).
fn passthrough_mark_label(agent: &AgentView) -> Option<String> {
    [agent.description.as_deref(), agent.kind.as_deref()]
        .into_iter()
        .flatten()
        .map(|s| sanitize(s).trim().to_owned())
        .find(|s| !s.is_empty())
}

/// Distributes `budget` cells across `natural.len()` columns for `Stage::Mark`,
/// giving each column at least 1 cell and at most its natural width `natural[c]`.
fn distribute_mark_column_widths(natural: &[usize], budget: usize) -> Vec<usize> {
    let n = natural.len();
    if n == 0 {
        return Vec::new();
    }
    let mut widths = vec![1usize; n];
    let mut rem = budget.saturating_sub(n);
    while rem > 0 {
        let needy = widths
            .iter()
            .zip(natural)
            .filter(|&(w, nat)| *w < *nat)
            .count();
        if needy == 0 {
            break;
        }
        let step = (rem / needy).max(1);
        for (w, &nat) in widths.iter_mut().zip(natural) {
            if rem == 0 {
                break;
            }
            if *w < nat {
                let add = step.min(nat - *w).min(rem);
                *w += add;
                rem -= add;
            }
        }
    }
    widths
}

/// All agent IDs to retain in Swarm mode: every running agent (both swarm
/// workers and regular non-swarm subagents) and every alive swarm worker
/// (working, waiting, or unknown), plus all of their ancestors (which preserves
/// an `Interrupted` parent solely as a passthrough if it still has an alive
/// descendant).
fn swarm_keep_set(tree: &Tree) -> BTreeSet<AgentId> {
    let mut keep = BTreeSet::new();
    for agent in tree.agents() {
        if agent.state == AgentState::Running || is_alive_swarm_worker(agent) {
            if let Some(path) = tree.path_to(&agent.id) {
                for ancestor in path {
                    keep.insert(ancestor.id.clone());
                }
            }
        }
    }
    keep
}

/// All agent IDs to retain in Claude Octopus mode: every `Running` agent plus
/// all of their ancestors (preserving finished, stopped, or unknown parents
/// solely as passthroughs when they still have `Running` descendants).
fn octopus_keep_set(tree: &Tree) -> BTreeSet<AgentId> {
    let mut keep = BTreeSet::new();
    for agent in tree.agents() {
        if is_active_octopus_agent(agent) {
            if let Some(path) = tree.path_to(&agent.id) {
                for ancestor in path {
                    keep.insert(ancestor.id.clone());
                }
            }
        }
    }
    keep
}

fn swarm_priority(state: AgentState) -> u8 {
    match state {
        AgentState::Running => 0,
        AgentState::Completed => 1,
        AgentState::Unknown => 2,
        AgentState::Interrupted => 3,
    }
}

fn descend<'a>(
    tree: &'a Tree,
    parent: &Parent,
    parent_idx: Option<usize>,
    column: usize,
    keep: &BTreeSet<AgentId>,
    mascot: Option<MascotKind>,
    out: &mut Vec<Node<'a>>,
) {
    for child in tree.children(parent) {
        let live = child.state == AgentState::Running;
        if !live && !keep.contains(&child.id) {
            continue;
        }
        let target = match mascot {
            None => live,
            Some(MascotKind::Bee) => live || is_alive_swarm_worker(child),
            Some(MascotKind::Octopus | MascotKind::Robot | MascotKind::Codex) => {
                is_active_octopus_agent(child)
            }
        };
        let idx = out.len();
        out.push(Node {
            v: child,
            parent: parent_idx,
            children: Vec::new(),
            column,
            live,
            target,
        });
        if let Some(p) = parent_idx {
            out[p].children.push(idx);
        }
        descend(
            tree,
            &Parent::Agent(child.id.clone()),
            Some(idx),
            column + 1,
            keep,
            mascot,
            out,
        );
    }
}

fn root_mini_variant(style: RootStyle, busy: bool, tick: u64) -> SpriteVariant {
    match (style, busy) {
        (RootStyle::Mascot(MascotKind::Bee), _) => SpriteVariant::MiniQueen,
        (RootStyle::Mascot(MascotKind::Octopus), _) => SpriteVariant::MiniOctopusLead,
        (RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex), _) => {
            SpriteVariant::MiniRobotLead
        }
        (RootStyle::Solo(SoloRootIcon::Gemini), true) if tick % 2 == 0 => {
            SpriteVariant::MiniMonsterWorking0
        }
        (RootStyle::Solo(SoloRootIcon::Gemini), true) => SpriteVariant::MiniMonsterWorking1,
        (RootStyle::Solo(SoloRootIcon::Gemini), false) => SpriteVariant::MiniMonsterWaiting,
        (RootStyle::Solo(SoloRootIcon::Claude), true) if tick % 2 == 0 => {
            SpriteVariant::MiniOctopusWorking0
        }
        (RootStyle::Solo(SoloRootIcon::Claude), true) => SpriteVariant::MiniOctopusWorking1,
        (RootStyle::Solo(SoloRootIcon::Claude), false) => SpriteVariant::MiniOctopusWaiting,
        (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), true) if tick % 2 == 0 => {
            SpriteVariant::MiniRobotWorking0
        }
        (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), true) => {
            SpriteVariant::MiniRobotWorking1
        }
        (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), false) => {
            SpriteVariant::MiniRobotWaiting
        }
    }
}

fn natural_root_style_width(s: &MainSession, style: RootStyle) -> usize {
    let title_w = match style {
        RootStyle::Mascot(MascotKind::Bee) => 21,
        RootStyle::Mascot(MascotKind::Octopus) => 16,
        RootStyle::Mascot(MascotKind::Robot) => 18,
        RootStyle::Mascot(MascotKind::Codex) => 16,
        RootStyle::Solo(_) => 18,
    };
    let prefix_and_borders = 2 + 1 + SPRITE_WIDTH + 2 + 1;
    let model_w =
        prefix_and_borders + VALUE_COLUMN + fixed_width(&present_model(s.model.as_deref()));
    let advisor_w = displayed_advisor(s)
        .map(|a| prefix_and_borders + VALUE_COLUMN + fixed_width(&present_model(Some(a))))
        .unwrap_or(0);
    let effort_w = match s.effort.as_deref() {
        Some(e) => {
            let graphic = if effort_graphic(e).is_some() { 6 } else { 0 };
            prefix_and_borders + VALUE_COLUMN + graphic + fixed_width(&sanitize(e))
        }
        None => prefix_and_borders + VALUE_COLUMN + fixed_width("unknown"),
    };
    title_w.max(model_w).max(advisor_w).max(effort_w)
}

pub fn state_text(state: AgentState) -> &'static str {
    match state {
        AgentState::Running => "running",
        AgentState::Completed => "done",
        AgentState::Interrupted => "stopped",
        AgentState::Unknown => "unknown",
    }
}

/// Width of the main session column. Always leaves room for the hidden
/// indicator (`+N`) on the right when the screen has a minimum width.
pub fn root_width(width: usize) -> usize {
    if width < 8 {
        return width;
    }
    MAX_ROOT_WIDTH
        .min((width / 3).max(MIN_ROOT_WIDTH))
        .min(width - 4)
}

/// Column of the values in the root box: the longest label (`advisor:`) plus two
/// spaces. All values start on it.
const VALUE_COLUMN: usize = 10;
/// Column of the values in Swarm worker bee cards (`status: ` is 8 cells).
const WORKER_VALUE_COLUMN: usize = 8;

/// Label of the field, padded up to [`VALUE_COLUMN`].
fn field(m: &mut LineBuilder, label: &str) {
    field_at(m, label, VALUE_COLUMN);
}

fn field_at(m: &mut LineBuilder, label: &str, col: usize) {
    let missing = col.saturating_sub(fixed_width(label));
    m.fixed(label).fixed(&" ".repeat(missing));
}

/// Advisor model displayed in the root box: omitted when absent, empty, or
/// identical to the main session's `model` (avoiding redundant `model: opus-5.5`
/// + `advisor: opus-5.5` rows and keeping root height aligned at 4 rows).
fn displayed_advisor(s: &MainSession) -> Option<&str> {
    let adv = s
        .advisor
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())?;
    if let Some(model) = s.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        if adv == model || abbreviate_model(adv) == abbreviate_model(model) {
            return None;
        }
    }
    Some(adv)
}

/// Model as it appears in the box: abbreviated if it matches the known pattern,
/// whole if not, and `unknown` if missing or empty. The state keeps the full
/// name; this is only presentation.
fn present_model(model: Option<&str>) -> String {
    match model {
        Some(m) if !m.trim().is_empty() => abbreviate_model(m),
        _ => "unknown".to_owned(),
    }
}

/// Effort also in graphic form; a level that is not known stays as text only.
fn effort_graphic(level: &str) -> Option<(usize, usize)> {
    let filled = match level.trim().to_ascii_lowercase().as_str() {
        "low" => 1,
        "medium" => 2,
        "high" => 3,
        "xhigh" => 4,
        "max" => 5,
        _ => return None,
    };
    Some((filled, 5 - filled))
}

/// Whether the shortest form of the hidden indicator (`+N`) fits to the right of the root.
/// It is the same calculation as the drawing's, which starts at `root_w + 1`.
pub fn indicator_fits(width: usize, root_w: usize, hidden: usize) -> bool {
    width.saturating_sub(root_w + 1) > hidden.to_string().len()
}

/// Runs `(column, width)` of the line made only of box strokes
/// (U+2500..U+257F): the structure, without the text that lives between them.
fn stroke_runs(line: &str) -> Vec<(usize, usize)> {
    let mut segments: Vec<(usize, usize)> = Vec::new();
    let mut x = 0;
    let mut open = false;
    // Per grapheme, as the `Grid` positions: measuring char by char shifts the
    // highlight when there is a ZWJ emoji or tone modifier.
    for g in line.graphemes(true) {
        let l = fixed_width(g);
        let dash = g
            .chars()
            .next()
            .is_some_and(|c| g.chars().count() == 1 && ('\u{2500}'..='\u{257F}').contains(&c));
        if dash {
            match segments.last_mut() {
                Some(t) if open => t.1 += l,
                _ => {
                    segments.push((x, l));
                    open = true;
                }
            }
        } else {
            open = false;
        }
        x += l;
    }
    segments
}

/// Value of a root field: the model, or `unknown` dimmed.
fn root_value(m: &mut LineBuilder, model: Option<&str>) {
    let text = present_model(model);
    if model.is_some_and(|x| !x.trim().is_empty()) {
        m.data(&text);
    } else {
        m.data_with(&text, Some(Role::Dim));
    }
}

/// Appends session text already abbreviated. The ellipsis is fixed interface
/// text: only what came from the session enters the per-data width calculation.
fn abbreviated_data(m: &mut LineBuilder, abbreviated: &str) {
    match abbreviated.strip_suffix('…') {
        Some(base) => {
            m.data(base).fixed("…");
        }
        None => {
            m.data(abbreviated);
        }
    }
}

/// Session text on a single line: control characters become spaces.
pub(super) fn sanitize(text: &str) -> String {
    if text.chars().any(char::is_control) {
        text.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    } else {
        text.to_owned()
    }
}

/// Top border of a box of width `w`, with the title and the running
/// glyph in the corner. `titles` are candidates from the longest to the shortest; the
/// first that fits wins, and with none that fits only the glyph, and finally the
/// plain border. Returns the line and the glyph's column. Passthrough uses a dotted dash.
fn top_border(
    w: usize,
    titles: &[&str],
    glyph: Option<&str>,
    dashed: bool,
) -> (String, Option<usize>) {
    let dash = if dashed { "┄" } else { "─" };
    let interior = w.saturating_sub(2);
    // ` title ⠿ `: margin, title, glyph, margin.
    let build = |t: &str| {
        let mut m = String::from(" ");
        if !t.is_empty() {
            m.push_str(t);
            m.push(' ');
        }
        let col = glyph.map(|g| {
            let c = 1 + fixed_width(&m);
            m.push_str(g);
            m.push(' ');
            c
        });
        (m, col)
    };
    let candidates = titles.iter().copied().chain(std::iter::once(""));
    for t in candidates {
        if t.is_empty() && glyph.is_none() {
            break;
        }
        let (m, col) = build(t);
        let used = fixed_width(&m);
        if used <= interior {
            return (format!("╭{m}{}╮", dash.repeat(interior - used)), col);
        }
    }
    (format!("╭{}╮", dash.repeat(interior)), None)
}

fn bottom_border(w: usize, dashed: bool) -> String {
    let dash = if dashed { "┄" } else { "─" };
    format!("╰{}╯", dash.repeat(w.saturating_sub(2)))
}

/// A content line between the two sides of the box: cut and padded
/// with spaces up to `interior` cells.
fn box_line(m: LineBuilder, interior: usize, side: &str) -> String {
    finished_box_line(m.up_to(interior), interior, side)
}

/// Like [`box_line`], for a body that has already been cut.
fn finished_box_line(body: String, interior: usize, side: &str) -> String {
    let missing = interior.saturating_sub(fixed_width(&body));
    format!("{side}{body}{}{side}", " ".repeat(missing))
}

/// Glyph of the trunk on a gap line.
fn trunk(above: bool, below: bool, left: bool, right: bool) -> &'static str {
    match (above, below, left, right) {
        (false, false, _, _) => DOTTED_DASH,
        (true, true, false, _) => {
            if right {
                "├"
            } else {
                "│"
            }
        }
        (true, true, true, false) => "┤",
        (true, true, true, true) => "┼",
        (true, false, false, _) => "└",
        (true, false, true, false) => "┘",
        (true, false, true, true) => "┴",
        (false, true, false, _) => "┌",
        (false, true, true, false) => "┐",
        (false, true, true, true) => "┬",
    }
}

// ------------------------------------------------------------ geometry

/// Lines that the admitted nodes ask for: sum, over the root's children, of the height
/// of each subtree (`max(h, sum of the children)`). Monotonic: admitting more
/// never decreases it.
fn children_height(nodes: &[Node<'_>], admitted: &[bool], h: usize) -> usize {
    let mut s = vec![0usize; nodes.len()];
    let mut total = 0;
    for u in (0..nodes.len()).rev() {
        if !admitted[u] {
            continue;
        }
        let sum: usize = nodes[u]
            .children
            .iter()
            .filter(|&&f| admitted[f])
            .map(|&f| s[f])
            .sum();
        s[u] = h.max(sum);
        if nodes[u].parent.is_none() {
            total += s[u];
        }
    }
    total
}

/// Chooses which nodes fit in `lines` lines and `columns` columns.
///
/// Priority: levels closest to the root. Each running agent comes in
/// together with the ancestors that are missing (a passthrough node never comes in alone).
/// What does not fit is **skipped**, and the next candidate is tried: it fits what
/// still fits instead of dropping the next sibling's branch (finding 11).
fn admit(nodes: &[Node<'_>], columns: usize, h: usize, lines: usize, swarm: bool) -> Vec<bool> {
    let mut admitted = vec![false; nodes.len()];
    let mut order: Vec<usize> = (0..nodes.len()).filter(|&u| nodes[u].target).collect();
    if swarm {
        order.sort_by_key(|&u| (nodes[u].column, swarm_priority(nodes[u].v.state), u));
    } else {
        order.sort_by_key(|&u| (nodes[u].column, u));
    }
    for u in order {
        if nodes[u].column > columns || admitted[u] {
            continue;
        }
        let mut lineage = Vec::new();
        let mut current = Some(u);
        while let Some(k) = current {
            if admitted[k] {
                break;
            }
            lineage.push(k);
            current = nodes[k].parent;
        }
        for &k in &lineage {
            admitted[k] = true;
        }
        if children_height(nodes, &admitted, h) > lines {
            for &k in &lineage {
                admitted[k] = false;
            }
        }
    }
    admitted
}

/// Distributes admitted nodes of a 1-level fan-out across `wrap_cols` parallel
/// columns in deterministic priority order (`Running` first in mascot mode),
/// balancing counts (`ceil(N / wrap_cols)` in the earliest columns, e.g. 6 -> 3+3,
/// 7 -> 4+3, 9 -> 3+3+3).
fn partition_wrapped_columns(
    nodes: &[Node<'_>],
    admitted: &[bool],
    wrap_cols: usize,
    mascot: bool,
) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..nodes.len()).filter(|&u| admitted[u]).collect();
    if mascot {
        order.sort_by_key(|&u| (swarm_priority(nodes[u].v.state), u));
    }
    let total = order.len();
    let cols = wrap_cols.min(total).max(1);
    let base = total / cols;
    let rem = total % cols;
    let mut out = Vec::with_capacity(cols);
    let mut cursor = 0;
    for c in 0..cols {
        let count = base + usize::from(c < rem);
        out.push(order[cursor..cursor + count].to_vec());
        cursor += count;
    }
    out
}

struct Positions {
    /// Top line of each admitted node (relative to the graph region).
    y: Vec<usize>,
    root_y: usize,
}

fn positions(
    nodes: &[Node<'_>],
    admitted: &[bool],
    h: usize,
    root_h: usize,
    lines: usize,
    rows: usize,
) -> Positions {
    let n = nodes.len();
    let mut s = vec![0usize; n];
    for u in (0..n).rev() {
        if admitted[u] {
            let sum: usize = nodes[u]
                .children
                .iter()
                .filter(|&&f| admitted[f])
                .map(|&f| s[f])
                .sum();
            s[u] = h.max(sum);
        }
    }
    let roots: Vec<usize> = (0..n)
        .filter(|&u| admitted[u] && nodes[u].parent.is_none())
        .collect();
    let roots_sum: usize = roots.iter().map(|&u| s[u]).sum();
    let total = roots_sum.max(root_h.min(lines));

    // Top of the band of each subtree.
    let mut band = vec![0usize; n];
    // A single child, lower than the root: its center falls exactly on the line
    // of the root's center, so the connector comes out straight (`•┈┈▶`) instead of crooked.
    // Centering the band by the middle is off by one line when the parity of the heights differs.
    let mut cursor = if roots.len() == 1 && s[roots[0]] == h && root_h <= lines {
        ((root_h.saturating_sub(1) / 2).saturating_sub((h - 1) / 2)).min(total - roots_sum)
    } else {
        (total - roots_sum) / 2
    };
    for &r in &roots {
        band[r] = cursor;
        cursor += s[r];
    }
    for u in 0..n {
        if !admitted[u] {
            continue;
        }
        let children: Vec<usize> = nodes[u]
            .children
            .iter()
            .copied()
            .filter(|&f| admitted[f])
            .collect();
        let sum: usize = children.iter().map(|&f| s[f]).sum();
        let mut c = band[u] + (s[u] - sum) / 2;
        for f in children {
            band[f] = c;
            c += s[f];
        }
    }
    // Each node is centered on its children, within its own band.
    let mut y = vec![0usize; n];
    for u in (0..n).rev() {
        if !admitted[u] {
            continue;
        }
        let children: Vec<usize> = nodes[u]
            .children
            .iter()
            .copied()
            .filter(|&f| admitted[f])
            .collect();
        y[u] = match (children.first(), children.last()) {
            (Some(&a), Some(&b)) => {
                let center = (y[a] + y[b] + 2 * ((h - 1) / 2)) / 2;
                center
                    .saturating_sub((h - 1) / 2)
                    .clamp(band[u], band[u] + s[u] - h)
            }
            _ => band[u] + (s[u] - h) / 2,
        };
    }
    let root_y = match (roots.first(), roots.last()) {
        (Some(&a), Some(&b)) => {
            let center = (y[a] + y[b] + 2 * ((h - 1) / 2)) / 2;
            center
                .saturating_sub(root_h.saturating_sub(1) / 2)
                .min(rows.saturating_sub(root_h))
        }
        _ => 0,
    };
    Positions { y, root_y }
}

// ------------------------------------------------------------ cell grid

enum Cell {
    Empty,
    /// Second cell of a wide grapheme.
    Cont,
    C(char),
    G(Box<str>),
}

/// Cell grid: positions text by column **in cells** (CJK and emoji
/// take two), so that connectors and nodes never misalign.
struct Grid {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
}

impl Grid {
    fn new(cols: usize, rows: usize) -> Self {
        let mut cells = Vec::new();
        cells.resize_with(cols * rows, || Cell::Empty);
        Self { cols, rows, cells }
    }

    fn write_char(&mut self, x: usize, y: usize, c: char) {
        if y < self.rows && x < self.cols {
            self.cells[y * self.cols + x] = Cell::C(c);
        }
    }

    fn write(&mut self, x0: usize, y: usize, text: &str) {
        if y >= self.rows {
            return;
        }
        let mut x = x0;
        for (g, w) in graphemes_with_width(text) {
            if w == 0 {
                continue;
            }
            if x + w > self.cols {
                break;
            }
            let idx = y * self.cols + x;
            let mut cs = g.chars();
            self.cells[idx] = match (cs.next(), cs.next()) {
                (Some(c), None) => Cell::C(c),
                _ => Cell::G(g.into()),
            };
            for k in 1..w {
                self.cells[idx + k] = Cell::Cont;
            }
            x += w;
        }
    }

    /// Rightmost occupied cell column across all rows (matching `lines()`, which trims trailing spaces).
    fn content_width(&self) -> u16 {
        let mut max_col = 0usize;
        for y in 0..self.rows {
            let row = &self.cells[y * self.cols..(y + 1) * self.cols];
            let mut x = self.cols;
            while x > 0 {
                x -= 1;
                let mut head = x;
                while head > 0 && matches!(row[head], Cell::Cont) {
                    head -= 1;
                }
                let blank = match &row[head] {
                    Cell::Empty => true,
                    Cell::C(c) => c.is_whitespace(),
                    Cell::G(g) => g.trim().is_empty(),
                    Cell::Cont => true,
                };
                if !blank {
                    max_col = max_col.max(x + 1);
                    break;
                }
                x = head;
            }
        }
        max_col.min(u16::MAX as usize) as u16
    }

    fn lines(&self) -> Vec<String> {
        (0..self.rows)
            .map(|y| {
                let mut s = String::new();
                for c in &self.cells[y * self.cols..(y + 1) * self.cols] {
                    match c {
                        Cell::Empty => s.push(' '),
                        Cell::Cont => {}
                        Cell::C(c) => s.push(*c),
                        Cell::G(g) => s.push_str(g),
                    }
                }
                s.truncate(s.trim_end().len());
                s
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_center_delta_handles_bounds_edges_and_non_zero_min_y() {
        assert_eq!(vertical_center_delta(None, 28), 0);
        assert_eq!(vertical_center_delta(Some((0, 10)), 28), 9);
        assert_eq!(vertical_center_delta(Some((0, 10)), 29), 9);
        // Content fills or exceeds available height -> 0.
        assert_eq!(vertical_center_delta(Some((0, 28)), 28), 0);
        assert_eq!(vertical_center_delta(Some((0, 30)), 28), 0);
        // Non-zero min_y below target shifts up, above target shifts down.
        assert_eq!(vertical_center_delta(Some((2, 12)), 28), 7);
        assert_eq!(vertical_center_delta(Some((12, 15)), 20), -4);
    }

    #[test]
    fn partition_wrapped_columns_balances_evenly_and_prioritizes_running_in_mascot_mode() {
        let make_node = |id: &str, state: AgentState| -> AgentView {
            AgentView {
                id: AgentId::new(id),
                state,
                kind: Some("swarm".into()),
                description: None,
                model: None,
                depth: 1,
                parent: Parent::Session,
                assumed_parent: false,
                start: None,
                activity: 0,
            }
        };
        let specs = [
            make_node("w0", AgentState::Completed),
            make_node("w1", AgentState::Running),
            make_node("w2", AgentState::Completed),
            make_node("w3", AgentState::Running),
            make_node("w4", AgentState::Running),
            make_node("w5", AgentState::Completed),
            make_node("w6", AgentState::Running),
        ];
        let nodes: Vec<Node<'_>> = specs
            .iter()
            .map(|v| Node {
                v,
                parent: None,
                children: Vec::new(),
                column: 1,
                live: v.state == AgentState::Running,
                target: true,
            })
            .collect();

        // 6 admitted across 2 columns -> 3 + 3.
        let adm6 = [true, true, true, true, true, true, false];
        let b6 = partition_wrapped_columns(&nodes, &adm6, 2, false);
        assert_eq!(b6, vec![vec![0, 1, 2], vec![3, 4, 5]]);

        // 7 admitted across 2 columns -> 4 + 3, with Running prioritized in mascot mode.
        let adm7 = [true; 7];
        let b7_mascot = partition_wrapped_columns(&nodes, &adm7, 2, true);
        assert_eq!(b7_mascot, vec![vec![1, 3, 4, 6], vec![0, 2, 5]]);

        // 7 admitted across 3 columns -> 3 + 2 + 2.
        let b7_3 = partition_wrapped_columns(&nodes, &adm7, 3, false);
        assert_eq!(b7_3, vec![vec![0, 1, 2], vec![3, 4], vec![5, 6]]);
    }

    #[test]
    fn distribute_mark_column_widths_hugs_natural_widths_and_splits_tight_budgets() {
        assert_eq!(distribute_mark_column_widths(&[], 40), Vec::<usize>::new());
        // Plenty of budget -> exact natural widths, never bloated to MAX_MARK_MASCOT_WIDTH.
        assert_eq!(distribute_mark_column_widths(&[6, 21], 80), vec![6, 21]);
        assert_eq!(
            distribute_mark_column_widths(&[1, 21, 14], 80),
            vec![1, 21, 14]
        );
        // Tight budget -> small column gets its full natural width, surplus flows to wider column.
        assert_eq!(distribute_mark_column_widths(&[6, 21], 20), vec![6, 14]);
        // Ultra-tight budget -> every column keeps at least 1 cell.
        assert_eq!(distribute_mark_column_widths(&[20, 20], 2), vec![1, 1]);
        assert_eq!(distribute_mark_column_widths(&[20, 20], 11), vec![6, 5]);
    }
}
