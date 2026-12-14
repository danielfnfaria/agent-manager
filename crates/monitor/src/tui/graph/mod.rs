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

mod canvas;
mod edges;
mod layout;
mod mascot_node;
mod mascot_root;

pub(super) use canvas::sanitize;

use super::frame::{Highlight, LineBuilder, Rectangle, fixed_width};
use super::layout::Snapshot;
use super::swarm_art::{MascotKind, PixelCell, SpritePlacement, active_mascot};
use canvas::{BoxRect, DrawCanvas};
use edges::EdgeLayout;
use layout::{
    PaneGraph, Plan, Positions, children_height, choose, graph_content_width,
    graph_vertical_bounds, partition_wrapped_columns, positions, select_stage,
    vertical_center_delta,
};
use mascot_root::RootTextLines;
use monitor_domain::{AgentId, AgentState};

/// Gap cells through which the pulse cycles: trunk, dash and arrow. Only the first
/// two are painted — the arrow is the third tick, off, which gives the
/// interval between one walk and the next.
const PULSE_CELLS: usize = 3;

/// Position of the pulse in the gap for the given tick: advances one cell per tick and
/// goes back to the start on reaching the end. Pure function of the tick.
pub fn pulse_position(tick: u64) -> usize {
    (tick % PULSE_CELLS as u64) as usize
}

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
/// Dot that touches the border of the source box, on the exit line.
const EXIT_DOT: &str = "•";
/// Dotted dash of the connector, between the trunk and the arrow (18.6).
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

/// The horizontal tree to draw: standard `main session` or mascot-rooted
/// (`coordinator ♛` / `claude ♛`).
pub struct Graph<'a> {
    pane: PaneGraph<'a>,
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

/// Whether the shortest form of the hidden indicator (`+N`) fits to the right of the root.
/// It is the same calculation as the drawing's, which starts at `root_w + 1`.
pub fn indicator_fits(width: usize, root_w: usize, hidden: usize) -> bool {
    width.saturating_sub(root_w + 1) > hidden.to_string().len()
}

struct DrawGeometry {
    pos: Positions,
    visual_col: Vec<usize>,
    wrapped_buckets: Option<Vec<Vec<usize>>>,
    bus_y: Option<usize>,
    actual_wrap_cols: usize,
}

struct DrawOutput {
    candidates: Vec<(Stage, usize)>,
    root_area: Option<Rectangle>,
    nodes_info: Vec<FrameNode>,
    drew_indicator: bool,
}

impl<'a> PaneGraph<'a> {
    /// Positions the four stages in the space, picks the one that hides the fewest
    /// (tie: the least degraded) and draws. `force` only serves the tests.
    pub(super) fn compose(
        &self,
        width: u16,
        height: u16,
        screen_y: u16,
        force: Option<Stage>,
    ) -> Composition {
        let cols = width as usize;
        let rows = height as usize;
        let root_w = self.effective_root_width(cols);
        let plans = Stage::ALL.map(|e| self.plan(e, root_w, cols, rows));
        let candidates: Vec<(Stage, usize)> = plans.iter().map(|p| (p.stage, p.hidden)).collect();
        let plan = match force {
            Some(e) => select_stage(plans, e),
            None => choose(plans),
        };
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
        let node_h = self.stage_node_height(plan.stage) as usize;
        let mut canvas = DrawCanvas::new(cols, rows, screen_y);

        // Compute root height up front so `positions` places children relative to it.
        let (standard_root, rh) = self.prepare_root_height(root_w, rows);
        let geom = self.compute_draw_geometry(plan, node_h, rh, rows);

        self.draw_root(&mut canvas, standard_root, root_w, geom.pos.root_y, rh);
        let root_area = (rh > 0).then(|| Rectangle {
            x: 0,
            y: screen_y + geom.pos.root_y as u16,
            width: root_w as u16,
            height: rh as u16,
        });

        let col_x = column_x_offsets(root_w, &plan.col_widths);
        let (drawn_w, nodes_info) =
            self.draw_nodes(plan, &geom, &col_x, node_h, screen_y, &mut canvas);

        let edge_layout = EdgeLayout {
            plan,
            pos: &geom.pos,
            col_x: &col_x,
            drawn_w: &drawn_w,
            root_w,
            rh,
            node_h,
        };
        let wrapped = geom.wrapped_buckets.as_deref().zip(geom.bus_y);
        self.draw_edges(&edge_layout, wrapped, &mut canvas);

        self.draw_empty_state(&mut canvas, root_w, geom.pos.root_y, rh);
        let drew_indicator = draw_hidden_indicator(&mut canvas, plan, root_w);

        let output = DrawOutput {
            candidates,
            root_area,
            nodes_info,
            drew_indicator,
        };
        self.finish_composition(plan, &geom, output, canvas)
    }

    fn prepare_root_height(&self, root_w: usize, rows: usize) -> (Option<RootTextLines>, usize) {
        if self.root_style().is_some() {
            (None, self.swarm_root_height(root_w).min(rows))
        } else {
            let mut root = self.root_lines(root_w);
            root.lines.truncate(rows);
            let h = root.lines.len();
            (Some(root), h)
        }
    }

