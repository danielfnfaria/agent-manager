//! Terminal inline graphics engine (Kitty Graphics Protocol, Kitty-over-tmux
//! Unicode placeholders `U=1`, and iTerm2 OSC 1337) with pure-Rust base64/PNG
//! encoding, env detection, and per-frame diffing.
//!
//! Zero external crate dependencies. Emits nothing when disabled, piped, inside
//! `screen` or `tmux` without passthrough, or on `TERM=dumb`, allowing seamless
//! fallback to Unicode half-block pixel sprites.

use super::swarm_art::{SPRITE_VARIANT_STRIDE, SpriteKey, SpritePlacement, rasterize_sprite_rgba};
use super::terminal::mark_kitty_gfx_active;
use ratatui::style::Color;
use std::collections::{HashMap, HashSet};
use std::io::{self, IsTerminal, Write};
use std::process::Command;
use std::sync::Arc;

/// Kitty Graphics Protocol base image ID offset (`100_000 + ...`).
const KITTY_IMAGE_ID_BASE: u32 = 100_000;
/// Maximum 24-bit image ID encodable as an RGB foreground color for `U=1` placeholders.
const KITTY_TMUX_MAX_IMAGE_ID: u32 = 0x00FF_FFFF;
/// Maximum payload bytes per Kitty graphics escape chunk.
const KITTY_CHUNK_BYTES: usize = 4096;
/// Kitty Graphics Protocol Unicode placeholder character (`U+10EEEE`).
const KITTY_PLACEHOLDER_CHAR: char = '\u{10EEEE}';
/// Kitty Unicode placeholder combining diacritics encoding 0-based row/column indices (`0..8`).
const KITTY_DIACRITICS: [char; 8] = [
    '\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}', '\u{0312}', '\u{033D}', '\u{033E}', '\u{033F}',
];

/// Supported inline terminal graphics protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsProtocol {
    Kitty,
    /// Kitty Graphics Protocol transmitted through `tmux` DCS passthrough (`allow-passthrough`)
    /// and placed in the pane grid via `U=1` Unicode placeholders (`U+10EEEE`).
    KittyTmux,
    ITerm2,
}

/// Detects the active terminal graphics protocol from environment variables and
/// whether `stdout` is an interactive TTY.
pub fn detect_protocol() -> Option<GraphicsProtocol> {
    let is_tty = io::stdout().is_terminal();
    let env_fn = |k: &str| std::env::var(k).ok();
    if let Some(direct) = detect_protocol_with_tmux(is_tty, false, env_fn) {
        return Some(direct);
    }
    if !is_tty || !has_non_empty_env("TMUX") || has_non_empty_env("STY") {
        return None;
    }
    if !is_kitty_outer_terminal(env_fn) && !tmux_client_supports_kitty() {
        return None;
    }
    let passthrough = ensure_tmux_passthrough_enabled();
    if !passthrough {
        return None;
    }
    detect_protocol_with_tmux(is_tty, true, env_fn).or(Some(GraphicsProtocol::KittyTmux))
}

fn has_non_empty_env(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .is_some_and(|s| !s.trim().is_empty())
}

fn is_kitty_outer_terminal<F>(mut env: F) -> bool
where
    F: FnMut(&str) -> Option<String>,
{
    let non_empty = |v: Option<String>| v.is_some_and(|s| !s.trim().is_empty());
    let term = env("TERM").unwrap_or_default().trim().to_ascii_lowercase();
    let term_program = env("TERM_PROGRAM")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    non_empty(env("KITTY_WINDOW_ID"))
        || non_empty(env("GHOSTTY_RESOURCES_DIR"))
        || non_empty(env("WEZTERM_EXECUTABLE"))
        || non_empty(env("WEZTERM_PANE"))
        || non_empty(env("KONSOLE_VERSION"))
        || term.contains("kitty")
        || term.contains("ghostty")
        || matches!(term_program.as_str(), "ghostty" | "wezterm" | "kitty")
}

fn tmux_client_supports_kitty() -> bool {
    let Ok(out) = Command::new("tmux")
        .args([
            "display-message",
            "-p",
            "#{client_termname} #{client_termtype}",
        ])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
    text.contains("ghostty") || text.contains("kitty") || text.contains("wezterm")
}

fn tmux_option_is_passthrough_on(args: &[&str]) -> bool {
    let Ok(out) = Command::new("tmux").args(args).output() else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let val = String::from_utf8_lossy(&out.stdout)
        .trim()
        .to_ascii_lowercase();
    matches!(val.as_str(), "on" | "all")
}

/// Enables pane-scoped `allow-passthrough on` for the current `$TMUX_PANE` (never mutating
/// global tmux settings) and verifies that passthrough is active for this pane.
fn ensure_tmux_passthrough_enabled() -> bool {
    let pane = std::env::var("TMUX_PANE")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if let Some(ref pane_id) = pane {
        let _ = Command::new("tmux")
            .args(["set-option", "-p", "-t", pane_id, "allow-passthrough", "on"])
            .output();
        if tmux_option_is_passthrough_on(&[
            "show-option",
            "-pv",
            "-t",
            pane_id,
            "allow-passthrough",
        ]) {
            return true;
        }
    }
    tmux_option_is_passthrough_on(&["show-option", "-wv", "allow-passthrough"])
        || tmux_option_is_passthrough_on(&["show-option", "-gv", "allow-passthrough"])
}

/// Pure environment-based protocol detector (testable without mutating process env).
/// Assumes `tmux` passthrough is disabled unless checked via [`detect_protocol_with_tmux`].
pub fn detect_protocol_with<F>(is_tty: bool, env: F) -> Option<GraphicsProtocol>
where
    F: FnMut(&str) -> Option<String>,
{
    detect_protocol_with_tmux(is_tty, false, env)
}

