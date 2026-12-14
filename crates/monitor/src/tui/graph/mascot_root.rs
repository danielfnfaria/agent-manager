//! Root card rendering for standard `main session` and mascot/solo-icon roots.

use super::super::frame::{LineBuilder, fixed_width};
use super::super::layout::indicator;
use super::super::swarm_art::{
    BeeKind, BeePalette, CLAUDE_LEAD_PALETTE, CODEX_LEAD_PALETTE, CROWN_BRIGHT,
    GOOGLE_CREATURE_PALETTE, MINI_BEE_WIDTH, MascotKind, MonsterKind, OPENCODE_LEAD_PALETTE,
    OctopusKind, PaletteKey, QUEEN_PALETTE, RobotKind, SLEEP_MUTED, SPRITE_HEIGHT, SPRITE_WIDTH,
    SoloRootIcon, SpriteGlyph, SpriteKey, SpriteVariant, WORKING_GREEN, render_bee,
    render_mini_bee, render_mini_monster, render_mini_octopus, render_mini_robot, render_monster,
    render_octopus, render_robot,
};
use super::super::theme::Role;
use super::MIN_ROOT_BOX_WIDTH;
use super::canvas::{
    DrawCanvas, HighlightStyle, VALUE_COLUMN, bottom_border, cell_of_char, displayed_advisor,
    effort_graphic, field, field_at, finished_box_line, root_value, top_border,
};
use super::layout::{PaneGraph, RootStyle};
use monitor_domain::AgentState;

/// Painted run of the standard root: line, column, width and role.
pub(super) struct RootMark {
    line: usize,
    col: usize,
    width: usize,
    role: Role,
}

/// Pre-computed lines and highlight metadata for the standard root box.
pub(super) struct RootTextLines {
    pub(super) lines: Vec<String>,
    glyph: Option<(usize, usize)>,
    marks: Vec<RootMark>,
}

struct RootStyleSpec {
    palette: BeePalette,
    palette_key: PaletteKey,
    titles: &'static [&'static str],
    narrow_prefix: &'static str,
}

struct RootHighlight {
    row: usize,
    col: usize,
    width: usize,
    style: HighlightStyle,
}

struct MascotRootFrame {
    lines: Vec<String>,
    glyph_col: Option<usize>,
    extra_hl: Vec<RootHighlight>,
    sprite_start_col: Option<usize>,
}

impl<'a> PaneGraph<'a> {
    /// Lines of the root, already with the box when the column has room, and where the
    /// running glyph falls `(line, column)`. The box has the title
    /// `main session ⠿` on the top border (4.6); without width for it
    /// (column below [`MIN_ROOT_BOX_WIDTH`]) plain text is left.
    pub(super) fn root_lines(&self, width: usize) -> RootTextLines {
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
        append_effort_field(&mut m, s.effort.as_deref(), true);
        body.push(m);

        if !framed {
            let mut lines = Vec::new();
            let mut marks = Vec::new();
            for (k, m) in body.into_iter().enumerate() {
                let (l, segments) = m.up_to_with_segments(width);
                lines.push(l);
                marks.extend(segments.iter().map(|t| RootMark {
                    line: k,
                    col: t.x,
                    width: t.width,
                    role: t.role,
                }));
            }
            return RootTextLines {
                lines,
                glyph: Some((0, 0)),
                marks,
            };
        }
        let interior = width - 2;
        let (top, col) = top_border(width, &["main session", "session"], Some(&glyph), false);
        let mut lines = vec![top];
        let mut marks = Vec::new();
        for (k, m) in body.into_iter().enumerate() {
            let (l, segments) = m.up_to_with_segments(interior);
            // The left side of the box shifts the content by one cell.
            marks.extend(segments.iter().map(|t| RootMark {
                line: k + 1,
                col: t.x + 1,
                width: t.width,
                role: t.role,
            }));
            lines.push(finished_box_line(l, interior, "│"));
        }
        lines.push(bottom_border(width, false));
        RootTextLines {
            lines,
            glyph: col.map(|c| (0, c)),
            marks,
        }
    }

