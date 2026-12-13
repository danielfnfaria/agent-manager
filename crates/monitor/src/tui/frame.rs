//! The `Frame` produced by the layout and the width measure in cells (D4, D5).
//!
//! The frame is pure data: regions with a rectangle and lines of text already
//! positioned, without `ratatui::Frame`. It is what the tests inspect.

use super::graph::GraphInfo;
use super::swarm_art::{PixelCell, SpritePlacement};
use super::theme::Role;
use ratatui::style::Color;
use std::cell::Cell;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rectangle {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rectangle {
    /// Vertical center line. With an even height it is the upper one (`y + (h-1)/2`):
    /// it is the line where the connector's arrow points at the node.
    pub fn vertical_center(&self) -> u16 {
        self.y + self.height.saturating_sub(1) / 2
    }
}

/// Run of text that gets color (and, sometimes, bold) on top of the frame's
/// lines. Coordinates are screen coordinates, in cells. The text stays in the lines: removing
/// the highlights is equivalent to `NO_COLOR` and does not change a letter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlight {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub role: Role,
    pub color: Color,
    pub bold: bool,
}

/// Colored run of **one line**, in cells from the start of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub x: usize,
    pub width: usize,
    pub role: Role,
    /// Optional explicit color override (used by Swarm mode for per-worker RGB accents).
    pub color: Option<Color>,
}

/// The five regions, in the spec's vertical order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Title,
    Legend,
    Graph,
    Log,
    Footer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub region: Region,
    pub area: Rectangle,
    /// At most `area.height` lines, each with at most `area.width` cells.
    pub lines: Vec<String>,
}

/// Background band of a bar (title and status). It is the **only** place where the
/// panel imposes a background: a deliberate exception, so the light labels stand out.
/// Background and foreground are named ANSI colors of the theme (the default inherits the
/// terminal palette); the foreground also replaces `Reset` and any color equal to
/// the background, because `Reset` is the terminal's foreground, dark on a light theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Band {
    pub area: Rectangle,
    pub background: Color,
    pub foreground: Color,
}

/// Optional session name embedded directly into the top (`╭─ <name> ─╮`) stroke
/// of the outer outline when `boxes_only && border_info` is active.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutlineText {
    pub top: Option<String>,
    pub bottom: Option<String>,
}

/// Provider pixel-art logo placed inside the top-left corner of `outline`
/// (just below `╭`) in `boxes_only` mode when it does not collide with any
/// graph element. Kept separate from [`Frame::graph`] so box geometry stays pure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CornerLogo {
    pub x: u16,
    pub y: u16,
    pub lines: Vec<String>,
    pub pixel_cells: Vec<PixelCell>,
    pub sprite_placement: SpritePlacement,
    /// Animated idle indicator (`"z  "`, `"z. "`, `"z.."`) rendered beside the
    /// logo top row when the entire session is idle (`!busy && running == 0`).
    pub idle_z: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u16,
    pub height: u16,
    /// From top to bottom: title, legend, graph, log, footer.
    pub blocks: Vec<Block>,
    /// Background bands of the title and status bars.
    pub bands: Vec<Band>,
    /// What the graph positioner decided (stage, nodes, hidden, highlights).
    pub graph: GraphInfo,
    /// Highlights of the other regions (legend, log, footer); the graph's are
    /// in `graph.highlights`.
    pub highlights: Vec<Highlight>,
    /// Outer outline (rounded corners) around the whole panel, when
    /// the terminal has room; the regions sit inside it. It is stroke only: the text
    /// of the regions does not include it.
    pub outline: Option<Rectangle>,
    /// Optional top/bottom border text embedded into `outline`.
    pub outline_text: OutlineText,
    /// Optional provider pixel-art logo below the top-left `╭` corner in `boxes_only` mode.
    pub corner_logo: Option<CornerLogo>,
    /// Base color of the text and the background (the theme's; `Reset` inherits the terminal).
    pub text: Color,
    pub background: Color,
}

