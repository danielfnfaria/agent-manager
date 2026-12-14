//! Cell grid, layered drawing canvas, and box/text formatting helpers for the graph.

use super::super::frame::{Highlight, LineBuilder, fixed_width, graphemes_with_width};
use super::super::layout::{MainSession, abbreviate_model};
use super::super::swarm_art::{
    MINI_BEE_WIDTH, PixelCell, SPRITE_HEIGHT, SPRITE_WIDTH, SpriteGlyph, SpriteKey, SpritePlacement,
};
use super::super::theme::Role;
use ratatui::style::Color;
use unicode_segmentation::UnicodeSegmentation;

/// Column of the values in the root box: the longest label (`advisor:`) plus two
/// spaces. All values start on it.
pub(super) const VALUE_COLUMN: usize = 10;
/// Column of the values in Swarm worker bee cards (`status: ` is 8 cells).
pub(super) const WORKER_VALUE_COLUMN: usize = 8;

/// Local rectangle for drawing a node box or 1-row mark inside the graph grid.
#[derive(Debug, Clone, Copy)]
pub(super) struct BoxRect {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) w: usize,
}

/// Visual styling applied to a highlight span.
#[derive(Debug, Clone, Copy)]
pub(super) struct HighlightStyle {
    pub(super) role: Role,
    pub(super) color: Color,
    pub(super) bold: bool,
}

impl HighlightStyle {
    pub(super) const fn new(role: Role, color: Color, bold: bool) -> Self {
        Self { role, color, bold }
    }
}

/// Mutable drawing surface bundling the character grid, highlight spans,
/// half-block pixel cells, HD sprite placements, and screen vertical origin.
pub(super) struct DrawCanvas {
    pub(super) grid: Grid,
    pub(super) highlights: Vec<Highlight>,
    pub(super) pixel_cells: Vec<PixelCell>,
    pub(super) sprite_placements: Vec<SpritePlacement>,
    pub(super) screen_y: u16,
}

impl DrawCanvas {
    pub(super) fn new(cols: usize, rows: usize, screen_y: u16) -> Self {
        Self {
            grid: Grid::new(cols, rows),
            highlights: Vec::new(),
            pixel_cells: Vec::new(),
            sprite_placements: Vec::new(),
            screen_y,
        }
    }

    pub(super) fn cols(&self) -> usize {
        self.grid.cols
    }

    pub(super) fn rows(&self) -> usize {
        self.grid.rows
    }

    pub(super) fn write(&mut self, x: usize, y: usize, text: &str) {
        self.grid.write(x, y, text);
    }

    pub(super) fn highlight(&mut self, x: usize, y: usize, width: usize, style: HighlightStyle) {
        if width == 0 {
            return;
        }
        self.highlights.push(Highlight {
            x: x as u16,
            y: self.screen_y + y as u16,
            width: width as u16,
            role: style.role,
            color: style.color,
            bold: style.bold,
        });
    }

    /// Highlights every box-drawing stroke run in `line` at `(x0, y)`.
    pub(super) fn highlight_strokes(
        &mut self,
        x0: usize,
        y: usize,
        line: &str,
        role: Role,
        color: Color,
    ) {
        let style = HighlightStyle::new(role, color, false);
        for (c, lw) in stroke_runs(line) {
            self.highlight(x0 + c, y, lw, style);
        }
    }

    /// Writes one row of half-block pixel-art glyphs into the grid and records
    /// per-cell RGB foreground/background pairs.
    pub(super) fn write_sprite_row(&mut self, x0: usize, y: usize, glyphs: &[SpriteGlyph]) {
        if y >= self.grid.rows {
            return;
        }
        for (dx, g) in glyphs.iter().enumerate() {
            let x = x0 + dx;
            if x >= self.grid.cols {
                break;
            }
            self.grid.write_char(x, y, g.ch);
            if let Some(fg) = g.fg {
                self.pixel_cells.push(PixelCell {
                    x: x as u16,
                    y: self.screen_y + y as u16,
                    fg,
                    bg: g.bg,
                });
            }
        }
    }

    /// Records a full-size (`SPRITE_WIDTH x SPRITE_HEIGHT`) HD sprite placement
    /// when it fits entirely inside the canvas bounds.
    pub(super) fn push_full_sprite(&mut self, col: usize, row: usize, sprite: SpriteKey) {
        if col + SPRITE_WIDTH <= self.grid.cols && row + SPRITE_HEIGHT <= self.grid.rows {
            self.sprite_placements.push(SpritePlacement {
                col: col as u16,
                row: self.screen_y + row as u16,
                cols: SPRITE_WIDTH as u16,
                rows: SPRITE_HEIGHT as u16,
                sprite,
            });
        }
    }

