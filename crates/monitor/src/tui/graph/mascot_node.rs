//! Agent node rendering: mascot cards (full/compact/description/mark),
//! non-mascot marks, swarm helper cards, and standard nodes.

use super::super::frame::{LineBuilder, abbreviate, fixed_width};
use super::super::layout::indicator;
use super::super::swarm_art::{
    BeeKind, BeePalette, MINI_BEE_WIDTH, MonsterKind, OctopusKind, PaletteKey, RobotKind,
    SPRITE_HEIGHT, SPRITE_WIDTH, SpriteGlyph, SpriteKey, SpriteVariant, render_bee,
    render_mini_bee, render_mini_monster, render_mini_octopus, render_mini_robot, render_monster,
    render_octopus, render_robot, worker_status_badge,
};
use super::super::theme::{Family, Role};
use super::canvas::{
    BoxRect, DrawCanvas, HighlightStyle, WORKER_VALUE_COLUMN, abbreviated_data, bottom_border,
    box_line, field_at, finished_box_line, present_model, sanitize, top_border,
};
use super::layout::{
    CardMascot, Node, PaneGraph, card_mascot_label, card_mascot_palette, card_mascot_palette_key,
    octopus_kind_fallback, octopus_task_value, passthrough_mark_label,
};
use super::{BORDER_LINES, Stage, state_text};
use monitor_domain::AgentState;
use ratatui::style::Color;

struct NodeMark {
    line: usize,
    col: usize,
    width: usize,
    role: Option<Role>,
}

struct NodeLines {
    lines: Vec<String>,
    marks: Vec<NodeMark>,
}

struct MascotNodeCtx<'a> {
    card: CardMascot,
    node: &'a Node<'a>,
    label: String,
    palette: BeePalette,
    active_glyph: String,
    status_word: &'static str,
    status_color: Color,
    role: Role,
}

impl<'a> MascotNodeCtx<'a> {
    fn new(card: CardMascot, node: &'a Node<'a>, tick: u64) -> Self {
        let v = node.v;
        let label = card_mascot_label(card, v);
        let palette = card_mascot_palette(card, v);
        let (status_glyph, status_word, status_color) = worker_status_badge(v.state);
        let active_glyph = if v.state == AgentState::Running {
            indicator(tick, true).to_string()
        } else {
            status_glyph.to_owned()
        };
        let role = Role::Family(Family::from_model(v.model.as_deref()));
        Self {
            card,
            node,
            label,
            palette,
            active_glyph,
            status_word,
            status_color,
            role,
        }
    }

    fn palette_key(&self) -> &str {
        card_mascot_palette_key(self.card, self.node.v, &self.label)
    }

    fn status_role(&self) -> Role {
        if self.node.live {
            Role::Running
        } else {
            Role::Dim
        }
    }
}

impl<'a> PaneGraph<'a> {
    /// Renders a single mascot agent node card (Swarm Bee worker, Antigravity
    /// Monster regular subagent, Claude Octopus, or OpenCode Robot), or degraded
    /// compact/mark form, with its deterministic vibrant palette, pixel-art
    /// sprite, and lifecycle state indicators. Returns the exact drawn width (`<= rect.w`).
    pub(super) fn draw_mascot_agent_node(
        &self,
        card: CardMascot,
        n: &Node<'_>,
        stage: Stage,
        rect: BoxRect,
        canvas: &mut DrawCanvas,
    ) -> usize {
        let ctx = MascotNodeCtx::new(card, n, self.i.tick);
        match stage {
            Stage::Mark => self.draw_mascot_mark_or_tiny(&ctx, rect, canvas),
            Stage::DescriptionOnly => self.draw_mascot_description_only(&ctx, rect, canvas),
            Stage::NoName => self.draw_mascot_compact_card(&ctx, rect, canvas),
            Stage::Full => self.draw_mascot_full_card(&ctx, rect, canvas),
        }
    }