/// Pure environment-based protocol detector with explicit `tmux_passthrough` availability.
pub fn detect_protocol_with_tmux<F>(
    is_tty: bool,
    tmux_passthrough: bool,
    mut env: F,
) -> Option<GraphicsProtocol>
where
    F: FnMut(&str) -> Option<String>,
{
    if !is_tty {
        return None;
    }

    if let Some(no_gfx) = env("AGENT_MONITOR_NO_GRAPHICS") {
        let v = no_gfx.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "1" | "true" | "yes" | "on") {
            return None;
        }
    }

    let term = env("TERM").unwrap_or_default().trim().to_ascii_lowercase();
    if term == "dumb" {
        return None;
    }

    let non_empty = |v: Option<String>| v.is_some_and(|s| !s.trim().is_empty());
    let in_tmux = non_empty(env("TMUX"));
    let in_screen = non_empty(env("STY"));

    if let Some(override_proto) = env("AGENT_MONITOR_GRAPHICS") {
        match override_proto.trim().to_ascii_lowercase().as_str() {
            "kitty" => {
                return Some(if in_tmux && tmux_passthrough {
                    GraphicsProtocol::KittyTmux
                } else {
                    GraphicsProtocol::Kitty
                });
            }
            "kitty-tmux" => return Some(GraphicsProtocol::KittyTmux),
            "iterm2" | "iterm" => return Some(GraphicsProtocol::ITerm2),
            "" => {}
            // Explicit disable ("none", "halfblock", "off", "0", "false") or unknown value.
            _ => return None,
        }
    }

    if in_screen {
        return None;
    }

    let term_program = env("TERM_PROGRAM")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();

    let kitty_capable = non_empty(env("KITTY_WINDOW_ID"))
        || non_empty(env("GHOSTTY_RESOURCES_DIR"))
        || non_empty(env("WEZTERM_EXECUTABLE"))
        || non_empty(env("WEZTERM_PANE"))
        || non_empty(env("KONSOLE_VERSION"))
        || term.contains("kitty")
        || term.contains("ghostty")
        || matches!(term_program.as_str(), "ghostty" | "wezterm" | "kitty");

    if in_tmux {
        return (tmux_passthrough && kitty_capable).then_some(GraphicsProtocol::KittyTmux);
    }

    if kitty_capable {
        return Some(GraphicsProtocol::Kitty);
    }

    if term_program == "iterm.app" {
        return Some(GraphicsProtocol::ITerm2);
    }

    None
}

// ---------------------------------------------------------------------------
// Pure-Rust Base64, CRC32, Adler32, and minimal RGBA -> PNG encoder
// ---------------------------------------------------------------------------

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard RFC 4648 base64 encoder with `=` padding.
pub fn encode_base64(input: &[u8]) -> String {
    let out_len = input.len().div_ceil(3) * 4;
    let mut out = String::with_capacity(out_len);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(BASE64_TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

const fn make_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            c = if (c & 1) != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

const CRC32_TABLE: [u32; 256] = make_crc32_table();

/// IEEE 802.3 CRC32 used by PNG chunks.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        let idx = ((crc ^ u32::from(b)) & 0xFF) as usize;
        crc = CRC32_TABLE[idx] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Adler-32 checksum used by zlib streams inside PNG `IDAT` chunks.
pub fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % MOD_ADLER;
        s2 = (s2 + s1) % MOD_ADLER;
    }
    (s2 << 16) | s1
}

fn write_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let payload = &data[..len as usize];
    out.extend_from_slice(&len.to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(payload);
    let checksum = crc32(&out[crc_start..]);
    out.extend_from_slice(&checksum.to_be_bytes());
}