impl Frame {
    /// Moves everything that has a screen coordinate (regions, nodes, arrow, root and
    /// highlights) `dx` columns and `dy` lines.
    pub fn shift(&mut self, dx: u16, dy: u16) {
        let move_by = |r: &mut Rectangle| {
            r.x += dx;
            r.y += dy;
        };
        for b in &mut self.blocks {
            move_by(&mut b.area);
        }
        for f in &mut self.bands {
            move_by(&mut f.area);
        }
        if let Some(r) = self.graph.root.as_mut() {
            move_by(r);
        }
        for n in &mut self.graph.nodes {
            move_by(&mut n.area);
            n.arrow = (n.arrow.0 + dx, n.arrow.1 + dy);
        }
        for d in self
            .graph
            .highlights
            .iter_mut()
            .chain(self.highlights.iter_mut())
        {
            d.x += dx;
            d.y += dy;
        }
        for p in &mut self.graph.pixel_cells {
            p.x += dx;
            p.y += dy;
        }
        for s in &mut self.graph.sprite_placements {
            s.col += dx;
            s.row += dy;
        }
    }

    /// All the frame's highlights, from all regions.
    pub fn all_highlights(&self) -> impl Iterator<Item = &Highlight> {
        self.graph.highlights.iter().chain(self.highlights.iter())
    }

    pub fn block(&self, region: Region) -> Option<&Block> {
        self.blocks.iter().find(|b| b.region == region)
    }

    /// Text of a region, lines separated by `\n` (empty if the region does not exist).
    pub fn text(&self, region: Region) -> String {
        self.block(region)
            .map(|b| b.lines.join("\n"))
            .unwrap_or_default()
    }

    pub fn total_text(&self) -> String {
        self.blocks
            .iter()
            .flat_map(|b| b.lines.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

// ------------------------------------------------------------ width (D5)

thread_local! {
    // Per thread: each test runs on its own and asserts on its own counter.
    static SLOW_PATH: Cell<u64> = const { Cell::new(0) };
}

/// How many strings entered the expensive path (by grapheme) on this thread.
pub fn strings_on_slow_path() -> u64 {
    SLOW_PATH.with(Cell::get)
}

pub fn reset_slow_path_counter() {
    SLOW_PATH.with(|c| c.set(0));
}

/// Width of a grapheme in cells (0, 1 or 2).
///
/// An ASCII grapheme (including `\r\n`, which is a single grapheme) measures one per byte,
/// like the shortcut in [`text_width`]; the rest goes to the `unicode-width` table.
fn grapheme_width(g: &str) -> usize {
    if g.is_ascii() {
        g.len()
    } else {
        g.width().min(2)
    }
}

/// Graphemes of the text with the width of each one in cells.
pub fn graphemes_with_width(text: &str) -> impl Iterator<Item = (&str, usize)> {
    text.graphemes(true).map(|g| (g, grapheme_width(g)))
}

/// Expensive path: sum by grapheme. Reference for the shortcut's property.
pub fn width_by_grapheme(text: &str) -> usize {
    text.graphemes(true).map(grapheme_width).sum()
}

/// Width in cells. `is_ascii()` once per string: ASCII is `len()`;
/// only the rest pays the per-grapheme path.
pub fn width(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        SLOW_PATH.with(|c| c.set(c.get() + 1));
        width_by_grapheme(text)
    }
}

/// Cuts `text` to fit in `max` cells, ending in `…` if it cut.
/// Uses the same measure as [`text_width`].
///
/// Pre-filter: a cell never takes less than one byte (width-2
/// characters have 3 or 4 bytes), so `len() <= max` already guarantees it fits and
/// skips measuring. It holds for the interface's fixed text, which has non-ASCII characters (`·`, `│`, `●`).
pub fn abbreviate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    if text.is_ascii() {
        let mut out = String::with_capacity(max);
        out.push_str(&text[..max - 1]);
        out.push('…');
        return out;
    }
    SLOW_PATH.with(|c| c.set(c.get() + 1));
    if width_by_grapheme(text) <= max {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for g in text.graphemes(true) {
        let l = grapheme_width(g);
        if used + l > max - 1 {
            break;
        }
        used += l;
        out.push_str(g);
    }
    out.push('…');
    out
}

/// Width of fixed interface text (constants, with non-ASCII characters):
/// measured per grapheme **without** entering the counter, which tracks only data
/// coming from the observed session.
pub fn fixed_width(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        width_by_grapheme(text)
    }
}

/// Cuts `text` to `max` cells, grapheme by grapheme, **without** counting.
fn cut_uncounted(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for g in text.graphemes(true) {
        let l = grapheme_width(g);
        if used + l > max {
            break;
        }
        used += l;
        out.push_str(g);
    }
    out
}

/// Style attached to a piece inside [`LineBuilder`].
#[derive(Debug, Clone, Copy)]
struct PiecePaint {
    role: Role,
    color: Option<Color>,
}

#[derive(Debug)]
struct LinePiece {
    text: String,
    width: usize,
    fixed: bool,
    paint: Option<PiecePaint>,
}

/// Builds a line by adding up the width of each piece, separating the interface's
/// fixed text from session data. A line that fits is never re-measured; one
/// that does not fit is cut piece by piece, and only non-ASCII data pays the
/// expensive path (the fixed text, even when non-ASCII, does not count).
#[derive(Debug, Default)]
pub struct LineBuilder {
    pieces: Vec<LinePiece>,
    width: usize,
}

impl LineBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fixed(&mut self, text: &str) -> &mut Self {
        self.fixed_with(text, None)
    }