    fn draw_mascot_mark_or_tiny(
        &self,
        ctx: &MascotNodeCtx<'_>,
        rect: BoxRect,
        canvas: &mut DrawCanvas,
    ) -> usize {
        if rect.w < MINI_BEE_WIDTH {
            let glyph = match ctx.node.v.state {
                AgentState::Running => "■",
                AgentState::Completed | AgentState::Unknown => "□",
                AgentState::Interrupted => "×",
            };
            canvas.write(rect.x, rect.y, glyph);
            canvas.highlight(
                rect.x,
                rect.y,
                1,
                HighlightStyle::new(ctx.role, ctx.palette.accent, ctx.node.live),
            );
            return 1;
        }
        self.draw_mascot_mark(ctx, rect, canvas)
    }

    /// Rich 1-row mascot mark: `[2-cell mini-mascot] name ● status`, degrading
    /// with the available width down to the bare mini-mascot. Returns the exact
    /// drawn width in cells (`<= rect.w`).
    fn draw_mascot_mark(
        &self,
        ctx: &MascotNodeCtx<'_>,
        rect: BoxRect,
        canvas: &mut DrawCanvas,
    ) -> usize {
        self.draw_mini_mascot_sprite(ctx, rect.x, rect.y, canvas);
        let running = ctx.node.v.state == AgentState::Running;
        let name_role = if ctx.node.live { ctx.role } else { Role::Dim };
        let name_style = HighlightStyle::new(name_role, ctx.palette.accent, running);
        let badge_style = HighlightStyle::new(ctx.status_role(), ctx.status_color, running);
        let text_x = rect.x + MINI_BEE_WIDTH + 1;

        if rect.w >= 14 {
            let badge_w = 2 + fixed_width(ctx.status_word);
            let name_w = rect.w.saturating_sub(MINI_BEE_WIDTH + 1 + 1 + badge_w);
            let name = abbreviate(&ctx.label, name_w);
            canvas.write(text_x, rect.y, &name);
            let nw = fixed_width(&name);
            canvas.highlight(text_x, rect.y, nw, name_style);
            let bx = text_x + nw + 1;
            canvas.write(
                bx,
                rect.y,
                &format!("{} {}", ctx.active_glyph, ctx.status_word),
            );
            canvas.highlight(bx, rect.y, badge_w, badge_style);
            MINI_BEE_WIDTH + 1 + nw + 1 + badge_w
        } else if rect.w >= 6 {
            let reserve = if rect.w >= 8 { 2 } else { 0 };
            let name = abbreviate(&ctx.label, rect.w - MINI_BEE_WIDTH - 1 - reserve);
            canvas.write(text_x, rect.y, &name);
            let nw = fixed_width(&name);
            canvas.highlight(text_x, rect.y, nw, name_style);
            if reserve > 0 {
                let bx = text_x + nw + 1;
                canvas.write(bx, rect.y, &ctx.active_glyph);
                canvas.highlight(bx, rect.y, 1, badge_style);
            }
            MINI_BEE_WIDTH + 1 + nw + reserve
        } else if rect.w >= 4 {
            let bx = rect.x + MINI_BEE_WIDTH + 1;
            canvas.write(bx, rect.y, &ctx.active_glyph);
            canvas.highlight(bx, rect.y, 1, badge_style);
            MINI_BEE_WIDTH + 2
        } else {
            MINI_BEE_WIDTH.min(rect.w)
        }
    }

    fn draw_mascot_description_only(
        &self,
        ctx: &MascotNodeCtx<'_>,
        rect: BoxRect,
        canvas: &mut DrawCanvas,
    ) -> usize {
        let dashed = !ctx.node.live;
        let side = if ctx.node.live { "│" } else { "┆" };
        let interior = rect.w.saturating_sub(2);
        let (top, _) = top_border(rect.w, &[], None, dashed);
        let bottom = bottom_border(rect.w, dashed);
        let text_w = interior.saturating_sub(3);
        let short_name = abbreviate(&ctx.label, text_w);
        let mut m = LineBuilder::new();
        m.fixed(" ").fixed(&ctx.active_glyph).fixed(" ");
        abbreviated_data(&mut m, &short_name);
        let mid = box_line(m, interior, side);
        for (k, l) in [top, mid, bottom].iter().enumerate() {
            canvas.write(rect.x, rect.y + k, l);
            canvas.highlight_strokes(rect.x, rect.y + k, l, ctx.role, ctx.palette.accent);
        }
        canvas.highlight(
            rect.x + 2,
            rect.y + 1,
            1,
            HighlightStyle::new(ctx.status_role(), ctx.status_color, ctx.node.live),
        );
        let name_w = fixed_width(&short_name);
        canvas.highlight(
            rect.x + 4,
            rect.y + 1,
            name_w,
            HighlightStyle::new(ctx.role, ctx.palette.accent, ctx.node.live),
        );
        rect.w
    }

