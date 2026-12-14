//! Translation of the [`Frame`] into the `ratatui` buffer (8.5).
//!
//! It only copies: the text of each line goes to its position and the highlights
//! (color and bold) paint the cells already written. No layout decision
//! lives here, and no color is invented: the base is the theme's (`Reset` inherits the
//! terminal) and each highlight carries the color the theme gave its role.

use super::frame::{Frame, graphemes_with_width};
use ratatui::Frame as TerminalFrame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

/// Draws the frame into the buffer, from the top-left corner of `area`.
pub fn draw_into_buffer(buf: &mut Buffer, area: Rect, q: &Frame) {
    draw_into_buffer_with_gfx(buf, area, q, false);
}

/// Draws the frame into the buffer, optionally suppressing half-block pixel
/// sprites and clearing sprite placement cells to spaces when an HD graphics
/// protocol (`Kitty` / `iTerm2`) renders them out-of-band.
pub fn draw_into_buffer_with_gfx(
    buf: &mut Buffer,
    area: Rect,
    q: &Frame,
    suppress_pixel_sprites: bool,
) {
    let base = Style::default().fg(q.text).bg(q.background);
    buf.set_style(area, base);
    if let Some(m) = q.outline {
        draw_outline(buf, area, m, &q.outline_text, base);
    }
    draw_blocks(buf, area, q, base);
    draw_highlights(buf, area, q);
    if let Some(logo) = &q.corner_logo {
        draw_corner_logo_text(buf, area, logo, base);
    }
    if suppress_pixel_sprites {
        clear_sprite_placements(buf, area, q, base);
    } else {
        draw_pixel_cells(buf, area, q);
    }
    if let Some(logo) = &q.corner_logo {
        draw_corner_logo_idle_z(buf, area, logo, q.background);
    }
    draw_bands(buf, area, q);
}

fn draw_blocks(buf: &mut Buffer, area: Rect, q: &Frame, base: Style) {
    for block in &q.blocks {
        for (k, line) in block.lines.iter().enumerate() {
            let y = area.y.saturating_add(block.area.y).saturating_add(k as u16);
            if y >= area.bottom() {
                break;
            }
            let x = area.x.saturating_add(block.area.x);
            // The limit is what remains of the area from `x` on, not the whole width.
            let usable = area.right().saturating_sub(x).min(block.area.width);
            let cut = cut_to_cells(line, usable as usize);
            buf.set_stringn(x, y, cut, usable as usize, base);
        }
    }
}

fn draw_highlights(buf: &mut Buffer, area: Rect, q: &Frame) {
    for d in q.all_highlights() {
        let rectangle = Rect::new(
            area.x.saturating_add(d.x),
            area.y.saturating_add(d.y),
            d.width,
            1,
        )
        .intersection(area);
        let mut style = Style::default().fg(d.color);
        if d.bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        buf.set_style(rectangle, style);
    }
}

fn draw_corner_logo_text(
    buf: &mut Buffer,
    area: Rect,
    logo: &super::frame::CornerLogo,
    base: Style,
) {
    for (k, line) in logo.lines.iter().enumerate() {
        let y = area.y.saturating_add(logo.y).saturating_add(k as u16);
        if y >= area.bottom() {
            break;
        }
        let x = area.x.saturating_add(logo.x);
        let usable = area.right().saturating_sub(x) as usize;
        let cut = cut_to_cells(line, usable);
        buf.set_stringn(x, y, cut, usable, base);
    }
}

fn clear_sprite_placements(buf: &mut Buffer, area: Rect, q: &Frame, base: Style) {
    let extra = q.corner_logo.as_ref().map(|l| &l.sprite_placement);
    for sp in q.graph.sprite_placements.iter().chain(extra) {
        for r in 0..sp.rows {
            let y = area.y.saturating_add(sp.row).saturating_add(r);
            if y >= area.bottom() {
                break;
            }
            for c in 0..sp.cols {
                let x = area.x.saturating_add(sp.col).saturating_add(c);
                if x >= area.right() {
                    break;
                }
                let cell = &mut buf[(x, y)];
                cell.set_char(' ');
                cell.set_style(base);
            }
        }
    }
}