/// Encodes an RGBA8888 buffer into a valid uncompressed RGBA PNG (`color_type=6`).
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row_bytes = (width as usize) * 4;
    assert_eq!(
        rgba.len(),
        row_bytes * (height as usize),
        "RGBA buffer length must match width * height * 4"
    );

    let raw_len = (row_bytes + 1) * (height as usize);
    let mut raw = Vec::with_capacity(raw_len);
    for row in rgba.chunks_exact(row_bytes) {
        raw.push(0); // Filter type 0 (None)
        raw.extend_from_slice(row);
    }

    // Zlib stream with stored (uncompressed) DEFLATE blocks.
    let block_count = raw.len().max(1).div_ceil(u16::MAX as usize);
    let mut zlib = Vec::with_capacity(2 + raw.len() + block_count * 5 + 4);
    zlib.push(0x78); // CM=8 (DEFLATE), CINFO=7 (32K window)
    zlib.push(0x01); // FCHECK valid for 0x7801 (0x7801 % 31 == 0), FLEVEL=0
    if raw.is_empty() {
        zlib.push(0x01);
        zlib.extend_from_slice(&0u16.to_le_bytes());
        zlib.extend_from_slice(&(!0u16).to_le_bytes());
    } else {
        let mut offset = 0;
        while offset < raw.len() {
            let chunk_len = (raw.len() - offset).min(u16::MAX as usize);
            let is_last = offset + chunk_len == raw.len();
            zlib.push(u8::from(is_last));
            let len16 = chunk_len as u16;
            zlib.extend_from_slice(&len16.to_le_bytes());
            zlib.extend_from_slice(&(!len16).to_le_bytes());
            zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
            offset += chunk_len;
        }
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(8 + 25 + 12 + zlib.len() + 12);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // Bit depth
    ihdr[9] = 6; // Color type: RGBA
    ihdr[10] = 0; // Compression: deflate
    ihdr[11] = 0; // Filter: adaptive
    ihdr[12] = 0; // Interlace: none
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

// ---------------------------------------------------------------------------
// Deterministic Kitty IDs & GfxSession state machine
// ---------------------------------------------------------------------------

/// Deterministic Kitty Graphics Protocol image ID (`>= 100_000`) for a sprite key.
pub const fn kitty_image_id(key: SpriteKey) -> u32 {
    KITTY_IMAGE_ID_BASE
        + key.palette.slot_index() * SPRITE_VARIANT_STRIDE
        + key.variant.slot_index()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveKitty {
    placement: SpritePlacement,
    image_id: u32,
}

#[derive(Debug, Clone)]
struct CachedKitty {
    width: u32,
    height: u32,
    b64: String,
}

#[derive(Debug, Clone)]
struct CachedPng {
    raw: Vec<u8>,
    b64: String,
}

/// Stateful inline terminal graphics session that diffs per-frame sprite
/// placements against what is currently displayed on screen.
pub struct GfxSession<W: Write> {
    writer: W,
    protocol: Option<GraphicsProtocol>,
    last_viewport: Option<(u16, u16)>,
    last_style: Option<(Color, Color)>,
    kitty_b64_cache: HashMap<SpriteKey, Arc<CachedKitty>>,
    active_kitty: Vec<ActiveKitty>,
    next_image_id: u32,
    tmux_uploaded: HashMap<(SpriteKey, u16, u16), u32>,
    active_tmux: Vec<SpritePlacement>,
    png_cache: HashMap<SpriteKey, CachedPng>,
    active_iterm: Vec<SpritePlacement>,
    kitty_emitted: bool,
}

/// Derives a collision-resistant 24-bit base image ID block for a process PID
/// (`0x001000..=0xFFE000`, 4096 distinct IDs per PID) so simultaneous `agent-manager`
/// tmux panes inside the same outer Ghostty/Kitty window never overwrite each other's images.
const fn tmux_pid_image_id_base(pid: u32) -> u32 {
    ((pid % 4094) + 1) << 12
}

impl<W: Write> GfxSession<W> {
    /// Detects the active graphics protocol from the environment for `writer`.
    pub fn detect(writer: W) -> Self {
        let protocol = detect_protocol();
        let mut session = Self::with_protocol(writer, protocol);
        if protocol == Some(GraphicsProtocol::KittyTmux) {
            session.next_image_id = tmux_pid_image_id_base(std::process::id());
        }
        session
    }

    /// Creates a graphics session pinned to a specific protocol (useful in tests).
    pub fn with_protocol(writer: W, protocol: Option<GraphicsProtocol>) -> Self {
        Self {
            writer,
            protocol,
            last_viewport: None,
            last_style: None,
            kitty_b64_cache: HashMap::new(),
            active_kitty: Vec::new(),
            next_image_id: KITTY_IMAGE_ID_BASE,
            tmux_uploaded: HashMap::new(),
            active_tmux: Vec::new(),
            png_cache: HashMap::new(),
            active_iterm: Vec::new(),
            kitty_emitted: false,
        }
    }

    /// Returns `true` when an inline terminal graphics protocol is active.
    pub fn is_active(&self) -> bool {
        self.protocol.is_some()
    }

    /// Returns the detected protocol, if any.
    pub fn protocol(&self) -> Option<GraphicsProtocol> {
        self.protocol
    }

    /// Borrowed access to the underlying writer (useful in tests).
    pub fn writer(&self) -> &W {
        &self.writer
    }

    fn alloc_image_id(&mut self) -> u32 {
        let id = self.next_image_id;
        self.next_image_id = if self.next_image_id == u32::MAX {
            KITTY_IMAGE_ID_BASE
        } else {
            self.next_image_id + 1
        };
        id
    }

    fn alloc_tmux_image_id(&mut self) -> u32 {
        let id = self.next_image_id.clamp(1, KITTY_TMUX_MAX_IMAGE_ID);
        self.next_image_id = if id >= KITTY_TMUX_MAX_IMAGE_ID {
            1
        } else {
            id + 1
        };
        id
    }

    /// Synchronizes displayed sprites with `placements` for `viewport`.
    ///
    /// Emits zero bytes when `viewport` and `placements` are unchanged.
    pub fn sync(&mut self, viewport: (u16, u16), placements: &[SpritePlacement]) -> io::Result<()> {
        self.sync_with_style(viewport, None, placements)
    }

    /// Synchronizes displayed sprites with `placements` for `viewport` and `style_key`.
    ///
    /// Emits zero bytes when `viewport`, `style_key`, and `placements` are unchanged.
    /// A change in `style_key` (e.g. theme or `/color` change) triggers a clean re-draw
    /// so sprites are re-placed over cells repainted by `ratatui`.
    pub fn sync_with_style(
        &mut self,
        viewport: (u16, u16),
        style_key: Option<(Color, Color)>,
        placements: &[SpritePlacement],
    ) -> io::Result<()> {
        match self.protocol {
            None => Ok(()),
            Some(GraphicsProtocol::Kitty) => self.sync_kitty(viewport, style_key, placements),
            Some(GraphicsProtocol::KittyTmux) => {
                self.sync_kitty_tmux(viewport, style_key, placements)
            }
            Some(GraphicsProtocol::ITerm2) => self.sync_iterm(viewport, style_key, placements),
        }
    }

    /// Removes all displayed sprites and frees uploaded graphics state before exiting.
    pub fn clear_all(&mut self) -> io::Result<()> {
        match self.protocol {
            None => Ok(()),
            Some(GraphicsProtocol::Kitty) => {
                if self.kitty_emitted || !self.active_kitty.is_empty() {
                    let mut buf = Vec::with_capacity(64);
                    begin_sync_frame(&mut buf);
                    buf.extend_from_slice(b"\x1b_Ga=d,d=A,q=2\x1b\\");
                    end_sync_frame(&mut buf);
                    self.writer.write_all(&buf)?;
                    self.writer.flush()?;
                }
                self.active_kitty.clear();
                self.last_viewport = None;
                self.last_style = None;
                self.kitty_emitted = false;
                super::terminal::clear_kitty_gfx_active();
                Ok(())
            }
            Some(GraphicsProtocol::KittyTmux) => self.clear_kitty_tmux(),
            Some(GraphicsProtocol::ITerm2) => {
                if !self.active_iterm.is_empty() {
                    let mut buf = Vec::with_capacity(128);
                    begin_sync_frame(&mut buf);
                    for old in &self.active_iterm {
                        clear_cells_with_spaces(&mut buf, old.col, old.row, old.cols, old.rows);
                    }
                    end_sync_frame(&mut buf);
                    self.writer.write_all(&buf)?;
                    self.writer.flush()?;
                }
                self.active_iterm.clear();
                self.last_viewport = None;
                self.last_style = None;
                Ok(())
            }
        }
    }

    fn clear_kitty_tmux(&mut self) -> io::Result<()> {
        if !self.active_tmux.is_empty() || !self.tmux_uploaded.is_empty() {
            let mut buf = Vec::with_capacity(256);
            begin_sync_frame(&mut buf);
            for old in &self.active_tmux {
                clear_cells_with_spaces(&mut buf, old.col, old.row, old.cols, old.rows);
            }
            let mut ids: Vec<u32> = self.tmux_uploaded.values().copied().collect();
            ids.sort_unstable();
            for id in ids {
                write!(
                    buf,
                    "\x1bPtmux;\x1b\x1b_Ga=d,d=I,i={id},q=2\x1b\x1b\\\x1b\\"
                )?;
            }
            end_sync_frame(&mut buf);
            self.writer.write_all(&buf)?;
            self.writer.flush()?;
        }
        self.active_tmux.clear();
        self.tmux_uploaded.clear();
        self.last_viewport = None;
        self.last_style = None;
        Ok(())
    }

    fn sync_kitty_tmux(
        &mut self,
        viewport: (u16, u16),
        style_key: Option<(Color, Color)>,
        placements: &[SpritePlacement],
    ) -> io::Result<()> {
        let full_redraw = self.last_viewport != Some(viewport) || self.last_style != style_key;
        if !full_redraw && self.active_tmux == placements {
            return Ok(());
        }

        let mut buf = Vec::with_capacity(1024);
        begin_sync_frame(&mut buf);

        clear_vacated_cells(&mut buf, &self.active_tmux, placements, full_redraw)?;

        let to_draw: Vec<SpritePlacement> = if full_redraw {
            placements.to_vec()
        } else {
            placements
                .iter()
                .copied()
                .filter(|p| !self.active_tmux.contains(p))
                .collect()
        };

        for p in to_draw {
            let id = self.ensure_tmux_sprite_uploaded(&mut buf, p)?;
            write_kitty_unicode_placeholder(&mut buf, id, p)?;
        }

        end_sync_frame(&mut buf);
        self.writer.write_all(&buf)?;
        self.writer.flush()?;

        self.last_viewport = Some(viewport);
        self.last_style = style_key;
        self.active_tmux = placements.to_vec();
        Ok(())
    }

    fn ensure_tmux_sprite_uploaded(
        &mut self,
        buf: &mut Vec<u8>,
        p: SpritePlacement,
    ) -> io::Result<u32> {
        let cache_key = (p.sprite, p.cols, p.rows);
        if let Some(&existing_id) = self.tmux_uploaded.get(&cache_key) {
            return Ok(existing_id);
        }
        let id = self.alloc_tmux_image_id();
        let cached = Arc::clone(self.kitty_b64_cache.entry(p.sprite).or_insert_with(|| {
            let sprite = rasterize_sprite_rgba(p.sprite);
            let b64 = encode_base64(&sprite.rgba);
            Arc::new(CachedKitty {
                width: sprite.width,
                height: sprite.height,
                b64,
            })
        }));
        write_kitty_tmux_virtual_transmit(buf, id, p, cached.width, cached.height, &cached.b64)?;
        self.tmux_uploaded.insert(cache_key, id);
        Ok(id)
    }

    fn sync_kitty(
        &mut self,
        viewport: (u16, u16),
        style_key: Option<(Color, Color)>,
        placements: &[SpritePlacement],
    ) -> io::Result<()> {
        let resized = self.last_viewport != Some(viewport);
        let style_changed = self.last_style != style_key;
        let full_redraw = resized || style_changed;
        if !full_redraw
            && self.active_kitty.len() == placements.len()
            && self
                .active_kitty
                .iter()
                .zip(placements)
                .all(|(a, p)| a.placement == *p)
        {
            return Ok(());
        }

        let mut buf = Vec::with_capacity(1024);
        begin_sync_frame(&mut buf);

        let mut next_active = Vec::with_capacity(placements.len());
        let mut to_place: Vec<ActiveKitty> = Vec::new();

        if full_redraw {
            for old in self.active_kitty.drain(..) {
                write!(buf, "\x1b_Ga=d,d=I,i={},q=2\x1b\\", old.image_id)?;
            }
            for &p in placements {
                let entry = ActiveKitty {
                    placement: p,
                    image_id: self.alloc_image_id(),
                };
                next_active.push(entry);
                to_place.push(entry);
            }
        } else {
            // Retain unchanged placements in place; delete removed/changed placements with
            // uppercase d=I on their unique image_id so other placements are unaffected.
            let mut reused = vec![false; self.active_kitty.len()];
            for &p in placements {
                if let Some(pos) = self
                    .active_kitty
                    .iter()
                    .enumerate()
                    .position(|(idx, a)| !reused[idx] && a.placement == p)
                {
                    reused[pos] = true;
                    next_active.push(self.active_kitty[pos]);
                } else {
                    let entry = ActiveKitty {
                        placement: p,
                        image_id: self.alloc_image_id(),
                    };
                    next_active.push(entry);
                    to_place.push(entry);
                }
            }
            for (idx, old) in self.active_kitty.iter().enumerate() {
                if !reused[idx] {
                    write!(buf, "\x1b_Ga=d,d=I,i={},q=2\x1b\\", old.image_id)?;
                }
            }
        }

        for entry in &to_place {
            let p = entry.placement;
            let cached = Arc::clone(self.kitty_b64_cache.entry(p.sprite).or_insert_with(|| {
                let sprite = rasterize_sprite_rgba(p.sprite);
                let b64 = encode_base64(&sprite.rgba);
                Arc::new(CachedKitty {
                    width: sprite.width,
                    height: sprite.height,
                    b64,
                })
            }));
            write_kitty_transmit_and_place(
                &mut buf,
                entry.image_id,
                p,
                cached.width,
                cached.height,
                &cached.b64,
            )?;
        }

        end_sync_frame(&mut buf);
        self.writer.write_all(&buf)?;
        self.writer.flush()?;

        self.last_viewport = Some(viewport);
        self.last_style = style_key;
        self.active_kitty = next_active;
        if !self.kitty_emitted && !self.active_kitty.is_empty() {
            self.kitty_emitted = true;
            mark_kitty_gfx_active();
        }
        Ok(())
    }

    fn sync_iterm(
        &mut self,
        viewport: (u16, u16),
        style_key: Option<(Color, Color)>,
        placements: &[SpritePlacement],
    ) -> io::Result<()> {
        let resized = self.last_viewport != Some(viewport);
        let style_changed = self.last_style != style_key;
        let full_redraw = resized || style_changed;
        if !full_redraw
            && self.active_iterm.len() == placements.len()
            && self.active_iterm == placements
        {
            return Ok(());
        }

        let mut buf = Vec::with_capacity(1024);
        begin_sync_frame(&mut buf);

        // Collect cells currently occupied by new placements so we only clear truly vacated cells.
        let mut occupied_cells: HashSet<(u16, u16)> = HashSet::new();
        for p in placements {
            for r in 0..p.rows {
                for c in 0..p.cols {
                    occupied_cells.insert((p.col + c, p.row + r));
                }
            }
        }

        for old in &self.active_iterm {
            for r in 0..old.rows {
                for c in 0..old.cols {
                    let cell = (old.col + c, old.row + r);
                    if full_redraw || !occupied_cells.contains(&cell) {
                        write!(buf, "\x1b[{};{}H ", cell.1 + 1, cell.0 + 1)?;
                    }
                }
            }
        }

        let to_draw: Vec<SpritePlacement> = if full_redraw {
            placements.to_vec()
        } else {
            placements
                .iter()
                .copied()
                .filter(|p| !self.active_iterm.contains(p))
                .collect()
        };

        for p in to_draw {
            let cached = self.png_cache.entry(p.sprite).or_insert_with(|| {
                let sprite = rasterize_sprite_rgba(p.sprite);
                let raw = encode_rgba_png(sprite.width, sprite.height, &sprite.rgba);
                let b64 = encode_base64(&raw);
                CachedPng { raw, b64 }
            });
            write!(
                buf,
                "\x1b[{};{}H\x1b]1337;File=inline=1;width={};height={};preserveAspectRatio=1;size={}:{}\x07",
                p.row + 1,
                p.col + 1,
                p.cols,
                p.rows,
                cached.raw.len(),
                cached.b64
            )?;
        }

        end_sync_frame(&mut buf);
        self.writer.write_all(&buf)?;
        self.writer.flush()?;

        self.last_viewport = Some(viewport);
        self.last_style = style_key;
        self.active_iterm = placements.to_vec();
        Ok(())
    }
}

fn begin_sync_frame(buf: &mut Vec<u8>) {
    // Save cursor (DECSC) + begin synchronized update.
    buf.extend_from_slice(b"\x1b7\x1b[?2026h");
}

fn end_sync_frame(buf: &mut Vec<u8>) {
    // End synchronized update + restore cursor (DECRC).
    buf.extend_from_slice(b"\x1b[?2026l\x1b8");
}

fn clear_cells_with_spaces(buf: &mut Vec<u8>, col: u16, row: u16, cols: u16, rows: u16) {
    let spaces = " ".repeat(cols as usize);
    for r in 0..rows {
        let _ = write!(buf, "\x1b[{};{}H{}", row + 1 + r, col + 1, spaces);
    }
}

fn clear_vacated_cells(
    buf: &mut Vec<u8>,
    active: &[SpritePlacement],
    next: &[SpritePlacement],
    full_redraw: bool,
) -> io::Result<()> {
    let mut occupied_cells: HashSet<(u16, u16)> = HashSet::new();
    for p in next {
        for r in 0..p.rows {
            for c in 0..p.cols {
                occupied_cells.insert((p.col + c, p.row + r));
            }
        }
    }
    for old in active {
        for r in 0..old.rows {
            for c in 0..old.cols {
                let cell = (old.col + c, old.row + r);
                if full_redraw || !occupied_cells.contains(&cell) {
                    write!(buf, "\x1b[{};{}H ", cell.1 + 1, cell.0 + 1)?;
                }
            }
        }
    }
    Ok(())
}

fn write_kitty_tmux_virtual_transmit(
    buf: &mut Vec<u8>,
    image_id: u32,
    p: SpritePlacement,
    width: u32,
    height: u32,
    b64: &str,
) -> io::Result<()> {
    let bytes = b64.as_bytes();
    let total_chunks = bytes.len().max(1).div_ceil(KITTY_CHUNK_BYTES);
    for (idx, chunk) in bytes.chunks(KITTY_CHUNK_BYTES).enumerate() {
        let is_first = idx == 0;
        let is_last = idx + 1 == total_chunks;
        let more = u8::from(!is_last);
        if is_first && is_last {
            write!(
                buf,
                "\x1bPtmux;\x1b\x1b_Ga=T,U=1,f=32,s={width},v={height},i={image_id},c={},r={},q=2;",
                p.cols, p.rows
            )?;
        } else if is_first {
            write!(
                buf,
                "\x1bPtmux;\x1b\x1b_Ga=T,U=1,f=32,s={width},v={height},i={image_id},c={},r={},q=2,m={more};",
                p.cols, p.rows
            )?;
        } else {
            write!(buf, "\x1bPtmux;\x1b\x1b_Gm={more};")?;
        }
        buf.extend_from_slice(chunk);
        buf.extend_from_slice(b"\x1b\x1b\\\x1b\\");
    }
    Ok(())
}

fn write_kitty_unicode_placeholder(
    buf: &mut Vec<u8>,
    image_id: u32,
    p: SpritePlacement,
) -> io::Result<()> {
    let r = (image_id >> 16) & 0xFF;
    let g = (image_id >> 8) & 0xFF;
    let b = image_id & 0xFF;
    for row_idx in 0..p.rows {
        let Some(&row_diac) = KITTY_DIACRITICS.get(row_idx as usize) else {
            break;
        };
        write!(
            buf,
            "\x1b[{};{}H\x1b[38;2;{r};{g};{b}m",
            p.row + 1 + row_idx,
            p.col + 1
        )?;
        for col_idx in 0..p.cols {
            let Some(&col_diac) = KITTY_DIACRITICS.get(col_idx as usize) else {
                break;
            };
            write!(buf, "{KITTY_PLACEHOLDER_CHAR}{row_diac}{col_diac}")?;
        }
        buf.extend_from_slice(b"\x1b[39m");
    }
    Ok(())
}

fn write_kitty_transmit_and_place(
    buf: &mut Vec<u8>,
    image_id: u32,
    p: SpritePlacement,
    width: u32,
    height: u32,
    b64: &str,
) -> io::Result<()> {
    write!(buf, "\x1b[{};{}H", p.row + 1, p.col + 1)?;
    let bytes = b64.as_bytes();
    let total_chunks = bytes.len().max(1).div_ceil(KITTY_CHUNK_BYTES);
    for (idx, chunk) in bytes.chunks(KITTY_CHUNK_BYTES).enumerate() {
        let is_first = idx == 0;
        let is_last = idx + 1 == total_chunks;
        let more = u8::from(!is_last);
        if is_first && is_last {
            write!(
                buf,
                "\x1b_Ga=T,f=32,s={width},v={height},i={image_id},c={},r={},C=1,q=2;",
                p.cols, p.rows
            )?;
        } else if is_first {
            write!(
                buf,
                "\x1b_Ga=T,f=32,s={width},v={height},i={image_id},c={},r={},C=1,q=2,m={more};",
                p.cols, p.rows
            )?;
        } else {
            write!(buf, "\x1b_Gm={more};")?;
        }
        buf.extend_from_slice(chunk);
        buf.extend_from_slice(b"\x1b\\");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::swarm_art::{PaletteKey, PaletteTone, SpriteVariant};
    use std::collections::HashMap;

    fn env_from(pairs: &[(&str, &str)]) -> impl FnMut(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k| map.get(k).cloned()
    }

    fn sample_placement(col: u16, row: u16, variant: SpriteVariant) -> SpritePlacement {
        SpritePlacement {
            col,
            row,
            cols: if variant.is_mini() { 2 } else { 5 },
            rows: if variant.is_mini() { 1 } else { 2 },
            sprite: SpriteKey {
                variant,
                palette: PaletteKey::Queen,
            },
        }
    }

    #[test]
    fn env_detection_guards_and_protocols() {
        // Non-TTY always disabled.
        assert_eq!(
            detect_protocol_with(false, env_from(&[("KITTY_WINDOW_ID", "1")])),
            None
        );
        // TERM=dumb disabled even when GHOSTTY_RESOURCES_DIR is inherited.
        assert_eq!(
            detect_protocol_with(
                true,
                env_from(&[
                    ("GHOSTTY_RESOURCES_DIR", "/Applications/Ghostty.app"),
                    ("TERM", "dumb"),
                ]),
            ),
            None
        );
        // AGENT_MONITOR_NO_GRAPHICS=1 disables.
        assert_eq!(
            detect_protocol_with(
                true,
                env_from(&[("KITTY_WINDOW_ID", "1"), ("AGENT_MONITOR_NO_GRAPHICS", "1"),]),
            ),
            None
        );
        // AGENT_MONITOR_GRAPHICS=none|halfblock disables.
        assert_eq!(
            detect_protocol_with(
                true,
                env_from(&[
                    ("KITTY_WINDOW_ID", "1"),
                    ("AGENT_MONITOR_GRAPHICS", "halfblock"),
                ]),
            ),
            None
        );
        // TMUX/STY disables auto-detection.
        assert_eq!(
            detect_protocol_with(
                true,
                env_from(&[("KITTY_WINDOW_ID", "1"), ("TMUX", "/tmp/tmux-1000/default")]),
            ),
            None
        );
        assert_eq!(
            detect_protocol_with(
                true,
                env_from(&[("TERM_PROGRAM", "iTerm.app"), ("STY", "1234.pts-0")]),
            ),
            None
        );
        // Kitty family auto-detection.
        assert_eq!(
            detect_protocol_with(true, env_from(&[("KITTY_WINDOW_ID", "42")])),
            Some(GraphicsProtocol::Kitty)
        );
        assert_eq!(
            detect_protocol_with(
                true,
                env_from(&[
                    ("GHOSTTY_RESOURCES_DIR", "/ghostty"),
                    ("TERM", "xterm-ghostty")
                ]),
            ),
            Some(GraphicsProtocol::Kitty)
        );
        assert_eq!(
            detect_protocol_with(true, env_from(&[("WEZTERM_PANE", "0")])),
            Some(GraphicsProtocol::Kitty)
        );
        assert_eq!(
            detect_protocol_with(true, env_from(&[("KONSOLE_VERSION", "240200")])),
            Some(GraphicsProtocol::Kitty)
        );
        // iTerm2 auto-detection; vscode not auto-enabled unless explicitly requested.
        assert_eq!(
            detect_protocol_with(true, env_from(&[("TERM_PROGRAM", "iTerm.app")])),
            Some(GraphicsProtocol::ITerm2)
        );
        assert_eq!(
            detect_protocol_with(true, env_from(&[("TERM_PROGRAM", "vscode")])),
            None
        );
        assert_eq!(
            detect_protocol_with(
                true,
                env_from(&[
                    ("TERM_PROGRAM", "vscode"),
                    ("AGENT_MONITOR_GRAPHICS", "iterm2"),
                ]),
            ),
            Some(GraphicsProtocol::ITerm2)
        );
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn png_encoder_produces_valid_signature_ihdr_idat_iend_with_valid_crcs() {
        let sprite = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::QueenWaiting,
            palette: PaletteKey::Queen,
        });
        let png = encode_rgba_png(sprite.width, sprite.height, &sprite.rgba);
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");

        let mut offset = 8;
        let mut tags = Vec::new();
        while offset < png.len() {
            let len = u32::from_be_bytes(png[offset..offset + 4].try_into().unwrap()) as usize;
            let tag = &png[offset + 4..offset + 8];
            let data = &png[offset + 8..offset + 8 + len];
            let expected_crc =
                u32::from_be_bytes(png[offset + 8 + len..offset + 12 + len].try_into().unwrap());
            let actual_crc = crc32(&png[offset + 4..offset + 8 + len]);
            assert_eq!(actual_crc, expected_crc, "bad CRC on {:?}", tag);
            if tag == b"IHDR" {
                assert_eq!(len, 13);
                assert_eq!(u32::from_be_bytes(data[0..4].try_into().unwrap()), 80);
                assert_eq!(u32::from_be_bytes(data[4..8].try_into().unwrap()), 64);
                assert_eq!(data[8], 8);
                assert_eq!(data[9], 6);
            }
            tags.push(tag.to_vec());
            offset += 12 + len;
        }
        assert_eq!(
            tags,
            vec![b"IHDR".to_vec(), b"IDAT".to_vec(), b"IEND".to_vec()]
        );
    }

    #[test]
    fn kitty_transmits_atomically_skips_unchanged_diffs_and_clears() {
        let mut gfx = GfxSession::with_protocol(Vec::<u8>::new(), Some(GraphicsProtocol::Kitty));
        let p_wait = sample_placement(4, 5, SpriteVariant::QueenWaiting);
        let worker_p = SpritePlacement {
            col: 42,
            row: 5,
            cols: 5,
            rows: 2,
            sprite: SpriteKey {
                variant: SpriteVariant::WorkerWorking0,
                palette: PaletteKey::Worker {
                    index: 1,
                    tone: PaletteTone::Vibrant,
                },
            },
        };

        // Frame 1: transmits+places both sprites atomically (a=T) inside ESC 7 + ?2026h ... ?2026l + ESC 8.
        gfx.sync((100, 30), &[p_wait, worker_p]).unwrap();
        let out1 = String::from_utf8(gfx.writer().clone()).unwrap();
        assert!(out1.starts_with("\x1b7\x1b[?2026h"));
        assert!(out1.ends_with("\x1b[?2026l\x1b8"));
        assert_eq!(out1.matches("a=T,f=32,s=80,v=64").count(), 2);
        assert!(!out1.contains("a=p,"));
        assert!(out1.contains("\x1b[6;5H\x1b_Ga=T,f=32,s=80,v=64,i=100000,c=5,r=2,C=1,q=2,m=1;"));
        assert!(out1.contains("\x1b[6;43H\x1b_Ga=T,f=32,s=80,v=64,i=100001,c=5,r=2,C=1,q=2,m=1;"));

        // Frame 2: identical viewport & placements -> 0 bytes emitted.
        let len_after_f1 = gfx.writer().len();
        gfx.sync((100, 30), &[p_wait, worker_p]).unwrap();
        assert_eq!(gfx.writer().len(), len_after_f1);

        // Frame 3: waiting -> working transition -> deletes queen's old unique ID (100000) with d=I
        // and transmits QueenWorking0 atomically with a=T and a new unique ID (100002), leaving worker untouched.
        let p_work = sample_placement(4, 5, SpriteVariant::QueenWorking0);
        gfx.sync((100, 30), &[p_work, worker_p]).unwrap();
        let out3 = String::from_utf8(gfx.writer()[len_after_f1..].to_vec()).unwrap();
        assert!(out3.contains("\x1b_Ga=d,d=I,i=100000,q=2\x1b\\"));
        assert_eq!(out3.matches("a=d,d=I").count(), 1);
        assert_eq!(out3.matches("a=T,f=32,s=80,v=64").count(), 1);
        assert!(out3.contains("i=100002,c=5,r=2,C=1,q=2"));
        assert!(!out3.contains("a=p,"));

        // Frame 4: working -> waiting transition -> deletes 100002 with d=I AND re-transmits via a=T
        // with fresh ID 100003 (never a dangling a=p!).
        let len_after_f3 = gfx.writer().len();
        gfx.sync((100, 30), &[p_wait, worker_p]).unwrap();
        let out4 = String::from_utf8(gfx.writer()[len_after_f3..].to_vec()).unwrap();
        assert!(out4.contains("\x1b_Ga=d,d=I,i=100002,q=2\x1b\\"));
        assert_eq!(out4.matches("a=T,f=32,s=80,v=64").count(), 1);
        assert!(out4.contains("i=100003,c=5,r=2,C=1,q=2"));
        assert!(!out4.contains("a=p,"));

        // Frame 5: viewport resize -> deletes both active IDs (100003, 100001) with d=I and re-transmits via a=T.
        let len_after_f4 = gfx.writer().len();
        gfx.sync((120, 35), &[p_wait, worker_p]).unwrap();
        let out5 = String::from_utf8(gfx.writer()[len_after_f4..].to_vec()).unwrap();
        assert!(out5.contains("\x1b_Ga=d,d=I,i=100003,q=2\x1b\\"));
        assert!(out5.contains("\x1b_Ga=d,d=I,i=100001,q=2\x1b\\"));
        assert_eq!(out5.matches("a=T,f=32,s=80,v=64").count(), 2);
        assert!(!out5.contains("a=p,"));

        // clear_all emits uppercase d=A cleanup inside sync frame.
        let len_after_f5 = gfx.writer().len();
        gfx.clear_all().unwrap();
        let out_clear = String::from_utf8(gfx.writer()[len_after_f5..].to_vec()).unwrap();
        assert!(out_clear.contains("\x1b_Ga=d,d=A,q=2\x1b\\"));
    }

    #[test]
    fn kitty_distinct_image_ids_for_shared_sprite_bucket_and_style_redraw() {
        let mut gfx = GfxSession::with_protocol(Vec::<u8>::new(), Some(GraphicsProtocol::Kitty));
        let w1 = SpritePlacement {
            col: 4,
            row: 5,
            cols: 5,
            rows: 2,
            sprite: SpriteKey {
                variant: SpriteVariant::WorkerWaiting,
                palette: PaletteKey::Worker {
                    index: 0,
                    tone: PaletteTone::Vibrant,
                },
            },
        };
        let w2 = SpritePlacement {
            col: 40,
            row: 5,
            cols: 5,
            rows: 2,
            sprite: w1.sprite,
        };

        let style_a = (Color::Reset, Color::Reset);
        let style_b = (Color::White, Color::Black);

        // Two simultaneous placements with the exact same (variant, palette) get distinct image_ids.
        gfx.sync_with_style((100, 30), Some(style_a), &[w1, w2])
            .unwrap();
        let out1 = String::from_utf8(gfx.writer().clone()).unwrap();
        assert!(out1.contains("i=100000,"));
        assert!(out1.contains("i=100001,"));

        // Unchanged style + placements -> 0 bytes.
        let len_after_f1 = gfx.writer().len();
        gfx.sync_with_style((100, 30), Some(style_a), &[w1, w2])
            .unwrap();
        assert_eq!(gfx.writer().len(), len_after_f1);

        // Removing w1 deletes only i=100000, leaving w2 (i=100001) intact.
        gfx.sync_with_style((100, 30), Some(style_a), &[w2])
            .unwrap();
        let out2 = String::from_utf8(gfx.writer()[len_after_f1..].to_vec()).unwrap();
        assert!(out2.contains("\x1b_Ga=d,d=I,i=100000,q=2\x1b\\"));
        assert!(!out2.contains("i=100001"));

        // Style change triggers clean re-transmission of w2 (deletes 100001, transmits 100002).
        let len_after_f2 = gfx.writer().len();
        gfx.sync_with_style((100, 30), Some(style_b), &[w2])
            .unwrap();
        let out3 = String::from_utf8(gfx.writer()[len_after_f2..].to_vec()).unwrap();
        assert!(out3.contains("\x1b_Ga=d,d=I,i=100001,q=2\x1b\\"));
        assert!(out3.contains("\x1b_Ga=T,f=32,s=80,v=64,i=100002,c=5,r=2,C=1,q=2"));
    }

    #[test]
    fn iterm2_emits_osc1337_skips_unchanged_and_clears_vacated_cells() {
        let mut gfx = GfxSession::with_protocol(Vec::<u8>::new(), Some(GraphicsProtocol::ITerm2));
        let p0 = sample_placement(4, 5, SpriteVariant::QueenWaiting);
        gfx.sync((100, 30), &[p0]).unwrap();
        let out1 = String::from_utf8(gfx.writer().clone()).unwrap();
        assert!(out1.starts_with("\x1b7\x1b[?2026h"));
        assert!(out1.contains(
            "\x1b[6;5H\x1b]1337;File=inline=1;width=5;height=2;preserveAspectRatio=1;size="
        ));
        assert!(out1.contains("\x07"));
        assert!(out1.ends_with("\x1b[?2026l\x1b8"));

        // Identical frame emits 0 bytes.
        let len_after_f1 = gfx.writer().len();
        gfx.sync((100, 30), &[p0]).unwrap();
        assert_eq!(gfx.writer().len(), len_after_f1);

        // Removing placements (e.g. help overlay opened) clears vacated cells with spaces.
        gfx.sync((100, 30), &[]).unwrap();
        let out2 = String::from_utf8(gfx.writer()[len_after_f1..].to_vec()).unwrap();
        assert!(out2.contains("\x1b[6;5H "));
        assert!(out2.contains("\x1b[7;9H "));
        assert!(!out2.contains("1337;File="));
    }

    #[test]
    fn disabled_session_emits_nothing() {
        let mut gfx = GfxSession::with_protocol(Vec::<u8>::new(), None);
        assert!(!gfx.is_active());
        let p0 = sample_placement(4, 5, SpriteVariant::QueenWaiting);
        gfx.sync((100, 30), &[p0]).unwrap();
        gfx.clear_all().unwrap();
        assert!(gfx.writer().is_empty());
    }

    #[test]
    fn kitty_tmux_detects_passthrough_uploads_once_and_renders_unicode_placeholders() {
        // Without passthrough, tmux stays disabled; with passthrough + Ghostty/Kitty, activates KittyTmux.
        assert_eq!(
            detect_protocol_with_tmux(
                true,
                false,
                env_from(&[
                    ("GHOSTTY_RESOURCES_DIR", "/ghostty"),
                    ("TMUX", "/tmp/tmux-501/default"),
                ]),
            ),
            None
        );
        assert_eq!(
            detect_protocol_with_tmux(
                true,
                true,
                env_from(&[
                    ("GHOSTTY_RESOURCES_DIR", "/ghostty"),
                    ("TMUX", "/tmp/tmux-501/default"),
                ]),
            ),
            Some(GraphicsProtocol::KittyTmux)
        );
        // GNU Screen stays disabled even when tmux_passthrough is true.
        assert_eq!(
            detect_protocol_with_tmux(
                true,
                true,
                env_from(&[("GHOSTTY_RESOURCES_DIR", "/ghostty"), ("STY", "1234.pts-0")]),
            ),
            None
        );

        // PID base stays strictly within 24-bit non-zero RGB range.
        for pid in [0, 1, 42, 4094, 4095, 99_999] {
            let base = tmux_pid_image_id_base(pid);
            assert!(
                (0x001000..=0xFFE000).contains(&base),
                "pid={pid} base={base:#x}"
            );
        }

        let mut gfx =
            GfxSession::with_protocol(Vec::<u8>::new(), Some(GraphicsProtocol::KittyTmux));
        let p_wait = sample_placement(4, 5, SpriteVariant::QueenWaiting);
        let p_work = sample_placement(4, 5, SpriteVariant::QueenWorking0);

        // Frame 1: transmits virtual image (U=1) inside tmux DCS passthrough and places U+10EEEE cells.
        gfx.sync((100, 30), &[p_wait]).unwrap();
        let out1 = String::from_utf8(gfx.writer().clone()).unwrap();
        assert!(out1.contains("\x1bPtmux;\x1b\x1b_Ga=T,U=1,f=32,s=80,v=64,i=100000,c=5,r=2,q=2"));
        assert!(out1.contains("\x1b\x1b\\\x1b\\"));
        // 100000 = 0x0186A0 -> R=1, G=134, B=160
        assert!(out1.contains("\x1b[6;5H\x1b[38;2;1;134;160m\u{10EEEE}\u{0305}\u{0305}"));
        assert!(out1.contains("\x1b[7;5H\x1b[38;2;1;134;160m\u{10EEEE}\u{030D}\u{0305}"));

        // Frame 2: identical -> 0 bytes.
        let len_f1 = gfx.writer().len();
        gfx.sync((100, 30), &[p_wait]).unwrap();
        assert_eq!(gfx.writer().len(), len_f1);

        // Frame 3: switch to QueenWorking0 -> uploads new ID 100001 once.
        gfx.sync((100, 30), &[p_work]).unwrap();
        let out3 = String::from_utf8(gfx.writer()[len_f1..].to_vec()).unwrap();
        assert!(out3.contains("a=T,U=1,f=32,s=80,v=64,i=100001"));

        // Frame 4: switch back to QueenWaiting -> cached, ZERO upload bytes, only placeholder cells!
        let len_f3 = gfx.writer().len();
        gfx.sync((100, 30), &[p_wait]).unwrap();
        let out4 = String::from_utf8(gfx.writer()[len_f3..].to_vec()).unwrap();
        assert!(
            !out4.contains("a=T,U=1"),
            "cached sprite must not re-upload"
        );
        assert!(out4.contains("\x1b[38;2;1;134;160m\u{10EEEE}"));

        // clear_all deletes only our own IDs with d=I (never d=A) and clears cells.
        let len_f4 = gfx.writer().len();
        gfx.clear_all().unwrap();
        let out_clear = String::from_utf8(gfx.writer()[len_f4..].to_vec()).unwrap();
        assert!(out_clear.contains("\x1bPtmux;\x1b\x1b_Ga=d,d=I,i=100000,q=2\x1b\x1b\\\x1b\\"));
        assert!(out_clear.contains("\x1bPtmux;\x1b\x1b_Ga=d,d=I,i=100001,q=2\x1b\x1b\\\x1b\\"));
        assert!(
            !out_clear.contains("d=A"),
            "must never wipe sibling tmux panes"
        );
    }
}