    fn draw_mascot_compact_card(
        &self,
        ctx: &MascotNodeCtx<'_>,
        rect: BoxRect,
        canvas: &mut DrawCanvas,
    ) -> usize {
        // Compact 3-line card: `│ [2-cell mini-bee] ● name │`
        let dashed = !ctx.node.live;
        let side = if ctx.node.live { "│" } else { "┆" };
        let interior = rect.w.saturating_sub(2);
        let (top, _) = top_border(rect.w, &[], None, dashed);
        let bottom = bottom_border(rect.w, dashed);
        let prefix_len = 1 + MINI_BEE_WIDTH + 1;
        let text_w = interior.saturating_sub(prefix_len + 2);
        let short_name = abbreviate(&ctx.label, text_w);
        let pad = " ".repeat(prefix_len);
        let mut m = LineBuilder::new();
        m.fixed(&pad).fixed(&ctx.active_glyph).fixed(" ");
        abbreviated_data(&mut m, &short_name);
        let mid = box_line(m, interior, side);
        for (k, l) in [top, mid, bottom].iter().enumerate() {
            canvas.write(rect.x, rect.y + k, l);
            canvas.highlight_strokes(rect.x, rect.y + k, l, ctx.role, ctx.palette.accent);
        }
        self.draw_mini_mascot_sprite(ctx, rect.x + 2, rect.y + 1, canvas);
        let status_col = rect.x + 1 + prefix_len;
        canvas.highlight(
            status_col,
            rect.y + 1,
            1,
            HighlightStyle::new(ctx.status_role(), ctx.status_color, ctx.node.live),
        );
        let name_w = fixed_width(&short_name);
        canvas.highlight(
            status_col + 2,
            rect.y + 1,
            name_w,
            HighlightStyle::new(ctx.role, ctx.palette.accent, ctx.node.live),
        );
        rect.w
    }

    fn draw_mascot_full_card(
        &self,
        ctx: &MascotNodeCtx<'_>,
        rect: BoxRect,
        canvas: &mut DrawCanvas,
    ) -> usize {
        // Stage::Full — 4-line mascot worker card mirroring `main session` style.
        let v = ctx.node.v;
        let dashed = !ctx.node.live;
        let side = if ctx.node.live { "│" } else { "┆" };
        let interior = rect.w.saturating_sub(2);
        let title = abbreviate(&ctx.label, interior.saturating_sub(4));
        let titles: [&str; 1] = [&title];
        let (top, glyph_col) = top_border(
            rect.w,
            if title.is_empty() { &[] } else { &titles },
            Some(&ctx.active_glyph),
            dashed,
        );
        let bottom = bottom_border(rect.w, dashed);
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

        let line0 = build_full_card_row0(ctx, &pad, show_labels, value_w, interior, side);
        let (line1, row1_val, is_status_row) =
            build_full_card_row1(ctx, &pad, show_labels, value_w, interior, side);

        for (k, l) in [top, line0, line1, bottom].iter().enumerate() {
            canvas.write(rect.x, rect.y + k, l);
            canvas.highlight_strokes(rect.x, rect.y + k, l, ctx.role, ctx.palette.accent);
        }

        let title_w = fixed_width(&title);
        if title_w > 0 && interior >= title_w + 4 {
            canvas.highlight(
                rect.x + 2,
                rect.y,
                title_w,
                HighlightStyle::new(
                    ctx.role,
                    ctx.palette.accent,
                    v.state != AgentState::Interrupted,
                ),
            );
        }
        if let Some(c) = glyph_col {
            canvas.highlight(
                rect.x + c,
                rect.y,
                1,
                HighlightStyle::new(ctx.status_role(), ctx.status_color, ctx.node.live),
            );
        }
        if is_status_row {
            let status_val_col =
                rect.x + 1 + prefix_len + if show_labels { WORKER_VALUE_COLUMN } else { 0 };
            canvas.highlight(
                status_val_col,
                rect.y + 2,
                fixed_width(&row1_val),
                HighlightStyle::new(ctx.status_role(), ctx.status_color, false),
            );
        }

        self.draw_full_mascot_sprite(ctx, rect.x + 2, rect.y + 1, canvas);
        rect.w
    }