fn draw_pixel_cells(buf: &mut Buffer, area: Rect, q: &Frame) {
    // Half-block pixel-art cells (Antigravity Swarm bee sprites & corner provider logo):
    // explicit fg and optional bg.
    let extra = q
        .corner_logo
        .as_ref()
        .into_iter()
        .flat_map(|l| l.pixel_cells.iter());
    for p in q.graph.pixel_cells.iter().chain(extra) {
        let x = area.x.saturating_add(p.x);
        let y = area.y.saturating_add(p.y);
        if x < area.right() && y < area.bottom() {
            let c = &mut buf[(x, y)];
            c.set_fg(p.fg);
            if let Some(bg) = p.bg {
                c.set_bg(bg);
            }
        }
    }
}

fn draw_corner_logo_idle_z(
    buf: &mut Buffer,
    area: Rect,
    logo: &super::frame::CornerLogo,
    background: ratatui::style::Color,
) {
    let Some(z) = logo.idle_z else {
        return;
    };
    let zx = area
        .x
        .saturating_add(logo.x)
        .saturating_add(super::swarm_art::SPRITE_WIDTH as u16)
        .saturating_add(1);
    let zy = area.y.saturating_add(logo.y);
    if zx < area.right() && zy < area.bottom() {
        let usable = area.right().saturating_sub(zx) as usize;
        let z_style = Style::default()
            .fg(super::swarm_art::SLEEP_MUTED)
            .bg(background);
        buf.set_stringn(zx, zy, cut_to_cells(z, usable), usable, z_style);
    }
}

fn draw_bands(buf: &mut Buffer, area: Rect, q: &Frame) {
    // Bars: band background and, over it, a light foreground in place of `Reset` (or
    // of a color equal to the background), otherwise the text vanishes on a light theme.
    for f in &q.bands {
        let r = Rect::new(
            area.x.saturating_add(f.area.x),
            area.y.saturating_add(f.area.y),
            f.area.width,
            f.area.height,
        )
        .intersection(area);
        for y in r.top()..r.bottom() {
            for x in r.left()..r.right() {
                let c = &mut buf[(x, y)];
                c.set_bg(f.background);
                if c.fg == ratatui::style::Color::Reset || c.fg == f.background {
                    c.set_fg(f.foreground);
                }
            }
        }
    }
}

/// Prefix of `text` that fits in `max` cells, measured per grapheme with the same
/// ruler as the rest of the TUI (not per `char`).
fn cut_to_cells(text: &str, max: usize) -> &str {
    let mut used = 0;
    for (g, l) in graphemes_with_width(text) {
        if used + l > max {
            let end = g.as_ptr() as usize - text.as_ptr() as usize;
            return &text[..end];
        }
        used += l;
    }
    text
}

/// Draws the frame filling the whole `Frame`.
pub fn draw(frame: &mut TerminalFrame, q: &Frame) {
    let area = frame.area();
    draw_into_buffer(frame.buffer_mut(), area, q);
}

/// Draws the frame filling the whole `Frame`, optionally suppressing half-block
/// pixel sprites when HD terminal graphics are active.
pub fn draw_with_gfx(frame: &mut TerminalFrame, q: &Frame, suppress_pixel_sprites: bool) {
    let area = frame.area();
    draw_into_buffer_with_gfx(frame.buffer_mut(), area, q, suppress_pixel_sprites);
}

/// Outer outline: rounded corners and a plain stroke, closed on all four borders.
fn draw_outline(
    buf: &mut Buffer,
    area: Rect,
    m: super::frame::Rectangle,
    text: &super::frame::OutlineText,
    style: Style,
) {
    if m.width < 2 || m.height < 2 {
        return;
    }
    let (x0, y0) = (area.x + m.x, area.y + m.y);
    let (x1, y1) = (x0 + m.width - 1, y0 + m.height - 1);
    let usable = m.width as usize;
    let middle = "─".repeat(usable - 2);
    match &text.top {
        Some(line) => {
            buf.set_stringn(x0, y0, cut_to_cells(line, usable), usable, style);
        }
        None => {
            buf.set_string(x0, y0, format!("╭{middle}╮"), style);
        }
    }
    match &text.bottom {
        Some(line) => {
            buf.set_stringn(x0, y1, cut_to_cells(line, usable), usable, style);
        }
        None => {
            buf.set_string(x0, y1, format!("╰{middle}╯"), style);
        }
    }
    for y in y0 + 1..y1 {
        buf.set_string(x0, y, "│", style);
        buf.set_string(x1, y, "│", style);
    }
}