    /// Writes the standard `main session` root box and its highlights into `canvas`.
    pub(super) fn draw_standard_root(
        &self,
        canvas: &mut DrawCanvas,
        root: RootTextLines,
        width: usize,
        root_y: usize,
        rh: usize,
    ) {
        let theme = &self.i.theme;
        let session_color = theme.color(Role::Session);
        for (k, l) in root.lines.iter().enumerate() {
            canvas.write(0, root_y + k, l);
        }
        // Only the structure: the title on the top border and the box strokes; the
        // labels and values inside stay in the terminal default.
        for (k, l) in root.lines.iter().enumerate() {
            if k == 0 {
                canvas.highlight(
                    0,
                    root_y,
                    width,
                    HighlightStyle::new(Role::Session, session_color, false),
                );
            } else {
                canvas.highlight_strokes(0, root_y + k, l, Role::Session, session_color);
            }
        }
        for m in root.marks.into_iter().filter(|m| m.line < rh) {
            canvas.highlight(
                m.col,
                root_y + m.line,
                m.width,
                HighlightStyle::new(m.role, theme.color(m.role), false),
            );
        }
        if let Some((l, c)) = root.glyph.filter(|&(l, _)| l < rh) {
            if self.i.session.busy {
                canvas.highlight(
                    c,
                    root_y + l,
                    1,
                    HighlightStyle::new(Role::Running, theme.color(Role::Running), false),
                );
            }
        }
    }

    /// Root card with pixel-art sprite:
    /// - `coordinator ♛` Queen Bee, `claude ♛` Crowned Octopus, or `opencode ♛` Robot
    /// - `main session` solo platform mascot (Antigravity Monster, Claude Octopus, OpenCode Robot)
    pub(super) fn draw_mascot_root(
        &self,
        style: RootStyle,
        canvas: &mut DrawCanvas,
        width: usize,
        root_y: usize,
        rh: usize,
    ) {
        if rh == 0 || width == 0 {
            return;
        }
        let spec = root_style_spec(style);
        if width < MIN_ROOT_BOX_WIDTH {
            self.draw_mascot_root_unframed(canvas, &spec, width, root_y, rh);
            return;
        }
        let frame = self.build_mascot_root_frame(&spec, width, rh);
        self.write_mascot_root_frame(canvas, &spec, &frame, width, root_y, rh);
        self.draw_mascot_root_sprite(style, &spec, canvas, frame.sprite_start_col, root_y, rh);
    }

    fn draw_mascot_root_unframed(
        &self,
        canvas: &mut DrawCanvas,
        spec: &RootStyleSpec,
        width: usize,
        root_y: usize,
        rh: usize,
    ) {
        let s = &self.i.session;
        let status_glyph = if s.busy { "●" } else { "○" };
        let mut plain: Vec<(String, bool)> = Vec::new();
        let mut m = LineBuilder::new();
        m.fixed(spec.narrow_prefix).fixed(status_glyph);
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
        append_effort_field(&mut m, s.effort.as_deref(), false);
        plain.push((m.up_to(width), false));
        let gold_style = HighlightStyle::new(Role::Session, spec.palette.accent, true);
        for (k, (line, accent_gold)) in plain.into_iter().take(rh).enumerate() {
            canvas.write(0, root_y + k, &line);
            if accent_gold {
                canvas.highlight(0, root_y + k, width, gold_style);
            }
        }
    }

    fn build_mascot_root_frame(
        &self,
        spec: &RootStyleSpec,
        width: usize,
        rh: usize,
    ) -> MascotRootFrame {
        let interior = width - 2;
        let glyph = indicator(self.i.tick, self.i.session.busy).to_string();
        let (top, glyph_col) = top_border(width, spec.titles, Some(&glyph), false);
        let mut lines: Vec<String> = Vec::with_capacity(rh);
        let mut extra_hl: Vec<RootHighlight> = Vec::new();
        lines.push(top);

        let sprite_start_col = if width >= 18 {
            self.append_full_mascot_root_rows(interior, &mut lines, &mut extra_hl);
            Some(2)
        } else {
            self.append_compact_mascot_root_rows(interior, &mut lines, &mut extra_hl);
            None
        };

        lines.push(bottom_border(width, false));
        lines.truncate(rh);
        MascotRootFrame {
            lines,
            glyph_col,
            extra_hl,
            sprite_start_col,
        }
    }