    fn draw_mini_mascot_sprite(
        &self,
        ctx: &MascotNodeCtx<'_>,
        col: usize,
        row: usize,
        canvas: &mut DrawCanvas,
    ) {
        let state = ctx.node.v.state;
        let tick = self.i.tick;
        let mini = render_card_mini_sprite(ctx.card, state, tick, ctx.palette);
        canvas.write_sprite_row(col, row, &mini);
        canvas.push_mini_sprite(
            col,
            row,
            SpriteKey {
                variant: card_mini_variant(ctx.card, state, tick),
                palette: PaletteKey::for_worker(ctx.palette_key(), state),
            },
        );
    }

    fn draw_full_mascot_sprite(
        &self,
        ctx: &MascotNodeCtx<'_>,
        col: usize,
        row: usize,
        canvas: &mut DrawCanvas,
    ) {
        let state = ctx.node.v.state;
        let tick = self.i.tick;
        let sprite = render_card_full_sprite(ctx.card, state, tick, ctx.palette);
        for (r, row_glyphs) in sprite.iter().enumerate() {
            canvas.write_sprite_row(col, row + r, row_glyphs);
        }
        canvas.push_full_sprite(
            col,
            row,
            SpriteKey {
                variant: card_full_variant(ctx.card, state, tick),
                palette: PaletteKey::for_worker(ctx.palette_key(), state),
            },
        );
    }

    /// Renders a 1-row non-mascot / passthrough mark in mascot-card sessions
    /// (`□ <label> · <state>` dimmed, degrading cleanly with `rect.w` down to `□`),
    /// without a mascot sprite or animation. Returns the exact drawn width (`<= rect.w`).
    pub(super) fn draw_non_mascot_mark(
        &self,
        n: &Node<'_>,
        rect: BoxRect,
        canvas: &mut DrawCanvas,
    ) -> usize {
        let (role, glyph) = if n.live {
            (Role::Family(Family::from_model(n.v.model.as_deref())), "■")
        } else {
            (Role::Dim, "□")
        };
        let color = self.i.theme.color(role);
        let text = format_non_mascot_mark_text(n, rect.w, glyph);
        let drawn = fixed_width(&text).min(rect.w);
        canvas.write(rect.x, rect.y, &text);
        canvas.highlight(
            rect.x,
            rect.y,
            drawn,
            HighlightStyle::new(role, color, false),
        );
        drawn
    }

    /// Renders a non-swarm helper subagent inside a Swarm session at `Stage::Full`
    /// (4 lines tall so it aligns with sibling/parent Swarm worker bee cards).
    pub(super) fn draw_swarm_helper_full_node(
        &self,
        n: &Node<'_>,
        rect: BoxRect,
        canvas: &mut DrawCanvas,
    ) {
        let theme = &self.i.theme;
        let family = Role::Family(Family::from_model(n.v.model.as_deref()));
        let base = self.node_lines(n, Stage::Full, rect.w);
        let side = if n.live { "│" } else { "┆" };
        let interior = rect.w.saturating_sub(2);
        let blank = finished_box_line(String::new(), interior, side);
        let mut lines = Vec::with_capacity(SPRITE_HEIGHT + BORDER_LINES as usize);
        if let Some(top) = base.lines.first() {
            lines.push(top.clone());
        }
        if let Some(mid) = base.lines.get(1) {
            lines.push(mid.clone());
        }
        lines.push(blank);
        if let Some(bot) = base.lines.last() {
            lines.push(bot.clone());
        }

        for (k, l) in lines.iter().enumerate() {
            canvas.write(rect.x, rect.y + k, l);
        }
        self.highlight_node_box(canvas, rect, &lines, n.live, family);
        for m in base.marks {
            let mapped_k = if m.line >= 2 { m.line + 1 } else { m.line };
            let p = m.role.unwrap_or(family);
            canvas.highlight(
                rect.x + m.col,
                rect.y + mapped_k,
                m.width,
                HighlightStyle::new(p, theme.color(p), false),
            );
        }
    }

