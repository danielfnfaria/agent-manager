//! Connector routing between parent and child columns (tree trunks and wrapped buses).

use super::super::swarm_art::WORKING_GREEN;
use super::super::theme::Role;
use super::canvas::{DrawCanvas, HighlightStyle};
use super::layout::{PaneGraph, Plan, Positions, card_mascot_palette};
use super::{ARROW, DOTTED_DASH, EXIT_DOT, GAP, Stage, pulse_position};

/// Shared geometry needed to route connectors across columns.
pub(super) struct EdgeLayout<'a> {
    pub(super) plan: &'a Plan,
    pub(super) pos: &'a Positions,
    pub(super) col_x: &'a [usize],
    pub(super) drawn_w: &'a [usize],
    pub(super) root_w: usize,
    pub(super) rh: usize,
    pub(super) node_h: usize,
}

impl<'a> PaneGraph<'a> {
    /// Draws either wrapped horizontal-bus connectors (`└────┴────┘`) or normal
    /// hierarchical parent-to-child tree connectors.
    pub(super) fn draw_edges(
        &self,
        layout: &EdgeLayout<'_>,
        wrapped: Option<(&[Vec<usize>], usize)>,
        canvas: &mut DrawCanvas,
    ) {
        if let Some((buckets, bus_row)) = wrapped {
            self.draw_wrapped_bus_edges(layout, buckets, bus_row, canvas);
        } else {
            self.draw_tree_edges(layout, canvas);
        }
    }

    fn draw_branch_tip(
        &self,
        canvas: &mut DrawCanvas,
        gap_x: usize,
        line: usize,
        destination: Option<usize>,
    ) {
        let theme = &self.i.theme;
        canvas.write(gap_x + 2, line, DOTTED_DASH);
        canvas.write(gap_x + 3, line, ARROW);
        let (arrow_color, arrow_bold, pulse_color) =
            match destination.and_then(|d| self.card_mascot(self.nodes[d].v).map(|c| (d, c))) {
                Some((d, card)) => {
                    let p = card_mascot_palette(card, self.nodes[d].v);
                    (p.accent, self.nodes[d].live, WORKING_GREEN)
                }
                None => (theme.color(Role::Arrow), true, theme.color(Role::Running)),
            };
        canvas.highlight(
            gap_x + 3,
            line,
            1,
            HighlightStyle::new(Role::Arrow, arrow_color, arrow_bold),
        );
        let pulse_x = gap_x + 1 + pulse_position(self.i.tick);
        let movable = pulse_x < gap_x + 3;
        if destination.is_some_and(|d| self.nodes[d].live) && movable {
            canvas.highlight(
                pulse_x,
                line,
                1,
                HighlightStyle::new(Role::Running, pulse_color, true),
            );
        }
    }

    fn draw_wrapped_bus_edges(
        &self,
        layout: &EdgeLayout<'_>,
        buckets: &[Vec<usize>],
        bus_row: usize,
        canvas: &mut DrawCanvas,
    ) {
        let parent_line = layout.pos.root_y + layout.rh.saturating_sub(1) / 2;
        let trunk_xs: Vec<usize> = (0..buckets.len())
            .map(|c| layout.col_x[c] - GAP + 1)
            .collect();

        if let (Some(col0), Some(&tx0)) = (buckets.first(), trunk_xs.first()) {
            self.draw_wrapped_primary_column(layout, col0, tx0, parent_line, bus_row, canvas);
        }

        for (c, bucket) in buckets.iter().enumerate().skip(1) {
            let is_last = c + 1 == buckets.len();
            self.draw_wrapped_extra_column(
                layout,
                bucket,
                layout.col_x[c],
                bus_row,
                is_last,
                canvas,
            );
        }

        // Horizontal bus strokes connecting `trunk_xs[0]` .. `trunk_xs[last]` on `bus_row`.
        if let (Some(&first_tx), Some(&last_tx)) = (trunk_xs.first(), trunk_xs.last()) {
            for x in (first_tx + 1)..last_tx {
                if !trunk_xs.contains(&x) {
                    canvas.write(x, bus_row, "─");
                }
            }
        }
    }