    fn append_full_mascot_root_rows(
        &self,
        interior: usize,
        lines: &mut Vec<String>,
        extra_hl: &mut Vec<RootHighlight>,
    ) {
        let s = &self.i.session;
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

        let mut r0 = LineBuilder::new();
        if let Some(col) = label_col {
            field_at(&mut r0, "model:", col);
        }
        root_value(&mut r0, s.model.as_deref());

        let advisor_row = displayed_advisor(s).map(|a| {
            let mut ra = LineBuilder::new();
            if let Some(col) = label_col {
                field_at(&mut ra, "advisor:", col);
            }
            root_value(&mut ra, Some(a));
            ra
        });

        let mut r_effort = LineBuilder::new();
        if let Some(col) = label_col {
            field_at(&mut r_effort, "effort:", col);
        }
        let effort_room = label_col.map_or(text_w, |col| text_w.saturating_sub(col));
        let show_bar = effort_room >= effort_bar_min_width(s.effort.as_deref());
        append_effort_field(&mut r_effort, s.effort.as_deref(), show_bar);

        let mut rows_builders = vec![r0];
        if let Some(ra) = advisor_row {
            rows_builders.push(ra);
        }
        rows_builders.push(r_effort);

        let pad = " ".repeat(prefix_len);
        for (k, builder) in rows_builders.into_iter().enumerate() {
            let (text, segments) = builder.up_to_with_segments(text_w);
            self.collect_segment_highlights(k + 1, 1 + prefix_len, &segments, extra_hl);
            lines.push(finished_box_line(format!("{pad}{text}"), interior, "│"));
        }
    }

    fn append_compact_mascot_root_rows(
        &self,
        interior: usize,
        lines: &mut Vec<String>,
        extra_hl: &mut Vec<RootHighlight>,
    ) {
        // Compact framed coordinator card (6 <= width < 18): 2-cell mini-queen + model/effort.
        let s = &self.i.session;
        let prefix_len = 1 + MINI_BEE_WIDTH + 1;
        let text_w = interior.saturating_sub(prefix_len);
        let pad = " ".repeat(prefix_len);

        let mut r0 = LineBuilder::new();
        root_value(&mut r0, s.model.as_deref());
        let (t0, s0) = r0.up_to_with_segments(text_w);
        self.collect_segment_highlights(1, 1 + prefix_len, &s0, extra_hl);
        lines.push(finished_box_line(format!("{pad}{t0}"), interior, "│"));

        let compact_w = interior.saturating_sub(1);
        if let Some(a) = displayed_advisor(s) {
            let mut ra = LineBuilder::new();
            root_value(&mut ra, Some(a));
            let (ta, sa) = ra.up_to_with_segments(compact_w);
            self.collect_segment_highlights(lines.len(), 2, &sa, extra_hl);
            lines.push(finished_box_line(format!(" {ta}"), interior, "│"));
        }

        let mut r_effort = LineBuilder::new();
        let show_bar = compact_w >= effort_bar_min_width(s.effort.as_deref());
        append_effort_field(&mut r_effort, s.effort.as_deref(), show_bar);
        let (te, se) = r_effort.up_to_with_segments(compact_w);
        self.collect_segment_highlights(lines.len(), 2, &se, extra_hl);
        lines.push(finished_box_line(format!(" {te}"), interior, "│"));
    }

    fn collect_segment_highlights(
        &self,
        row: usize,
        col_offset: usize,
        segments: &[super::super::frame::Segment],
        out: &mut Vec<RootHighlight>,
    ) {
        let theme = &self.i.theme;
        for seg in segments {
            let color = seg.color.unwrap_or_else(|| theme.color(seg.role));
            out.push(RootHighlight {
                row,
                col: col_offset + seg.x,
                width: seg.width,
                style: HighlightStyle::new(seg.role, color, false),
            });
        }
    }