    /// Records a compact (`MINI_BEE_WIDTH x 1`) HD sprite placement when it fits
    /// entirely inside the canvas bounds.
    pub(super) fn push_mini_sprite(&mut self, col: usize, row: usize, sprite: SpriteKey) {
        if col + MINI_BEE_WIDTH <= self.grid.cols && row < self.grid.rows {
            self.sprite_placements.push(SpritePlacement {
                col: col as u16,
                row: self.screen_y + row as u16,
                cols: MINI_BEE_WIDTH as u16,
                rows: 1,
                sprite,
            });
        }
    }
}

// ------------------------------------------------------------ text & border helpers

/// Cell column of the first occurrence of `target` in `line`.
pub(super) fn cell_of_char(line: &str, target: char) -> Option<usize> {
    let mut x = 0;
    for (g, w) in graphemes_with_width(line) {
        if g.chars().count() == 1 && g.starts_with(target) {
            return Some(x);
        }
        x += w;
    }
    None
}

/// Label of the field, padded up to [`VALUE_COLUMN`].
pub(super) fn field(m: &mut LineBuilder, label: &str) {
    field_at(m, label, VALUE_COLUMN);
}

pub(super) fn field_at(m: &mut LineBuilder, label: &str, col: usize) {
    let missing = col.saturating_sub(fixed_width(label));
    m.fixed(label).fixed(&" ".repeat(missing));
}

/// Advisor model displayed in the root box: omitted when absent, empty, or
/// identical to the main session's `model` (avoiding redundant `model: opus-5.5`
/// + `advisor: opus-5.5` rows and keeping root height aligned at 4 rows).
pub(super) fn displayed_advisor(s: &MainSession) -> Option<&str> {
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
pub(super) fn present_model(model: Option<&str>) -> String {
    match model {
        Some(m) if !m.trim().is_empty() => abbreviate_model(m),
        _ => "unknown".to_owned(),
    }
}

/// Effort also in graphic form; a level that is not known stays as text only.
pub(super) fn effort_graphic(level: &str) -> Option<(usize, usize)> {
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

/// Runs `(column, width)` of the line made only of box strokes
/// (U+2500..U+257F): the structure, without the text that lives between them.
pub(super) fn stroke_runs(line: &str) -> Vec<(usize, usize)> {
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
pub(super) fn root_value(m: &mut LineBuilder, model: Option<&str>) {
    let text = present_model(model);
    if model.is_some_and(|x| !x.trim().is_empty()) {
        m.data(&text);
    } else {
        m.data_with(&text, Some(Role::Dim));
    }
}

/// Appends session text already abbreviated. The ellipsis is fixed interface
/// text: only what came from the session enters the per-data width calculation.
pub(super) fn abbreviated_data(m: &mut LineBuilder, abbreviated: &str) {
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
pub(in crate::tui) fn sanitize(text: &str) -> String {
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
pub(super) fn top_border(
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

pub(super) fn bottom_border(w: usize, dashed: bool) -> String {
    let dash = if dashed { "┄" } else { "─" };
    format!("╰{}╯", dash.repeat(w.saturating_sub(2)))
}

/// A content line between the two sides of the box: cut and padded
/// with spaces up to `interior` cells.
pub(super) fn box_line(m: LineBuilder, interior: usize, side: &str) -> String {
    finished_box_line(m.up_to(interior), interior, side)
}

/// Like [`box_line`], for a body that has already been cut.
pub(super) fn finished_box_line(body: String, interior: usize, side: &str) -> String {
    let missing = interior.saturating_sub(fixed_width(&body));
    format!("{side}{body}{}{side}", " ".repeat(missing))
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
pub(super) struct Grid {
    pub(super) cols: usize,
    pub(super) rows: usize,
    cells: Vec<Cell>,
}

impl Grid {
    pub(super) fn new(cols: usize, rows: usize) -> Self {
        let mut cells = Vec::new();
        cells.resize_with(cols * rows, || Cell::Empty);
        Self { cols, rows, cells }
    }

    pub(super) fn write_char(&mut self, x: usize, y: usize, c: char) {
        if y < self.rows && x < self.cols {
            self.cells[y * self.cols + x] = Cell::C(c);
        }
    }

    pub(super) fn write(&mut self, x0: usize, y: usize, text: &str) {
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
    pub(super) fn content_width(&self) -> u16 {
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

    pub(super) fn lines(&self) -> Vec<String> {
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