    /// Renders a standard (non-mascot) node across all four degradation stages.
    pub(super) fn draw_standard_node(
        &self,
        n: &Node<'_>,
        stage: Stage,
        rect: BoxRect,
        canvas: &mut DrawCanvas,
    ) -> usize {
        let theme = &self.i.theme;
        let family = Role::Family(Family::from_model(n.v.model.as_deref()));
        let built = self.node_lines(n, stage, rect.w);
        for (k, l) in built.lines.iter().enumerate() {
            canvas.write(rect.x, rect.y + k, l);
        }
        // Active node: only the border in the family color; title and description stay
        // in the terminal default (color marks structure, not content). Passthrough
        // node: dimmed as a whole (the state comes as text).
        self.highlight_node_box(canvas, rect, &built.lines, n.live, family);
        for m in built.marks {
            let p = m.role.unwrap_or(family);
            canvas.highlight(
                rect.x + m.col,
                rect.y + m.line,
                m.width,
                HighlightStyle::new(p, theme.color(p), false),
            );
        }
        if stage == Stage::Mark { 1 } else { rect.w }
    }

    fn highlight_node_box(
        &self,
        canvas: &mut DrawCanvas,
        rect: BoxRect,
        lines: &[String],
        live: bool,
        family: Role,
    ) {
        let theme = &self.i.theme;
        if live {
            let family_color = theme.color(family);
            for (k, l) in lines.iter().enumerate() {
                canvas.highlight_strokes(rect.x, rect.y + k, l, family, family_color);
            }
        } else {
            let dim = HighlightStyle::new(Role::Dim, theme.color(Role::Dim), false);
            for k in 0..lines.len() {
                canvas.highlight(rect.x, rect.y + k, rect.w, dim);
            }
        }
    }

    /// Lines of a node (box with border), already with the exact width `w` and the
    /// height [`Stage::node_height`], and the runs to color; role `None` = the node's family color.
    fn node_lines(&self, n: &Node<'_>, stage: Stage, w: usize) -> NodeLines {
        let v = n.v;
        if stage == Stage::Mark {
            let glyph = if n.live { "■" } else { "□" };
            return NodeLines {
                lines: vec![glyph.to_owned()],
                marks: vec![NodeMark {
                    line: 0,
                    col: 0,
                    width: 1,
                    role: None,
                }],
            };
        }
        let side = if n.live { "│" } else { "┆" };
        let interior = w.saturating_sub(2);
        let description = sanitize(v.description.as_deref().unwrap_or(""));
        let glyph = indicator(self.i.tick, n.live).to_string();
        let mut marks = Vec::new();

        let title = (stage == Stage::Full).then(|| build_full_node_title(v, interior));
        let titles: Vec<&str> = title.iter().map(|(t, _)| t.as_str()).collect();
        let (top, _) = top_border(w, &titles, None, !n.live);
        if let Some((t, col)) = &title {
            if top.contains(t.as_str()) {
                marks.push(NodeMark {
                    line: 0,
                    col: *col,
                    width: 1,
                    role: None,
                });
            }
        }

        let body =
            build_standard_node_body(n, stage, interior, side, &description, &glyph, &mut marks);
        NodeLines {
            lines: vec![top, body, bottom_border(w, !n.live)],
            marks,
        }
    }
}

fn build_full_node_title(v: &monitor_domain::AgentView, interior: usize) -> (String, usize) {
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
    (format!("{name}{after}"), col)
}