    fn write_mascot_root_frame(
        &self,
        canvas: &mut DrawCanvas,
        spec: &RootStyleSpec,
        frame: &MascotRootFrame,
        width: usize,
        root_y: usize,
        rh: usize,
    ) {
        let busy = self.i.session.busy;
        let gold = spec.palette.accent;
        let status_color = if busy { WORKING_GREEN } else { SLEEP_MUTED };

        for (k, l) in frame.lines.iter().enumerate() {
            canvas.write(0, root_y + k, l);
            if k == 0 {
                canvas.highlight(
                    0,
                    root_y,
                    width,
                    HighlightStyle::new(Role::Session, gold, false),
                );
                if let Some(crown_col) = cell_of_char(l, '♛') {
                    if crown_col > 2 {
                        canvas.highlight(
                            2,
                            root_y,
                            crown_col - 2,
                            HighlightStyle::new(Role::Session, gold, true),
                        );
                    }
                    canvas.highlight(
                        crown_col,
                        root_y,
                        1,
                        HighlightStyle::new(Role::Session, CROWN_BRIGHT, true),
                    );
                }
                if let Some(c) = frame.glyph_col {
                    let role = if busy { Role::Running } else { Role::Dim };
                    canvas.highlight(c, root_y, 1, HighlightStyle::new(role, status_color, busy));
                }
            } else {
                canvas.highlight_strokes(0, root_y + k, l, Role::Session, gold);
            }
        }
        for hl in &frame.extra_hl {
            if hl.row < rh {
                canvas.highlight(hl.col, root_y + hl.row, hl.width, hl.style);
            }
        }
    }

    fn draw_mascot_root_sprite(
        &self,
        style: RootStyle,
        spec: &RootStyleSpec,
        canvas: &mut DrawCanvas,
        sprite_start_col: Option<usize>,
        root_y: usize,
        rh: usize,
    ) {
        let busy = self.i.session.busy;
        let tick = self.i.tick;
        if let Some(col0) = sprite_start_col {
            let sprite = render_root_full_sprite(style, busy, tick, spec.palette);
            for (r, row_glyphs) in sprite.iter().enumerate() {
                if 1 + r < rh {
                    canvas.write_sprite_row(col0, root_y + 1 + r, row_glyphs);
                }
            }
            if rh >= 3 {
                canvas.push_full_sprite(
                    col0,
                    root_y + 1,
                    SpriteKey {
                        variant: root_full_variant(style, busy, tick),
                        palette: spec.palette_key,
                    },
                );
            } else if rh == 2 {
                canvas.push_mini_sprite(
                    col0,
                    root_y + 1,
                    SpriteKey {
                        variant: root_mini_variant(style, busy, tick),
                        palette: spec.palette_key,
                    },
                );
            }
        } else if rh > 1 {
            let mini = render_root_mini_sprite(style, busy, tick, spec.palette);
            canvas.write_sprite_row(2, root_y + 1, &mini);
            canvas.push_mini_sprite(
                2,
                root_y + 1,
                SpriteKey {
                    variant: root_mini_variant(style, busy, tick),
                    palette: spec.palette_key,
                },
            );
        }
    }
}

fn effort_bar_min_width(effort: Option<&str>) -> usize {
    6 + effort.map_or(7, fixed_width).min(6)
}

fn append_effort_field(m: &mut LineBuilder, effort: Option<&str>, show_bar: bool) {
    if show_bar {
        if let Some((filled, empty)) = effort.and_then(effort_graphic) {
            m.fixed_with(&"▮".repeat(filled), Some(Role::Effort))
                .fixed_with(&"▯".repeat(empty), Some(Role::Dim))
                .fixed(" ");
        }
    }
    match effort {
        Some(e) => m.data(e),
        None => m.data_with("unknown", Some(Role::Dim)),
    };
}

