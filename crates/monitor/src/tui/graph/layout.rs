//! Tree construction, stage planning, admission, column wrapping, and positioning.

use super::super::frame::fixed_width;
use super::super::layout::{MainSession, Snapshot};
use super::super::swarm_art::{
    BeePalette, MINI_BEE_WIDTH, MascotKind, SPRITE_HEIGHT, SPRITE_WIDTH, SoloRootIcon,
    effective_monster_palette, effective_octopus_palette, effective_robot_palette,
    effective_worker_palette, is_swarm_worker, monster_palette_key, octopus_label,
    octopus_palette_key, robot_palette_key, solo_root_icon, worker_label, worker_status_badge,
};
use super::canvas::{
    VALUE_COLUMN, WORKER_VALUE_COLUMN, displayed_advisor, effort_graphic, present_model, sanitize,
};
use super::{
    BORDER_LINES, Composition, GAP, GraphInfo, MAX_MARK_MASCOT_WIDTH, MAX_NODE_WIDTH,
    MAX_SWARM_NODE_WIDTH, MAX_SWARM_ROOT_WIDTH, MIN_ROOT_BOX_WIDTH, MIN_ROOT_WIDTH, Stage,
    indicator_fits, root_width, state_text,
};
use monitor_domain::{AgentId, AgentState, AgentView, Parent, Tree};
use std::collections::BTreeSet;

pub(super) struct Node<'a> {
    pub(super) v: &'a AgentView,
    pub(super) parent: Option<usize>,
    pub(super) children: Vec<usize>,
    /// 1 = child of the main session.
    pub(super) column: usize,
    pub(super) live: bool,
    /// Whether this node is a display target (running agents; in Swarm mode,
    /// also alive swarm workers: working, waiting, or unknown).
    pub(super) target: bool,
}

/// Single-pane tree to draw: running agents (plus alive mascot agents in mascot mode)
/// and passthrough ancestors, in pre-order.
pub(super) struct PaneGraph<'a> {
    pub(super) i: &'a Snapshot,
    pub(super) nodes: Vec<Node<'a>>,
    pub(super) max_column: usize,
    pub(super) live_count: usize,
    pub(super) has_passthrough: bool,
    pub(super) mascot: Option<MascotKind>,
    pub(super) solo_icon: Option<SoloRootIcon>,
}

#[derive(Clone, Copy)]
pub(super) enum RootStyle {
    Mascot(MascotKind),
    Solo(SoloRootIcon),
}

/// Per-node mascot sprite style rendered inside child agent cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CardMascot {
    Bee,
    Octopus,
    Monster,
    Robot,
}

/// Result of positioning one stage.
pub(super) struct Plan {
    pub(super) stage: Stage,
    pub(super) node_width: usize,
    /// Per-visual-column widths (`col_widths[c - 1]` for column `c`).
    /// Uniform (`vec![node_width; visual_cols]`) except in non-wrapped mascot
    /// `Stage::Mark`, where each column hugs its own nodes tightly.
    pub(super) col_widths: Vec<usize>,
    /// Minimum width of a node in this stage (with the passthrough node's extra).
    pub(super) min_width: usize,
    pub(super) columns: usize,
    /// Horizontal wrap columns (`1` = normal, `2..=fit` = 1-level fan-out split).
    pub(super) wrap_cols: usize,
    pub(super) admitted: Vec<bool>,
    pub(super) hidden: usize,
    pub(super) hidden_by_width: usize,
    /// Lines the nodes can use (the indicator's, if any, already discounted).
    pub(super) tree_lines: usize,
    pub(super) indicator: bool,
}

pub(super) struct Positions {
    /// Top line of each admitted node (relative to the graph region).
    pub(super) y: Vec<usize>,
    pub(super) root_y: usize,
}

#[derive(Clone, Copy)]
struct WidthBudget {
    available: usize,
    min_width: usize,
    columns: usize,
    wrap_cols: usize,
    visual_cols: usize,
}