fn build_standard_node_body(
    n: &Node<'_>,
    stage: Stage,
    interior: usize,
    side: &str,
    description: &str,
    glyph: &str,
    marks: &mut Vec<NodeMark>,
) -> String {
    let description_within = |before: usize| {
        let d = if description.is_empty() {
            "(no description)"
        } else {
            description
        };
        abbreviate(d, interior.saturating_sub(before))
    };
    let state = state_text(n.v.state);
    let mut m = LineBuilder::new();
    if n.live {
        if stage != Stage::DescriptionOnly {
            let d = description_within(3);
            let role = (stage == Stage::Full).then_some(Role::Running);
            marks.push(NodeMark {
                line: 1,
                col: 2,
                width: 1,
                role,
            });
            m.fixed(" ").fixed(glyph).fixed(" ");
            abbreviated_data(&mut m, &d);
        } else {
            let d = description_within(0);
            marks.push(NodeMark {
                line: 1,
                col: 1,
                width: interior,
                role: None,
            });
            abbreviated_data(&mut m, &d);
        }
    } else if stage == Stage::DescriptionOnly {
        let d = description_within(fixed_width(state) + 3);
        m.fixed(state).fixed(" · ");
        abbreviated_data(&mut m, &d);
    } else {
        let d = description_within(fixed_width(state) + 5);
        m.fixed(" ").fixed(state).fixed(" · ");
        abbreviated_data(&mut m, &d);
    }
    box_line(m, interior, side)
}

fn build_full_card_row0(
    ctx: &MascotNodeCtx<'_>,
    pad: &str,
    show_labels: bool,
    value_w: usize,
    interior: usize,
    side: &str,
) -> String {
    let v = ctx.node.v;
    let (row0_label, row0_val) = match (ctx.card, v.model.as_deref()) {
        (_, Some(m)) if !m.trim().is_empty() => ("model:", present_model(Some(m))),
        (CardMascot::Bee, _) => ("role:", "swarm".to_owned()),
        (CardMascot::Octopus | CardMascot::Monster | CardMascot::Robot, _) => {
            ("kind:", octopus_kind_fallback(v))
        }
    };
    let mut r0 = LineBuilder::new();
    r0.fixed(pad);
    if show_labels {
        field_at(&mut r0, row0_label, WORKER_VALUE_COLUMN);
    }
    let val0_text = abbreviate(&row0_val, value_w);
    abbreviated_data(&mut r0, &val0_text);
    box_line(r0, interior, side)
}

fn build_full_card_row1(
    ctx: &MascotNodeCtx<'_>,
    pad: &str,
    show_labels: bool,
    value_w: usize,
    interior: usize,
    side: &str,
) -> (String, String, bool) {
    let task_val = if matches!(
        ctx.card,
        CardMascot::Octopus | CardMascot::Monster | CardMascot::Robot
    ) {
        octopus_task_value(ctx.node.v, &ctx.label)
    } else {
        None
    };
    let (row1_label, row1_val, is_status_row) = match task_val {
        Some(task) => ("task:", abbreviate(&task, value_w), false),
        None => ("status:", abbreviate(ctx.status_word, value_w), true),
    };
    let mut r1 = LineBuilder::new();
    r1.fixed(pad);
    if show_labels {
        field_at(&mut r1, row1_label, WORKER_VALUE_COLUMN);
    }
    if is_status_row {
        r1.fixed(&row1_val);
    } else {
        abbreviated_data(&mut r1, &row1_val);
    }
    (box_line(r1, interior, side), row1_val, is_status_row)
}

fn format_non_mascot_mark_text(n: &Node<'_>, w: usize, glyph: &str) -> String {
    let label = passthrough_mark_label(n.v);
    if w < 4 {
        return glyph.to_owned();
    }
    if n.live {
        let name = abbreviate(label.as_deref().unwrap_or("agent"), w - 2);
        return format!("{glyph} {name}");
    }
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
}

fn render_card_mini_sprite(
    card: CardMascot,
    state: AgentState,
    tick: u64,
    palette: BeePalette,
) -> [SpriteGlyph; MINI_BEE_WIDTH] {
    match card {
        CardMascot::Bee => render_mini_bee(BeeKind::Worker { state, tick }, palette),
        CardMascot::Octopus => render_mini_octopus(OctopusKind::Agent { state, tick }, palette),
        CardMascot::Monster => render_mini_monster(MonsterKind::Agent { state, tick }, palette),
        CardMascot::Robot => render_mini_robot(RobotKind::Agent { state, tick }, palette),
    }
}

fn render_card_full_sprite(
    card: CardMascot,
    state: AgentState,
    tick: u64,
    palette: BeePalette,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    match card {
        CardMascot::Bee => render_bee(BeeKind::Worker { state, tick }, palette),
        CardMascot::Octopus => render_octopus(OctopusKind::Agent { state, tick }, palette),
        CardMascot::Monster => render_monster(MonsterKind::Agent { state, tick }, palette),
        CardMascot::Robot => render_robot(RobotKind::Agent { state, tick }, palette),
    }
}