fn root_style_spec(style: RootStyle) -> RootStyleSpec {
    match style {
        RootStyle::Mascot(MascotKind::Bee) => RootStyleSpec {
            palette: QUEEN_PALETTE,
            palette_key: PaletteKey::Queen,
            titles: &["coordinator ♛", "coord ♛", "♛"],
            narrow_prefix: "♛ ",
        },
        RootStyle::Mascot(MascotKind::Octopus) => RootStyleSpec {
            palette: CLAUDE_LEAD_PALETTE,
            palette_key: PaletteKey::ClaudeLead,
            titles: &["claude ♛", "♛"],
            narrow_prefix: "♛ ",
        },
        RootStyle::Mascot(MascotKind::Robot) => RootStyleSpec {
            palette: OPENCODE_LEAD_PALETTE,
            palette_key: PaletteKey::OpenCodeLead,
            titles: &["opencode ♛", "oc ♛", "♛"],
            narrow_prefix: "♛ ",
        },
        RootStyle::Mascot(MascotKind::Codex) => RootStyleSpec {
            palette: CODEX_LEAD_PALETTE,
            palette_key: PaletteKey::CodexLead,
            titles: &["codex ♛", "cx ♛", "♛"],
            narrow_prefix: "♛ ",
        },
        RootStyle::Solo(SoloRootIcon::Gemini) => RootStyleSpec {
            palette: GOOGLE_CREATURE_PALETTE,
            palette_key: PaletteKey::Google,
            titles: &["main session", "main"],
            narrow_prefix: "✦ ",
        },
        RootStyle::Solo(SoloRootIcon::Claude) => RootStyleSpec {
            palette: CLAUDE_LEAD_PALETTE,
            palette_key: PaletteKey::ClaudeLead,
            titles: &["main session", "main"],
            narrow_prefix: "● ",
        },
        RootStyle::Solo(SoloRootIcon::OpenCode) => RootStyleSpec {
            palette: OPENCODE_LEAD_PALETTE,
            palette_key: PaletteKey::OpenCodeLead,
            titles: &["main session", "main"],
            narrow_prefix: "◈ ",
        },
        RootStyle::Solo(SoloRootIcon::Codex) => RootStyleSpec {
            palette: CODEX_LEAD_PALETTE,
            palette_key: PaletteKey::CodexLead,
            titles: &["main session", "main"],
            narrow_prefix: "◎ ",
        },
    }
}

fn render_root_full_sprite(
    style: RootStyle,
    busy: bool,
    tick: u64,
    palette: BeePalette,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let state = if busy {
        AgentState::Running
    } else {
        AgentState::Completed
    };
    match style {
        RootStyle::Mascot(MascotKind::Bee) => render_bee(BeeKind::Queen { busy, tick }, palette),
        RootStyle::Mascot(MascotKind::Octopus) => {
            render_octopus(OctopusKind::Lead { busy, tick }, palette)
        }
        RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex) => {
            render_robot(RobotKind::Lead { busy, tick }, palette)
        }
        RootStyle::Solo(SoloRootIcon::Gemini) => {
            render_monster(MonsterKind::Agent { state, tick }, palette)
        }
        RootStyle::Solo(SoloRootIcon::Claude) => {
            render_octopus(OctopusKind::Agent { state, tick }, palette)
        }
        RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex) => {
            render_robot(RobotKind::Agent { state, tick }, palette)
        }
    }
}

fn render_root_mini_sprite(
    style: RootStyle,
    busy: bool,
    tick: u64,
    palette: BeePalette,
) -> [SpriteGlyph; MINI_BEE_WIDTH] {
    let state = if busy {
        AgentState::Running
    } else {
        AgentState::Completed
    };
    match style {
        RootStyle::Mascot(MascotKind::Bee) => {
            render_mini_bee(BeeKind::Queen { busy, tick }, palette)
        }
        RootStyle::Mascot(MascotKind::Octopus) => {
            render_mini_octopus(OctopusKind::Lead { busy, tick }, palette)
        }
        RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex) => {
            render_mini_robot(RobotKind::Lead { busy, tick }, palette)
        }
        RootStyle::Solo(SoloRootIcon::Gemini) => {
            render_mini_monster(MonsterKind::Agent { state, tick }, palette)
        }
        RootStyle::Solo(SoloRootIcon::Claude) => {
            render_mini_octopus(OctopusKind::Agent { state, tick }, palette)
        }
        RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex) => {
            render_mini_robot(RobotKind::Agent { state, tick }, palette)
        }
    }
}