    pub fn data(&mut self, text: &str) -> &mut Self {
        self.data_with(text, None)
    }

    /// Like [`LineBuilder::fixed`], painting the piece with `role`.
    pub fn fixed_with(&mut self, text: &str, role: Option<Role>) -> &mut Self {
        let l = fixed_width(text);
        self.width += l;
        self.pieces.push(LinePiece {
            text: text.to_owned(),
            width: l,
            fixed: true,
            paint: role.map(|role| PiecePaint { role, color: None }),
        });
        self
    }

    /// Like [`LineBuilder::fixed_with`], painting the piece with an explicit RGB color.
    pub fn fixed_colored(&mut self, text: &str, role: Role, color: Color) -> &mut Self {
        let l = fixed_width(text);
        self.width += l;
        self.pieces.push(LinePiece {
            text: text.to_owned(),
            width: l,
            fixed: true,
            paint: Some(PiecePaint {
                role,
                color: Some(color),
            }),
        });
        self
    }

    /// Like [`LineBuilder::data`], painting the piece with `role`.
    pub fn data_with(&mut self, text: &str, role: Option<Role>) -> &mut Self {
        let l = width(text);
        self.width += l;
        self.pieces.push(LinePiece {
            text: text.to_owned(),
            width: l,
            fixed: false,
            paint: role.map(|role| PiecePaint { role, color: None }),
        });
        self
    }

    /// Like [`LineBuilder::data_with`], painting the piece with an explicit RGB color.
    pub fn data_colored(&mut self, text: &str, role: Role, color: Color) -> &mut Self {
        let l = width(text);
        self.width += l;
        self.pieces.push(LinePiece {
            text: text.to_owned(),
            width: l,
            fixed: false,
            paint: Some(PiecePaint {
                role,
                color: Some(color),
            }),
        });
        self
    }

    pub fn width(&self) -> usize {
        self.width
    }

    /// The line, cut to `max` cells (ending in `…`) only if it went over.
    pub fn up_to(self, max: usize) -> String {
        self.up_to_with_segments(max).0
    }

    /// Like [`LineBuilder::up_to`], also returning the painted segments that
    /// **remain** in the line (a cut piece loses the part that fell outside).
    pub fn up_to_with_segments(self, max: usize) -> (String, Vec<Segment>) {
        let mut segments = Vec::new();
        let mut record = |x: usize, l: usize, paint: Option<PiecePaint>| {
            if let Some(p) = paint.filter(|_| l > 0) {
                segments.push(Segment {
                    x,
                    width: l,
                    role: p.role,
                    color: p.color,
                });
            }
        };
        if self.width <= max {
            let mut x = 0;
            let mut out = String::new();
            for piece in self.pieces {
                record(x, piece.width, piece.paint);
                x += piece.width;
                out.push_str(&piece.text);
            }
            return (out, segments);
        }
        if max == 0 {
            return (String::new(), segments);
        }
        let mut remaining = max - 1;
        let mut x = 0;
        let mut out = String::new();
        for piece in self.pieces {
            if piece.width <= remaining {
                remaining -= piece.width;
                record(x, piece.width, piece.paint);
                x += piece.width;
                out.push_str(&piece.text);
                continue;
            }
            // This piece does not fit whole: cut here and stop.
            // Non-ASCII data pays the expensive path once, as in `abbreviate`. The cut
            // is made directly down to `remaining` cells: going through `abbreviate(.., remaining + 1)`
            // returned the whole piece when it measured exactly `remaining + 1`, and the
            // line overflowed the border by one cell.
            if !piece.fixed && !piece.text.is_ascii() {
                SLOW_PATH.with(|c| c.set(c.get() + 1));
            }
            let cut = cut_uncounted(&piece.text, remaining);
            record(x, fixed_width(&cut), piece.paint);
            out.push_str(&cut);
            break;
        }
        out.push('…');
        (out, segments)
    }
}