    fn compute_draw_geometry(
        &self,
        plan: &Plan,
        node_h: usize,
        rh: usize,
        rows: usize,
    ) -> DrawGeometry {
        let wrapped_buckets = if plan.wrap_cols > 1 {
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
        if let Some(buckets) = &wrapped_buckets {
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
            let actual_wrap_cols = buckets.len();
            DrawGeometry {
                pos: Positions { y, root_y },
                visual_col,
                wrapped_buckets,
                bus_y: Some(max_col_h),
                actual_wrap_cols,
            }
        } else {
            for (u, n) in self.nodes.iter().enumerate() {
                visual_col[u] = n.column;
            }
            let pos = positions(
                &self.nodes,
                &plan.admitted,
                node_h,
                rh,
                plan.tree_lines,
                rows,
            );
            DrawGeometry {
                pos,
                visual_col,
                wrapped_buckets: None,
                bus_y: None,
                actual_wrap_cols: 1,
            }
        }
    }

    fn draw_root(
        &self,
        canvas: &mut DrawCanvas,
        standard_root: Option<RootTextLines>,
        root_w: usize,
        root_y: usize,
        rh: usize,
    ) {
        if let Some(style) = self.root_style() {
            self.draw_mascot_root(style, canvas, root_w, root_y, rh);
        } else if let Some(root) = standard_root {
            self.draw_standard_root(canvas, root, root_w, root_y, rh);
        }
    }

    fn draw_nodes(
        &self,
        plan: &Plan,
        geom: &DrawGeometry,
        col_x: &[usize],
        node_h: usize,
        screen_y: u16,
        canvas: &mut DrawCanvas,
    ) -> (Vec<usize>, Vec<FrameNode>) {
        let stage = plan.stage;
        let mut drawn_w = vec![0usize; self.nodes.len()];
        let mut nodes_info = Vec::new();
        for (u, n) in self.nodes.iter().enumerate() {
            if !plan.admitted[u] {
                continue;
            }
            let vc = geom.visual_col[u];
            let rect = BoxRect {
                x: col_x[vc - 1],
                y: geom.pos.y[u],
                w: plan.col_widths[vc - 1],
            };
            drawn_w[u] = if let Some(card) = self.card_mascot(n.v) {
                self.draw_mascot_agent_node(card, n, stage, rect, canvas)
            } else if self.uses_mascot_cards() && stage == Stage::Full {
                self.draw_swarm_helper_full_node(n, rect, canvas);
                rect.w
            } else if self.uses_mascot_cards() && stage == Stage::Mark {
                self.draw_non_mascot_mark(n, rect, canvas)
            } else {
                self.draw_standard_node(n, stage, rect, canvas)
            };
            let area = Rectangle {
                x: rect.x as u16,
                y: screen_y + rect.y as u16,
                width: rect.w as u16,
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
                arrow: (rect.x as u16 - 1, area.vertical_center()),
                area,
            });
        }
        (drawn_w, nodes_info)
    }

    fn draw_empty_state(&self, canvas: &mut DrawCanvas, root_w: usize, root_y: usize, rh: usize) {
        if !self.nodes.is_empty() {
            return;
        }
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
        let line = m.up_to(canvas.cols().saturating_sub(x));
        canvas.write(x, root_y + rh.saturating_sub(1) / 2, &line);
    }

    fn finish_composition(
        &self,
        plan: &Plan,
        geom: &DrawGeometry,
        output: DrawOutput,
        canvas: DrawCanvas,
    ) -> Composition {
        let node_h = self.stage_node_height(plan.stage) as usize;
        let used_rows = match geom.bus_y {
            Some(bus_row) => bus_row + 1,
            None => children_height(&self.nodes, &plan.admitted, node_h),
        };
        let free = plan.tree_lines.saturating_sub(used_rows);
        let cols = canvas.cols();
        let rows = canvas.rows();
        let screen_y = canvas.screen_y;
        let grid_width = canvas.grid.content_width();
        let lines = canvas.grid.lines();
        let info = GraphInfo {
            stage: plan.stage,
            live_count: self.live_count,
            hidden: plan.hidden,
            hidden_by_width: plan.hidden_by_width,
            free_lines: free as u16,
            min_column: (GAP + plan.min_width) as u16,
            node_height: node_h as u16,
            node_width: plan.node_width as u16,
            visible_columns: plan.columns,
            total_columns: self.max_column,
            wrap_columns: geom.actual_wrap_cols,
            root: output.root_area,
            nodes: output.nodes_info,
            highlights: canvas.highlights,
            pixel_cells: canvas.pixel_cells,
            sprite_placements: canvas.sprite_placements,
            candidates: output.candidates,
            indicator: output.drew_indicator,
        };
        let content_width = graph_content_width(grid_width, &info, cols as u16);
        let dx = self.i.view.align.offset(cols as u16, content_width);
        let mut composition = Composition { lines, info };
        composition.shift_x(dx);
        if self.i.view.boxes_only {
            let bounds =
                graph_vertical_bounds(&composition.lines, &composition.info, screen_y, rows as u16);
            let dy = vertical_center_delta(bounds, rows as u16);
            composition.shift_y(dy);
        }
        composition
    }
}

fn column_x_offsets(root_w: usize, col_widths: &[usize]) -> Vec<usize> {
    let mut col_x = Vec::with_capacity(col_widths.len());
    let mut cursor_x = root_w + GAP;
    for &cw in col_widths {
        col_x.push(cursor_x);
        cursor_x += cw + GAP;
    }
    col_x
}

fn draw_hidden_indicator(canvas: &mut DrawCanvas, plan: &Plan, root_w: usize) -> bool {
    if !plan.indicator || canvas.rows() == 0 {
        return false;
    }
    let x = root_w + 1;
    let remaining = canvas.cols().saturating_sub(x);
    let n = plan.hidden;
    let text = [
        format!("+{n} active not shown"),
        format!("+{n} hidden"),
        format!("+{n}"),
    ]
    .into_iter()
    .find(|t| fixed_width(t) <= remaining);
    if let Some(t) = text {
        canvas.write(x, canvas.rows() - 1, &t);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::layout::{Node, distribute_mark_column_widths, partition_wrapped_columns};
    use super::*;
    use monitor_domain::{AgentView, Parent};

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