    fn draw_wrapped_primary_column(
        &self,
        layout: &EdgeLayout<'_>,
        col0: &[usize],
        tx: usize,
        parent_line: usize,
        bus_row: usize,
        canvas: &mut DrawCanvas,
    ) {
        let gap_x = layout.root_w;
        let centers: Vec<usize> = col0
            .iter()
            .map(|&f| layout.pos.y[f] + (layout.node_h - 1) / 2)
            .collect();
        let top = centers
            .iter()
            .copied()
            .min()
            .unwrap_or(parent_line)
            .min(parent_line);
        for line in top..bus_row {
            let child = centers.contains(&line);
            let above = line > top;
            let left = line == parent_line;
            if left {
                canvas.write(gap_x, line, EXIT_DOT);
            }
            canvas.write(tx, line, trunk(above, true, left, child));
            if child {
                let dest = centers.iter().position(|&c| c == line).map(|k| col0[k]);
                self.draw_branch_tip(canvas, gap_x, line, dest);
            }
        }
        let left_at_bus = bus_row == parent_line;
        if left_at_bus {
            canvas.write(gap_x, bus_row, EXIT_DOT);
        }
        let below_bus = parent_line > bus_row;
        canvas.write(
            tx,
            bus_row,
            trunk(bus_row > top, below_bus, left_at_bus, true),
        );
        if below_bus {
            for line in (bus_row + 1)..=parent_line {
                let left = line == parent_line;
                if left {
                    canvas.write(gap_x, line, EXIT_DOT);
                }
                canvas.write(tx, line, trunk(true, line < parent_line, left, false));
            }
        }
    }

    fn draw_wrapped_extra_column(
        &self,
        layout: &EdgeLayout<'_>,
        bucket: &[usize],
        col_x: usize,
        bus_row: usize,
        is_last: bool,
        canvas: &mut DrawCanvas,
    ) {
        let gap_x = col_x - GAP;
        let tx = gap_x + 1;
        let centers: Vec<usize> = bucket
            .iter()
            .map(|&f| layout.pos.y[f] + (layout.node_h - 1) / 2)
            .collect();
        let Some(&top) = centers.iter().min() else {
            return;
        };
        for line in top..bus_row {
            let child = centers.contains(&line);
            let above = line > top;
            canvas.write(tx, line, trunk(above, true, false, child));
            if child {
                let dest = centers.iter().position(|&k| k == line).map(|k| bucket[k]);
                self.draw_branch_tip(canvas, gap_x, line, dest);
            }
        }
        canvas.write(tx, bus_row, if is_last { "┘" } else { "┴" });
    }

    fn draw_tree_edges(&self, layout: &EdgeLayout<'_>, canvas: &mut DrawCanvas) {
        let mut parents: Vec<Option<usize>> = vec![None];
        parents.extend(
            (0..self.nodes.len())
                .filter(|&u| layout.plan.admitted[u])
                .map(Some),
        );
        for parent in parents {
            let children: Vec<usize> = (0..self.nodes.len())
                .filter(|&k| layout.plan.admitted[k] && self.nodes[k].parent == parent)
                .collect();
            if children.is_empty() {
                continue;
            }
            self.draw_parent_edge_group(layout, parent, &children, canvas);
        }
    }

    fn draw_parent_edge_group(
        &self,
        layout: &EdgeLayout<'_>,
        parent: Option<usize>,
        children: &[usize],
        canvas: &mut DrawCanvas,
    ) {
        let (gap_x, dot_x, parent_line) = self.parent_exit_anchor(layout, parent);
        let centers: Vec<usize> = children
            .iter()
            .map(|&f| layout.pos.y[f] + (layout.node_h - 1) / 2)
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
                canvas.write(dot_x, line, EXIT_DOT);
                for bx in (dot_x + 1)..=gap_x {
                    canvas.write(bx, line, DOTTED_DASH);
                }
            }
            canvas.write(gap_x + 1, line, trunk(above, below, left, child));
            if child {
                let destination = centers.iter().position(|&c| c == line).map(|k| children[k]);
                self.draw_branch_tip(canvas, gap_x, line, destination);
            }
        }
    }

    fn parent_exit_anchor(
        &self,
        layout: &EdgeLayout<'_>,
        parent: Option<usize>,
    ) -> (usize, usize, usize) {
        match parent {
            None => (
                layout.root_w,
                layout.root_w,
                layout.pos.root_y + layout.rh.saturating_sub(1) / 2,
            ),
            Some(p) => {
                let pc = self.nodes[p].column;
                let px = layout.col_x[pc - 1];
                let pcw = layout.plan.col_widths[pc - 1];
                let gx = px + pcw;
                let dx = if layout.plan.stage == Stage::Mark
                    && layout.drawn_w[p] > 0
                    && layout.drawn_w[p] < pcw
                {
                    px + layout.drawn_w[p]
                } else {
                    gx
                };
                (gx, dx, layout.pos.y[p] + (layout.node_h - 1) / 2)
            }
        }
    }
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