impl Composition {
    /// Shifts the entire rendered graph right by `dx` cells across every layer
    /// (text lines, root/node geometry, arrows, highlights, pixel-art cells, and
    /// HD sprite placements) without altering box shapes or content.
    pub(super) fn shift_x(&mut self, dx: u16) {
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
    pub(super) fn shift_y(&mut self, delta: i32) {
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
pub(super) fn graph_vertical_bounds(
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
pub(super) fn vertical_center_delta(bounds: Option<(u16, u16)>, avail_height: u16) -> i32 {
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
pub(super) fn graph_content_width(grid_width: u16, info: &GraphInfo, avail_width: u16) -> u16 {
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

impl<'a> PaneGraph<'a> {
    pub(super) fn new_standard(i: &'a Snapshot) -> Self {
        let keep = i.tree.closed_ancestors_on_path();
        let mut nodes = Vec::new();
        descend(&i.tree, &Parent::Session, None, 1, &keep, None, &mut nodes);
        Self::from_nodes(i, nodes, None, solo_root_icon(i))
    }

    pub(super) fn new_swarm(i: &'a Snapshot) -> Self {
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

    pub(super) fn new_octopus(i: &'a Snapshot) -> Self {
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

    pub(super) fn new_robot(i: &'a Snapshot) -> Self {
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

    pub(super) fn new_codex(i: &'a Snapshot) -> Self {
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

    pub(super) fn root_style(&self) -> Option<RootStyle> {
        self.mascot
            .map(RootStyle::Mascot)
            .or_else(|| self.solo_icon.map(RootStyle::Solo))
    }

    /// Whether child agent cards in this graph use 4-line mascot cards
    /// (Bees/Monsters in Antigravity Swarm, Monsters in regular Antigravity,
    /// or Octopuses in Claude Code).
    pub(super) fn uses_mascot_cards(&self) -> bool {
        self.mascot.is_some() || self.solo_icon == Some(SoloRootIcon::Gemini)
    }

    pub(super) fn card_mascot(&self, agent: &AgentView) -> Option<CardMascot> {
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

    pub(super) fn effective_root_width(&self, cols: usize) -> usize {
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

    pub(super) fn stage_node_height(&self, stage: Stage) -> u16 {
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

    /// Lines of the root: content plus the two border lines (if there is a box).
    fn root_height(&self, root_w: usize) -> usize {
        if self.root_style().is_some() {
            self.swarm_root_height(root_w)
        } else {
            self.root_lines(root_w).lines.len()
        }
    }

    /// Lead mascot root card height in dual mode: matches `main session`
    /// identically (2 content lines + optional `advisor` + 2 borders).
    pub(super) fn swarm_root_height(&self, width: usize) -> usize {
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
            let best = self
                .nodes
                .iter()
                .filter(|n| n.column <= columns)
                .map(|n| self.natural_mark_width(n))
                .max()
                .unwrap_or(1);
            return best.min(MAX_MARK_MASCOT_WIDTH);
        }
        let mut best = self.stage_min_width(stage);
        for n in self.nodes.iter().filter(|n| n.column <= columns) {
            let w = self.natural_node_width_at_stage(n, stage);
            best = best.max(w);
        }
        best.min(self.max_node_width(stage))
    }

    fn natural_node_width_at_stage(&self, n: &Node<'_>, stage: Stage) -> usize {
        if let Some(card) = self.card_mascot(n.v) {
            return natural_card_mascot_width(card, n.v, stage);
        }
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
            title_w.max(desc_w + 6)
        } else {
            desc_w + 6
        }
    }

    /// Height the tree asks for: the one that **all** running agents
    /// take in the least degraded stage in which all the columns fit the width
    /// (real positioning, no height limit). If not even the mark holds the
    /// columns, what fits plus the indicator line.
    pub(super) fn requested_height(&self, width: u16) -> u16 {
        self.requested_height_in(width, u16::MAX)
    }

    /// Height the tree asks for when bounded by `avail_height` in full mode:
    /// if the natural single-column height fits in `avail_height`, returns it
    /// unchanged (preserving 1-column layout); if it overflows `avail_height` and
    /// a 1-level fan-out wraps cleanly across multiple horizontal columns at
    /// `Stage::Full` with zero hidden agents, returns the compact wrapped height
    /// (`max_col_h + 1` for the bus row, at least `root_h`) so surplus rows return
    /// to the log panel.
    pub(super) fn requested_height_in(&self, width: u16, avail_height: u16) -> u16 {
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
            let plans = Stage::ALL.map(|s| self.plan(s, root_w, cols, avail));
            let chosen = choose(plans);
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
        let per_col = (lines - 1) / node_h;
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
        let mut best_wrap = 1usize;
        let mut best_admitted = total_targets.saturating_sub(single_hidden);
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
    pub(super) fn plan(&self, stage: Stage, root_w: usize, width: usize, height: usize) -> Plan {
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
        let width_budget = WidthBudget {
            available,
            min_width,
            columns,
            wrap_cols,
            visual_cols,
        };
        let (node_width, col_widths) = self.plan_column_widths(stage, width_budget, &admitted);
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

    fn plan_column_widths(
        &self,
        stage: Stage,
        budget: WidthBudget,
        admitted: &[bool],
    ) -> (usize, Vec<usize>) {
        if stage == Stage::Mark
            && self.uses_mascot_cards()
            && budget.visual_cols > 0
            && budget.wrap_cols <= 1
        {
            let natural_cols: Vec<usize> = (1..=budget.columns)
                .map(|c| self.column_natural_mark_width(c, admitted))
                .collect();
            let col_budget = budget.available.saturating_sub(budget.columns * GAP);
            let widths = distribute_mark_column_widths(&natural_cols, col_budget);
            let max_w = widths.iter().copied().max().unwrap_or(budget.min_width);
            return (max_w, widths);
        }
        let cap = if self.uses_mascot_cards() {
            self.natural_mascot_node_width(stage, budget.columns)
        } else {
            self.max_node_width(stage)
        };
        let w = if stage == Stage::Mark && !self.uses_mascot_cards() {
            1
        } else {
            (budget.available - budget.visual_cols * GAP)
                .checked_div(budget.visual_cols)
                .map_or(budget.min_width, |per_col| {
                    per_col.min(cap).max(budget.min_width)
                })
        };
        (w, vec![w; budget.visual_cols])
    }

    fn column_natural_mark_width(&self, column: usize, admitted: &[bool]) -> usize {
        let admitted_max = self
            .nodes
            .iter()
            .enumerate()
            .filter(|&(u, n)| admitted[u] && n.column == column)
            .map(|(_, n)| self.natural_mark_width(n))
            .max();
        admitted_max
            .or_else(|| {
                self.nodes
                    .iter()
                    .filter(|n| n.column == column)
                    .map(|n| self.natural_mark_width(n))
                    .max()
            })
            .unwrap_or(1)
    }

    fn hidden_of(&self, admitted: &[bool]) -> usize {
        self.nodes
            .iter()
            .zip(admitted)
            .filter(|(n, a)| n.target && !**a)
            .count()
    }
}

fn natural_card_mascot_width(card: CardMascot, v: &AgentView, stage: Stage) -> usize {
    let label = card_mascot_label(card, v);
    let label_w = fixed_width(&label);
    match stage {
        Stage::Full => {
            let line1_val_w = match v.model.as_deref() {
                Some(m) if !m.trim().is_empty() => fixed_width(&present_model(Some(m))),
                _ => match card {
                    CardMascot::Bee => fixed_width("swarm"),
                    CardMascot::Octopus | CardMascot::Monster | CardMascot::Robot => {
                        fixed_width(&octopus_kind_fallback(v))
                    }
                },
            };
            let line2_val_w = match card {
                CardMascot::Bee => fixed_width(worker_status_badge(v.state).1),
                CardMascot::Octopus | CardMascot::Monster | CardMascot::Robot => {
                    match octopus_task_value(v, &label) {
                        Some(task) => fixed_width(&task),
                        None => fixed_width(worker_status_badge(v.state).1),
                    }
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
}

/// The stage that hides the fewest wins and, on a tie, the least degraded. If even
/// so some agent is left out, the stage is the mark: the spec only stops displaying
/// agents after the last step, so a node with text never coexists with the
/// hidden indicator (finding 10).
pub(super) fn choose(plans: [Plan; 4]) -> Plan {
    let least = plans.iter().map(|p| p.hidden).min().unwrap_or(0);
    let mark_ties = plans
        .iter()
        .any(|p| p.stage == Stage::Mark && p.hidden == least);
    let target = if least > 0 && mark_ties {
        Stage::Mark
    } else {
        plans
            .iter()
            .find(|p| p.hidden == least)
            .map_or(Stage::Mark, |p| p.stage)
    };
    select_stage(plans, target)
}

/// Picks the plan matching `stage` out of the complete four-stage array produced
/// from [`Stage::ALL`].
pub(super) fn select_stage(plans: [Plan; 4], stage: Stage) -> Plan {
    let [full, no_name, desc_only, mark] = plans;
    match stage {
        Stage::Full => full,
        Stage::NoName => no_name,
        Stage::DescriptionOnly => desc_only,
        Stage::Mark => mark,
    }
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

pub(super) fn card_mascot_label(card: CardMascot, agent: &AgentView) -> String {
    match card {
        CardMascot::Bee => worker_label(agent),
        CardMascot::Octopus | CardMascot::Monster | CardMascot::Robot => octopus_label(agent),
    }
}

pub(super) fn card_mascot_palette_key<'a>(
    card: CardMascot,
    agent: &'a AgentView,
    label: &'a str,
) -> &'a str {
    match card {
        CardMascot::Bee => label,
        CardMascot::Octopus => octopus_palette_key(agent),
        CardMascot::Monster => monster_palette_key(agent),
        CardMascot::Robot => robot_palette_key(agent),
    }
}

pub(super) fn card_mascot_palette(card: CardMascot, agent: &AgentView) -> BeePalette {
    match card {
        CardMascot::Bee => effective_worker_palette(&worker_label(agent), agent.state),
        CardMascot::Octopus => effective_octopus_palette(agent),
        CardMascot::Monster => effective_monster_palette(agent),
        CardMascot::Robot => effective_robot_palette(agent),
    }
}

pub(super) fn octopus_kind_fallback(agent: &AgentView) -> String {
    agent
        .kind
        .as_deref()
        .map(|k| sanitize(k).trim().to_owned())
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| "agent".to_owned())
}

pub(super) fn octopus_task_value(agent: &AgentView, title: &str) -> Option<String> {
    agent
        .description
        .as_deref()
        .map(|d| sanitize(d).trim().to_owned())
        .filter(|d| !d.is_empty() && d != title)
}

/// Human-readable label for a non-mascot / passthrough 1-row mark in mascot mode:
/// sanitized description, falling back to kind (ignoring blank strings).
pub(super) fn passthrough_mark_label(agent: &AgentView) -> Option<String> {
    [agent.description.as_deref(), agent.kind.as_deref()]
        .into_iter()
        .flatten()
        .map(|s| sanitize(s).trim().to_owned())
        .find(|s| !s.is_empty())
}

/// Distributes `budget` cells across `natural.len()` columns for `Stage::Mark`,
/// giving each column at least 1 cell and at most its natural width `natural[c]`.
pub(super) fn distribute_mark_column_widths(natural: &[usize], budget: usize) -> Vec<usize> {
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

fn natural_root_style_width(s: &MainSession, style: RootStyle) -> usize {
    let title_w = match style {
        RootStyle::Mascot(MascotKind::Bee) => 21,
        RootStyle::Mascot(MascotKind::Octopus | MascotKind::Codex) => 16,
        RootStyle::Mascot(MascotKind::Robot) | RootStyle::Solo(_) => 18,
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

/// Lines that the admitted nodes ask for: sum, over the root's children, of the height
/// of each subtree (`max(h, sum of the children)`). Monotonic: admitting more
/// never decreases it.
pub(super) fn children_height(nodes: &[Node<'_>], admitted: &[bool], h: usize) -> usize {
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
pub(super) fn partition_wrapped_columns(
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

pub(super) fn positions(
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