fn root_full_variant(style: RootStyle, busy: bool, tick: u64) -> SpriteVariant {
    let even = tick % 2 == 0;
    match (style, busy) {
        (RootStyle::Mascot(MascotKind::Bee), true) if even => SpriteVariant::QueenWorking0,
        (RootStyle::Mascot(MascotKind::Bee), true) => SpriteVariant::QueenWorking1,
        (RootStyle::Mascot(MascotKind::Bee), false) => SpriteVariant::QueenWaiting,
        (RootStyle::Mascot(MascotKind::Octopus), true) if even => {
            SpriteVariant::OctopusLeadWorking0
        }
        (RootStyle::Mascot(MascotKind::Octopus), true) => SpriteVariant::OctopusLeadWorking1,
        (RootStyle::Mascot(MascotKind::Octopus), false) => SpriteVariant::OctopusLeadWaiting,
        (RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex), true) if even => {
            SpriteVariant::RobotLeadWorking0
        }
        (RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex), true) => {
            SpriteVariant::RobotLeadWorking1
        }
        (RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex), false) => {
            SpriteVariant::RobotLeadWaiting
        }
        (RootStyle::Solo(SoloRootIcon::Gemini), true) if even => {
            SpriteVariant::MonsterAgentWorking0
        }
        (RootStyle::Solo(SoloRootIcon::Gemini), true) => SpriteVariant::MonsterAgentWorking1,
        (RootStyle::Solo(SoloRootIcon::Gemini), false) => SpriteVariant::MonsterAgentWaiting,
        (RootStyle::Solo(SoloRootIcon::Claude), true) if even => {
            SpriteVariant::OctopusAgentWorking0
        }
        (RootStyle::Solo(SoloRootIcon::Claude), true) => SpriteVariant::OctopusAgentWorking1,
        (RootStyle::Solo(SoloRootIcon::Claude), false) => SpriteVariant::OctopusAgentWaiting,
        (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), true) if even => {
            SpriteVariant::RobotAgentWorking0
        }
        (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), true) => {
            SpriteVariant::RobotAgentWorking1
        }
        (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), false) => {
            SpriteVariant::RobotAgentWaiting
        }
    }
}

fn root_mini_variant(style: RootStyle, busy: bool, tick: u64) -> SpriteVariant {
    let even = tick % 2 == 0;
    match (style, busy) {
        (RootStyle::Mascot(MascotKind::Bee), _) => SpriteVariant::MiniQueen,
        (RootStyle::Mascot(MascotKind::Octopus), _) => SpriteVariant::MiniOctopusLead,
        (RootStyle::Mascot(MascotKind::Robot | MascotKind::Codex), _) => {
            SpriteVariant::MiniRobotLead
        }
        (RootStyle::Solo(SoloRootIcon::Gemini), true) if even => SpriteVariant::MiniMonsterWorking0,
        (RootStyle::Solo(SoloRootIcon::Gemini), true) => SpriteVariant::MiniMonsterWorking1,
        (RootStyle::Solo(SoloRootIcon::Gemini), false) => SpriteVariant::MiniMonsterWaiting,
        (RootStyle::Solo(SoloRootIcon::Claude), true) if even => SpriteVariant::MiniOctopusWorking0,
        (RootStyle::Solo(SoloRootIcon::Claude), true) => SpriteVariant::MiniOctopusWorking1,
        (RootStyle::Solo(SoloRootIcon::Claude), false) => SpriteVariant::MiniOctopusWaiting,
        (RootStyle::Solo(SoloRootIcon::OpenCode | SoloRootIcon::Codex), true) if even => {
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