fn card_mini_variant(card: CardMascot, state: AgentState, tick: u64) -> SpriteVariant {
    let even = tick % 2 == 0;
    match (card, state) {
        (CardMascot::Bee, AgentState::Running) if even => SpriteVariant::MiniWorkerWorking0,
        (CardMascot::Bee, AgentState::Running) => SpriteVariant::MiniWorkerWorking1,
        (CardMascot::Bee, AgentState::Completed) => SpriteVariant::MiniWorkerWaiting,
        (CardMascot::Bee, AgentState::Interrupted | AgentState::Unknown) => {
            SpriteVariant::MiniWorkerStopped
        }
        (CardMascot::Octopus, AgentState::Running) if even => SpriteVariant::MiniOctopusWorking0,
        (CardMascot::Octopus, AgentState::Running) => SpriteVariant::MiniOctopusWorking1,
        (CardMascot::Octopus, AgentState::Completed) => SpriteVariant::MiniOctopusWaiting,
        (CardMascot::Octopus, AgentState::Interrupted | AgentState::Unknown) => {
            SpriteVariant::MiniOctopusStopped
        }
        (CardMascot::Monster, AgentState::Running) if even => SpriteVariant::MiniMonsterWorking0,
        (CardMascot::Monster, AgentState::Running) => SpriteVariant::MiniMonsterWorking1,
        (CardMascot::Monster, AgentState::Completed) => SpriteVariant::MiniMonsterWaiting,
        (CardMascot::Monster, AgentState::Interrupted | AgentState::Unknown) => {
            SpriteVariant::MiniMonsterStopped
        }
        (CardMascot::Robot, AgentState::Running) if even => SpriteVariant::MiniRobotWorking0,
        (CardMascot::Robot, AgentState::Running) => SpriteVariant::MiniRobotWorking1,
        (CardMascot::Robot, AgentState::Completed) => SpriteVariant::MiniRobotWaiting,
        (CardMascot::Robot, AgentState::Interrupted | AgentState::Unknown) => {
            SpriteVariant::MiniRobotStopped
        }
    }
}

fn card_full_variant(card: CardMascot, state: AgentState, tick: u64) -> SpriteVariant {
    let even = tick % 2 == 0;
    match (card, state) {
        (CardMascot::Bee, AgentState::Running) if even => SpriteVariant::WorkerWorking0,
        (CardMascot::Bee, AgentState::Running) => SpriteVariant::WorkerWorking1,
        (CardMascot::Bee, AgentState::Completed) => SpriteVariant::WorkerWaiting,
        (CardMascot::Bee, AgentState::Interrupted | AgentState::Unknown) => {
            SpriteVariant::WorkerStopped
        }
        (CardMascot::Octopus, AgentState::Running) if even => SpriteVariant::OctopusAgentWorking0,
        (CardMascot::Octopus, AgentState::Running) => SpriteVariant::OctopusAgentWorking1,
        (CardMascot::Octopus, AgentState::Completed) => SpriteVariant::OctopusAgentWaiting,
        (CardMascot::Octopus, AgentState::Interrupted | AgentState::Unknown) => {
            SpriteVariant::OctopusAgentStopped
        }
        (CardMascot::Monster, AgentState::Running) if even => SpriteVariant::MonsterAgentWorking0,
        (CardMascot::Monster, AgentState::Running) => SpriteVariant::MonsterAgentWorking1,
        (CardMascot::Monster, AgentState::Completed) => SpriteVariant::MonsterAgentWaiting,
        (CardMascot::Monster, AgentState::Interrupted | AgentState::Unknown) => {
            SpriteVariant::MonsterAgentStopped
        }
        (CardMascot::Robot, AgentState::Running) if even => SpriteVariant::RobotAgentWorking0,
        (CardMascot::Robot, AgentState::Running) => SpriteVariant::RobotAgentWorking1,
        (CardMascot::Robot, AgentState::Completed) => SpriteVariant::RobotAgentWaiting,
        (CardMascot::Robot, AgentState::Interrupted | AgentState::Unknown) => {
            SpriteVariant::RobotAgentStopped
        }
    }
}
